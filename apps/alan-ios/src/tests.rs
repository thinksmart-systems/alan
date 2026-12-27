//! Behavior-driven headless tests for `apps/alan-ios` (ADR-0072 M3).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test assertions and fixture setup"
)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use alan_agent_protocol::{InputIntent, InputMode, UserInputRecord};
use alan_ap::reference::MemFs;
use alan_ap::{Fid, FileKind, FileServer, InProcessTransport};
use alan_shell::Shell;
use anyhow::Result;
use async_trait::async_trait;

use crate::ap_model::WorkstreamActivity;
use crate::controller::{AlanIosController, MobileRoute, YieldCommitOutcome};
use crate::platform_ios::{
    AppLifecycleEvent, BiometricDecision, CONTENT_FREE_WAKE_TITLE, HostStubPlatform, WakeKind,
    parse_apns_user_info,
};
use crate::remote_client::{
    MobilePairRequest, PairedHost, PairingToken, PeerRole, RemoteAttachment,
    RemoteNamespaceConnector, TransportState,
};

#[path = "workstream_activity_tests.rs"]
mod workstream_activity;

struct InMemoryRemoteFixture {
    fs: Arc<MemFs>,
    peer_id: String,
    host_label: String,
    lease_id: String,
    entry_pid: u64,
    bootstrap_count: AtomicUsize,
    reattach_count: AtomicUsize,
    suspend_count: Arc<AtomicUsize>,
    recorded_pair_requests: Mutex<Vec<MobilePairRequest>>,
    recorded_reattach_leases: Mutex<Vec<Option<String>>>,
}

impl InMemoryRemoteFixture {
    async fn new(peer_id: &str) -> Arc<Self> {
        let fs = Arc::new(MemFs::writable());
        let tree: &[(u64, u64, &str, FileKind)] = &[
            (0, 10, "mnt", FileKind::Dir),
            (10, 11, "service-manager", FileKind::Dir),
            (11, 12, "units", FileKind::Dir),
            (12, 13, "root-agent", FileKind::Dir),
            (13, 14, "pid", FileKind::File),
            (10, 15, "work", FileKind::Dir),
            (15, 16, "catalog", FileKind::File),
            (0, 20, "agent", FileKind::Dir),
            // Personal root agent (/agent/100)
            (20, 21, "100", FileKind::Dir),
            (21, 22, "machine", FileKind::Dir),
            (22, 23, "status", FileKind::File),
            (22, 46, "ui", FileKind::Dir),
            (46, 47, "activity", FileKind::File),
            (22, 24, "ctl", FileKind::File),
            (21, 25, "io", FileKind::Dir),
            (25, 26, "input", FileKind::File),
            (25, 27, "output", FileKind::File),
            (21, 28, "requests", FileKind::Dir),
            // Project workstream (/agent/200)
            (20, 30, "200", FileKind::Dir),
            (30, 31, "machine", FileKind::Dir),
            (31, 32, "status", FileKind::File),
            (31, 48, "ui", FileKind::Dir),
            (48, 49, "activity", FileKind::File),
            (31, 33, "ctl", FileKind::File),
            (31, 34, "delegation", FileKind::File),
            (30, 35, "io", FileKind::Dir),
            (35, 36, "input", FileKind::File),
            (35, 37, "output", FileKind::File),
            (30, 38, "requests", FileKind::Dir),
            // Pending human-only Host Mount grant Yield (r7) on /agent/200
            (38, 39, "r7", FileKind::Dir),
            (39, 40, "kind", FileKind::File),
            (39, 41, "prompt", FileKind::File),
            (39, 42, "options", FileKind::File),
            (39, 43, "diff", FileKind::File),
            (39, 44, "response", FileKind::File),
            (39, 45, "status", FileKind::File),
        ];
        for &(parent, fid, name, kind) in tree {
            let parent_fid = if parent == 0 {
                Fid::ROOT
            } else {
                Fid::new(parent)
            };
            fs.create(parent_fid, Fid::new(fid), name, kind)
                .await
                .unwrap();
        }
        for &(_, fid, _, _) in tree {
            fs.clunk(Fid::new(fid)).await.unwrap();
        }

        let shell = Shell::new(InProcessTransport::new(
            Arc::clone(&fs) as Arc<dyn FileServer>
        ));
        shell
            .write("/mnt/service-manager/units/root-agent/pid", b"100")
            .await
            .unwrap();
        let catalog = serde_json::json!({
            "version": 1,
            "boot_id": "boot-1",
            "root_pid": 100,
            "project_key": "alan",
            "active": [{
                "root_pid": 100,
                "child_pid": 200,
                "child_run_id": "run-200",
                "running": true,
                "stream_name": "Alan iOS M3",
                "role": "Builder"
            }]
        });
        shell
            .write("/mnt/work/catalog", &serde_json::to_vec(&catalog).unwrap())
            .await
            .unwrap();
        // AgentFS keeps the Process running even between turns.
        for pid in [100, 200] {
            shell
                .write(&format!("/agent/{pid}/machine/status"), b"running")
                .await
                .unwrap();
        }
        workstream_activity::publish(&shell, 100, alan_agent_protocol::UiActivitySnapshot::idle())
            .await;
        workstream_activity::publish(
            &shell,
            200,
            alan_agent_protocol::UiActivitySnapshot::running(1),
        )
        .await;
        shell
            .write("/agent/200/machine/delegation", b"active 42")
            .await
            .unwrap();
        shell
            .write("/agent/200/io/output", b"turn-1: compiled\n")
            .await
            .unwrap();
        shell
            .write("/agent/200/requests/r7/kind", b"host_mount_grant")
            .await
            .unwrap();
        shell
            .write(
                "/agent/200/requests/r7/prompt",
                b"Grant read-write Host Mount for project repo?",
            )
            .await
            .unwrap();
        shell
            .write(
                "/agent/200/requests/r7/options",
                br#"{"title":"Approve Host Mount","human_only":true,"options":["approve","reject"],"details":{"capability":"host_mount:rw"}}"#,
            )
            .await
            .unwrap();
        shell
            .write(
                "/agent/200/requests/r7/diff",
                b"+ mount /mnt/project (read_write)\n",
            )
            .await
            .unwrap();
        shell
            .write("/agent/200/requests/r7/status", b"pending")
            .await
            .unwrap();

        Arc::new(Self {
            fs,
            peer_id: peer_id.to_string(),
            host_label: "Morris Mac Studio".to_string(),
            lease_id: "lease-ios-99".to_string(),
            entry_pid: 100,
            bootstrap_count: AtomicUsize::new(0),
            reattach_count: AtomicUsize::new(0),
            suspend_count: Arc::new(AtomicUsize::new(0)),
            recorded_pair_requests: Mutex::new(Vec::new()),
            recorded_reattach_leases: Mutex::new(Vec::new()),
        })
    }

    fn shell(&self) -> Shell {
        Shell::new(InProcessTransport::new(
            Arc::clone(&self.fs) as Arc<dyn FileServer>
        ))
    }
}

#[async_trait]
impl RemoteNamespaceConnector for InMemoryRemoteFixture {
    async fn provision_wake_secret(
        &self,
        _apns_token: &str,
        _wake_bridge_url: &str,
    ) -> Result<Option<String>> {
        Ok(Some(
            "wk1.fixturenonce123456.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_string(),
        ))
    }

