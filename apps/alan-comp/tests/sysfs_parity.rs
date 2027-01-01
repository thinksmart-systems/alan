//! Live Unix-socket `aP` parity tests for `alan-comp` across all five compositor domains
//! (`sys-{win,security,input,clipboard,display}.sock`).

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use alan_ap::{ErrorCode, Fid, FileServer, ImportedFileServer, OpenMode};
use alan_comp::{
    ALAN_COMP_MVP_SECURE_INPUT_REASON, AlanCompBackend, AlanCompConfig, CompositorCommand,
    DEFAULT_HEADLESS_OUTPUT, WindowInput,
};
use alan_sysfs::{
    AlanSysCompositorService, ClipboardStatus, DisplayOutputMeta, DisplayStatus, InputStatus,
    LockState, PrivacyShieldMode, SecureInputState, SecurityStatus, SysDomain, SysEvent,
    SysIdleSource, SysMountPolicy, WinStatus, WindowMeta,
};
use tokio::io::BufReader;
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

type UnixApClient = ImportedFileServer<BufReader<OwnedReadHalf>, OwnedWriteHalf>;

async fn connect_domain(path: &Path) -> UnixApClient {
    let stream = UnixStream::connect(path)
        .await
        .unwrap_or_else(|e| panic!("connect {}: {e}", path.display()));
    let (read_half, write_half) = stream.into_split();
    ImportedFileServer::new(BufReader::new(read_half), write_half)
}

async fn ap_read_all(client: &UnixApClient, parts: &[&str]) -> Result<Vec<u8>, ErrorCode> {
    let fid = Fid::fresh();
    let names: Vec<String> = parts.iter().map(|s| (*s).to_string()).collect();
    client.walk(Fid::ROOT, fid, &names).await?;
    if let Err(err) = client.open(fid, OpenMode::Read).await {
        let _ = client.clunk(fid).await;
        return Err(err);
    }
    let mut out = Vec::new();
    let mut offset = 0u64;
    loop {
        match client.read(fid, offset, 8192).await {
            Ok(chunk) if chunk.is_empty() => break,
            Ok(chunk) => {
                offset = offset.saturating_add(chunk.len() as u64);
                out.extend_from_slice(&chunk);
            }
            Err(err) => {
                let _ = client.clunk(fid).await;
                return Err(err);
            }
        }
    }
    client.clunk(fid).await?;
    Ok(out)
}

async fn ap_write_ctl(
    client: &UnixApClient,
    parts: &[&str],
    payload: &str,
) -> Result<(), ErrorCode> {
    let fid = Fid::fresh();
    let names: Vec<String> = parts.iter().map(|s| (*s).to_string()).collect();
    client.walk(Fid::ROOT, fid, &names).await?;
    if let Err(err) = client.open(fid, OpenMode::Write).await {
        let _ = client.clunk(fid).await;
        return Err(err);
    }
    if let Err(err) = client.write(fid, 0, payload.as_bytes()).await {
        let _ = client.clunk(fid).await;
        return Err(err);
    }
    client.clunk(fid).await
}

fn sample_window(id: &str, title: &str) -> WindowInput {
    WindowInput {
        id: id.to_string(),
        app_id: format!("systems.thinksmart.{id}"),
        title: title.to_string(),
        pid: Some(4242),
        cgroup: Some("/user.slice/alan.scope".to_string()),
        alan_process: None,
        output: None,
        width_ratio: None,
        privacy_shield: PrivacyShieldMode::Normal,
    }
}

