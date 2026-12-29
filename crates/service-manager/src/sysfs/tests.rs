use std::sync::Arc;

use alan_ap::{ErrorCode, Fid, FileServer, OpenMode};
use async_trait::async_trait;
use serde_json::json;
use tokio::sync::Mutex;

use super::compositor::{
    ClipboardControlCommand, CompositorDomainServers, DisplayControlCommand, InputControlCommand,
    SecurityControlCommand, SysCompositorBackend, WinControlCommand,
};
use super::{
    ClipboardStatus, DisplayOutputMeta, DisplayStatus, InputStatus, LockState, OverlayRuntimeState,
    PrivacyShieldMode, SecureInputState, SecurityStatus, SysDomain, SysEventLog, SysIdleSource,
    SysMountPolicy, WinStatus, WindowMeta, WindowRect,
};

pub(super) async fn ap_read_all(
    server: &dyn FileServer,
    parts: &[&str],
) -> Result<Vec<u8>, ErrorCode> {
    let fid = Fid::fresh();
    let names: Vec<String> = parts.iter().map(|s| (*s).to_string()).collect();
    server.walk(Fid::ROOT, fid, &names).await?;
    if let Err(err) = server.open(fid, OpenMode::Read).await {
        let _ = server.clunk(fid).await;
        return Err(err);
    }
    let mut out = Vec::new();
    let mut offset = 0u64;
    loop {
        match server.read(fid, offset, 8192).await {
            Ok(chunk) if chunk.is_empty() => break,
            Ok(chunk) => {
                offset = offset.saturating_add(chunk.len() as u64);
                out.extend_from_slice(&chunk);
            }
            Err(err) => {
                let _ = server.clunk(fid).await;
                return Err(err);
            }
        }
    }
    server.clunk(fid).await?;
    Ok(out)
}

pub(super) async fn ap_write_ctl(
    server: &dyn FileServer,
    parts: &[&str],
    payload: &str,
) -> Result<(), ErrorCode> {
    let fid = Fid::fresh();
    let names: Vec<String> = parts.iter().map(|s| (*s).to_string()).collect();
    server.walk(Fid::ROOT, fid, &names).await?;
    if let Err(err) = server.open(fid, OpenMode::Write).await {
        let _ = server.clunk(fid).await;
        return Err(err);
    }
    if let Err(err) = server.write(fid, 0, payload.as_bytes()).await {
        let _ = server.clunk(fid).await;
        return Err(err);
    }
    server.clunk(fid).await
}

/// Mock `alan-comp` attested compositor backend proving identical `/mnt/sys/*` contracts upgrade
/// smoothly from `niri` (`Unverifiable`, no native overlay) to `alan-comp` (`Inactive`/`Active`,
/// native overlay, physical HID, virtual seat, Privacy Shield PNG redaction).
struct MockAlanCompBackend {
    secure_input: Mutex<SecureInputState>,
    privacy: Mutex<PrivacyShieldMode>,
    overlay: Mutex<OverlayRuntimeState>,
    active_lease: Mutex<Option<String>>,
    win_events: SysEventLog,
    sec_events: SysEventLog,
    input_events: SysEventLog,
    clip_events: SysEventLog,
    display_events: SysEventLog,
}

impl MockAlanCompBackend {
    fn new() -> Self {
        Self {
            secure_input: Mutex::new(SecureInputState::Inactive),
            privacy: Mutex::new(PrivacyShieldMode::Normal),
            overlay: Mutex::new(OverlayRuntimeState::default()),
            active_lease: Mutex::new(None),
            win_events: SysEventLog::new(SysDomain::Win),
            sec_events: SysEventLog::new(SysDomain::Security),
            input_events: SysEventLog::new(SysDomain::Input),
            clip_events: SysEventLog::new(SysDomain::Clipboard),
            display_events: SysEventLog::new(SysDomain::Display),
        }
    }
}