    async fn pair(
        &self,
        _device_key_seed: [u8; 32],
        token: &PairingToken,
        request: MobilePairRequest,
    ) -> Result<PairedHost> {
        self.recorded_pair_requests
            .lock()
            .unwrap()
            .push(request.clone());
        Ok(PairedHost {
            peer_id: token.host_node_id.clone(),
            host_label: self.host_label.clone(),
            relay_url: token.relay_hint.clone(),
            direct_addrs: token.direct_addrs.clone(),
            wake_bridge_url: request.wake_bridge_url,
        })
    }

    async fn attach(
        &self,
        _device_key_seed: [u8; 32],
        host: &PairedHost,
        reattach_lease_id: Option<&str>,
    ) -> Result<RemoteAttachment> {
        anyhow::ensure!(
            host.peer_id == self.peer_id,
            "unexpected host peer_id `{}` (expected `{}`)",
            host.peer_id,
            self.peer_id
        );
        self.recorded_reattach_leases
            .lock()
            .unwrap()
            .push(reattach_lease_id.map(str::to_string));
        if reattach_lease_id.is_some() {
            self.reattach_count.fetch_add(1, Ordering::SeqCst);
        } else {
            self.bootstrap_count.fetch_add(1, Ordering::SeqCst);
        }
        let suspend_counter = Arc::clone(&self.suspend_count);
        Ok(RemoteAttachment::new(
            host.peer_id.clone(),
            self.lease_id.clone(),
            self.entry_pid,
            "relay".to_string(),
            self.shell(),
            Some(Box::new(move || {
                suspend_counter.fetch_add(1, Ordering::SeqCst);
            })),
        ))
    }
}

fn paired_host_for(peer_id: &str) -> PairedHost {
    PairedHost {
        peer_id: peer_id.to_string(),
        host_label: "Morris Mac Studio".to_string(),
        relay_url: None,
        direct_addrs: Vec::new(),
        wake_bridge_url: Some("https://wake.alan.example/v1/wake".to_string()),
    }
}

#[tokio::test]
async fn foreground_return_recovers_lease_and_resumes_offsets_without_replay() {
    let fixture = InMemoryRemoteFixture::new("host-node-1").await;
    let platform = Arc::new(HostStubPlatform::default());
    let mut ctrl = AlanIosController::new(
        platform,
        Arc::clone(&fixture) as Arc<dyn RemoteNamespaceConnector>,
        "Morris iPhone",
        Some("https://wake.alan.example/v1/wake".to_string()),
    );
    ctrl.set_paired_host(paired_host_for("host-node-1"));

    // Initial foreground connect bootstraps lease and reads turn-1 output.
    let snap1 = ctrl.connect_or_reattach().await.unwrap();
    let ws200 = snap1
        .workstreams
        .iter()
        .find(|w| w.agent_path == "/agent/200")
        .unwrap();
    assert_eq!(ws200.new_output_delta, "turn-1: compiled\n");
    assert_eq!(ws200.stream_offset, 17);
    assert_eq!(fixture.bootstrap_count.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.reattach_count.load(Ordering::SeqCst), 0);

    // iOS backgrounds the app: transport suspends cleanly, lease_id and offsets stay intact.
    ctrl.handle_lifecycle(AppLifecycleEvent::DidEnterBackground)
        .await
        .unwrap();
    assert_eq!(fixture.suspend_count.load(Ordering::SeqCst), 1);
    assert_eq!(
        ctrl.session().transport_state,
        TransportState::Suspended {
            lease_id: "lease-ios-99".to_string()
        }
    );

    // While backgrounded, the Mac appends turn-2 output.
    fixture
        .shell()
        .write(
            "/agent/200/io/output",
            b"turn-1: compiled\nturn-2: tests green\n",
        )
        .await
        .unwrap();

    // iOS returns to foreground: reattaches existing lease_id and reads ONLY new bytes.
    ctrl.handle_lifecycle(AppLifecycleEvent::DidBecomeActive)
        .await
        .unwrap();
    assert_eq!(fixture.bootstrap_count.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.reattach_count.load(Ordering::SeqCst), 1);
    assert_eq!(
        fixture.recorded_reattach_leases.lock().unwrap().as_slice(),
        &[None, Some("lease-ios-99".to_string())]
    );

    let ws200_after = ctrl
        .snapshot()
        .workstreams
        .iter()
        .find(|w| w.agent_path == "/agent/200")
        .unwrap();
    assert_eq!(ws200_after.new_output_delta, "turn-2: tests green\n");
    assert!(!ws200_after.new_output_delta.contains("turn-1"));
}

#[tokio::test]
async fn faceid_cancellation_sends_zero_writes_and_keeps_yield_pending() {
    let fixture = InMemoryRemoteFixture::new("host-node-2").await;
    let platform = Arc::new(HostStubPlatform::default());
    platform.set_biometric_decision(BiometricDecision::Cancelled);

    let mut ctrl = AlanIosController::new(
        Arc::clone(&platform) as Arc<dyn crate::platform_ios::PlatformIos>,
        Arc::clone(&fixture) as Arc<dyn RemoteNamespaceConnector>,
        "Morris iPhone",
        None,
    );
    ctrl.set_paired_host(paired_host_for("host-node-2"));
    ctrl.connect_or_reattach().await.unwrap();

    // Tapping Approve triggers FaceID; cancelling MUST send zero writes and keep Yield pending.
    let outcome = ctrl
        .submit_yield_decision("/agent/200", "r7", "approve")
        .await
        .unwrap();
    assert_eq!(
        outcome,
        YieldCommitOutcome::BlockedByBiometric {
            request_id: "r7".to_string(),
            reason: "cancelled".to_string(),
        }
    );
    assert_eq!(platform.recorded_biometric_prompts().len(), 1);
    let written = fixture
        .shell()
        .cat("/agent/200/requests/r7/response")
        .await
        .unwrap();
    assert!(
        written.is_empty(),
        "cancelled biometrics must never write requests/<id>/response"
    );

    // Confirming FaceID commits exact owner JSON over aP.
    platform.set_biometric_decision(BiometricDecision::Confirmed {
        attestation_id: "faceid-ok-1".to_string(),
    });
    let confirmed = ctrl
        .submit_yield_decision("/agent/200", "r7", "approve")
        .await
        .unwrap();
    assert_eq!(
        confirmed,
        YieldCommitOutcome::Committed {
            request_id: "r7".to_string(),
            answer: "approve".to_string(),
        }
    );
    let response_bytes = fixture
        .shell()
        .cat("/agent/200/requests/r7/response")
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8(response_bytes).unwrap(),
        r#"{"choice":"approve"}"#
    );
}

