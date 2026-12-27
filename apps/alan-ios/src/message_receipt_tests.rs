//! Exercise the same status projection as Quick Dispatch and the reply composer.
use super::*;
use crate::ap_model::MessageStatus;
use crate::platform_ios::AppLifecycleEvent;
use serde_json::json;

const AGENT: &str = "/agent/100";
const EVENTS: &str = "/agent/100/machine/ui/events";
const MISSING: &str = "No confirmed callable binding; generation input not admitted.";

async fn fixture() -> (AlanIosController, Shell) {
    let fs = build_agent_memfs(false).await;
    let mut controller = AlanIosController::new(
        Arc::new(HostStubPlatform::default()),
        Arc::new(TestConnector {
            fs: fs.clone(),
            disconnects: Arc::default(),
        }),
        "Phone",
        None,
    );
    controller.set_paired_host(sample_paired_host());
    controller.connect_or_reattach().await.unwrap();
    (controller, Shell::new(InProcessTransport::new(fs)))
}

fn statuses(c: &AlanIosController) -> Vec<MessageStatus> {
    c.ui_state().tape_by_agent[AGENT]
        .iter()
        .filter_map(|entry| match entry {
            TapeEntry::User { status, .. } => Some(status.clone()),
            _ => None,
        })
        .collect()
}

fn receipt(id: &str, status: &str, error: &str) -> String {
    format!(
        "{}\n",
        json!({"type":"input_completed","submission_ids":[id],"status":status,"error":error})
    )
}

#[tokio::test]
async fn receipt_survives_reconnect_and_is_not_assigned_to_a_neighboring_message() {
    let (mut c, shell) = fixture().await;
    let mut log = receipt("stale", "failed", MISSING);
    shell.write(EVENTS, log.as_bytes()).await.unwrap();
    c.set_capture_draft("hello");
    c.handle_action(UiAction::SubmitCapture).await;
    let MessageStatus::Waiting { id, .. } = statuses(&c).remove(0) else {
        panic!("must wait for a matching receipt")
    };
    let second = c
        .send_workstream_guidance(AGENT, "follow-up")
        .await
        .unwrap();
    let input_before = shell.cat("/agent/100/io/input").await.unwrap();
    log.push_str(&receipt(&second, "completed", ""));
    log.push_str(&receipt(&id, "failed", MISSING));
    shell
        .write(EVENTS, log.trim_end().as_bytes())
        .await
        .unwrap();
    c.poll_refresh_once().await.unwrap();
    assert!(matches!(
        statuses(&c).as_slice(),
        [MessageStatus::Waiting { .. }, MessageStatus::Complete]
    ));
    c.handle_lifecycle(AppLifecycleEvent::DidEnterBackground)
        .await
        .unwrap();
    shell.write(EVENTS, log.as_bytes()).await.unwrap();
    c.handle_lifecycle(AppLifecycleEvent::WillEnterForeground)
        .await
        .unwrap();
    assert_eq!(
        statuses(&c),
        [MessageStatus::NoModel, MessageStatus::Complete]
    );
    assert!(statuses(&c)[0].label().unwrap().contains("Set up a model"));
    assert_eq!(
        input_before,
        shell.cat("/agent/100/io/input").await.unwrap()
    );
    assert!(c.is_connected());
}

#[tokio::test(start_paused = true)]
async fn delayed_receipt_can_resolve_without_leaking_unrelated_errors() {
    let (mut c, shell) = fixture().await;
    let one = c.submit_quick_capture(AGENT, "a").await.unwrap();
    let two = c.send_workstream_guidance(AGENT, "b").await.unwrap();
    let mut log =
        String::from("{\"type\":\"error\",\"message\":\"private\",\"recoverable\":false}\n");
    shell.write(EVENTS, log.as_bytes()).await.unwrap();
    tokio::time::advance(Duration::from_secs(31)).await;
    c.poll_refresh_once().await.unwrap();
    assert!(
        statuses(&c)
            .iter()
            .all(|status| status.label().unwrap().contains("unavailable"))
    );
    log.push_str(&receipt(&one, "cancelled", ""));
    log.push_str(&receipt(&two, "failed", "private"));
    shell.write(EVENTS, log.as_bytes()).await.unwrap();
    c.poll_refresh_once().await.unwrap();
    assert_eq!(
        statuses(&c),
        [MessageStatus::Cancelled, MessageStatus::Failed]
    );
    assert!(!format!("{:?}", c.ui_state().tape_by_agent).contains("private"));
}
