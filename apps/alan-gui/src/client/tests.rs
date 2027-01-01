use super::*;

#[tokio::test]
async fn an_oversized_listing_preserves_every_target_without_claiming_full_coverage() {
    use alan_ap::{Fid, FileServer, reference::MemFs};
    let fs = Arc::new(MemFs::writable());
    let agent = Fid::new(101);
    fs.create(Fid::ROOT, agent, "agent", FileKind::Dir)
        .await
        .unwrap();
    for pid in 1..=34 {
        let child = Fid::new(101 + pid);
        fs.create(agent, child, &pid.to_string(), FileKind::Dir)
            .await
            .unwrap();
        if pid == 33 {
            let mut parent = child;
            for (id, name) in [(201, "requests"), (202, "r1")] {
                fs.create(parent, Fid::new(id), name, FileKind::Dir)
                    .await
                    .unwrap();
                parent = Fid::new(id);
            }
            for (id, name) in [
                (203, "status"),
                (204, "kind"),
                (205, "prompt"),
                (206, "options"),
            ] {
                fs.create(parent, Fid::new(id), name, FileKind::File)
                    .await
                    .unwrap();
            }
            for id in 201..=206 {
                fs.clunk(Fid::new(id)).await.unwrap();
            }
        }
        fs.clunk(child).await.unwrap();
    }
    fs.clunk(agent).await.unwrap();
    for (id, names) in [
        (210, "mnt/service-manager/units/root-agent/pid"),
        (220, "proc/33/parent"),
    ] {
        let mut parent = Fid::ROOT;
        for (n, name) in names.split('/').enumerate() {
            let next = Fid::new(id + n as u64);
            let kind = if matches!(name, "parent" | "pid") {
                FileKind::File
            } else {
                FileKind::Dir
            };
            fs.create(parent, next, name, kind).await.unwrap();
            parent = next;
        }
    }
    fs.create(Fid::new(221), Fid::new(223), "status", FileKind::File)
        .await
        .unwrap();
    for id in (210..215).chain(220..224) {
        fs.clunk(Fid::new(id)).await.unwrap();
    }
    let session = Session {
        shell: Shell::new(InProcessTransport::new(fs)),
        boot_id: "test".into(),
        runtime_dir: PathBuf::new(),
    };
    let (nodes, coverage) = session.processes("/agent/34").await;
    assert!(coverage.listed);
    assert!(!coverage.complete);
    assert_eq!(nodes.len(), 34);
    assert_eq!(nodes[0].agent_path, "/agent/34");
    assert_eq!(nodes[33].agent_path, "/agent/33");
    assert_eq!(nodes[33].status, "unknown");
    for (file, value) in [
        (ROOT_PID_PATH, "34"),
        ("/proc/33/parent", "9"),
        ("/proc/33/status", "running"),
        ("/agent/33/requests/r1/status", "pending"),
        ("/agent/33/requests/r1/kind", "confirmation"),
        ("/agent/33/requests/r1/prompt", "Keep both drafts?"),
        ("/agent/33/requests/r1/options", "{}"),
    ] {
        session.shell.write(file, value.as_bytes()).await.unwrap();
    }
    let (peers, listed) = session.process_details().await.unwrap();
    assert!(listed);
    let mut snap = Snapshot {
        processes: nodes,
        peers,
        peers_observed: Some(std::time::Instant::now()),
        ..Default::default()
    };
    assert_eq!(snap.peers[33].requests[0].title, "Keep both drafts?");
    assert_eq!(
        snap.observed_processes().last().unwrap().parent_pid,
        Some(9)
    );
    snap.peers_observed = None;
    assert_eq!(snap.observed_processes().last().unwrap().status, "unknown");
    snap.peers_observed = Some(std::time::Instant::now());
    snap.processes.pop();
    assert!(!snap.observed_processes().any(|p| p.pid == 33));
}

#[tokio::test]
async fn selected_requires_the_same_branch_workspace_and_revision() {
    use alan_ap::{Fid, FileServer, reference::MemFs};
    let fs = Arc::new(MemFs::writable());
    let entries = [
        (Fid::ROOT, Fid::new(101), "mnt", FileKind::Dir),
        (Fid::new(101), Fid::new(102), "branch", FileKind::Dir),
        (Fid::new(102), Fid::new(103), "branches", FileKind::Dir),
        (Fid::new(103), Fid::new(104), "a", FileKind::File),
        (Fid::new(102), Fid::new(105), "selected", FileKind::File),
    ];
    for (base, id, name, kind) in entries {
        fs.create(base, id, name, kind).await.unwrap();
    }
    // Release fixture fids before Shell allocates from the process-wide sequence.
    for (_, fid, _, _) in entries {
        fs.clunk(fid).await.unwrap();
    }
    let session = Session {
        shell: Shell::new(InProcessTransport::new(fs)),
        boot_id: "test".into(),
        runtime_dir: PathBuf::new(),
    };
    let sha = |c: &str| format!("sha256:{}", c.repeat(64));
    let record = serde_json::json!({"version":1,"status":"selected","id":"a","workspace_ref":"w","root":sha("a"),"delivery":"conflict"});
    session
        .shell
        .write(
            "/mnt/branch/branches/a",
            &serde_json::to_vec(&record).unwrap(),
        )
        .await
        .unwrap();
    for (root, workspace, matched) in [
        (sha("b"), "w", false),
        (sha("a"), "x", false),
        (sha("a"), "w", true),
    ] {
        let selected = serde_json::json!({"id":"a","root":root,"workspace_ref":workspace,"checks_summary":"cargo test ok"});
        session
            .shell
            .write(
                "/mnt/branch/selected",
                &serde_json::to_vec(&selected).unwrap(),
            )
            .await
            .unwrap();
        let rows = session.branches().await;
        assert_eq!(rows.len(), 1);
        assert_eq!(crate::model::selected_candidate(&rows).is_some(), matched);
        assert_eq!(rows[0].delivery, crate::model::Delivery::Conflict);
        assert!(rows[0].checks_summary.is_none());
    }
}

