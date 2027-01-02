//! Behavior-driven tests for stale-binary detection, idle self-exit, and embedded-Host refusal.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use alan_agent_engine::tools::ToolRegistry;
use alan_agent_engine::{AgentProcessConfig, LlmClient, TrustPosture};
use alan_llm::MockLlmProvider;
use alan_os_host::{
    AlanOsHost, EmbedEventStream, HostBootConfig, HostEndpointPaths, LocalAttachment,
};
use alan_shell::Shell;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::oneshot;

use super::binary_freshness::{BinaryFreshness, FreshnessStatus, StartupExecutableIdentity};
use super::tools::dispatch_tool_call;
use super::{McpInstance, McpRegistry, run_mcp_with_io_and_idle_check_interval};
use crate::cli::rpc::protocol::encode_lf_jsonl_line;

const TEST_TIMEOUT: Duration = Duration::from_secs(10);
const FAST_IDLE_INTERVAL: Duration = Duration::from_millis(20);

async fn send_rpc<W: tokio::io::AsyncWrite + Unpin>(writer: &mut W, msg: &Value) {
    let bytes = encode_lf_jsonl_line(msg).unwrap();
    writer.write_all(&bytes).await.unwrap();
    writer.flush().await.unwrap();
}

async fn recv_rpc<R: tokio::io::AsyncRead + Unpin>(reader: &mut BufReader<R>) -> Value {
    let mut raw = Vec::new();
    let n = tokio::time::timeout(TEST_TIMEOUT, reader.read_until(b'\n', &mut raw))
        .await
        .expect("timed out reading MCP response")
        .unwrap();
    assert!(n > 0, "unexpected EOF on MCP stdout");
    if raw.last() == Some(&b'\n') {
        raw.pop();
    }
    if raw.last() == Some(&b'\r') {
        raw.pop();
    }
    serde_json::from_slice(&raw).unwrap()
}

fn parse_tool_payload(resp: &Value) -> (Value, bool) {
    let result = &resp["result"];
    let is_error = result["isError"].as_bool().unwrap_or(false);
    let text = result["content"][0]["text"].as_str().unwrap();
    (serde_json::from_str(text).unwrap(), is_error)
}

fn spawn_mcp_with_interval(
    registry: &Arc<McpRegistry>,
    interval: Duration,
) -> (
    tokio::io::DuplexStream,
    BufReader<tokio::io::DuplexStream>,
    oneshot::Sender<()>,
    tokio::task::JoinHandle<anyhow::Result<()>>,
) {
    let (client_in, server_in) = tokio::io::duplex(64 * 1024);
    let (server_out, client_out) = tokio::io::duplex(64 * 1024);
    let (sig_tx, sig_rx) = oneshot::channel();
    let task = tokio::spawn(run_mcp_with_io_and_idle_check_interval(
        Arc::clone(registry),
        server_in,
        server_out,
        sig_rx,
        interval,
    ));
    (client_in, BufReader::new(client_out), sig_tx, task)
}

async fn boot_mock_host(
    runtime_dir: &std::path::Path,
    provider: MockLlmProvider,
) -> (
    HostEndpointPaths,
    String,
    oneshot::Sender<()>,
    tokio::task::JoinHandle<anyhow::Result<()>>,
) {
    let paths = HostEndpointPaths::from_endpoint_dir(runtime_dir).unwrap();
    let config = HostBootConfig::ephemeral(
        AgentProcessConfig {
            trust_posture: TrustPosture::Governed,
            ..Default::default()
        },
        LlmClient::new(provider),
        ToolRegistry::new(),
    );
    let host = AlanOsHost::boot(config, paths.clone()).await.unwrap();
    let boot_id = host.status().boot_id.to_string();
    let (stop_tx, stop_rx) = oneshot::channel();
    let server_task = tokio::spawn(async move {
        host.serve_until(async move {
            let _ = stop_rx.await;
        })
        .await
    });
    (paths, boot_id, stop_tx, server_task)
}

