use super::*;
use crate::submissions::prepare_submission_payload;
use alan_agent_protocol::{InputIntent, InputMode};
use std::path::PathBuf;

#[tokio::test]
async fn rollback_hint_observes_events_even_when_warning_replaces_notice() {
    let session = test_session().await;
    let path = "/agent/7/machine/ui/events";
    let rollback =
        r#"{"type":"notice","snapshot":{"version":1,"kind":"rollback","message":"ignore"}}"#;
    let warning =
        r#"{"type":"notice","snapshot":{"version":1,"kind":"warning","message":"in memory only"}}"#;
    let mut cursor = None;
    session
        .shell
        .write(path, rollback.as_bytes())
        .await
        .unwrap();
    assert_eq!(rollback_hint(&session, "/agent/7", &mut cursor).await, None);
    let batch = format!("{rollback}\n{rollback}\n{warning}\n");
    session.shell.write(path, batch.as_bytes()).await.unwrap();
    assert_eq!(
        rollback_hint(&session, "/agent/7", &mut cursor).await,
        Some(batch.len() as u64)
    );
    assert_eq!(rollback_hint(&session, "/agent/7", &mut cursor).await, None);
    let changed = format!(
        "{batch}{}\n",
        rollback.replace("version\":1", "version\":99")
    );
    session.shell.write(path, changed.as_bytes()).await.unwrap();
    assert_eq!(rollback_hint(&session, "/agent/7", &mut cursor).await, None);
}

async fn test_session() -> Session {
    fixture_session(true).await
}

async fn fixture_session(events: bool) -> Session {
    use alan_ap::{Fid, FileKind, FileServer, InProcessTransport, reference::MemFs};
    let fs = std::sync::Arc::new(MemFs::writable());
    let entries = [
        (Fid::ROOT, Fid::new(101), "agent", FileKind::Dir),
        (Fid::new(101), Fid::new(102), "7", FileKind::Dir),
        (Fid::new(102), Fid::new(103), "machine", FileKind::Dir),
        (Fid::new(103), Fid::new(104), "ctl", FileKind::File),
        (Fid::new(103), Fid::new(105), "tape", FileKind::File),
        (Fid::new(102), Fid::new(106), "io", FileKind::Dir),
        (Fid::new(106), Fid::new(107), "input", FileKind::File),
        (Fid::ROOT, Fid::new(108), "proc", FileKind::Dir),
        (Fid::new(108), Fid::new(109), "8", FileKind::Dir),
        (Fid::new(109), Fid::new(110), "status", FileKind::File),
        (Fid::new(108), Fid::new(120), "7", FileKind::Dir),
        (Fid::new(120), Fid::new(121), "isolation", FileKind::File),
        (Fid::ROOT, Fid::new(111), "mnt", FileKind::Dir),
        (
            Fid::new(111),
            Fid::new(112),
            "service-manager",
            FileKind::Dir,
        ),
        (Fid::new(112), Fid::new(113), "units", FileKind::Dir),
        (Fid::new(113), Fid::new(114), "root-agent", FileKind::Dir),
        (Fid::new(114), Fid::new(115), "pid", FileKind::File),
        (Fid::new(103), Fid::new(116), "checkpoints", FileKind::Dir),
        (Fid::new(116), Fid::new(117), "current", FileKind::File),
        (Fid::new(103), Fid::new(118), "ui", FileKind::Dir),
        (Fid::new(118), Fid::new(119), "events", FileKind::File),
        (Fid::new(111), Fid::new(130), "work", FileKind::Dir),
        (Fid::new(130), Fid::new(131), "catalog", FileKind::File),
        (Fid::new(130), Fid::new(132), "new", FileKind::File),
    ];
    let entries = entries
        .into_iter()
        .filter(|(_, _, name, _)| events || *name != "events")
        .collect::<Vec<_>>();
    for &(parent, child, name, kind) in &entries {
        fs.create(parent, child, name, kind).await.unwrap();
    }
    // Release fixture fids before Shell allocates from the process-wide sequence.
    for (_, fid, _, _) in entries {
        fs.clunk(fid).await.unwrap();
    }
    Session {
        shell: alan_shell::Shell::new(InProcessTransport::new(fs)),
        boot_id: "first".into(),
        runtime_dir: PathBuf::new(),
    }
}

