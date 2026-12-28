//! Concurrency, mid-flight revocation, EOF/cached-read probe coalescing, and Wave 1
//! regression tests for [`super::DesktopFs`].

use std::collections::BTreeMap;
use std::time::Duration;

use super::*;

#[tokio::test]
async fn revoking_app_while_initial_screen_capture_is_in_flight_fails_closed() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    platform.seed_app(DesktopAppRecord {
        id: "com.apple.TextEdit".to_string(),
        bundle_id: Some("com.apple.TextEdit".to_string()),
        display_name: "TextEdit".to_string(),
        pid: Some(801),
        driver: DesktopAppDriver::Accessibility,
        nsh_protocol: None,
        allowlisted: false,
        sensitive_surface: None,
        active_window_count: 1,
    });
    platform.seed_window(DesktopWindowInfo {
        window_id: 801,
        app_id: "com.apple.TextEdit".to_string(),
        bundle_id: Some("com.apple.TextEdit".to_string()),
        app_name: "TextEdit".to_string(),
        title: "SecretDraft.txt".to_string(),
        bounds: DesktopBounds {
            x: 0,
            y: 0,
            width: 400,
            height: 300,
        },
        focused: true,
        visible: true,
        driver: DesktopAppDriver::Accessibility,
    });
    platform.set_capture_screen_delay(Some(Duration::from_millis(80)));

    let desktop = Arc::new(DesktopFs::new(
        platform.clone(),
        Arc::new(MemoryNshAgentBridge::new()),
        DesktopFsConfig::new().with_allowlisted_apps(["com.apple.TextEdit"]),
    ));
    let fid = Fid::new(42);
    desktop
        .walk(Fid::ROOT, fid, &["screen".to_string()])
        .await
        .unwrap();
    desktop.open(fid, OpenMode::Read).await.unwrap();

    let desktop_bg = desktop.clone();
    let read_task = tokio::spawn(async move { desktop_bg.read(fid, 0, 4096).await });

    tokio::time::timeout(
        Duration::from_secs(2),
        platform.wait_for_capture_screen_start(),
    )
    .await
    .expect("screen capture entered backend wait");

    // Revoke the app while `capture_screen` is mid-flight (after pre-capture checks passed).
    assert!(desktop.disallow_app("com.apple.TextEdit").await);
    let err = read_task
        .await
        .expect("read task joined")
        .expect_err("revocation during capture must reject captured bytes");
    assert_eq!(err, ErrorCode::NoAccess);
    // Subsequent nonzero-offset read must also fail closed (no snapshot installed).
    assert_eq!(
        desktop.read(fid, 1, 64).await.unwrap_err(),
        ErrorCode::NoAccess
    );
    desktop.clunk(fid).await.unwrap();
}

#[tokio::test]
async fn set_allowlist_removing_app_cancels_in_flight_actuation() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    platform.seed_app(DesktopAppRecord {
        id: "com.apple.TextEdit".to_string(),
        bundle_id: Some("com.apple.TextEdit".to_string()),
        display_name: "TextEdit".to_string(),
        pid: Some(802),
        driver: DesktopAppDriver::Accessibility,
        nsh_protocol: None,
        allowlisted: false,
        sensitive_surface: None,
        active_window_count: 1,
    });
    platform.set_action_delay(Some(Duration::from_secs(5)));

    let desktop = Arc::new(DesktopFs::new(
        platform.clone(),
        Arc::new(MemoryNshAgentBridge::new()),
        DesktopFsConfig::new().with_allowlisted_apps(["com.apple.TextEdit"]),
    ));
    let fid = Fid::new(43);
    desktop
        .walk(
            Fid::ROOT,
            fid,
            &[
                "apps".to_string(),
                "com.apple.TextEdit".to_string(),
                "act".to_string(),
            ],
        )
        .await
        .unwrap();
    desktop.open(fid, OpenMode::Write).await.unwrap();
    desktop
        .write(fid, 0, br#"{"action":"focus"}"#)
        .await
        .unwrap();

    let desktop_bg = desktop.clone();
    let act_task = tokio::spawn(async move { desktop_bg.clunk(fid).await });
    tokio::time::timeout(Duration::from_secs(2), platform.wait_for_action_start())
        .await
        .expect("actuation entered backend");

    // Replacing the allowlist without TextEdit must immediately cancel in-flight actuation.
    desktop.set_allowlist(["com.apple.Notes"]).await.unwrap();
    let err = act_task
        .await
        .expect("joined")
        .expect_err("removed app actuation must cancel");
    assert_eq!(err, ErrorCode::NoAccess);
    assert!(platform.cancel_calls() >= 1);
    assert!(platform.recorded_accessibility_actions().is_empty());
}