#[tokio::test]
async fn unix_socket_parity_layout_security_clipboard_display_events_and_shutdown() {
    let temp = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let sock_dir = temp.path().join("sys");

    let (backend, mut cmd_rx) =
        AlanCompBackend::with_command_channel(AlanCompConfig::default(), 64);
    let backend = Arc::new(backend);
    backend
        .register_default_headless_output()
        .await
        .unwrap_or_else(|e| panic!("register default output: {e:?}"));
    backend
        .add_window(sample_window("w-1", "SENTINEL_WINDOW_TITLE_1"))
        .await
        .unwrap_or_else(|e| panic!("add w-1: {e:?}"));
    backend
        .add_window(sample_window("w-2", "SENTINEL_WINDOW_TITLE_2"))
        .await
        .unwrap_or_else(|e| panic!("add w-2: {e:?}"));
    backend
        .add_window(sample_window("w-3", "SENTINEL_WINDOW_TITLE_3"))
        .await
        .unwrap_or_else(|e| panic!("add w-3: {e:?}"));

    let svc = AlanSysCompositorService::bind(
        sock_dir.clone(),
        Arc::clone(&backend),
        SysMountPolicy::privileged_shell(),
    )
    .unwrap_or_else(|e| panic!("bind service: {e}"));

    // 1. Verify 0700 socket dir and 0600 permissions on all 5 compositor sockets.
    let dir_mode = std::fs::metadata(&sock_dir)
        .unwrap_or_else(|e| panic!("stat dir: {e}"))
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(dir_mode, 0o700);
    for domain in SysDomain::COMPOSITOR_DOMAINS {
        let sock = svc.socket_path(domain);
        let mode = std::fs::symlink_metadata(&sock)
            .unwrap_or_else(|e| panic!("stat {}: {e}", sock.display()))
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    // 2. Connect to all 5 sockets over live Unix-domain aP.
    let win = connect_domain(&svc.socket_path(SysDomain::Win)).await;
    let sec = connect_domain(&svc.socket_path(SysDomain::Security)).await;
    let inp = connect_domain(&svc.socket_path(SysDomain::Input)).await;
    let clip = connect_domain(&svc.socket_path(SysDomain::Clipboard)).await;
    let disp = connect_domain(&svc.socket_path(SysDomain::Display)).await;

    // 3. Honest Step 3 security posture + lock state + revoke-all.
    let sec_status: SecurityStatus = serde_json::from_slice(
        &ap_read_all(&sec, &["status"])
            .await
            .unwrap_or_else(|e| panic!("read security/status: {e:?}")),
    )
    .unwrap_or_else(|e| panic!("parse security/status: {e}"));
    assert_eq!(sec_status.compositor, "alan-comp");
    assert!(sec_status.backend_connected);
    assert_eq!(sec_status.secure_input, SecureInputState::Unverifiable);
    assert_eq!(
        sec_status.secure_input_reason,
        ALAN_COMP_MVP_SECURE_INPUT_REASON
    );
    assert!(!sec_status.privacy_shield_enforced);
    assert!(!sec_status.native_overlay_supported);
    assert_eq!(sec_status.lock_state, LockState::Unlocked);
    assert_eq!(
        ap_read_all(&sec, &["secure_input"])
            .await
            .unwrap_or_else(|e| panic!("read secure_input: {e:?}")),
        b"unverifiable\n"
    );
    assert_eq!(
        ap_write_ctl(&sec, &["ctl"], "overlay-hide").await,
        Err(ErrorCode::Unsupported)
    );
    assert_eq!(ap_write_ctl(&sec, &["ctl"], "revoke-all").await, Ok(()));
    assert_eq!(cmd_rx.try_recv(), Ok(CompositorCommand::EmergencyRevokeAll));

    // 4. Layout & column mutations via `/mnt/sys/win` + PasswordInput non-downgrade.
    let win_status: WinStatus = serde_json::from_slice(
        &ap_read_all(&win, &["status"])
            .await
            .unwrap_or_else(|e| panic!("read win/status: {e:?}")),
    )
    .unwrap_or_else(|e| panic!("parse win/status: {e}"));
    assert_eq!(win_status.compositor, "alan-comp");
    assert_eq!(win_status.window_count, 3);
    assert_eq!(win_status.focused_id.as_deref(), Some("w-3"));
    assert!(!win_status.privacy_shield_supported);

    assert_eq!(
        ap_write_ctl(&win, &["ctl"], "move-column w-3 0").await,
        Ok(())
    );
    assert_eq!(
        ap_write_ctl(&win, &["windows", "w-3", "resize"], "0.75").await,
        Err(ErrorCode::NotFound)
    );
    assert_eq!(
        ap_write_ctl(&win, &["windows", "w-3", "ctl"], "resize 0.75").await,
        Ok(())
    );
    assert_eq!(
        ap_write_ctl(&win, &["windows", "w-3", "ctl"], "maximize").await,
        Ok(())
    );
    let w3_meta: WindowMeta = serde_json::from_slice(
        &ap_read_all(&win, &["windows", "w-3", "meta.json"])
            .await
            .unwrap_or_else(|e| panic!("read w-3 meta: {e:?}")),
    )
    .unwrap_or_else(|e| panic!("parse w-3 meta: {e}"));
    assert_eq!(w3_meta.column_index, Some(0));
    assert_eq!(w3_meta.rect.width, 1904); // 1920 - 2*8 gap

    // Focus w-1, then scroll-to w-2 without changing focus.
    assert_eq!(ap_write_ctl(&win, &["ctl"], "focus w-1").await, Ok(()));
    assert_eq!(
        cmd_rx.try_recv(),
        Ok(CompositorCommand::FocusWindow {
            window_id: "w-1".into()
        })
    );
    assert_eq!(ap_write_ctl(&win, &["ctl"], "scroll-to w-2").await, Ok(()));
    let w1_after: WindowMeta = serde_json::from_slice(
        &ap_read_all(&win, &["windows", "w-1", "meta.json"])
            .await
            .unwrap_or_else(|e| panic!("read w-1 meta: {e:?}")),
    )
    .unwrap_or_else(|e| panic!("parse w-1 meta: {e}"));
    assert!(w1_after.focused);

    // Privileged set-privacy works for Normal <-> Sensitive, but NEVER downgrades PasswordInput.
    assert_eq!(
        ap_write_ctl(&win, &["ctl"], "set-privacy w-1 sensitive").await,
        Ok(())
    );
    backend
        .set_window_password_input("w-1", true)
        .await
        .unwrap_or_else(|e| panic!("set password input: {e:?}"));
    assert_eq!(
        ap_write_ctl(&win, &["ctl"], "set-privacy w-1 normal").await,
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(
        ap_read_all(&win, &["windows", "w-1", "snapshot.png"]).await,
        Err(ErrorCode::SecretRedacted)
    );

    // 5. Clipboard protection: SecretRedacted under Unverifiable secure_input & sensitive_hint,
    //    and ZERO plaintext ever written to `/mnt/sys/clipboard/events`.
    let sentinel_clipboard_text = "SENTINEL_CLIPBOARD_PAYLOAD_987654";
    assert_eq!(
        ap_write_ctl(
            &clip,
            &["ctl"],
            &format!("set-text \"{sentinel_clipboard_text}\"")
        )
        .await,
        Ok(())
    );
    assert_eq!(
        cmd_rx.try_recv(),
        Ok(CompositorCommand::ClipboardSetText {
            text: sentinel_clipboard_text.into()
        })
    );
    // Reading text fails closed with SecretRedacted because secure_input is Unverifiable.
    assert_eq!(
        ap_read_all(&clip, &["text"]).await,
        Err(ErrorCode::SecretRedacted)
    );
    backend
        .update_clipboard(
            Some("never-stored".into()),
            Some("never-primary".into()),
            Some("1password".into()),
            true,
        )
        .await;
    let clip_status: ClipboardStatus = serde_json::from_slice(
        &ap_read_all(&clip, &["status"])
            .await
            .unwrap_or_else(|e| panic!("read clip/status: {e:?}")),
    )
    .unwrap_or_else(|e| panic!("parse clip/status: {e}"));
    assert!(clip_status.sensitive_hint);
    assert!(clip_status.mime_types.is_empty());
    assert!(!clip_status.primary_available);
    assert_eq!(
        ap_read_all(&clip, &["text"]).await,
        Err(ErrorCode::SecretRedacted)
    );
    assert_eq!(ap_write_ctl(&clip, &["ctl"], "clear").await, Ok(()));
    assert_eq!(cmd_rx.try_recv(), Ok(CompositorCommand::ClipboardClear));

    // Verify metadata-only offset-resumable clipboard events contain ZERO plaintext.
    let ev_fid = Fid::fresh();
    clip.walk(Fid::ROOT, ev_fid, &["events".into()])
        .await
        .unwrap_or_else(|e| panic!("walk clip/events: {e:?}"));
    clip.open(ev_fid, OpenMode::Read)
        .await
        .unwrap_or_else(|e| panic!("open clip/events: {e:?}"));
    let chunk1 = clip
        .read(ev_fid, 0, 16_384)
        .await
        .unwrap_or_else(|e| panic!("read clip/events: {e:?}"));
    let text1 = String::from_utf8(chunk1.clone()).unwrap_or_else(|e| panic!("utf8: {e}"));
    assert!(!text1.contains(sentinel_clipboard_text));
    assert!(!text1.contains("never-stored"));
    let parsed_events: Vec<SysEvent> = text1
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("parse event: {e}")))
        .collect();
    assert!(parsed_events.len() >= 3);
    assert_eq!(parsed_events[0].domain, "clipboard");

    // Emit one more event and resume strictly from previous byte offset.
    assert_eq!(ap_write_ctl(&clip, &["ctl"], "clear").await, Ok(()));
    let chunk2 = clip
        .read(ev_fid, chunk1.len() as u64, 16_384)
        .await
        .unwrap_or_else(|e| panic!("resume clip/events: {e:?}"));
    let resumed: SysEvent =
        serde_json::from_slice(&chunk2).unwrap_or_else(|e| panic!("parse resumed event: {e}"));
    assert_eq!(
        resumed.seq,
        parsed_events
            .last()
            .unwrap_or_else(|| panic!("nonempty"))
            .seq
            + 1
    );
    clip.clunk(ev_fid)
        .await
        .unwrap_or_else(|e| panic!("clunk clip/events: {e:?}"));

    // Verify win/events never carries window titles.
    let win_ev_fid = Fid::fresh();
    win.walk(Fid::ROOT, win_ev_fid, &["events".into()])
        .await
        .unwrap_or_else(|e| panic!("walk win/events: {e:?}"));
    win.open(win_ev_fid, OpenMode::Read)
        .await
        .unwrap_or_else(|e| panic!("open win/events: {e:?}"));
    let win_ev_bytes = win
        .read(win_ev_fid, 0, 16_384)
        .await
        .unwrap_or_else(|e| panic!("read win/events: {e:?}"));
    let win_ev_text = String::from_utf8(win_ev_bytes).unwrap_or_else(|e| panic!("utf8: {e}"));
    assert!(!win_ev_text.contains("SENTINEL_WINDOW_TITLE"));
    win.clunk(win_ev_fid)
        .await
        .unwrap_or_else(|e| panic!("clunk win/events: {e:?}"));

    // 6. Input idle tracking + cancel-all.
    backend.record_physical_input().await;
    let inp_status: InputStatus = serde_json::from_slice(
        &ap_read_all(&inp, &["status"])
            .await
            .unwrap_or_else(|e| panic!("read input/status: {e:?}")),
    )
    .unwrap_or_else(|e| panic!("parse input/status: {e}"));
    assert_eq!(inp_status.idle_source, SysIdleSource::LibinputPhysical);
    assert!(inp_status.idle_secs.is_some());
    assert!(!inp_status.virtual_seat_supported);
    let idle_text = String::from_utf8(
        ap_read_all(&inp, &["idle_secs"])
            .await
            .unwrap_or_else(|e| panic!("read idle_secs: {e:?}")),
    )
    .unwrap_or_else(|e| panic!("utf8 idle_secs: {e}"));
    assert!(idle_text.trim().parse::<f64>().is_ok());
    assert_eq!(ap_write_ctl(&inp, &["ctl"], "cancel-all").await, Ok(()));

    // 7. Display mutations (DPMS, scale, mode, brightness).
    assert_eq!(
        ap_write_ctl(
            &disp,
            &["ctl"],
            &format!("set-scale {DEFAULT_HEADLESS_OUTPUT} 1.5")
        )
        .await,
        Ok(())
    );
    assert_eq!(
        ap_write_ctl(
            &disp,
            &["outputs", DEFAULT_HEADLESS_OUTPUT, "ctl"],
            "set-brightness 65"
        )
        .await,
        Ok(())
    );
    assert_eq!(
        ap_write_ctl(
            &disp,
            &["ctl"],
            &format!("dpms {DEFAULT_HEADLESS_OUTPUT} off")
        )
        .await,
        Ok(())
    );
    let out_meta: DisplayOutputMeta = serde_json::from_slice(
        &ap_read_all(&disp, &["outputs", DEFAULT_HEADLESS_OUTPUT, "meta.json"])
            .await
            .unwrap_or_else(|e| panic!("read output meta: {e:?}")),
    )
    .unwrap_or_else(|e| panic!("parse output meta: {e}"));
    assert!((out_meta.scale - 1.5).abs() < f32::EPSILON);
    assert_eq!(out_meta.brightness_percent, Some(65));
    assert_eq!(out_meta.dpms_on, Some(false));
    assert_eq!(
        ap_read_all(&disp, &["outputs", DEFAULT_HEADLESS_OUTPUT, "brightness"])
            .await
            .unwrap_or_else(|e| panic!("read brightness: {e:?}")),
        b"65\n"
    );
    let disp_status: DisplayStatus = serde_json::from_slice(
        &ap_read_all(&disp, &["status"])
            .await
            .unwrap_or_else(|e| panic!("read display/status: {e:?}")),
    )
    .unwrap_or_else(|e| panic!("parse display/status: {e}"));
    assert_eq!(disp_status.compositor, "alan-comp");
    assert_eq!(
        disp_status.primary_output.as_deref(),
        Some(DEFAULT_HEADLESS_OUTPUT)
    );

    // 8. Clean shutdown removes all 5 sockets promptly even with open client connections.
    tokio::time::timeout(Duration::from_secs(3), svc.shutdown())
        .await
        .unwrap_or_else(|_| panic!("shutdown timed out"));
    for domain in SysDomain::COMPOSITOR_DOMAINS {
        assert!(!sock_dir.join(domain.socket_filename()).exists());
    }
}