#[test]
fn freshness_detects_atomic_replacement_unlink_and_backup_bundle_path() {
    let dir = tempfile::tempdir().unwrap();
    let app_bin = dir.path().join("Alan.app/Contents/Resources/bin/alan");
    std::fs::create_dir_all(app_bin.parent().unwrap()).unwrap();
    std::fs::write(&app_bin, b"v1-binary").unwrap();

    // 1. Unchanged executable stays fresh across repeated probes.
    let freshness = BinaryFreshness::for_path(app_bin.clone()).unwrap();
    assert_eq!(freshness.check(), FreshnessStatus::Fresh);
    assert_eq!(freshness.check(), FreshnessStatus::Fresh);

    // 2. Atomic temp+rename swap (new inode) triggers Stale.
    let replacement = dir.path().join("Alan.app/Contents/Resources/bin/.alan.new");
    std::fs::write(&replacement, b"v2-updated-binary").unwrap();
    std::fs::rename(&replacement, &app_bin).unwrap();
    match freshness.check() {
        FreshnessStatus::Stale { reason } => {
            assert!(reason.contains("replaced"), "unexpected reason: {reason}");
        }
        FreshnessStatus::Fresh => panic!("expected Stale after atomic replacement"),
    }

    // 3. Re-capturing identity on the new file is Fresh, then unlinking triggers Stale.
    let v2_freshness = BinaryFreshness::for_path(app_bin.clone()).unwrap();
    assert_eq!(v2_freshness.check(), FreshnessStatus::Fresh);
    std::fs::remove_file(&app_bin).unwrap();
    match v2_freshness.check() {
        FreshnessStatus::Stale { reason } => {
            assert!(reason.contains("removed"), "unexpected reason: {reason}");
        }
        FreshnessStatus::Fresh => panic!("expected Stale after unlink"),
    }

    // 4. Atomic Alan.app bundle directory swap (rename to .Alan.app.backup.<id> + swap staging) triggers Stale.
    let bundle = dir.path().join("SwapTest/Alan.app");
    let bundle_bin = bundle.join("Contents/Resources/bin/alan");
    std::fs::create_dir_all(bundle_bin.parent().unwrap()).unwrap();
    std::fs::write(&bundle_bin, b"bundle-v1").unwrap();
    let bundle_freshness = BinaryFreshness::for_path(bundle_bin).unwrap();
    assert_eq!(bundle_freshness.check(), FreshnessStatus::Fresh);

    let backup_dir = dir.path().join("SwapTest/.Alan.app.backup.run1");
    let staging_dir = dir.path().join("SwapTest/.Alan.app.staging.run1");
    let staging_bin = staging_dir.join("Contents/Resources/bin/alan");
    std::fs::create_dir_all(staging_bin.parent().unwrap()).unwrap();
    std::fs::write(&staging_bin, b"bundle-v2").unwrap();
    std::fs::rename(&bundle, &backup_dir).unwrap();
    // Mid-swap (before staging is renamed into place) is Stale via NotFound.
    assert!(matches!(
        bundle_freshness.check(),
        FreshnessStatus::Stale { .. }
    ));
    std::fs::rename(&staging_dir, &bundle).unwrap();
    std::fs::remove_dir_all(&backup_dir).unwrap();
    // Post-swap (new bundle in place with fresh inode) remains Stale.
    match bundle_freshness.check() {
        FreshnessStatus::Stale { reason } => {
            assert!(reason.contains("replaced"), "unexpected reason: {reason}");
        }
        FreshnessStatus::Fresh => panic!("expected Stale after Alan.app bundle swap"),
    }

    // 5. Executable path inside `.Alan.app.backup.<uuid>` is immediately Stale.
    let backup_bin = dir
        .path()
        .join(".Alan.app.backup.test-uuid/Contents/Resources/bin/alan");
    std::fs::create_dir_all(backup_bin.parent().unwrap()).unwrap();
    std::fs::write(&backup_bin, b"backup-binary").unwrap();
    let backup_identity = StartupExecutableIdentity::from_path(backup_bin).unwrap();
    match backup_identity.check() {
        FreshnessStatus::Stale { reason } => {
            assert!(
                reason.contains("backup bundle"),
                "unexpected reason: {reason}"
            );
        }
        FreshnessStatus::Fresh => panic!("expected Stale for .Alan.app.backup.* path"),
    }
}

