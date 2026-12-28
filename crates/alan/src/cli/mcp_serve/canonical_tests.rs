//! Behavior-driven tests for M1 single-instance canonical attach-first MCP & concurrent clients.

use alan_agent_engine::tools::ToolRegistry;
use alan_agent_engine::{AgentProcessConfig, LlmClient, TrustPosture};
use alan_llm::MockLlmProvider;
use alan_os_host::{AlanOsHost, HostBootConfig, HostEndpointPaths, LocalAttachment};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::McpRegistry;
use super::tools::dispatch_tool_call;

fn parse_tool_result(resp: &Value) -> (Value, bool) {
    let is_error = resp["isError"].as_bool().unwrap_or(false);
    let text = resp["content"][0]["text"].as_str().unwrap();
    (serde_json::from_str(text).unwrap(), is_error)
}

#[tokio::test]
async fn mcp_client_marks_are_bounded_and_scoped_to_the_first_handshake() {
    use alan_agent_protocol::InputClient;

    let (_tx, rx) = tokio::sync::watch::channel(false);
    for (name, expected) in [
        ("antigravity-client", Some(InputClient::Antigravity)),
        ("Claude-Code", Some(InputClient::ClaudeCode)),
        ("codex-mcp-client-proxy", None),
        ("", None),
    ] {
        let registry = McpRegistry::new();
        for reported in [name, "codex-mcp-client"] {
            let request = json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {"clientInfo": {"name": reported}}
            });
            super::handle_jsonrpc_bytes(&registry, request.to_string().as_bytes(), rx.clone())
                .await
                .unwrap();
            assert_eq!(registry.client.get(), Some(&expected));
        }
    }
}

#[tokio::test]
async fn attach_first_mcp_fails_closed_with_host_not_running_when_canonical_offline() {
    let offline_dir = tempfile::tempdir_in("/tmp").unwrap();
    let registry = McpRegistry::with_options(false, Some(offline_dir.path().to_path_buf()));
    let (_tx, rx) = tokio::sync::watch::channel(false);

    let res = dispatch_tool_call(&registry, "alan_start", json!({}), rx).await;
    let (payload, is_error) = parse_tool_result(&res);
    assert!(is_error, "expected fail-closed error: {payload}");
    assert_eq!(payload["error_code"], "HOST_NOT_RUNNING");
    assert!(
        payload["remediation"]
            .as_str()
            .is_some_and(|r| r.contains("alan host serve") && r.contains("--isolated")),
        "expected actionable remediation: {payload}"
    );
    // Must not silently spawn a host or create socket files in the offline directory.
    let paths = HostEndpointPaths::resolve(Some(offline_dir.path())).unwrap();
    assert!(paths.probe_live_host().unwrap().is_none());
}

