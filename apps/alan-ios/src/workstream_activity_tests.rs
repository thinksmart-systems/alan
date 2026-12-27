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

async fn paired() -> (AlanIosController, Shell) {
    let fixture = InMemoryRemoteFixture::new("activity-host").await;
    let shell = fixture.shell();
    let mut controller = AlanIosController::new(
        Arc::new(HostStubPlatform::default()),
        fixture,
        "Phone",
        None,
    );
    controller.set_paired_host(paired_host_for("activity-host"));
    (controller, shell)
}

async fn attached() -> (AlanIosController, Shell) {
    let (mut controller, shell) = paired().await;
    controller.connect_or_reattach().await.unwrap();
    (controller, shell)
}

#[tokio::test]
async fn quick_capture_waits_for_root_identity_instead_of_guessing_from_list_order() {
    let (mut c, shell) = paired().await;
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

async fn send_reply(controller: &mut AlanIosController, shell: &Shell, pid: u64) -> InputMode {
    let agent_path = format!("/agent/{pid}");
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
