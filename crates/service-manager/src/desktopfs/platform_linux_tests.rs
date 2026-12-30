use std::sync::Arc;

use alan_ap::ErrorCode;
use async_trait::async_trait;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::Mutex;

use super::*;
use crate::desktopfs::{
    DesktopFs, DesktopFsConfig, DesktopPoint, MemoryNshAgentBridge, TakeoverController,
};
use crate::sysfs::compositor::{
    ClipboardControlCommand, DisplayControlCommand, InputControlCommand, SecurityControlCommand,
    SysCompositorBackend, WinControlCommand,
};
use crate::sysfs::{
    AlanSysCompositorService, ClipboardStatus, DisplayOutputMeta, DisplayStatus, LockState,
    NiriCompositorBackend, NiriCompositorConfig, PrivacyShieldMode, SysEventLog, SysIdleSource,
    SysMountPolicy, WinStatus, WindowRect,
};

struct TestAlanCompBackend {
    privacy: Mutex<PrivacyShieldMode>,
    secure_input: Mutex<SecureInputState>,
    overlay: Mutex<OverlayRuntimeState>,
    leases: Mutex<Vec<String>>,
    actions: Mutex<Vec<SysInputAction>>,
    cancelled: Mutex<usize>,
    win_events: SysEventLog,
    sec_events: SysEventLog,
    input_events: SysEventLog,
    clip_events: SysEventLog,
    display_events: SysEventLog,
}

impl TestAlanCompBackend {
    fn new() -> Self {
        Self {
            privacy: Mutex::new(PrivacyShieldMode::Normal),
            secure_input: Mutex::new(SecureInputState::Inactive),
            overlay: Mutex::new(OverlayRuntimeState::default()),
            leases: Mutex::new(Vec::new()),
            actions: Mutex::new(Vec::new()),
            cancelled: Mutex::new(0),
            win_events: SysEventLog::new(SysDomain::Win),
            sec_events: SysEventLog::new(SysDomain::Security),
            input_events: SysEventLog::new(SysDomain::Input),
            clip_events: SysEventLog::new(SysDomain::Clipboard),
            display_events: SysEventLog::new(SysDomain::Display),
        }
    }
}

#[async_trait]
impl SysCompositorBackend for TestAlanCompBackend {
    fn events(&self, domain: SysDomain) -> SysEventLog {
        match domain {
            SysDomain::Win => self.win_events.clone(),
            SysDomain::Security => self.sec_events.clone(),
            SysDomain::Input => self.input_events.clone(),
            SysDomain::Clipboard => self.clip_events.clone(),
            SysDomain::Display => self.display_events.clone(),
            _ => self.sec_events.clone(),
        }
    }

    async fn win_status(&self) -> Result<WinStatus, ErrorCode> {
        Ok(WinStatus {
            compositor: "alan-comp".into(),
            backend_connected: true,
            focused_id: Some("w-42".into()),
            window_count: 1,
            privacy_shield_supported: true,
            generation: 1,
            updated_at: "2026-12-29T12:00:00Z".into(),
        })
    }

    async fn list_window_ids(&self) -> Result<Vec<String>, ErrorCode> {
        Ok(vec!["w-42".into()])
    }

    async fn window_meta(&self, window_id: &str) -> Result<WindowMeta, ErrorCode> {
        if window_id != "w-42" {
            return Err(ErrorCode::NotFound);
        }
        Ok(WindowMeta {
            id: "w-42".into(),
            app_id: "systems.thinksmart.cadio".into(),
            title: "Cadio".into(),
            pid: Some(5555),
            cgroup: None,
            alan_process: None,
            output: Some("eDP-1".into()),
            column_index: Some(1),
            rect: WindowRect {
                x: 10,
                y: 20,
                width: 1280,
                height: 800,
            },
            focused: true,
            privacy_shield: *self.privacy.lock().await,
        })
    }

    async fn window_snapshot_png(&self, window_id: &str) -> Result<Vec<u8>, ErrorCode> {
        if window_id != "w-42" {
            return Err(ErrorCode::NotFound);
        }
        // Minimal valid PNG signature + IHDR header (640x480).
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&640u32.to_be_bytes());
        png.extend_from_slice(&480u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        Ok(png)
    }

    async fn win_ctl(&self, _command: WinControlCommand) -> Result<(), ErrorCode> {
        Ok(())
    }

