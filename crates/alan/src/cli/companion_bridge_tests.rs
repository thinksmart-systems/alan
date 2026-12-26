//! End-to-end tests for the shared Owner Companion `/mnt/term` bridge over both
//! local Unix sockets (`alan remote companion-bridge`) and loopback ADR-0072 Iroh QUIC
//! (`alan remote proxy`).

use std::sync::Arc;
use std::time::Duration;

use alan_agent_engine::{AgentProcessConfig, LlmClient, MockLlmProvider, ToolRegistry};
use alan_os_host::remote_iroh::{
    IrohRelayConfig, IrohRemoteClient, IrohTransportConfig, RemoteHostStore,
};
use alan_os_host::{AlanOsHost, HostBootConfig, HostCommandPlane, HostEndpointPaths};
use alan_service_manager::companion_term::{CompanionTier, CompanionTransportKind};
use alan_service_manager::desktopfs::{
    DesktopAppDriver, DesktopAppRecord, DesktopBounds, DesktopWindowInfo, MemoryDesktopPlatform,
    MemoryNshAgentBridge,
};
use alan_shell::Shell;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;

use super::{CompanionBridgeEvent, PlatformFactory, run_local_bridge_loop};

fn seeded_platform_factory() -> (Arc<MemoryDesktopPlatform>, PlatformFactory) {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    platform.seed_app(DesktopAppRecord {
        id: "com.apple.TextEdit".to_string(),
        bundle_id: Some("com.apple.TextEdit".to_string()),
        display_name: "TextEdit".to_string(),
        pid: Some(4101),
        driver: DesktopAppDriver::Accessibility,
        nsh_protocol: None,
        allowlisted: false,
        sensitive_surface: None,
        active_window_count: 1,
    });
    platform.seed_window(DesktopWindowInfo {
        window_id: 701,
        app_id: "com.apple.TextEdit".to_string(),
        bundle_id: Some("com.apple.TextEdit".to_string()),
        app_name: "TextEdit".to_string(),
        title: "Notes.txt".to_string(),
        bounds: DesktopBounds {
            x: 100,
            y: 100,
            width: 800,
            height: 600,
        },
        focused: true,
        visible: true,
        driver: DesktopAppDriver::Accessibility,
    });
    let nsh = Arc::new(MemoryNshAgentBridge::new());
    let p_clone = Arc::clone(&platform);
    let factory: PlatformFactory = Arc::new(
        move |_req_id, _overlay_connected, _trusted_overlay, _gate, _tx| {
            (p_clone.clone(), nsh.clone())
        },
    );
    (platform, factory)
}

async fn next_event<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
) -> CompanionBridgeEvent {
    let mut line = String::new();
    let n = tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line))
        .await
        .expect("timed out reading bridge event")
        .expect("read bridge event line");
    assert!(n > 0, "unexpected EOF waiting for companion bridge event");
    serde_json::from_str(line.trim()).unwrap_or_else(|err| {
        panic!(
            "failed to parse companion bridge event `{}`: {err}",
            line.trim()
        )
    })
}

