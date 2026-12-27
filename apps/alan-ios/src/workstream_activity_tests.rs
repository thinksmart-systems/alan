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

async fn attached() -> (AlanIosController, Shell) {
    let fixture = InMemoryRemoteFixture::new("activity-host").await;
    let shell = fixture.shell();
    let mut controller = AlanIosController::new(
        Arc::new(HostStubPlatform::default()),
        fixture,
        "Phone",
        None,
    );
    controller.set_paired_host(paired_host_for("activity-host"));
    controller.connect_or_reattach().await.unwrap();
    (controller, shell)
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
