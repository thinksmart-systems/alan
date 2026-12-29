//! Process liveness and turn activity are independent AgentFS surfaces.
use super::*;
use crate::controller::UiAction;
use alan_agent_protocol::UiActivitySnapshot;

pub(super) async fn publish(shell: &Shell, pid: u64, activity: UiActivitySnapshot) {
    let bytes = serde_json::to_vec(&activity).unwrap();
    shell
        .write(&format!("/agent/{pid}/machine/ui/activity"), &bytes)
        .await
        .unwrap();
}

const ROOT_PID: &str = "/mnt/service-manager/units/root-agent/pid";
const CHILD_IDENTITY: &str = "/agent/200/machine/identity";

async fn paired() -> (AlanIosController, Arc<InMemoryRemoteFixture>) {
    let fixture = InMemoryRemoteFixture::new("activity-host").await;
    let mut controller = AlanIosController::new(
        Arc::new(HostStubPlatform::default()),
        fixture.clone(),
        "Phone",
        None,
    );
    controller.set_paired_host(paired_host_for("activity-host"));
    (controller, fixture)
}

async fn attached() -> (AlanIosController, Shell) {
    let (mut controller, fixture) = paired().await;
    controller.connect_or_reattach().await.unwrap();
    (controller, fixture.shell())
}

