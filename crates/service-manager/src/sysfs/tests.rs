use std::sync::Arc;
use std::time::Duration;

use alan_ap::{ErrorCode, Fid, FileServer, ImportedFileServer, OpenMode};
use async_trait::async_trait;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Mutex;

use super::compositor::{
    ClipboardControlCommand, CompositorDomainServers, DisplayControlCommand, InputControlCommand,
    SecurityControlCommand, SysCompositorBackend, WinControlCommand,
};
use super::niri::{AlanSysCompositorService, NiriCompositorBackend, NiriCompositorConfig};
use super::{
    ClipboardStatus, DisplayOutputMeta, DisplayStatus, InputStatus, LockState, OverlayRuntimeState,
    PrivacyShieldMode, SecureInputState, SecurityStatus, SysDomain, SysEvent, SysEventLog,
    SysIdleSource, SysMountPolicy, WinStatus, WindowMeta, WindowRect,
};

async fn ap_read_all(server: &dyn FileServer, parts: &[&str]) -> Result<Vec<u8>, ErrorCode> {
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

async fn ap_write_ctl(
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
                dpms_on: true,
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

#[tokio::test]
async fn niri_ipc_unix_socket_and_ap_wire_export_roundtrip_end_to_end() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let niri_sock = dir.path().join("niri.sock");
    let sys_dir = dir.path().join("sys");

    // Spawn mock `$NIRI_SOCKET` Unix IPC responder.
    let listener = UnixListener::bind(&niri_sock).unwrap_or_else(|e| panic!("bind niri mock: {e}"));
    let seen_actions = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_actions_srv = Arc::clone(&seen_actions);
    let niri_task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let actions = Arc::clone(&seen_actions_srv);
            tokio::spawn(async move {
                let (r, mut w) = stream.into_split();
                let mut reader = BufReader::new(r);
                let mut line = String::new();
                if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                    return;
                }
                let trimmed = line.trim();
                let reply = if trimmed == "\"Windows\"" {
                    json!({
                        "Ok": {
                            "Windows": [{
                                "id": 14,
                                "app_id": "com.mitchellh.ghostty",
                                "title": "alan — zsh",
                                "pid": 4821,
                                "is_focused": true,
                                "output": "eDP-1",
                                "layout": {
                                    "pos_in_scrolling_layout": [1, 1],
                                    "window_size": [1100, 1360]
                                }
                            }]
                        }
                    })
                } else if trimmed == "\"Outputs\"" {
                    json!({
                        "Ok": {
                            "Outputs": {
                                "eDP-1": {
                                    "modes": [{"width": 2560, "height": 1600, "refresh_rate": 60000}],
                                    "current_mode": 0,
                                    "logical": {"x": 0, "y": 0, "width": 1280, "height": 800, "scale": 2.0}
                                }
                            }
                        }
                    })
                } else {
                    actions.lock().await.push(trimmed.to_string());
                    json!({ "Ok": "Handled" })
                };
                let mut bytes = serde_json::to_vec(&reply).unwrap_or_default();
                bytes.push(b'\n');
                let _ = w.write_all(&bytes).await;
            });
        }
    });

    let backend = Arc::new(NiriCompositorBackend::new(NiriCompositorConfig {
        niri_socket: Some(niri_sock.clone()),
    }));
    let service = AlanSysCompositorService::bind(
        sys_dir,
        Arc::clone(&backend),
        SysMountPolicy::privileged_shell(),
    )
    .unwrap_or_else(|e| panic!("bind sys compositor: {e}"));

    // Connect real `aP` ImportedFileServer over Unix socket to `/srv/sys-win`.
    let win_stream = UnixStream::connect(service.socket_path(SysDomain::Win))
        .await
        .unwrap_or_else(|e| panic!("connect sys-win: {e}"));
    let (r, w) = win_stream.into_split();
    let win_client = ImportedFileServer::new(BufReader::new(r), w);

    let meta_bytes = ap_read_all(&win_client, &["windows", "w-14", "meta.json"])
        .await
        .unwrap_or_else(|e| panic!("read meta.json over aP wire: {e:?}"));
    let meta: WindowMeta =
        serde_json::from_slice(&meta_bytes).unwrap_or_else(|e| panic!("parse WindowMeta: {e}"));
    assert_eq!(meta.id, "w-14");
    assert_eq!(meta.app_id, "com.mitchellh.ghostty");
    assert!(meta.focused);

    // Concurrent Unix clients on the same domain socket must maintain isolated `aP` fid tables
    // (both clients can allocate identical `Fid(1)` simultaneously without collision).
    let win_stream_b = UnixStream::connect(service.socket_path(SysDomain::Win))
        .await
        .unwrap_or_else(|e| panic!("connect second sys-win: {e}"));
    let (rb, wb) = win_stream_b.into_split();
    let win_client_b = ImportedFileServer::new(BufReader::new(rb), wb);
    let shared_fid = Fid::new(1);
    win_client
        .walk(Fid::ROOT, shared_fid, &["status".into()])
        .await
        .unwrap_or_else(|e| panic!("client A walk Fid(1): {e:?}"));
    win_client_b
        .walk(Fid::ROOT, shared_fid, &["windows".into()])
        .await
        .unwrap_or_else(|e| panic!("client B walk Fid(1): {e:?}"));
    win_client
        .open(shared_fid, OpenMode::Read)
        .await
        .unwrap_or_else(|e| panic!("client A open Fid(1): {e:?}"));
    win_client_b
        .open(shared_fid, OpenMode::Read)
        .await
        .unwrap_or_else(|e| panic!("client B open Fid(1): {e:?}"));
    let a_bytes = win_client
        .read(shared_fid, 0, 4096)
        .await
        .unwrap_or_else(|e| panic!("client A read Fid(1): {e:?}"));
    let b_bytes = win_client_b
        .read(shared_fid, 0, 4096)
        .await
        .unwrap_or_else(|e| panic!("client B read Fid(1): {e:?}"));
    assert!(String::from_utf8_lossy(&a_bytes).contains("\"compositor\": \"niri\""));
    assert_eq!(String::from_utf8_lossy(&b_bytes).trim(), "w-14");
    let _ = win_client.clunk(shared_fid).await;
    let _ = win_client_b.clunk(shared_fid).await;

    // Focus command over aP ctl forwards to mock `$NIRI_SOCKET`.
    ap_write_ctl(&win_client, &["windows", "w-14", "ctl"], "focus")
        .await
        .unwrap_or_else(|e| panic!("focus ctl: {e:?}"));
    assert!(
        seen_actions
            .lock()
            .await
            .iter()
            .any(|a| a.contains("FocusWindow") && a.contains("14"))
    );

    // Connect to `/srv/sys-security`: niri reports Unverifiable and Unsupported native overlay.
    let sec_stream = UnixStream::connect(service.socket_path(SysDomain::Security))
        .await
        .unwrap_or_else(|e| panic!("connect sys-security: {e}"));
    let (sr, sw) = sec_stream.into_split();
    let sec_client = ImportedFileServer::new(BufReader::new(sr), sw);

    let sec_leaf = ap_read_all(&sec_client, &["secure_input"])
        .await
        .unwrap_or_else(|e| panic!("read secure_input: {e:?}"));
    assert_eq!(sec_leaf, b"unverifiable\n");
    assert_eq!(
        ap_write_ctl(
            &sec_client,
            &["ctl"],
            r#"overlay-show {"visible":true,"click_through":true,"generation":1}"#,
        )
        .await,
        Err(ErrorCode::Unsupported)
    );

    // Connect to `/srv/sys-clipboard`: events stream is offset-resumable and NEVER contains plaintext;
    // reading `text` under Unverifiable without opt-in fails closed with SecretRedacted.
    let clip_stream = UnixStream::connect(service.socket_path(SysDomain::Clipboard))
        .await
        .unwrap_or_else(|e| panic!("connect sys-clipboard: {e}"));
    let (cr, cw) = clip_stream.into_split();
    let clip_client = ImportedFileServer::new(BufReader::new(cr), cw);

    let secret_clip = "super-secret-clipboard-token-778899";
    backend
        .update_clipboard_observation(
            Some(secret_clip.into()),
            None,
            Some("ghostty".into()),
            false,
        )
        .await;
    assert_eq!(
        ap_read_all(&clip_client, &["text"]).await,
        Err(ErrorCode::SecretRedacted)
    );

    let ev_fid = Fid::fresh();
    clip_client
        .walk(Fid::ROOT, ev_fid, &["events".to_string()])
        .await
        .unwrap_or_else(|e| panic!("walk events: {e:?}"));
    clip_client
        .open(ev_fid, OpenMode::Read)
        .await
        .unwrap_or_else(|e| panic!("open events: {e:?}"));
    let first_chunk =
        tokio::time::timeout(Duration::from_secs(2), clip_client.read(ev_fid, 0, 4096))
            .await
            .unwrap_or_else(|_| panic!("timeout reading first clipboard event"))
            .unwrap_or_else(|e| panic!("read first event: {e:?}"));
    let first_text = String::from_utf8(first_chunk).unwrap_or_default();
    assert!(!first_text.contains(secret_clip));
    let ev1: SysEvent =
        serde_json::from_str(first_text.trim()).unwrap_or_else(|e| panic!("parse SysEvent: {e}"));
    assert_eq!(ev1.domain, "clipboard");
    assert_eq!(ev1.kind, "clipboard_changed");

    // Resume from byte offset without polling when a second sensitive clipboard update arrives.
    let next_offset = first_text.len() as u64;
    let backend_clone = Arc::clone(&backend);
    let emit_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(25)).await;
        backend_clone
            .update_clipboard_observation(
                Some("pw-123".into()),
                None,
                Some("keepassxc".into()),
                true,
            )
            .await;
    });
    let second_chunk = tokio::time::timeout(
        Duration::from_secs(2),
        clip_client.read(ev_fid, next_offset, 4096),
    )
    .await
    .unwrap_or_else(|_| panic!("timeout resuming clipboard events"))
    .unwrap_or_else(|e| panic!("read second event: {e:?}"));
    let _ = emit_task.await;
    let second_text = String::from_utf8(second_chunk).unwrap_or_default();
    assert!(!second_text.contains("pw-123"));
    let ev2: SysEvent =
        serde_json::from_str(second_text.trim()).unwrap_or_else(|e| panic!("parse ev2: {e}"));
    assert_eq!(ev2.data["sensitive_hint"], true);
    let _ = clip_client.clunk(ev_fid).await;

    // `niri` clipboard `clear` and per-output `dpms` must report `Unsupported` truthfully,
    // while session-global `dpms all off` forwards `PowerOffMonitors`.
    assert_eq!(
        ap_write_ctl(&clip_client, &["ctl"], "clear").await,
        Err(ErrorCode::Unsupported)
    );
    let disp_stream = UnixStream::connect(service.socket_path(SysDomain::Display))
        .await
        .unwrap_or_else(|e| panic!("connect sys-display: {e}"));
    let (dr, dw) = disp_stream.into_split();
    let disp_client = ImportedFileServer::new(BufReader::new(dr), dw);
    assert_eq!(
        ap_write_ctl(&disp_client, &["ctl"], "dpms eDP-1 off").await,
        Err(ErrorCode::Unsupported)
    );
    assert_eq!(
        ap_write_ctl(&disp_client, &["ctl"], "dpms all off").await,
        Ok(())
    );
    assert!(
        seen_actions
            .lock()
            .await
            .iter()
            .any(|a| a.contains("PowerOffMonitors"))
    );

    service.shutdown().await;
    niri_task.abort();
}