#[tokio::test]
async fn takeover_after_nsh_ipc_dispatch_preserves_unknown_outcome() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    platform.seed_app(DesktopAppRecord {
        id: "alan-gui".to_string(),
        bundle_id: Some("alan-gui".to_string()),
        display_name: "Alan".to_string(),
        pid: Some(803),
        driver: DesktopAppDriver::NshAgent,
        nsh_protocol: Some("nsh-agent/0.3".to_string()),
        allowlisted: false,
        sensitive_surface: None,
        active_window_count: 1,
    });
    let nsh = Arc::new(MemoryNshAgentBridge::new());
    nsh.register_app("alan-gui", serde_json::json!({ "elements": [] }));
    nsh.set_action_delay(Some(Duration::from_secs(5)));

    let desktop = Arc::new(DesktopFs::new(
        platform,
        nsh.clone(),
        DesktopFsConfig::new().with_allowlisted_apps(["alan-gui"]),
    ));
    let act_fid = Fid::new(44);
    desktop
        .walk(
            Fid::ROOT,
            act_fid,
            &[
                "apps".to_string(),
                "alan-gui".to_string(),
                "act".to_string(),
            ],
        )
        .await
        .unwrap();
    desktop.open(act_fid, OpenMode::Write).await.unwrap();
    desktop
        .write(act_fid, 0, br#"{"action":"press","target_ref":"btn-send"}"#)
        .await
        .unwrap();

    let desktop_bg = desktop.clone();
    let act_task = tokio::spawn(async move { desktop_bg.clunk(act_fid).await });
    tokio::time::timeout(Duration::from_secs(2), nsh.wait_for_act_start())
        .await
        .expect("nsh IPC request dispatched");

    let _ = desktop.trigger_takeover("hotkey after ipc dispatch").await;
    let err = act_task
        .await
        .expect("joined")
        .expect_err("takeover during nsh IPC must fail closed");
    assert_eq!(err, ErrorCode::NoAccess);

    // Receipt must preserve `UnknownOutcome` and guide snapshot inspection before retrying.
    let read_fid = Fid::new(45);
    desktop
        .walk(
            Fid::ROOT,
            read_fid,
            &[
                "apps".to_string(),
                "alan-gui".to_string(),
                "act".to_string(),
            ],
        )
        .await
        .unwrap();
    desktop.open(read_fid, OpenMode::Read).await.unwrap();
    let raw = desktop.read(read_fid, 0, 8192).await.unwrap();
    desktop.clunk(read_fid).await.unwrap();
    let receipt: DesktopActionReceipt = serde_json::from_slice(&raw).unwrap();
    assert_eq!(receipt.outcome, DesktopActionOutcome::UnknownOutcome);
    assert!(
        receipt.message.contains("apps/alan-gui/snapshot"),
        "post-dispatch nsh Takeover must guide caller to inspect snapshot: {}",
        receipt.message
    );
}