#[tokio::test]
async fn creation_rechecks_the_bound_root_and_cannot_become_prompt_input() {
    let mut session = test_session().await;
    session.boot_id = crate::client::fresh_uuid_v4();
    let boot = &session.boot_id;
    let sh = &session.shell;
    sh.write("/mnt/service-manager/units/root-agent/pid", b"7")
        .await
        .unwrap();
    let catalog =
        serde_json::json!({"version":1,"boot_id":boot,"root_pid":7,"project_key":"p","active":[]});
    sh.write("/mnt/work/catalog", catalog.to_string().as_bytes())
        .await
        .unwrap();
    let target = session.project_root("/agent/7", &mut []).await.unwrap();
    let request = target.request("researcher", "!pwd").unwrap();
    let submit = |req| Intent::NewAgent {
        key: boot.clone(),
        request: req,
    };
    let event = serde_json::json!({"type":"input_completed","submission_ids":[request.id.to_string()],"status":"completed"});
    sh.write(
        "/agent/7/machine/ui/events",
        format!("{event}\n").as_bytes(),
    )
    .await
    .unwrap();
    let (owner, tail, partial) =
        crate::submissions::observe_receipt(&session, "/agent/9", true, &submit(request.clone()))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(owner, "/agent/7");
    assert_eq!(
        crate::submissions::wait_for_receipt(tail, &request.id.to_string(), partial).await,
        Some((alan_agent_protocol::UiInputStatus::Completed, false))
    );
    for case in 0..3 {
        let mut wrong = request.clone();
        match case {
            0 => wrong.project_key = "other".into(),
            1 => wrong.boot_id = crate::client::fresh_uuid_v4().parse().unwrap(),
            _ => wrong.root_pid = 6,
        }
        assert!(
            matches!(execute(&session,"/agent/9",submit(wrong.clone())).await,Update::CreationFailed{request,..} if request==wrong)
        );
    }
    assert!(sh.cat("/mnt/work/new").await.unwrap().is_empty());
    assert!(
        matches!(execute(&session,"/agent/9",submit(request.clone())).await,Update::InputWritten{write,..} if write.id==request.id.to_string() && write.agent=="/agent/7" && !write.admitted)
    );
    let bytes = sh.cat("/mnt/work/new").await.unwrap();
    assert_eq!(
        serde_json::from_slice::<alan_agent_protocol::NewAgentRequest>(&bytes).unwrap(),
        request
    );
    assert!(sh.cat("/agent/7/io/input").await.unwrap().is_empty());
    let (updates, mut rx) = mpsc::unbounded_channel();
    reject_write(submit(request.clone()), &updates);
    assert!(matches!(rx.try_recv(), Ok(Update::CreationFailed{request:r,..}) if request==r));
}