#[tokio::test]
async fn niri_event_observer_emits_window_events_without_snapshot_reads() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let niri_sock = dir.path().join("niri-obs.sock");
    let sys_dir = dir.path().join("sys-obs");
    let window_count = Arc::new(std::sync::atomic::AtomicUsize::new(1));
    let count_srv = Arc::clone(&window_count);

    let listener = UnixListener::bind(&niri_sock).unwrap_or_else(|e| panic!("bind niri mock: {e}"));
    let niri_task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let count_ref = Arc::clone(&count_srv);
            tokio::spawn(async move {
                let (r, mut w) = stream.into_split();
                let mut reader = BufReader::new(r);
                let mut line = String::new();
                if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                    return;
                }
                let trimmed = line.trim();
                let reply = if trimmed == "\"Windows\"" {
                    let mut wins = vec![json!({
                        "id": 1,
                        "app_id": "ghostty",
                        "title": "term-1",
                        "is_focused": true,
                        "layout": { "window_size": [800, 600] }
                    })];
                    if count_ref.load(std::sync::atomic::Ordering::Acquire) >= 2 {
                        wins.push(json!({
                            "id": 2,
                            "app_id": "cadio",
                            "title": "Cadio",
                            "is_focused": false,
                            "layout": { "window_size": [1000, 700] }
                        }));
                    }
                    json!({ "Ok": { "Windows": wins } })
                } else if trimmed == "\"Outputs\"" {
                    json!({ "Ok": { "Outputs": {} } })
                } else {
                    json!({ "Err": "EventStream unsupported in mock" })
                };
                let mut bytes = serde_json::to_vec(&reply).unwrap_or_default();
                bytes.push(b'\n');
                let _ = w.write_all(&bytes).await;
            });
        }
    });

    let backend = Arc::new(NiriCompositorBackend::new(NiriCompositorConfig {
        niri_socket: Some(niri_sock),
    }));
    let _ = backend.refresh_from_niri().await;
    let service =
        AlanSysCompositorService::bind(sys_dir, Arc::clone(&backend), SysMountPolicy::read_only())
            .unwrap_or_else(|e| panic!("bind sys compositor: {e}"));

    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let observer = backend.spawn_event_observer(stop_rx, Duration::from_millis(60));

    let win_stream = UnixStream::connect(service.socket_path(SysDomain::Win))
        .await
        .unwrap_or_else(|e| panic!("connect sys-win: {e}"));
    let (r, w) = win_stream.into_split();
    let win_client = ImportedFileServer::new(BufReader::new(r), w);

    let ev_fid = Fid::fresh();
    win_client
        .walk(Fid::ROOT, ev_fid, &["events".to_string()])
        .await
        .unwrap_or_else(|e| panic!("walk win events: {e:?}"));
    win_client
        .open(ev_fid, OpenMode::Read)
        .await
        .unwrap_or_else(|e| panic!("open win events: {e:?}"));
    let initial_len = win_client
        .stat(ev_fid)
        .await
        .unwrap_or_else(|e| panic!("stat win events: {e:?}"))
        .length;

    // External window appears with ZERO client snapshot reads -> background observer emits it.
    window_count.store(2, std::sync::atomic::Ordering::Release);
    let chunk = tokio::time::timeout(
        Duration::from_secs(2),
        win_client.read(ev_fid, initial_len, 4096),
    )
    .await
    .unwrap_or_else(|_| panic!("timeout waiting for background window_opened event"))
    .unwrap_or_else(|e| panic!("read win events: {e:?}"));
    let text = String::from_utf8(chunk).unwrap_or_default();
    assert!(
        text.contains("window_opened") && text.contains("w-2"),
        "got: {text}"
    );

    let _ = win_client.clunk(ev_fid).await;
    let _ = stop_tx.send(true);
    let _ = observer.await;
    service.shutdown().await;
    niri_task.abort();
}

