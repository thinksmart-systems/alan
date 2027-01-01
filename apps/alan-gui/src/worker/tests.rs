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

pub(super) async fn fixture_session(events: bool) -> Session {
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
        awaiting_attach: false,
        key: "first".into(),
        agent: "/agent/8".into(),
        epoch: 1,
    })
    .unwrap();
    drop(tx);
    let result = refresh_loop(
        "first",
        &session,
        "/agent/7",
        &mut 0,
        false,
        &mut tokio::task::JoinSet::new(),
        &mut feeds::Feeds::default(),
        &mut commands,
        &updates,
    )
    .await;
    assert!(matches!(result, Follow::Lost(_)));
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
    let pid = "/mnt/service-manager/units/root-agent/pid";
    sh.write(pid, b"?").await.unwrap();
    let uncertain = session.snapshot("/agent/7").await.unwrap();
    assert!(!uncertain.root_known && !uncertain.census_complete);
    sh.write(pid, b"7").await.unwrap();
    sh.write("/proc/8/status", b"running").await.unwrap();
    sh.write("/proc/7/isolation", br#"{"required":"microvm","actual":"apple-microvm","workspace":"disposable CoW","services":[]}"#).await.unwrap();
    let root = session.snapshot("/agent/7").await.unwrap();
    assert!(root.root_known && root.census_complete);
    assert_eq!(root.command.unwrap().actual, "apple-microvm");
    let child = "/agent/8";
    let snap = session.snapshot(child).await.unwrap();
    assert_eq!(snap.child_issue, Some(ChildIssue::Unavailable));
    assert!(snap.census_complete);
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
        awaiting_attach: false,
        key: "first".into(),
        agent: "/agent/7".into(),
        epoch: 1,
    })
    .unwrap();
    let mut epoch = 0;
    drop(tx);
    let result = refresh_loop(
        "first",
        &session,
        child,
        &mut epoch,
        false,
        &mut tokio::task::JoinSet::new(),
        &mut feeds::Feeds::default(),
        &mut commands,
        &updates,
    )
    .await;
    assert!(matches!(result, Follow::Lost(_)));
    assert_eq!(epoch, 1);
    let mut relevant =
        std::iter::from_fn(|| rx.try_recv().ok()).filter(|u| !matches!(u, Update::Peers { .. }));
    assert!(
        matches!(relevant.next(), Some(Update::Snapshot{snap,..}) if snap.child_issue==Some(ChildIssue::Exited))
    );
    assert!(
        matches!(relevant.next(), Some(Update::SubmitFailed{agent,body,..}) if agent==child && body=="keep me")
    );
    let updates: Vec<_> = relevant.collect();
    assert!(
        updates
            .iter()
            .any(|u| matches!(u,Update::Snapshot{epoch:1,snap,..} if snap.agent=="/agent/7"))
    );
    assert!(
        !updates
            .iter()
            .any(|u| matches!(u, Update::Live { .. } | Update::Attaching { .. }))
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

#[tokio::test]
async fn control_interrupt_is_not_blocked_by_in_flight_quartermaster_op_and_disconnect_aborts_task()
{
    use std::collections::HashSet;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex as StdMutex};

    use alan_ap::{
        ErrorCode, Fid, FileKind, FileServer, InProcessTransport, Offset, OpenMode, Qid, Stat,
        reference::MemFs,
    };

    use crate::quartermaster::{
        QuartermasterIntent, QuartermasterOp, QuartermasterPhase2Op, QuartermasterUpdate,
    };

    struct SlowPackageCtlFs {
        inner: Arc<MemFs>,
        ctl_fids: StdMutex<HashSet<Fid>>,
        started: Arc<Notify>,
        release: Arc<Notify>,
        cancelled: Arc<AtomicBool>,
    }

    struct CancelGuard {
        flag: Arc<AtomicBool>,
        completed: bool,
    }

    impl Drop for CancelGuard {
        fn drop(&mut self) {
            if !self.completed {
                self.flag.store(true, Ordering::SeqCst);
            }
        }
    }

    impl FileServer for SlowPackageCtlFs {
        fn walk<'life0, 'life1, 'async_trait>(
            &'life0 self,
            fid: Fid,
            newfid: Fid,
            names: &'life1 [String],
        ) -> Pin<Box<dyn Future<Output = Result<Qid, ErrorCode>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                let qid = self.inner.walk(fid, newfid, names).await?;
                if names.len() == 3
                    && names[0] == "mnt"
                    && names[1] == "package"
                    && names[2] == "ctl"
                {
                    self.ctl_fids
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .insert(newfid);
                }
                Ok(qid)
            })
        }

        fn open<'life0, 'async_trait>(
            &'life0 self,
            fid: Fid,
            mode: OpenMode,
        ) -> Pin<Box<dyn Future<Output = Result<Qid, ErrorCode>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { self.inner.open(fid, mode).await })
        }

        fn read<'life0, 'async_trait>(
            &'life0 self,
            fid: Fid,
            offset: Offset,
            count: u32,
        ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, ErrorCode>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { self.inner.read(fid, offset, count).await })
        }

        fn write<'life0, 'life1, 'async_trait>(
            &'life0 self,
            fid: Fid,
            offset: Offset,
            data: &'life1 [u8],
        ) -> Pin<Box<dyn Future<Output = Result<u32, ErrorCode>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                let is_ctl = self
                    .ctl_fids
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .contains(&fid);
                if is_ctl {
                    let mut guard = CancelGuard {
                        flag: Arc::clone(&self.cancelled),
                        completed: false,
                    };
                    self.started.notify_one();
                    self.release.notified().await;
                    guard.completed = true;
                }
                self.inner.write(fid, offset, data).await
            })
        }

        fn stat<'life0, 'async_trait>(
            &'life0 self,
            fid: Fid,
        ) -> Pin<Box<dyn Future<Output = Result<Stat, ErrorCode>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { self.inner.stat(fid).await })
        }

        fn create<'life0, 'life1, 'async_trait>(
            &'life0 self,
            fid: Fid,
            newfid: Fid,
            name: &'life1 str,
            kind: FileKind,
        ) -> Pin<Box<dyn Future<Output = Result<Qid, ErrorCode>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { self.inner.create(fid, newfid, name, kind).await })
        }

        fn remove<'life0, 'async_trait>(
            &'life0 self,
            fid: Fid,
        ) -> Pin<Box<dyn Future<Output = Result<(), ErrorCode>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move { self.inner.remove(fid).await })
        }

        fn clunk<'life0, 'async_trait>(
            &'life0 self,
            fid: Fid,
        ) -> Pin<Box<dyn Future<Output = Result<(), ErrorCode>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                self.ctl_fids
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&fid);
                self.inner.clunk(fid).await
            })
        }

        fn discard<'life0, 'async_trait>(
            &'life0 self,
            fid: Fid,
        ) -> Pin<Box<dyn Future<Output = Result<(), ErrorCode>> + Send + 'async_trait>>
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                self.ctl_fids
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&fid);
                self.inner.discard(fid).await
            })
        }
    }

    let inner = Arc::new(MemFs::writable());
    let entries = [
        (Fid::ROOT, Fid::new(201), "agent", FileKind::Dir),
        (Fid::new(201), Fid::new(202), "7", FileKind::Dir),
        (Fid::new(202), Fid::new(203), "machine", FileKind::Dir),
        (Fid::new(203), Fid::new(204), "ctl", FileKind::File),
        (Fid::new(203), Fid::new(205), "tape", FileKind::File),
        (Fid::new(203), Fid::new(206), "ui", FileKind::Dir),
        (Fid::new(206), Fid::new(207), "events", FileKind::File),
        (Fid::ROOT, Fid::new(208), "mnt", FileKind::Dir),
        (
            Fid::new(208),
            Fid::new(209),
            "service-manager",
            FileKind::Dir,
        ),
        (Fid::new(209), Fid::new(210), "units", FileKind::Dir),
        (Fid::new(210), Fid::new(211), "root-agent", FileKind::Dir),
        (Fid::new(211), Fid::new(212), "pid", FileKind::File),
        (Fid::new(208), Fid::new(213), "package", FileKind::Dir),
        (Fid::new(213), Fid::new(214), "ctl", FileKind::File),
        (Fid::new(213), Fid::new(215), "result", FileKind::File),
    ];
    for &(parent, child, name, kind) in &entries {
        inner.create(parent, child, name, kind).await.unwrap();
    }
    for (_, fid, _, _) in entries {
        inner.clunk(fid).await.unwrap();
    }

    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let cancelled = Arc::new(AtomicBool::new(false));
    let fs = Arc::new(SlowPackageCtlFs {
        inner,
        ctl_fids: StdMutex::new(HashSet::new()),
        started: Arc::clone(&started),
        release: Arc::clone(&release),
        cancelled: Arc::clone(&cancelled),
    });
    let session = Session {
        shell: alan_shell::Shell::new(InProcessTransport::new(fs)),
        boot_id: "first".into(),
        runtime_dir: PathBuf::new(),
    };
    session
        .shell
        .write("/mnt/service-manager/units/root-agent/pid", b"7")
        .await
        .unwrap();

    let (tx, mut commands) = mpsc::unbounded_channel();
    let (updates, mut rx) = mpsc::unbounded_channel();
    let loop_session = session.clone();
    let loop_task = tokio::spawn(async move {
        let mut epoch = 0;
        let mut observers = tokio::task::JoinSet::new();
        let outcome = refresh_loop(
            "first",
            &loop_session,
            "/agent/7",
            &mut epoch,
            true,
            &mut observers,
            &mut feeds::Feeds::default(),
            &mut commands,
            &updates,
        )
        .await;
        // Dropping `observers` on disconnect aborts in-flight utility ops.
        drop(observers);
        outcome
    });

    // 1. Trigger a slow Quartermaster remote Tap sync that stalls on `/mnt/package/ctl`.
    tx.send(Intent::Quartermaster(QuartermasterIntent {
        key: "first".into(),
        op: QuartermasterOp::Phase2(QuartermasterPhase2Op::TapSync { alias: None }),
    }))
    .unwrap();
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("Quartermaster op should reach /mnt/package/ctl");

    // 2. While Quartermaster op is STILL blocked, Stop (`Control::Interrupt`) must execute promptly.
    tx.send(Intent::Control {
        key: "first".into(),
        agent: "/agent/7".into(),
        operation: Control::Interrupt,
    })
    .unwrap();
    let got_interrupt = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(update) = rx.recv().await {
            if let Update::Receipt { key, ok, message } = &update
                && key == "first"
                && *ok
                && message == "Stop requested"
            {
                return true;
            }
            assert!(
                !matches!(
                    update,
                    Update::Quartermaster(QuartermasterUpdate::OpResult { .. })
                ),
                "Quartermaster op should still be blocked in flight"
            );
        }
        false
    })
    .await
    .expect("Control::Interrupt must not be blocked by in-flight Quartermaster op");
    assert!(got_interrupt);
    assert_eq!(
        session.shell.cat("/agent/7/machine/ctl").await.unwrap(),
        b"interrupt"
    );

    // 3. Disconnecting the Host (`tx` dropped) exits `refresh_loop` and aborts the stalled task.
    drop(tx);
    let outcome = tokio::time::timeout(Duration::from_secs(2), loop_task)
        .await
        .expect("refresh_loop should exit promptly on disconnect")
        .unwrap();
    assert!(matches!(outcome, Follow::Lost(_)));
    tokio::time::timeout(Duration::from_secs(2), async {
        while !cancelled.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("in-flight Quartermaster task must be aborted on Host disconnect");
}
