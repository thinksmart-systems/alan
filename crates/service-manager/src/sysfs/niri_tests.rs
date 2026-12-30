use std::sync::Arc;
use std::time::Duration;

use alan_ap::{ErrorCode, Fid, FileServer, ImportedFileServer, OpenMode};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Mutex;

use super::compositor::SysCompositorBackend;
use super::niri::{AlanSysCompositorService, NiriCompositorBackend, NiriCompositorConfig};
use super::tests::{ap_read_all, ap_write_ctl};
use super::{DisplayOutputMeta, SysDomain, SysEvent, SysMountPolicy, WindowMeta};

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
                                "workspace_id": 10,
                                "is_focused": true,
                                "layout": {
                                    "pos_in_scrolling_layout": [1, 1],
                                    "window_size": [1100, 1360]
                                }
                            }]
                        }
                    })
                } else if trimmed == "\"Workspaces\"" {
                    json!({
                        "Ok": {
                            "Workspaces": [{
                                "id": 10,
                                "idx": 1,
                                "name": null,
                                "output": "eDP-1",
                                "is_urgent": false,
                                "is_active": true,
                                "is_focused": true,
                                "active_window_id": 14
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
                                },
                                "DP-2": {
                                    "modes": [{"width": 1920, "height": 1080, "refresh_rate": 60000}],
                                    "current_mode": null,
                                    "logical": null
                                }
                            }
                        }
                    })
                } else {
                    actions.lock().await.push(trimmed.to_string());
                    match serde_json::from_str::<serde_json::Value>(trimmed) {
                        Ok(v)
                            if v.get("Action").and_then(|a| a.get("FocusWindow")).is_some()
                                || v.get("Action")
                                    .and_then(|a| a.get("PowerOffMonitors"))
                                    .is_some()
                                || v.get("Action")
                                    .and_then(|a| a.get("PowerOnMonitors"))
                                    .is_some() =>
                        {
                            json!({ "Ok": "Handled" })
                        }
                        Ok(v) if v.get("Output").is_some() => {
                            let req = &v["Output"];
                            let out = req["output"].as_str().unwrap_or_default();
                            let valid_action = req["action"]["Scale"]["scale"]["Specific"].is_f64()
                                || req["action"]["Mode"]["mode"] == "Automatic"
                                || (req["action"]["Mode"]["mode"]["Specific"]["width"].is_u64()
                                    && req["action"]["Mode"]["mode"]["Specific"]["height"]
                                        .is_u64());
                            if !valid_action {
                                json!({ "Err": "invalid OutputAction payload" })
                            } else if out == "eDP-1" || out == "DP-2" {
                                json!({ "Ok": { "OutputConfigChanged": "Applied" } })
                            } else {
                                json!({ "Ok": { "OutputConfigChanged": "OutputWasMissing" } })
                            }
                        }
                        _ => json!({ "Err": "unsupported niri request" }),
                    }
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
    assert_eq!(meta.output.as_deref(), Some("eDP-1"));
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
    // Disabled output (`"logical": null`) reports `enabled = false` and `dpms_on = None`
    // (never inferring DPMS power state from `logical`).
    let dp2: DisplayOutputMeta = serde_json::from_slice(
        &ap_read_all(&disp_client, &["outputs", "DP-2", "meta.json"])
            .await
            .unwrap_or_else(|e| panic!("read DP-2 meta: {e:?}")),
    )
    .unwrap_or_else(|e| panic!("parse DP-2 meta: {e}"));
    assert!(!dp2.enabled && dp2.dpms_on.is_none());
    let edp_before: DisplayOutputMeta = serde_json::from_slice(
        &ap_read_all(&disp_client, &["outputs", "eDP-1", "meta.json"])
            .await
            .unwrap_or_else(|e| panic!("read eDP-1 meta: {e:?}")),
    )
    .unwrap_or_else(|e| panic!("parse eDP-1 meta: {e}"));
    assert!(edp_before.enabled && edp_before.dpms_on.is_none());

    // `dpms all off` records `dpms_on = Some(false)` and subsequent refreshes preserve it.
    assert_eq!(
        ap_write_ctl(&disp_client, &["ctl"], "dpms all off").await,
        Ok(())
    );
    assert_eq!(backend.refresh_from_niri().await, Ok(()));
    let edp_after: DisplayOutputMeta = serde_json::from_slice(
        &ap_read_all(&disp_client, &["outputs", "eDP-1", "meta.json"])
            .await
            .unwrap_or_else(|e| panic!("read eDP-1 meta after dpms: {e:?}")),
    )
    .unwrap_or_else(|e| panic!("parse eDP-1 after dpms: {e}"));
    assert_eq!(edp_after.dpms_on, Some(false));

    // `set-scale` / `set-mode` must emit upstream `Request::Output` (`OutputAction::Scale`/`Mode`).
    assert_eq!(
        ap_write_ctl(&disp_client, &["ctl"], "set-scale eDP-1 1.5").await,
        Ok(())
    );
    assert_eq!(
        ap_write_ctl(&disp_client, &["ctl"], "set-mode eDP-1 2560x1600@60").await,
        Ok(())
    );
    assert_eq!(
        ap_write_ctl(&disp_client, &["ctl"], "set-mode eDP-1 auto").await,
        Ok(())
    );
    assert_eq!(
        ap_write_ctl(&disp_client, &["ctl"], "set-mode eDP-1 bogusx").await,
        Err(ErrorCode::BadRequest)
    );
    assert_eq!(
        ap_write_ctl(&disp_client, &["ctl"], "set-scale HDMI-9 1.0").await,
        Err(ErrorCode::NotFound)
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
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
    let niri_sock = dir.path().join("niri-obs.sock");
    let sys_dir = dir.path().join("sys-obs");
    let window_count = Arc::new(AtomicUsize::new(1));
    let output_added = Arc::new(AtomicBool::new(false));
    let event_stream_connected = Arc::new(tokio::sync::Notify::new());
    let (stream_hold_tx, stream_hold_rx) = tokio::sync::watch::channel(false);
    let count_srv = Arc::clone(&window_count);
    let output_srv = Arc::clone(&output_added);
    let conn_srv = Arc::clone(&event_stream_connected);

    let listener = UnixListener::bind(&niri_sock).unwrap_or_else(|e| panic!("bind niri mock: {e}"));
    let niri_task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let count_ref = Arc::clone(&count_srv);
            let output_ref = Arc::clone(&output_srv);
            let conn_ref = Arc::clone(&conn_srv);
            let mut hold_rx = stream_hold_rx.clone();
            tokio::spawn(async move {
                let (r, mut w) = stream.into_split();
                let mut reader = BufReader::new(r);
                let mut line = String::new();
                if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                    return;
                }
                let trimmed = line.trim();
                if trimmed == "\"EventStream\"" {
                    let _ = w.write_all(b"{\"Ok\":\"Handled\"}\n").await;
                    let _ = w.flush().await;
                    conn_ref.notify_waiters();
                    // Hold stream healthy and silent (no niri output events exist upstream)
                    // until test shutdown so display-only refresh must come from the stream timer.
                    while !*hold_rx.borrow() {
                        if hold_rx.changed().await.is_err() {
                            break;
                        }
                    }
                    return;
                }
                let reply = if trimmed == "\"Windows\"" {
                    let mut wins = vec![json!({
                        "id": 1,
                        "app_id": "ghostty",
                        "title": "term-1",
                        "workspace_id": 10,
                        "is_focused": true,
                        "layout": { "window_size": [800, 600] }
                    })];
                    if count_ref.load(Ordering::Acquire) >= 2 {
                        wins.push(json!({
                            "id": 2,
                            "app_id": "cadio",
                            "title": "Cadio",
                            "workspace_id": 10,
                            "is_focused": false,
                            "layout": { "window_size": [1000, 700] }
                        }));
                    }
                    json!({ "Ok": { "Windows": wins } })
                } else if trimmed == "\"Workspaces\"" {
                    json!({ "Ok": { "Workspaces": [{ "id": 10, "idx": 1, "output": "eDP-1", "is_urgent": false, "is_active": true, "is_focused": true }] } })
                } else if trimmed == "\"Outputs\"" {
                    let mut outputs = serde_json::Map::new();
                    outputs.insert(
                        "eDP-1".into(),
                        json!({
                            "logical": { "x": 0, "y": 0, "width": 1280, "height": 800, "scale": 1.0 },
                            "modes": [{ "width": 2560, "height": 1600, "refresh_rate": 60000 }],
                            "current_mode": 0
                        }),
                    );
                    if output_ref.load(Ordering::Acquire) {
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
                } else {
                    json!({ "Err": "unsupported in observer mock" })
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
    tokio::time::timeout(Duration::from_secs(2), event_stream_connected.notified())
        .await
        .unwrap_or_else(|_| panic!("observer never connected EventStream"));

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

    let disp_stream = UnixStream::connect(service.socket_path(SysDomain::Display))
        .await
        .unwrap_or_else(|e| panic!("connect sys-display: {e}"));
    let (dr, dw) = disp_stream.into_split();
    let disp_client = ImportedFileServer::new(BufReader::new(dr), dw);
    let disp_fid = Fid::fresh();
    disp_client
        .walk(Fid::ROOT, disp_fid, &["events".to_string()])
        .await
        .unwrap_or_else(|e| panic!("walk disp events: {e:?}"));
    disp_client
        .open(disp_fid, OpenMode::Read)
        .await
        .unwrap_or_else(|e| panic!("open disp events: {e:?}"));
    let disp_initial_len = disp_client
        .stat(disp_fid)
        .await
        .unwrap_or_else(|e| panic!("stat disp events: {e:?}"))
        .length;

    // External window + display-only monitor hotplug while EventStream stays open and silent:
    // periodic timer alongside the connected stream must emit both without snapshot reads.
    window_count.store(2, Ordering::Release);
    output_added.store(true, Ordering::Release);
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
    let disp_chunk = tokio::time::timeout(
        Duration::from_secs(2),
        disp_client.read(disp_fid, disp_initial_len, 4096),
    )
    .await
    .unwrap_or_else(|_| panic!("timeout waiting for display output_added while EventStream open"))
    .unwrap_or_else(|e| panic!("read disp events: {e:?}"));
    let disp_text = String::from_utf8(disp_chunk).unwrap_or_default();
    assert!(
        disp_text.contains("output_added") && disp_text.contains("HDMI-A-1"),
        "got: {disp_text}"
    );

    let _ = win_client.clunk(ev_fid).await;
    let _ = disp_client.clunk(disp_fid).await;
    let _ = stop_tx.send(true);
    let _ = stream_hold_tx.send(true);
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
                        let (w1_title, w1_col, w1_size) = if p >= 3 {
                            ("t1-sensitive-title", 2, [1200, 750])
                        } else {
                            ("t1", 1, [800, 600])
                        };
                        let mut wins = vec![json!({
                            "id": 1, "app_id": "ghostty", "title": w1_title, "workspace_id": 10,
                            "is_focused": true,
                            "layout": { "pos_in_scrolling_layout": [w1_col, 1], "window_size": w1_size }
                        })];
                        if p >= 2 {
                            wins.push(json!({
                                "id": 2, "app_id": "cadio", "title": "c2", "workspace_id": 10,
                                "is_focused": false,
                                "layout": { "pos_in_scrolling_layout": [2, 1], "window_size": [900, 700] }
                            }));
                        }
                        if p == 1 {
                            win_notify.notify_waiters();
                        }
                        json!({ "Ok": { "Windows": wins } })
                    }
                    "\"Workspaces\"" => {
                        json!({ "Ok": { "Workspaces": [{ "id": 10, "idx": 1, "output": "eDP-1", "is_urgent": false, "is_active": true, "is_focused": true }] } })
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

    // Phase 3: existing window w-1 moves/resizes + updates title (no focus change) and eDP-1
    // scale changes -> must emit `layout_changed`, `window_changed` (no title leak), and `output_changed`.
    let win_stream = UnixStream::connect(service.socket_path(SysDomain::Win))
        .await
        .unwrap_or_else(|e| panic!("connect sys-win: {e}"));
    let (wr, ww) = win_stream.into_split();
    let win_client = ImportedFileServer::new(BufReader::new(wr), ww);
    let win_ev_fid = Fid::fresh();
    win_client
        .walk(Fid::ROOT, win_ev_fid, &["events".to_string()])
        .await
        .unwrap_or_else(|e| panic!("walk win events: {e:?}"));
    win_client
        .open(win_ev_fid, OpenMode::Read)
        .await
        .unwrap_or_else(|e| panic!("open win events: {e:?}"));
    let win_offset = win_client
        .stat(win_ev_fid)
        .await
        .unwrap_or_else(|e| panic!("stat win events: {e:?}"))
        .length;

    phase.store(3, Ordering::Release);
    assert_eq!(backend.refresh_from_niri().await, Ok(()));
    let win_changed = String::from_utf8(
        win_client
            .read(win_ev_fid, win_offset, 4096)
            .await
            .unwrap_or_else(|e| panic!("read win layout_changed: {e:?}")),
    )
    .unwrap_or_default();
    assert!(
        win_changed.contains("layout_changed")
            && win_changed.contains("window_changed")
            && win_changed.contains("w-1")
            && !win_changed.contains("t1-sensitive-title"),
        "got: {win_changed}"
    );
    let _ = win_client.clunk(win_ev_fid).await;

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