#[tokio::test]
async fn niri_refresh_emits_display_events_and_serializes_concurrent_snapshots() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let niri_sock = dir.path().join("niri-disp-serial.sock");
    let sys_dir = dir.path().join("sys-disp-serial");
    let phase = Arc::new(AtomicUsize::new(0));
    let out_calls = Arc::new(AtomicUsize::new(0));
    let first_win_fetched = Arc::new(tokio::sync::Notify::new());
    let phase_srv = Arc::clone(&phase);
    let out_calls_srv = Arc::clone(&out_calls);
    let win_fetched_srv = Arc::clone(&first_win_fetched);

    let listener = UnixListener::bind(&niri_sock).unwrap_or_else(|e| panic!("bind mock: {e}"));
    let niri_task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let phase_ref = Arc::clone(&phase_srv);
            let out_ref = Arc::clone(&out_calls_srv);
            let win_notify = Arc::clone(&win_fetched_srv);
            tokio::spawn(async move {
                let (r, mut w) = stream.into_split();
                let mut reader = BufReader::new(r);
                let mut line = String::new();
                if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                    return;
                }
                let p = phase_ref.load(Ordering::Acquire);
                let reply = match line.trim() {
                    "\"Windows\"" => {
                        let mut wins = vec![json!({
                            "id": 1, "app_id": "ghostty", "title": "t1", "is_focused": true,
                            "layout": { "window_size": [800, 600] }
                        })];
                        if p >= 2 {
                            wins.push(json!({
                                "id": 2, "app_id": "cadio", "title": "c2", "is_focused": false,
                                "layout": { "window_size": [900, 700] }
                            }));
                        }
                        if p == 1 {
                            win_notify.notify_waiters();
                        }
                        json!({ "Ok": { "Windows": wins } })
                    }
                    "\"Outputs\"" => {
                        let n = out_ref.fetch_add(1, Ordering::AcqRel);
                        if n == 1 {
                            tokio::time::sleep(Duration::from_millis(120)).await;
                        }
                        let mut outputs = serde_json::Map::new();
                        let scale = if p >= 3 { 2.0 } else { 1.0 };
                        outputs.insert(
                            "eDP-1".into(),
                            json!({
                                "logical": { "x": 0, "y": 0, "width": 1280, "height": 800, "scale": scale },
                                "modes": [{ "width": 2560, "height": 1600, "refresh_rate": 60000 }],
                                "current_mode": 0
                            }),
                        );
                        if n >= 2 && (p == 2 || p == 3) {
                            outputs.insert(
                                "HDMI-A-1".into(),
                                json!({
                                    "logical": { "x": 1280, "y": 0, "width": 1920, "height": 1080, "scale": 1.0 },
                                    "modes": [{ "width": 1920, "height": 1080, "refresh_rate": 60000 }],
                                    "current_mode": 0
                                }),
                            );
                        }
                        json!({ "Ok": { "Outputs": outputs } })
                    }
                    _ => json!({ "Err": "unsupported" }),
                };
                let mut bytes = serde_json::to_vec(&reply).unwrap_or_default();
                bytes.push(b'\n');
                let _ = w.write_all(&bytes).await;
            });
        }
    });

    let backend = Arc::new(NiriCompositorBackend::new(NiriCompositorConfig {
        niri_socket: Some(niri_sock),
    }));
    backend
        .refresh_from_niri()
        .await
        .unwrap_or_else(|e| panic!("initial refresh: {e:?}"));

    let service =
        AlanSysCompositorService::bind(sys_dir, Arc::clone(&backend), SysMountPolicy::read_only())
            .unwrap_or_else(|e| panic!("bind sys: {e}"));
    let disp_stream = UnixStream::connect(service.socket_path(SysDomain::Display))
        .await
        .unwrap_or_else(|e| panic!("connect sys-display: {e}"));
    let (dr, dw) = disp_stream.into_split();
    let disp_client = ImportedFileServer::new(BufReader::new(dr), dw);
    let ev_fid = Fid::fresh();
    disp_client
        .walk(Fid::ROOT, ev_fid, &["events".to_string()])
        .await
        .unwrap_or_else(|e| panic!("walk display events: {e:?}"));
    disp_client
        .open(ev_fid, OpenMode::Read)
        .await
        .unwrap_or_else(|e| panic!("open display events: {e:?}"));
    let mut offset = disp_client
        .stat(ev_fid)
        .await
        .unwrap_or_else(|e| panic!("stat display events: {e:?}"))
        .length;

    // Overlap a slow refresh (phase 1: only w-1) with a newer refresh (phase 2: w-1 + w-2 + HDMI-A-1).
    // Serialization guarantees phase 1 completes first and cannot overwrite phase 2's snapshot.
    phase.store(1, Ordering::Release);
    let b1 = Arc::clone(&backend);
    let slow_refresh = tokio::spawn(async move { b1.refresh_from_niri().await });
    first_win_fetched.notified().await;
    phase.store(2, Ordering::Release);
    let b2 = Arc::clone(&backend);
    let newer_refresh = tokio::spawn(async move { b2.refresh_from_niri().await });
    assert_eq!(slow_refresh.await.unwrap_or(Err(ErrorCode::Io)), Ok(()));
    assert_eq!(newer_refresh.await.unwrap_or(Err(ErrorCode::Io)), Ok(()));

    let ids = backend
        .list_window_ids()
        .await
        .unwrap_or_else(|e| panic!("list windows: {e:?}"));
    assert_eq!(ids, vec!["w-1".to_string(), "w-2".to_string()]);
    let added = String::from_utf8(
        disp_client
            .read(ev_fid, offset, 4096)
            .await
            .unwrap_or_else(|e| panic!("read output_added: {e:?}")),
    )
    .unwrap_or_default();
    offset += added.len() as u64;
    assert!(
        added.contains("output_added") && added.contains("HDMI-A-1"),
        "got: {added}"
    );

    // Phase 3: eDP-1 scale changes -> output_changed. Phase 4: HDMI-A-1 disconnects -> output_removed.
    phase.store(3, Ordering::Release);
    assert_eq!(backend.refresh_from_niri().await, Ok(()));
    let changed = String::from_utf8(
        disp_client
            .read(ev_fid, offset, 4096)
            .await
            .unwrap_or_else(|e| panic!("read output_changed: {e:?}")),
    )
    .unwrap_or_default();
    offset += changed.len() as u64;
    assert!(
        changed.contains("output_changed") && changed.contains("eDP-1"),
        "got: {changed}"
    );

    phase.store(4, Ordering::Release);
    assert_eq!(backend.refresh_from_niri().await, Ok(()));
    let removed = String::from_utf8(
        disp_client
            .read(ev_fid, offset, 4096)
            .await
            .unwrap_or_else(|e| panic!("read output_removed: {e:?}")),
    )
    .unwrap_or_default();
    assert!(
        removed.contains("output_removed") && removed.contains("HDMI-A-1"),
        "got: {removed}"
    );

    let _ = disp_client.clunk(ev_fid).await;
    service.shutdown().await;
    niri_task.abort();
}
