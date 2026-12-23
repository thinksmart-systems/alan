//! Targeted regression tests for canonical `nsh-agent/0.3` error handling, stale PID discovery,
//! screen/snapshot sensitivity & Takeover gating, coordinate-click bounds enforcement, and
//! drop-safe overlay cleanup.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use alan_ap::{ErrorCode, Fid, FileServer, InProcessTransport, OpenMode};
use alan_kernel::{Access, MountFs, Namespace};
use base64::Engine as _;
use serde_json::json;

use super::*;

static NEXT_SEC_FID: AtomicU64 = AtomicU64::new(9000);

fn next_fid() -> Fid {
    Fid::new(NEXT_SEC_FID.fetch_add(1, Ordering::Relaxed))
}

async fn walk_path(fs: &dyn FileServer, path: &str) -> Result<Fid, ErrorCode> {
    let fid = next_fid();
    let names: Vec<String> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    fs.walk(Fid::ROOT, fid, &names).await?;
    Ok(fid)
}

async fn read_path(fs: &dyn FileServer, path: &str) -> Result<Vec<u8>, ErrorCode> {
    let fid = walk_path(fs, path).await?;
    fs.open(fid, OpenMode::Read).await?;
    let mut out = Vec::new();
    let mut offset = 0u64;
    loop {
        let chunk = fs.read(fid, offset, 4096).await?;
        if chunk.is_empty() {
            break;
        }
        offset += chunk.len() as u64;
        out.extend_from_slice(&chunk);
    }
    fs.clunk(fid).await?;
    Ok(out)
}

async fn write_and_clunk(fs: &dyn FileServer, path: &str, data: &[u8]) -> Result<(), ErrorCode> {
    let fid = walk_path(fs, path).await?;
    fs.open(fid, OpenMode::Write).await?;
    fs.write(fid, 0, data).await?;
    fs.clunk(fid).await
}

fn mk_app(id: &str, name: &str, pid: u32) -> DesktopAppRecord {
    DesktopAppRecord {
        id: id.to_string(),
        bundle_id: Some(id.to_string()),
        display_name: name.to_string(),
        pid: Some(pid),
        driver: DesktopAppDriver::Accessibility,
        nsh_protocol: None,
        allowlisted: false,
        sensitive_surface: None,
        active_window_count: 1,
    }
}

fn mk_window(
    window_id: u64,
    app_id: &str,
    app_name: &str,
    title: &str,
    bounds: DesktopBounds,
    focused: bool,
) -> DesktopWindowInfo {
    DesktopWindowInfo {
        window_id,
        app_id: app_id.to_string(),
        bundle_id: Some(app_id.to_string()),
        app_name: app_name.to_string(),
        title: title.to_string(),
        bounds,
        focused,
        visible: true,
        driver: DesktopAppDriver::Accessibility,
    }
}

fn mount_rw(fs: Arc<DesktopFs>) -> MountFs {
    let mut ns = Namespace::new();
    ns.mount(
        DESKTOP_MOUNT_PATH,
        InProcessTransport::new(fs),
        Access::ReadWrite,
    );
    MountFs::new(ns)
}