#[async_trait]
impl SysCompositorBackend for MockAlanCompBackend {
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
            focused_id: Some("w-1".into()),
            window_count: 1,
            privacy_shield_supported: true,
            generation: 1,
            updated_at: "2026-12-29T12:00:00Z".into(),
        })
    }

    async fn list_window_ids(&self) -> Result<Vec<String>, ErrorCode> {
        Ok(vec!["w-1".into()])
    }

    async fn window_meta(&self, window_id: &str) -> Result<WindowMeta, ErrorCode> {
        if window_id != "w-1" {
            return Err(ErrorCode::NotFound);
        }
        Ok(WindowMeta {
            id: "w-1".into(),
            app_id: "systems.thinksmart.cadio".into(),
            title: "Cadio".into(),
            pid: Some(4242),
            cgroup: None,
            alan_process: None,
            output: Some("eDP-1".into()),
            column_index: Some(1),
            rect: WindowRect {
                x: 0,
                y: 0,
                width: 1440,
                height: 900,
            },
            focused: true,
            privacy_shield: *self.privacy.lock().await,
        })
    }

    async fn window_snapshot_png(&self, window_id: &str) -> Result<Vec<u8>, ErrorCode> {
        if window_id != "w-1" {
            return Err(ErrorCode::NotFound);
        }
        Ok(vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a])
    }

    async fn win_ctl(&self, command: WinControlCommand) -> Result<(), ErrorCode> {
        if let WinControlCommand::SetPrivacy { mode, .. } = command {
            let mut guard = self.privacy.lock().await;
            if *guard == PrivacyShieldMode::PasswordInput {
                return Err(ErrorCode::NoAccess);
            }
            *guard = mode;
        }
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
                self.sec_events
                    .emit("overlay_changed", json!({ "visible": true }));
            }
            SecurityControlCommand::OverlayHide => {
                self.overlay.lock().await.visible = false;
                self.sec_events
                    .emit("overlay_changed", json!({ "visible": false }));
            }
            SecurityControlCommand::RevokeAll => {
                self.overlay.lock().await.visible = false;
                self.sec_events
                    .emit("emergency_revoked", json!({ "source": "ctl" }));
            }
        }
        Ok(())
    }

    async fn input_status(&self) -> Result<InputStatus, ErrorCode> {
        Ok(InputStatus {
            compositor: "alan-comp".into(),
            backend_connected: true,
            idle_secs: Some(3.25),
            idle_source: SysIdleSource::LibinputPhysical,
            virtual_seat_supported: true,
            active_lease_id: self.active_lease.lock().await.clone(),
            generation: 1,
            updated_at: "2026-12-29T12:00:00Z".into(),
        })
    }

    async fn input_ctl(&self, command: InputControlCommand) -> Result<(), ErrorCode> {
        match command {
            InputControlCommand::SeatAcquire { lease_id } => {
                *self.active_lease.lock().await = Some(lease_id);
            }
            InputControlCommand::SeatRelease { .. } | InputControlCommand::CancelAll => {
                *self.active_lease.lock().await = None;
            }
            InputControlCommand::Act(_) => {}
        }
        Ok(())
    }

    async fn clipboard_status(&self) -> Result<ClipboardStatus, ErrorCode> {
        Ok(ClipboardStatus {
            backend_connected: true,
            change_count: 1,
            mime_types: vec!["text/plain;charset=utf-8".into()],
            source_app: Some("cadio".into()),
            sensitive_hint: false,
            primary_available: false,
            generation: 1,
            updated_at: "2026-12-29T12:00:00Z".into(),
        })
    }

    async fn clipboard_text(&self) -> Result<Option<String>, ErrorCode> {
        Ok(Some("attested-clipboard".into()))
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
            outputs: vec![DisplayOutputMeta {
                name: "eDP-1".into(),
                width: 2880,
                height: 1800,
                refresh_mhz: 120_000,
                logical_x: 0,
                logical_y: 0,
                scale: 2.0,
                enabled: true,
                dpms_on: Some(true),
                brightness_percent: Some(72),
            }],
            primary_output: Some("eDP-1".into()),
            hdr_supported: true,
            generation: 1,
            updated_at: "2026-12-29T12:00:00Z".into(),
        })
    }

    async fn list_output_names(&self) -> Result<Vec<String>, ErrorCode> {
        Ok(vec!["eDP-1".into()])
    }

    async fn display_output(&self, name: &str) -> Result<DisplayOutputMeta, ErrorCode> {
        self.display_status()
            .await?
            .outputs
            .into_iter()
            .find(|o| o.name == name)
            .ok_or(ErrorCode::NotFound)
    }

    async fn display_ctl(&self, _command: DisplayControlCommand) -> Result<(), ErrorCode> {
        Ok(())
    }
}