#[tokio::test]
async fn concurrent_external_mcp_clients_share_canonical_host_with_distinct_scoped_processes() {
    let runtime = tempfile::tempdir_in("/tmp").unwrap();
    let paths = HostEndpointPaths::from_endpoint_dir(runtime.path()).unwrap();
    let config = HostBootConfig::ephemeral(
        AgentProcessConfig {
            trust_posture: TrustPosture::Governed,
            ..Default::default()
        },
        LlmClient::new(MockLlmProvider::new()),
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

    // Simulate Codex and Antigravity each connecting via their own attach-first MCP server.
    let codex_registry = McpRegistry::with_options(false, Some(runtime.path().to_path_buf()));
    let antigravity_registry = McpRegistry::with_options(false, Some(runtime.path().to_path_buf()));
    let (_tx, rx) = tokio::sync::watch::channel(false);

    let (codex_start, codex_err) = parse_tool_result(
        &dispatch_tool_call(&codex_registry, "alan_start", json!({}), rx.clone()).await,
    );
    assert!(!codex_err, "codex alan_start failed: {codex_start}");

    let (agy_start, agy_err) = parse_tool_result(
        &dispatch_tool_call(&antigravity_registry, "alan_start", json!({}), rx.clone()).await,
    );
    assert!(!agy_err, "antigravity alan_start failed: {agy_start}");

    // Both clients share the same canonical boot_id and socket, but own distinct scoped Processes.
    assert_eq!(codex_start["boot_id"], boot_id);
    assert_eq!(agy_start["boot_id"], boot_id);
    assert_eq!(codex_start["socket"], paths.socket.display().to_string());
    assert_eq!(agy_start["socket"], paths.socket.display().to_string());
    assert_ne!(codex_start["pid"], agy_start["pid"]);
    assert_ne!(codex_start["target"], agy_start["target"]);

    // Only the owner can authorize a scoped process. A progress update must
    // never enqueue a prompt, and cannot be redirected to a sibling.
    let owner = alan_shell::Shell::new(
        LocalAttachment::new(paths.clone())
            .connect()
            .await
            .unwrap()
            .root,
    );
    let target = codex_start["target"].as_str().unwrap();
    let report = json!({"instance_id":codex_start["instance_id"],"verb":"progress","args":{"text":"Regression passed"}});
    let (_, denied) = parse_tool_result(
        &dispatch_tool_call(&codex_registry, "alan_control", report.clone(), rx.clone()).await,
    );
    assert!(denied);
    let status = String::from_utf8(
        owner
            .cat(&format!("{target}/machine/delegation"))
            .await
            .unwrap(),
    )
    .unwrap();
    let revision = status.strip_prefix("waiting ").unwrap();
    owner
        .write(
            &format!("{target}/machine/ctl"),
            format!("grant {revision}").as_bytes(),
        )
        .await
        .unwrap();
    let input = format!("{target}/io/input");
    let before = owner.stat(&input).await.unwrap().length;
    let (result, failed) = parse_tool_result(
        &dispatch_tool_call(&codex_registry, "alan_control", report.clone(), rx.clone()).await,
    );
    assert!(!failed && result["ok"] == true, "{result}");
    assert_eq!(owner.stat(&input).await.unwrap().length, before);
    let activity = owner
        .cat(&format!("{target}/machine/ui/activity"))
        .await
        .unwrap();
    assert_eq!(
        alan_agent_protocol::UiActivitySnapshot::external_progress(
            &activity,
            result["revision"].as_u64().unwrap()
        )
        .as_deref(),
        Some("Regression passed")
    );
    let mut redirected = report;
    redirected["target"] = agy_start["target"].clone();
    let (_, denied) = parse_tool_result(
        &dispatch_tool_call(&codex_registry, "alan_control", redirected, rx.clone()).await,
    );
    assert!(denied);

    // Stopping Codex's MCP attachment detaches without terminating the canonical host.
    let (codex_stop, stop_err) = parse_tool_result(
        &dispatch_tool_call(
            &codex_registry,
            "alan_stop",
            json!({ "instance_id": codex_start["instance_id"] }),
            rx.clone(),
        )
        .await,
    );
    assert!(!stop_err, "codex alan_stop failed: {codex_stop}");
    assert_eq!(codex_stop["stopped"], true);

    // Canonical host is still live, Codex's scoped Process was closed, and Antigravity can still inspect its namespace.
    assert!(paths.probe_live_host().unwrap().is_some());
    let (closed_check, closed_err) = parse_tool_result(
        &dispatch_tool_call(
            &antigravity_registry,
            "alan_inspect",
            json!({
                "instance_id": agy_start["instance_id"],
                "path": codex_start["target"],
            }),
            rx.clone(),
        )
        .await,
    );
    assert!(
        closed_err,
        "stopped Codex scoped process should be closed: {closed_check}"
    );
    let (inspect_res, inspect_err) = parse_tool_result(
        &dispatch_tool_call(
            &antigravity_registry,
            "alan_inspect",
            json!({
                "instance_id": agy_start["instance_id"],
                "path": agy_start["target"],
            }),
            rx,
        )
        .await,
    );
    assert!(!inspect_err, "antigravity inspect failed: {inspect_res}");

    // Detach Antigravity and verify canonical host remains live until owner shuts it down.
    antigravity_registry.shutdown_all().await;
    let observer = LocalAttachment::new(paths).connect().await.unwrap();
    assert_eq!(observer.boot_id.to_string(), boot_id);
    drop(observer);

    let _ = stop_tx.send(());
    server_task.await.unwrap().unwrap();
}

#[tokio::test]
async fn canonical_alan_start_rejects_unsupported_isolated_only_options() {
    let offline_dir = tempfile::tempdir_in("/tmp").unwrap();
    let registry = McpRegistry::with_options(false, Some(offline_dir.path().to_path_buf()));
    let (_tx, rx) = tokio::sync::watch::channel(false);

    for (label, args) in [
        ("packages", json!({ "packages": ["sample-pkg"] })),
        ("fileservers", json!({ "fileservers": ["sample=ro"] })),
        (
            "resume_rollout_id",
            json!({ "resume_rollout_id": "rollout-123" }),
        ),
    ] {
        let res = dispatch_tool_call(&registry, "alan_start", args, rx.clone()).await;
        let (payload, is_error) = parse_tool_result(&res);
        assert!(is_error, "{label} should fail closed: {payload}");
        let msg = payload["error"].as_str().unwrap_or_default();
        assert!(
            msg.contains("--isolated"),
            "{label} error should guide caller to --isolated: {payload}"
        );
    }
}

#[test]
fn scoped_start_resolves_nested_cwd_from_the_selected_grant_revision() {
    use crate::cli::rpc::handler::resolve_granted_cwd;
    use alan_os_host::{HostMountAccess, SavedProjectGrantStore};
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let nested = repo.join("crates/alan");
    std::fs::create_dir_all(&nested).unwrap();
    let store = SavedProjectGrantStore::from_path(tmp.path().join("grants.json"));
    let grant = store
        .save_grant("work", &repo, HostMountAccess::ReadWrite, None, vec![])
        .unwrap();
    let ids = ["work".to_string()];
    let resolve =
        |path: &std::path::Path| resolve_granted_cwd(Some(&store), &ids, Some(path), None);
    let (cwd, mounts) = resolve(&nested).unwrap();
    assert_eq!(mounts[0].revision, grant.revision);
    assert_eq!(
        cwd.unwrap().namespace_path,
        std::path::Path::new("/mnt/grants/work/crates/alan")
    );
    assert!(resolve(tmp.path()).is_err());
}