#[tokio::test]
async fn pending_and_approved_yield_maps_are_capped_at_64_entries() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    platform.seed_app(DesktopAppRecord {
        id: "com.apple.TextEdit".to_string(),
        bundle_id: Some("com.apple.TextEdit".to_string()),
        display_name: "TextEdit".to_string(),
        pid: Some(910),
        driver: DesktopAppDriver::Accessibility,
        nsh_protocol: None,
        allowlisted: false,
        sensitive_surface: None,
        active_window_count: 1,
    });
    platform.seed_window(DesktopWindowInfo {
        window_id: 910,
        app_id: "com.apple.TextEdit".to_string(),
        bundle_id: Some("com.apple.TextEdit".to_string()),
        app_name: "TextEdit".to_string(),
        title: "Enter Password - Vault".to_string(),
        bounds: DesktopBounds {
            x: 0,
            y: 0,
            width: 600,
            height: 400,
        },
        focused: true,
        visible: true,
        driver: DesktopAppDriver::Accessibility,
    });

    let desktop = Arc::new(DesktopFs::new(
        platform,
        Arc::new(MemoryNshAgentBridge::new()),
        DesktopFsConfig::new().with_allowlisted_apps(["com.apple.TextEdit"]),
    ));
    let shell = alan_shell::Shell::new(alan_ap::InProcessTransport::new(desktop.clone()));

    let mut yield_ids = Vec::new();
    for i in 0..70 {
        let payload = format!(r#"{{"action":"type_text","text":"item-{i}"}}"#);
        assert_eq!(
            shell
                .write("/apps/com.apple.TextEdit/act", payload.as_bytes())
                .await,
            Err(ErrorCode::NoAccess)
        );
        let receipt: DesktopActionReceipt =
            serde_json::from_slice(&shell.cat("/apps/com.apple.TextEdit/act").await.unwrap())
                .unwrap();
        yield_ids.push(
            receipt
                .yield_request
                .expect("sensitive yield_request")
                .yield_id,
        );
    }

    {
        let state = desktop.state.lock().await;
        assert_eq!(state.pending_yields.len(), 64);
        assert!(state.pending_confirm_tokens.len() <= 64);
        assert!(state.pending_satisfied_kinds.len() <= 64);
        assert!(!state.pending_yields.contains_key(&yield_ids[0]));
        assert!(state.pending_yields.contains_key(&yield_ids[69]));
    }

    // Approve 70 distinct yields via the state helper and verify approved_yields caps at 64.
    let mut state = desktop.state.lock().await;
    for i in 0..70 {
        state.record_approved_yield(
            format!("approved-{i}"),
            super::tree::ApprovedYieldGrant {
                seq: 0,
                app_key: "com.apple.textedit".to_string(),
                kind: DesktopYieldKind::SensitiveSurface,
                action_fingerprint: format!("fp-{i}"),
                confirm_tokens: BTreeMap::new(),
                satisfied_prior_kinds: Vec::new(),
            },
        );
    }
    assert_eq!(state.approved_yields.len(), 64);
    assert!(!state.approved_yields.contains_key("approved-0"));
    assert!(state.approved_yields.contains_key("approved-69"));
}

