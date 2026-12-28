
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
        fs.clunk(child).await.unwrap();
    }
    fs.clunk(agent).await.unwrap();
    let session = Session {
        shell: Shell::new(InProcessTransport::new(fs)),
        boot_id: "test".into(),
        runtime_dir: PathBuf::new(),
    };
    let (nodes, complete) = session.processes("/agent/34").await;
    assert!(!complete);
    assert_eq!(nodes.len(), 34);
    assert_eq!(nodes[0].agent_path, "/agent/34");
    assert_eq!(nodes[33].agent_path, "/agent/33");
    assert_eq!(nodes[33].status, "unknown");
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