    async fn security_status(&self) -> Result<SecurityStatus, ErrorCode> {
        Ok(SecurityStatus {
            compositor: "alan-comp".into(),
            backend_connected: true,
            secure_input: *self.secure_input.lock().await,
            secure_input_reason: "zwp_text_input_v3_attested".into(),
            lock_state: LockState::Unlocked,
            privacy_shield_enforced: true,
            native_overlay_supported: true,
            generation: 1,
            updated_at: "2026-12-29T12:00:00Z".into(),
        })
    }

    async fn overlay_state(&self) -> Result<OverlayRuntimeState, ErrorCode> {
        Ok(self.overlay.lock().await.clone())
    }

    async fn security_ctl(&self, command: SecurityControlCommand) -> Result<(), ErrorCode> {
        match command {
            SecurityControlCommand::OverlayShow(spec) => {
                *self.overlay.lock().await = spec;
            }
            SecurityControlCommand::OverlayHide | SecurityControlCommand::RevokeAll => {
                self.overlay.lock().await.visible = false;
            }
        }
        Ok(())
    }

    async fn input_status(&self) -> Result<InputStatus, ErrorCode> {
        Ok(InputStatus {
            compositor: "alan-comp".into(),
            backend_connected: true,
            idle_secs: Some(1.0),
            idle_source: SysIdleSource::LibinputPhysical,
            virtual_seat_supported: true,
            active_lease_id: None,
            generation: 1,
            updated_at: "2026-12-29T12:00:00Z".into(),
        })
    }

    async fn input_ctl(&self, command: InputControlCommand) -> Result<(), ErrorCode> {
        match command {
            InputControlCommand::SeatAcquire { lease_id } => {
                self.leases.lock().await.push(format!("acquire:{lease_id}"));
            }
            InputControlCommand::SeatRelease { lease_id } => {
                self.leases.lock().await.push(format!("release:{lease_id}"));
            }
            InputControlCommand::Act(action) => {
                self.actions.lock().await.push(action);
            }
            InputControlCommand::CancelAll => {
                *self.cancelled.lock().await += 1;
            }
        }
        Ok(())
    }

    async fn clipboard_status(&self) -> Result<ClipboardStatus, ErrorCode> {
        Ok(ClipboardStatus {
            backend_connected: true,
            change_count: 0,
            mime_types: Vec::new(),
            source_app: None,
            sensitive_hint: false,
            primary_available: false,
            generation: 1,
            updated_at: "2026-12-29T12:00:00Z".into(),
        })
    }

    async fn clipboard_text(&self) -> Result<Option<String>, ErrorCode> {
        Ok(None)
    }

    async fn clipboard_primary(&self) -> Result<Option<String>, ErrorCode> {
        Ok(None)
    }

    async fn clipboard_ctl(&self, _command: ClipboardControlCommand) -> Result<(), ErrorCode> {
        Ok(())
    }

    async fn display_status(&self) -> Result<DisplayStatus, ErrorCode> {
        Ok(DisplayStatus {
            compositor: "alan-comp".into(),
            backend_connected: true,
            outputs: Vec::new(),
            primary_output: None,
            hdr_supported: false,
            generation: 1,
            updated_at: "2026-12-29T12:00:00Z".into(),
        })
    }

    async fn list_output_names(&self) -> Result<Vec<String>, ErrorCode> {
        Ok(Vec::new())
    }

    async fn display_output(&self, _name: &str) -> Result<DisplayOutputMeta, ErrorCode> {
        Err(ErrorCode::NotFound)
    }

    async fn display_ctl(&self, _command: DisplayControlCommand) -> Result<(), ErrorCode> {
        Ok(())
    }
}

