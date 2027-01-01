//! A host restart can reuse both the lease name and the agent pid.
use super::*;
use crate::controller::MobileRoute;
use crate::platform_ios::AppLifecycleEvent;

const BOOT: &str = "/proc/host/boot_id";
const AGENT: &str = "/agent/100";
const OUTPUT: &str = "/agent/100/io/output";

struct BootFixture {
    inner: TestConnector,
    expire: AtomicBool,
    next_shell: Mutex<Option<Shell>>,
}

#[async_trait]
impl RemoteNamespaceConnector for BootFixture {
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
        if lease.is_some() && self.expire.load(Ordering::SeqCst) {
            anyhow::bail!("remote lease expired")
        }
        let mut attachment = self.inner.attach(seed, host, lease).await?;
        if let Some(shell) = self.next_shell.lock().unwrap().take() {
            attachment.shell = shell;
        }
        if self.expire.swap(false, Ordering::SeqCst) {
            attachment.lease_id = "fresh".into();
            attachment.entry_pid += 1;
        }
        Ok(attachment)
    }
}

async fn fixture() -> (AlanIosController, Arc<BootFixture>, Shell) {
    let fs = build_agent_memfs(true).await;
    for (parent, id, name, kind) in [
        (Fid::ROOT, 50, "proc", FileKind::Dir),
        (Fid::new(50), 51, "host", FileKind::Dir),
        (Fid::new(51), 52, "boot_id", FileKind::File),
    ] {
        fs.create(parent, Fid::new(id), name, kind).await.unwrap();
    }
    for id in 50..=52 {
        fs.clunk(Fid::new(id)).await.unwrap();
    }
    let shell = Shell::new(InProcessTransport::new(fs.clone()));
    shell.write(BOOT, b"boot-a\n").await.unwrap();
    let host = Arc::new(BootFixture {
        inner: TestConnector {
            fs,
            disconnects: Arc::default(),
        },
        expire: AtomicBool::new(false),
        next_shell: Mutex::default(),
    });
    let mut controller = AlanIosController::new(
        Arc::new(HostStubPlatform::default()),
        host.clone(),
        "Phone",
        None,
    );
    controller.set_paired_host(sample_paired_host());
    controller.connect_or_reattach().await.unwrap();
    (controller, host, shell)
}

#[tokio::test]
async fn reboot_reusing_pid_and_lease_never_splices_old_output_or_pending_work() {
    for fresh in ["new", "new output\n", "a much longer replacement stream"] {
        let (mut c, _, shell) = fixture().await;
        c.submit_quick_capture(AGENT, "old submission")
            .await
            .unwrap();
        c.handle_wake_notification(
            r#"{"alan":{"version":1,"kind":"yield","peer_id":"peer-1","request_id":"200:r1"}}"#,
        )
        .await
        .unwrap();
        assert_eq!(c.focused_yield_id(), Some("200:r1"));
        c.set_capture_draft("old draft");
        c.set_selected_capture_agent(Some("/agent/200".into()));
        c.handle_action(UiAction::UpdateYieldDraft {
            agent_path: "/agent/200".into(),
            request_id: "r1".into(),
            draft: "approve".into(),
        })
        .await;
        c.handle_action(UiAction::UpdateGuidanceDraft {
            agent_path: AGENT.into(),
            draft: "old guidance".into(),
        })
        .await;
        c.handle_lifecycle(AppLifecycleEvent::DidEnterBackground)
            .await
            .unwrap();
        shell.write(BOOT, b"boot-b\n").await.unwrap();
        shell.write(OUTPUT, fresh.as_bytes()).await.unwrap();
        c.handle_lifecycle(AppLifecycleEvent::WillEnterForeground)
            .await
            .unwrap();
        let state = c.ui_state();
        assert_eq!(state.snapshot.workstreams[0].new_output_delta, fresh);
        assert_eq!(
            state.tape_by_agent[AGENT],
            [TapeEntry::Assistant { text: fresh.into() }]
        );
        assert_eq!(c.session().stream_offsets[AGENT], fresh.len() as u64);
        assert!(state.capture_draft.is_empty());
        assert!(state.guidance_drafts.is_empty());
        assert!(state.yield_drafts.is_empty());
        assert_eq!(state.selected_capture_agent.as_deref(), Some(AGENT));
        assert_eq!(state.route, MobileRoute::Home);
        assert!(state.focused_yield_id.is_none());
        c.poll_refresh_once().await.unwrap();
        assert_eq!(c.ui_state().tape_by_agent, state.tape_by_agent);
    }
}

