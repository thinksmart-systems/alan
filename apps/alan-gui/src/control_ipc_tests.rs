use super::*;
use std::sync::atomic::AtomicU64;

use nsh_core::prelude::view;
use nsh_ui_sdk::nsh_ui_agent::ipc::{IpcClient, SnapshotResult};
use nsh_ui_sdk::nsh_ui_agent::{AgentQueryResult, AgentSnapshotOptions};
use nsh_ui_sdk::{AgentCoreHarness, assert_ipc_socket_contract};

use crate::agent_bridge::install_agent_bridge;
use crate::state::StageTab;

static ENV_LOCK: Mutex<()> = Mutex::new(());
static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

fn with_core_bridge<F>(f: F)
where
    F: FnOnce(&AgentRegistry, Store) + 'static,
{
    let (mut harness, store) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install_agent_bridge(store);
        (view(), store)
    });
    harness.with_agent(move |registry| {
        f(registry, store);
    });
}

fn temp_ipc_paths(tag: &str) -> (PathBuf, ControlIpcPaths) {
    let n = TEST_DIR_SEQ.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("alan-ipc-test-{}-{tag}-{n}", std::process::id()));
    let paths = ControlIpcPaths {
        control_socket: dir.join("control.sock"),
        viewport_socket: dir.join("viewport.sock"),
        app_json: dir.join("app.json"),
    };
    (dir, paths)
}

#[test]
fn sdk_socket_contract_passes_with_agent_bridge() {
    with_core_bridge(|registry, _store| {
        assert_ipc_socket_contract(registry, "alan-gui", 10);
    });
}

#[test]
fn channel_a_and_b_socket_and_app_json_lifecycle_and_permissions() {
    with_core_bridge(|registry, store| {
        let (dir, paths) = temp_ipc_paths("lifecycle");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<ControlEnvelope>();
        let mut handle = start_control_servers_for_paths(&paths, registry.clone(), tx)
            .expect("servers bind cleanly");

        // 0o700 dir, 0o600 sockets & app.json
        let dir_mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        for p in [
            &paths.control_socket,
            &paths.viewport_socket,
            &paths.app_json,
        ] {
            let mode = fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "expected 0600 on {}", p.display());
        }

        // app.json verifies live PID & UID
        let doc = read_live_app_discovery(&paths.app_json).expect("live app.json");
        assert_eq!(doc.app_id, APP_ID);
        assert_eq!(doc.pid, std::process::id());
        assert_eq!(doc.uid, current_euid());
        assert_eq!(doc.socket, paths.control_socket);
        assert_eq!(doc.viewport_socket, paths.viewport_socket);

        // Active socket must never be clobbered by a second bind attempt.
        assert!(bind_control_listener(&paths.control_socket).is_err());

        // Non-socket file must never be replaced.
        let non_sock = dir.join("not-a-socket");
        fs::write(&non_sock, b"keep-me").unwrap();
        assert!(bind_control_listener(&non_sock).is_err());
        assert_eq!(fs::read(&non_sock).unwrap(), b"keep-me");

        // Live round-trip over both control.sock and viewport.sock
        let ctl_path = paths.control_socket.clone();
        let vp_path = paths.viewport_socket.clone();
        let client_thread = thread::spawn(move || {
            let mut ctl = IpcClient::connect(&ctl_path, Duration::from_secs(2)).unwrap();
            let ping_a = ctl.send(&IpcRequest::new("1", "ping", json!({}))).unwrap();
            assert!(ping_a.ok);

            let mut vp = IpcClient::connect(&vp_path, Duration::from_secs(2)).unwrap();
            let ping_b = vp.send(&IpcRequest::new("2", "ping", json!({}))).unwrap();
            assert!(ping_b.ok);
            assert_eq!(
                ping_b.result.as_ref().unwrap()["channel"],
                json!("viewport")
            );

            let act_ok = vp
                .send(&IpcRequest::new(
                    "3",
                    "act",
                    json!({
                        "steps": [{
                            "ref": ids::VIEWPORT_STAGE_TAB,
                            "action": "setValue",
                            "args": ["tape"]
                        }]
                    }),
                ))
                .unwrap();
            assert!(act_ok.ok);
            assert_eq!(act_ok.result.unwrap()["ok"], json!(true));

            let act_deny = vp
                .send(&IpcRequest::new(
                    "4",
                    "act",
                    json!({
                        "steps": [{
                            "ref": ids::YIELD_APPROVE,
                            "action": "press"
                        }]
                    }),
                ))
                .unwrap();
            assert!(act_deny.ok);
            assert_eq!(act_deny.result.unwrap()["ok"], json!(false));
        });

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !client_thread.is_finished() && std::time::Instant::now() < deadline {
            if let Ok(env) = rx.try_recv() {
                let resp = dispatch_for_channel(registry, env.channel, &env.request);
                let _ = env.reply_tx.send(resp);
            } else {
                thread::sleep(Duration::from_millis(5));
            }
        }
        client_thread.join().unwrap();
        assert_eq!(store.stage_tab.get_untracked(), StageTab::Tape);

        // Wrong PID must not remove another instance's app.json
        remove_app_json_if_owned(&paths.app_json, std::process::id() + 999_999);
        assert!(paths.app_json.exists());

        // Clean shutdown unlinks sockets and app.json
        handle.shutdown();
        assert!(!paths.control_socket.exists());
        assert!(!paths.viewport_socket.exists());
        assert!(!paths.app_json.exists());
        let _ = fs::remove_dir_all(&dir);
    });
}

