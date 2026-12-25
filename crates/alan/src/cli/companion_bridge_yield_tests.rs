//! Regression tests for DesktopFS Yield streaming/approval/denial/takeover-release commands
//! and cancel-safe `recv_pending_activation` handling in [`super::CompanionBridgeSession`].

use std::sync::Arc;
use std::time::Duration;

use alan_agent_engine::{AgentProcessConfig, LlmClient, MockLlmProvider, ToolRegistry};
use alan_os_host::{AlanOsHost, HostBootConfig, HostEndpointPaths};
use alan_service_manager::companion_term::{
    CompanionTermConfig, CompanionTermFs, CompanionTier, spawn_companion_export,
};
use alan_service_manager::desktopfs::{
    DesktopAppDriver, DesktopAppRecord, DesktopBounds, DesktopWindowInfo, MemoryDesktopPlatform,
    MemoryNshAgentBridge,
};
use alan_shell::Shell;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;

use super::{
    CompanionBridgeEvent, CompanionBridgeSession, CompanionExportTarget, PlatformFactory,
    run_local_bridge_loop,
};

async fn next_event<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
) -> CompanionBridgeEvent {
    let mut line = String::new();
    let n = tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line))
        .await
        .expect("timed out reading bridge event")
        .expect("read bridge event line");
    assert!(n > 0, "unexpected EOF waiting for companion bridge event");
    serde_json::from_str(line.trim())
        .unwrap_or_else(|err| panic!("failed to parse event `{}`: {err}", line.trim()))
}