#[tokio::test]
async fn global_visible_sensitive_window_blocks_elevated_auth_and_gates_actuation_on_other_app() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    platform.seed_app(DesktopAppRecord {
        id: "com.apple.TextEdit".to_string(),
        bundle_id: Some("com.apple.TextEdit".to_string()),
        display_name: "TextEdit".to_string(),
        pid: Some(920),
        driver: DesktopAppDriver::Accessibility,
        nsh_protocol: None,
        allowlisted: false,
        sensitive_surface: None,
        active_window_count: 1,
    });
    platform.seed_window(DesktopWindowInfo {
        window_id: 920,
        app_id: "com.apple.TextEdit".to_string(),
        bundle_id: Some("com.apple.TextEdit".to_string()),
        app_name: "TextEdit".to_string(),
        title: "CleanNotes.txt".to_string(),
        bounds: DesktopBounds {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        },
        focused: true,
        visible: true,
        driver: DesktopAppDriver::Accessibility,
    });
    // Seed an elevated macOS authentication dialog (`SecurityAgent`) belonging to another app.
    platform.seed_window(DesktopWindowInfo {
        window_id: 999,
        app_id: "com.apple.SecurityAgent".to_string(),
        bundle_id: Some("com.apple.SecurityAgent".to_string()),
        app_name: "SecurityAgent".to_string(),
        title: "Authenticate".to_string(),
        bounds: DesktopBounds {
            x: 200,
            y: 200,
            width: 400,
            height: 200,
        },
        focused: false,
        visible: true,
        driver: DesktopAppDriver::Accessibility,
    });

    let desktop = Arc::new(DesktopFs::new(
        platform.clone(),
        Arc::new(MemoryNshAgentBridge::new()),
        DesktopFsConfig::new().with_allowlisted_apps(["com.apple.TextEdit"]),
    ));
    let shell = alan_shell::Shell::new(alan_ap::InProcessTransport::new(desktop.clone()));

    // Visible SecurityAgent MUST hard-block actuation (Denied, zero yields created).
    assert_eq!(
        shell
            .write("/apps/com.apple.TextEdit/act", br#"{"action":"focus"}"#)
            .await,
        Err(ErrorCode::NoAccess)
    );
    let denied: DesktopActionReceipt =
        serde_json::from_slice(&shell.cat("/apps/com.apple.TextEdit/act").await.unwrap()).unwrap();
    assert_eq!(denied.outcome, DesktopActionOutcome::Denied);
    assert!(denied.yield_request.is_none());
    assert!(desktop.subscribe_yields().borrow().is_empty());

    // Replace with a non-elevated sensitive window (1Password) -> actuation on TextEdit gates
    // behind a `SensitiveSurface` Yield instead of silently firing while a vault is visible.
    let platform2 = Arc::new(MemoryDesktopPlatform::new());
    platform2.seed_app(DesktopAppRecord {
        id: "com.apple.TextEdit".to_string(),
        bundle_id: Some("com.apple.TextEdit".to_string()),
        display_name: "TextEdit".to_string(),
        pid: Some(921),
        driver: DesktopAppDriver::Accessibility,
        nsh_protocol: None,
        allowlisted: false,
        sensitive_surface: None,
        active_window_count: 1,
    });
    platform2.seed_window(DesktopWindowInfo {
        window_id: 921,
        app_id: "com.apple.TextEdit".to_string(),
        bundle_id: Some("com.apple.TextEdit".to_string()),
        app_name: "TextEdit".to_string(),
        title: "CleanNotes.txt".to_string(),
        bounds: DesktopBounds {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        },
        focused: true,
        visible: true,
        driver: DesktopAppDriver::Accessibility,
    });
    platform2.seed_window(DesktopWindowInfo {
        window_id: 922,
        app_id: "com.1password.1password".to_string(),
        bundle_id: Some("com.1password.1password".to_string()),
        app_name: "1Password".to_string(),
        title: "Personal Vault".to_string(),
        bounds: DesktopBounds {
            x: 50,
            y: 50,
            width: 500,
            height: 400,
        },
        focused: false,
        visible: true,
        driver: DesktopAppDriver::Accessibility,
    });
    let desktop2 = Arc::new(DesktopFs::new(
        platform2,
        Arc::new(MemoryNshAgentBridge::new()),
        DesktopFsConfig::new().with_allowlisted_apps(["com.apple.TextEdit"]),
    ));
    let shell2 = alan_shell::Shell::new(alan_ap::InProcessTransport::new(desktop2.clone()));
    assert_eq!(
        shell2
            .write("/apps/com.apple.TextEdit/act", br#"{"action":"focus"}"#)
            .await,
        Err(ErrorCode::NoAccess)
    );
    let gated: DesktopActionReceipt =
        serde_json::from_slice(&shell2.cat("/apps/com.apple.TextEdit/act").await.unwrap()).unwrap();
    assert_eq!(gated.outcome, DesktopActionOutcome::YieldRequired);
    let yid = gated
        .yield_request
        .expect("global sensitive surface yield_request")
        .yield_id;
    let yields = desktop2.subscribe_yields().borrow().clone();
    assert_eq!(yields.len(), 1);
    assert_eq!(yields[0].yield_id, yid);
    assert_eq!(yields[0].kind, DesktopYieldKind::SensitiveSurface);
}

#[tokio::test]
async fn cached_multichunk_reads_short_circuit_eof_and_coalesce_platform_probes() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    platform.seed_app(DesktopAppRecord {
        id: "com.apple.TextEdit".to_string(),
        bundle_id: Some("com.apple.TextEdit".to_string()),
        display_name: "TextEdit".to_string(),
        pid: Some(930),
        driver: DesktopAppDriver::Accessibility,
        nsh_protocol: None,
        allowlisted: false,
        sensitive_surface: None,
        active_window_count: 1,
    });
    platform.seed_window(DesktopWindowInfo {
        window_id: 930,
        app_id: "com.apple.TextEdit".to_string(),
        bundle_id: Some("com.apple.TextEdit".to_string()),
        app_name: "TextEdit".to_string(),
        title: "Large.txt".to_string(),
        bounds: DesktopBounds {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        },
        focused: true,
        visible: true,
        driver: DesktopAppDriver::Accessibility,
    });
    let mut big_png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    big_png.resize(64 * 1024, 0x42);
    platform.seed_window_capture(
        930,
        DesktopScreenCapture {
            format: "png".to_string(),
            mime_type: "image/png".to_string(),
            width: 800,
            height: 600,
            captured_at: "2026-12-25T00:00:00Z".to_string(),
            bytes: big_png,
        },
    );

    let desktop = Arc::new(DesktopFs::new(
        platform.clone(),
        Arc::new(MemoryNshAgentBridge::new()),
        DesktopFsConfig::new().with_allowlisted_apps(["com.apple.TextEdit"]),
    ));
    let fid = Fid::new(93);
    desktop
        .walk(Fid::ROOT, fid, &["screen".to_string()])
        .await
        .unwrap();
    desktop.open(fid, OpenMode::Read).await.unwrap();

    let mut offset = 0u64;
    let mut chunks = 0usize;
    loop {
        let chunk = desktop.read(fid, offset, 4096).await.unwrap();
        if chunk.is_empty() {
            break;
        }
        offset += chunk.len() as u64;
        chunks += 1;
    }
    // Extra EOF read must also short-circuit without platform probes.
    assert!(
        desktop
            .read(fid, offset + 1024, 4096)
            .await
            .unwrap()
            .is_empty()
    );
    desktop.clunk(fid).await.unwrap();

    assert!(
        chunks > 16,
        "expected multi-chunk read, got {chunks} chunks"
    );
    assert_eq!(
        platform.list_windows_calls(),
        1,
        "multi-chunk /screen read must probe windows once, not per chunk"
    );
    assert_eq!(platform.list_apps_calls(), 0);
    assert_eq!(platform.secure_input_calls(), 1);

    // Multi-chunk app snapshot read must coalesce pre-capture + capture `list_windows` to 1 call.
    let snap_fid = Fid::new(94);
    desktop
        .walk(
            Fid::ROOT,
            snap_fid,
            &[
                "apps".to_string(),
                "com.apple.TextEdit".to_string(),
                "snapshot".to_string(),
            ],
        )
        .await
        .unwrap();
    desktop.open(snap_fid, OpenMode::Read).await.unwrap();
    let before_win_calls = platform.list_windows_calls();
    let before_sec_calls = platform.secure_input_calls();
    let mut snap_off = 0u64;
    loop {
        let chunk = desktop.read(snap_fid, snap_off, 32).await.unwrap();
        if chunk.is_empty() {
            break;
        }
        snap_off += chunk.len() as u64;
    }
    desktop.clunk(snap_fid).await.unwrap();
    assert_eq!(
        platform.list_windows_calls() - before_win_calls,
        1,
        "snapshot read must coalesce duplicate list_windows calls into a single probe"
    );
    assert_eq!(platform.secure_input_calls() - before_sec_calls, 1);
}