#[tokio::test]
async fn remote_titles_follow_agent_identity_and_forget_unavailable_names() {
    let (mut c, fixture) = paired().await;
    let shell = fixture.shell();
    let snapshot = c.connect_or_reattach().await.unwrap();
    assert_eq!(snapshot.workstreams[0].title, "Alan");
    assert_eq!(snapshot.workstreams[1].title, "Alan iOS M3");
    for (identity, expected) in [
        (r#"{"version":2,"role":"Builder"}"#, "Agent #200"),
        ("invalid JSON", "Agent #200"),
        (r#"{"version":1,"role":"Builder"}"#, "Builder"),
    ] {
        shell
            .write(CHILD_IDENTITY, identity.as_bytes())
            .await
            .unwrap();
        let snapshot = c.poll_refresh_once().await.unwrap();
        assert_eq!(snapshot.workstreams[1].title, expected);
    }
    let fid = Fid::fresh();
    let names: Vec<_> = CHILD_IDENTITY[1..].split('/').map(str::to_owned).collect();
    fixture.fs.walk(Fid::ROOT, fid, &names).await.unwrap();
    fixture.fs.remove(fid).await.unwrap();
    let snapshot = c.poll_refresh_once().await.unwrap();
    assert_eq!(snapshot.workstreams[1].title, "Agent #200");
}

#[tokio::test]
async fn matching_root_and_child_titles_never_redirect_a_capture() {
    let (mut c, shell) = attached().await;
    shell
        .write(CHILD_IDENTITY, br#"{"version":1,"stream_name":"Alan"}"#)
        .await
        .unwrap();
    let snapshot = c.poll_refresh_once().await.unwrap();
    assert_eq!(snapshot.workstreams[0].title, "Alan");
    assert_eq!(snapshot.workstreams[1].title, "Alan");
    c.handle_action(UiAction::SelectCaptureTarget("/agent/200".into()))
        .await;
    c.set_capture_draft("child only");
    c.handle_action(UiAction::SubmitCapture).await;
    assert!(shell.cat("/agent/100/io/input").await.unwrap().is_empty());
    let bytes = shell.cat("/agent/200/io/input").await.unwrap();
    let input = UserInputRecord::decode_payload(&bytes).unwrap().unwrap();
    assert_eq!(input.body, "child only");
}

#[tokio::test]
async fn quick_capture_typed_and_dictated_input_follows_the_displayed_project() {
    let fixture = InMemoryRemoteFixture::new("capture").await;
    let shell = fixture.shell();
    let platform = Arc::new(HostStubPlatform::default());
    platform.set_voice_transcript(Some("dictated".into()));
    let mut c = AlanIosController::new(platform, fixture, "Phone", None);
    c.set_paired_host(paired_host_for("capture"));
    c.connect_or_reattach().await.unwrap();
    let typed = c
        .handle_action(UiAction::UpdateCaptureDraft("typed".into()))
        .await;
    assert_eq!(typed.capture_label().as_str(), "Alan");
    let voice = c.handle_action(UiAction::CaptureVoice).await;
    assert_eq!(voice.capture_draft, "typed dictated");
    let selected = c
        .handle_action(UiAction::SelectCaptureTarget("/agent/200".into()))
        .await;
    assert_eq!(selected.capture_label().as_str(), "#200 · Alan iOS M3");
    assert_eq!(selected.capture_draft, voice.capture_draft);
    let sent = c.handle_action(UiAction::SubmitCapture).await;
    assert!(sent.capture_draft.is_empty());
    assert!(shell.cat("/agent/100/io/input").await.unwrap().is_empty());
    let bytes = shell.cat("/agent/200/io/input").await.unwrap();
    let input = UserInputRecord::decode_payload(&bytes).unwrap().unwrap();
    assert_eq!(input.body, "typed dictated");
    assert_eq!(input.mode, InputMode::Steer);
    for path in ["/agent/200/machine/ctl", "/agent/200/requests/r7/response"] {
        assert!(shell.cat(path).await.unwrap().is_empty());
    }
    assert_eq!(
        shell.cat("/agent/200/machine/delegation").await.unwrap(),
        b"active 42"
    );
}

#[tokio::test]
async fn home_rechecks_live_root_before_routing_each_draft() {
    use InputIntent::{Agent, Command, ForceAgent};
    use InputMode::{FollowUp, Steer};
    let (mut c, shell) = attached().await;
    for (activity, draft, intent, mode) in [
        (UiActivitySnapshot::running(1), "guide", Agent, Steer),
        (UiActivitySnapshot::running(1), ":guide", ForceAgent, Steer),
        (UiActivitySnapshot::running(1), "!pwd", Command, FollowUp),
        (UiActivitySnapshot::idle(), "next", Agent, FollowUp),
    ] {
        publish(&shell, 100, activity).await;
        c.handle_action(UiAction::NavigateHome).await;
        c.handle_action(UiAction::UpdateCaptureDraft(draft.into()))
            .await;
        c.handle_action(UiAction::SubmitCapture).await;
        let payload = shell.cat("/agent/100/io/input").await.unwrap();
        let input = UserInputRecord::decode_payload(&payload).unwrap().unwrap();
        assert_eq!((input.intent, input.mode), (intent, mode));
    }
}

#[tokio::test]
async fn missed_turn_shows_undelivered_and_never_resends_as_follow_up() {
    use crate::ap_model::{MessageStatus, TapeEntry};
    use alan_agent_protocol::{STEER_AFTER_TURN, STEER_WITHOUT_TURN, UiEvent, UiInputStatus};
    let (mut c, shell) = attached().await;
    let path = "/agent/200";
    let mut events = Vec::new();
    for reason in [STEER_AFTER_TURN, STEER_WITHOUT_TURN] {
        let id = c.submit_quick_capture(path, "guide").await.unwrap();
        let saved = shell.cat("/agent/200/io/input").await.unwrap();
        let failure = UiEvent::InputCompleted {
            submission_ids: vec![id],
            status: UiInputStatus::Failed,
            error: Some(reason.into()),
        };
        serde_json::to_writer(&mut events, &failure).unwrap();
        events.push(b'\n');
        shell
            .write("/agent/200/machine/ui/events", &events)
            .await
            .unwrap();
        c.poll_refresh_once().await.unwrap();
        assert!(matches!(
            c.ui_state().tape_by_agent[path].last(),
            Some(TapeEntry::User {
                status: MessageStatus::MissedTurn,
                ..
            })
        ));
        assert_eq!(shell.cat("/agent/200/io/input").await.unwrap(), saved);
    }
}

#[tokio::test]
async fn queue_only_the_current_detail_draft_while_running() {
    let (mut c, shell) = attached().await;
    let path = "/agent/100";
    let input = "/agent/100/io/input";
    publish(&shell, 100, UiActivitySnapshot::running(7)).await;
    c.refresh().await.unwrap();
    c.handle_action(UiAction::OpenWorkstream(path.into())).await;
    c.handle_action(UiAction::UpdateGuidanceDraft {
        agent_path: path.into(),
        draft: "!literal".into(),
    })
    .await;
    let queue = |text: &str| UiAction::QueueWorkstreamDraft {
        agent_path: path.into(),
        draft: text.into(),
    };
    c.handle_action(UiAction::OpenWorkstream("/agent/200".into()))
        .await;
    c.handle_action(queue("!literal")).await;
    c.handle_action(UiAction::SteerWorkstream {
        agent_path: path.into(),
    })
    .await;
    assert_no_input(&shell).await;
    c.handle_action(UiAction::OpenWorkstream(path.into())).await;
    c.handle_action(queue("older")).await;
    publish(&shell, 100, UiActivitySnapshot::idle()).await;
    let stale = c.handle_action(queue("!literal")).await;
    assert_eq!(stale.guidance_drafts[path], "!literal");
    assert!(shell.cat(input).await.unwrap().is_empty());
    publish(&shell, 100, UiActivitySnapshot::running(8)).await;
    c.handle_action(queue("!literal")).await;
    let bytes = shell.cat(input).await.unwrap();
    let record = UserInputRecord::decode_payload(&bytes).unwrap().unwrap();
    assert_eq!(record.intent, InputIntent::Agent);
    assert_eq!(record.mode, InputMode::FollowUp);
    assert_eq!(record.body, "!literal");
    c.handle_action(queue("!literal")).await;
    assert_eq!(shell.cat(input).await.unwrap(), bytes);
}

#[tokio::test]
async fn quick_capture_invalid_identity_retains_draft_until_root_is_selected() {
    let (mut c, shell) = attached().await;
    c.handle_action(UiAction::SelectCaptureTarget("/agent/200".into()))
        .await;
    c.handle_action(UiAction::UpdateCaptureDraft("keep me".into()))
        .await;
    for identity in [r#"{"version":1,"role":"Builder"}"#, "invalid"] {
        shell
            .write(CHILD_IDENTITY, identity.as_bytes())
            .await
            .unwrap();
        c.poll_refresh_once().await.unwrap();
        let state = c.handle_action(UiAction::SubmitCapture).await;
        assert_eq!(state.capture_label().as_str(), "Destination unavailable");
        assert!(state.status_banner.unwrap().starts_with("Not sent"));
        assert_eq!(state.capture_draft, "keep me");
        assert!(
            c.submit_quick_capture("/agent/200", "blocked")
                .await
                .is_err()
        );
        assert!(shell.cat("/agent/100/io/input").await.unwrap().is_empty());
        assert!(shell.cat("/agent/200/io/input").await.unwrap().is_empty());
    }
    let root = c
        .handle_action(UiAction::SelectCaptureTarget("/agent/100".into()))
        .await;
    assert_eq!(root.capture_label().as_str(), "Alan");
    assert_eq!(root.capture_draft, "keep me");
    assert!(root.status_banner.is_none());
    c.handle_action(UiAction::SubmitCapture).await;
    let bytes = shell.cat("/agent/100/io/input").await.unwrap();
    assert_eq!(
        UserInputRecord::decode_payload(&bytes)
            .unwrap()
            .unwrap()
            .body,
        "keep me"
    );
    assert!(shell.cat("/agent/200/io/input").await.unwrap().is_empty());
}

#[tokio::test]
async fn quick_capture_waits_for_root_identity_instead_of_guessing_from_list_order() {
    let (mut c, fixture) = paired().await;
    let shell = fixture.shell();
    shell.write(ROOT_PID, b"---").await.unwrap();
    c.connect_or_reattach().await.unwrap();
    assert!(c.snapshot().root_agent.is_none());
    assert_eq!(c.snapshot().capture_targets.len(), 2);
    c.set_capture_draft("intended for the default destination");
    let state = c.handle_action(UiAction::SubmitCapture).await;
    for pid in [100, 200] {
        let bytes = shell.cat(&format!("/agent/{pid}/io/input")).await.unwrap();
        assert!(bytes.is_empty(), "unexpected write to agent {pid}");
    }
    assert!(state.selected_capture_agent.is_none());
    assert_eq!(state.capture_draft, "intended for the default destination");
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Not sent. Destination unavailable. Draft kept.")
    );

    shell.write(ROOT_PID, b"200").await.unwrap();
    c.poll_refresh_once().await.unwrap();
    assert_eq!(c.selected_capture_agent(), Some("/agent/200"));
    assert!(shell.cat("/agent/200/io/input").await.unwrap().is_empty());
    c.handle_action(UiAction::SubmitCapture).await;
    let bytes = shell.cat("/agent/200/io/input").await.unwrap();
    let input = UserInputRecord::decode_payload(&bytes).unwrap().unwrap();
    assert_eq!(input.body, "intended for the default destination");
    assert!(shell.cat("/agent/100/io/input").await.unwrap().is_empty());

    // Both processes are still listed, but neither is confirmed as Root now.
    shell.write(ROOT_PID, b"---").await.unwrap();
    c.poll_refresh_once().await.unwrap();
    c.set_capture_draft("another task");
    let state = c.handle_action(UiAction::SubmitCapture).await;
    assert!(state.selected_capture_agent.is_none());
    assert_eq!(state.capture_draft, "another task");
    assert_eq!(shell.cat("/agent/200/io/input").await.unwrap(), bytes);
    assert!(shell.cat("/agent/100/io/input").await.unwrap().is_empty());
}

#[tokio::test]
async fn quick_capture_never_redirects_an_unavailable_selection_on_refresh() {
    let (mut c, shell) = attached().await;
    c.handle_action(UiAction::SelectCaptureTarget("/agent/999".into()))
        .await;
    c.set_capture_draft("for a specific project");
    c.poll_refresh_once().await.unwrap();
    let state = c.handle_action(UiAction::SubmitCapture).await;
    assert!(shell.cat("/agent/100/io/input").await.unwrap().is_empty());
    assert_eq!(state.capture_draft, "for a specific project");
    assert!(state.selected_capture_agent.is_none());
    assert_eq!(
        state.status_banner.as_deref(),
        Some("Not sent. Destination unavailable. Draft kept.")
    );
    c.handle_action(UiAction::SelectCaptureTarget("/agent/200".into()))
        .await;
    c.handle_action(UiAction::SubmitCapture).await;
    let bytes = shell.cat("/agent/200/io/input").await.unwrap();
    let input = UserInputRecord::decode_payload(&bytes).unwrap().unwrap();
    assert_eq!(input.body, "for a specific project");
}

async fn assert_no_input(shell: &Shell) {
    for pid in [100, 200] {
        assert!(
            shell
                .cat(&format!("/agent/{pid}/io/input"))
                .await
                .unwrap()
                .is_empty()
        );
    }
}

#[tokio::test]
async fn root_switch_preserves_home_draft_until_explicit_selection_and_resubmit() {
    let (mut c, shell) = attached().await;
    c.handle_action(UiAction::UpdateCaptureDraft("private draft".into()))
        .await;
    shell.write(ROOT_PID, b"---").await.unwrap();
    c.poll_refresh_once().await.unwrap();
    shell.write(ROOT_PID, b"200").await.unwrap();
    c.poll_refresh_once().await.unwrap();
    assert!(c.selected_capture_agent().is_none());
    let blocked = c.handle_action(UiAction::SubmitCapture).await;
    assert!(blocked.status_banner.unwrap().contains("Choose"));
    assert_eq!(blocked.capture_draft, "private draft");
    c.poll_refresh_once().await.unwrap();
    let choice = c
        .handle_action(UiAction::SelectCaptureTarget("/agent/200".into()))
        .await;
    assert_eq!(choice.selected_capture_agent.as_deref(), Some("/agent/200"));
    assert_no_input(&shell).await;
    c.handle_action(UiAction::SubmitCapture).await;
    assert!(shell.cat("/agent/100/io/input").await.unwrap().is_empty());
    let bytes = shell.cat("/agent/200/io/input").await.unwrap();
    assert_eq!(
        UserInputRecord::decode_payload(&bytes)
            .unwrap()
            .unwrap()
            .body,
        "private draft"
    );
}

#[tokio::test]
async fn root_switch_before_next_poll_blocks_stale_home_and_detail_writes() {
    for (detail, draft) in [
        (false, "not yet sent"),
        (true, "  !pwd"),
        (true, ":literal"),
    ] {
        let (mut c, shell) = attached().await;
        let path = "/agent/100".to_owned();
        let tap = if detail {
            c.handle_action(UiAction::OpenWorkstream(path.clone()))
                .await;
            c.handle_action(UiAction::UpdateGuidanceDraft {
                agent_path: path.clone(),
                draft: draft.into(),
            })
            .await;
            UiAction::SteerWorkstream { agent_path: path }
        } else {
            c.set_capture_draft(draft);
            UiAction::SubmitCapture
        };
        // Both pids remain writable. Only the authoritative Root changed.
        shell.write(ROOT_PID, b"200").await.unwrap();
        let blocked = c.handle_action(tap.clone()).await;
        assert_eq!(blocked.route, MobileRoute::Home);
        assert!(blocked.capture_draft.ends_with(draft));
        assert!(blocked.selected_capture_agent.is_none());
        assert!(blocked.status_banner.unwrap().contains("Choose"));
        c.poll_refresh_once().await.unwrap();
        c.handle_action(tap).await;
        assert!(c.selected_capture_agent().is_none());
        assert_no_input(&shell).await;
        c.handle_action(UiAction::SelectCaptureTarget("/agent/200".into()))
            .await;
        c.handle_action(UiAction::SubmitCapture).await;
        let bytes = shell.cat("/agent/200/io/input").await.unwrap();
        let input = UserInputRecord::decode_payload(&bytes).unwrap().unwrap();
        assert_ne!(input.intent, InputIntent::Command);
        assert_eq!(input.body, draft.trim());
    }
}

#[tokio::test]
async fn root_switch_on_reattach_preserves_distinct_drafts_without_replaying_either() {
    let (mut c, shell) = attached().await;
    c.set_capture_draft("home");
    let path = "/agent/100".to_owned();
    c.handle_action(UiAction::OpenWorkstream(path.clone()))
        .await;
    c.handle_action(UiAction::UpdateGuidanceDraft {
        agent_path: path.clone(),
        draft: "reply".into(),
    })
    .await;
    c.handle_lifecycle(AppLifecycleEvent::DidEnterBackground)
        .await
        .unwrap();
    shell.write(ROOT_PID, b"200").await.unwrap();
    c.handle_lifecycle(AppLifecycleEvent::DidBecomeActive)
        .await
        .unwrap();
    let blocked = c
        .handle_action(UiAction::SteerWorkstream {
            agent_path: path.clone(),
        })
        .await;
    assert_eq!(blocked.route, MobileRoute::Home);
    assert_eq!(blocked.capture_draft, "home");
    assert_eq!(blocked.guidance_drafts[&path], "reply");
    assert!(blocked.selected_capture_agent.is_none());
    assert_no_input(&shell).await;
    c.handle_action(UiAction::SelectCaptureTarget("/agent/200".into()))
        .await;
    c.handle_action(UiAction::SubmitCapture).await;
    let returned = c.handle_action(UiAction::NavigateHome).await;
    assert_eq!(returned.capture_draft, "reply");
    assert!(returned.selected_capture_agent.is_none());
    c.handle_action(UiAction::SubmitCapture).await;
    let bytes = shell.cat("/agent/200/io/input").await.unwrap();
    assert_eq!(
        UserInputRecord::decode_payload(&bytes)
            .unwrap()
            .unwrap()
            .body,
        "home"
    );
    assert!(shell.cat("/agent/100/io/input").await.unwrap().is_empty());
}

#[tokio::test]
async fn root_switch_cannot_turn_an_explicit_project_capture_into_a_root_submission() {
    let (mut c, shell) = attached().await;
    c.handle_action(UiAction::SelectCaptureTarget("/agent/200".into()))
        .await;
    c.set_capture_draft("only for the project");
    shell.write(ROOT_PID, b"200").await.unwrap();
    let blocked = c.handle_action(UiAction::SubmitCapture).await;
    assert_eq!(blocked.capture_draft, "only for the project");
    assert!(blocked.selected_capture_agent.is_none());
    // A second tap from the old picker must not confirm the new Root.
    let stale = c
        .handle_action(UiAction::SelectCaptureTarget("/agent/200".into()))
        .await;
    assert!(stale.selected_capture_agent.is_none());
    c.handle_action(UiAction::SubmitCapture).await;
    c.poll_refresh_once().await.unwrap();
    c.handle_action(UiAction::SubmitCapture).await;
    assert_no_input(&shell).await;
}

async fn send_reply(controller: &mut AlanIosController, shell: &Shell, pid: u64) -> InputMode {
    let agent_path = format!("/agent/{pid}");
    controller
        .handle_action(UiAction::OpenWorkstream(agent_path.clone()))
        .await;
    controller
        .handle_action(UiAction::UpdateGuidanceDraft {
            agent_path: agent_path.clone(),
            draft: "sample detail reply".to_string(),
        })
        .await;
    controller
        .handle_action(UiAction::SteerWorkstream { agent_path })
        .await;
    let payload = shell.cat(&format!("/agent/{pid}/io/input")).await.unwrap();
    let record = UserInputRecord::decode_payload(&payload).unwrap().unwrap();
    assert_eq!(record.body, "sample detail reply");
    record.mode
}

#[tokio::test]
async fn running_process_between_turns_gets_follow_up() {
    let (mut controller, shell) = attached().await;
    assert_eq!(
        shell.cat("/agent/100/machine/status").await.unwrap(),
        b"running"
    );
    assert_eq!(
        send_reply(&mut controller, &shell, 100).await,
        InputMode::FollowUp
    );
    assert_eq!(
        controller.snapshot().workstreams[0].activity,
        WorkstreamActivity::Idle
    );
}

#[tokio::test]
async fn reply_after_completion_rechecks_the_previously_running_turn() {
    let (mut controller, shell) = attached().await;
    assert_eq!(
        controller.snapshot().workstreams[1].activity,
        WorkstreamActivity::Running
    );
    publish(&shell, 200, UiActivitySnapshot::idle()).await;
    assert_eq!(
        send_reply(&mut controller, &shell, 200).await,
        InputMode::FollowUp
    );
}

#[tokio::test]
async fn paused_turn_keeps_its_pending_approval_and_does_not_steer() {
    let (mut controller, shell) = attached().await;
    publish(&shell, 200, UiActivitySnapshot::paused(None)).await;
    let snapshot = controller.poll_refresh_once().await.unwrap();
    assert_eq!(snapshot.workstreams[1].activity, WorkstreamActivity::Paused);
    assert_eq!(snapshot.workstreams[1].pending_yield_count, 1);
    assert_eq!(
        send_reply(&mut controller, &shell, 200).await,
        InputMode::FollowUp
    );
}

#[tokio::test]
async fn unsupported_activity_snapshot_never_enables_steering() {
    let (mut controller, shell) = attached().await;
    publish(
        &shell,
        200,
        UiActivitySnapshot {
            version: 0,
            ..UiActivitySnapshot::running(1)
        },
    )
    .await;
    let snapshot = controller.poll_refresh_once().await.unwrap();
    assert_eq!(
        snapshot.workstreams[1].activity,
        WorkstreamActivity::Unknown
    );
    assert_eq!(
        send_reply(&mut controller, &shell, 200).await,
        InputMode::FollowUp
    );
}

#[test]
fn process_status_or_invalid_turn_documents_never_enable_steering() {
    for raw in [
        "running\n",
        r#"{"state":"running"}"#,
        r#"{"version":1,"state":"stopped"}"#,
        r#"{"version":1,"state":"completed"}"#,
        r#"{"version":1,"state":"running""#,
    ] {
        assert_eq!(
            WorkstreamActivity::parse(raw.as_bytes()),
            WorkstreamActivity::Unknown
        );
    }
}

#[tokio::test]
async fn preserve_detail_draft_while_root_is_absent_during_handoff() {
    let (mut c, fixture) = paired().await;
    let shell = fixture.shell();
    c.connect_or_reattach().await.unwrap();
    let path = "/agent/100".to_owned();
    c.handle_action(UiAction::OpenWorkstream(path.clone()))
        .await;
    c.handle_action(UiAction::UpdateGuidanceDraft {
        agent_path: path.clone(),
        draft: "do not lose this".into(),
    })
    .await;

    // The supervisor unbinds the old process before publishing its replacement.
    shell.write(ROOT_PID, b"---").await.unwrap();
    for suffix in [
        "/machine/ui/activity",
        "/machine/ui",
        "/machine/status",
        "/machine/ctl",
        "/machine",
        "/io/input",
        "/io/output",
        "/io",
        "/requests",
        "",
    ] {
        let fid = Fid::fresh();
        let names = format!("agent/100{suffix}")
            .split('/')
            .map(str::to_owned)
            .collect::<Vec<_>>();
        fixture.fs.walk(Fid::ROOT, fid, &names).await.unwrap();
        fixture.fs.remove(fid).await.unwrap();
    }
    c.poll_refresh_once().await.unwrap();
    assert_eq!(
        c.ui_state().guidance_drafts.get(&path).map(String::as_str),
        Some("do not lose this")
    );
    shell.write(ROOT_PID, b"200").await.unwrap();
    c.poll_refresh_once().await.unwrap();
    let blocked = c.handle_action(UiAction::SubmitCapture).await;
    assert_eq!(blocked.capture_draft, "do not lose this");
    assert!(blocked.selected_capture_agent.is_none());
    assert!(shell.cat("/agent/200/io/input").await.unwrap().is_empty());
}

#[tokio::test]
async fn external_progress_follows_the_active_delegation_only() {
    let (mut client, shell) = attached().await;
    shell.write("/agent/200/machine/ui/activity",br#"{"version":1,"state":"idle","external_progress":{"text":"Tests passed","revision":42}}"#).await.unwrap();
    for (grant, expected) in [
        ("active 42", Some("Tests passed")),
        ("held 43", None),
        ("active 44", None),
        ("none", None),
    ] {
        shell
            .write("/agent/200/machine/delegation", grant.as_bytes())
            .await
            .unwrap();
        let snapshot = client.poll_refresh_once().await.unwrap();
        assert_eq!(
            snapshot.workstreams[1].external_progress.as_deref(),
            expected
        );
    }
}

#[path = "machine_tests.rs"]
mod machines;