#[test]
fn env_opt_out_and_socket_overrides_are_respected() {
    let _guard = ENV_LOCK.lock().unwrap();
    let prev_ipc = std::env::var_os("ALAN_GUI_CONTROL_IPC");
    let prev_ctl = std::env::var_os("ALAN_GUI_CONTROL_SOCKET");
    let prev_vp = std::env::var_os("ALAN_GUI_VIEWPORT_SOCKET");

    // SAFETY: serialized via ENV_LOCK in unit tests.
    unsafe {
        std::env::set_var("ALAN_GUI_CONTROL_IPC", "0");
        std::env::set_var("ALAN_GUI_CONTROL_SOCKET", "/tmp/alan-custom/ctl.sock");
        std::env::set_var("ALAN_GUI_VIEWPORT_SOCKET", "/tmp/alan-custom/vp.sock");
    }
    assert!(!is_control_ipc_enabled());
    let resolved = resolve_control_ipc_paths();
    assert_eq!(
        resolved.control_socket,
        PathBuf::from("/tmp/alan-custom/ctl.sock")
    );
    assert_eq!(
        resolved.viewport_socket,
        PathBuf::from("/tmp/alan-custom/vp.sock")
    );
    assert_eq!(
        resolved.app_json,
        PathBuf::from("/tmp/alan-custom/app.json")
    );

    // SAFETY: restoring prior env vars under ENV_LOCK.
    unsafe {
        match prev_ipc {
            Some(v) => std::env::set_var("ALAN_GUI_CONTROL_IPC", v),
            None => std::env::remove_var("ALAN_GUI_CONTROL_IPC"),
        }
        match prev_ctl {
            Some(v) => std::env::set_var("ALAN_GUI_CONTROL_SOCKET", v),
            None => std::env::remove_var("ALAN_GUI_CONTROL_SOCKET"),
        }
        match prev_vp {
            Some(v) => std::env::set_var("ALAN_GUI_VIEWPORT_SOCKET", v),
            None => std::env::remove_var("ALAN_GUI_VIEWPORT_SOCKET"),
        }
    }
    assert!(is_control_ipc_enabled());
}

