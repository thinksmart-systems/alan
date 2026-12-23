//! Targeted regression tests for canonical `nsh-agent/0.3` error handling, stale PID discovery,
//! screen/snapshot sensitivity & Takeover gating, coordinate-click bounds enforcement, and
//! drop-safe overlay cleanup.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use alan_ap::{ErrorCode, Fid, FileServer, InProcessTransport, OpenMode};
use alan_kernel::{Access, MountFs, Namespace};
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

    // Clicking strictly inside TextEdit bounds succeeds cleanly.
    let inside = serde_json::to_vec(&json!({
        "action": "click",
        "point": { "x": 150, "y": 180 }
    }))
    .unwrap();
    write_and_clunk(&mount, "/mnt/desktop/apps/com.apple.TextEdit/act", &inside)
        .await
        .unwrap();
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