#[tokio::test]
async fn local_companion_bridge_exercises_two_tier_tcc_idle_and_revocation_e2e() {
    let runtime = tempfile::tempdir_in("/tmp").expect("runtime tempdir");
    let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).expect("paths");
    let config = HostBootConfig::ephemeral(
        AgentProcessConfig::default(),
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    );
    let host = AlanOsHost::boot(config, paths.clone())
        .await
        .expect("boot host");
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        host.serve_until(async move {
            let _ = shutdown_rx.await;
        })
        .await
    });

    let cp = HostCommandPlane::new(paths.clone());
    assert!(!cp.companion_term_status().await.unwrap().mounted);

    let (_platform, factory) = seeded_platform_factory();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (mut writer, reader) = tokio::io::duplex(16 * 1024);
    let bridge_paths = paths.clone();
    let bridge_task = tokio::spawn(async move {
        run_local_bridge_loop(
            bridge_paths,
            "primary-macbook".to_string(),
            cmd_rx,
            &mut writer,
            factory,
        )
        .await
    });
    let mut reader = BufReader::new(reader);

    // 1. Tier 2 without Accessibility TCC fails closed.
    cmd_tx
        .send(
            json!({
                "op": "companion_activate",
                "tier": "tier2",
                "idle_timeout_secs": 900,
                "allow_apps": ["com.apple.TextEdit"],
                "tcc": { "screen_recording": true, "accessibility": false },
                "overlay_connected": true
            })
            .to_string(),
        )
        .unwrap();
    match next_event(&mut reader).await {
        CompanionBridgeEvent::CompanionError { reason, .. } => {
            assert!(
                reason.contains("TCC"),
                "expected TCC rejection detail, got: {reason}"
            );
        }
        other => panic!("expected CompanionError for missing TCC, got: {other:?}"),
    }
    assert!(!cp.companion_term_status().await.unwrap().mounted);

    // 2. Tier 2 with a prohibited primary-Mac shell app fails closed.
    cmd_tx
        .send(
            json!({
                "op": "companion_activate",
                "tier": "tier2",
                "idle_timeout_secs": 900,
                "allow_apps": ["com.apple.Terminal"],
                "tcc": { "screen_recording": true, "accessibility": true },
                "overlay_connected": true
            })
            .to_string(),
        )
        .unwrap();
    assert!(matches!(
        next_event(&mut reader).await,
        CompanionBridgeEvent::CompanionError { .. }
    ));

    // 3. Tier 1 read-only activates cleanly over LocalUnix and updates selection.
    cmd_tx
        .send(
            json!({
                "op": "companion_activate",
                "tier": "tier1",
                "idle_timeout_secs": 900,
                "tcc": { "screen_recording": true, "accessibility": false },
                "overlay_connected": false,
                "selection": {
                    "clipboard_text": "hello primary mac",
                    "captured_at": "2026-12-24T00:00:00Z"
                }
            })
            .to_string(),
        )
        .unwrap();
    match next_event(&mut reader).await {
        CompanionBridgeEvent::CompanionReady {
            tier,
            transport,
            idle_timeout_secs,
            ..
        } => {
            assert_eq!(tier, CompanionTier::Tier1ReadOnly);
            assert_eq!(transport, CompanionTransportKind::LocalUnix);
            assert_eq!(idle_timeout_secs, 900);
        }
        other => panic!("expected CompanionReady for Tier 1, got: {other:?}"),
    }
    let st = cp.companion_term_status().await.unwrap();
    assert!(st.mounted);
    assert_eq!(st.tier, Some(CompanionTier::Tier1ReadOnly));

    // 4. Upgrade to Tier 2 with allowlisted TextEdit, touch human presence, then Takeover.
    cmd_tx
        .send(
            json!({
                "op": "companion_activate",
                "tier": "tier2",
                "idle_timeout_secs": 900,
                "allow_apps": ["com.apple.TextEdit"],
                "tcc": { "screen_recording": true, "accessibility": true },
                "overlay_connected": true
            })
            .to_string(),
        )
        .unwrap();
    match next_event(&mut reader).await {
        CompanionBridgeEvent::CompanionReady {
            tier,
            allowlisted_apps,
            ..
        } => {
            assert_eq!(tier, CompanionTier::Tier2Interactive);
            assert_eq!(allowlisted_apps, vec!["com.apple.TextEdit".to_string()]);
        }
        other => panic!("expected CompanionReady for Tier 2, got: {other:?}"),
    }

    cmd_tx
        .send(json!({ "op": "companion_touch_activity" }).to_string())
        .unwrap();
    assert!(matches!(
        next_event(&mut reader).await,
        CompanionBridgeEvent::CompanionRefreshed { .. }
    ));

    cmd_tx
        .send(json!({ "op": "companion_revoke", "reason": "takeover" }).to_string())
        .unwrap();
    match next_event(&mut reader).await {
        CompanionBridgeEvent::CompanionRevoked { reason, .. } => {
            assert_eq!(reason, "takeover");
        }
        other => panic!("expected CompanionRevoked(takeover), got: {other:?}"),
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!cp.companion_term_status().await.unwrap().mounted);

    // 5. Short idle timeout automatically revokes and emits CompanionRevoked(idle_timeout).
    cmd_tx
        .send(
            json!({
                "op": "companion_activate",
                "tier": "tier1",
                "idle_timeout_ms": 120,
                "tcc": { "screen_recording": true, "accessibility": true }
            })
            .to_string(),
        )
        .unwrap();
    assert!(matches!(
        next_event(&mut reader).await,
        CompanionBridgeEvent::CompanionReady { .. }
    ));
    // `CompanionTermFs::revoke(IdleTimeout)` hides the overlay first and then emits `CompanionRevoked`.
    loop {
        match next_event(&mut reader).await {
            CompanionBridgeEvent::CompanionOverlay { overlay, .. } => {
                assert!(!overlay.visible, "overlay must hide on idle timeout");
            }
            CompanionBridgeEvent::CompanionRevoked { reason, .. } => {
                assert_eq!(reason, "idle_timeout");
                break;
            }
            other => panic!("expected CompanionRevoked(idle_timeout), got: {other:?}"),
        }
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!cp.companion_term_status().await.unwrap().mounted);

    drop(cmd_tx);
    bridge_task.await.unwrap().unwrap();
    let _ = shutdown_tx.send(());
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn remote_proxy_bridges_iroh_owner_companion_activate_refresh_and_screen_lock_revoke() {
    let runtime = tempfile::tempdir_in("/tmp").expect("runtime tempdir");
    let host_store_dir = tempfile::tempdir_in("/tmp").expect("host store tempdir");
    let client_store_dir = tempfile::tempdir_in("/tmp").expect("client store tempdir");
    let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).expect("paths");
    let host_store =
        RemoteHostStore::from_root(host_store_dir.path().join("remote")).expect("host store");
    let client_store =
        RemoteHostStore::from_root(client_store_dir.path().join("remote")).expect("client store");

    let config = HostBootConfig::ephemeral(
        AgentProcessConfig::default(),
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    );
    let mut host = AlanOsHost::boot(config, paths.clone())
        .await
        .expect("boot host");
    host.enable_remote_reachability(
        host_store.clone(),
        IrohTransportConfig {
            relay: IrohRelayConfig::Disabled,
            host_label: "mac-mini-workstation".to_string(),
            prevent_idle_sleep_on_ac: false,
        },
    )
    .await
    .expect("enable remote reachability");

    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        host.serve_until(async move {
            let _ = shutdown_rx.await;
        })
        .await
    });

    let cp = HostCommandPlane::new(paths.clone());
    let token = cp
        .issue_remote_pair_token_for_role(
            60,
            Some("mac-mini-workstation".to_string()),
            alan_os_host::remote_iroh::PeerRole::OwnerCompanion,
        )
        .await
        .expect("issue pairing token");

    let paired = IrohRemoteClient::pair_companion_with_token_relay_only(
        &client_store,
        &token,
        "primary-macbook",
        IrohRelayConfig::Disabled,
        false,
        Duration::from_secs(5),
    )
    .await
    .expect("pair owner companion");
    assert_eq!(paired.device_label, "mac-mini-workstation");

    let attached = IrohRemoteClient::connect_peer(
        &client_store,
        "mac-mini-workstation",
        IrohRelayConfig::Disabled,
        None,
        Duration::from_secs(5),
    )
    .await
    .expect("attach remote workstation");
    let remote_shell = Shell::new(attached.root.clone());

    let (_platform, factory) = seeded_platform_factory();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (mut writer, reader) = tokio::io::duplex(16 * 1024);
    let proxy_task = tokio::spawn(async move {
        crate::cli::remote_proxy::serve_remote_proxy_with_commands(
            attached,
            &mut writer,
            cmd_rx,
            factory,
        )
        .await
    });
    let mut reader = BufReader::new(reader);

    // First line from remote proxy is `remote_ready`.
    let mut ready_line = String::new();
    reader.read_line(&mut ready_line).await.unwrap();
    let ready_json: serde_json::Value = serde_json::from_str(ready_line.trim()).unwrap();
    assert_eq!(ready_json["type"], "remote_ready");

    // Mode B default: /mnt/term is absent on remote Workstation Host.
    assert!(!cp.companion_term_status().await.unwrap().mounted);

    // Activate Tier 2 over the SAME Iroh QUIC connection.
    cmd_tx
        .send(
            json!({
                "op": "companion_activate",
                "tier": "tier2",
                "idle_timeout_secs": 900,
                "allow_apps": ["com.apple.TextEdit"],
                "tcc": { "screen_recording": true, "accessibility": true },
                "overlay_connected": true
            })
            .to_string(),
        )
        .unwrap();
    match next_event(&mut reader).await {
        CompanionBridgeEvent::CompanionReady {
            tier, transport, ..
        } => {
            assert_eq!(tier, CompanionTier::Tier2Interactive);
            assert_eq!(transport, CompanionTransportKind::IrohQuic);
        }
        other => panic!("expected CompanionReady over IrohQuic, got: {other:?}"),
    }
    let mounted_st = cp.companion_term_status().await.unwrap();
    assert!(mounted_st.mounted);
    assert_eq!(mounted_st.transport, Some(CompanionTransportKind::IrohQuic));

    // Screen lock immediately revokes `/mnt/term` on remote Workstation Host while keeping
    // the underlying remote `aP` attachment healthy.
    cmd_tx
        .send(json!({ "op": "companion_revoke", "reason": "screen_locked" }).to_string())
        .unwrap();
    match next_event(&mut reader).await {
        CompanionBridgeEvent::CompanionRevoked { reason, .. } => {
            assert_eq!(reason, "screen_locked");
        }
        other => panic!("expected CompanionRevoked(screen_locked), got: {other:?}"),
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!cp.companion_term_status().await.unwrap().mounted);
    assert!(
        !remote_shell.ls("/agent/root").await.unwrap().is_empty(),
        "revoking /mnt/term must leave remote Workstation attachment and Workstreams alive"
    );

    drop(cmd_tx);
    proxy_task.await.unwrap().unwrap();
    let _ = shutdown_tx.send(());
    server.await.unwrap().unwrap();
}