#[tokio::test]
async fn linux_sysfs_desktop_platform_drives_niri_and_upgrades_to_alan_comp() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));

    // 1) Step 2 `niri` via live Unix-socket AlanSysCompositorService.
    let niri_sock = dir.path().join("niri.sock");
    let listener = UnixListener::bind(&niri_sock).unwrap_or_else(|e| panic!("bind niri mock: {e}"));
    let niri_task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (r, mut w) = stream.into_split();
                let mut reader = BufReader::new(r);
                let mut line = String::new();
                if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                    return;
                }
                let reply = if line.trim() == "\"Windows\"" {
                    json!({
                        "Ok": {
                            "Windows": [{
                                "id": 9,
                                "app_id": "com.mitchellh.ghostty",
                                "title": "alan — zsh",
                                "pid": 2026,
                                "workspace_id": 10,
                                "is_focused": true,
                                "layout": { "window_size": [1000, 700] }
                            }]
                        }
                    })
                } else if line.trim() == "\"Workspaces\"" {
                    json!({
                        "Ok": {
                            "Workspaces": [{
                                "id": 10,
                                "idx": 1,
                                "output": "eDP-1",
                                "is_urgent": false,
                                "is_active": true,
                                "is_focused": true
                            }]
                        }
                    })
                } else {
                    json!({ "Ok": { "Outputs": {} } })
                };
                let mut bytes = serde_json::to_vec(&reply).unwrap_or_default();
                bytes.push(b'\n');
                let _ = w.write_all(&bytes).await;
            });
        }
    });

    let niri_sys_dir = dir.path().join("sys-niri");
    let niri_backend = Arc::new(NiriCompositorBackend::new(NiriCompositorConfig {
        niri_socket: Some(niri_sock),
    }));
    let niri_service = AlanSysCompositorService::bind(
        niri_sys_dir.clone(),
        niri_backend,
        SysMountPolicy::privileged_shell(),
    )
    .unwrap_or_else(|e| panic!("bind niri sysfs: {e}"));

    let niri_platform = Arc::new(LinuxSysFsDesktopPlatform::from_socket_dir(niri_sys_dir));
    assert_eq!(niri_platform.platform_name(), "linux-sysfs");
    assert_eq!(
        niri_platform
            .secure_input_state()
            .await
            .unwrap_or_else(|e| panic!("secure_input: {e}")),
        SecureInputState::Unverifiable
    );
    let niri_windows = niri_platform
        .list_windows()
        .await
        .unwrap_or_else(|e| panic!("list_windows: {e}"));
    assert_eq!(niri_windows.len(), 1);
    assert_eq!(niri_windows[0].window_id, 9);
    assert_eq!(niri_windows[0].app_id, "com.mitchellh.ghostty");

    // Snapshot under niri Unverifiable fails closed with SecretRedacted.
    let snap_err = niri_platform
        .capture_screen(Some(9))
        .await
        .expect_err("unverifiable niri snapshot must fail closed");
    assert_eq!(snap_err.code, ErrorCode::SecretRedacted);

    // Mount into real DesktopFs to verify end-to-end discovery & fail-closed secure input.
    let desktop_fs = DesktopFs::new(
        Arc::clone(&niri_platform) as Arc<dyn DesktopPlatform>,
        Arc::new(MemoryNshAgentBridge::new()),
        DesktopFsConfig::default(),
    );
    assert!(
        desktop_fs
            .check_secure_input_active()
            .await
            .unwrap_or_else(|e| panic!("check_secure_input_active: {e:?}"))
    );
    let apps = desktop_fs
        .discovered_apps()
        .await
        .unwrap_or_else(|e| panic!("discovered_apps: {e:?}"));
    assert!(apps.iter().any(|a| a.id == "com.mitchellh.ghostty"));

    niri_service.shutdown().await;
    niri_task.abort();

    // 2) Steps 3-4 `alan-comp` via live Unix-socket AlanSysCompositorService.
    let comp_sys_dir = dir.path().join("sys-comp");
    let comp_backend = Arc::new(TestAlanCompBackend::new());
    let comp_service = AlanSysCompositorService::bind(
        comp_sys_dir.clone(),
        Arc::clone(&comp_backend),
        SysMountPolicy::privileged_shell(),
    )
    .unwrap_or_else(|e| panic!("bind comp sysfs: {e}"));

    let comp_platform = Arc::new(LinuxSysFsDesktopPlatform::from_socket_dir(comp_sys_dir));
    assert_eq!(
        comp_platform
            .secure_input_state()
            .await
            .unwrap_or_else(|e| panic!("comp secure_input: {e}")),
        SecureInputState::Inactive
    );

    let capture = comp_platform
        .capture_screen(Some(42))
        .await
        .unwrap_or_else(|e| panic!("comp capture: {e}"));
    assert_eq!(capture.width, 640);
    assert_eq!(capture.height, 480);

    // Production Tier 1 `CompanionTermFs::from_platform` with `screen_recording = true` must
    // route `/screen` through the inspected per-window capture and report `capture_scope = "window"`.
    let mut tier1_cfg = crate::companion_term::CompanionTermConfig::tier1_read_only();
    tier1_cfg.tcc = crate::companion_term::CompanionTccPermissions {
        screen_recording: true,
        accessibility: false,
    };
    let term_platform: Arc<dyn DesktopPlatform> = comp_platform.clone();
    let term_fs = crate::companion_term::CompanionTermFs::from_platform(
        term_platform,
        Arc::new(crate::desktopfs::MemoryNshAgentBridge::new()),
        Vec::new(),
        tier1_cfg,
    )
    .unwrap_or_else(|e| panic!("build CompanionTermFs: {e:?}"));
    let screen_fid = alan_ap::Fid::fresh();
    alan_ap::FileServer::walk(&term_fs, alan_ap::Fid::ROOT, screen_fid, &["screen".into()])
        .await
        .unwrap_or_else(|e| panic!("walk /screen: {e:?}"));
    alan_ap::FileServer::open(&term_fs, screen_fid, alan_ap::OpenMode::Read)
        .await
        .unwrap_or_else(|e| panic!("open /screen: {e:?}"));
    let screen_bytes = alan_ap::FileServer::read(&term_fs, screen_fid, 0, 65_536)
        .await
        .unwrap_or_else(|e| panic!("read /screen: {e:?}"));
    let _ = alan_ap::FileServer::clunk(&term_fs, screen_fid).await;
    let screen_json: serde_json::Value =
        serde_json::from_slice(&screen_bytes).unwrap_or_else(|e| panic!("parse /screen JSON: {e}"));
    assert_eq!(screen_json["capture_scope"], "window");
    assert_eq!(screen_json["captured_window_id"], 42);
    assert_eq!(screen_json["width"], 640);
    assert_eq!(screen_json["height"], 480);

    // Privacy Shield Sensitive fails closed with SecretRedacted across both direct and `/screen`.
    *comp_backend.privacy.lock().await = PrivacyShieldMode::Sensitive;
    let redacted = comp_platform
        .capture_screen(Some(42))
        .await
        .expect_err("Privacy Shield must return SecretRedacted");
    assert_eq!(redacted.code, ErrorCode::SecretRedacted);
    let screen_fid_redacted = alan_ap::Fid::fresh();
    alan_ap::FileServer::walk(
        &term_fs,
        alan_ap::Fid::ROOT,
        screen_fid_redacted,
        &["screen".into()],
    )
    .await
    .unwrap_or_else(|e| panic!("walk /screen redacted: {e:?}"));
    alan_ap::FileServer::open(&term_fs, screen_fid_redacted, alan_ap::OpenMode::Read)
        .await
        .unwrap_or_else(|e| panic!("open /screen redacted: {e:?}"));
    assert_eq!(
        alan_ap::FileServer::read(&term_fs, screen_fid_redacted, 0, 65_536).await,
        Err(ErrorCode::SecretRedacted)
    );
    let _ = alan_ap::FileServer::clunk(&term_fs, screen_fid_redacted).await;

    // Native overlay sync drives `/mnt/sys/security/ctl`.
    let visible_overlay = OverlayState {
        visible: true,
        click_through: true,
        active_app_id: Some("systems.thinksmart.cadio".into()),
        generation: 5,
        ..OverlayState::default()
    };
    comp_platform
        .sync_overlay(&visible_overlay)
        .await
        .unwrap_or_else(|e| panic!("sync_overlay show: {e}"));
    assert!(comp_backend.overlay.lock().await.visible);
    assert_eq!(comp_backend.overlay.lock().await.generation, 5);

    // Virtual-seat actuation acquires + releases lease cleanly and cancellation writes `cancel-all`.
    let app = comp_platform
        .list_apps()
        .await
        .unwrap_or_else(|e| panic!("list_apps: {e}"))
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("expected cadio app"));
    let takeover = TakeoverController::new();
    let cancel_sig = takeover
        .begin_signal()
        .unwrap_or_else(|e| panic!("begin signal: {e:?}"));
    let req = DesktopActionRequest {
        action: "click".into(),
        target_ref: None,
        text: None,
        value: None,
        args: Vec::new(),
        steps: Vec::new(),
        point: Some(DesktopPoint { x: 120, y: 240 }),
        window_id: Some(42),
        human_yield_approval_id: None,
        human_yield_approval_ids: Vec::new(),
        reason: None,
    };
    let act_res = comp_platform
        .accessibility_act(&app, &req, cancel_sig)
        .await
        .unwrap_or_else(|e| panic!("accessibility_act: {e}"));
    assert_eq!(act_res["backend"], "linux-sysfs");
    assert_eq!(comp_backend.actions.lock().await.len(), 1);
    assert_eq!(comp_backend.leases.lock().await.len(), 2);

    comp_platform
        .cancel_pending_actuation()
        .await
        .unwrap_or_else(|e| panic!("cancel_pending_actuation: {e}"));
    assert_eq!(*comp_backend.cancelled.lock().await, 1);

    comp_service.shutdown().await;
}
