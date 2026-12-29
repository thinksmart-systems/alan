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
    assert!(statuses(&c)[0].label().contains("Set up a model"));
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
            .all(|status| status.label().contains("unavailable"))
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

#[tokio::test]
async fn two_taps_send_one_draft_once_without_losing_the_next_edit() {
    let (mut c, shell) = fixture().await;
    let edit = |draft: &str| UiAction::UpdateGuidanceDraft {
        agent_path: AGENT.into(),
        draft: draft.into(),
    };
    let tap = UiAction::SteerWorkstream {
        agent_path: AGENT.into(),
    };
    c.handle_action(UiAction::OpenWorkstream(AGENT.into()))
        .await;
    c.handle_action(edit("测试")).await;
    c.handle_action(tap.clone()).await;
    let input = shell.cat("/agent/100/io/input").await.unwrap();
    c.handle_action(tap).await;
    assert_eq!(statuses(&c).len(), 1);
    assert_eq!(shell.cat("/agent/100/io/input").await.unwrap(), input);
    c.handle_action(edit("another")).await;
    assert_eq!(c.ui_state().guidance_drafts[AGENT], "another");
    assert_eq!(statuses(&c).len(), 1);
}

#[tokio::test]
async fn offline_capture_keeps_the_draft_but_forgetting_a_host_clears_it() {
    let (mut c, shell) = fixture().await;
    c.set_capture_draft("private capture");
    c.handle_action(UiAction::UpdateGuidanceDraft {
        agent_path: AGENT.into(),
        draft: "private reply".into(),
    })
    .await;
    c.handle_lifecycle(AppLifecycleEvent::DidEnterBackground)
        .await
        .unwrap();
    let offline = c.handle_action(UiAction::SubmitCapture).await;
    assert_eq!(offline.capture_draft, "private capture");
    assert!(offline.status_banner.unwrap().contains("Not sent"));
    c.handle_lifecycle(AppLifecycleEvent::WillEnterForeground)
        .await
        .unwrap();
    assert!(shell.cat("/agent/100/io/input").await.unwrap().is_empty());
    let forgotten = c.handle_action(UiAction::DisconnectHost).await;
    assert!(forgotten.capture_draft.is_empty());
    assert!(forgotten.guidance_drafts.is_empty());
    assert!(forgotten.selected_capture_agent.is_none());
}

// Let the real Shell commit the record, then lose only the acknowledgement.
// The second attachment sees the same input log and a newly arrived receipt.
struct LostAck {
    host: TestConnector,
    commits: Arc<AtomicUsize>,
}