#[test]
fn companion_cli_flags_parse_and_companion_bridge_stays_hidden() {
    use crate::cli::dispatch::{Cli, Commands};
    use crate::cli::remote::{RemoteAction, RemoteArgs};
    use clap::{CommandFactory, Parser};

    let mut help = Vec::new();
    Cli::command()
        .find_subcommand_mut("remote")
        .expect("remote subcommand")
        .write_long_help(&mut help)
        .unwrap();
    let help_text = String::from_utf8(help).unwrap();
    assert!(
        !help_text.contains("companion-bridge"),
        "hidden companion-bridge leaked into remote help:\n{help_text}"
    );

    let parsed_pair = Cli::try_parse_from([
        "alan",
        "remote",
        "pair",
        "--join",
        "alan-pair-v1:abc:def:",
        "--companion",
    ])
    .unwrap();
    assert!(matches!(
        parsed_pair.command,
        Some(Commands::Remote(RemoteArgs {
            action: RemoteAction::Pair {
                join: Some(_),
                companion: true,
                ..
            }
        }))
    ));
    // `--companion` requires `--join`.
    assert!(Cli::try_parse_from(["alan", "remote", "pair", "--companion"]).is_err());

    let parsed_bridge = Cli::try_parse_from([
        "alan",
        "remote",
        "companion-bridge",
        "--runtime-dir",
        "/tmp/alan-test",
        "--label",
        "MacBook Pro",
    ])
    .unwrap();
    assert!(matches!(
        parsed_bridge.command,
        Some(Commands::Remote(RemoteArgs {
            action: RemoteAction::CompanionBridge {
                runtime_dir: Some(_),
                label: Some(ref lbl),
            }
        })) if lbl == "MacBook Pro"
    ));
}