#[tokio::test]
async fn enforces_read_only_and_non_privileged_mount_boundaries_over_unix_sockets() {
    let temp = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let ro_dir = temp.path().join("ro");
    let rw_dir = temp.path().join("rw");

    let backend = Arc::new(AlanCompBackend::new(AlanCompConfig::default()));
    backend
        .register_default_headless_output()
        .await
        .unwrap_or_else(|e| panic!("register headless: {e:?}"));
    backend
        .add_window(sample_window("w-1", "Editor"))
        .await
        .unwrap_or_else(|e| panic!("add w-1: {e:?}"));

    // :ro mount rejects ctl opens at dial/open time with ErrorCode::NoAccess.
    let ro_svc = AlanSysCompositorService::bind(
        ro_dir.clone(),
        Arc::clone(&backend),
        SysMountPolicy::read_only(),
    )
    .unwrap_or_else(|e| panic!("bind ro: {e}"));
    let ro_win = connect_domain(&ro_svc.socket_path(SysDomain::Win)).await;
    assert_eq!(
        ap_write_ctl(&ro_win, &["ctl"], "focus w-1").await,
        Err(ErrorCode::NoAccess)
    );
    let ro_disp = connect_domain(&ro_svc.socket_path(SysDomain::Display)).await;
    assert_eq!(
        ap_write_ctl(&ro_disp, &["ctl"], "dpms all off").await,
        Err(ErrorCode::NoAccess)
    );

    // Standard :rw (non-privileged) mount allows focus/scroll but rejects privileged set-privacy.
    let rw_svc = AlanSysCompositorService::bind(
        rw_dir.clone(),
        Arc::clone(&backend),
        SysMountPolicy::read_write(),
    )
    .unwrap_or_else(|e| panic!("bind rw: {e}"));
    let rw_win = connect_domain(&rw_svc.socket_path(SysDomain::Win)).await;
    assert_eq!(ap_write_ctl(&rw_win, &["ctl"], "focus w-1").await, Ok(()));
    assert_eq!(
        ap_write_ctl(&rw_win, &["ctl"], "set-privacy w-1 sensitive").await,
        Err(ErrorCode::NoAccess)
    );
    let rw_sec = connect_domain(&rw_svc.socket_path(SysDomain::Security)).await;
    assert_eq!(
        ap_write_ctl(&rw_sec, &["ctl"], "overlay-hide").await,
        Err(ErrorCode::NoAccess)
    );

    ro_svc.shutdown().await;
    rw_svc.shutdown().await;
}