#[tokio::test]
async fn fresh_binary_stays_alive_across_idle_ticks() {
    let dir = tempfile::tempdir().unwrap();
    let fake_exe = dir.path().join("alan");
    std::fs::write(&fake_exe, b"fresh-exe").unwrap();

    let registry = Arc::new(
        McpRegistry::new().with_binary_freshness(BinaryFreshness::for_path(fake_exe).unwrap()),
    );
    let (mut writer, mut reader, _sig_tx, server_task) =
        spawn_mcp_with_interval(&registry, FAST_IDLE_INTERVAL);

    // Stay idle across several freshness ticks; fresh binary must keep serving.
    tokio::time::sleep(FAST_IDLE_INTERVAL * 5).await;
    assert!(
        !server_task.is_finished(),
        "fresh mcp-serve exited unexpectedly during idle ticks"
    );

    send_rpc(
        &mut writer,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }),
    )
    .await;
    let pong = recv_rpc(&mut reader).await;
    assert_eq!(pong["id"], 1);
    assert_eq!(pong["result"], json!({}));

    drop(writer);
    tokio::time::timeout(TEST_TIMEOUT, server_task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn idle_mcp_serve_exits_cleanly_after_binary_is_replaced_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let fake_exe = dir.path().join("alan");
    std::fs::write(&fake_exe, b"v1").unwrap();

    let registry = Arc::new(
        McpRegistry::new()
            .with_binary_freshness(BinaryFreshness::for_path(fake_exe.clone()).unwrap()),
    );
    let (mut writer, mut reader, _sig_tx, server_task) =
        spawn_mcp_with_interval(&registry, FAST_IDLE_INTERVAL);

    // Confirm server is live while fresh.
    send_rpc(
        &mut writer,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }),
    )
    .await;
    assert_eq!(recv_rpc(&mut reader).await["id"], 1);

    // Simulate atomic updater swap while stdin remains open and server is idle.
    let staged = dir.path().join(".alan.staged");
    std::fs::write(&staged, b"v2-swapped").unwrap();
    std::fs::rename(&staged, &fake_exe).unwrap();

    // Server must self-exit cleanly without stdin EOF.
    tokio::time::timeout(TEST_TIMEOUT, server_task)
        .await
        .expect("stale idle mcp-serve did not self-exit")
        .unwrap()
        .unwrap();
    drop(writer);
}

#[tokio::test]
async fn busy_mcp_serve_with_in_flight_request_defers_exit_until_idle() {
    let runtime = tempfile::tempdir_in("/tmp").unwrap();
    let provider = MockLlmProvider::new();
    let (paths, _boot_id, host_stop_tx, host_task) = boot_mock_host(runtime.path(), provider).await;
    let attachment = LocalAttachment::new(paths.clone()).connect().await.unwrap();
    let shell = Shell::new(attachment.root.clone());

    let stale = Arc::new(AtomicBool::new(false));
    let stale_probe = Arc::clone(&stale);
    let registry = Arc::new(
        McpRegistry::new().with_binary_freshness(BinaryFreshness::from_probe(move || {
            if stale_probe.load(Ordering::Acquire) {
                FreshnessStatus::Stale {
                    reason: "simulated update swap".to_string(),
                }
            } else {
                FreshnessStatus::Fresh
            }
        })),
    );
    registry
        .insert_test_instance("inst-1", runtime.path().to_path_buf(), shell, None)
        .await;

    let (mut writer, mut reader, _sig_tx, server_task) =
        spawn_mcp_with_interval(&registry, FAST_IDLE_INTERVAL);

    // Start an in-flight `alan_wait` that blocks for 250ms before returning timeout.
    send_rpc(
        &mut writer,
        &json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "alan_wait",
                "arguments": {
                    "instance_id": "inst-1",
                    "until": "turn_finished",
                    "timeout_ms": 250
                }
            }
        }),
    )
    .await;

    // Wait briefly so `alan_wait` is definitely in-flight, then mark binary stale.
    tokio::time::sleep(Duration::from_millis(40)).await;
    stale.store(true, Ordering::Release);

    // Several idle ticks pass while `alan_wait` is still running: server MUST stay alive.
    tokio::time::sleep(FAST_IDLE_INTERVAL * 5).await;
    assert!(
        !server_task.is_finished(),
        "mcp-serve exited prematurely while an in-flight JSON-RPC request was running"
    );

    // Once `alan_wait` finishes, its response must flush intact and then the server exits cleanly.
    let resp = recv_rpc(&mut reader).await;
    assert_eq!(resp["id"], 7);
    let (payload, is_error) = parse_tool_payload(&resp);
    assert!(!is_error, "expected clean timeout response: {payload}");
    assert_eq!(payload["status"], "timeout");

    tokio::time::timeout(TEST_TIMEOUT, server_task)
        .await
        .expect("stale mcp-serve did not exit after in-flight request finished")
        .unwrap()
        .unwrap();
    drop(writer);
    let _ = host_stop_tx.send(());
    let _ = host_task.await;
}