#[tokio::test]
async fn companion_bridge_discovers_nsh_agent_manifest_and_routes_mnt_term_ui_snapshot() {
    use alan_service_manager::desktopfs::{NshAppDiscoveryManifest, UnixNshAgentBridge};
    use std::os::unix::fs::MetadataExt;
    use tokio::io::AsyncWriteExt;
    use tokio::net::UnixListener;

    let runtime = tempfile::tempdir_in("/tmp").expect("runtime tempdir");
    let nsh_dir = tempfile::tempdir_in("/tmp").expect("nsh discovery tempdir");
    let sock_path = nsh_dir.path().join("cadio.sock");
    let listener = UnixListener::bind(&sock_path).expect("bind mock nsh-agent socket");

    let nsh_server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept nsh-agent client");
        let (read_half, mut write_half) = stream.into_split();
        let mut reader = BufReader::new(read_half);
        let mut line = String::new();
        reader.read_line(&mut line).await.expect("read nsh request");
        let req: serde_json::Value = serde_json::from_str(line.trim()).expect("parse nsh request");
        assert_eq!(req["method"], "snapshot");
        let resp = json!({
            "id": req["id"],
            "ok": true,
            "result": {
                "protocol": "nsh-agent/0.3",
                "components": [
                    { "ref": "c1", "type": "button", "label": "Extrude" }
                ]
            }
        });
        let mut wire = serde_json::to_vec(&resp).expect("serialize nsh response");
        wire.push(b'\n');
        write_half
            .write_all(&wire)
            .await
            .expect("write nsh response");
        write_half.flush().await.expect("flush nsh response");
    });

    let uid = std::fs::metadata(nsh_dir.path()).expect("dir meta").uid();
    let manifest = NshAppDiscoveryManifest {
        app_id: "systems.thinksmart.cadio".to_string(),
        protocol: "nsh-agent/0.3".to_string(),
        pid: std::process::id(),
        uid,
        boot_id: Some("cadio-boot-1".to_string()),
        socket: sock_path,
        viewport_socket: None,
        started_at: Some(1_700_000_000),
    };
    std::fs::write(
        nsh_dir.path().join("app.json"),
        serde_json::to_vec_pretty(&manifest).expect("encode manifest"),
    )
    .expect("write app.json");

    // Verify `platform_factory_with_discovery_dirs` wires `UnixNshAgentBridge` with discovery dirs.
    let (ev_tx, _ev_rx) = mpsc::unbounded_channel();
    let factory_default = super::platform_factory_with_discovery_dirs(vec![nsh_dir.path().into()]);
    let (_default_platform, default_bridge) = factory_default(
        Some(1),
        false,
        Arc::new(std::sync::Mutex::new(None)),
        super::OverlayConfirmationGate::new(),
        ev_tx,
    );
    let discovered = default_bridge.discover_all().await;
    assert_eq!(discovered.len(), 1);
    assert_eq!(discovered[0].app_id, "systems.thinksmart.cadio");

    // Mount `/mnt/term` over a real AlanOsHost using the real `UnixNshAgentBridge` discovery dir.
    let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).expect("paths");
    let config = HostBootConfig::ephemeral(
        AgentProcessConfig::default(),
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    );
    let host = AlanOsHost::boot(config, paths.clone())
        .await
        .expect("boot host");
    let root_ns = host
        .live_namespace_for_pid(host.root_pid())
        .await
        .expect("personal root namespace");
    let root_shell = Shell::new(alan_ap::InProcessTransport::new(Arc::new(
        alan_kernel::MountFs::from_live_namespace(root_ns),
    )));
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        host.serve_until(async move {
            let _ = shutdown_rx.await;
        })
        .await
    });

    let platform = Arc::new(MemoryDesktopPlatform::new());
    platform.seed_app(DesktopAppRecord {
        id: "systems.thinksmart.cadio".to_string(),
        bundle_id: Some("systems.thinksmart.cadio".to_string()),
        display_name: "Cadio".to_string(),
        pid: Some(std::process::id()),
        driver: DesktopAppDriver::NshAgent,
        nsh_protocol: Some("nsh-agent/0.3".to_string()),
        allowlisted: false,
        sensitive_surface: None,
        active_window_count: 1,
    });
    let discovery_dirs =
        crate::cli::fileserver_desktop::parse_discovery_dirs(&[nsh_dir.path().to_path_buf()], None);
    let p_clone = Arc::clone(&platform);
    let bridge_factory: PlatformFactory =
        Arc::new(move |_req_id, _overlay, _trusted_overlay, _gate, _tx| {
            (
                p_clone.clone(),
                Arc::new(UnixNshAgentBridge::new(discovery_dirs.clone())),
            )
        });

    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (mut writer, reader) = tokio::io::duplex(16 * 1024);
    let bridge_paths = paths.clone();
    let bridge_task = tokio::spawn(async move {
        run_local_bridge_loop(
            bridge_paths,
            "primary-macbook".to_string(),
            cmd_rx,
            &mut writer,
            bridge_factory,
        )
        .await
    });
    let mut reader = BufReader::new(reader);

    cmd_tx
        .send(
            json!({
                "op": "companion_activate",
                "tier": "tier2",
                "idle_timeout_secs": 900,
                "allow_apps": ["systems.thinksmart.cadio"],
                "tcc": { "screen_recording": true, "accessibility": true },
                "overlay_connected": true
            })
            .to_string(),
        )
        .unwrap();
    assert!(matches!(
        next_event(&mut reader).await,
        CompanionBridgeEvent::CompanionReady {
            tier: CompanionTier::Tier2Interactive,
            ..
        }
    ));

    let snap_bytes = root_shell
        .cat("/mnt/term/ui/systems.thinksmart.cadio/snapshot")
        .await
        .expect("read nsh-agent/0.3 semantic snapshot over /mnt/term/ui/<app>");
    let snap_text = String::from_utf8(snap_bytes).expect("utf8 snapshot");
    assert!(
        snap_text.contains("nsh-agent/0.3") && snap_text.contains("Extrude"),
        "expected live nsh-agent/0.3 semantic snapshot, got: {snap_text}"
    );

    nsh_server.await.expect("join mock nsh-agent server");
    drop(cmd_tx);
    bridge_task.await.unwrap().unwrap();
    let _ = shutdown_tx.send(());
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn failed_replacement_activation_emits_error_and_revoked_after_tearing_down_previous() {
    let runtime = tempfile::tempdir_in("/tmp").expect("runtime tempdir");
    let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).expect("paths");
    let config = HostBootConfig::ephemeral(
        AgentProcessConfig::default(),
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    );
    let host = AlanOsHost::boot(config, paths.clone())
        .await
        .expect("boot host");
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        host.serve_until(async move {
            let _ = shutdown_rx.await;
        })
        .await
    });

    let (_platform, factory) = seeded_platform_factory();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (mut writer, reader) = tokio::io::duplex(16 * 1024);
    let bridge_paths = paths.clone();
    let bridge_task = tokio::spawn(async move {
        run_local_bridge_loop(
            bridge_paths,
            "primary-macbook".to_string(),
            cmd_rx,
            &mut writer,
            factory,
        )
        .await
    });
    let mut reader = BufReader::new(reader);

    // 1. Activate Tier 1 cleanly.
    cmd_tx
        .send(
            json!({
                "op": "companion_activate",
                "tier": "tier1",
                "idle_timeout_secs": 900,
                "tcc": { "screen_recording": true, "accessibility": false }
            })
            .to_string(),
        )
        .unwrap();
    assert!(matches!(
        next_event(&mut reader).await,
        CompanionBridgeEvent::CompanionReady {
            tier: CompanionTier::Tier1ReadOnly,
            ..
        }
    ));

    // 2. Shut down the Workstation Host, then attempt a replacement Tier 2 activation.
    //    Because `activate()` tears down the previous export before dialing the replacement,
    //    failing the replacement export must emit both `CompanionError` and `CompanionRevoked`
    //    so Alan.app never leaves the previous tier/overlay stuck active.
    let _ = shutdown_tx.send(());
    server.await.unwrap().unwrap();
    // Ensure the socket path is gone so re-dial fails immediately.
    let _ = std::fs::remove_file(&paths.socket);

    cmd_tx
        .send(
            json!({
                "op": "companion_activate",
                "tier": "tier2",
                "idle_timeout_secs": 900,
                "allow_apps": ["com.apple.TextEdit"],
                "tcc": { "screen_recording": true, "accessibility": true },
                "overlay_connected": true
            })
            .to_string(),
        )
        .unwrap();

    let mut saw_error = false;
    let mut saw_revoked = false;
    while !(saw_error && saw_revoked) {
        match next_event(&mut reader).await {
            CompanionBridgeEvent::CompanionError { .. } => saw_error = true,
            CompanionBridgeEvent::CompanionRevoked { reason, .. } => {
                assert_eq!(reason, "transport_disconnected");
                saw_revoked = true;
            }
            CompanionBridgeEvent::CompanionOverlay { overlay, .. } => {
                assert!(!overlay.visible);
            }
            other => panic!("unexpected event after failed replacement export: {other:?}"),
        }
    }

    drop(cmd_tx);
    bridge_task.await.unwrap().unwrap();
}