#[test]
fn cli_prints_valid_default_config_and_fails_closed_without_graphics_session() {
    use std::process::Command;

    let bin = env!("CARGO_BIN_EXE_alan-comp");

    let printed = Command::new(bin)
        .arg("--print-default-config")
        .output()
        .unwrap_or_else(|e| panic!("run --print-default-config: {e}"));
    assert!(printed.status.success());
    let stdout = String::from_utf8(printed.stdout).unwrap_or_else(|e| panic!("utf8 stdout: {e}"));
    assert_eq!(stdout, AlanCompConfig::default_toml());
    let parsed = AlanCompConfig::from_toml_str(&stdout)
        .unwrap_or_else(|e| panic!("parse printed config: {e}"));
    assert_eq!(parsed, AlanCompConfig::default());

    let temp = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let cfg_path = temp.path().join("alan-comp.toml");
    std::fs::write(&cfg_path, AlanCompConfig::default_toml())
        .unwrap_or_else(|e| panic!("write temp config: {e}"));

    #[cfg(not(target_os = "linux"))]
    for backend in ["drm", "winit"] {
        let out = Command::new(bin)
            .args(["--backend", backend, "--config"])
            .arg(&cfg_path)
            .output()
            .unwrap_or_else(|e| panic!("run --backend {backend}: {e}"));
        assert!(
            !out.status.success(),
            "--backend {backend} must fail closed on non-Linux hosts"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("requires Linux"),
            "unexpected stderr for --backend {backend}: {stderr}"
        );
    }

    #[cfg(target_os = "linux")]
    {
        let sock_dir = temp.path().join("sys");
        let out = Command::new(bin)
            .args(["--backend", "drm", "--config"])
            .arg(&cfg_path)
            .args(["--socket-dir"])
            .arg(&sock_dir)
            .env_remove("XDG_SEAT")
            .env_remove("SEATD_SOCK")
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .output()
            .unwrap_or_else(|e| panic!("run --backend drm without seat: {e}"));
        assert!(
            !out.status.success(),
            "--backend drm must fail closed when no seat/DRM device is available"
        );
    }
}
