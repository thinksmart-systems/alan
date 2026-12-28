//! Regression tests for Wave 1 Alan iOS hardening fixes.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test assertions and fixture setup"
)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use alan_ap::reference::MemFs;
use alan_ap::{Fid, FileKind, FileServer, InProcessTransport};
use alan_shell::Shell;
use anyhow::Result;
use async_trait::async_trait;

use crate::ap_model::{
    MAX_TAPE_BYTES_PER_AGENT, MobileApClient, TapeEntry, append_output_delta_to_tape,
    decode_utf8_stream_chunk, enforce_tape_memory_cap, tape_entry_bytes,
};
use crate::controller::{AlanIosController, UiAction, YieldCommitOutcome};
use crate::ota_update::{OtaManifest, UpdateStatus};
use crate::platform_ios::{BiometricDecision, BiometricPrompt, HostStubPlatform, PlatformIos};
use crate::remote_client::{
    MobilePairRequest, PairedHost, PairingToken, RemoteAttachment, RemoteNamespaceConnector,
    validate_wake_register_url_with_loopback,
};

async fn build_agent_memfs(include_child: bool) -> Arc<MemFs> {
    let fs = Arc::new(MemFs::writable());
    let mut tree: Vec<(u64, u64, &str, FileKind)> = vec![
        (0, 10, "mnt", FileKind::Dir),
        (10, 11, "service-manager", FileKind::Dir),
        (11, 12, "units", FileKind::Dir),
        (12, 13, "root-agent", FileKind::Dir),
        (13, 14, "pid", FileKind::File),
        (0, 20, "agent", FileKind::Dir),
        (20, 21, "100", FileKind::Dir),
        (21, 22, "machine", FileKind::Dir),
        (22, 23, "status", FileKind::File),
        (22, 24, "ui", FileKind::Dir),
        (24, 29, "events", FileKind::File),
        (21, 25, "io", FileKind::Dir),
        (25, 27, "input", FileKind::File),
        (25, 26, "output", FileKind::File),
        (21, 28, "requests", FileKind::Dir),
    ];
    if include_child {
        tree.extend([
            (20, 30, "200", FileKind::Dir),
            (30, 31, "machine", FileKind::Dir),
            (31, 32, "status", FileKind::File),
            (30, 35, "io", FileKind::Dir),
            (35, 36, "output", FileKind::File),
            (30, 38, "requests", FileKind::Dir),
            (38, 39, "r1", FileKind::Dir),
            (39, 40, "kind", FileKind::File),
            (39, 41, "prompt", FileKind::File),
            (39, 42, "options", FileKind::File),
            (39, 43, "response", FileKind::File),
            (39, 44, "status", FileKind::File),
        ]);
    }
    for &(parent, fid, name, kind) in &tree {
        let parent_fid = if parent == 0 {
            Fid::ROOT
        } else {
            Fid::new(parent)
        };
        fs.create(parent_fid, Fid::new(fid), name, kind)
            .await
            .unwrap();
    }
    for &(_, fid, _, _) in &tree {
        fs.clunk(Fid::new(fid)).await.unwrap();
    }

    let shell = Shell::new(InProcessTransport::new(
        Arc::clone(&fs) as Arc<dyn FileServer>
    ));
    shell
        .write("/mnt/service-manager/units/root-agent/pid", b"100")
        .await
        .unwrap();
    shell
        .write("/agent/100/machine/status", br#"{"state":"idle"}"#)
        .await
        .unwrap();
    shell
        .write("/agent/100/io/output", b"root hello\n")
        .await
        .unwrap();
    if include_child {
        shell
            .write("/agent/200/machine/status", br#"{"state":"paused"}"#)
            .await
            .unwrap();
        shell
            .write("/agent/200/io/output", b"child output\n")
            .await
            .unwrap();
        shell
            .write("/agent/200/requests/r1/kind", b"confirmation")
            .await
            .unwrap();
        shell
            .write("/agent/200/requests/r1/prompt", b"Approve release?")
            .await
            .unwrap();
        shell
            .write(
                "/agent/200/requests/r1/options",
                br#"{"title":"Approve release","human_only":true,"options":["approve","reject"]}"#,
            )
            .await
            .unwrap();
        shell
            .write("/agent/200/requests/r1/status", b"pending")
            .await
            .unwrap();
    }
    fs
}

struct TestConnector {
    fs: Arc<MemFs>,
    disconnects: Arc<AtomicUsize>,
}

#[async_trait]
impl RemoteNamespaceConnector for TestConnector {
    async fn pair(
        &self,
        _: [u8; 32],
        _: &PairingToken,
        _: MobilePairRequest,
    ) -> Result<PairedHost> {
        anyhow::bail!("unused in test")
    }

    async fn provision_wake_secret(&self, _: &str, _: &str) -> Result<Option<String>> {
        Ok(None)
    }

    async fn attach(
        &self,
        _: [u8; 32],
        host: &PairedHost,
        _: Option<&str>,
    ) -> Result<RemoteAttachment> {
        let disconnects = Arc::clone(&self.disconnects);
        let shell = Shell::new(InProcessTransport::new(
            Arc::clone(&self.fs) as Arc<dyn FileServer>
        ));
        Ok(RemoteAttachment::new(
            host.peer_id.clone(),
            "lease-test".to_string(),
            100,
            "direct-quic".to_string(),
            shell,
            Some(Box::new(move || {
                disconnects.fetch_add(1, Ordering::SeqCst);
            })),
        ))
    }
}

fn sample_paired_host() -> PairedHost {
    PairedHost {
        peer_id: "peer-1".to_string(),
        host_label: "Test Mac".to_string(),
        relay_url: None,
        direct_addrs: Vec::new(),
        wake_bridge_url: None,
    }
}

#[tokio::test]
async fn remote_attachment_drop_invokes_disconnect_hook_once() {
    let fs = build_agent_memfs(false).await;
    let disconnects = Arc::new(AtomicUsize::new(0));

    // Direct Drop invokes disconnect_hook once.
    {
        let hook_count = Arc::clone(&disconnects);
        let shell = Shell::new(InProcessTransport::new(
            Arc::clone(&fs) as Arc<dyn FileServer>
        ));
        let _attached = RemoteAttachment::new(
            "peer-1".to_string(),
            "lease-1".to_string(),
            100,
            "direct-quic".to_string(),
            shell,
            Some(Box::new(move || {
                hook_count.fetch_add(1, Ordering::SeqCst);
            })),
        );
    }
    assert_eq!(disconnects.load(Ordering::SeqCst), 1);

    // Explicit suspend() consumes the hook so subsequent Drop does NOT double-call.
    {
        let hook_count = Arc::clone(&disconnects);
        let shell = Shell::new(InProcessTransport::new(
            Arc::clone(&fs) as Arc<dyn FileServer>
        ));
        let attached = RemoteAttachment::new(
            "peer-1".to_string(),
            "lease-2".to_string(),
            100,
            "direct-quic".to_string(),
            shell,
            Some(Box::new(move || {
                hook_count.fetch_add(1, Ordering::SeqCst);
            })),
        );
        attached.suspend();
    }
    assert_eq!(disconnects.load(Ordering::SeqCst), 2);

    // Controller DisconnectHost drops self.attachment -> triggers disconnect hook automatically.
    let connector = Arc::new(TestConnector {
        fs,
        disconnects: Arc::clone(&disconnects),
    });
    let mut controller = AlanIosController::new(
        Arc::new(HostStubPlatform::default()),
        connector,
        "Test iPhone",
        None,
    );
    controller.set_paired_host(sample_paired_host());
    controller.connect_or_reattach().await.unwrap();
    assert_eq!(disconnects.load(Ordering::SeqCst), 2);
    let _ = controller.handle_action(UiAction::DisconnectHost).await;
    assert_eq!(disconnects.load(Ordering::SeqCst), 3);
}

#[test]
fn wake_register_url_enforces_https_in_production_and_allows_loopback_only_in_test_mode() {
    // Production mode (allow_loopback_http = false): only https:// without credentials allowed.
    assert_eq!(
        validate_wake_register_url_with_loopback("https://wake.alan.example/v1/wake", false)
            .unwrap(),
        "https://wake.alan.example/v1/register"
    );
    assert_eq!(
        validate_wake_register_url_with_loopback("https://wake.alan.example/", false).unwrap(),
        "https://wake.alan.example/v1/register"
    );
    assert!(
        validate_wake_register_url_with_loopback("http://127.0.0.1:8787/v1/wake", false).is_err()
    );
    assert!(
        validate_wake_register_url_with_loopback("http://localhost:8787/v1/wake", false).is_err()
    );
    assert!(validate_wake_register_url_with_loopback("http://[::1]:8787/v1/wake", false).is_err());
    assert!(
        validate_wake_register_url_with_loopback("http://wake.alan.example/v1/wake", false)
            .is_err()
    );
    assert!(
        validate_wake_register_url_with_loopback(
            "https://user:pass@wake.alan.example/v1/wake",
            false
        )
        .is_err()
    );
    assert!(validate_wake_register_url_with_loopback("   ", false).is_err());

    // Test mode (allow_loopback_http = true): loopback HTTP allowed, non-loopback HTTP & creds still rejected.
    assert_eq!(
        validate_wake_register_url_with_loopback("http://127.0.0.1:8787/v1/wake", true).unwrap(),
        "http://127.0.0.1:8787/v1/register"
    );
    assert_eq!(
        validate_wake_register_url_with_loopback("http://localhost:8787", true).unwrap(),
        "http://localhost:8787/v1/register"
    );
    assert_eq!(
        validate_wake_register_url_with_loopback("http://[::1]:8787/v1/wake", true).unwrap(),
        "http://[::1]:8787/v1/register"
    );
    assert!(
        validate_wake_register_url_with_loopback("http://wake.alan.example/v1/wake", true).is_err()
    );
    assert!(
        validate_wake_register_url_with_loopback("http://user:pass@127.0.0.1:8787/v1/wake", true)
            .is_err()
    );
}

#[tokio::test]
async fn decode_utf8_stream_chunk_and_ap_stream_delta_preserve_split_multibyte_chars() {
    let full = "hello 你好 🎉!";
    let bytes = full.as_bytes();
    // Cut right inside the 3-byte '你' (bytes 6..9 -> cut at 7) and again inside 4-byte '🎉'.
    let (chunk1, consumed1) = decode_utf8_stream_chunk(&bytes[..7]);
    assert_eq!(chunk1, "hello ");
    assert_eq!(consumed1, 6);

    let (chunk2, consumed2) = decode_utf8_stream_chunk(&bytes[consumed1..bytes.len() - 2]);
    assert_eq!(chunk2, "你好 ");
    let offset2 = consumed1 + consumed2;
    assert_eq!(&bytes[..offset2], "hello 你好 ".as_bytes());

    let (chunk3, consumed3) = decode_utf8_stream_chunk(&bytes[offset2..]);
    assert_eq!(chunk3, "🎉!");
    assert_eq!(offset2 + consumed3, bytes.len());
    assert_eq!(format!("{chunk1}{chunk2}{chunk3}"), full);

    // Mid-stream invalid UTF-8 byte is replaced and skipped rather than wedging the offset.
    let mut bad = b"ok".to_vec();
    bad.push(0xFF);
    bad.extend_from_slice(b"done");
    let (decoded, consumed) = decode_utf8_stream_chunk(&bad);
    assert_eq!(decoded, "ok\u{FFFD}done");
    assert_eq!(consumed, bad.len());

    // End-to-end MobileApClient::refresh_snapshot across a split multi-byte UTF-8 write.
    let fs = build_agent_memfs(false).await;
    let shell = Shell::new(InProcessTransport::new(
        Arc::clone(&fs) as Arc<dyn FileServer>
    ));
    let full_stream = "prefix 你🎉\n".as_bytes();
    // Write prefix + first byte of 3-byte '你' (offset 8 of "prefix 你").
    let split_at = "prefix ".len() + 1;
    shell
        .write("/agent/100/io/output", &full_stream[..split_at])
        .await
        .unwrap();

    let client = MobileApClient::new(shell.clone());
    let mut offsets = HashMap::new();
    let snap1 = client.refresh_snapshot(&mut offsets).await.unwrap();
    let ws1 = snap1
        .workstreams
        .iter()
        .find(|w| w.agent_path == "/agent/100")
        .unwrap();
    assert_eq!(ws1.new_output_delta, "prefix ");
    assert_eq!(ws1.stream_offset, "prefix ".len() as u64);
    assert_eq!(
        offsets.get("/agent/100").copied(),
        Some("prefix ".len() as u64)
    );

    // Now write the full buffer so the continuation bytes arrive.
    shell
        .write("/agent/100/io/output", full_stream)
        .await
        .unwrap();
    let snap2 = client.refresh_snapshot(&mut offsets).await.unwrap();
    let ws2 = snap2
        .workstreams
        .iter()
        .find(|w| w.agent_path == "/agent/100")
        .unwrap();
    assert_eq!(ws2.new_output_delta, "你🎉\n");
    assert!(!ws2.new_output_delta.contains('\u{FFFD}'));
    assert_eq!(ws2.stream_offset, full_stream.len() as u64);
}

#[test]
fn tape_memory_cap_evicts_oldest_entries_and_trims_on_utf8_boundary() {
    let mut tape = Vec::new();
    // Push > 300 KiB of multi-byte UTF-8 prose into one agent tape.
    let chunk = "中🎉abc".repeat(1024); // ~10 KiB per chunk
    for _ in 0..35 {
        append_output_delta_to_tape(&mut tape, &chunk);
    }
    let total: usize = tape.iter().map(tape_entry_bytes).sum();
    assert!(
        total <= MAX_TAPE_BYTES_PER_AGENT,
        "retained tape bytes {total} exceeded cap {MAX_TAPE_BYTES_PER_AGENT}"
    );
    assert!(total > MAX_TAPE_BYTES_PER_AGENT - 16);

    // Mixed entries with tight cap: oldest entries evicted first, newest preserved.
    let mut mixed = vec![
        TapeEntry::User {
            status: crate::ap_model::MessageStatus::Complete,
            text: "first prompt".to_string(),
        },
        TapeEntry::Steps {
            id: "s1".to_string(),
            label: "step".to_string(),
            items: vec!["old-step".to_string()],
        },
        TapeEntry::Assistant {
            text: "你好世界tail".to_string(),
        },
    ];
    enforce_tape_memory_cap(&mut mixed, 10);
    assert_eq!(mixed.len(), 1);
    match &mixed[0] {
        TapeEntry::Assistant { text } => {
            assert!(text.len() <= 10);
            assert!(text.ends_with("tail"));
        }
        other => panic!("expected newest Assistant entry retained, got {other:?}"),
    }
}

async fn remove_path(fs: &MemFs, components: &[&str]) {
    let fid = Fid::new(900);
    let owned: Vec<String> = components.iter().map(|s| (*s).to_string()).collect();
    fs.walk(Fid::ROOT, fid, &owned).await.unwrap();
    fs.remove(fid).await.unwrap();
}

#[tokio::test]
async fn closed_workstreams_are_pruned_from_tape_and_stream_offsets() {
    let fs = build_agent_memfs(true).await;
    let connector = Arc::new(TestConnector {
        fs: Arc::clone(&fs),
        disconnects: Arc::new(AtomicUsize::new(0)),
    });
    let mut controller = AlanIosController::new(
        Arc::new(HostStubPlatform::default()),
        connector,
        "Test iPhone",
        None,
    );
    controller.set_paired_host(sample_paired_host());
    controller.connect_or_reattach().await.unwrap();

    assert!(
        controller
            .ui_state()
            .tape_by_agent
            .contains_key("/agent/200")
    );
    assert!(
        controller
            .session()
            .stream_offsets
            .contains_key("/agent/200")
    );

    // Remove /agent/200 tree from the live namespace to simulate a closed workstream.
    for path in [
        &["agent", "200", "requests", "r1", "kind"][..],
        &["agent", "200", "requests", "r1", "prompt"][..],
        &["agent", "200", "requests", "r1", "options"][..],
        &["agent", "200", "requests", "r1", "response"][..],
        &["agent", "200", "requests", "r1", "status"][..],
        &["agent", "200", "requests", "r1"][..],
        &["agent", "200", "requests"][..],
        &["agent", "200", "machine", "status"][..],
        &["agent", "200", "machine"][..],
        &["agent", "200", "io", "output"][..],
        &["agent", "200", "io"][..],
        &["agent", "200"][..],
    ] {
        remove_path(&fs, path).await;
    }

    controller.refresh().await.unwrap();
    assert!(
        !controller
            .ui_state()
            .tape_by_agent
            .contains_key("/agent/200")
    );
    assert!(
        !controller
            .session()
            .stream_offsets
            .contains_key("/agent/200")
    );
    assert!(
        controller
            .ui_state()
            .tape_by_agent
            .contains_key("/agent/100")
    );
    assert!(
        controller
            .session()
            .stream_offsets
            .contains_key("/agent/100")
    );
}

struct BlockingPlatform {
    qr_started: Arc<AtomicBool>,
    qr_release: Mutex<Option<mpsc::Receiver<()>>>,
    bio_started: Arc<AtomicBool>,
    bio_release: Mutex<Option<mpsc::Receiver<()>>>,
}

impl PlatformIos for BlockingPlatform {
    fn load_or_create_device_key(&self) -> Result<[u8; 32]> {
        Ok([0x33; 32])
    }

    fn confirm_biometric(&self, _prompt: &BiometricPrompt) -> Result<BiometricDecision> {
        self.bio_started.store(true, Ordering::SeqCst);
        if let Some(rx) = self.bio_release.lock().unwrap().take() {
            let _ = rx.recv_timeout(Duration::from_secs(5));
        }
        Ok(BiometricDecision::Confirmed {
            attestation_id: "bio-ok".to_string(),
        })
    }

    fn scan_pairing_qr(&self) -> Result<Option<String>> {
        self.qr_started.store(true, Ordering::SeqCst);
        if let Some(rx) = self.qr_release.lock().unwrap().take() {
            let _ = rx.recv_timeout(Duration::from_secs(5));
        }
        Ok(None)
    }

    fn register_apns_token(&self) -> Result<Option<String>> {
        Ok(None)
    }

    fn capture_voice_transcript(&self) -> Result<Option<String>> {
        Ok(None)
    }

    fn open_url(&self, _url: &str) -> Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn biometric_block_keeps_yield_draft_until_confirmed_submission() {
    let fs = build_agent_memfs(true).await;
    let shell = Shell::new(InProcessTransport::new(fs.clone() as Arc<dyn FileServer>));
    let request = "/agent/200/requests/r1";
    let response = format!("{request}/response");
    shell
        .write(&format!("{request}/kind"), b"request_input")
        .await
        .unwrap();
    shell
        .write(
            &format!("{request}/options"),
            br#"{"title":"Enter the release justification before continuing","human_only":true}"#,
        )
        .await
        .unwrap();
    let platform = Arc::new(HostStubPlatform::default());
    let connector = Arc::new(TestConnector {
        fs,
        disconnects: Arc::new(AtomicUsize::new(0)),
    });
    let mut controller = AlanIosController::new(platform.clone(), connector, "Test iPhone", None);
    controller.set_paired_host(sample_paired_host());
    controller.connect_or_reattach().await.unwrap();
    let card = &controller.snapshot().yields[0];
    assert!(card.requires_biometric && card.accepts_free_text());
    let key = (card.agent_path.clone(), card.id.clone());
    let submit = UiAction::ResolveYield {
        review: card.review.clone(),
        agent_path: key.0.clone(),
        request_id: key.1.clone(),
        answer: String::new(),
    };
    let draft = "Release reviewed";
    controller
        .handle_action(UiAction::UpdateYieldDraft {
            agent_path: key.0.clone(),
            request_id: key.1.clone(),
            draft: draft.into(),
        })
        .await;
    for decision in [
        BiometricDecision::Cancelled,
        BiometricDecision::Unavailable("not enrolled".into()),
    ] {
        platform.set_biometric_decision(decision);
        let state = controller.handle_action(submit.clone()).await;
        assert!(shell.cat(&response).await.unwrap().is_empty());
        assert_eq!(
            state.yield_drafts.get(&key).map(String::as_str),
            Some(draft)
        );
    }
    platform.set_biometric_decision(BiometricDecision::Confirmed {
        attestation_id: "confirmed".into(),
    });
    let state = controller.handle_action(submit).await;
    assert_eq!(shell.cat(&response).await.unwrap(), draft.as_bytes());
    assert!(!state.yield_drafts.contains_key(&key));
}

#[test]
fn blocking_qr_and_biometric_calls_run_off_current_thread_tokio_executor() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        let fs = build_agent_memfs(true).await;
        let (qr_tx, qr_rx) = mpsc::channel();
        let (bio_tx, bio_rx) = mpsc::channel();
        let qr_started = Arc::new(AtomicBool::new(false));
        let bio_started = Arc::new(AtomicBool::new(false));

        let platform = Arc::new(BlockingPlatform {
            qr_started: Arc::clone(&qr_started),
            qr_release: Mutex::new(Some(qr_rx)),
            bio_started: Arc::clone(&bio_started),
            bio_release: Mutex::new(Some(bio_rx)),
        });
        let connector = Arc::new(TestConnector {
            fs,
            disconnects: Arc::new(AtomicUsize::new(0)),
        });
        let mut controller = AlanIosController::new(platform, connector, "Test iPhone", None);
        controller.set_paired_host(sample_paired_host());
        controller.connect_or_reattach().await.unwrap();

        // 1. PairViaQr blocks on BlockingPlatform::scan_pairing_qr; a sibling task on this
        //    single-threaded Tokio runtime MUST still make progress and release the blocker.
        let qr_started_bg = Arc::clone(&qr_started);
        let qr_unblocker = tokio::spawn(async move {
            for _ in 0..200 {
                if qr_started_bg.load(Ordering::SeqCst) {
                    qr_tx.send(()).unwrap();
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            false
        });
        let _ = tokio::time::timeout(
            Duration::from_secs(3),
            controller.handle_action(UiAction::PairViaQr),
        )
        .await
        .expect("PairViaQr starved current_thread Tokio executor");
        assert!(qr_unblocker.await.unwrap());

        // 2. submit_yield_decision blocks on BlockingPlatform::confirm_biometric; sibling task
        //    MUST still run and release it cleanly.
        let bio_started_bg = Arc::clone(&bio_started);
        let bio_unblocker = tokio::spawn(async move {
            for _ in 0..200 {
                if bio_started_bg.load(Ordering::SeqCst) {
                    bio_tx.send(()).unwrap();
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            false
        });
        let outcome = tokio::time::timeout(
            Duration::from_secs(3),
            controller.submit_yield_decision("/agent/200", "r1", "approve"),
        )
        .await
        .expect("confirm_biometric starved current_thread Tokio executor")
        .unwrap();
        assert!(bio_unblocker.await.unwrap());
        assert_eq!(
            outcome,
            YieldCommitOutcome::Committed {
                request_id: "r1".to_string(),
                answer: "approve".to_string(),
            }
        );
    });
}

#[tokio::test]
async fn ota_unconfigured_fails_closed_and_mismatched_bundle_id_is_rejected() {
    let fs = build_agent_memfs(false).await;
    let connector = Arc::new(TestConnector {
        fs,
        disconnects: Arc::new(AtomicUsize::new(0)),
    });
    let mut controller = AlanIosController::new(
        Arc::new(HostStubPlatform::default()),
        connector,
        "Test iPhone",
        None,
    )
    .with_ota_manifest_url("");

    assert_eq!(
        controller.ui_state().update_status,
        UpdateStatus::Unconfigured
    );
    assert!(controller.begin_update_check().is_none());
    assert!(matches!(
        controller.update_status(),
        UpdateStatus::Error(msg) if msg.contains("not configured")
    ));
    assert!(controller.check_for_update().await.is_err());

    let mut configured =
        controller.with_ota_manifest_url("https://ota.example.test/manifest.plist");
    let spoofed = OtaManifest {
        bundle_identifier: "com.attacker.other".to_string(),
        bundle_version: "9.9.9".to_string(),
        title: "Alan".to_string(),
        ipa_url: "https://ota.example.test/alan-ios.ipa".to_string(),
    };
    let err = configured.apply_ota_manifest(&spoofed).unwrap_err();
    assert!(err.to_string().contains("bundle-identifier"), "{err}");
}

#[tokio::test]
async fn foreground_poll_recovers_without_a_manual_refresh_after_transport_loss() {
    let fs = Arc::new(MemFs::writable());
    let agent = Fid::new(42);
    fs.create(Fid::ROOT, agent, "agent", FileKind::Dir)
        .await
        .unwrap();
    let disconnects = Arc::new(AtomicUsize::new(0));
    let mut controller = AlanIosController::new(
        Arc::new(HostStubPlatform::default()),
        Arc::new(TestConnector {
            fs: fs.clone(),
            disconnects: disconnects.clone(),
        }),
        "Phone",
        None,
    );
    controller.set_paired_host(sample_paired_host());
    controller.connect_or_reattach().await.unwrap();
    // The mandatory /agent read fails during an established session.
    fs.remove(agent).await.unwrap();
    assert!(controller.poll_refresh_once().await.is_err());
    assert_eq!(disconnects.load(Ordering::SeqCst), 1);
    assert_eq!(controller.session().lease_id.as_deref(), Some("lease-test"));
    fs.create(Fid::ROOT, agent, "agent", FileKind::Dir)
        .await
        .unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let dispatch = crate::spawn_controller_bridge(
        controller,
        Arc::new(move |s| {
            let _ = tx.send(s.transport_state);
        }),
    );
    use crate::remote_client::TransportState;
    assert!(matches!(
        rx.recv().await,
        Some(TransportState::Offline { .. })
    ));
    let reconnecting = tokio::time::timeout(Duration::from_secs(7), rx.recv()).await;
    assert!(matches!(reconnecting, Ok(Some(TransportState::Connecting))));
    let state = tokio::time::timeout(Duration::from_secs(1), rx.recv()).await;
    dispatch(UiAction::DisconnectHost);
    assert!(
        matches!(state, Ok(Some(TransportState::Connected { .. }))),
        "{state:?}"
    );
}

#[test]
fn registration_stream_only_carries_a_validated_device_token() {
    use crate::remote_client::wake_registration_header;
    let token = "ab".repeat(32);
    assert_eq!(
        wake_registration_header(&token.to_uppercase()).unwrap(),
        format!("wake-register {token}\n").as_bytes()
    );
    assert!(wake_registration_header("").is_err());
    assert!(wake_registration_header(&format!("{token}\nextra")).is_err());
}

#[tokio::test(start_paused = true)]
async fn foreground_retries_are_bounded_and_stop_in_background_or_after_disconnect() {
    use crate::platform_ios::AppLifecycleEvent::{DidEnterBackground, WillEnterForeground};
    let fs = Arc::new(MemFs::writable());
    let disconnects = Arc::new(AtomicUsize::new(0));
    let mut controller = AlanIosController::new(
        Arc::new(HostStubPlatform::default()),
        Arc::new(TestConnector {
            fs: fs.clone(),
            disconnects: disconnects.clone(),
        }),
        "Phone",
        None,
    );
    controller.set_paired_host(sample_paired_host());
    assert!(controller.connect_or_reattach().await.is_err());
    for delay in [3, 6, 12, 24, 48] {
        tokio::time::advance(Duration::from_secs(delay - 1)).await;
        assert!(!controller.foreground_poll_due());
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(controller.foreground_poll_due());
        assert!(controller.poll_refresh_once().await.is_err());
    }
    tokio::time::advance(Duration::from_secs(300)).await;
    assert!(!controller.foreground_poll_due());
    assert_eq!(disconnects.load(Ordering::SeqCst), 6);
    assert!(controller.connect_or_reattach().await.is_err());
    controller
        .handle_lifecycle(DidEnterBackground)
        .await
        .unwrap();
    tokio::time::advance(Duration::from_secs(300)).await;
    assert!(!controller.foreground_poll_due());
    fs.create(Fid::ROOT, Fid::new(99), "agent", FileKind::Dir)
        .await
        .unwrap();
    controller
        .handle_lifecycle(WillEnterForeground)
        .await
        .unwrap();
    assert!(controller.is_connected());
    controller.handle_action(UiAction::DisconnectHost).await;
    controller
        .handle_lifecycle(WillEnterForeground)
        .await
        .unwrap();
    assert!(!controller.foreground_poll_due());
    assert!(!controller.is_connected());
}

struct SwitchingConnector {
    inner: TestConnector,
    attempts: AtomicUsize,
    stalled: tokio::sync::Notify,
}

#[async_trait]
impl RemoteNamespaceConnector for SwitchingConnector {
    async fn pair(
        &self,
        _: [u8; 32],
        _: &PairingToken,
        _: MobilePairRequest,
    ) -> Result<PairedHost> {
        anyhow::bail!("unexpected new pairing")
    }

    async fn provision_wake_secret(&self, _: &str, _: &str) -> Result<Option<String>> {
        Ok(None)
    }

    async fn attach(
        &self,
        key: [u8; 32],
        host: &PairedHost,
        lease: Option<&str>,
    ) -> Result<RemoteAttachment> {
        let attempt = self.attempts.fetch_add(1, Ordering::SeqCst);
        assert_eq!(lease, (attempt > 0).then_some("lease-test"));
        match attempt {
            1 => {
                self.stalled.notify_one();
                std::future::pending().await
            }
            3 => anyhow::bail!("NoAccess"),
            _ => self.inner.attach(key, host, lease).await,
        }
    }
}

async fn switching_fixture() -> (AlanIosController, Arc<SwitchingConnector>) {
    let connector = Arc::new(SwitchingConnector {
        inner: TestConnector {
            fs: build_agent_memfs(false).await,
            disconnects: Arc::new(AtomicUsize::new(0)),
        },
        attempts: AtomicUsize::new(0),
        stalled: tokio::sync::Notify::new(),
    });
    let mut controller = AlanIosController::new(
        Arc::new(HostStubPlatform::default()),
        connector.clone(),
        "Phone",
        None,
    );
    controller.set_paired_host(sample_paired_host());
    controller.connect_or_reattach().await.unwrap();
    (controller, connector)
}

#[tokio::test]
async fn new_network_preempts_a_stalled_reattach_without_replaying_output() {
    use crate::remote_client::TransportState;
    let (controller, connector) = switching_fixture().await;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let dispatch = crate::spawn_controller_bridge(
        controller,
        Arc::new(move |s| {
            let _ = tx.send(s);
        }),
    );
    let first = rx.recv().await.unwrap();
    dispatch(UiAction::NetworkChanged);
    tokio::time::timeout(Duration::from_secs(2), connector.stalled.notified())
        .await
        .unwrap();
    assert_eq!(
        rx.recv().await.unwrap().transport_state,
        TransportState::Connecting
    );
    dispatch(UiAction::NetworkChanged);
    let recovered = tokio::time::timeout(Duration::from_secs(2), async {
        assert_eq!(
            rx.recv().await.unwrap().transport_state,
            TransportState::Connecting
        );
        rx.recv().await.unwrap()
    })
    .await
    .unwrap();
    assert!(matches!(
        recovered.transport_state,
        TransportState::Connected { .. }
    ));
    assert_eq!(recovered.tape_by_agent, first.tape_by_agent);
    assert!(
        recovered.snapshot.workstreams[0]
            .new_output_delta
            .is_empty()
    );
    assert_eq!(connector.attempts.load(Ordering::SeqCst), 3);
    dispatch(UiAction::DisconnectHost);
}

#[tokio::test(start_paused = true)]
async fn reattach_is_bounded_and_network_recovery_respects_denial_background_and_disconnect() {
    use crate::platform_ios::AppLifecycleEvent::DidEnterBackground;
    let (mut controller, connector) = switching_fixture().await;
    let start = tokio::time::Instant::now();
    let before = controller.ui_state().tape_by_agent;
    controller.handle_action(UiAction::NetworkChanged).await;
    assert_eq!(start.elapsed(), Duration::from_secs(6));
    assert!(
        controller.foreground_poll_due(),
        "a stalled attempt already used the first retry interval"
    );
    controller.poll_refresh_once().await.unwrap();
    assert!(controller.is_connected());
    assert_eq!(before, controller.ui_state().tape_by_agent);
    assert_eq!(start.elapsed(), Duration::from_secs(6));
    controller.handle_action(UiAction::NetworkChanged).await;
    assert!(!controller.is_connected());
    assert_eq!(controller.last_status(), Some("NoAccess"));
    controller.handle_action(UiAction::NetworkChanged).await;
    controller
        .handle_lifecycle(DidEnterBackground)
        .await
        .unwrap();
    controller
        .handle_lifecycle(crate::platform_ios::AppLifecycleEvent::WillEnterForeground)
        .await
        .unwrap();
    assert!(!controller.is_connected());
    assert_eq!(connector.attempts.load(Ordering::SeqCst), 4);
    controller.connect_or_reattach().await.unwrap();
    controller
        .handle_lifecycle(DidEnterBackground)
        .await
        .unwrap();
    controller.handle_action(UiAction::NetworkChanged).await;
    assert!(!controller.is_connected());
    controller.handle_action(UiAction::DisconnectHost).await;
    controller.handle_action(UiAction::NetworkChanged).await;
    assert_eq!(connector.attempts.load(Ordering::SeqCst), 5);
}

#[path = "message_receipt_tests.rs"]
mod message_receipts;

#[path = "continuity_tests.rs"]
mod continuity;

#[path = "history_action_tests.rs"]
mod history_actions;