#[tokio::test]
async fn stalled_host_refresh_does_not_block_immediate_takeover_revocation() {
    use alan_service_manager::companion_term::{
        CompanionTermConfig, CompanionTermFs, spawn_companion_export,
    };
    use tokio::sync::oneshot;

    let (platform, _factory) = seeded_platform_factory();
    let term_fs = Arc::new(
        CompanionTermFs::from_platform(
            platform,
            Arc::new(MemoryNshAgentBridge::new()),
            vec!["com.apple.TextEdit".to_string()],
            CompanionTermConfig::tier2_interactive(),
        )
        .expect("build term_fs"),
    );

    // Refresher that stalls indefinitely simulating an unresponsive remote Workstation Host.
    let stalled_refresher: alan_service_manager::companion_term::CompanionActivityRefresher =
        Arc::new(|_session_id| Box::pin(std::future::pending()));

    let (client_stream, _server_stream) = tokio::io::duplex(4096);
    let (read_half, write_half) = tokio::io::split(client_stream);
    let handle = spawn_companion_export(
        Arc::clone(&term_fs),
        BufReader::new(read_half),
        write_half,
        "companion-stalled-refresh".to_string(),
        "2026-12-24T09:00:00Z".to_string(),
        stalled_refresher,
    );

    let (event_tx, mut event_rx) = mpsc::unbounded_channel();
    let runtime = tempfile::tempdir_in("/tmp").expect("runtime tempdir");
    let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).expect("paths");
    let (_platform2, factory) = seeded_platform_factory();
    let mut session = super::CompanionBridgeSession::with_platform_factory(
        super::CompanionExportTarget::Local {
            paths,
            default_device_label: "primary-macbook".to_string(),
        },
        event_tx,
        factory,
    );

    // Install active export directly with the stalled refresher.
    let (_revoked_tx, revoked_rx) = oneshot::channel();
    session.install_active_for_test(handle, Some(42), revoked_rx);

    // 1. Trigger human-presence refresh — MUST return promptly without awaiting the stalled host.
    tokio::time::timeout(
        Duration::from_millis(200),
        session.handle_command(super::CompanionBridgeCommand::CompanionTouchActivity),
    )
    .await
    .expect("CompanionTouchActivity must not block the bridge command loop");

    // 2. Immediately send Takeover revocation while host refresh is still stalled — MUST complete
    //    immediately, cancel the refresh task, revoke term_fs, and emit correlated `request_id`.
    tokio::time::timeout(
        Duration::from_millis(500),
        session.handle_command(super::CompanionBridgeCommand::CompanionRevoke {
            reason: Some("takeover".to_string()),
        }),
    )
    .await
    .expect("Takeover revocation must complete immediately despite stalled host refresh");

    assert!(term_fs.is_revoked_or_expired());
    match event_rx.recv().await.expect("revoked event") {
        CompanionBridgeEvent::CompanionRevoked { request_id, reason } => {
            assert_eq!(request_id, Some(42));
            assert_eq!(reason, "takeover");
        }
        other => panic!("expected CompanionRevoked(takeover), got: {other:?}"),
    }
}