#[tokio::test]
async fn companion_bridge_streams_desktop_yields_and_routes_approve_deny_and_release_takeover() {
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
    let root_ns = host
        .live_namespace_for_pid(host.root_pid())
        .await
        .expect("root namespace");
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

    // Seed TextEdit with a sensitive title so actuation emits a `SensitiveSurface` DesktopFS Yield.
    let platform = Arc::new(MemoryDesktopPlatform::new());
    platform.seed_app(DesktopAppRecord {
        id: "com.apple.TextEdit".to_string(),
        bundle_id: Some("com.apple.TextEdit".to_string()),
        display_name: "TextEdit".to_string(),
        pid: Some(4301),
        driver: DesktopAppDriver::Accessibility,
        nsh_protocol: None,
        allowlisted: false,
        sensitive_surface: None,
        active_window_count: 1,
    });
    platform.seed_window(DesktopWindowInfo {
        window_id: 731,
        app_id: "com.apple.TextEdit".to_string(),
        bundle_id: Some("com.apple.TextEdit".to_string()),
        app_name: "TextEdit".to_string(),
        title: "Enter Password - Notes".to_string(),
        bounds: DesktopBounds {
            x: 100,
            y: 100,
            width: 600,
            height: 400,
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
    assert!(matches!(
        next_event(&mut reader).await,
        CompanionBridgeEvent::CompanionReady {
            tier: CompanionTier::Tier2Interactive,
            ..
        }
    ));

    // 1. Trigger a sensitive-surface actuation -> bridge emits `CompanionYields` with pending yield!
    let act_payload = br#"{"action":"type_text","text":"hello"}"#;
    assert!(
        root_shell
            .write("/mnt/term/ui/com.apple.TextEdit/act", act_payload)
            .await
            .is_err()
    );
    let first_yield_id = loop {
        match next_event(&mut reader).await {
            CompanionBridgeEvent::CompanionYields { pending_yields, .. }
                if !pending_yields.is_empty() =>
            {
                break pending_yields[0].yield_id.clone();
            }
            CompanionBridgeEvent::CompanionOverlay { .. }
            | CompanionBridgeEvent::CompanionYields { .. } => continue,
            other => panic!("unexpected event waiting for CompanionYields: {other:?}"),
        }
    };

    // 2. Deny the yield over the bridge -> emits `CompanionYieldResolved { approved: false }`.
    cmd_tx
        .send(
            json!({
                "op": "companion_deny_yield",
                "yield_id": first_yield_id
            })
            .to_string(),
        )
        .unwrap();
    loop {
        match next_event(&mut reader).await {
            CompanionBridgeEvent::CompanionYieldResolved {
                yield_id, approved, ..
            } => {
                assert_eq!(yield_id, first_yield_id);
                assert!(!approved);
                break;
            }
            CompanionBridgeEvent::CompanionYields { .. }
            | CompanionBridgeEvent::CompanionOverlay { .. } => continue,
            other => panic!("unexpected event waiting for deny resolution: {other:?}"),
        }
    }

    // 3. Re-trigger actuation -> approve over the bridge -> retry with `human_yield_approval_id` succeeds!
    assert!(
        root_shell
            .write("/mnt/term/ui/com.apple.TextEdit/act", act_payload)
            .await
            .is_err()
    );
    let second_yield_id = loop {
        match next_event(&mut reader).await {
            CompanionBridgeEvent::CompanionYields { pending_yields, .. }
                if !pending_yields.is_empty() =>
            {
                break pending_yields[0].yield_id.clone();
            }
            CompanionBridgeEvent::CompanionOverlay { .. }
            | CompanionBridgeEvent::CompanionYields { .. } => continue,
            other => panic!("unexpected event waiting for second CompanionYields: {other:?}"),
        }
    };
    cmd_tx
        .send(
            json!({
                "op": "companion_approve_yield",
                "yield_id": second_yield_id
            })
            .to_string(),
        )
        .unwrap();
    loop {
        match next_event(&mut reader).await {
            CompanionBridgeEvent::CompanionYieldResolved {
                yield_id, approved, ..
            } => {
                assert_eq!(yield_id, second_yield_id);
                assert!(approved);
                break;
            }
            CompanionBridgeEvent::CompanionYields { .. }
            | CompanionBridgeEvent::CompanionOverlay { .. } => continue,
            other => panic!("unexpected event waiting for approve resolution: {other:?}"),
        }
    }
    let approved_act = json!({
        "action": "type_text",
        "text": "hello",
        "human_yield_approval_id": second_yield_id
    })
    .to_string();
    root_shell
        .write(
            "/mnt/term/ui/com.apple.TextEdit/act",
            approved_act.as_bytes(),
        )
        .await
        .expect("approved DesktopFS yield must allow exact retried action");

    // 4. Send `companion_release_takeover` -> emits `CompanionTakeoverReleased`.
    cmd_tx
        .send(json!({ "op": "companion_release_takeover" }).to_string())
        .unwrap();
    loop {
        match next_event(&mut reader).await {
            CompanionBridgeEvent::CompanionTakeoverReleased { .. } => break,
            CompanionBridgeEvent::CompanionOverlay { .. }
            | CompanionBridgeEvent::CompanionYields { .. } => continue,
            other => panic!("unexpected event waiting for CompanionTakeoverReleased: {other:?}"),
        }
    }

    drop(cmd_tx);
    bridge_task.await.unwrap().unwrap();
    let _ = shutdown_tx.send(());
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn recv_pending_activation_is_cancel_safe_under_select() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    let term_fs = Arc::new(
        CompanionTermFs::from_platform(
            platform,
            Arc::new(MemoryNshAgentBridge::new()),
            Vec::<String>::new(),
            CompanionTermConfig::tier1_read_only(),
        )
        .unwrap(),
    );
    let noop_refresher: alan_service_manager::companion_term::CompanionActivityRefresher =
        Arc::new(|_| Box::pin(async { Ok(String::new()) }));
    let (client_stream, _server_stream) = tokio::io::duplex(4096);
    let (read_half, write_half) = tokio::io::split(client_stream);
    let handle = spawn_companion_export(
        Arc::clone(&term_fs),
        BufReader::new(read_half),
        write_half,
        "companion-cancel-safe".to_string(),
        "2026-12-25T00:00:00Z".to_string(),
        noop_refresher,
    );

    let (event_tx, mut event_rx) = mpsc::unbounded_channel();
    let runtime = tempfile::tempdir_in("/tmp").expect("runtime tempdir");
    let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).expect("paths");
    let factory: PlatformFactory = Arc::new(|_, _, _, _, _| {
        (
            Arc::new(MemoryDesktopPlatform::new()),
            Arc::new(MemoryNshAgentBridge::new()),
        )
    });
    let mut session = CompanionBridgeSession::with_platform_factory(
        CompanionExportTarget::Local {
            paths,
            default_device_label: "primary-macbook".to_string(),
        },
        event_tx,
        factory,
    );
    session.enqueue_completed_pending_for_test(handle, Some(55));

    // Drop `recv_pending_activation()` mid-select when an earlier biased branch wins:
    // the queued delivery MUST stay intact in `activation_rx` and not leak or vanish!
    let other_won = tokio::select! {
        biased;
        _ = std::future::ready(()) => true,
        _ = session.recv_pending_activation() => {
            panic!("biased ready branch must win first");
        }
    };
    assert!(other_won);
    assert!(session.has_pending_activation());

    // Subsequent poll receives the intact delivery and completes cleanly.
    let delivery = tokio::time::timeout(Duration::from_secs(2), session.recv_pending_activation())
        .await
        .expect("queued activation still present after select cancellation")
        .expect("Some(delivery)");
    session.finish_pending_activation(delivery).await;
    assert!(session.is_active());
    match event_rx.recv().await.expect("ready event") {
        CompanionBridgeEvent::CompanionReady { request_id, .. } => {
            assert_eq!(request_id, Some(55));
        }
        other => panic!("expected CompanionReady(55), got: {other:?}"),
    }
    session.shutdown().await;
}