#[tokio::test]
async fn apns_wake_deep_link_routes_to_yield_card_and_loads_diff_over_ap() {
    let fixture = InMemoryRemoteFixture::new("host-node-3").await;
    let platform = Arc::new(HostStubPlatform::default());
    let mut ctrl = AlanIosController::new(
        platform,
        Arc::clone(&fixture) as Arc<dyn RemoteNamespaceConnector>,
        "Morris iPhone",
        None,
    );
    ctrl.set_paired_host(paired_host_for("host-node-3"));
    ctrl.set_route(MobileRoute::Home);

    // Content-free APNs userInfo matching M3 Section 1 wire contract.
    let apns_payload = serde_json::json!({
        "aps": {
            "alert": { "title": CONTENT_FREE_WAKE_TITLE },
            "sound": "default",
            "interruption-level": "time-sensitive",
            "mutable-content": 0
        },
        "alan": {
            "version": 1,
            "kind": "yield",
            "peer_id": "host-node-3",
            "request_id": "r7"
        }
    })
    .to_string();

    let link = ctrl.handle_wake_notification(&apns_payload).await.unwrap();
    assert_eq!(link.kind, WakeKind::Yield);
    assert_eq!(link.peer_id, "host-node-3");
    assert_eq!(link.request_id, "r7");
    assert_eq!(
        ctrl.route(),
        &MobileRoute::WorkstreamDetail {
            agent_path: "/agent/200".to_string()
        }
    );
    assert_eq!(ctrl.focused_yield_id(), Some("r7"));

    let card = ctrl
        .focused_yield()
        .expect("focused Yield card loaded over aP");
    assert_eq!(card.title, "Approve Host Mount");
    assert!(card.requires_biometric);
    assert_eq!(
        card.diff_preview.as_deref(),
        Some("+ mount /mnt/project (read_write)\n")
    );

    // Reject non-content-free APNs title to uphold zero-plaintext wake invariant.
    let bad_payload = serde_json::json!({
        "aps": { "alert": { "title": "Leaked repo diff" } },
        "alan": { "version": 1, "kind": "yield", "peer_id": "host-node-3", "request_id": "r7" }
    })
    .to_string();
    assert!(parse_apns_user_info(&bad_payload).is_err());
}

#[tokio::test]
async fn workstream_guidance_interrupt_and_takeover_write_owner_contracts() {
    let fixture = InMemoryRemoteFixture::new("host-node-4").await;
    let platform = Arc::new(HostStubPlatform::default());
    let mut ctrl = AlanIosController::new(
        platform,
        Arc::clone(&fixture) as Arc<dyn RemoteNamespaceConnector>,
        "Morris iPhone",
        None,
    );
    ctrl.set_paired_host(paired_host_for("host-node-4"));
    ctrl.connect_or_reattach().await.unwrap();

    let ws200 = ctrl
        .snapshot()
        .workstreams
        .iter()
        .find(|w| w.agent_path == "/agent/200")
        .unwrap();
    assert_eq!(ws200.title, "Alan iOS M3");
    assert_eq!(ws200.activity, WorkstreamActivity::Running);

    // Brief Guidance on running workstream -> InputMode::Steer in io/input.
    let sub_id = ctrl
        .send_workstream_guidance("/agent/200", "Focus on unit tests first")
        .await
        .unwrap();
    let input_raw = fixture.shell().cat("/agent/200/io/input").await.unwrap();
    let decoded = UserInputRecord::decode_payload(&input_raw)
        .unwrap()
        .expect("structured UserInputRecord");
    assert_eq!(decoded.submission_id, sub_id);
    assert_eq!(decoded.mode, InputMode::Steer);
    assert_eq!(decoded.intent, InputIntent::Agent);
    assert_eq!(decoded.body, "Focus on unit tests first");

    // Reply on idle Personal workstream (/agent/100) -> InputMode::FollowUp in io/input.
    let followup_id = ctrl
        .send_workstream_guidance("/agent/100", "Start next task")
        .await
        .unwrap();
    let idle_raw = fixture.shell().cat("/agent/100/io/input").await.unwrap();
    let idle_decoded = UserInputRecord::decode_payload(&idle_raw)
        .unwrap()
        .expect("structured UserInputRecord");
    assert_eq!(idle_decoded.submission_id, followup_id);
    assert_eq!(idle_decoded.mode, InputMode::FollowUp);
    assert_eq!(idle_decoded.body, "Start next task");

    // Takeover -> `takeover <rev>` in machine/ctl (matching AgentFS AgentRootView::write).
    ctrl.takeover_workstream("/agent/200").await.unwrap();
    let ctl_takeover = fixture.shell().cat("/agent/200/machine/ctl").await.unwrap();
    assert_eq!(String::from_utf8(ctl_takeover).unwrap(), "takeover 42");

    // Interrupt -> `interrupt` in machine/ctl.
    ctrl.interrupt_workstream("/agent/200").await.unwrap();
    let ctl_interrupt = fixture.shell().cat("/agent/200/machine/ctl").await.unwrap();
    assert_eq!(String::from_utf8(ctl_interrupt).unwrap(), "interrupt");
}