#[tokio::test]
async fn stalled_activation_does_not_block_loop_or_immediate_takeover_revoke() {
    use tokio::net::UnixListener;

    let runtime = tempfile::tempdir_in("/tmp").expect("runtime tempdir");
    let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).expect("paths");
    if let Some(parent) = paths.socket.parent() {
        std::fs::create_dir_all(parent).expect("create socket parent dir");
    }
    // Bind a stalled Unix listener that accepts connections and never replies, simulating a
    // slow/unresponsive Workstation Host during `export_companion_term`.
    let stalled_listener = UnixListener::bind(&paths.socket).expect("bind stalled host socket");
    let stalled_server = tokio::spawn(async move {
        if let Ok((_stream, _)) = stalled_listener.accept().await {
            std::future::pending::<()>().await;
        }
    });

    let (_platform, factory) = seeded_platform_factory();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (mut writer, reader) = tokio::io::duplex(16 * 1024);
    let bridge_task = tokio::spawn(async move {
        run_local_bridge_loop(
            paths,
            "primary-macbook".to_string(),
            cmd_rx,
            &mut writer,
            factory,
        )
        .await
    });
    let mut reader = BufReader::new(reader);

    // 1. Send CompanionActivate while host is stalled; command loop MUST NOT block.
    cmd_tx
        .send(
            json!({
                "op": "companion_activate",
                "request_id": 77,
                "tier": "tier1",
                "idle_timeout_secs": 900,
                "tcc": { "screen_recording": true, "accessibility": false }
            })
            .to_string(),
        )
        .unwrap();

    // 2. Immediately send Takeover revoke while activation is stalled -> MUST cancel activation
    //    promptly and emit `CompanionRevoked` with correlated `request_id = 77`.
    cmd_tx
        .send(json!({ "op": "companion_revoke", "reason": "takeover" }).to_string())
        .unwrap();

    let ev = tokio::time::timeout(Duration::from_millis(500), next_event(&mut reader))
        .await
        .expect("revoke must complete promptly while activation is stalled");
    match ev {
        CompanionBridgeEvent::CompanionRevoked { request_id, reason } => {
            assert_eq!(request_id, Some(77));
            assert_eq!(reason, "takeover");
        }
        other => panic!("expected CompanionRevoked(takeover, 77), got: {other:?}"),
    }

    drop(cmd_tx);
    tokio::time::timeout(Duration::from_secs(2), bridge_task)
        .await
        .expect("bridge loop must shut down promptly")
        .unwrap()
        .unwrap();
    stalled_server.abort();
}