#[tokio::test]
async fn busy_mcp_serve_with_active_owned_host_defers_exit_until_stopped() {
    let runtime = tempfile::tempdir_in("/tmp").unwrap();
    let provider = MockLlmProvider::new();
    let (paths, _boot_id, host_stop_tx, host_task) = boot_mock_host(runtime.path(), provider).await;
    let attachment = LocalAttachment::new(paths.clone()).connect().await.unwrap();
    let shell = Shell::new(attachment.root.clone());
    let stream = EmbedEventStream::open(shell.clone(), "/agent/root".to_string())
        .await
        .unwrap();
    let collector = super::protocol::EventCollector::start(stream);

    let stale = Arc::new(AtomicBool::new(false));
    let stale_probe = Arc::clone(&stale);
    let registry = Arc::new(
        McpRegistry::new().with_binary_freshness(BinaryFreshness::from_probe(move || {
            if stale_probe.load(Ordering::Acquire) {
                FreshnessStatus::Stale {
                    reason: "simulated update swap".to_string(),
                }
            } else {
                FreshnessStatus::Fresh
            }
        })),
    );
    registry.insert(
        "owned-1".to_string(),
        Arc::new(McpInstance {
            runtime_dir: runtime.path().to_path_buf(),
            owned: true,
            supports_input_client: true,
            default_target: "/agent/root".to_string(),
            boot_ceiling: Some(TrustPosture::Governed),
            shell,
            reified_mount: StdMutex::new(None),
            host_shutdown: StdMutex::new(Some(host_stop_tx)),
            host_task: StdMutex::new(Some(host_task)),
            temp_runtime_dir: StdMutex::new(None),
            grant_revisions: Vec::new(),
            scoped_session: StdMutex::new(None),
            collectors: StdMutex::new(HashMap::from([("/agent/root".to_string(), collector)])),
        }),
    );

    let (mut writer, mut reader, _sig_tx, server_task) =
        spawn_mcp_with_interval(&registry, FAST_IDLE_INTERVAL);

    // Flip binary stale while the owned embedded Host task is running.
    stale.store(true, Ordering::Release);
    tokio::time::sleep(FAST_IDLE_INTERVAL * 5).await;
    assert!(
        !server_task.is_finished(),
        "mcp-serve exited while owning an active embedded host_task"
    );

    // Server continues serving requests while owned Host is active.
    send_rpc(
        &mut writer,
        &json!({ "jsonrpc": "2.0", "id": 10, "method": "ping" }),
    )
    .await;
    assert_eq!(recv_rpc(&mut reader).await["id"], 10);

    // Stop the owned Host via `alan_stop`; response must flush and server must then exit cleanly.
    send_rpc(
        &mut writer,
        &json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "alan_stop",
                "arguments": { "instance_id": "owned-1" }
            }
        }),
    )
    .await;
    let stop_resp = recv_rpc(&mut reader).await;
    assert_eq!(stop_resp["id"], 11);
    let (stop_payload, stop_err) = parse_tool_payload(&stop_resp);
    assert!(!stop_err, "alan_stop failed: {stop_payload}");
    assert_eq!(stop_payload["stopped"], true);

    tokio::time::timeout(TEST_TIMEOUT, server_task)
        .await
        .expect("stale mcp-serve did not exit after owned Host stopped")
        .unwrap()
        .unwrap();
    drop(writer);
}