#[tokio::test]
async fn missing_child_receipt_stream_preserves_input_before_write() {
    let session = fixture_session(false).await;
    session
        .shell
        .write("/mnt/service-manager/units/root-agent/pid", b"8")
        .await
        .unwrap();
    let (tx, mut commands) = mpsc::unbounded_channel();
    let (updates, mut rx) = mpsc::unbounded_channel();
    tx.send(Intent::Submit {
        model: None,
        key: "first".into(),
        agent: "/agent/7".into(),
        body: "local draft".into(),
        mounts: vec![],
        steer: false,
    })
    .unwrap();
    tx.send(Intent::FocusAgent {
        key: "first".into(),
        agent: "/agent/8".into(),
        epoch: 1,
    })
    .unwrap();
    let mut target = Some("/agent/7".to_string());
    let result = refresh_loop(
        "first",
        &session,
        "/agent/7",
        &mut 0,
        &mut target,
        &mut tokio::task::JoinSet::new(),
        &Notify::new(),
        &mut commands,
        &updates,
    )
    .await;
    assert!(matches!(result, Follow::AgentChanged));
    let mut withheld = false;
    while let Ok(update) = rx.try_recv() {
        if let Update::SubmitFailed { body, .. } = update {
            withheld = body == "local draft";
        }
    }
    assert!(withheld);
    assert!(
        session
            .shell
            .cat("/agent/7/io/input")
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn missing_child_tape_does_not_disconnect_a_live_sibling() {
    use crate::client::ChildIssue;
    let session = test_session().await;
    let sh = &session.shell;
    sh.write("/mnt/service-manager/units/root-agent/pid", b"7")
        .await
        .unwrap();
    sh.write("/proc/8/status", b"running").await.unwrap();
    sh.write("/proc/7/isolation", br#"{"required":"microvm","actual":"apple-microvm","workspace":"disposable CoW","services":[]}"#).await.unwrap();
    let root = session.snapshot("/agent/7").await.unwrap();
    assert_eq!(root.command.unwrap().actual, "apple-microvm");
    let child = "/agent/8";
    let snap = session.snapshot(child).await.unwrap();
    assert_eq!(snap.child_issue, Some(ChildIssue::Unavailable));
    assert!(snap.command.is_none());
    assert!(snap.processes.iter().any(|p| p.pid == 7));
    sh.write("/proc/8/status", b"exited").await.unwrap();
    let (tx, mut commands) = mpsc::unbounded_channel();
    let (updates, mut rx) = mpsc::unbounded_channel();
    tx.send(Intent::Submit {
        model: None,
        key: "first".into(),
        agent: child.into(),
        body: "keep me".into(),
        mounts: vec![],
        steer: false,
    })
    .unwrap();
    tx.send(Intent::FocusAgent {
        key: "first".into(),
        agent: "/agent/7".into(),
        epoch: 1,
    })
    .unwrap();
    let mut epoch = 0;
    let mut target = Some(child.to_string());
    let result = refresh_loop(
        "first",
        &session,
        child,
        &mut epoch,
        &mut target,
        &mut tokio::task::JoinSet::new(),
        &Notify::new(),
        &mut commands,
        &updates,
    )
    .await;
    assert!(matches!(result, Follow::AgentChanged));
    assert_eq!(target.as_deref(), Some("/agent/7"));
    assert!(
        matches!(rx.try_recv(),Ok(Update::Snapshot{snap,..}) if snap.child_issue==Some(ChildIssue::Exited))
    );
    assert!(
        matches!(rx.try_recv(),Ok(Update::SubmitFailed{agent,body,..}) if agent==child && body=="keep me")
    );
    assert!(
        session
            .shell
            .cat("/agent/7/io/input")
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn first_input_rechecks_root_and_never_uses_an_alternate_agent() {
    let session = test_session().await;
    let active = "/agent/7";
    let input = || Intent::FirstInput {
        model: Some(crate::submissions::Selection {
            target: "pools/review".into(),
            effort: None,
        }),
        key: "first".into(),
        agent: active.into(),
        body: "!pwd".into(),
    };
    let pid = "/mnt/service-manager/units/root-agent/pid";
    session.shell.write(pid, b"8").await.unwrap();
    assert!(
        matches!(execute(&session,active,input()).await,Update::SubmitFailed{body,..} if body=="!pwd")
    );
    session.shell.write(pid, b"7").await.unwrap();
    assert!(matches!(
        execute(&session, "/agent/8", input()).await,
        Update::SubmitFailed { .. }
    ));
    assert!(
        session
            .shell
            .cat("/agent/7/io/input")
            .await
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        execute(&session, active, input()).await,
        Update::InputWritten { .. }
    ));
    let bytes = session.shell.cat("/agent/7/io/input").await.unwrap();
    let record = alan_agent_protocol::UserInputRecord::decode_payload(&bytes)
        .unwrap()
        .unwrap();
    assert_eq!(record.intent, InputIntent::Command);
    assert_eq!(record.model_selection, None);
}

#[tokio::test]
async fn scoped_first_input_uses_the_starting_tiles_pool_after_focus_moves() {
    let session = test_session().await;
    let first = Intent::SubmitScoped {
        model: Some(crate::submissions::Selection {
            target: "pools/review".into(),
            effort: None,
        }),
        key: session.boot_id.clone(),
        agent: "/agent/7".into(),
        body: "review".into(),
        steer: false,
        mounts: vec![],
    };
    assert!(matches!(
        execute(&session, "/agent/9", first).await,
        Update::InputWritten { .. }
    ));
    let bytes = session.shell.cat("/agent/7/io/input").await.unwrap();
    let record = alan_agent_protocol::UserInputRecord::decode_payload(&bytes)
        .unwrap()
        .unwrap();
    assert_eq!(record.model_selection.as_deref(), Some("pools/review"));
}

#[tokio::test]
async fn input_receipt_keeps_wire_identity_without_continuing_the_queue() {
    let session = test_session().await;
    let active = "/agent/7";
    let submit = |agent: &str| Intent::Submit {
        model: Some(crate::submissions::Selection {
            target: "pools/review".into(),
            effort: None,
        }),
        key: "first".into(),
        agent: agent.into(),
        body: "next".into(),
        steer: false,
        mounts: vec![],
    };
    let Update::InputWritten { write, .. } = execute(&session, active, submit(active)).await else {
        panic!("write missing")
    };
    let bytes = session.shell.cat("/agent/7/io/input").await.unwrap();
    let record = alan_agent_protocol::UserInputRecord::decode_payload(&bytes)
        .unwrap()
        .unwrap();
    assert_eq!(record.submission_id, write.id);
    assert_eq!(record.model_selection.as_deref(), Some("pools/review"));
    assert!(!write.admitted);
    assert!(
        session
            .shell
            .cat("/agent/7/machine/ctl")
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        matches!(execute(&session,active,submit("/agent/8")).await,Update::SubmitFailed{agent,..} if agent=="/agent/8")
    );
    assert_eq!(session.shell.cat("/agent/7/io/input").await.unwrap(), bytes);
}

#[tokio::test]
async fn controls_never_follow_focus_or_reuse_a_changed_tape() {
    let session = test_session().await;
    let ctl = "/agent/7/machine/ctl";
    let active = "/agent/7";
    let tape = "/agent/7/machine/tape";
    let original = session.shell.cat(tape).await.unwrap();
    let rollback = || Control::Rollback {
        turns: 1,
        tape: crate::model::content_hash(&original),
    };
    for operation in [
        Control::Interrupt,
        Control::Delegation("takeover", 1),
        rollback(),
    ] {
        assert!(
            apply_control(&session, active, "first", "/agent/8", operation)
                .await
                .is_err()
        );
    }
    assert!(
        apply_control(&session, active, "second", active, Control::Interrupt)
            .await
            .is_err()
    );
    session
        .shell
        .write(
            "/agent/7/machine/checkpoints/current",
            format!("sha256:{}", "1".repeat(64)).as_bytes(),
        )
        .await
        .unwrap();
    session.shell.write(tape, b"new turn").await.unwrap();
    assert!(
        apply_control(&session, active, "first", active, rollback())
            .await
            .is_err()
    );
    assert!(session.shell.cat(ctl).await.unwrap().is_empty());
    apply_control(&session, active, "first", active, Control::Interrupt)
        .await
        .unwrap();
    assert_eq!(session.shell.cat(ctl).await.unwrap(), b"interrupt");
}

#[tokio::test]
async fn rollback_requires_a_matching_engine_receipt_for_the_reviewed_checkpoint() {
    for accepted in [true, false] {
        let session = test_session().await;
        let active = "/agent/7";
        let root = format!("sha256:{}", "a".repeat(64));
        session
            .shell
            .write("/agent/7/machine/checkpoints/current", root.as_bytes())
            .await
            .unwrap();
        let send = apply_control(
            &session,
            active,
            "first",
            active,
            Control::Rollback {
                turns: 1,
                tape: crate::model::content_hash(&Vec::<u8>::new()),
            },
        );
        let owner = async {
            let ctl = "/agent/7/machine/ctl";
            let bytes = loop {
                let bytes = session.shell.cat(ctl).await.unwrap();
                if !bytes.is_empty() {
                    break bytes;
                }
                tokio::task::yield_now().await;
            };
            let text = std::str::from_utf8(&bytes).unwrap();
            let request: serde_json::Value =
                serde_json::from_str(text.strip_prefix("ctl-v1 ").unwrap()).unwrap();
            assert_eq!(request["command"], format!("rollback-if-current {root} 1"));
            let result = |id: &str, command: &str, ok: bool| {
                serde_json::json!({
                    "type":"control_result","id":id,"command":command,"ok":ok,"detail":"Tape changed"
                })
                .to_string()
            };
            let id = request["id"].as_str().unwrap();
            let cmd = request["command"].as_str().unwrap();
            let events = [
                result(id, cmd, accepted),
                result(id, "unrelated", !accepted),
                result("another", cmd, !accepted),
            ]
            .join("\n");
            session
                .shell
                .write("/agent/7/machine/ui/events", events.as_bytes())
                .await
                .unwrap();
        };
        let (receipt, ()) = tokio::time::timeout(std::time::Duration::from_secs(4), async {
            tokio::join!(send, owner)
        })
        .await
        .unwrap();
        assert_eq!(receipt.is_ok(), accepted, "{receipt:?}");
        if !accepted {
            assert!(receipt.unwrap_err().to_string().contains("Tape changed"));
        }
    }
}

#[test]
fn validate_mount_target_restricts_mounts_to_root_agent() {
    let chips = vec![MountChip::new(PathBuf::from("/tmp/docs"), false)];
    assert_eq!(
        validate_mount_target("/agent/1", Some("/agent/1"), &chips),
        None
    );
    assert_eq!(
        validate_mount_target("/agent/2", Some("/agent/1"), &[]),
        None
    );
    assert_eq!(validate_mount_target("/agent/2", None, &[]), None);
    let missing_root = validate_mount_target("/agent/2", None, &chips)
        .expect("missing root must fail closed when mounts exist");
    assert!(missing_root.contains("Root Agent unavailable"));
    let msg = validate_mount_target("/agent/2", Some("/agent/1"), &chips)
        .expect("subagent mount submission must be rejected");
    assert!(msg.contains("Root (/agent/1)"));
}

#[test]
fn prepare_submission_payload_routes_prefixes_and_keeps_commands_clean() {
    let mounts = vec![
        MountChip::new(PathBuf::from("/tmp/docs"), false)
            .with_grant("grant-1".into(), "/mnt/project-request-1".into()),
    ];

    assert_eq!(
        prepare_submission_payload("!pwd", false, &[]),
        Ok((InputIntent::Command, InputMode::FollowUp, "pwd".into()))
    );
    // Command submissions never append the natural-language mount footer and stay FollowUp.
    assert_eq!(
        prepare_submission_payload("  !pwd", true, &mounts),
        Ok((InputIntent::Command, InputMode::FollowUp, "pwd".into()))
    );
    // ForceAgent strips `:` and includes resolved mount paths.
    let (intent, mode, body) =
        prepare_submission_payload(":force", true, &mounts).expect("force agent");
    assert_eq!(intent, InputIntent::ForceAgent);
    assert_eq!(mode, InputMode::Steer);
    assert!(body.starts_with("force\n\n[Mounted namespace paths]\n"));
    // Normal agent prompt keeps text and attaches mount paths.
    let (intent, mode, body) =
        prepare_submission_payload("check repo", false, &mounts).expect("normal agent");
    assert_eq!(intent, InputIntent::Agent);
    assert_eq!(mode, InputMode::FollowUp);
    assert!(body.starts_with("check repo\n\n[Mounted namespace paths]\n"));
    // Empty command is rejected cleanly.
    assert!(prepare_submission_payload("! ", false, &mounts).is_err());
}

#[test]
fn reference_targets_require_a_real_mount_at_a_component_boundary() {
    let ns = "/mnt ro\n/mnt/project-1 ro\n/man ro\n/lib ro\n/bin ro\n/mnt/team files rw";
    assert!(covers_path(ns, "/mnt/project-1/lib.sh"));
    assert!(covers_path(ns, "/mnt/team files/log"));
    assert!(covers_path(ns, "/man/1/alan"));
    assert!(!covers_path(ns, "/mnt/project-12/lib.sh"));
    assert!(!covers_path(ns, "/mnt/work/catalog"));
    assert!(!covers_path(ns, "/lib/boot/unit"));
}

#[test]
fn reject_write_unblocks_browser_refresh_frame_and_takeover_ops() {
    use crate::browser::{
        BrowserActPayload, BrowserActionKind, BrowserIntent, BrowserOp, BrowserUpdate,
    };

    let (updates, mut rx) = mpsc::unbounded_channel();

    reject_write(
        Intent::Browser(BrowserIntent {
            key: "boot-lost".into(),
            request_id: 11,
            op: BrowserOp::RefreshFrame {
                tab_id: "tab-1".into(),
            },
        }),
        &updates,
    );
    match rx.try_recv() {
        Ok(Update::Browser(BrowserUpdate::Frame {
            key,
            request_id,
            frame,
        })) => {
            assert_eq!(key, "boot-lost");
            assert_eq!(request_id, 11);
            assert_eq!(frame.tab_id, "tab-1");
            assert!(
                frame
                    .error
                    .as_deref()
                    .is_some_and(|e| e.contains("withheld"))
            );
        }
        other => panic!("expected rejected BrowserUpdate::Frame, got {other:?}"),
    }

    reject_write(
        Intent::Browser(BrowserIntent {
            key: "boot-lost".into(),
            request_id: 12,
            op: BrowserOp::ReleaseTakeover {
                tab_id: "tab-1".into(),
            },
        }),
        &updates,
    );
    assert!(matches!(
        rx.try_recv(),
        Ok(Update::Browser(BrowserUpdate::OpResult {
            key,
            request_id: 12,
            ok: false,
            ..
        })) if key == "boot-lost"
    ));

    reject_write(
        Intent::Browser(BrowserIntent {
            key: "boot-lost".into(),
            request_id: 13,
            op: BrowserOp::Act {
                tab_id: "tab-1".into(),
                payload: BrowserActPayload {
                    action: BrowserActionKind::Reload,
                    ref_id: None,
                    key: None,
                    delta_y: None,
                },
            },
        }),
        &updates,
    );
    assert!(matches!(
        rx.try_recv(),
        Ok(Update::Browser(BrowserUpdate::OpResult {
            key,
            request_id: 13,
            ok: false,
            ..
        })) if key == "boot-lost"
    ));
}
