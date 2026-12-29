//! Two real bridge loops, two independent AgentFS trees, identical labels and PIDs.
use super::*;
use crate::{
    machines::{self, Dispatch},
    views::MobileUiState,
};
use std::{path::PathBuf, time::Duration};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

struct Pair(Arc<InMemoryRemoteFixture>, Arc<InMemoryRemoteFixture>);

#[async_trait]
impl RemoteNamespaceConnector for Pair {
    async fn provision_wake_secret(&self, _: &str, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn pair(
        &self,
        key: [u8; 32],
        token: &PairingToken,
        r: MobilePairRequest,
    ) -> Result<PairedHost> {
        self.0.pair(key, token, r).await
    }
    async fn attach(
        &self,
        key: [u8; 32],
        h: &PairedHost,
        lease: Option<&str>,
    ) -> Result<RemoteAttachment> {
        let f = if h.peer_id == self.0.peer_id {
            &self.0
        } else if h.peer_id == self.1.peer_id {
            &self.1
        } else {
            return std::future::pending().await;
        };
        f.attach(key, h, lease).await
    }
}

struct Phone {
    tx: Dispatch,
    rx: UnboundedReceiver<MobileUiState>,
}
impl Phone {
    fn launch(path: PathBuf, pair: Arc<Pair>) -> Self {
        let (tx, rx) = unbounded_channel();
        let tx = machines::spawn(
            path,
            Arc::new(HostStubPlatform::default()),
            pair,
            move |s| {
                let _ = tx.send(s);
            },
        );
        Self { tx, rx }
    }
    async fn until(&mut self, predicate: impl Fn(&MobileUiState) -> bool) -> MobileUiState {
        tokio::time::timeout(Duration::from_secs(12), async {
            loop {
                let s = self.rx.recv().await.unwrap();
                if predicate(&s) {
                    return s;
                }
            }
        })
        .await
        .unwrap()
    }
}

fn id() -> String {
    iroh::SecretKey::generate().public().to_string()
}
fn path() -> PathBuf {
    std::env::temp_dir()
        .join(format!("alan-ios-test-{}", id()))
        .join("paired_host.json")
}
fn token(peer: &str) -> UiAction {
    UiAction::PairWithToken(format!(
        "alan-pair-v1:{peer}:0123456789abcdef0123456789abcdef:"
    ))
}
fn both(s: &MobileUiState) -> bool {
    s.machines.len() == 2
        && s.machines
            .iter()
            .all(|m| m.status == crate::machines::MachineStatus::Online)
}
fn wake(peer: &str) -> UiAction {
    UiAction::WakeNotification(
        serde_json::json!({"alan":{"version":1,"kind":"yield","peer_id":peer,"request_id":"r7"}})
            .to_string(),
    )
}
async fn pair() -> Arc<Pair> {
    let pair = Arc::new(Pair(
        InMemoryRemoteFixture::new(&id()).await,
        InMemoryRemoteFixture::new(&id()).await,
    ));
    for (f, text) in [(&pair.0, "cloud build"), (&pair.1, "mac test")] {
        let progress = serde_json::json!({"version":1,"state":"idle","external_progress":{"text":text,"revision":42}});
        f.shell()
            .write(
                "/agent/200/machine/ui/activity",
                progress.to_string().as_bytes(),
            )
            .await
            .unwrap();
    }
    pair
}

#[tokio::test]
async fn migration_simultaneous_progress_scoped_writes_wake_and_forget() {
    let hosts = pair().await;
    let path = path();
    let a = &hosts.0.peer_id;
    let b = &hosts.1.peer_id;
    crate::platform_ios::write_private_json(&path, &paired_host_for(a)).unwrap();
    let mut phone = Phone::launch(path.clone(), hosts.clone());
    let initial = phone
        .until(|s| matches!(s.transport_state, TransportState::Connected { .. }))
        .await;
    let old = machines::scoped(&phone.tx, initial.selection);
    old(UiAction::UpdateCaptureDraft("cloud draft".into()));
    let draft = phone.until(|s| s.capture_draft == "cloud draft").await;
    old(UiAction::PairWithToken("bad".into()));
    let failed = phone
        .until(|s| {
            s.pairing_status
                .as_deref()
                .is_some_and(|msg| msg.contains("pairing token"))
        })
        .await;
    assert_eq!(failed.status_banner, draft.status_banner);
    assert_eq!(failed.transport_state, draft.transport_state);
    old(token(b));
    let during = phone.until(|s| s.pairing_in_progress).await;
    assert_eq!(during.host_label, initial.host_label);
    assert_eq!(during.transport_state, initial.transport_state);
    assert_eq!(during.pairing_action_state(), (true, true));
    let s = phone.until(both).await;
    assert!(!s.pairing_in_progress);
    assert_ne!(s.machines[0].label, s.machines[1].label);
    assert!(s.machines[0].progress[0].1.contains("mac test"));
    assert!(s.machines[1].progress[0].1.contains("cloud build"));
    assert!(s.capture_draft.is_empty());
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(
        &serde_json::from_slice::<PairedHost>(&bytes)
            .unwrap()
            .peer_id,
        b
    );
    assert!(
        !String::from_utf8(bytes)
            .unwrap()
            .contains("0123456789abcdef")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let mac = machines::scoped(&phone.tx, s.selection);
    mac(UiAction::UpdateCaptureDraft("Mac only".into()));
    old(UiAction::SubmitCapture);
    old(UiAction::DisconnectHost);
    mac(UiAction::OpenWorkstream("/agent/200".into()));
    phone
        .until(|s| matches!(s.route, MobileRoute::WorkstreamDetail { .. }))
        .await;
    assert!(
        hosts
            .1
            .shell()
            .cat("/agent/100/io/input")
            .await
            .unwrap()
            .is_empty()
    );
    mac(UiAction::SubmitCapture);
    phone
        .until(|s| s.capture_draft.is_empty() && !s.tape_by_agent.is_empty())
        .await;
    let written = hosts.1.shell().cat("/agent/100/io/input").await.unwrap();
    assert_eq!(
        UserInputRecord::decode_payload(&written)
            .unwrap()
            .unwrap()
            .body,
        "Mac only"
    );
    assert!(
        hosts
            .0
            .shell()
            .cat("/agent/100/io/input")
            .await
            .unwrap()
            .is_empty()
    );
    (phone.tx)(None, wake(&id()));
    (phone.tx)(None, wake(a));
    let cloud = phone
        .until(|s| s.focused_yield_id.as_deref() == Some("r7"))
        .await;
    assert_eq!(&cloud.machines[0].peer, a);
    assert_eq!(cloud.capture_draft, "cloud draft");
    let current = machines::scoped(&phone.tx, cloud.selection);
    current(UiAction::SelectMachine(b.clone()));
    phone
        .until(|s| s.machines.first().is_some_and(|m| &m.peer == b))
        .await;
    drop(phone);
    let mut after = Phone::launch(path.clone(), hosts);
    let restored = after.until(both).await;
    assert_eq!(restored.machines[0].peer, s.machines[0].peer);
    (after.tx)(Some(restored.selection), UiAction::DisconnectHost);
    after
        .until(|s| s.machines.is_empty() && !s.host_label.is_empty())
        .await;
    let remaining: PairedHost = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(remaining.peer_id, cloud.machines[0].peer);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[tokio::test]
async fn background_hides_live_rows_foreground_reattaches_both_and_a_stalled_peer_does_not_block() {
    let hosts = pair().await;
    let path = path();
    crate::platform_ios::write_private_json(&path, &paired_host_for(&hosts.0.peer_id)).unwrap();
    let mut phone = Phone::launch(path.clone(), hosts.clone());
    (phone.tx)(Some(1), token(&hosts.1.peer_id));
    phone.until(both).await;
    (phone.tx)(
        None,
        UiAction::Lifecycle(AppLifecycleEvent::DidEnterBackground),
    );
    phone
        .until(|s| {
            s.machines.iter().all(|m| {
                m.status == crate::machines::MachineStatus::Standby && m.progress.is_empty()
            })
        })
        .await;
    (phone.tx)(
        None,
        UiAction::Lifecycle(AppLifecycleEvent::WillEnterForeground),
    );
    let s = phone.until(both).await;
    for f in [&hosts.0, &hosts.1] {
        assert_eq!(f.reattach_count.load(Ordering::SeqCst), 1);
    }
    (phone.tx)(Some(s.selection), token(&id()));
    let stalled = phone.until(|s| s.machines.len() == 3).await;
    (phone.tx)(
        Some(stalled.selection),
        UiAction::SelectMachine(hosts.0.peer_id.clone()),
    );
    phone
        .until(|s| {
            s.machines.len() == 3
                && s.machines[0].peer == hosts.0.peer_id
                && s.machines[0].status == crate::machines::MachineStatus::Online
        })
        .await;
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[tokio::test]
async fn broken_storage_never_replaces_existing_selection_or_overwrites_bad_data() {
    let hosts = pair().await;
    let path = path();
    let dir = path.parent().unwrap();
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(&path, b"incomplete").unwrap();
    let mut locked = Phone::launch(path.clone(), hosts.clone());
    locked
        .until(|s| {
            s.status_banner
                .as_deref()
                .is_some_and(|msg| msg.contains("preserved"))
        })
        .await;
    (locked.tx)(Some(1), token(&hosts.1.peer_id));
    drop(locked);
    assert_eq!(std::fs::read(&path).unwrap(), b"incomplete");
    crate::platform_ios::write_private_json(&path, &paired_host_for(&hosts.0.peer_id)).unwrap();
    let mut phone = Phone::launch(path.clone(), hosts.clone());
    phone
        .until(|s| matches!(s.transport_state, TransportState::Connected { .. }))
        .await;
    // Make the sibling temporary file unwritable, even when tests run as root.
    std::fs::create_dir(path.with_extension(format!("tmp-{}", std::process::id()))).unwrap();
    (phone.tx)(Some(1), token(&hosts.1.peer_id));
    let kept = phone
        .until(|s| {
            s.status_banner
                .as_deref()
                .is_some_and(|msg| msg.contains("Previous selection kept"))
        })
        .await;
    assert!(kept.machines.is_empty());
    assert_eq!(kept.selection, 1);
    assert!(matches!(
        kept.transport_state,
        TransportState::Connected { .. }
    ));
    assert_eq!(
        serde_json::from_slice::<PairedHost>(&std::fs::read(&path).unwrap())
            .unwrap()
            .peer_id,
        hosts.0.peer_id
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn lost_pair_response_requires_a_fresh_code() {
    for reason in [
        "read PairResponse",
        "parse PairResponse",
        "pairing timed out after 30s",
    ] {
        let message = crate::controller::humanize_pairing_error(&anyhow::anyhow!(reason));
        assert!(message.contains("new code"));
        assert!(!message.contains(reason));
    }
}

#[tokio::test]
async fn same_verb_from_an_old_menu_cannot_take_over_a_new_delegation() {
    let fixture = InMemoryRemoteFixture::new(&id()).await;
    let mut controller = AlanIosController::new(
        Arc::new(HostStubPlatform::default()),
        fixture.clone(),
        "Test",
        None,
    );
    controller.set_paired_host(paired_host_for(&fixture.peer_id));
    controller.connect_or_reattach().await.unwrap();
    let ctl = "/agent/200/machine/ctl";
    let before = fixture.shell().cat(ctl).await.unwrap();
    let state = controller
        .handle_action(UiAction::ChangeDelegation {
            agent_path: "/agent/200".into(),
            control: crate::ap_model::DelegationControl {
                action: "takeover",
                revision: 41,
            },
        })
        .await;
    assert_eq!(
        state
            .snapshot
            .workstreams
            .iter()
            .find(|w| w.pid == 200)
            .unwrap()
            .delegation
            .unwrap()
            .revision,
        42
    );
    assert!(state.status_banner.unwrap().contains("Control changed"));
    assert_eq!(fixture.shell().cat(ctl).await.unwrap(), before);
}

#[tokio::test]
async fn control_history_records_past_actions_and_receipts_name_the_workstream() {
    let fixture = InMemoryRemoteFixture::new(&id()).await;
    let mut controller = AlanIosController::new(
        Arc::new(HostStubPlatform::default()),
        fixture.clone(),
        "Test",
        None,
    );
    controller.set_paired_host(paired_host_for(&fixture.peer_id));
    controller.connect_or_reattach().await.unwrap();
    let path = "/agent/200";
    controller.takeover_workstream(path).await.unwrap();
    assert_eq!(
        controller.ui_state().status_banner.as_deref(),
        Some("You took over Alan iOS M3")
    );
    fixture
        .shell()
        .write("/agent/200/machine/delegation", b"held 43")
        .await
        .unwrap();
    controller.refresh().await.unwrap();
    controller.handback_workstream(path).await.unwrap();
    assert_eq!(
        fixture.shell().cat("/agent/200/machine/ctl").await.unwrap(),
        b"handback 43"
    );
    let state = controller.ui_state();
    assert_eq!(
        state.status_banner.as_deref(),
        Some("You handed back Alan iOS M3")
    );
    let receipts: Vec<_> = state.tape_by_agent[path]
        .iter()
        .filter_map(|entry| match entry {
            crate::ap_model::TapeEntry::Steps { id, label, .. }
                if id.starts_with("takeover-") || id.starts_with("handback-") =>
            {
                Some(label.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        receipts,
        ["You took over Alan iOS M3", "You handed back Alan iOS M3"]
    );
}