#[test]
fn channel_b_filters_snapshot_query_observe_and_denies_privileged_mutations() {
    with_core_bridge(|registry, store| {
        let receipt = Some(("private delivery error".to_string(), false));
        store.toast.set(receipt.clone());
        // 1. Snapshot over Channel B contains ONLY alan.session.focus + 9 alan.viewport.*
        let snap_resp = dispatch_viewport_ipc_request(
            registry,
            &IpcRequest::new("s1", "snapshot", json!({ "includeOffPage": true })),
        );
        assert!(snap_resp.ok);
        assert!(
            !snap_resp
                .result
                .as_ref()
                .unwrap()
                .to_string()
                .contains("private delivery error")
        );
        let snap: SnapshotResult = serde_json::from_value(snap_resp.result.unwrap()).unwrap();
        assert_eq!(snap.components.len(), 7);
        for comp in &snap.components {
            let cid = comp
                .state
                .get("id")
                .and_then(Value::as_str)
                .expect("id present");
            assert!(
                is_viewport_allowlisted_id(cid),
                "unexpected id leaked: {cid}"
            );
        }

        // 2. Query over Channel B hides non-viewport controls & items
        let q_yield = dispatch_viewport_ipc_request(
            registry,
            &IpcRequest::new("q1", "query", json!({ "text": "Approve Yield" })),
        );
        let q_yield_res: AgentQueryResult =
            serde_json::from_value(q_yield.result.unwrap()).unwrap();
        assert!(q_yield_res.components.is_empty());

        let q_posture_within = dispatch_viewport_ipc_request(
            registry,
            &IpcRequest::new("q2", "query", json!({ "within": ids::SETTINGS_POSTURE })),
        );
        let q_posture_res: AgentQueryResult =
            serde_json::from_value(q_posture_within.result.unwrap()).unwrap();
        assert!(q_posture_res.components.is_empty());
        assert_eq!(q_posture_res.items, Some(Vec::new()));

        // 3. Channel B allows presentation updates (composer_draft prefills without submitting)
        let vp_draft = dispatch_viewport_ipc_request(
            registry,
            &IpcRequest::new(
                "a1",
                "act",
                json!({
                    "steps": [
                        { "ref": ids::VIEWPORT_COMPOSER_DRAFT, "action": "setValue", "args": ["draft only"] },
                        { "ref": ids::VIEWPORT_NOTICE, "action": "setValue", "args": ["Hint received"] }
                    ]
                }),
            ),
        );
        assert!(vp_draft.ok);
        assert_eq!(vp_draft.result.unwrap()["ok"], json!(true));
        assert_eq!(store.draft.get_untracked(), "draft only");
        assert_eq!(store.toast.get_untracked(), receipt);
        assert_eq!(
            store.viewport_notice.get_untracked().as_deref(),
            Some("Hint received")
        );
        for value in [
            json!({"message":"Delivered","ok":true}),
            json!("x".repeat(257)),
            json!("bad\nline"),
        ] {
            let denied = apply_ap_viewport_hint(registry, ids::VIEWPORT_NOTICE, value);
            assert_ne!(denied.result.unwrap_or_default()["ok"], true);
            assert_eq!(store.toast.get_untracked(), receipt);
            assert_eq!(
                store.viewport_notice.get_untracked().as_deref(),
                Some("Hint received")
            );
        }
        let clear = apply_ap_viewport_hint(registry, ids::VIEWPORT_NOTICE, json!(""));
        assert_eq!(clear.result.unwrap()["ok"], true);
        assert!(store.viewport_notice.get_untracked().is_none());
        assert_eq!(store.toast.get_untracked(), receipt);

        // 4. Negative security tests: Channel B MUST deny all non-viewport & read-only controls
        let full_snap = registry.snapshot(&AgentSnapshotOptions {
            include_off_page: Some(true),
            limit: Some(0),
            ..Default::default()
        });
        for retired in [
            "alan.rack.project",
            "alan.rack.bay_open",
            "alan.rack.agent_focus",
            "alan.stage.home",
            "alan.home.activity_table",
            "alan.inspector.fs_path",
            "alan.viewport.bay_open",
        ] {
            assert!(
                !full_snap
                    .iter()
                    .any(|c| c.state.get("id") == Some(&json!(retired)))
            );
        }
        let yield_approve_ref = full_snap
            .iter()
            .find(|c| {
                crate::agent_bridge::resolve_control_id(registry, &c.r#ref).as_deref()
                    == Some(ids::YIELD_APPROVE)
            })
            .unwrap()
            .r#ref
            .clone();

        for (target, action, args) in [
            (ids::SESSION_FOCUS, "setValue", vec![json!("spoof")]),
            (ids::YIELD_APPROVE, "press", vec![]),
            (yield_approve_ref.as_str(), "press", vec![]),
            ("Approve Yield", "press", vec![]),
            (ids::YIELD_DENY, "press", vec![]),
            (ids::YIELD_ANSWER, "press", vec![json!("yes")]),
            (ids::SETTINGS_POSTURE, "setValue", vec![json!("trusted")]),
            (ids::MOUNT_CHIP_TOGGLE, "press", vec![json!("/tmp/mnt")]),
            (ids::MOUNT_CHIP_REMOVE, "press", vec![json!("/tmp/mnt")]),
            (ids::STAGE_ROLLBACK, "press", vec![json!(1)]),
            (ids::COMPOSER_SUBMIT, "press", vec![json!("run rm -rf")]),
            (
                ids::QUARTERMASTER_BINDING,
                "enable",
                vec![json!("evil-mcp")],
            ),
            (
                ids::QUARTERMASTER_INSTALL,
                "import_mcp_json",
                vec![json!("{}")],
            ),
            (
                ids::QUARTERMASTER_UNINSTALL,
                "press",
                vec![json!("evil-mcp")],
            ),
            (
                ids::QUARTERMASTER_SECRET,
                "set_secret",
                vec![json!("GH_TOKEN"), json!("secret")],
            ),
            (
                ids::QUARTERMASTER_TAP,
                "approve_tap_tofu",
                vec![json!("community"), json!("sha256:deadbeef")],
            ),
            (
                ids::QUARTERMASTER_REVIEW,
                "approve_staged",
                vec![json!("staged-1")],
            ),
            (
                ids::SETTINGS_POSTURE,
                "expect",
                vec![json!("value"), json!("governed")],
            ),
        ] {
            let resp = dispatch_viewport_ipc_request(
                registry,
                &IpcRequest::new(
                    "deny",
                    "act",
                    json!({
                        "steps": [{
                            "ref": target,
                            "action": action,
                            "args": args
                        }]
                    }),
                ),
            );
            assert!(resp.ok);
            let res = resp.result.unwrap();
            assert_eq!(
                res["ok"],
                json!(false),
                "Channel B must deny {target}::{action}"
            );
            assert!(
                res["results"][0]["confirmToken"].is_null(),
                "Channel B must never mint confirmToken for {target}"
            );
            let err_code = res["results"][0]["error"].as_str().unwrap_or("");
            assert!(
                matches!(
                    err_code,
                    "denied" | "confirmation-denied" | "unsupported-action"
                ),
                "unexpected error code for {target}::{action}: {err_code}"
            );
        }
        assert_eq!(
            store.default_posture.get_untracked(),
            crate::host_runner::Posture::Governed
        );

        // 5. aP viewport hint hook routes through dispatch_viewport_ipc_request
        let mut instance =
            crate::agent_bridge::tests::mock_live_instance("boot", "/agent/7", "/agent/7");
        instance.snap.branches.push(crate::model::parse_branch_record("candidate",br#"{"status":"selected","diff_summary":"1 file(s) changed (+0 ~1 -0): M src/main.rs"}"#));
        store.instances.set(vec![instance]);
        store.open_agent("boot".into(), "/agent/7".into(), false);
        let invalid = apply_ap_viewport_hint(registry, ids::VIEWPORT_DIFF_FILE, json!("other.rs"));
        assert_eq!(invalid.result.unwrap()["ok"], false);
        assert_eq!(store.active_diff(), None);
        let hint_ok =
            apply_ap_viewport_hint(registry, ids::VIEWPORT_DIFF_FILE, json!("src/main.rs"));
        assert!(hint_ok.ok);
        assert_eq!(hint_ok.result.unwrap()["ok"], json!(true));
        assert_eq!(
            store.diff_file(store.active_diff().unwrap()).as_deref(),
            Some("src/main.rs")
        );
        assert_eq!(store.focus_view()["kind"], "diff");
        assert_eq!(store.focus_view()["path"], "/mnt/branch");
        let first = store.active_diff().unwrap();
        store.show_diff();
        assert_eq!(store.active_diff(), Some(first));
        crate::handle_escape(store);
        assert_eq!(store.focus_view()["kind"], "agent");
        store.draft.set("keep me".into());
        store.instances.update(|list| {
            list.push(crate::agent_bridge::tests::mock_live_instance(
                "other", "/agent/7", "/agent/7",
            ))
        });
        store.open_agent("other".into(), "/agent/7".into(), false);
        store.show_diff();
        assert_ne!(store.active_diff(), Some(first));
        assert_eq!(store.focus_view()["file"], json!(null));
        store.open_agent("boot".into(), "/agent/7".into(), false);
        assert_eq!(store.draft.get(), "keep me");
        store.show_diff();
        assert_eq!(store.active_diff(), Some(first));
        assert_eq!(store.focus_view()["file"], "src/main.rs");
        crate::handle_escape(store);

        let hint_denied = apply_ap_viewport_hint(registry, ids::YIELD_APPROVE, json!(true));
        assert_eq!(hint_denied.result.unwrap()["ok"], json!(false));

        // 6. Channel B observe filter drops non-viewport changes over the real viewport socket
        let (dir, paths) = temp_ipc_paths("observe-filter");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<ControlEnvelope>();
        let mut handle =
            start_control_servers_for_paths(&paths, registry.clone(), tx).expect("servers bind");

        let vp_path = paths.viewport_socket;
        let (sub_tx, sub_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let obs_thread = thread::spawn(move || {
            let mut stream = UnixStream::connect(&vp_path).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let sub_req =
                serde_json::to_string(&IpcRequest::new("o1", "observe", json!({}))).unwrap();
            writeln!(stream, "{sub_req}").unwrap();
            stream.flush().unwrap();

            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let sub_resp: IpcResponse = serde_json::from_str(line.trim()).unwrap();
            assert!(sub_resp.ok);
            sub_tx.send(()).unwrap();

            line.clear();
            reader.read_line(&mut line).unwrap();
            let ev: IpcEvent = serde_json::from_str(line.trim()).unwrap();
            assert_eq!(ev.data.id, ids::VIEWPORT_STAGE_TAB);
        });

        // Wait on the engine thread for subscription confirmation, then emit from engine thread.
        sub_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        registry.emit_change(
            ids::SETTINGS_POSTURE,
            "value",
            json!("smart"),
            json!("governed"),
            "test",
            nsh_ui_sdk::nsh_ui_agent::ChangeSource::Programmatic,
        );
        registry.emit_change(
            ids::VIEWPORT_STAGE_TAB,
            "value",
            json!("tape"),
            json!("conversation"),
            "test",
            nsh_ui_sdk::nsh_ui_agent::ChangeSource::Agent,
        );

        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !obs_thread.is_finished() && std::time::Instant::now() < deadline {
            if let Ok(env) = rx.try_recv() {
                let resp = dispatch_for_channel(registry, env.channel, &env.request);
                let _ = env.reply_tx.send(resp);
            } else {
                thread::sleep(Duration::from_millis(5));
            }
        }
        obs_thread.join().unwrap();
        handle.shutdown();
        let _ = fs::remove_dir_all(&dir);
    });
}

#[test]
fn partial_ndjson_frames_survive_read_timeouts_with_unix_stream_pair() {
    use super::unix::{LineRead, read_bounded_line};

    let (mut client, server) = UnixStream::pair().expect("unix stream pair");
    server
        .set_read_timeout(Some(Duration::from_millis(30)))
        .expect("set short read timeout");
    let mut reader = BufReader::new(server);
    let mut pending = Vec::new();

    client.write_all(br#"{"id":"p1","#).unwrap();
    client.flush().unwrap();

    // First read consumes the partial prefix and hits read timeout without losing bytes.
    assert!(matches!(
        read_bounded_line(&mut reader, &mut pending, 256).unwrap(),
        LineRead::WouldBlock
    ));
    assert_eq!(pending, br#"{"id":"p1","#);

    client.write_all(b"\"method\":\"ping\"}\n").unwrap();
    client.flush().unwrap();

    match read_bounded_line(&mut reader, &mut pending, 256).unwrap() {
        LineRead::Line(line) => {
            assert_eq!(line, "{\"id\":\"p1\",\"method\":\"ping\"}\n");
        }
        other => panic!(
            "expected assembled line, got {:?}",
            std::mem::discriminant(&other)
        ),
    }
    assert!(pending.is_empty());

    // Enforces line-size limit across split timeout retries.
    client.write_all(b"123456").unwrap();
    client.flush().unwrap();
    assert!(matches!(
        read_bounded_line(&mut reader, &mut pending, 8).unwrap(),
        LineRead::WouldBlock
    ));
    client.write_all(b"7890\n").unwrap();
    client.flush().unwrap();
    let err = read_bounded_line(&mut reader, &mut pending, 8)
        .err()
        .expect("oversized split line must fail");
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
}

#[test]
fn slow_observer_overflow_disconnects_without_blocking_engine_thread() {
    with_core_bridge(|registry, _| {
        let (dir, paths) = temp_ipc_paths("slow-observer");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<ControlEnvelope>();
        let mut handle =
            start_control_servers_for_paths(&paths, registry.clone(), tx).expect("servers bind");

        // Connect as an observer, subscribe, then deliberately stop reading from the socket.
        let mut observer = UnixStream::connect(&paths.viewport_socket).expect("connect viewport");
        observer
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("read timeout");
        let sub_req = serde_json::to_string(&IpcRequest::new("obs-slow", "observe", json!({})))
            .expect("serialize");
        writeln!(observer, "{sub_req}").expect("write subscribe");
        observer.flush().expect("flush");

        let mut ack_reader = BufReader::new(observer.try_clone().expect("clone observer"));
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let reg_ref = registry;
        // Pump the engine loop briefly until subscribe request is dispatched and acked.
        let (ack_tx, ack_rx) = std::sync::mpsc::sync_channel::<String>(1);
        let ack_handle = thread::spawn(move || {
            let mut line = String::new();
            ack_reader.read_line(&mut line).expect("read subscribe ack");
            let _ = ack_tx.send(line);
            ack_reader
        });
        let mut ack_line = None;
        while std::time::Instant::now() < deadline {
            if let Ok(line) = ack_rx.try_recv() {
                ack_line = Some(line);
                break;
            }
            if let Ok(env) = rx.try_recv() {
                let resp = dispatch_for_channel(reg_ref, env.channel, &env.request);
                let _ = env.reply_tx.send(resp);
            } else {
                thread::sleep(Duration::from_millis(5));
            }
        }
        let ack_line = ack_line.expect("subscribe ack received");
        let ack_resp: IpcResponse = serde_json::from_str(ack_line.trim()).expect("parse ack");
        assert!(ack_resp.ok);
        let _kept_reader = ack_handle.join().expect("ack reader joined");

        // Shrink OS receive buffer on test observer where allowed and blast > MAX_OUTBOUND_QUEUE
        // + kernel socket buffer worth of padded events without draining `observer`.
        let emit_start = std::time::Instant::now();
        let large_value = "x".repeat(4096);
        for seq in 0..(MAX_OUTBOUND_QUEUE * 4 + 32) {
            reg_ref.emit_change(
                ids::VIEWPORT_COMPOSER_DRAFT,
                "value",
                json!(seq),
                json!(&large_value),
                "test",
                nsh_ui_sdk::nsh_ui_agent::ChangeSource::Agent,
            );
        }
        let emit_elapsed = emit_start.elapsed();
        assert!(
            emit_elapsed < Duration::from_secs(1),
            "emit_change burst stalled engine thread for {:?}",
            emit_elapsed
        );

        drop(observer);
        handle.shutdown();
        let _ = fs::remove_dir_all(&dir);
    });
}

#[test]
fn neither_socket_can_rollback_the_owners_tape() {
    with_core_bridge(|registry, store| {
        let (dir, paths) = temp_ipc_paths("rollback");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<ControlEnvelope>();
        let mut handle = start_control_servers_for_paths(&paths, registry.clone(), tx).unwrap();
        let mut instances = Vec::new();
        for boot in ["original", "other"] {
            let mut inst =
                crate::agent_bridge::tests::mock_live_instance(boot, "/agent/7", "/agent/7");
            inst.snap.tape_frames = crate::model::parse_tape_frames(
                br#"{"kind":"checkpoint","checkpoint_id":"cp-0","content":"ok"}"#,
                1,
            );
            instances.push(inst);
        }
        store.instances.set(instances);
        store.open_agent("original".into(), "/agent/7".into(), false);

        let client_thread = thread::spawn(move || {
            let mut ctl =
                IpcClient::connect(&paths.control_socket, Duration::from_secs(2)).unwrap();
            let mut vp =
                IpcClient::connect(&paths.viewport_socket, Duration::from_secs(2)).unwrap();
            let reveal = vp
                .send(&IpcRequest::new(
                    "reveal",
                    "act",
                    json!({
                        "steps": [{"ref":ids::VIEWPORT_TAPE_FRAME,"action":"setValue","args":[1]}]
                    }),
                ))
                .unwrap()
                .result
                .unwrap();
            assert_eq!(reveal["ok"], true, "{reveal}");
            let step = json!({
                "ref":ids::STAGE_ROLLBACK, "action":"press",
                "args":[{"instance_key":"original","agent":"/agent/7","turns":1,"tape_revision":"0000000000000000"}]
            });
            let challenge = ctl
                .send(&IpcRequest::new(
                    "challenge",
                    "act",
                    json!({"steps":[step]}),
                ))
                .unwrap()
                .result
                .unwrap();
            assert_eq!(challenge["ok"], false);
            assert!(challenge["results"][0].get("confirmToken").is_none());
            let denied = vp
                .send(&IpcRequest::new("deny", "act", json!({"steps":[step]})))
                .unwrap()
                .result
                .unwrap();
            assert_eq!(denied["ok"], false, "{denied}");
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !client_thread.is_finished() && std::time::Instant::now() < deadline {
            if let Ok(env) = rx.try_recv() {
                let resp = dispatch_for_channel(registry, env.channel, &env.request);
                if env.request.id == "deny".into() {
                    assert_eq!(store.viewport_tape_frame.get_untracked(), Some(1));
                    store.open_agent("other".into(), "/agent/7".into(), false);
                }
                let _ = env.reply_tx.send(resp);
            } else {
                thread::sleep(Duration::from_millis(5));
            }
        }
        client_thread.join().unwrap();

        assert_eq!(store.focus.get_untracked().as_deref(), Some("other"));
        handle.shutdown();
        fs::remove_dir_all(dir).unwrap();
    });
}

#[test]
fn namespace_reveal_uses_only_loaded_tiles_and_off_page_controls_remain_trusted() {
    with_core_bridge(|registry, store| {
        let inst = crate::agent_bridge::tests::mock_live_instance("boot", "/agent/7", "/agent/7");
        store.instances.set(vec![inst]);
        store.open_agent("boot".into(), "/agent/7".into(), false);
        store.browse_active("/mnt/work");
        let target = store.focus_view();
        assert_eq!(target["kind"], "namespace");
        store.open_agent("boot".into(), "/agent/7".into(), false);
        let hint = |value| {
            apply_ap_viewport_hint(registry, ids::VIEWPORT_NAMESPACE, value)
                .result
                .unwrap()["ok"]
                .clone()
        };
        assert_eq!(hint(target.clone()), false, "still loading");
        store.apply_page(
            "boot".into(),
            1,
            crate::desktop::PageContent::Error("unavailable".into()),
        );
        assert_eq!(hint(target.clone()), false, "failed page");
        store.answer_draft.set("unsubmitted".into());
        store.yield_inspect_open.set(true);
        store.apply_page(
            "boot".into(),
            1,
            crate::desktop::PageContent::Directory(vec![]),
        );
        for (field, invalid) in [
            ("boot_id", json!("other")),
            ("tile_id", json!(999)),
            ("path", json!("/mnt/secret")),
        ] {
            let mut other = target.clone();
            other[field] = invalid;
            assert_eq!(hint(other), false);
            assert_eq!(store.focus_view()["kind"], "agent");
        }
        let (dir, paths) = temp_ipc_paths("namespace");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<ControlEnvelope>();
        let mut handle = start_control_servers_for_paths(&paths, registry.clone(), tx).unwrap();
        let client_thread = thread::spawn(move || {
            let mut ctl =
                IpcClient::connect(&paths.control_socket, Duration::from_secs(2)).unwrap();
            let mut vp =
                IpcClient::connect(&paths.viewport_socket, Duration::from_secs(2)).unwrap();
            let act = |client: &mut IpcClient, id: &str, step: Value| {
                let response = client
                    .send(&IpcRequest::new(id, "act", json!({"steps":[step]})))
                    .unwrap();
                response.result.unwrap()["ok"].clone()
            };
            assert_eq!(
                act(
                    &mut vp,
                    "location",
                    json!({"ref":ids::VIEWPORT_NAMESPACE,"action":"press","args":[target]})
                ),
                true
            );
            let query = json!({"ref":ids::PALETTE_QUERY,"action":"setQuery","args":["docs"]});
            assert_eq!(act(&mut vp, "deny", query.clone()), false);
            assert_eq!(act(&mut ctl, "reveal", query), true);
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !client_thread.is_finished() && std::time::Instant::now() < deadline {
            if let Ok(env) = rx.try_recv() {
                let resp = dispatch_for_channel(registry, env.channel, &env.request);
                if env.request.id == "deny".into() {
                    assert_eq!(store.focus_view()["path"], "/mnt/work");
                    assert_eq!(store.answer_draft.get_untracked(), "unsubmitted");
                    assert!(store.yield_inspect_open.get_untracked());
                    assert!(!store.palette_open.get_untracked());
                }
                let _ = env.reply_tx.send(resp);
            } else {
                thread::sleep(Duration::from_millis(5));
            }
        }
        client_thread.join().unwrap();
        assert!(store.palette_open.get_untracked());
        assert_eq!(store.palette_query.get_untracked(), "docs");
        handle.shutdown();
        fs::remove_dir_all(dir).unwrap();
    });
}

#[test]
fn live_agent_bridge_snapshots_and_detaches_on_unmount() {
    use nsh_core::element::create_root;
    use nsh_ui_sdk::LiveSnapshotOptions;

    let (mut harness, (owner, bridge)) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        let _registry = install_agent_bridge(store);
        let (owner, bridge) = create_root(use_live_agent_bridge);
        (view(), (owner, bridge))
    });
    assert!(bridge.is_attached());

    harness.with_agent(move |_reg| {
        let session_components = bridge
            .snapshot(LiveSnapshotOptions::default().with_section("Session"))
            .expect("live bridge snapshot");
        assert!(
            session_components
                .iter()
                .any(|c| c.state.get("id").and_then(Value::as_str) == Some(ids::SESSION_FOCUS))
        );

        owner.dispose();
        assert!(!bridge.is_attached());
        assert_eq!(
            bridge.snapshot(LiveSnapshotOptions::default()),
            Err(LiveBridgeError::Detached)
        );
    });
}