#[tokio::test]
async fn isolated_alan_start_fails_closed_on_stale_binary_and_exits_after_flush() {
    let stale_freshness = BinaryFreshness::from_probe(|| FreshnessStatus::Stale {
        reason:
            "executable `/Applications/Alan.app/Contents/Resources/bin/alan` was replaced on disk"
                .to_string(),
    });
    let registry =
        Arc::new(McpRegistry::with_options(true, None).with_binary_freshness(stale_freshness));
    // Use a long periodic tick (60s) to prove exit is triggered promptly once the
    // rejection response flushes rather than waiting for the periodic idle timer.
    let (mut writer, mut reader, _sig_tx, server_task) =
        spawn_mcp_with_interval(&registry, Duration::from_secs(60));

    send_rpc(
        &mut writer,
        &json!({
            "jsonrpc": "2.0",
            "id": 42,
            "method": "tools/call",
            "params": { "name": "alan_start", "arguments": { "ephemeral": true } }
        }),
    )
    .await;

    let resp = recv_rpc(&mut reader).await;
    assert_eq!(resp["id"], 42);
    let (payload, is_error) = parse_tool_payload(&resp);
    assert!(is_error, "expected fail-closed stale error: {payload}");
    assert_eq!(payload["error_code"], "STALE_BINARY");
    assert!(
        payload["error"].as_str().is_some_and(|e| e.contains(
            "Alan binary was updated on disk; reconnect MCP server to start a fresh Host"
        )),
        "unexpected stale error payload: {payload}"
    );
    assert!(
        payload["remediation"]
            .as_str()
            .is_some_and(|r| r.contains("Reconnect")),
        "missing remediation: {payload}"
    );
    assert!(
        registry.instance_targets().is_empty(),
        "stale alan_start must never boot or register an embedded Host"
    );

    // Server exits cleanly right after flushing the error response.
    tokio::time::timeout(Duration::from_secs(3), server_task)
        .await
        .expect("mcp-serve did not exit promptly after refusing stale embedded Host boot")
        .unwrap()
        .unwrap();
    drop(writer);
}

#[tokio::test]
async fn attach_first_alan_start_to_live_canonical_host_still_succeeds_when_binary_is_stale() {
    let runtime = tempfile::tempdir_in("/tmp").unwrap();
    let provider = MockLlmProvider::new();
    let (_paths, boot_id, host_stop_tx, host_task) = boot_mock_host(runtime.path(), provider).await;

    let stale_freshness = BinaryFreshness::from_probe(|| FreshnessStatus::Stale {
        reason: "simulated update swap".to_string(),
    });
    let registry = McpRegistry::with_options(false, Some(PathBuf::from(runtime.path())))
        .with_binary_freshness(stale_freshness);
    let (_tx, rx) = tokio::sync::watch::channel(false);

    let res = dispatch_tool_call(&registry, "alan_start", json!({}), rx).await;
    let is_error = res["isError"].as_bool().unwrap_or(false);
    let text = res["content"][0]["text"].as_str().unwrap();
    let payload: Value = serde_json::from_str(text).unwrap();
    assert!(
        !is_error,
        "attaching to an already-live canonical Host must not be blocked by stale embedded-Host gate: {payload}"
    );
    assert_eq!(payload["boot_id"], boot_id);
    assert!(
        !registry.stale_exit_requested(),
        "attaching to a live canonical Host must not request immediate exit"
    );

    registry.shutdown_all().await;
    let _ = host_stop_tx.send(());
    let _ = host_task.await;
}