#[test]
fn short_and_growing_sibling_tapes_keep_the_latest_complete_message() {
    for prefix in [0, PEER_TAPE_LIMIT as usize + 7] {
        let mut tape = vec![b'x'; prefix];
        tape.extend_from_slice(
            br#"
{"kind":"message","role":"user","content":"Review changes"}
"#,
        );
        let (start, count) = peer_tape_range(tape.len() as u64);
        assert!(count <= PEER_TAPE_LIMIT);
        assert_eq!(start + count, tape.len() as u64);
        tape.extend_from_slice(br#"{"kind":"message","role":"assistant","content":"Later"}"#);
        let messages = parse_tape(&tape[start as usize..(start + count) as usize], 6);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].text, "Review changes");
    }
}

#[test]
fn lost_resume_reply_only_looks_up_the_original_request_and_legacy_hosts_fail_closed() {
    use crate::host_runner::{LaunchMode, Posture};
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;

    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(self.0.join("namespace.ap.sock"));
            let _ = std::fs::remove_dir(&self.0);
        }
    }
    let path = PathBuf::from("/tmp").join(format!("alan-history-{}", fresh_uuid_v4()));
    std::fs::create_dir(&path).unwrap();
    let fixture = Fixture(path);
    let socket = UnixListener::bind(fixture.0.join("namespace.ap.sock")).unwrap();
    let mut candidate =
        crate::agent_bridge::tests::mock_live_instance("boot", "/agent/2", "/agent/1").candidate;
    candidate.runtime_dir = fixture.0.clone();
    let request = || ResumeSelection {
        grants: vec![],
        request_id: String::new(),
        boot: Some("boot".into()),
        scope: "bound-project".into(),
        source: "older".into(),
        slot: None,
    };
    let client = std::thread::spawn(move || {
        let mut tracker = crate::session_restore::QuitSnapshotTracker::default();
        for attempt in 0..2 {
            let mut request = request();
            tracker.prepare_resume(&mut request);
            let err = launch_session_sync(
                &candidate,
                &candidate.runtime_dir,
                LaunchMode::Fresh,
                Posture::Governed,
                &[],
                Some(&request),
            )
            .unwrap_err();
            assert_eq!(err.is::<ResumeRejected>(), attempt == 1);
        }
    });
    socket.set_nonblocking(true).unwrap();
    let until = std::time::Instant::now() + Duration::from_secs(6);
    let mut received = vec![];
    while received.len() < 3 {
        let (mut stream, _) = match socket.accept() {
            Ok(connection) => connection,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(std::time::Instant::now() < until && !client.is_finished());
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            Err(e) => panic!("{e}"),
        };
        stream.set_read_timeout(Some(CONNECT_TIMEOUT)).unwrap();
        let mut size = [0; 4];
        stream.read_exact(&mut size).unwrap();
        let mut data = vec![0; u32::from_be_bytes(size) as usize];
        stream.read_exact(&mut data).unwrap();
        received.push(serde_json::from_slice::<Value>(&data).unwrap());
        if received.len() > 1 {
            let error = br#"{"boot_id":"boot","error":"unsupported operation"}"#;
            stream
                .write_all(&(error.len() as u32).to_be_bytes())
                .unwrap();
            stream.write_all(error).unwrap();
        }
    }
    client.join().unwrap();
    assert!(socket.accept().is_err());
    assert_eq!(received[0]["op"], "resume_session");
    assert_eq!(received[0]["source_rollout_id"], "older");
    received[0]["op"] = "lookup_resume".into();
    assert_eq!(received[0], received[1]);
    assert_eq!(received[2]["op"], "resume_session");
    assert_eq!(received[2]["request_id"], received[1]["request_id"]);
}

#[tokio::test]
async fn snapshot_reads_the_selected_vm_process_command_for_inspector_rows() {
    let evidence = include_bytes!(
        "../../../../crates/agent-protocol/tests/fixtures/simulated-vm-command.json"
    );
    let tree = alan_ap::reference::MemFs::with_read_only_tree([
        (ROOT_PID_PATH.into(), b"8".to_vec()),
        ("agent/8/machine/tape".into(), Vec::new()),
        ("agent/9/machine/tape".into(), Vec::new()),
        ("proc/8/isolation".into(), evidence.to_vec()),
    ]);
    let session = Session {
        shell: Shell::new(InProcessTransport::new(Arc::new(tree))),
        boot_id: "fixture".into(),
        runtime_dir: PathBuf::new(),
    };
    let agent = session.root_agent().await.unwrap();
    let snapshot = session.snapshot(&agent).await.unwrap();
    assert_eq!(
        snapshot.command.unwrap().rows(),
        [
            ("Required", "sandbox".into()),
            ("Actual", "simulated".into()),
            ("Workspace", "persistent VM".into()),
            ("Guest aP", "none".into()),
        ]
    );
    assert!(
        session
            .snapshot("/agent/9")
            .await
            .unwrap()
            .command
            .is_none()
    );
}