#[tokio::test]
async fn nsh_agent_failed_step_results_fail_closed_and_never_report_completed() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    let bridge = Arc::new(MemoryNshAgentBridge::new());
    platform.seed_app(mk_app("alan-gui", "Alan", 101));
    bridge.register_app("alan-gui", json!({ "components": [] }));
    bridge.set_act_response(
        "alan-gui",
        json!({
            "ok": false,
            "results": [{
                "ok": false,
                "error": "denied",
                "detail": "channel policy denied control"
            }]
        }),
    );

    let desktop = Arc::new(DesktopFs::new(
        platform,
        bridge,
        DesktopFsConfig::new().with_allowlisted_apps(["alan-gui"]),
    ));
    let mount = mount_rw(desktop);

    let body = serde_json::to_vec(&json!({
        "action": "press",
        "target_ref": "alan.yield.approve"
    }))
    .unwrap();
    assert_eq!(
        write_and_clunk(&mount, "/mnt/desktop/apps/alan-gui/act", &body)
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    let receipt: DesktopActionReceipt = serde_json::from_slice(
        &read_path(&mount, "/mnt/desktop/apps/alan-gui/act")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(receipt.outcome, DesktopActionOutcome::Denied);
    assert!(receipt.message.contains("denied"));
}

#[tokio::test]
async fn screen_and_snapshot_block_background_sensitive_windows_list_errors_and_takeover() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    let bridge = Arc::new(MemoryNshAgentBridge::new());
    platform.seed_app(mk_app("com.apple.TextEdit", "TextEdit", 201));
    platform.seed_window(mk_window(
        1,
        "com.apple.TextEdit",
        "TextEdit",
        "Notes.txt",
        DesktopBounds {
            x: 0,
            y: 0,
            width: 400,
            height: 400,
        },
        true,
    ));
    // Non-focused visible Keychain Access window on screen must still block `/mnt/desktop/screen`.
    platform.seed_window(mk_window(
        2,
        "com.apple.keychainaccess",
        "Keychain Access",
        "login keychain",
        DesktopBounds {
            x: 500,
            y: 0,
            width: 400,
            height: 400,
        },
        false,
    ));

    let desktop = Arc::new(DesktopFs::new(
        platform.clone(),
        bridge,
        DesktopFsConfig::new().with_allowlisted_apps(["com.apple.TextEdit"]),
    ));
    let mount = mount_rw(desktop.clone());

    assert_eq!(
        read_path(&mount, "/mnt/desktop/screen").await.unwrap_err(),
        ErrorCode::NoAccess
    );

    // Allowlisted app displaying a sensitive dialog gates even `apps/<id>/snapshot`.
    let dialog_platform = Arc::new(MemoryDesktopPlatform::new());
    dialog_platform.seed_app(mk_app("com.apple.TextEdit", "TextEdit", 202));
    dialog_platform.seed_window(mk_window(
        3,
        "com.apple.TextEdit",
        "TextEdit",
        "Touch ID Authentication Required",
        DesktopBounds {
            x: 100,
            y: 100,
            width: 300,
            height: 200,
        },
        true,
    ));
    let dialog_desktop = Arc::new(DesktopFs::new(
        dialog_platform.clone(),
        Arc::new(MemoryNshAgentBridge::new()),
        DesktopFsConfig::new().with_allowlisted_apps(["com.apple.TextEdit"]),
    ));
    let dialog_mount = mount_rw(dialog_desktop.clone());
    assert_eq!(
        read_path(
            &dialog_mount,
            "/mnt/desktop/apps/com.apple.TextEdit/snapshot"
        )
        .await
        .unwrap_err(),
        ErrorCode::NoAccess
    );
    assert_eq!(dialog_platform.accessibility_snapshot_calls(), 0);

    // `list_windows()` errors fail closed on BOTH `screen` and `snapshot`.
    let err_platform = Arc::new(MemoryDesktopPlatform::new());
    err_platform.seed_app(mk_app("com.apple.TextEdit", "TextEdit", 203));
    err_platform.set_list_windows_error(Some(DesktopBackendError::new(
        ErrorCode::Io,
        "simulated WindowServer failure",
    )));
    let err_desktop = Arc::new(DesktopFs::new(
        err_platform,
        Arc::new(MemoryNshAgentBridge::new()),
        DesktopFsConfig::new().with_allowlisted_apps(["com.apple.TextEdit"]),
    ));
    let err_mount = mount_rw(err_desktop);
    assert_eq!(
        read_path(&err_mount, "/mnt/desktop/screen")
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    assert_eq!(
        read_path(&err_mount, "/mnt/desktop/apps/com.apple.TextEdit/snapshot")
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );

    // Active Takeover blocks `apps/<id>/snapshot` as well as `screen` and `act`.
    let clean_platform = Arc::new(MemoryDesktopPlatform::new());
    clean_platform.seed_app(mk_app("com.apple.TextEdit", "TextEdit", 204));
    clean_platform.seed_window(mk_window(
        4,
        "com.apple.TextEdit",
        "TextEdit",
        "Clean.txt",
        DesktopBounds {
            x: 10,
            y: 10,
            width: 300,
            height: 300,
        },
        true,
    ));
    let takeover_desktop = Arc::new(DesktopFs::new(
        clean_platform,
        Arc::new(MemoryNshAgentBridge::new()),
        DesktopFsConfig::new().with_allowlisted_apps(["com.apple.TextEdit"]),
    ));
    let takeover_mount = mount_rw(takeover_desktop.clone());
    assert!(
        read_path(&takeover_mount, "/mnt/desktop/screen")
            .await
            .is_ok()
    );
    assert!(
        read_path(
            &takeover_mount,
            "/mnt/desktop/apps/com.apple.TextEdit/snapshot"
        )
        .await
        .is_ok()
    );
    let _ = takeover_desktop.trigger_takeover("user hotkey").await;
    assert_eq!(
        read_path(
            &takeover_mount,
            "/mnt/desktop/apps/com.apple.TextEdit/snapshot"
        )
        .await
        .unwrap_err(),
        ErrorCode::NoAccess
    );
}

#[tokio::test]
async fn coordinate_clicks_enforce_target_window_bounds_and_allow_in_bounds_clicks() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    platform.seed_app(mk_app("com.apple.TextEdit", "TextEdit", 301));
    platform.seed_window(mk_window(
        10,
        "com.apple.TextEdit",
        "TextEdit",
        "Draft.txt",
        DesktopBounds {
            x: 100,
            y: 100,
            width: 200,
            height: 200,
        },
        true,
    ));
    platform.seed_window(mk_window(
        11,
        "com.apple.Terminal",
        "Terminal",
        "zsh",
        DesktopBounds {
            x: 400,
            y: 100,
            width: 300,
            height: 300,
        },
        false,
    ));

    let desktop = Arc::new(DesktopFs::new(
        platform.clone(),
        Arc::new(MemoryNshAgentBridge::new()),
        DesktopFsConfig::new().with_allowlisted_apps(["com.apple.TextEdit"]),
    ));
    let mount = mount_rw(desktop);

    // Clicking outside TextEdit bounds onto Terminal fails closed.
    let outside = serde_json::to_vec(&json!({
        "action": "click",
        "point": { "x": 450, "y": 150 }
    }))
    .unwrap();
    assert_eq!(
        write_and_clunk(&mount, "/mnt/desktop/apps/com.apple.TextEdit/act", &outside)
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    assert!(platform.recorded_accessibility_actions().is_empty());

    // A background browser window BEHIND the foreground TextEdit window must NOT block
    // legitimate coordinate clicks inside the foreground TextEdit area.
    platform.seed_window(mk_window(
        13,
        "com.apple.Safari",
        "Safari",
        "Docs",
        DesktopBounds {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        },
        false,
    ));
    let inside = serde_json::to_vec(&json!({
        "action": "click",
        "point": { "x": 150, "y": 180 }
    }))
    .unwrap();
    write_and_clunk(&mount, "/mnt/desktop/apps/com.apple.TextEdit/act", &inside)
        .await
        .unwrap();
    assert_eq!(platform.recorded_accessibility_actions().len(), 1);

    // A foreground unallowlisted floating window IN FRONT of TextEdit covering `(150, 180)`
    // must block coordinate clicks so clicks cannot land on the unallowlisted app.
    platform.seed_window_front(mk_window(
        12,
        "com.example.floating",
        "FloatingHelper",
        "Always On Top",
        DesktopBounds {
            x: 120,
            y: 120,
            width: 100,
            height: 100,
        },
        false,
    ));
    assert_eq!(
        write_and_clunk(&mount, "/mnt/desktop/apps/com.apple.TextEdit/act", &inside)
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    assert_eq!(platform.recorded_accessibility_actions().len(), 1);
}

#[tokio::test]
async fn dropped_actuation_future_cleans_up_overlay_and_active_actuations() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    platform.seed_app(mk_app("com.apple.TextEdit", "TextEdit", 401));
    platform.seed_window(mk_window(
        20,
        "com.apple.TextEdit",
        "TextEdit",
        "Draft.txt",
        DesktopBounds {
            x: 10,
            y: 10,
            width: 300,
            height: 300,
        },
        true,
    ));
    platform.set_action_delay(Some(Duration::from_secs(30)));

    let desktop = Arc::new(DesktopFs::new(
        platform.clone(),
        Arc::new(MemoryNshAgentBridge::new()),
        DesktopFsConfig::new().with_allowlisted_apps(["com.apple.TextEdit"]),
    ));
    let overlay_rx = desktop.subscribe_overlay();
    let mount = Arc::new(mount_rw(desktop));

    let body = serde_json::to_vec(&json!({ "action": "focus" })).unwrap();
    let mount_bg = mount.clone();
    let handle = tokio::spawn(async move {
        let _ = write_and_clunk(
            mount_bg.as_ref(),
            "/mnt/desktop/apps/com.apple.TextEdit/act",
            &body,
        )
        .await;
    });

    tokio::time::timeout(Duration::from_secs(2), platform.wait_for_action_start())
        .await
        .expect("actuation started");
    assert!(overlay_rx.borrow().visible);

    // Simulate `SupervisedFileserver` timeout dropping the in-flight future.
    handle.abort();
    let _ = handle.await;
    tokio::task::yield_now().await;

    assert!(!overlay_rx.borrow().visible);
    let status: DesktopStatusSnapshot = serde_json::from_slice(
        &read_path(mount.as_ref(), "/mnt/desktop/status")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(status.active_actuations, 0);
    assert!(!status.overlay.visible);
}

#[cfg(unix)]
#[tokio::test]
async fn unix_nsh_bridge_ignores_stale_dead_pid_discovery_manifest() {
    let dir = tempfile::Builder::new()
        .prefix("alan-stale-nsh-")
        .tempdir_in("/tmp")
        .unwrap();
    let socket_path = dir.path().join("control.sock");
    let _listener = tokio::net::UnixListener::bind(&socket_path).unwrap();

    let uid = String::from_utf8(
        std::process::Command::new("id")
            .arg("-u")
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .parse::<u32>()
    .unwrap();
    let stale_manifest = NshAppDiscoveryManifest {
        app_id: "stale-app".to_string(),
        protocol: "nsh-agent/0.3".to_string(),
        pid: 999_999_999,
        uid,
        boot_id: Some("dead-boot".to_string()),
        socket: socket_path,
        viewport_socket: None,
        started_at: Some(1_700_000_000),
    };
    std::fs::write(
        dir.path().join("app.json"),
        serde_json::to_vec_pretty(&stale_manifest).unwrap(),
    )
    .unwrap();

    let bridge = UnixNshAgentBridge::new(vec![dir.path().to_path_buf()]);
    assert!(
        bridge.discover_all().await.is_empty(),
        "stale dead-PID app.json must be ignored"
    );
}

#[tokio::test]
async fn screen_capture_enforces_app_allowlist_and_requires_explicit_full_screen_grant() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    platform.seed_app(mk_app("com.apple.TextEdit", "TextEdit", 10));
    platform.seed_app(mk_app("com.example.private", "PrivateNotes", 20));
    platform.seed_window(mk_window(
        101,
        "com.apple.TextEdit",
        "TextEdit",
        "Allowed Doc",
        DesktopBounds {
            x: 10,
            y: 10,
            width: 400,
            height: 300,
        },
        false,
    ));
    platform.seed_window(mk_window(
        999,
        "com.example.private",
        "PrivateNotes",
        "Unallowlisted Secret Notes",
        DesktopBounds {
            x: 500,
            y: 10,
            width: 400,
            height: 300,
        },
        true,
    ));
    let allowed_window_png = b"\x89PNG\r\n\x1a\nTEXTEDIT-ONLY-PIXELS".to_vec();
    platform.seed_window_capture(
        101,
        DesktopScreenCapture {
            format: "png".to_string(),
            mime_type: "image/png".to_string(),
            width: 400,
            height: 300,
            captured_at: "2026-12-23T00:00:00Z".to_string(),
            bytes: allowed_window_png.clone(),
        },
    );

    // 1. Empty allowlist with default fail-closed full-screen posture must deny `/mnt/desktop/screen`
    //    without capturing any pixels.
    let empty_desktop = Arc::new(DesktopFs::new(
        platform.clone(),
        Arc::new(MemoryNshAgentBridge::new()),
        DesktopFsConfig::new(),
    ));
    let empty_mount = mount_rw(empty_desktop);
    assert_eq!(
        read_path(&empty_mount, "/mnt/desktop/screen")
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    assert!(
        platform.recorded_screen_captures().is_empty(),
        "empty allowlist must fail closed before calling capture_screen"
    );

    // 2. Allowlist containing only TextEdit must capture ONLY window 101 (never whole-screen `None`
    //    and never unallowlisted window 999's pixels).
    let scoped_desktop = Arc::new(DesktopFs::new(
        platform.clone(),
        Arc::new(MemoryNshAgentBridge::new()),
        DesktopFsConfig::new().with_allowlisted_apps(["com.apple.TextEdit"]),
    ));
    let scoped_mount = mount_rw(scoped_desktop);
    let screen: DesktopScreenPayload = serde_json::from_slice(
        &read_path(&scoped_mount, "/mnt/desktop/screen")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(screen.capture_scope, "window");
    assert_eq!(screen.captured_window_id, Some(101));
    assert_eq!(
        screen.data_base64,
        base64::engine::general_purpose::STANDARD.encode(&allowed_window_png)
    );
    assert_eq!(platform.recorded_screen_captures(), vec![Some(101)]);

    // 3. Explicit Host whole-screen grant enables full-screen capture (`None`) while still
    //    blocking whenever a sensitive credential surface becomes visible.
    let full_desktop = Arc::new(DesktopFs::new(
        platform.clone(),
        Arc::new(MemoryNshAgentBridge::new()),
        DesktopFsConfig::new()
            .with_allowlisted_apps(["com.apple.TextEdit"])
            .with_allow_full_screen_capture(true),
    ));
    let full_mount = mount_rw(full_desktop);
    let full_screen: DesktopScreenPayload =
        serde_json::from_slice(&read_path(&full_mount, "/mnt/desktop/screen").await.unwrap())
            .unwrap();
    assert_eq!(full_screen.capture_scope, "full_screen");
    assert_eq!(full_screen.captured_window_id, None);
    assert_eq!(platform.recorded_screen_captures(), vec![Some(101), None]);

    // Adding a visible Keychain Access window still blocks even explicit full-screen capture.
    platform.seed_window(mk_window(
        500,
        "com.apple.keychainaccess",
        "Keychain Access",
        "login",
        DesktopBounds {
            x: 1000,
            y: 10,
            width: 300,
            height: 200,
        },
        false,
    ));
    assert_eq!(
        read_path(&full_mount, "/mnt/desktop/screen")
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
}

#[tokio::test]
async fn tainted_and_sensitive_nsh_confirm_token_approvals_compose_without_loop() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    platform.seed_app(mk_app("alan-gui", "Alan", 70));
    let nsh = Arc::new(MemoryNshAgentBridge::new());
    nsh.register_app(
        "alan-gui",
        json!({ "elements": [{ "ref": "btn-delete", "role": "button", "label": "Delete" }] }),
    );
    nsh.require_confirm_token("alan-gui", "tok-compose-777");

    // Flow A: Context starts tainted. Human approves taint Yield, bridge then requests
    // `ConfirmTokenRequired`, human approves that Yield, and retrying with the single
    // `ConfirmTokenRequired` approval ID completes cleanly without an endless loop.
    let desktop = Arc::new(DesktopFs::new(
        platform.clone(),
        nsh.clone(),
        DesktopFsConfig::new()
            .with_allowlisted_apps(["alan-gui"])
            .with_context_tainted(true),
    ));
    let mount = mount_rw(desktop.clone());

    let act_raw = serde_json::to_vec(&json!({
        "action": "press",
        "target_ref": "btn-delete"
    }))
    .unwrap();
    assert_eq!(
        write_and_clunk(&mount, "/mnt/desktop/apps/alan-gui/act", &act_raw)
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    let receipt_taint: DesktopActionReceipt = serde_json::from_slice(
        &read_path(&mount, "/mnt/desktop/apps/alan-gui/act")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(receipt_taint.outcome, DesktopActionOutcome::YieldRequired);
    let taint_yield = receipt_taint.yield_request.expect("taint yield");
    assert_eq!(taint_yield.kind, DesktopYieldKind::TaintedContext);

    desktop.approve_yield(&taint_yield.yield_id).await.unwrap();

    // Retry with approved taint Yield -> bridge returns `confirmToken` -> mints ConfirmTokenRequired.
    let retry_after_taint = serde_json::to_vec(&json!({
        "action": "press",
        "target_ref": "btn-delete",
        "human_yield_approval_id": taint_yield.yield_id
    }))
    .unwrap();
    assert_eq!(
        write_and_clunk(&mount, "/mnt/desktop/apps/alan-gui/act", &retry_after_taint)
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    let receipt_confirm: DesktopActionReceipt = serde_json::from_slice(
        &read_path(&mount, "/mnt/desktop/apps/alan-gui/act")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(receipt_confirm.outcome, DesktopActionOutcome::YieldRequired);
    assert!(
        !serde_json::to_string(&receipt_confirm)
            .unwrap()
            .contains("tok-compose-777"),
        "raw confirmToken must stay redacted from receipt"
    );
    let confirm_yield = receipt_confirm.yield_request.expect("confirm yield");
    assert_eq!(confirm_yield.kind, DesktopYieldKind::ConfirmTokenRequired);

    desktop
        .approve_yield(&confirm_yield.yield_id)
        .await
        .unwrap();

    // Retrying with the approved `ConfirmTokenRequired` ID must satisfy BOTH gates and succeed.
    let retry_after_confirm = serde_json::to_vec(&json!({
        "action": "press",
        "target_ref": "btn-delete",
        "human_yield_approval_id": confirm_yield.yield_id
    }))
    .unwrap();
    write_and_clunk(
        &mount,
        "/mnt/desktop/apps/alan-gui/act",
        &retry_after_confirm,
    )
    .await
    .expect("approved confirmToken retry must compose with prior taint approval");
    let done: DesktopActionReceipt = serde_json::from_slice(
        &read_path(&mount, "/mnt/desktop/apps/alan-gui/act")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(done.outcome, DesktopActionOutcome::Completed);

    // Replaying the consumed approval ID must fail closed (strictly single-use).
    assert_eq!(
        write_and_clunk(
            &mount,
            "/mnt/desktop/apps/alan-gui/act",
            &retry_after_confirm,
        )
        .await
        .unwrap_err(),
        ErrorCode::NoAccess
    );

    // Flow B: Context becomes tainted AFTER a `ConfirmTokenRequired` yield was issued on a
    // clean context. Retrying with only the confirm approval fails closed without burning it,
    // and supplying both distinct grants via `human_yield_approval_ids` completes cleanly.
    desktop.set_context_tainted(false).await;
    assert_eq!(
        write_and_clunk(&mount, "/mnt/desktop/apps/alan-gui/act", &act_raw)
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    let clean_confirm: DesktopActionReceipt = serde_json::from_slice(
        &read_path(&mount, "/mnt/desktop/apps/alan-gui/act")
            .await
            .unwrap(),
    )
    .unwrap();
    let confirm_id_b = clean_confirm.yield_request.unwrap().yield_id;
    desktop.approve_yield(&confirm_id_b).await.unwrap();

    // Context turns tainted before retry!
    desktop.set_context_tainted(true).await;
    let confirm_only = serde_json::to_vec(&json!({
        "action": "press",
        "target_ref": "btn-delete",
        "human_yield_approval_id": confirm_id_b
    }))
    .unwrap();
    assert_eq!(
        write_and_clunk(&mount, "/mnt/desktop/apps/alan-gui/act", &confirm_only)
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    let late_taint: DesktopActionReceipt = serde_json::from_slice(
        &read_path(&mount, "/mnt/desktop/apps/alan-gui/act")
            .await
            .unwrap(),
    )
    .unwrap();
    let late_taint_yield = late_taint.yield_request.unwrap();
    assert_eq!(late_taint_yield.kind, DesktopYieldKind::TaintedContext);
    desktop
        .approve_yield(&late_taint_yield.yield_id)
        .await
        .unwrap();

    let combined = serde_json::to_vec(&json!({
        "action": "press",
        "target_ref": "btn-delete",
        "human_yield_approval_ids": [late_taint_yield.yield_id, confirm_id_b]
    }))
    .unwrap();
    write_and_clunk(&mount, "/mnt/desktop/apps/alan-gui/act", &combined)
        .await
        .expect("distinct taint + confirmToken grants supplied together must compose");
    let final_done: DesktopActionReceipt = serde_json::from_slice(
        &read_path(&mount, "/mnt/desktop/apps/alan-gui/act")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(final_done.outcome, DesktopActionOutcome::Completed);
}

#[tokio::test]
async fn window_id_cannot_bypass_sensitive_dialog_yield_gate() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    platform.seed_app(mk_app("com.apple.TextEdit", "TextEdit", 88));
    platform.seed_window(mk_window(
        101,
        "com.apple.TextEdit",
        "TextEdit",
        "Notes.txt",
        DesktopBounds {
            x: 10,
            y: 10,
            width: 500,
            height: 400,
        },
        false,
    ));
    platform.seed_window(mk_window(
        102,
        "com.apple.TextEdit",
        "TextEdit",
        "Enter Password to Unlock Document",
        DesktopBounds {
            x: 120,
            y: 120,
            width: 300,
            height: 180,
        },
        true,
    ));

    let desktop = Arc::new(DesktopFs::new(
        platform.clone(),
        Arc::new(MemoryNshAgentBridge::new()),
        DesktopFsConfig::new().with_allowlisted_apps(["com.apple.TextEdit"]),
    ));
    let mount = mount_rw(desktop);

    // 1. Supplying a nonexistent `window_id` must fail closed (never bypass the sensitive dialog).
    let bogus_wid = serde_json::to_vec(&json!({
        "action": "type_text",
        "text": "secret",
        "window_id": 999_999
    }))
    .unwrap();
    assert_eq!(
        write_and_clunk(
            &mount,
            "/mnt/desktop/apps/com.apple.TextEdit/act",
            &bogus_wid
        )
        .await
        .unwrap_err(),
        ErrorCode::NoAccess
    );
    assert!(platform.recorded_accessibility_actions().is_empty());

    // 2. Supplying the non-sensitive sibling `window_id` (101) must STILL gate behind
    //    `SensitiveSurface` Yield because `type_text` targets the app's active focus.
    let sibling_wid = serde_json::to_vec(&json!({
        "action": "type_text",
        "text": "secret",
        "window_id": 101
    }))
    .unwrap();
    assert_eq!(
        write_and_clunk(
            &mount,
            "/mnt/desktop/apps/com.apple.TextEdit/act",
            &sibling_wid
        )
        .await
        .unwrap_err(),
        ErrorCode::NoAccess
    );
    let receipt: DesktopActionReceipt = serde_json::from_slice(
        &read_path(&mount, "/mnt/desktop/apps/com.apple.TextEdit/act")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(receipt.outcome, DesktopActionOutcome::YieldRequired);
    assert_eq!(
        receipt.yield_request.as_ref().unwrap().kind,
        DesktopYieldKind::SensitiveSurface
    );
    assert!(platform.recorded_accessibility_actions().is_empty());
}

#[tokio::test]
async fn revoking_app_during_pre_dispatch_checks_aborts_action_before_backend() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    platform.seed_app(mk_app("com.apple.TextEdit", "TextEdit", 91));
    platform.seed_window(mk_window(
        201,
        "com.apple.TextEdit",
        "TextEdit",
        "Doc.txt",
        DesktopBounds {
            x: 0,
            y: 0,
            width: 500,
            height: 400,
        },
        true,
    ));
    platform.set_secure_input_probe_delay(Some(Duration::from_millis(80)));

    let desktop = Arc::new(DesktopFs::new(
        platform.clone(),
        Arc::new(MemoryNshAgentBridge::new()),
        DesktopFsConfig::new().with_allowlisted_apps(["com.apple.TextEdit"]),
    ));
    let mount = Arc::new(mount_rw(desktop.clone()));
    let act_body = serde_json::to_vec(&json!({ "action": "focus" })).unwrap();
    let mount_bg = mount.clone();
    let act_task = tokio::spawn(async move {
        write_and_clunk(
            mount_bg.as_ref(),
            "/mnt/desktop/apps/com.apple.TextEdit/act",
            &act_body,
        )
        .await
    });

    tokio::time::timeout(
        Duration::from_secs(2),
        platform.wait_for_secure_input_probe_start(),
    )
    .await
    .expect("action entered pre-dispatch secure-input check");

    // Revoke the app grant while the action is mid-check; revocation must abort before dispatch.
    assert!(desktop.disallow_app("com.apple.TextEdit").await);
    let act_err = act_task
        .await
        .expect("task joined")
        .expect_err("revoked app action must fail closed");
    assert_eq!(act_err, ErrorCode::NoAccess);
    assert!(
        platform.recorded_accessibility_actions().is_empty(),
        "revoked app action must never reach backend dispatch"
    );
}

#[tokio::test]
async fn post_dispatch_transport_error_preserves_unknown_outcome_for_caller_inspection() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    platform.seed_app(mk_app("alan-gui", "Alan", 92));
    let nsh = Arc::new(MemoryNshAgentBridge::new());
    nsh.register_app("alan-gui", json!({ "elements": [] }));
    nsh.set_act_error(
        "alan-gui",
        Some(DesktopBackendError::new(
            ErrorCode::Io,
            "nsh IPC read timed out after dispatch",
        )),
    );

    let desktop = Arc::new(DesktopFs::new(
        platform,
        nsh,
        DesktopFsConfig::new().with_allowlisted_apps(["alan-gui"]),
    ));
    let mount = mount_rw(desktop);
    let act_body = serde_json::to_vec(&json!({
        "action": "press",
        "target_ref": "btn-submit"
    }))
    .unwrap();
    assert_eq!(
        write_and_clunk(&mount, "/mnt/desktop/apps/alan-gui/act", &act_body)
            .await
            .unwrap_err(),
        ErrorCode::Io
    );
    let receipt: DesktopActionReceipt = serde_json::from_slice(
        &read_path(&mount, "/mnt/desktop/apps/alan-gui/act")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(receipt.outcome, DesktopActionOutcome::UnknownOutcome);
    assert!(
        receipt.message.contains("apps/alan-gui/snapshot"),
        "unknown-outcome receipt must direct caller to inspect snapshot before retrying: {}",
        receipt.message
    );
}
