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
    let factory: PlatformFactory =
        Arc::new(move |_overlay_connected, _tx| (p_clone.clone(), nsh.clone()));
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
        CompanionBridgeEvent::CompanionError { reason } => {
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
        CompanionBridgeEvent::CompanionRevoked { reason } => {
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
            CompanionBridgeEvent::CompanionOverlay { overlay } => {
                assert!(!overlay.visible, "overlay must hide on idle timeout");
            }
            CompanionBridgeEvent::CompanionRevoked { reason } => {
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
        .issue_remote_pair_token(60, Some("mac-mini-workstation".to_string()))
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
        CompanionBridgeEvent::CompanionRevoked { reason } => {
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