#[tokio::test]
async fn revoke_during_queued_completed_activation_tears_down_export_before_acknowledging() {
    use alan_service_manager::companion_term::{
        CompanionTermConfig, CompanionTermFs, spawn_companion_export,
    };
    use tokio::io::AsyncReadExt;

    let (platform, factory) = seeded_platform_factory();
    let term_fs = Arc::new(
        CompanionTermFs::from_platform(
            platform,
            Arc::new(MemoryNshAgentBridge::new()),
            vec!["com.apple.TextEdit".to_string()],
            CompanionTermConfig::tier2_interactive(),
        )
        .expect("build term_fs"),
    );
    let noop_refresher: alan_service_manager::companion_term::CompanionActivityRefresher =
        Arc::new(|_| Box::pin(async { Ok(String::new()) }));
    let (client_stream, mut server_stream) = tokio::io::duplex(4096);
    let (read_half, write_half) = tokio::io::split(client_stream);
    let handle = spawn_companion_export(
        Arc::clone(&term_fs),
        BufReader::new(read_half),
        write_half,
        "companion-queued-91".to_string(),
        "2026-12-24T16:00:00Z".to_string(),
        noop_refresher,
    );

    let (event_tx, mut event_rx) = mpsc::unbounded_channel();
    let runtime = tempfile::tempdir_in("/tmp").expect("runtime tempdir");
    let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).expect("paths");
    let mut session = super::CompanionBridgeSession::with_platform_factory(
        super::CompanionExportTarget::Local {
            paths,
            default_device_label: "primary-macbook".to_string(),
        },
        event_tx,
        factory,
    );

    // Queue a completed activation into `activation_rx` before `poll_pending_activation` runs,
    // then immediately process a Takeover revoke.
    session.enqueue_completed_pending_for_test(handle, Some(91));
    assert!(session.has_pending_activation());
    session
        .handle_command(super::CompanionBridgeCommand::CompanionRevoke {
            reason: Some("takeover".to_string()),
        })
        .await;

    assert!(!session.has_pending_activation());
    assert!(
        term_fs.is_revoked_or_expired(),
        "queued completed export must be revoked immediately"
    );
    // Reverse export stream must be closed so Workstation Host unmounts `/mnt/term` immediately.
    let mut buf = [0u8; 16];
    let n = tokio::time::timeout(Duration::from_millis(500), server_stream.read(&mut buf))
        .await
        .expect("reverse stream must close promptly on revoke")
        .expect("read stream");
    assert_eq!(n, 0, "reverse export stream should reach EOF on teardown");
    match event_rx.recv().await.expect("revoked event") {
        CompanionBridgeEvent::CompanionRevoked { request_id, reason } => {
            assert_eq!(request_id, Some(91));
            assert_eq!(reason, "takeover");
        }
        other => panic!("expected CompanionRevoked(takeover, 91), got: {other:?}"),
    }
}