#[async_trait]
impl RemoteNamespaceConnector for LostAck {
    async fn pair(
        &self,
        _: [u8; 32],
        _: &PairingToken,
        _: MobilePairRequest,
    ) -> Result<PairedHost> {
        anyhow::bail!("already paired")
    }
    async fn provision_wake_secret(&self, _: &str, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn attach(
        &self,
        seed: [u8; 32],
        host: &PairedHost,
        lease: Option<&str>,
    ) -> Result<RemoteAttachment> {
        use alan_ap::{
            ImportedFileServer, Request, read_tagged_request_frame, write_tagged_response_frame,
        };
        use tokio::io::{BufReader, duplex, split};
        let mut session = self.host.attach(seed, host, lease).await?;
        let commits = self.commits.clone();
        let transport = InProcessTransport::new(self.host.fs.clone());
        let (client, server) = duplex(8192);
        let (read, mut write) = split(server);
        let mut read = BufReader::new(read);
        tokio::spawn(async move {
            let mut sending = None;
            while let Ok(Some((tag, req))) = read_tagged_request_frame(&mut read).await {
                if let Request::Write { fid, .. } = &req {
                    sending = Some(*fid);
                }
                let committed = matches!(&req, Request::Clunk{fid} if Some(*fid)==sending);
                let response = transport.call(req).await;
                if committed {
                    sending = None;
                    if commits.fetch_add(1, Ordering::SeqCst) == 0 {
                        continue;
                    }
                }
                if write_tagged_response_frame(&mut write, tag, &response)
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });
        let (read, write) = split(client);
        let imported = ImportedFileServer::new(BufReader::new(read), write);
        session.shell = Shell::new(InProcessTransport::new(Arc::new(imported)));
        Ok(session)
    }
}

#[tokio::test(start_paused = true)]
async fn lost_commit_ack_never_replays_and_a_late_receipt_resolves_the_original_input() {
    let fs = build_agent_memfs(false).await;
    let shell = Shell::new(InProcessTransport::new(fs.clone()));
    let commits = Arc::new(AtomicUsize::new(0));
    let mut c = AlanIosController::new(
        Arc::new(HostStubPlatform::default()),
        Arc::new(LostAck {
            host: TestConnector {
                fs,
                disconnects: Arc::default(),
            },
            commits: commits.clone(),
        }),
        "Phone",
        None,
    );
    c.set_paired_host(sample_paired_host());
    c.connect_or_reattach().await.unwrap();
    c.set_capture_draft("once");
    tokio::time::timeout(
        Duration::from_secs(15),
        c.handle_action(UiAction::SubmitCapture),
    )
    .await
    .expect("a missing acknowledgement must not stall the UI queue");
    assert_eq!(commits.load(Ordering::SeqCst), 1);
    let input = shell.cat("/agent/100/io/input").await.unwrap();
    let record = alan_agent_protocol::UserInputRecord::decode_payload(&input)
        .unwrap()
        .unwrap();
    assert_eq!(record.body, "once");
    assert!(statuses(&c)[0].label().contains("unconfirmed"));
    assert!(c.capture_draft().is_empty());
    c.handle_action(UiAction::NetworkChanged).await;
    assert!(c.is_connected());
    assert!(statuses(&c)[0].label().contains("unconfirmed"));
    shell
        .write(
            EVENTS,
            receipt(&record.submission_id, "completed", "").as_bytes(),
        )
        .await
        .unwrap();
    c.poll_refresh_once().await.unwrap();
    assert_eq!(statuses(&c), [MessageStatus::Complete]);
    assert_eq!(commits.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn alternating_routes_and_ten_minutes_suspended_keep_one_stream_and_one_input() {
    use crate::platform_ios::AppLifecycleEvent::{DidEnterBackground, WillEnterForeground};
    use nsh_core::platform::NetworkKind::{Cellular, Wifi};
    let (mut c, shell) = fixture().await;
    let id = c.submit_quick_capture(AGENT, "stream").await.unwrap();
    let original = shell.cat("/agent/100/io/input").await.unwrap();
    let mut stream = String::from("root hello\n");
    let previous = std::cell::Cell::new(Wifi);
    let lease = c.session().lease_id.clone();
    let mut expected = String::new();
    for n in 0..10 {
        let chunk = format!("第{n}行🚉\n");
        stream.push_str(&chunk);
        expected.push_str(&chunk);
        shell
            .write("/agent/100/io/output", stream.as_bytes())
            .await
            .unwrap();
        assert!(crate::network_route_changed(
            &previous,
            if n % 2 == 0 { Cellular } else { Wifi }
        ));
        if n == 5 {
            c.handle_lifecycle(DidEnterBackground).await.unwrap();
            tokio::time::advance(Duration::from_secs(600)).await;
            assert!(!c.foreground_poll_due());
            assert!(!c.network_changed());
            c.handle_lifecycle(WillEnterForeground).await.unwrap();
        } else {
            assert!(c.network_changed());
            let reconnecting = c.ui_state();
            assert!(
                reconnecting
                    .status_banner
                    .as_deref()
                    .unwrap()
                    .contains("Last sync")
            );
            assert_eq!(
                reconnecting
                    .home_feedback()
                    .row_notice(&reconnecting.snapshot.workstreams[0]),
                Some("Last known")
            );
            c.poll_refresh_once().await.unwrap();
        }
        assert_eq!(c.session().lease_id, lease);
        assert_eq!(c.session().stream_offsets[AGENT], stream.len() as u64);
        assert_eq!(c.snapshot().workstreams[0].new_output_delta, chunk);
        assert_eq!(
            c.ui_state().tape_by_agent[AGENT].last(),
            Some(&TapeEntry::Assistant {
                text: expected.clone()
            })
        );
        assert!(c.is_connected());
    }
    shell
        .write(EVENTS, receipt(&id, "completed", "").as_bytes())
        .await
        .unwrap();
    c.poll_refresh_once().await.unwrap();
    assert_eq!(statuses(&c), [MessageStatus::Complete]);
    assert_eq!(shell.cat("/agent/100/io/input").await.unwrap(), original);
    let home = c.ui_state();
    assert_eq!(
        home.home_feedback()
            .row_notice(&home.snapshot.workstreams[0]),
        Some("Completed")
    );
}

#[tokio::test]
async fn a_rejected_input_preserves_the_edit_and_cannot_be_replayed_by_refresh() {
    let (mut c, shell) = fixture().await;
    c.set_capture_draft(":");
    let state = c.handle_action(UiAction::SubmitCapture).await;
    assert!(state.status_banner.unwrap().starts_with("Not sent"));
    assert_eq!(state.capture_draft, ":");
    c.handle_action(UiAction::NetworkChanged).await;
    assert!(shell.cat("/agent/100/io/input").await.unwrap().is_empty());
    c.set_capture_draft("valid");
    c.handle_action(UiAction::SubmitCapture).await;
    let input = shell.cat("/agent/100/io/input").await.unwrap();
    c.handle_action(UiAction::SubmitCapture).await;
    assert_eq!(shell.cat("/agent/100/io/input").await.unwrap(), input);
    assert_eq!(statuses(&c).len(), 1);
}

#[tokio::test(start_paused = true)]
async fn only_pending_recent_sends_request_faster_updates() {
    let (mut c, shell) = fixture().await;
    assert!(!c.awaiting_recent_reply());
    let id = c.submit_quick_capture(AGENT, "fast").await.unwrap();
    assert!(c.awaiting_recent_reply());
    shell
        .write(EVENTS, receipt(&id, "completed", "").as_bytes())
        .await
        .unwrap();
    c.poll_refresh_once().await.unwrap();
    assert!(!c.awaiting_recent_reply());
    c.send_workstream_guidance(AGENT, "slow").await.unwrap();
    assert!(c.awaiting_recent_reply());
    tokio::time::advance(Duration::from_secs(15)).await;
    assert!(!c.awaiting_recent_reply());
    assert_eq!(statuses(&c)[1].label(), "Waiting for a reply…");
}
