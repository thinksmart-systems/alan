//! Exercise the controller's one-shot recovery policy with the connector's
//! actual lease lookup results, including terminal entries that still have a pid.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::controller::AlanIosController;
use crate::platform_ios::{AppLifecycleEvent, HostStubPlatform};
use alan_ap::reference::MemFs;

struct LeaseFixture {
    status: Result<Vec<u8>, ErrorCode>,
    pid: Result<Vec<u8>, ErrorCode>,
    deny_attach: bool,
    bootstraps: AtomicUsize,
}

#[async_trait]
impl RemoteNamespaceConnector for LeaseFixture {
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
        _: [u8; 32],
        host: &PairedHost,
        lease: Option<&str>,
    ) -> Result<RemoteAttachment> {
        let pid = if lease.is_some() {
            let pid = checked_lease_pid(self.status.clone(), self.pid.clone())?;
            if self.deny_attach {
                anyhow::bail!("remote lease attachment rejected: err NoAccess");
            }
            pid
        } else {
            self.bootstraps.fetch_add(1, Ordering::SeqCst) as u64 + 1
        };
        let fs = MemFs::with_read_only_tree([("agent/1/machine/status".into(), b"idle".to_vec())]);
        Ok(RemoteAttachment::new(
            host.peer_id.clone(),
            format!("lease-{pid}"),
            pid,
            "direct".into(),
            Shell::new(InProcessTransport::new(Arc::new(fs))),
            None,
        ))
    }
}

#[tokio::test(start_paused = true)]
async fn retained_expired_lease_bootstraps_once_but_denial_never_bootstraps() -> Result<()> {
    let pid = Ok(b"1\n".to_vec());
    for (status, pid, deny_attach, expected) in [
        (Ok(b"expired\n".to_vec()), pid.clone(), false, Some(2)),
        (Ok(b"active\n".to_vec()), pid.clone(), false, Some(1)),
        (Ok(b"detached\n".to_vec()), pid.clone(), false, Some(1)),
        (Err(ErrorCode::NotFound), pid.clone(), false, Some(1)),
        (Ok(b"revoked\n".to_vec()), pid.clone(), false, None),
        (Ok(b"expired soon".to_vec()), pid.clone(), false, None),
        (Err(ErrorCode::NoAccess), pid, false, None),
        (
            Ok(b"revoked\n".to_vec()),
            Err(ErrorCode::NotFound),
            false,
            None,
        ),
        (
            Err(ErrorCode::NoAccess),
            Err(ErrorCode::NotFound),
            false,
            None,
        ),
        (
            Ok(b"expired\n".to_vec()),
            Err(ErrorCode::NoAccess),
            false,
            None,
        ),
        // Authority may change between reading the pid and attaching.
        (Ok(b"detached\n".to_vec()), Ok(b"1\n".to_vec()), true, None),
    ] {
        let fixture = Arc::new(LeaseFixture {
            status,
            pid,
            deny_attach,
            bootstraps: AtomicUsize::new(0),
        });
        let mut controller = AlanIosController::new(
            Arc::new(HostStubPlatform::default()),
            fixture.clone(),
            "Phone",
            None,
        );
        controller.set_paired_host(PairedHost {
            peer_id: "host".into(),
            host_label: "Test Host".into(),
            relay_url: None,
            direct_addrs: Vec::new(),
            wake_bridge_url: None,
        });
        controller.connect_or_reattach().await?;
        controller
            .handle_lifecycle(AppLifecycleEvent::DidEnterBackground)
            .await?;
        let result = controller
            .handle_lifecycle(AppLifecycleEvent::WillEnterForeground)
            .await;
        assert_eq!(result.is_ok(), expected.is_some(), "{:?}", fixture.status);
        assert_eq!(controller.is_connected(), expected.is_some());
        assert_eq!(
            fixture.bootstraps.load(Ordering::SeqCst),
            expected.unwrap_or(1) as usize
        );
        if deny_attach {
            tokio::time::advance(Duration::from_secs(120)).await;
            assert!(!controller.foreground_poll_due());
        }
        if expected.is_some() {
            assert_eq!(controller.session().entry_pid, expected);
        }
    }
    Ok(())
}

#[tokio::test]
async fn two_live_hosts_share_one_phone_endpoint_and_close_independently() -> Result<()> {
    async fn host() -> Result<Endpoint> {
        Ok(Endpoint::builder(presets::Minimal)
            .clear_ip_transports()
            .bind_addr(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))?
            .relay_mode(RelayMode::Disabled)
            .alpns(vec![ALPN_AP_V1.to_vec()])
            .bind()
            .await?)
    }
    let phone = IrohApConnector::default();
    let key = SecretKey::generate();
    let attach = |server: &Endpoint| {
        let addr = EndpointAddr::new(server.id()).with_ip_addr(server.bound_sockets()[0]);
        connect_with_relay_fallback(
            &phone.endpoint,
            key.clone(),
            addr,
            ALPN_AP_V1,
            false,
            "loopback",
            Duration::from_secs(12),
        )
    };
    let first = host().await?;
    let second = host().await?;
    async fn accept(server: &Endpoint) -> Result<Connection> {
        Ok(server.accept().await.context("accept")?.await?)
    }
    let ((p1, c1), (p2, c2), s1, s2) = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::try_join!(
            attach(&first),
            attach(&second),
            accept(&first),
            accept(&second)
        )
    })
    .await??;
    assert!(Arc::ptr_eq(&p1, &p2));
    assert_eq!(s1.remote_id(), key.public());
    assert_eq!(s2.remote_id(), key.public());
    c1.close(VarInt::from_u32(0), b"switch");
    drop(p1);
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut send = c2.open_uni().await?;
        send.write_all(b"still online").await?;
        send.finish()?;
        let bytes = s2.accept_uni().await?.read_to_end(64).await?;
        assert_eq!(bytes, b"still online");
        Ok::<(), anyhow::Error>(())
    })
    .await??;
    assert!(!p2.is_closed());
    Ok(())
}

#[tokio::test]
async fn lone_relay_retry_keeps_direct_transport_for_future_machines() -> Result<()> {
    let key = SecretKey::generate();
    // Keep an Iroh handle for inspection without pinning the pool's Arc.
    let ep = build_client_endpoint(key.clone(), false).await?;
    let owner = Arc::new(ep.clone());
    let pool = tokio::sync::Mutex::new(Arc::downgrade(&owner));
    let target = EndpointAddr::new(SecretKey::generate().public())
        .with_ip_addr(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 9).into())
        .with_relay_url("http://127.0.0.1:9".parse()?);
    let retry = relay_only_endpoint_addr(&target).context("relay hint")?;
    assert_eq!(retry.id, target.id);
    assert!(retry.ip_addrs().next().is_none());
    assert_eq!(retry.relay_urls().count(), 1);
    let attempt = connect_with_relay_fallback(
        &pool,
        key,
        target,
        ALPN_AP_V1,
        true,
        "unreachable",
        RELAY_FALLBACK_GRACE + Duration::from_secs(1),
    );
    tokio::pin!(attempt);
    tokio::select! {
        biased;
        _ = &mut attempt => anyhow::bail!("expected a pending direct dial"),
        _ = tokio::task::yield_now() => {}
    }
    assert_eq!(Arc::strong_count(&owner), 2);
    drop(owner);
    let error = attempt.await.err().context("unreachable peer connected")?;
    assert!(error.to_string().contains("relay connect"), "{error}");
    assert!(!ep.is_closed());
    assert!(!ep.bound_sockets().is_empty());
    Ok(())
}