#[tokio::test]
async fn live_scoped_canonical_session_defers_stale_exit_until_stopped() {
    let runtime = tempfile::tempdir_in("/tmp").unwrap();
    let provider = MockLlmProvider::new();
    let (paths, _boot_id, host_stop_tx, host_task) = boot_mock_host(runtime.path(), provider).await;
    let owner = Shell::new(LocalAttachment::new(paths).connect().await.unwrap().root);

    let stale = Arc::new(AtomicBool::new(false));
    let stale_probe = Arc::clone(&stale);
    let registry = Arc::new(
        McpRegistry::with_options(false, Some(PathBuf::from(runtime.path())))
            .with_binary_freshness(BinaryFreshness::from_probe(move || {
                if stale_probe.load(Ordering::Acquire) {
                    FreshnessStatus::Stale {
                        reason: "simulated update swap".to_string(),
                    }
                } else {
                    FreshnessStatus::Fresh
                }
            })),
    );
    let (mut writer, mut reader, _sig_tx, server_task) =
        spawn_mcp_with_interval(&registry, FAST_IDLE_INTERVAL);

    // Open a scoped canonical session via `alan_start`.
    send_rpc(
        &mut writer,
        &json!({
            "jsonrpc": "2.0",
            "id": 20,
            "method": "tools/call",
            "params": { "name": "alan_start", "arguments": {} }
        }),
    )
    .await;
    let start_resp = recv_rpc(&mut reader).await;
    let (start_payload, start_err) = parse_tool_payload(&start_resp);
    assert!(!start_err, "alan_start failed: {start_payload}");
    let instance_id = start_payload["instance_id"].as_str().unwrap().to_string();
    let pid = start_payload["pid"].as_u64().unwrap();

    // Flip binary stale between RPC calls (in_flight is empty, but scoped Process is live).
    stale.store(true, Ordering::Release);
    tokio::time::sleep(FAST_IDLE_INTERVAL * 5).await;
    assert!(
        !server_task.is_finished(),
        "stale mcp-serve exited and risked closing a live canonical scoped Process"
    );
    let proc_status = String::from_utf8(
        owner
            .cat(&format!("/proc/{pid}/status"))
            .await
            .expect("scoped Process must still exist on canonical Host"),
    )
    .unwrap();
    assert_eq!(proc_status.trim(), "running");

    // Once the client explicitly stops the scoped session, mcp-serve exits cleanly.
    send_rpc(
        &mut writer,
        &json!({
            "jsonrpc": "2.0",
            "id": 21,
            "method": "tools/call",
            "params": { "name": "alan_stop", "arguments": { "instance_id": instance_id } }
        }),
    )
    .await;
    let stop_resp = recv_rpc(&mut reader).await;
    let (stop_payload, stop_err) = parse_tool_payload(&stop_resp);
    assert!(
        !stop_err && stop_payload["stopped"] == true,
        "{stop_payload}"
    );

    tokio::time::timeout(TEST_TIMEOUT, server_task)
        .await
        .expect("stale mcp-serve did not exit after scoped session stopped")
        .unwrap()
        .unwrap();
    drop(writer);
    let _ = host_stop_tx.send(());
    let _ = host_task.await;
}

#[tokio::test]
async fn stale_mcp_serve_exits_once_scoped_session_host_shuts_down() {
    let runtime = tempfile::tempdir_in("/tmp").unwrap();
    let provider = MockLlmProvider::new();
    let (_paths, _boot_id, host_stop_tx, host_task) =
        boot_mock_host(runtime.path(), provider).await;

    let stale = Arc::new(AtomicBool::new(false));
    let stale_probe = Arc::clone(&stale);
    let registry = Arc::new(
        McpRegistry::with_options(false, Some(PathBuf::from(runtime.path())))
            .with_binary_freshness(BinaryFreshness::from_probe(move || {
                if stale_probe.load(Ordering::Acquire) {
                    FreshnessStatus::Stale {
                        reason: "simulated update swap".to_string(),
                    }
                } else {
                    FreshnessStatus::Fresh
                }
            })),
    );
    let (mut writer, mut reader, _sig_tx, server_task) =
        spawn_mcp_with_interval(&registry, FAST_IDLE_INTERVAL);

    send_rpc(
        &mut writer,
        &json!({
            "jsonrpc": "2.0",
            "id": 30,
            "method": "tools/call",
            "params": { "name": "alan_start", "arguments": {} }
        }),
    )
    .await;
    let (start_payload, start_err) = parse_tool_payload(&recv_rpc(&mut reader).await);
    assert!(!start_err, "alan_start failed: {start_payload}");

    stale.store(true, Ordering::Release);
    tokio::time::sleep(FAST_IDLE_INTERVAL * 4).await;
    assert!(
        !server_task.is_finished(),
        "stale mcp-serve exited while canonical Host and scoped Process were still live"
    );

    // Simulate Alan.app restarting the old canonical Host after an update.
    let _ = host_stop_tx.send(());
    let _ = host_task.await;

    tokio::time::timeout(TEST_TIMEOUT, server_task)
        .await
        .expect("stale mcp-serve did not exit after canonical Host shut down")
        .unwrap()
        .unwrap();
    drop(writer);
}