#[tokio::test]
async fn replacing_an_expired_lease_on_the_same_boot_keeps_cursors_and_drafts() {
    let (mut c, host, shell) = fixture().await;
    c.set_capture_draft("unsent");
    host.expire.store(true, Ordering::SeqCst);
    shell.write(OUTPUT, b"root hello\nmore").await.unwrap();
    c.handle_action(UiAction::NetworkChanged).await;
    assert_eq!(c.session().lease_id.as_deref(), Some("fresh"));
    assert_eq!(c.snapshot().workstreams[0].new_output_delta, "more");
    assert_eq!(c.capture_draft(), "unsent");
}

#[tokio::test]
async fn boot_identity_is_checked_on_attach_and_a_bad_read_cannot_consume_output() {
    let (mut c, _, shell) = fixture().await;
    shell.write(BOOT, b"\n").await.unwrap();
    c.poll_refresh_once().await.unwrap();
    let old = c.ui_state();
    shell.write(OUTPUT, b"root hello\nmore").await.unwrap();
    c.handle_action(UiAction::NetworkChanged).await;
    assert!(!c.is_connected());
    assert_eq!(c.ui_state().tape_by_agent, old.tape_by_agent);
    shell.write(BOOT, b"boot-a").await.unwrap();
    c.handle_action(UiAction::NetworkChanged).await;
    assert_eq!(c.snapshot().workstreams[0].new_output_delta, "more");
}

#[tokio::test]
async fn cancelling_a_reboot_snapshot_does_not_publish_or_reuse_partial_state() {
    use alan_ap::{
        ImportedFileServer, Request, read_tagged_request_frame, write_tagged_response_frame,
    };
    use tokio::io::{BufReader, duplex, split};

    let (mut c, host, shell) = fixture().await;
    let old = c.ui_state();
    let old_offsets = c.session().stream_offsets.clone();
    shell.write(BOOT, b"boot-b").await.unwrap();
    shell.write(OUTPUT, b"new").await.unwrap();

    let (client, server) = duplex(8192);
    let (rx, tx) = split(client);
    let imported = ImportedFileServer::new(BufReader::new(rx), tx);
    *host.next_shell.lock().unwrap() =
        Some(Shell::new(InProcessTransport::new(Arc::new(imported))));
    let (rx, mut tx) = split(server);
    let mut reader = BufReader::new(rx);
    let transport = InProcessTransport::new(host.inner.fs.clone());
    // Bind the directory but withhold its reply until the foreground poll is cancelled.
    let held = tokio::select! {
        _ = c.handle_action(UiAction::NetworkChanged) => panic!("poll must still be pending"),
        fid = async {
            loop {
                let (tag, req) = read_tagged_request_frame(&mut reader).await.unwrap().unwrap();
                if let Request::Walk { names, newfid, .. } = &req
                    && names == &["agent"]
                {
                    let fid = *newfid;
                    transport.call(req).await.unwrap();
                    break fid;
                }
                let response = transport.call(req).await;
                write_tagged_response_frame(&mut tx, tag, &response).await.unwrap();
            }
        } => fid,
    };
    // The root, agent list and boot identity are fetched concurrently.
    // Drain sibling frames and require Discard for the outstanding Walk,
    // independent of the order in which their responses were scheduled.
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        let mut discarded = false;
        while let Some((tag, request)) = read_tagged_request_frame(&mut reader).await.unwrap() {
            let releases_held = matches!(request, Request::Discard { fid } if fid == held);
            assert!(!matches!(request, Request::Clunk { fid } if fid == held));
            let response = transport.call(request).await;
            if releases_held {
                assert!(!discarded);
                assert!(response.is_ok());
                discarded = true;
            }
            write_tagged_response_frame(&mut tx, tag, &response)
                .await
                .unwrap();
        }
        assert!(discarded);
    })
    .await
    .expect("cancelled walks must release their bound fids and finish the attachment");
    assert!(host.inner.fs.stat(held).await.is_err());
    assert_eq!(c.ui_state().tape_by_agent, old.tape_by_agent);
    assert_eq!(c.session().stream_offsets, old_offsets);
    c.poll_refresh_once().await.unwrap();
    assert_eq!(c.snapshot().workstreams[0].new_output_delta, "new");
    assert_eq!(
        c.ui_state().tape_by_agent[AGENT],
        [TapeEntry::Assistant { text: "new".into() }]
    );
}