#[tokio::test]
async fn quick_capture_voice_and_text_dispatch_to_authorized_workstream_only() {
    let fixture = InMemoryRemoteFixture::new("host-node-5").await;
    let platform = Arc::new(HostStubPlatform::default());
    platform.set_voice_transcript(Some("Run cargo clippy on alan-ios".to_string()));

    let mut ctrl = AlanIosController::new(
        Arc::clone(&platform) as Arc<dyn crate::platform_ios::PlatformIos>,
        Arc::clone(&fixture) as Arc<dyn RemoteNamespaceConnector>,
        "Morris iPhone",
        None,
    );
    ctrl.set_paired_host(paired_host_for("host-node-5"));
    ctrl.connect_or_reattach().await.unwrap();

    // Voice dictation fills Quick Dispatch draft on Home.
    let transcript = ctrl.dictate_quick_capture().unwrap();
    assert_eq!(transcript.as_deref(), Some("Run cargo clippy on alan-ios"));
    assert_eq!(ctrl.route(), &MobileRoute::Home);
    assert_eq!(ctrl.capture_draft(), "Run cargo clippy on alan-ios");

    // Dispatch into authorized project Workstream (/agent/200) and navigate straight into Detail.
    let draft = ctrl.capture_draft().to_string();
    let sub_id = ctrl
        .submit_quick_capture("/agent/200", &draft)
        .await
        .unwrap();
    assert!(ctrl.capture_draft().is_empty());
    assert_eq!(
        ctrl.route(),
        &MobileRoute::WorkstreamDetail {
            agent_path: "/agent/200".to_string()
        }
    );

    let raw_input = fixture.shell().cat("/agent/200/io/input").await.unwrap();
    let record = UserInputRecord::decode_payload(&raw_input)
        .unwrap()
        .expect("UserInputRecord payload");
    assert_eq!(record.submission_id, sub_id);
    assert_eq!(record.mode, InputMode::FollowUp);
    assert_eq!(record.body, "Run cargo clippy on alan-ios");

    // Unauthorized/non-existent Workstream target is rejected fail-closed.
    assert!(
        ctrl.submit_quick_capture("/agent/999", "Unauthorized target")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn qr_pairing_sends_owner_mobile_fields_and_redacts_secrets_in_debug() {
    let host_key = iroh::SecretKey::from_bytes(&[7u8; 32]);
    let host_node_id = host_key.public().to_string();
    let one_time_secret = "a".repeat(48);
    let raw_qr = format!("alan-pair-v1:{host_node_id}:{one_time_secret}:");

    let fixture = InMemoryRemoteFixture::new(&host_node_id).await;
    let platform = Arc::new(HostStubPlatform::default());
    let apns_hex = "0123456789abcdef".repeat(4); // 64 hex chars
    platform.set_qr_payload(Some(raw_qr));
    platform.set_apns_token(Some(apns_hex.clone()));

    let mut ctrl = AlanIosController::new(
        platform,
        Arc::clone(&fixture) as Arc<dyn RemoteNamespaceConnector>,
        "Morris iPhone",
        Some("https://wake.alan.example/v1/wake".to_string()),
    );

    let paired = ctrl.pair_via_qr().await.unwrap();
    assert_eq!(paired.peer_id, host_node_id);

    let recorded = fixture.recorded_pair_requests.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    let req = &recorded[0];
    assert_eq!(req.role, PeerRole::OwnerMobile);
    assert_eq!(req.apns_token.as_deref(), Some(apns_hex.as_str()));
    let wake_secret = req.wake_secret.as_deref().expect("wake_secret generated");
    assert!(wake_secret.len() >= 32);
    assert_eq!(
        req.wake_bridge_url.as_deref(),
        Some("https://wake.alan.example/v1/wake")
    );

    // Wire JSON matches M3 Section 1 schema (`role: "owner_mobile"`).
    let wire: serde_json::Value = serde_json::to_value(req).unwrap();
    assert_eq!(wire["role"], "owner_mobile");
    assert_eq!(wire["apns_token"], apns_hex);
    assert_eq!(wire["wake_secret"], wake_secret);
    assert_eq!(wire["wake_bridge_url"], "https://wake.alan.example/v1/wake");

    // Secrets are redacted in Debug formatting.
    let debug_str = format!("{req:?}");
    assert!(!debug_str.contains(&one_time_secret));
    assert!(!debug_str.contains(&apns_hex));
    assert!(!debug_str.contains(wake_secret));
}

#[test]
fn persisted_device_key_is_reused_across_reloads_with_0600_permissions() {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("unix time")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("alan-ios-key-test-{unique}"));
    let key_path = dir.join("device_key");

    let first = crate::platform_ios::load_or_create_persisted_device_key(&key_path)
        .expect("create persistent device key");
    let second = crate::platform_ios::load_or_create_persisted_device_key(&key_path)
        .expect("reload persistent device key");
    assert_eq!(
        first, second,
        "paired device key must remain identical across calls and app launches"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&key_path)
            .expect("key metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "persisted device key must be 0600");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn controller_ui_action_dispatch_drives_pairing_yields_and_capture() {
    let host_node_id = iroh::SecretKey::generate().public().to_string();
    let fixture = InMemoryRemoteFixture::new(&host_node_id).await;
    let raw_qr = format!("alan-pair-v1:{host_node_id}:{}:", "b".repeat(48));

    let platform = Arc::new(HostStubPlatform::new([0x33; 32]));
    platform.set_qr_payload(Some(raw_qr));
    platform.set_voice_transcript(Some("Check mobile wake bridge".to_string()));

    let mut controller = AlanIosController::new(platform, fixture, "Morris iPhone", None);

    // Pair + connect via UiAction::PairViaQr populates live MobileUiState.
    let paired_state = controller
        .handle_action(crate::controller::UiAction::PairViaQr)
        .await;
    assert_eq!(paired_state.host_label, "Morris Mac Studio");
    assert_eq!(paired_state.snapshot.yields.len(), 1);
    assert!(!paired_state.snapshot.workstreams.is_empty());

    // Editable draft via UiAction::UpdateCaptureDraft + voice + submit works end-to-end.
    let typed_state = controller
        .handle_action(crate::controller::UiAction::UpdateCaptureDraft(
            "Typed task: ".to_string(),
        ))
        .await;
    assert_eq!(typed_state.capture_draft, "Typed task: ");

    let voice_state = controller
        .handle_action(crate::controller::UiAction::CaptureVoice)
        .await;
    assert_eq!(voice_state.route, MobileRoute::Home);
    assert_eq!(
        voice_state.capture_draft,
        "Typed task:  Check mobile wake bridge"
    );

    let submitted_state = controller
        .handle_action(crate::controller::UiAction::SubmitCapture)
        .await;
    assert!(submitted_state.capture_draft.is_empty());
    assert_eq!(
        submitted_state.route,
        MobileRoute::WorkstreamDetail {
            agent_path: "/agent/100".to_string()
        }
    );
    assert!(
        submitted_state
            .status_banner
            .as_deref()
            .unwrap_or_default()
            .contains("Dispatched")
    );

    // Lifecycle background/foreground and notification tap forward through UiAction.
    let bg_state = controller
        .handle_action(crate::controller::UiAction::Lifecycle(
            AppLifecycleEvent::DidEnterBackground,
        ))
        .await;
    assert!(matches!(
        bg_state.transport_state,
        TransportState::Suspended { .. }
    ));

    let fg_state = controller
        .handle_action(crate::controller::UiAction::Lifecycle(
            AppLifecycleEvent::WillEnterForeground,
        ))
        .await;
    assert!(matches!(
        fg_state.transport_state,
        TransportState::Connected { .. }
    ));
}

#[test]
fn yield_card_exposes_structured_question_options_and_free_text_flag() {
    let structured = crate::ap_model::YieldCard::from_files(
        "/agent/200",
        "q1",
        "input",
        "Pick env",
        r#"{"title":"Pick env","questions":[{"id":"env","prompt":"Env?","kind":"single_select","options":[{"value":"staging","label":"Staging"},{"value":"prod","label":"Prod"}]}]}"#,
        None,
    );
    assert_eq!(structured.quick_answers(), vec!["staging", "prod"]);
    assert!(!structured.accepts_free_text());

    let free_text = crate::ap_model::YieldCard::from_files(
        "/agent/200",
        "q2",
        "input",
        "Enter commit note",
        r#"{"title":"Enter commit note","questions":[{"id":"note","prompt":"Note?","kind":"text"}]}"#,
        None,
    );
    assert!(free_text.quick_answers().is_empty());
    assert!(free_text.answerable_here());
    assert!(free_text.accepts_free_text());

    let unsupported_form = crate::ap_model::YieldCard::from_files(
        "/agent/200",
        "q3",
        "input",
        "Multi-question form",
        r#"{"title":"Setup","questions":[{"id":"a","prompt":"A?","kind":"text"},{"id":"b","prompt":"B?","kind":"text"}]}"#,
        None,
    );
    assert!(!unsupported_form.answerable_here());
    assert!(!unsupported_form.accepts_free_text());
}

#[tokio::test]
async fn missing_ui_activity_preserves_pending_requests_without_claiming_a_running_turn() {
    let fs = Arc::new(MemFs::writable());
    let tree: &[(u64, u64, &str, FileKind)] = &[
        (0, 10, "agent", FileKind::Dir),
        (10, 11, "100", FileKind::Dir),
        (11, 12, "machine", FileKind::Dir),
        (12, 13, "status", FileKind::File),
        (11, 14, "requests", FileKind::Dir),
        (14, 15, "clone", FileKind::File),
        (14, 16, "events", FileKind::File),
        (14, 17, "r_answered", FileKind::Dir),
        (17, 18, "status", FileKind::File),
        (14, 19, "r_closed", FileKind::Dir),
        (19, 20, "status", FileKind::File),
        (14, 21, "r_live", FileKind::Dir),
        (21, 22, "kind", FileKind::File),
        (21, 23, "prompt", FileKind::File),
        (21, 24, "status", FileKind::File),
    ];
    for &(parent, fid, name, kind) in tree {
        let parent_fid = if parent == 0 {
            Fid::ROOT
        } else {
            Fid::new(parent)
        };
        fs.create(parent_fid, Fid::new(fid), name, kind)
            .await
            .expect("create node");
    }
    let shell = Shell::new(InProcessTransport::new(fs));
    for (path, bytes) in [
        ("/agent/100/machine/status", b"running\n".as_slice()),
        ("/agent/100/requests/r_answered/status", b"answered\n"),
        ("/agent/100/requests/r_closed/status", b"closed\n"),
        ("/agent/100/requests/r_live/kind", b"confirmation\n"),
        ("/agent/100/requests/r_live/prompt", b"Approve?\n"),
        ("/agent/100/requests/r_live/status", b"pending\n"),
    ] {
        shell.write(path, bytes).await.expect("write fixture file");
    }

    let client = crate::ap_model::MobileApClient::new(shell);
    let mut offsets = std::collections::HashMap::new();
    let snap = client
        .refresh_snapshot(&mut offsets)
        .await
        .expect("refresh snapshot");
    assert_eq!(snap.workstreams[0].activity, WorkstreamActivity::Unknown);
    assert_eq!(snap.workstreams[0].pending_yield_count, 1);
    let yield_ids: Vec<&str> = snap.yields.iter().map(|y| y.id.as_str()).collect();
    assert_eq!(
        yield_ids,
        vec!["r_live"],
        "control files (clone, events) and answered/closed requests must be excluded"
    );
}

#[tokio::test]
async fn expired_lease_on_foreground_return_recovers_with_fresh_bootstrap() {
    struct ExpiringLeaseConnector {
        inner: Arc<InMemoryRemoteFixture>,
        expired_once: std::sync::atomic::AtomicBool,
    }

    #[async_trait]
    impl RemoteNamespaceConnector for ExpiringLeaseConnector {
        async fn provision_wake_secret(
            &self,
            apns_token: &str,
            wake_bridge_url: &str,
        ) -> Result<Option<String>> {
            self.inner
                .provision_wake_secret(apns_token, wake_bridge_url)
                .await
        }

        async fn pair(
            &self,
            device_key_seed: [u8; 32],
            token: &PairingToken,
            request: MobilePairRequest,
        ) -> Result<PairedHost> {
            self.inner.pair(device_key_seed, token, request).await
        }

        async fn attach(
            &self,
            device_key_seed: [u8; 32],
            host: &PairedHost,
            reattach_lease_id: Option<&str>,
        ) -> Result<RemoteAttachment> {
            if reattach_lease_id.is_some() && !self.expired_once.swap(true, Ordering::SeqCst) {
                anyhow::bail!("lease `lease-expired` not reattachable: NotFound");
            }
            self.inner
                .attach(device_key_seed, host, reattach_lease_id)
                .await
        }
    }

    let host_node_id = iroh::SecretKey::generate().public().to_string();
    let inner = InMemoryRemoteFixture::new(&host_node_id).await;
    let connector = Arc::new(ExpiringLeaseConnector {
        inner: Arc::clone(&inner),
        expired_once: std::sync::atomic::AtomicBool::new(false),
    });
    let platform = Arc::new(HostStubPlatform::new([0x44; 32]));
    let mut controller = AlanIosController::new(platform, connector, "Morris iPhone", None);
    controller.set_paired_host(PairedHost {
        peer_id: host_node_id,
        host_label: "Morris Mac Studio".to_string(),
        relay_url: None,
        direct_addrs: Vec::new(),
        wake_bridge_url: None,
    });

    controller
        .connect_or_reattach()
        .await
        .expect("initial attach");
    controller
        .handle_lifecycle(AppLifecycleEvent::DidEnterBackground)
        .await
        .expect("suspend");
    // Foreground return hits expired lease error, clears stale lease_id, and recovers cleanly.
    controller
        .handle_lifecycle(AppLifecycleEvent::WillEnterForeground)
        .await
        .expect("recover from expired lease");
    assert!(matches!(
        controller.session().transport_state,
        TransportState::Connected { .. }
    ));
    assert_eq!(inner.bootstrap_count.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn bridge_qr_pairing_emits_live_progress_deduplicates_taps_and_supports_disconnect_repair() {
    use crate::controller::UiAction;
    use crate::spawn_controller_bridge;
    use crate::views::MobileUiState;

    struct CountingQrPlatform {
        inner: HostStubPlatform,
        scan_calls: Arc<AtomicUsize>,
        scan_gate: Arc<tokio::sync::Barrier>,
    }

    impl crate::platform_ios::PlatformIos for CountingQrPlatform {
        fn load_or_create_device_key(&self) -> Result<[u8; 32]> {
            self.inner.load_or_create_device_key()
        }
        fn confirm_biometric(
            &self,
            prompt: &crate::platform_ios::BiometricPrompt,
        ) -> Result<BiometricDecision> {
            self.inner.confirm_biometric(prompt)
        }
        fn scan_pairing_qr(&self) -> Result<Option<String>> {
            self.scan_calls.fetch_add(1, Ordering::SeqCst);
            let _ = &self.scan_gate;
            std::thread::sleep(std::time::Duration::from_millis(60));
            self.inner.scan_pairing_qr()
        }
        fn register_apns_token(&self) -> Result<Option<String>> {
            self.inner.register_apns_token()
        }
        fn capture_voice_transcript(&self) -> Result<Option<String>> {
            self.inner.capture_voice_transcript()
        }
        fn open_url(&self, url: &str) -> Result<()> {
            self.inner.open_url(url)
        }
    }

    let host_node_id = iroh::SecretKey::generate().public().to_string();
    let fixture = InMemoryRemoteFixture::new(&host_node_id).await;
    let secret = "0123456789abcdef0123456789abcdef";
    let qr_token = format!("alan-pair-v1:{host_node_id}:{secret}:");

    let stub = HostStubPlatform::new([0x55; 32]);
    stub.set_qr_payload(Some(qr_token));
    let scan_calls = Arc::new(AtomicUsize::new(0));
    let platform = Arc::new(CountingQrPlatform {
        inner: stub,
        scan_calls: Arc::clone(&scan_calls),
        scan_gate: Arc::new(tokio::sync::Barrier::new(1)),
    });

    let controller = AlanIosController::new(platform, fixture, "Morris iPhone Air", None);
    let (state_tx, mut state_rx) = tokio::sync::mpsc::unbounded_channel::<MobileUiState>();
    let dispatch = spawn_controller_bridge(
        controller,
        Arc::new(move |s| {
            let _ = state_tx.send(s);
        }),
    );

    // Initial state is Disconnected.
    let initial = state_rx.recv().await.unwrap();
    assert_eq!(initial.transport_state, TransportState::Disconnected);

    // Rapid duplicate taps must invoke the camera scanner EXACTLY ONCE.
    dispatch(UiAction::PairViaQr);
    dispatch(UiAction::PairViaQr);

    let mut saw_pairing_progress = false;
    let mut saw_connecting_host_progress = false;
    let mut connected = false;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(s)) =
            tokio::time::timeout(std::time::Duration::from_millis(500), state_rx.recv()).await
        {
            if s.transport_state == TransportState::Connecting
                && s.status_banner
                    .as_deref()
                    .unwrap_or_default()
                    .contains("Pairing")
            {
                saw_pairing_progress = true;
            }
            if s.transport_state == TransportState::Connecting && !s.host_label.is_empty() {
                saw_connecting_host_progress = true;
            }
            if matches!(s.transport_state, TransportState::Connected { .. })
                && !s.snapshot.workstreams.is_empty()
            {
                connected = true;
                break;
            }
        }
    }
    assert_eq!(
        scan_calls.load(Ordering::SeqCst),
        1,
        "duplicate PairViaQr taps while scanning must be ignored"
    );
    assert!(
        saw_pairing_progress,
        "must emit immediate Connecting('Pairing...') before pair completes"
    );
    assert!(
        saw_connecting_host_progress,
        "must emit intermediate Connecting('<host>') after pair and before attach completes"
    );
    assert!(
        connected,
        "must reach Connected with loaded workstreams without relaunch"
    );

    // Disconnect and immediately re-pair on the SAME live bridge without restarting the app.
    dispatch(UiAction::DisconnectHost);
    let disconnected = tokio::time::timeout(std::time::Duration::from_secs(2), state_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(disconnected.transport_state, TransportState::Disconnected);
    assert!(disconnected.host_label.is_empty());

    dispatch(UiAction::PairViaQr);
    let mut reconnected = false;
    let deadline2 = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline2 {
        if let Ok(Some(s)) =
            tokio::time::timeout(std::time::Duration::from_millis(500), state_rx.recv()).await
            && matches!(s.transport_state, TransportState::Connected { .. })
            && !s.snapshot.workstreams.is_empty()
        {
            reconnected = true;
            break;
        }
    }
    assert!(
        reconnected,
        "re-pairing immediately after Disconnect must reach Connected without relaunch"
    );
    assert_eq!(scan_calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn bridge_attach_failure_preserves_host_and_reconnect_recovers_cleanly() {
    use crate::controller::UiAction;
    use crate::spawn_controller_bridge;
    use crate::views::MobileUiState;

    struct FlakyAttachConnector {
        inner: Arc<InMemoryRemoteFixture>,
        fail_first_attach: std::sync::atomic::AtomicBool,
    }

    #[async_trait]
    impl RemoteNamespaceConnector for FlakyAttachConnector {
        async fn provision_wake_secret(&self, a: &str, b: &str) -> Result<Option<String>> {
            self.inner.provision_wake_secret(a, b).await
        }
        async fn pair(
            &self,
            key: [u8; 32],
            token: &PairingToken,
            req: MobilePairRequest,
        ) -> Result<PairedHost> {
            self.inner.pair(key, token, req).await
        }
        async fn attach(
            &self,
            key: [u8; 32],
            host: &PairedHost,
            lease: Option<&str>,
        ) -> Result<RemoteAttachment> {
            if self.fail_first_attach.swap(false, Ordering::SeqCst) {
                anyhow::bail!("connecting to host timed out after 30s");
            }
            self.inner.attach(key, host, lease).await
        }
    }

    let host_node_id = iroh::SecretKey::generate().public().to_string();
    let inner = InMemoryRemoteFixture::new(&host_node_id).await;
    let connector = Arc::new(FlakyAttachConnector {
        inner,
        fail_first_attach: std::sync::atomic::AtomicBool::new(true),
    });
    let platform = Arc::new(HostStubPlatform::new([0x66; 32]));
    let controller = AlanIosController::new(platform, connector, "Morris iPhone Air", None);
    let (state_tx, mut state_rx) = tokio::sync::mpsc::unbounded_channel::<MobileUiState>();
    let dispatch = spawn_controller_bridge(
        controller,
        Arc::new(move |s| {
            let _ = state_tx.send(s);
        }),
    );
    let _ = state_rx.recv().await.unwrap();

    let token = format!("alan-pair-v1:{host_node_id}:0123456789abcdef0123456789abcdef:");
    dispatch(UiAction::PairWithToken(token));

    // Must land in Offline while PRESERVING paired host_label so user can tap Reconnect.
    let mut offline_with_host = false;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(s)) =
            tokio::time::timeout(std::time::Duration::from_millis(500), state_rx.recv()).await
            && matches!(s.transport_state, TransportState::Offline { .. })
            && !s.host_label.is_empty()
        {
            offline_with_host = true;
            break;
        }
    }
    assert!(
        offline_with_host,
        "initial attach failure must keep paired host_label in Offline state"
    );

    // Tapping Reconnect (UiAction::Refresh) emits Connecting -> Connected cleanly.
    dispatch(UiAction::Refresh);
    let mut saw_reconnecting = false;
    let mut recovered = false;
    let deadline2 = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline2 {
        if let Ok(Some(s)) =
            tokio::time::timeout(std::time::Duration::from_millis(500), state_rx.recv()).await
        {
            if s.transport_state == TransportState::Connecting {
                saw_reconnecting = true;
            }
            if matches!(s.transport_state, TransportState::Connected { .. })
                && !s.snapshot.workstreams.is_empty()
            {
                recovered = true;
                break;
            }
        }
    }
    assert!(saw_reconnecting, "Reconnect must emit immediate Connecting");
    assert!(recovered, "Reconnect must reach Connected without deleting");

    // Failed re-pair attempt while already Connected must keep the existing live connection intact.
    let bad_token = format!("alan-pair-v1:{host_node_id}:not-a-valid-secret");
    dispatch(UiAction::PairWithToken(bad_token));
    let mut kept_connected = false;
    let deadline3 = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline3 {
        if let Ok(Some(s)) =
            tokio::time::timeout(std::time::Duration::from_millis(500), state_rx.recv()).await
            && matches!(s.transport_state, TransportState::Connected { .. })
            && s.status_banner.is_some()
        {
            kept_connected = true;
            break;
        }
    }
    assert!(
        kept_connected,
        "failed re-pair while already Connected must restore Connected transport_state and keep live session"
    );
}

#[tokio::test]
async fn bridge_disconnect_preempts_stalled_connect_immediately() {
    use crate::controller::UiAction;
    use crate::spawn_controller_bridge;
    use crate::views::MobileUiState;

    struct StalledAttachConnector;

    #[async_trait]
    impl RemoteNamespaceConnector for StalledAttachConnector {
        async fn provision_wake_secret(&self, _: &str, _: &str) -> Result<Option<String>> {
            Ok(None)
        }
        async fn pair(
            &self,
            _: [u8; 32],
            _: &PairingToken,
            _: MobilePairRequest,
        ) -> Result<PairedHost> {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            anyhow::bail!("unreachable")
        }
        async fn attach(
            &self,
            _: [u8; 32],
            _: &PairedHost,
            _: Option<&str>,
        ) -> Result<RemoteAttachment> {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            anyhow::bail!("unreachable")
        }
    }

    let host_node_id = iroh::SecretKey::generate().public().to_string();
    let platform = Arc::new(HostStubPlatform::new([0x77; 32]));
    let mut controller = AlanIosController::new(
        platform,
        Arc::new(StalledAttachConnector),
        "Morris iPhone Air",
        None,
    );
    controller.set_paired_host(PairedHost {
        peer_id: host_node_id,
        host_label: "officelab".to_string(),
        relay_url: None,
        direct_addrs: Vec::new(),
        wake_bridge_url: None,
    });

    let (state_tx, mut state_rx) = tokio::sync::mpsc::unbounded_channel::<MobileUiState>();
    let dispatch = spawn_controller_bridge(
        controller,
        Arc::new(move |s| {
            let _ = state_tx.send(s);
        }),
    );
    let _ = state_rx.recv().await.unwrap();

    // Start a stalled 60s connect attempt, wait for Connecting state, then immediately Disconnect.
    dispatch(UiAction::Refresh);
    let connecting = tokio::time::timeout(std::time::Duration::from_secs(2), state_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(connecting.transport_state, TransportState::Connecting);

    let start = tokio::time::Instant::now();
    dispatch(UiAction::DisconnectHost);
    let disconnected = tokio::time::timeout(std::time::Duration::from_secs(1), state_rx.recv())
        .await
        .expect("DisconnectHost must preempt stalled 60s connect within 1s")
        .unwrap();
    assert_eq!(disconnected.transport_state, TransportState::Disconnected);
    assert!(disconnected.host_label.is_empty());
    assert!(
        start.elapsed() < std::time::Duration::from_millis(500),
        "DisconnectHost took {:?}, expected instantaneous preemption",
        start.elapsed()
    );
}

#[tokio::test]
async fn connect_or_reattach_rolls_back_to_offline_when_initial_refresh_fails() {
    use crate::should_auto_dismiss_host_settings;

    struct BrokenRefreshConnector {
        suspend_count: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl RemoteNamespaceConnector for BrokenRefreshConnector {
        async fn provision_wake_secret(&self, _: &str, _: &str) -> Result<Option<String>> {
            Ok(None)
        }
        async fn pair(
            &self,
            _: [u8; 32],
            _: &PairingToken,
            _: MobilePairRequest,
        ) -> Result<PairedHost> {
            anyhow::bail!("unused")
        }
        async fn attach(
            &self,
            _: [u8; 32],
            host: &PairedHost,
            _: Option<&str>,
        ) -> Result<RemoteAttachment> {
            // Empty MemFs lacks `/agent`, so `refresh_once()` fails immediately after attach.
            let empty_fs = Arc::new(MemFs::writable());
            let shell = Shell::new(InProcessTransport::new(empty_fs as Arc<dyn FileServer>));
            let suspends = Arc::clone(&self.suspend_count);
            Ok(RemoteAttachment::new(
                host.peer_id.clone(),
                "lease-broken".to_string(),
                100,
                "direct-quic".to_string(),
                shell,
                Some(Box::new(move || {
                    suspends.fetch_add(1, Ordering::SeqCst);
                })),
            ))
        }
    }

    let host_node_id = iroh::SecretKey::generate().public().to_string();
    let suspend_count = Arc::new(AtomicUsize::new(0));
    let connector = Arc::new(BrokenRefreshConnector {
        suspend_count: Arc::clone(&suspend_count),
    });
    let platform = Arc::new(HostStubPlatform::new([0x88; 32]));
    let mut controller = AlanIosController::new(platform, connector, "Morris iPhone Air", None);
    controller.set_paired_host(PairedHost {
        peer_id: host_node_id,
        host_label: "officelab".to_string(),
        relay_url: None,
        direct_addrs: Vec::new(),
        wake_bridge_url: None,
    });
    controller.begin_pairing("Paired with officelab. Connecting…");

    let err = controller.connect_or_reattach().await;
    assert!(err.is_err(), "refresh failure must propagate as Err");
    assert!(
        !controller.is_connected(),
        "failed initial refresh must never leave controller Connected"
    );
    assert_eq!(
        suspend_count.load(Ordering::SeqCst),
        1,
        "broken attachment must be suspended and cleared on refresh rollback"
    );
    let ui = controller.ui_state();
    assert!(
        matches!(ui.transport_state, TransportState::Offline { .. }),
        "transport_state must roll back to Offline, got {:?}",
        ui.transport_state
    );
    assert!(
        ui.status_banner
            .as_deref()
            .is_some_and(|b| !b.contains("Connecting…")),
        "status_banner must not remain stuck on Connecting…, got {:?}",
        ui.status_banner
    );
    assert!(!should_auto_dismiss_host_settings(true, &ui, true));
}

#[tokio::test]
async fn failed_repair_while_connected_does_not_auto_dismiss_settings_and_reconnect_timeout_is_humanized()
 {
    use crate::controller::UiAction;
    use crate::views::MobileUiState;
    use crate::{should_auto_dismiss_host_settings, spawn_controller_bridge};

    struct TimeoutAttachConnector;

    #[async_trait]
    impl RemoteNamespaceConnector for TimeoutAttachConnector {
        async fn provision_wake_secret(&self, _: &str, _: &str) -> Result<Option<String>> {
            Ok(None)
        }
        async fn pair(
            &self,
            _: [u8; 32],
            _: &PairingToken,
            _: MobilePairRequest,
        ) -> Result<PairedHost> {
            anyhow::bail!("unused")
        }
        async fn attach(
            &self,
            _: [u8; 32],
            _: &PairedHost,
            _: Option<&str>,
        ) -> Result<RemoteAttachment> {
            anyhow::bail!("connecting to host timed out after 30s")
        }
    }

    // Item 8: `handle_action(UiAction::Refresh)` must preserve humanized timeout copy.
    let host_node_id = iroh::SecretKey::generate().public().to_string();
    let mut offline_ctrl = AlanIosController::new(
        Arc::new(HostStubPlatform::new([0x89; 32])),
        Arc::new(TimeoutAttachConnector),
        "Morris iPhone Air",
        None,
    );
    offline_ctrl.set_paired_host(PairedHost {
        peer_id: host_node_id.clone(),
        host_label: "officelab".to_string(),
        relay_url: None,
        direct_addrs: Vec::new(),
        wake_bridge_url: None,
    });
    let after_refresh = offline_ctrl.handle_action(UiAction::Refresh).await;
    assert!(matches!(
        after_refresh.transport_state,
        TransportState::Offline { .. }
    ));
    let banner = after_refresh.status_banner.as_deref().unwrap_or_default();
    assert!(
        banner.contains("Host did not respond in time")
            && banner.contains("alan host serve --remote"),
        "handle_action(Refresh) must not clobber humanized timeout copy with raw error: {banner}"
    );

    // Item 4: Genuine connect auto-dismisses Settings, but failed re-pair while connected MUST NOT.
    let fixture = InMemoryRemoteFixture::new(&host_node_id).await;
    let platform = Arc::new(HostStubPlatform::new([0x8A; 32]));
    let controller = AlanIosController::new(platform, fixture, "Morris iPhone Air", None);
    let (state_tx, mut state_rx) = tokio::sync::mpsc::unbounded_channel::<MobileUiState>();
    let dispatch = spawn_controller_bridge(
        controller,
        Arc::new(move |s| {
            let _ = state_tx.send(s);
        }),
    );
    let _ = state_rx.recv().await.unwrap();

    let good_token = format!("alan-pair-v1:{host_node_id}:0123456789abcdef0123456789abcdef:");
    dispatch(UiAction::PairWithToken(good_token));

    let mut was_connecting = false;
    let mut auto_dismissed_on_success = false;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(s)) =
            tokio::time::timeout(std::time::Duration::from_millis(500), state_rx.recv()).await
        {
            if should_auto_dismiss_host_settings(was_connecting, &s, true) {
                auto_dismissed_on_success = true;
            }
            let connected = matches!(s.transport_state, TransportState::Connected { .. });
            was_connecting = matches!(s.transport_state, TransportState::Connecting);
            if connected && s.status_banner.is_none() {
                break;
            }
        }
    }
    assert!(
        auto_dismissed_on_success,
        "genuine connect success must auto-dismiss HostSettings"
    );

    // Now scan an invalid token while already Connected and HostSettings is reopened.
    let bad_token = format!("alan-pair-v1:{host_node_id}:not-a-valid-secret");
    dispatch(UiAction::PairWithToken(bad_token));

    let mut saw_restored_connected_with_error = false;
    let mut falsely_dismissed = false;
    let deadline2 = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline2 {
        if let Ok(Some(s)) =
            tokio::time::timeout(std::time::Duration::from_millis(500), state_rx.recv()).await
        {
            if should_auto_dismiss_host_settings(was_connecting, &s, true) {
                falsely_dismissed = true;
            }
            let connected = matches!(s.transport_state, TransportState::Connected { .. });
            was_connecting = matches!(s.transport_state, TransportState::Connecting);
            if connected && s.status_banner.is_some() {
                saw_restored_connected_with_error = true;
                break;
            }
        }
    }
    assert!(saw_restored_connected_with_error);
    assert!(
        !falsely_dismissed,
        "failed re-pair while already Connected must NOT auto-dismiss HostSettings or hide error"
    );
}

#[tokio::test]
async fn bridge_recovers_from_qr_panic_ignores_stale_scan_after_disconnect_and_completes_ota_check()
{
    use crate::controller::UiAction;
    use crate::ota_update::{OtaManifest, UpdateStatus};
    use crate::spawn_controller_bridge;
    use crate::views::MobileUiState;

    struct ScriptedQrPlatform {
        inner: HostStubPlatform,
        attempt: AtomicUsize,
        block_second_rx: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
        second_started_tx: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    }

    impl crate::platform_ios::PlatformIos for ScriptedQrPlatform {
        fn load_or_create_device_key(&self) -> Result<[u8; 32]> {
            self.inner.load_or_create_device_key()
        }
        fn confirm_biometric(
            &self,
            prompt: &crate::platform_ios::BiometricPrompt,
        ) -> Result<BiometricDecision> {
            self.inner.confirm_biometric(prompt)
        }
        fn scan_pairing_qr(&self) -> Result<Option<String>> {
            match self.attempt.fetch_add(1, Ordering::SeqCst) {
                // Attempt 0: simulate native QR thread panic.
                0 => panic!("simulated AVFoundation camera crash"),
                // Attempt 1: block until DisconnectHost completes, then return a stale token.
                1 => {
                    if let Some(tx) = self.second_started_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    if let Some(rx) = self.block_second_rx.lock().unwrap().take() {
                        let _ = rx.recv_timeout(std::time::Duration::from_secs(3));
                    }
                    self.inner.scan_pairing_qr()
                }
                // Attempt 2: normal post-disconnect scan succeeds.
                _ => self.inner.scan_pairing_qr(),
            }
        }
        fn register_apns_token(&self) -> Result<Option<String>> {
            self.inner.register_apns_token()
        }
        fn capture_voice_transcript(&self) -> Result<Option<String>> {
            self.inner.capture_voice_transcript()
        }
        fn open_url(&self, url: &str) -> Result<()> {
            self.inner.open_url(url)
        }
    }

    let host_node_id = iroh::SecretKey::generate().public().to_string();
    let fixture = InMemoryRemoteFixture::new(&host_node_id).await;
    let qr_token = format!("alan-pair-v1:{host_node_id}:0123456789abcdef0123456789abcdef:");
    let stub = HostStubPlatform::new([0x91; 32]);
    stub.set_qr_payload(Some(qr_token));

    let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let platform = Arc::new(ScriptedQrPlatform {
        inner: stub,
        attempt: AtomicUsize::new(0),
        block_second_rx: Mutex::new(Some(release_rx)),
        second_started_tx: Mutex::new(Some(started_tx)),
    });

    let controller = AlanIosController::new(platform, fixture, "Morris iPhone Air", None)
        .with_ota_manifest_url("https://ota.example.test/alan-ios/manifest.plist")
        .with_installed_version("0.2.0");
    let (state_tx, mut state_rx) = tokio::sync::mpsc::unbounded_channel::<MobileUiState>();
    let dispatch = spawn_controller_bridge(
        controller,
        Arc::new(move |s| {
            let _ = state_tx.send(s);
        }),
    );
    let _ = state_rx.recv().await.unwrap();

    // 7(a): Panicking QR scan must emit an error banner and release `pairing_in_flight`.
    dispatch(UiAction::PairViaQr);
    let panic_state = tokio::time::timeout(std::time::Duration::from_secs(2), state_rx.recv())
        .await
        .expect("QR panic must emit failure state instead of jamming pairing_in_flight")
        .unwrap();
    assert!(
        panic_state
            .status_banner
            .as_deref()
            .unwrap_or_default()
            .contains("QR scanner task failed"),
        "expected JoinError banner, got {:?}",
        panic_state.status_banner
    );

    // 7(b): Start attempt 1 (blocked in scanner), disconnect while scanning, then release scan.
    dispatch(UiAction::PairViaQr);
    started_rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("second QR scan started");
    dispatch(UiAction::DisconnectHost);
    let disconnected = tokio::time::timeout(std::time::Duration::from_secs(2), state_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(disconnected.transport_state, TransportState::Disconnected);

    // Release stale scan from before DisconnectHost — it MUST be ignored and NEVER re-pair.
    let _ = release_tx.send(());
    let unexpected =
        tokio::time::timeout(std::time::Duration::from_millis(250), state_rx.recv()).await;
    assert!(
        unexpected.is_err(),
        "stale QR scan completed after DisconnectHost must be ignored, got {unexpected:?}"
    );

    // 7(c): UpdateCheckCompleted queued concurrently with DisconnectHost must NOT be dropped.
    let manifest = OtaManifest {
        bundle_identifier: crate::APP_ID.to_string(),
        bundle_version: "0.2.0".to_string(),
        title: "Alan".to_string(),
        ipa_url: "https://ota.example.test/alan-ios/alan-ios.ipa".to_string(),
    };
    dispatch(UiAction::DisconnectHost);
    dispatch(UiAction::UpdateCheckCompleted(Ok(manifest)));
    let mut saw_up_to_date = false;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(s)) =
            tokio::time::timeout(std::time::Duration::from_millis(300), state_rx.recv()).await
            && matches!(s.update_status, UpdateStatus::UpToDate { .. })
        {
            saw_up_to_date = true;
            break;
        }
    }
    assert!(
        saw_up_to_date,
        "UpdateCheckCompleted must not be dropped when DisconnectHost is pending"
    );

    // Fresh PairViaQr (attempt 2) still pairs and connects cleanly after panic + disconnect.
    dispatch(UiAction::PairViaQr);
    let mut paired = false;
    let deadline2 = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline2 {
        if let Ok(Some(s)) =
            tokio::time::timeout(std::time::Duration::from_millis(500), state_rx.recv()).await
            && matches!(s.transport_state, TransportState::Connected { .. })
            && !s.snapshot.workstreams.is_empty()
        {
            paired = true;
            break;
        }
    }
    assert!(
        paired,
        "fresh PairViaQr must succeed after panic and stale-scan disconnect"
    );
}