#[tokio::test]
async fn ro_mount_and_unprivileged_shell_verbs_fail_closed_at_ap_boundary() {
    let backend = Arc::new(MockAlanCompBackend::new());
    let ro = CompositorDomainServers::build(Arc::clone(&backend), SysMountPolicy::read_only());

    // :ro mount MUST reject `ctl` at open with NoAccess across every domain.
    assert_eq!(
        ap_write_ctl(ro.win.as_ref(), &["ctl"], "refresh").await,
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(
        ap_write_ctl(ro.security.as_ref(), &["ctl"], "revoke-all").await,
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(
        ap_write_ctl(ro.clipboard.as_ref(), &["ctl"], "clear").await,
        Err(ErrorCode::NoAccess)
    );

    // Non-shell :rw mount cannot invoke privileged `set-privacy` or `overlay-show`.
    let rw = CompositorDomainServers::build(Arc::clone(&backend), SysMountPolicy::read_write());
    assert_eq!(
        ap_write_ctl(rw.win.as_ref(), &["ctl"], "set-privacy w-1 sensitive").await,
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(
        ap_write_ctl(
            rw.security.as_ref(),
            &["ctl"],
            r#"overlay-show {"visible":true,"click_through":true,"generation":1}"#,
        )
        .await,
        Err(ErrorCode::NoAccess)
    );
    // Narrowing-only `revoke-all` IS allowed on :rw.
    assert_eq!(
        ap_write_ctl(rw.security.as_ref(), &["ctl"], "revoke-all").await,
        Ok(())
    );
}

#[tokio::test]
async fn privacy_shield_and_secure_input_return_secret_redacted_while_upgrading_niri_to_alan_comp()
{
    let backend = Arc::new(MockAlanCompBackend::new());
    let shell =
        CompositorDomainServers::build(Arc::clone(&backend), SysMountPolicy::privileged_shell());

    // Normal + Inactive -> PNG snapshot and native overlay succeed on `alan-comp`.
    let png = ap_read_all(shell.win.as_ref(), &["windows", "w-1", "snapshot.png"])
        .await
        .unwrap_or_else(|e| panic!("snapshot: {e:?}"));
    assert_eq!(&png[..4], b"\x89PNG");
    assert_eq!(
        ap_write_ctl(
            shell.security.as_ref(),
            &["ctl"],
            r#"overlay-show {"visible":true,"click_through":true,"tier_label":"Tier 2","generation":2}"#,
        )
        .await,
        Ok(())
    );
    assert_eq!(
        ap_write_ctl(shell.input.as_ref(), &["ctl"], "seat-acquire lease-1").await,
        Ok(())
    );

    // Marking window Sensitive -> snapshot returns SecretRedacted fail-closed.
    assert_eq!(
        ap_write_ctl(
            shell.win.as_ref(),
            &["windows", "w-1", "ctl"],
            "privacy sensitive"
        )
        .await,
        Ok(())
    );
    assert_eq!(
        ap_read_all(shell.win.as_ref(), &["windows", "w-1", "snapshot.png"]).await,
        Err(ErrorCode::SecretRedacted)
    );

    // PasswordInput is compositor-owned and cannot be downgraded via ctl.
    *backend.privacy.lock().await = PrivacyShieldMode::PasswordInput;
    assert_eq!(
        ap_write_ctl(
            shell.win.as_ref(),
            &["windows", "w-1", "ctl"],
            "privacy normal"
        )
        .await,
        Err(ErrorCode::NoAccess)
    );

    // `stat()` on dynamic snapshot.png reports length 0 without triggering capture or leaking size.
    let snap_fid = Fid::fresh();
    shell
        .win
        .walk(
            Fid::ROOT,
            snap_fid,
            &["windows".into(), "w-1".into(), "snapshot.png".into()],
        )
        .await
        .unwrap_or_else(|e| panic!("walk snap: {e:?}"));
    let snap_stat = shell
        .win
        .stat(snap_fid)
        .await
        .unwrap_or_else(|e| panic!("stat snap: {e:?}"));
    assert_eq!(snap_stat.length, 0);
    let _ = shell.win.clunk(snap_fid).await;

    // Active secure_input blocks clipboard text and virtual-seat actuation with SecretRedacted,
    // while narrowing `cancel-all` remains allowed.
    *backend.secure_input.lock().await = SecureInputState::Active;
    assert_eq!(
        ap_read_all(shell.clipboard.as_ref(), &["text"]).await,
        Err(ErrorCode::SecretRedacted)
    );
    assert_eq!(
        ap_write_ctl(shell.input.as_ref(), &["ctl"], "seat-acquire lease-2").await,
        Err(ErrorCode::SecretRedacted)
    );
    assert_eq!(
        ap_write_ctl(shell.input.as_ref(), &["ctl"], "cancel-all").await,
        Ok(())
    );
}
