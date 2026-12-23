use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use alan_ap::{ErrorCode, Fid, FileServer, InProcessTransport, OpenMode};
use alan_kernel::{Access, MountFs, Namespace};
use serde_json::json;

use super::*;

static NEXT_TEST_FID: AtomicU64 = AtomicU64::new(500);

fn next_fid() -> Fid {
    Fid::new(NEXT_TEST_FID.fetch_add(1, Ordering::Relaxed))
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

fn sample_app(id: &str, bundle_id: Option<&str>, name: &str, pid: u32) -> DesktopAppRecord {
    DesktopAppRecord {
        id: id.to_string(),
        bundle_id: bundle_id.map(ToOwned::to_owned),
        display_name: name.to_string(),
        pid: Some(pid),
        driver: DesktopAppDriver::Accessibility,
        nsh_protocol: None,
        allowlisted: false,
        sensitive_surface: None,
        active_window_count: 1,
    }
}

fn sample_window(
    window_id: u64,
    app_id: &str,
    bundle_id: Option<&str>,
    app_name: &str,
    title: &str,
    focused: bool,
) -> DesktopWindowInfo {
    DesktopWindowInfo {
        window_id,
        app_id: app_id.to_string(),
        bundle_id: bundle_id.map(ToOwned::to_owned),
        app_name: app_name.to_string(),
        title: title.to_string(),
        bounds: DesktopBounds {
            x: 100,
            y: 120,
            width: 800,
            height: 600,
        },
        focused,
        visible: true,
        driver: DesktopAppDriver::Accessibility,
    }
}

fn mount_desktop(fs: Arc<DesktopFs>, access: Access) -> MountFs {
    let mut ns = Namespace::new();
    ns.mount(DESKTOP_MOUNT_PATH, InProcessTransport::new(fs), access);
    MountFs::new(ns)
}

#[tokio::test]
async fn prefers_nsh_agent_semantic_bridge_over_accessibility_and_enforces_confirm_token() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    let bridge = Arc::new(MemoryNshAgentBridge::new());

    platform.seed_app(sample_app(
        "alan-gui",
        Some("systems.thinksmart.alan"),
        "Alan",
        101,
    ));
    platform.seed_window(sample_window(
        10,
        "alan-gui",
        Some("systems.thinksmart.alan"),
        "Alan",
        "Alan Workspace",
        true,
    ));
    bridge.register_app(
        "alan-gui",
        json!({
            "protocol": "nsh-agent/0.3",
            "components": [
                {
                    "ref": "alan.stage.tab",
                    "role": "tabs",
                    "label": "Stage Tab",
                    "value": "diff",
                    "enabled": true,
                    "actions": ["setValue"]
                }
            ]
        }),
    );

    platform.seed_app(sample_app(
        "com.apple.TextEdit",
        Some("com.apple.TextEdit"),
        "TextEdit",
        202,
    ));
    let mut textedit_win = sample_window(
        20,
        "com.apple.TextEdit",
        Some("com.apple.TextEdit"),
        "TextEdit",
        "Notes.txt",
        false,
    );
    textedit_win.bounds.x = 1000;
    platform.seed_window(textedit_win);
    platform.seed_accessibility_elements(
        "com.apple.TextEdit",
        vec![DesktopUiElement {
            ref_id: "ax-btn-1".to_string(),
            role: "AXButton".to_string(),
            label: Some("Save".to_string()),
            value: None,
            enabled: true,
            focused: false,
            bounds: None,
            actions: vec!["press".to_string()],
        }],
    );

    let desktop = Arc::new(DesktopFs::new(
        platform.clone(),
        bridge.clone(),
        DesktopFsConfig::new().with_allowlisted_apps(["alan-gui", "com.apple.TextEdit"]),
    ));
    let mount = mount_desktop(desktop.clone(), Access::ReadWrite);

    // 1. `alan-gui` resolves to `nsh-agent/0.3` and never touches Accessibility.
    let meta: DesktopAppRecord = serde_json::from_slice(
        &read_path(&mount, "/mnt/desktop/apps/alan-gui/meta.json")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(meta.driver, DesktopAppDriver::NshAgent);
    assert_eq!(meta.nsh_protocol.as_deref(), Some("nsh-agent/0.3"));

    let snap: DesktopSnapshot = serde_json::from_slice(
        &read_path(&mount, "/mnt/desktop/apps/alan-gui/snapshot")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(snap.driver, DesktopAppDriver::NshAgent);
    assert_eq!(snap.elements.len(), 1);
    assert_eq!(snap.elements[0].ref_id, "alan.stage.tab");
    assert_eq!(bridge.snapshot_calls(), 1);
    assert_eq!(platform.accessibility_snapshot_calls(), 0);

    let act_payload = serde_json::to_vec(&json!({
        "action": "setValue",
        "target_ref": "alan.stage.tab",
        "value": "tape"
    }))
    .unwrap();
    write_and_clunk(&mount, "/mnt/desktop/apps/alan-gui/act", &act_payload)
        .await
        .unwrap();
    assert_eq!(bridge.recorded_actions().len(), 1);
    assert!(platform.recorded_accessibility_actions().is_empty());

    // Visible click-through overlay toggled on during actuation and off on completion.
    let overlay_states = platform.overlay_history();
    assert!(
        overlay_states.iter().any(|s| s.visible
            && s.click_through
            && s.active_app_id.as_deref() == Some("alan-gui")),
        "expected visible click-through overlay during nsh actuation: {overlay_states:?}"
    );
    assert!(!overlay_states.last().unwrap().visible);
    assert!(overlay_states.iter().all(|s| s.click_through));

    // 2. Non-nsh allowlisted app falls back to OS Accessibility adapter.
    let ax_snap: DesktopSnapshot = serde_json::from_slice(
        &read_path(&mount, "/mnt/desktop/apps/com.apple.TextEdit/snapshot")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(ax_snap.driver, DesktopAppDriver::Accessibility);
    assert_eq!(platform.accessibility_snapshot_calls(), 1);

    let ax_act = serde_json::to_vec(&json!({
        "action": "click",
        "point": { "x": 1150, "y": 240 }
    }))
    .unwrap();
    write_and_clunk(&mount, "/mnt/desktop/apps/com.apple.TextEdit/act", &ax_act)
        .await
        .unwrap();
    assert_eq!(platform.recorded_accessibility_actions().len(), 1);

    // 3. `nsh-agent/0.3` two-phase confirmToken challenge routes to Host human Yield,
    //    NEVER leaks the raw confirmToken into agent-readable status/receipts, and injects
    //    `steps[i].confirmToken` strictly after Host `approve_yield` is consumed.
    bridge.require_confirm_token("alan-gui", "tok-once-99");
    let err = write_and_clunk(&mount, "/mnt/desktop/apps/alan-gui/act", &act_payload)
        .await
        .unwrap_err();
    assert_eq!(err, ErrorCode::NoAccess);
    let raw_receipt = read_path(&mount, "/mnt/desktop/apps/alan-gui/act")
        .await
        .unwrap();
    let raw_receipt_text = String::from_utf8(raw_receipt.clone()).unwrap();
    assert!(
        !raw_receipt_text.contains("tok-once-99"),
        "raw confirmToken leaked into agent-readable receipt: {raw_receipt_text}"
    );
    let raw_status_text =
        String::from_utf8(read_path(&mount, "/mnt/desktop/status").await.unwrap()).unwrap();
    assert!(
        !raw_status_text.contains("tok-once-99"),
        "raw confirmToken leaked into /mnt/desktop/status: {raw_status_text}"
    );

    let receipt: DesktopActionReceipt = serde_json::from_slice(&raw_receipt).unwrap();
    assert_eq!(receipt.outcome, DesktopActionOutcome::YieldRequired);
    let yreq = receipt.yield_request.expect("confirm yield");
    assert_eq!(yreq.kind, DesktopYieldKind::ConfirmTokenRequired);
    assert!(yreq.confirm_token_required);

    // An untrusted agent supplying a forged `confirm_token` field fails deserialization closed.
    let forged_payload = serde_json::to_vec(&json!({
        "action": "setValue",
        "target_ref": "alan.stage.tab",
        "value": "tape",
        "confirm_token": "tok-once-99"
    }))
    .unwrap();
    assert_eq!(
        write_and_clunk(&mount, "/mnt/desktop/apps/alan-gui/act", &forged_payload)
            .await
            .unwrap_err(),
        ErrorCode::BadRequest
    );

    // After explicit Host approval, retrying with `human_yield_approval_id` injects per-step
    // `confirmToken` into canonical `params["steps"][0]["confirmToken"]`.
    desktop.approve_yield(&yreq.yield_id).await.unwrap();
    let confirmed_payload = serde_json::to_vec(&json!({
        "action": "setValue",
        "target_ref": "alan.stage.tab",
        "value": "tape",
        "human_yield_approval_id": yreq.yield_id,
    }))
    .unwrap();
    write_and_clunk(&mount, "/mnt/desktop/apps/alan-gui/act", &confirmed_payload)
        .await
        .unwrap();
    let recorded = bridge.recorded_actions();
    assert_eq!(recorded.len(), 2);
    assert_eq!(
        recorded[1].params["steps"][0]["confirmToken"],
        json!("tok-once-99")
    );
    assert!(recorded[1].params.get("confirmToken").is_none());
}

#[tokio::test]
async fn unallowlisted_apps_fail_closed_and_ctl_commits_on_clunk_narrowing_only() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    let bridge = Arc::new(MemoryNshAgentBridge::new());
    platform.seed_app(sample_app(
        "com.apple.TextEdit",
        Some("com.apple.TextEdit"),
        "TextEdit",
        201,
    ));
    platform.seed_window(sample_window(
        11,
        "com.apple.TextEdit",
        Some("com.apple.TextEdit"),
        "TextEdit",
        "Draft.txt",
        true,
    ));
    platform.seed_app(sample_app(
        "com.example.private-mail",
        Some("com.example.private-mail"),
        "Mail",
        202,
    ));
    platform.seed_window(sample_window(
        22,
        "com.example.private-mail",
        Some("com.example.private-mail"),
        "Mail",
        "Inbox",
        false,
    ));

    let desktop = Arc::new(DesktopFs::new(
        platform,
        bridge,
        DesktopFsConfig::new().with_allowlisted_apps(["com.apple.TextEdit"]),
    ));
    let mount = mount_desktop(desktop.clone(), Access::ReadWrite);

    let apps_listing =
        String::from_utf8(read_path(&mount, "/mnt/desktop/apps").await.unwrap()).unwrap();
    assert_eq!(apps_listing.trim(), "com.apple.TextEdit");

    let windows_listing =
        String::from_utf8(read_path(&mount, "/mnt/desktop/windows").await.unwrap()).unwrap();
    assert_eq!(windows_listing.trim(), "11");

    // Unallowlisted app and window fail closed: `DesktopFs` returns `NoAccess` directly,
    // and `MountFs` union resolution keeps the path inaccessible (`NotFound`).
    assert_eq!(
        desktop
            .walk(
                Fid::ROOT,
                next_fid(),
                &["apps".to_string(), "com.example.private-mail".to_string()],
            )
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    assert_eq!(
        desktop
            .walk(
                Fid::ROOT,
                next_fid(),
                &["windows".to_string(), "22".to_string()]
            )
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    assert_eq!(
        walk_path(&mount, "/mnt/desktop/apps/com.example.private-mail")
            .await
            .unwrap_err(),
        ErrorCode::NotFound
    );
    assert_eq!(
        walk_path(&mount, "/mnt/desktop/windows/22")
            .await
            .unwrap_err(),
        ErrorCode::NotFound
    );

    // Authority-widening ctl verbs fail closed.
    for forbidden in [
        "allow com.example.private-mail",
        "resume",
        "approve-yield desktop-yield-1",
        "overlay off",
        "taint off",
    ] {
        assert_eq!(
            write_and_clunk(&mount, "/mnt/desktop/ctl", forbidden.as_bytes())
                .await
                .unwrap_err(),
            ErrorCode::NoAccess,
            "ctl verb `{forbidden}` must fail closed"
        );
    }

    // Commit-on-clunk: partial write does not mutate allowlist until clunk.
    let ctl_fid = walk_path(&mount, "/mnt/desktop/ctl").await.unwrap();
    mount.open(ctl_fid, OpenMode::Write).await.unwrap();
    mount.write(ctl_fid, 0, b"disallow ").await.unwrap();
    // Before clunk, com.apple.TextEdit is still allowlisted.
    assert!(
        walk_path(&mount, "/mnt/desktop/apps/com.apple.TextEdit")
            .await
            .is_ok()
    );
    mount
        .write(ctl_fid, 9, b"com.apple.TextEdit\n")
        .await
        .unwrap();
    mount.clunk(ctl_fid).await.unwrap();

    // After clunk, narrowing took effect immediately.
    assert_eq!(
        desktop
            .walk(
                Fid::ROOT,
                next_fid(),
                &["apps".to_string(), "com.apple.TextEdit".to_string()],
            )
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    assert_eq!(
        walk_path(&mount, "/mnt/desktop/apps/com.apple.TextEdit")
            .await
            .unwrap_err(),
        ErrorCode::NotFound
    );
}

#[tokio::test]
async fn sensitive_surfaces_and_tainted_context_gate_behind_single_use_human_yield() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    let bridge = Arc::new(MemoryNshAgentBridge::new());

    for (idx, (id, name, pid, wid)) in [
        ("com.apple.systempreferences", "System Settings", 301, 51),
        ("com.apple.keychainaccess", "Keychain Access", 302, 52),
        ("com.1password.1password", "1Password", 303, 53),
        ("com.apple.Terminal", "Terminal", 304, 54),
        ("com.apple.TextEdit", "TextEdit", 305, 50),
    ]
    .into_iter()
    .enumerate()
    {
        platform.seed_app(sample_app(id, Some(id), name, pid));
        let title = if id == "com.apple.TextEdit" {
            "Enter Password to Unlock Document"
        } else {
            name
        };
        let mut win = sample_window(wid, id, Some(id), name, title, wid == 50);
        win.bounds.x = 100 + (idx as i32) * 900;
        platform.seed_window(win);
    }

    let desktop = Arc::new(DesktopFs::new(
        platform.clone(),
        bridge,
        DesktopFsConfig::new().with_allowlisted_apps([
            "com.apple.systempreferences",
            "com.apple.keychainaccess",
            "com.1password.1password",
            "com.apple.Terminal",
            "com.apple.TextEdit",
        ]),
    ));
    let mount = mount_desktop(desktop.clone(), Access::ReadWrite);

    // 1. Keychain Access and 1Password gate even `snapshot` reads.
    assert_eq!(
        read_path(
            &mount,
            "/mnt/desktop/apps/com.apple.keychainaccess/snapshot"
        )
        .await
        .unwrap_err(),
        ErrorCode::NoAccess
    );
    assert_eq!(
        read_path(&mount, "/mnt/desktop/apps/com.1password.1password/snapshot")
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    assert_eq!(platform.accessibility_snapshot_calls(), 0);

    // 2. System Settings, Keychain, 1Password, Terminal, and security dialog all gate `act` to Yield.
    let click_req = json!({ "action": "click", "point": { "x": 150, "y": 150 } });
    let click_bytes = serde_json::to_vec(&click_req).unwrap();
    for (idx, app_id) in [
        "com.apple.systempreferences",
        "com.apple.keychainaccess",
        "com.1password.1password",
        "com.apple.Terminal",
        "com.apple.TextEdit",
    ]
    .into_iter()
    .enumerate()
    {
        let per_app_click = serde_json::to_vec(&json!({
            "action": "click",
            "point": { "x": 150 + (idx as i32) * 900, "y": 150 }
        }))
        .unwrap();
        let path = format!("/mnt/desktop/apps/{app_id}/act");
        assert_eq!(
            write_and_clunk(&mount, &path, &per_app_click)
                .await
                .unwrap_err(),
            ErrorCode::NoAccess,
            "expected sensitive surface `{app_id}` to require human Yield"
        );
        let receipt: DesktopActionReceipt =
            serde_json::from_slice(&read_path(&mount, &path).await.unwrap()).unwrap();
        assert_eq!(receipt.outcome, DesktopActionOutcome::YieldRequired);
        assert_eq!(
            receipt.yield_request.as_ref().unwrap().kind,
            DesktopYieldKind::SensitiveSurface
        );
    }
    assert!(platform.recorded_accessibility_actions().is_empty());

    // 3. Approving one specific System Settings Yield executes that single action and cannot replay.
    let sys_receipt: DesktopActionReceipt = serde_json::from_slice(
        &read_path(&mount, "/mnt/desktop/apps/com.apple.systempreferences/act")
            .await
            .unwrap(),
    )
    .unwrap();
    let yield_id = sys_receipt.yield_request.unwrap().yield_id;
    desktop.approve_yield(&yield_id).await.unwrap();

    // Trying to use that approval for a DIFFERENT action payload fails closed.
    let different_action = serde_json::to_vec(&json!({
        "action": "click",
        "point": { "x": 999, "y": 999 },
        "human_yield_approval_id": yield_id,
    }))
    .unwrap();
    assert_eq!(
        write_and_clunk(
            &mount,
            "/mnt/desktop/apps/com.apple.systempreferences/act",
            &different_action
        )
        .await
        .unwrap_err(),
        ErrorCode::NoAccess
    );
    assert!(platform.recorded_accessibility_actions().is_empty());

    // Retrying the exact approved action succeeds once.
    let approved_click = serde_json::to_vec(&json!({
        "action": "click",
        "point": { "x": 150, "y": 150 },
        "human_yield_approval_id": yield_id,
    }))
    .unwrap();
    write_and_clunk(
        &mount,
        "/mnt/desktop/apps/com.apple.systempreferences/act",
        &approved_click,
    )
    .await
    .unwrap();
    assert_eq!(platform.recorded_accessibility_actions().len(), 1);

    // Replaying the same single-use approval a second time fails closed.
    assert_eq!(
        write_and_clunk(
            &mount,
            "/mnt/desktop/apps/com.apple.systempreferences/act",
            &approved_click
        )
        .await
        .unwrap_err(),
        ErrorCode::NoAccess
    );
    assert_eq!(platform.recorded_accessibility_actions().len(), 1);

    // 4. Context taint requires single-action human Yield and stays tainted after approval.
    let clean_platform = Arc::new(MemoryDesktopPlatform::new());
    clean_platform.seed_app(sample_app(
        "com.apple.TextEdit",
        Some("com.apple.TextEdit"),
        "TextEdit",
        401,
    ));
    clean_platform.seed_window(sample_window(
        402,
        "com.apple.TextEdit",
        Some("com.apple.TextEdit"),
        "TextEdit",
        "Report.txt",
        true,
    ));
    let tainted_desktop = Arc::new(DesktopFs::new(
        clean_platform.clone(),
        Arc::new(MemoryNshAgentBridge::new()),
        DesktopFsConfig::new()
            .with_allowlisted_apps(["com.apple.TextEdit"])
            .with_context_tainted(true),
    ));
    let tainted_mount = mount_desktop(tainted_desktop.clone(), Access::ReadWrite);
    assert_eq!(
        write_and_clunk(
            &tainted_mount,
            "/mnt/desktop/apps/com.apple.TextEdit/act",
            &click_bytes
        )
        .await
        .unwrap_err(),
        ErrorCode::NoAccess
    );
    let t_receipt: DesktopActionReceipt = serde_json::from_slice(
        &read_path(&tainted_mount, "/mnt/desktop/apps/com.apple.TextEdit/act")
            .await
            .unwrap(),
    )
    .unwrap();
    let t_yield = t_receipt.yield_request.unwrap();
    assert_eq!(t_yield.kind, DesktopYieldKind::TaintedContext);

    tainted_desktop
        .approve_yield(&t_yield.yield_id)
        .await
        .unwrap();
    let approved_tainted = serde_json::to_vec(&json!({
        "action": "click",
        "point": { "x": 150, "y": 150 },
        "human_yield_approval_id": t_yield.yield_id,
    }))
    .unwrap();
    write_and_clunk(
        &tainted_mount,
        "/mnt/desktop/apps/com.apple.TextEdit/act",
        &approved_tainted,
    )
    .await
    .unwrap();
    assert_eq!(clean_platform.recorded_accessibility_actions().len(), 1);

    // `context_tainted` MUST remain true after approving one action (ADR-0073 §4).
    let status: DesktopStatusSnapshot = serde_json::from_slice(
        &read_path(&tainted_mount, "/mnt/desktop/status")
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(status.context_tainted);
}

#[tokio::test]
async fn secure_input_suspends_overlay_and_blocks_screen_snapshot_and_actuation() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    let bridge = Arc::new(MemoryNshAgentBridge::new());
    platform.seed_app(sample_app(
        "com.apple.TextEdit",
        Some("com.apple.TextEdit"),
        "TextEdit",
        501,
    ));
    platform.seed_window(sample_window(
        501,
        "com.apple.TextEdit",
        Some("com.apple.TextEdit"),
        "TextEdit",
        "Draft.txt",
        true,
    ));

    let desktop = Arc::new(DesktopFs::new(
        platform.clone(),
        bridge,
        DesktopFsConfig::new().with_allowlisted_apps(["com.apple.TextEdit"]),
    ));
    let overlay_rx = desktop.subscribe_overlay();
    let mount = mount_desktop(desktop, Access::ReadWrite);

    // Screen capture works cleanly when secure input is inactive.
    let screen: DesktopScreenPayload =
        serde_json::from_slice(&read_path(&mount, "/mnt/desktop/screen").await.unwrap()).unwrap();
    assert_eq!(screen.mime_type, "image/png");
    assert_eq!(screen.width, 1280);

    // Enable OS secure input: overlay suspends immediately and all capture/actuation fail closed.
    platform.set_secure_input_active(true);

    let act_bytes = serde_json::to_vec(&json!({ "action": "type_text", "text": "hello" })).unwrap();
    assert_eq!(
        write_and_clunk(
            &mount,
            "/mnt/desktop/apps/com.apple.TextEdit/act",
            &act_bytes
        )
        .await
        .unwrap_err(),
        ErrorCode::NoAccess
    );
    assert_eq!(
        read_path(&mount, "/mnt/desktop/screen").await.unwrap_err(),
        ErrorCode::NoAccess
    );
    assert_eq!(
        read_path(&mount, "/mnt/desktop/apps/com.apple.TextEdit/snapshot")
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    assert!(platform.recorded_accessibility_actions().is_empty());

    let overlay_now = overlay_rx.borrow().clone();
    assert!(!overlay_now.visible);
    assert!(overlay_now.click_through);
    assert!(overlay_now.suspended_for_secure_input);

    let receipt: DesktopActionReceipt = serde_json::from_slice(
        &read_path(&mount, "/mnt/desktop/apps/com.apple.TextEdit/act")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(receipt.outcome, DesktopActionOutcome::SuspendedSecureInput);

    // Once secure input ends, actuation resumes with visible click-through overlay.
    platform.set_secure_input_active(false);
    write_and_clunk(
        &mount,
        "/mnt/desktop/apps/com.apple.TextEdit/act",
        &act_bytes,
    )
    .await
    .unwrap();
    assert_eq!(platform.recorded_accessibility_actions().len(), 1);
    assert!(!overlay_rx.borrow().suspended_for_secure_input);
}

#[tokio::test]
async fn takeover_halts_in_flight_actuation_immediately_and_hides_overlay() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    let bridge = Arc::new(MemoryNshAgentBridge::new());
    platform.seed_app(sample_app(
        "com.apple.TextEdit",
        Some("com.apple.TextEdit"),
        "TextEdit",
        601,
    ));
    platform.seed_window(sample_window(
        602,
        "com.apple.TextEdit",
        Some("com.apple.TextEdit"),
        "TextEdit",
        "Draft.txt",
        true,
    ));
    platform.set_action_delay(Some(Duration::from_secs(30)));

    let desktop = Arc::new(DesktopFs::new(
        platform.clone(),
        bridge,
        DesktopFsConfig::new().with_allowlisted_apps(["com.apple.TextEdit"]),
    ));
    let takeover = desktop.takeover_controller();
    let overlay_rx = desktop.subscribe_overlay();
    let mount = Arc::new(mount_desktop(desktop.clone(), Access::ReadWrite));

    let act_bytes = serde_json::to_vec(&json!({
        "action": "click",
        "point": { "x": 300, "y": 400 }
    }))
    .unwrap();

    let mount_bg = mount.clone();
    let act_task = tokio::spawn(async move {
        write_and_clunk(
            mount_bg.as_ref(),
            "/mnt/desktop/apps/com.apple.TextEdit/act",
            &act_bytes,
        )
        .await
    });

    // Wait until actuation has entered the platform adapter and overlay is visible.
    tokio::time::timeout(Duration::from_secs(2), platform.wait_for_action_start())
        .await
        .expect("actuation started");
    assert!(overlay_rx.borrow().visible);
    assert!(overlay_rx.borrow().click_through);

    // Trigger synchronous Takeover hotkey and assert immediate halt (< 1s vs 30s delay).
    let started = Instant::now();
    takeover.trigger("global Takeover hotkey");
    let res = tokio::time::timeout(Duration::from_secs(2), act_task)
        .await
        .expect("actuation cancelled immediately")
        .unwrap();
    assert_eq!(res.unwrap_err(), ErrorCode::NoAccess);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "takeover took too long: {:?}",
        started.elapsed()
    );
    assert!(platform.recorded_accessibility_actions().is_empty());
    assert!(platform.cancel_calls() >= 1);
    assert!(!overlay_rx.borrow().visible);

    let receipt: DesktopActionReceipt = serde_json::from_slice(
        &read_path(mount.as_ref(), "/mnt/desktop/apps/com.apple.TextEdit/act")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(receipt.outcome, DesktopActionOutcome::CancelledByTakeover);

    let status: DesktopStatusSnapshot = serde_json::from_slice(
        &read_path(mount.as_ref(), "/mnt/desktop/status")
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(status.takeover.active);
    assert_eq!(status.takeover.cancelled_actions, 1);

    // Subsequent actuation and screen capture fail closed while Takeover stays active.
    platform.set_action_delay(None);
    assert_eq!(
        read_path(mount.as_ref(), "/mnt/desktop/screen")
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    assert_eq!(
        write_and_clunk(
            mount.as_ref(),
            "/mnt/desktop/apps/com.apple.TextEdit/act",
            br#"{"action":"focus"}"#
        )
        .await
        .unwrap_err(),
        ErrorCode::NoAccess
    );

    // Host release restores normal allowlisted operation.
    desktop.release_takeover().await;
    write_and_clunk(
        mount.as_ref(),
        "/mnt/desktop/apps/com.apple.TextEdit/act",
        br#"{"action":"focus"}"#,
    )
    .await
    .unwrap();
    assert_eq!(platform.recorded_accessibility_actions().len(), 1);
}

#[tokio::test]
async fn readonly_mount_and_local_readonly_clamp_reject_mutations() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    platform.seed_app(sample_app(
        "com.apple.TextEdit",
        Some("com.apple.TextEdit"),
        "TextEdit",
        701,
    ));
    let desktop = Arc::new(DesktopFs::new(
        platform,
        Arc::new(MemoryNshAgentBridge::new()),
        DesktopFsConfig::new()
            .with_read_only(true)
            .with_allowlisted_apps(["com.apple.TextEdit"]),
    ));
    let mount = mount_desktop(desktop, Access::ReadWrite);

    assert!(read_path(&mount, "/mnt/desktop/status").await.is_ok());
    assert!(
        read_path(&mount, "/mnt/desktop/apps/com.apple.TextEdit/meta.json")
            .await
            .is_ok()
    );
    assert_eq!(
        write_and_clunk(&mount, "/mnt/desktop/ctl", b"refresh\n")
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    assert_eq!(
        write_and_clunk(
            &mount,
            "/mnt/desktop/apps/com.apple.TextEdit/act",
            br#"{"action":"focus"}"#
        )
        .await
        .unwrap_err(),
        ErrorCode::NoAccess
    );
    assert_eq!(
        write_and_clunk(
            &mount,
            "/mnt/desktop/apps/com.apple.TextEdit/ctl",
            b"focus\n"
        )
        .await
        .unwrap_err(),
        ErrorCode::NoAccess
    );
}

#[tokio::test]
async fn partial_read_revalidates_revocation_takeover_and_secure_input() {
    let platform = Arc::new(MemoryDesktopPlatform::new());
    platform.seed_app(sample_app(
        "com.apple.TextEdit",
        Some("com.apple.TextEdit"),
        "TextEdit",
        701,
    ));
    platform.seed_window(sample_window(
        701,
        "com.apple.TextEdit",
        Some("com.apple.TextEdit"),
        "TextEdit",
        "Draft.txt",
        true,
    ));
    let desktop = Arc::new(DesktopFs::new(
        platform.clone(),
        Arc::new(MemoryNshAgentBridge::new()),
        DesktopFsConfig::new().with_allowlisted_apps(["com.apple.TextEdit"]),
    ));
    let mount = mount_desktop(desktop.clone(), Access::ReadWrite);

    // 1. Open `screen`, read 1 byte, then trigger Takeover synchronously via `TakeoverController`:
    //    subsequent read at offset 1 must fail closed rather than leaking cached bytes.
    let screen_fid = walk_path(&mount, "/mnt/desktop/screen").await.unwrap();
    mount.open(screen_fid, OpenMode::Read).await.unwrap();
    assert_eq!(mount.read(screen_fid, 0, 1).await.unwrap().len(), 1);
    desktop.takeover_controller().trigger("hotkey");
    assert_eq!(
        mount.read(screen_fid, 1, 64).await.unwrap_err(),
        ErrorCode::NoAccess
    );
    mount.clunk(screen_fid).await.unwrap();
    desktop.release_takeover().await;

    // 2. Open `apps/com.apple.TextEdit/snapshot`, read 1 byte, then engage OS secure input:
    //    subsequent read at offset 1 must fail closed.
    let snap_fid = walk_path(&mount, "/mnt/desktop/apps/com.apple.TextEdit/snapshot")
        .await
        .unwrap();
    mount.open(snap_fid, OpenMode::Read).await.unwrap();
    assert_eq!(mount.read(snap_fid, 0, 1).await.unwrap().len(), 1);
    platform.set_secure_input_active(true);
    assert_eq!(
        mount.read(snap_fid, 1, 64).await.unwrap_err(),
        ErrorCode::NoAccess
    );
    mount.clunk(snap_fid).await.unwrap();
    platform.set_secure_input_active(false);

    // 3. Open `apps/com.apple.TextEdit/snapshot`, read 1 byte, then revoke app via `disallow_app`:
    //    subsequent read at offset 1 must fail closed.
    let revoke_fid = walk_path(&mount, "/mnt/desktop/apps/com.apple.TextEdit/snapshot")
        .await
        .unwrap();
    mount.open(revoke_fid, OpenMode::Read).await.unwrap();
    assert_eq!(mount.read(revoke_fid, 0, 1).await.unwrap().len(), 1);
    assert!(desktop.disallow_app("com.apple.TextEdit").await);
    assert_eq!(
        mount.read(revoke_fid, 1, 64).await.unwrap_err(),
        ErrorCode::NoAccess
    );
    mount.clunk(revoke_fid).await.unwrap();
}