#[tokio::test]
async fn concurrent_actuation_overlay_guard_keeps_overlay_visible_until_last_finishes() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    for (id, name, pid) in [
        ("com.apple.TextEdit", "TextEdit", 940),
        ("com.apple.Notes", "Notes", 941),
    ] {
        platform.seed_app(DesktopAppRecord {
            id: id.to_string(),
            bundle_id: Some(id.to_string()),
            display_name: name.to_string(),
            pid: Some(pid),
            driver: DesktopAppDriver::Accessibility,
            nsh_protocol: None,
            allowlisted: false,
            sensitive_surface: None,
            active_window_count: 1,
        });
    }
    let nsh = Arc::new(MemoryNshAgentBridge::new());
    nsh.register_app("alan-gui", serde_json::json!({ "elements": [] }));
    nsh.set_action_delay(Some(Duration::from_millis(120)));
    platform.seed_app(DesktopAppRecord {
        id: "alan-gui".to_string(),
        bundle_id: Some("alan-gui".to_string()),
        display_name: "Alan".to_string(),
        pid: Some(942),
        driver: DesktopAppDriver::NshAgent,
        nsh_protocol: Some("nsh-agent/0.3".to_string()),
        allowlisted: false,
        sensitive_surface: None,
        active_window_count: 1,
    });

    let desktop = Arc::new(DesktopFs::new(
        platform.clone(),
        nsh.clone(),
        DesktopFsConfig::new().with_allowlisted_apps(["com.apple.TextEdit", "alan-gui"]),
    ));

    // Launch slow NSH actuation first, then run a fast Accessibility actuation while it is in flight.
    let d1 = desktop.clone();
    let slow_task = tokio::spawn(async move {
        let shell = alan_shell::Shell::new(alan_ap::InProcessTransport::new(d1));
        shell
            .write(
                "/apps/alan-gui/act",
                br#"{"action":"press","target_ref":"btn-send"}"#,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), nsh.wait_for_act_start())
        .await
        .expect("slow nsh actuation entered");
    assert!(desktop.subscribe_overlay().borrow().visible);

    let fast_shell = alan_shell::Shell::new(alan_ap::InProcessTransport::new(desktop.clone()));
    fast_shell
        .write("/apps/com.apple.TextEdit/act", br#"{"action":"focus"}"#)
        .await
        .expect("fast overlapping actuation succeeds");

    // Fast actuation dropped its guard while slow actuation is still running -> overlay MUST stay visible!
    assert!(
        !slow_task.is_finished(),
        "slow actuation should still be running"
    );
    assert!(
        desktop.subscribe_overlay().borrow().visible,
        "dropping one ActuationOverlayGuard must not hide overlay while another actuation is active"
    );

    slow_task.await.unwrap().unwrap();
    // Once the final actuation finishes, overlay hides cleanly.
    tokio::time::sleep(Duration::from_millis(25)).await;
    assert!(!desktop.subscribe_overlay().borrow().visible);
}

#[tokio::test]
async fn desktopfs_rejects_write_exclusive_on_read_only_nodes() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    platform.seed_app(DesktopAppRecord {
        id: "com.apple.TextEdit".to_string(),
        bundle_id: Some("com.apple.TextEdit".to_string()),
        display_name: "TextEdit".to_string(),
        pid: Some(950),
        driver: DesktopAppDriver::Accessibility,
        nsh_protocol: None,
        allowlisted: false,
        sensitive_surface: None,
        active_window_count: 1,
    });
    let desktop = Arc::new(DesktopFs::new(
        platform,
        Arc::new(MemoryNshAgentBridge::new()),
        DesktopFsConfig::new().with_allowlisted_apps(["com.apple.TextEdit"]),
    ));

    for (idx, path) in [
        vec!["status"],
        vec!["screen"],
        vec!["apps", "com.apple.TextEdit", "meta.json"],
        vec!["apps", "com.apple.TextEdit", "snapshot"],
    ]
    .into_iter()
    .enumerate()
    {
        let fid = Fid::new(200 + idx as u64);
        let segs: Vec<String> = path.into_iter().map(String::from).collect();
        desktop.walk(Fid::ROOT, fid, &segs).await.unwrap();
        assert_eq!(
            desktop.open(fid, OpenMode::WriteExclusive).await,
            Err(ErrorCode::NoAccess),
            "WriteExclusive must be rejected on read-only DesktopFs node {segs:?}"
        );
        desktop.clunk(fid).await.unwrap();
    }
}

#[tokio::test]
async fn unavailable_platform_reports_unverifiable_secure_input_and_fails_closed() {
    use super::platform::UnavailableDesktopPlatform;
    use super::types::{
        DesktopActionOutcome, DesktopActionReceipt, DesktopBounds, DesktopSnapshot,
        DesktopStatusSnapshot, DesktopWindowInfo, SecureInputState,
    };

    // 1. UnavailableDesktopPlatform truthfully reports `Unverifiable` while keeping
    //    `secure_input_active == false` (reserved for positively attested active secure input)
    //    and blocking OS-wide capture (`check_secure_input_active()` == true) unless opted in.
    let nsh = Arc::new(MemoryNshAgentBridge::new());
    nsh.register_app(
        "alan-gui",
        serde_json::json!({
            "components": [{ "ref": "btn-ok", "role": "button", "label": "OK", "enabled": true }]
        }),
    );
    let default_desktop = Arc::new(DesktopFs::new(
        Arc::new(UnavailableDesktopPlatform),
        nsh.clone(),
        DesktopFsConfig::new().with_allowlisted_apps(["alan-gui"]),
    ));
    assert!(default_desktop.check_secure_input_active().await.unwrap());
    let shell = alan_shell::Shell::new(alan_ap::InProcessTransport::new(default_desktop.clone()));
    let status: DesktopStatusSnapshot =
        serde_json::from_slice(&shell.cat("/status").await.unwrap()).unwrap();
    assert_eq!(status.secure_input_state, SecureInputState::Unverifiable);
    assert!(!status.secure_input_active);

    // OS-wide screen capture fails closed under Unverifiable, while in-app `nsh-agent/0.3`
    // semantic snapshots (which enforce secret non-interference in-app) remain readable.
    assert_eq!(shell.cat("/screen").await.unwrap_err(), ErrorCode::NoAccess);
    let nsh_snap: DesktopSnapshot =
        serde_json::from_slice(&shell.cat("/apps/alan-gui/snapshot").await.unwrap()).unwrap();
    assert_eq!(nsh_snap.driver, DesktopAppDriver::NshAgent);
    assert_eq!(nsh_snap.elements.len(), 1);

    // 2. Under `Unverifiable` on a platform with OS screen/Accessibility support:
    //    screen capture and Accessibility snapshot/act fail closed by default,
    //    `allow_unverified_secure_input = true` unblocks `Unverifiable`, and `Active`
    //    still hard-blocks every surface including `nsh-agent/0.3`.
    let mem = Arc::new(MemoryDesktopPlatform::new());
    mem.set_secure_input_state(SecureInputState::Unverifiable);
    mem.seed_app(DesktopAppRecord {
        id: "com.example.Notes".to_string(),
        bundle_id: Some("com.example.Notes".to_string()),
        display_name: "Notes".to_string(),
        pid: Some(901),
        driver: DesktopAppDriver::Accessibility,
        nsh_protocol: None,
        allowlisted: false,
        sensitive_surface: None,
        active_window_count: 1,
    });
    mem.seed_window(DesktopWindowInfo {
        window_id: 501,
        app_id: "com.example.Notes".to_string(),
        bundle_id: Some("com.example.Notes".to_string()),
        app_name: "Notes".to_string(),
        title: "Scratchpad".to_string(),
        bounds: DesktopBounds {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        },
        visible: true,
        focused: true,
        driver: DesktopAppDriver::Accessibility,
    });

    let gated = Arc::new(DesktopFs::new(
        mem.clone(),
        nsh.clone(),
        DesktopFsConfig::new().with_allowlisted_apps(["com.example.Notes", "alan-gui"]),
    ));
    let gated_shell = alan_shell::Shell::new(alan_ap::InProcessTransport::new(gated.clone()));
    assert_eq!(
        gated_shell.cat("/screen").await.unwrap_err(),
        ErrorCode::NoAccess
    );
    assert_eq!(
        gated_shell
            .cat("/apps/com.example.Notes/snapshot")
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    assert_eq!(
        gated_shell
            .write("/apps/com.example.Notes/act", br#"{"action":"focus"}"#)
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    let ax_receipt: DesktopActionReceipt = serde_json::from_slice(
        &gated_shell
            .cat("/apps/com.example.Notes/act")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        ax_receipt.outcome,
        DesktopActionOutcome::SuspendedSecureInput
    );

    let mut opt_in_cfg =
        DesktopFsConfig::new().with_allowlisted_apps(["com.example.Notes", "alan-gui"]);
    opt_in_cfg.allow_unverified_secure_input = true;
    let opt_in = Arc::new(DesktopFs::new(mem.clone(), nsh, opt_in_cfg));
    assert!(!opt_in.check_secure_input_active().await.unwrap());
    let opt_in_shell = alan_shell::Shell::new(alan_ap::InProcessTransport::new(opt_in.clone()));
    assert!(opt_in_shell.cat("/screen").await.is_ok());
    assert!(
        opt_in_shell
            .cat("/apps/com.example.Notes/snapshot")
            .await
            .is_ok()
    );

    // Positive `Active` secure input hard-blocks even with opt-in and even for `nsh-agent/0.3`.
    mem.set_secure_input_state(SecureInputState::Active);
    assert!(opt_in.check_secure_input_active().await.unwrap());
    assert_eq!(
        opt_in_shell
            .cat("/apps/alan-gui/snapshot")
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
}
