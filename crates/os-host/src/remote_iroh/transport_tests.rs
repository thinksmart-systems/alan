//! Unit tests for `IrohRemoteServer` pairing concurrency semaphore, slowloris
//! timeouts, `ALPN_AP_V1` header timeout, and host-bound `PendingPairingRegistry` roles.

use std::sync::Arc;
use std::time::Duration;

use alan_agent_engine::{AgentProcessConfig, LlmClient, ToolRegistry};
use alan_llm::MockLlmProvider;
use alan_service_manager::{RemoteAccessService, RemoteLeaseStatus, RevocationReport};
use tokio::sync::Semaphore;

use crate::{AlanOsHost, HostBootConfig, HostEndpointPaths};

use super::super::dial::build_endpoint;
use super::super::pairing::PendingPairingRegistry;
use super::super::store::{PeerRole, RemoteHostStore};
use super::super::{ALPN_AP_V1, ALPN_PAIR_V1, IrohRelayConfig};
use super::{
    IrohRemoteServer, IrohTransportConfig, MAX_CONCURRENT_PAIRING_HANDLERS,
    handle_ap_stream_with_timeout, serve_bounded_pairing_connection,
};

fn loopback_addr(ep: &iroh::Endpoint) -> iroh::EndpointAddr {
    let mut addr = ep.addr();
    if addr.ip_addrs().next().is_none() {
        for sock in ep.bound_sockets() {
            addr = addr.with_ip_addr(super::super::store::normalize_dialable_socket(sock));
        }
    }
    addr
}

async fn dummy_service() -> (tempfile::TempDir, AlanOsHost, Arc<RemoteAccessService>) {
    let runtime = tempfile::tempdir().expect("tempdir");
    let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).expect("paths");
    let host = AlanOsHost::boot(
        HostBootConfig::ephemeral(
            AgentProcessConfig::default(),
            LlmClient::new(MockLlmProvider::new()),
            ToolRegistry::new(),
        ),
        paths,
    )
    .await
    .expect("boot host");
    let service = host
        .enable_remote_access()
        .await
        .expect("enable remote access");
    (runtime, host, service)
}

#[test]
fn pending_pairing_registry_binds_allowed_role_defaulting_to_standard() {
    let reg = PendingPairingRegistry::new();

    let default_secret = reg.issue(Duration::from_secs(60), "host-std".into());
    let (label, role) = reg.consume(&default_secret).expect("consume default");
    assert_eq!(label, "host-std");
    assert_eq!(role, PeerRole::Standard);

    let mobile_secret = reg.issue_with_role(
        Duration::from_secs(60),
        "host-mob".into(),
        PeerRole::OwnerMobile,
    );
    let (label, role) = reg.consume(&mobile_secret).expect("consume mobile");
    assert_eq!(label, "host-mob");
    assert_eq!(role, PeerRole::OwnerMobile);

    let comp_secret = reg.issue_with_role(
        Duration::from_secs(60),
        "host-comp".into(),
        PeerRole::OwnerCompanion,
    );
    let (label, role) = reg.consume(&comp_secret).expect("consume companion");
    assert_eq!(label, "host-comp");
    assert_eq!(role, PeerRole::OwnerCompanion);
}

#[tokio::test]
async fn pairing_handler_times_out_slowloris_peer_and_releases_semaphore() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = RemoteHostStore::from_root(dir.path().join("remote")).expect("store");
    let pairing = Arc::new(PendingPairingRegistry::new());
    let permits = Arc::new(Semaphore::new(1));

    let server_key = iroh::SecretKey::generate();
    let server_ep = build_endpoint(
        server_key,
        vec![ALPN_PAIR_V1.to_vec()],
        &IrohRelayConfig::Disabled,
        iroh::RelayMode::Disabled,
    )
    .await
    .expect("server ep");
    let server_addr = loopback_addr(&server_ep);

    let accept_task = tokio::spawn({
        let server_ep = server_ep.clone();
        let store = store.clone();
        let pairing = Arc::clone(&pairing);
        let permits = Arc::clone(&permits);
        async move {
            let incoming = server_ep.accept().await.expect("incoming");
            let conn = incoming.await.expect("accept conn");
            serve_bounded_pairing_connection(
                conn,
                store,
                pairing,
                permits,
                Duration::from_millis(120),
                Duration::from_millis(50),
            )
            .await;
        }
    });

    // Slowloris client connects on ALPN_PAIR_V1 and opens a stream without writing anything.
    let client_ep = build_endpoint(
        iroh::SecretKey::generate(),
        vec![],
        &IrohRelayConfig::Disabled,
        iroh::RelayMode::Disabled,
    )
    .await
    .expect("client ep");
    let conn = client_ep
        .connect(server_addr, ALPN_PAIR_V1)
        .await
        .expect("connect");
    let (_send, _recv) = conn.open_bi().await.expect("open idle bi stream");

    let start = tokio::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(2), accept_task)
        .await
        .expect("slowloris pairing handler must terminate on timeout")
        .expect("join accept task");
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "handler must time out promptly"
    );
    assert_eq!(
        permits.available_permits(),
        1,
        "semaphore permit must be released after pairing timeout"
    );

    client_ep.close().await;
    server_ep.close().await;
}

#[tokio::test]
async fn live_server_bounds_concurrent_pairing_handlers_at_eight() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = RemoteHostStore::from_root(dir.path().join("remote")).expect("store");
    let (_runtime, _host, service) = dummy_service().await;
    let server = IrohRemoteServer::start(
        store,
        service,
        IrohTransportConfig {
            relay: IrohRelayConfig::Disabled,
            host_label: "bound-host".into(),
            prevent_idle_sleep_on_ac: false,
        },
    )
    .await
    .expect("start server");
    let addr = server.endpoint_addr();

    // Occupy all 8 pairing handler permits with silent ALPN_PAIR_V1 connections.
    let mut held = Vec::new();
    for _ in 0..MAX_CONCURRENT_PAIRING_HANDLERS {
        let ep = build_endpoint(
            iroh::SecretKey::generate(),
            vec![],
            &IrohRelayConfig::Disabled,
            iroh::RelayMode::Disabled,
        )
        .await
        .expect("client ep");
        let conn = ep
            .connect(addr.clone(), ALPN_PAIR_V1)
            .await
            .expect("connect idle pairing slot");
        let bi = conn.open_bi().await.expect("open idle stream");
        held.push((ep, conn, bi));
    }

    // Give spawned accept tasks a brief moment to acquire all 8 semaphore permits.
    tokio::time::sleep(Duration::from_millis(60)).await;

    // 9th concurrent pairing connection MUST be rejected immediately with `pairing busy`.
    let ninth_ep = build_endpoint(
        iroh::SecretKey::generate(),
        vec![],
        &IrohRelayConfig::Disabled,
        iroh::RelayMode::Disabled,
    )
    .await
    .expect("9th client ep");
    let ninth_conn = ninth_ep
        .connect(addr, ALPN_PAIR_V1)
        .await
        .expect("connect 9th");
    let close_reason = tokio::time::timeout(Duration::from_secs(2), ninth_conn.closed())
        .await
        .expect("9th pairing connection must be closed immediately when semaphore is exhausted")
        .to_string();
    assert!(
        close_reason.contains("pairing busy") || close_reason.contains("429"),
        "expected pairing busy close reason, got: {close_reason}"
    );

    ninth_ep.close().await;
    for (ep, conn, _) in held {
        conn.close(iroh::endpoint::VarInt::from_u32(0), b"test done");
        ep.close().await;
    }
    server.shutdown().await;
}

#[tokio::test]
async fn ap_stream_header_read_times_out_when_peer_stalls() {
    let server_ep = build_endpoint(
        iroh::SecretKey::generate(),
        vec![ALPN_AP_V1.to_vec()],
        &IrohRelayConfig::Disabled,
        iroh::RelayMode::Disabled,
    )
    .await
    .expect("server ep");
    let server_addr = loopback_addr(&server_ep);
    let (_runtime, _host, service) = dummy_service().await;

    let server_task = tokio::spawn({
        let server_ep = server_ep.clone();
        async move {
            let incoming = server_ep.accept().await.expect("incoming");
            let conn = incoming.await.expect("accept");
            let (send, recv) = conn.accept_bi().await.expect("accept bi");
            let provenance = alan_service_manager::RemotePeerProvenance {
                peer_id: conn.remote_id().to_string(),
                device_label: "stalled".into(),
                transport_path: "direct".into(),
                role: PeerRole::Standard,
            };
            let dir = tempfile::tempdir().expect("tempdir");
            let store = RemoteHostStore::from_root(dir.path().join("remote")).expect("store");
            handle_ap_stream_with_timeout(
                service,
                &store,
                "stalled",
                provenance,
                recv,
                send,
                Duration::from_millis(120),
            )
            .await
        }
    });

    let client_ep = build_endpoint(
        iroh::SecretKey::generate(),
        vec![],
        &IrohRelayConfig::Disabled,
        iroh::RelayMode::Disabled,
    )
    .await
    .expect("client ep");
    let conn = client_ep
        .connect(server_addr, ALPN_AP_V1)
        .await
        .expect("connect");
    let (mut send, _recv) = conn.open_bi().await.expect("open bi");
    // Write a partial header without newline and stall.
    use tokio::io::AsyncWriteExt;
    send.write_all(b"boot").await.expect("write partial");
    send.flush().await.expect("flush partial");

    let res = tokio::time::timeout(Duration::from_secs(2), server_task)
        .await
        .expect("stalled header read must time out promptly")
        .expect("join task");
    let err = res.expect_err("stalled header must return timeout error");
    assert!(
        err.to_string().contains("timed out"),
        "expected header timeout error, got: {err}"
    );

    client_ep.close().await;
    server_ep.close().await;
}

#[tokio::test]
async fn wake_register_on_existing_quic_connection_rechecks_owner_and_keeps_ap_online()
-> anyhow::Result<()> {
    use super::super::pairing::MobilePairingCredentials;
    use super::super::store::RemoteHostConfig;
    use super::IrohRemoteClient;
    use tokio_util::sync::CancellationToken;

    let (dir, mut host, _service) = dummy_service().await;
    let store = RemoteHostStore::from_root(dir.path().join("host"))?;
    let phone = RemoteHostStore::from_root(dir.path().join("phone"))?;
    let control = crate::HostCommandPlane::new(HostEndpointPaths::from_runtime_dir(dir.path())?);
    let info = host
        .enable_remote_reachability(
            store.clone(),
            IrohTransportConfig {
                relay: IrohRelayConfig::Disabled,
                host_label: "host".into(),
                prevent_idle_sleep_on_ac: false,
            },
        )
        .await?;
    let stop = CancellationToken::new();
    let server = tokio::spawn(host.serve_until(stop.clone().cancelled_owned()));

    let pairing = control
        .issue_remote_pair_token_for_role(60, None, PeerRole::OwnerMobile)
        .await?;
    assert_eq!(pairing.host_node_id, info.node_id);
    let token = "fe".repeat(32);
    let paired = IrohRemoteClient::pair_mobile_with_token(
        &phone,
        &pairing,
        "Phone",
        MobilePairingCredentials {
            apns_token: token.clone(),
            wake_secret: format!("wk1.{}.{}", "n".repeat(16), "m".repeat(43)),
            wake_bridge_url: None,
        },
        IrohRelayConfig::Disabled,
        Duration::from_secs(5),
    )
    .await?;
    let attached = IrohRemoteClient::connect_peer(
        &phone,
        &paired.peer_id,
        IrohRelayConfig::Disabled,
        None,
        Duration::from_secs(5),
    )
    .await?;
    let conn = attached.connection();
    let request = async |header: &str| -> anyhow::Result<Vec<u8>> {
        let (mut send, mut recv) = conn.open_bi().await?;
        send.write_all(header.as_bytes()).await?;
        send.finish()?;
        Ok(tokio::time::timeout(Duration::from_secs(3), recv.read_to_end(128)).await??)
    };
    let mut record = store.list_peers()?.remove(0);
    assert_eq!(record.peer_id, phone.node_id()?.to_string());
    assert_eq!(record.role, PeerRole::OwnerMobile);
    let header = format!("wake-register {token}\n");
    // Default opt-out must deny even the idempotent fast path. The same live
    // connection observes host opt-in without the phone pairing again.
    assert_eq!(request(&header).await?, b"err wake_unavailable\n");
    store.save_config(&RemoteHostConfig {
        wake_notifications_enabled: true,
        ..Default::default()
    })?;
    assert_eq!(request(&header).await?, b"ok\n");
    assert_eq!(store.list_peers()?, [record.clone()]);
    assert_eq!(conn.remote_id().to_string(), info.node_id);
    let status = control.remote_status().await?;
    assert_eq!(status.node_id, Some(info.node_id));
    assert_eq!(status.active_lease_count, 1);
    assert_eq!(status.paired_peer_count, 1);

    record.role = PeerRole::Standard;
    record.apns_token = None;
    record.wake_secret = None;
    store.upsert_peer(record)?;
    assert_eq!(request(&header).await?, b"err wake_unavailable\n");
    let shell = alan_shell::Shell::new(attached.root.clone());
    let peer =
        tokio::time::timeout(Duration::from_secs(3), shell.cat("/mnt/remote/peer_id")).await??;
    assert_eq!(
        String::from_utf8(peer)?.trim(),
        phone.node_id()?.to_string()
    );
    attached.disconnect().await;
    stop.cancel();
    server.await??;
    Ok(())
}

async fn paired_lease() -> anyhow::Result<(
    tempfile::TempDir,
    AlanOsHost,
    IrohRemoteServer,
    super::RemoteAttachedNamespace,
    String,
)> {
    use super::IrohRemoteClient;

    let (dir, host, service) = dummy_service().await;
    let store = RemoteHostStore::from_root(dir.path().join("host"))?;
    let client = RemoteHostStore::from_root(dir.path().join("client"))?;
    let server = IrohRemoteServer::start(
        store,
        service,
        IrohTransportConfig {
            relay: IrohRelayConfig::Disabled,
            host_label: "workstation".into(),
            prevent_idle_sleep_on_ac: false,
        },
    )
    .await?;
    let timeout = Duration::from_secs(5);
    let paired = IrohRemoteClient::pair_with_token(
        &client,
        &server.issue_pairing_token(Duration::from_secs(60), None),
        "companion",
        IrohRelayConfig::Disabled,
        timeout,
    )
    .await?;
    let attached = IrohRemoteClient::connect_peer(
        &client,
        &paired.peer_id,
        IrohRelayConfig::Disabled,
        None,
        timeout,
    )
    .await?;
    let id = client.node_id()?.to_string();

    assert!(server.connected_peer_ids().contains(&id));
    assert_eq!(server.active_lease_count().await, 1);
    Ok((dir, host, server, attached, id))
}

fn assert_revoked(report: RevocationReport, attached: &super::RemoteAttachedNamespace, id: &str) {
    assert_eq!(report.peer_id, id);
    assert_eq!(report.revoked_leases, [attached.lease_id.as_str()]);
    assert!(
        report
            .terminated_pids
            .iter()
            .any(|p| p.as_u64() == attached.entry_pid)
    );
}

#[tokio::test]
async fn reconciliation_cannot_consume_the_explicit_revocation_report() -> anyhow::Result<()> {
    let (_dir, _host, server, attached, id) = paired_lease().await?;
    let store = &server.store;
    // Force a tick between the worker's durable removal and service call.
    let removal = store
        .remove_peer_async("COMPANION".into())
        .await?
        .expect("known peer");
    assert_eq!(removal.peer_id, id);
    assert!(!store.is_allowed(&id)?);
    let other = iroh::SecretKey::generate().public().to_string();
    assert!(store.removal_pending(&id));
    assert!(!store.removal_pending(&other));
    assert_eq!(
        store
            .filter_disallowed_async(vec![id.clone(), other.clone()])
            .await?,
        [id.clone(), other]
    );
    super::reconcile_revoked_peers(store, &server.service, &server.active).await;
    assert!(!server.connected_peer_ids().contains(&id));
    assert!(
        server
            .service
            .list_leases()
            .await
            .iter()
            .any(|lease| lease.lease_id == attached.lease_id
                && matches!(
                    lease.status,
                    RemoteLeaseStatus::Active | RemoteLeaseStatus::Detached
                ))
    );
    assert_revoked(server.service.revoke_peer(&id).await, &attached, &id);
    drop(removal);
    assert!(!store.removal_pending(&id));
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn revocation_completes_before_the_waiter_is_polled_again() -> anyhow::Result<()> {
    let (_dir, _host, server, attached, id) = paired_lease().await?;

    // A store error must leave the active lease and authorization intact.
    let lock = server.store.root().join("peers.lock");
    std::fs::remove_file(&lock)?;
    std::fs::create_dir(&lock)?;
    assert!(server.revoke_peer("COMPANION").await.is_err());
    std::fs::remove_dir(&lock)?;
    assert!(server.store.is_allowed(&id)?);
    assert!(!server.store.removal_pending(&id));
    assert!(server.connected_peer_ids().contains(&id));
    assert_eq!(server.active_lease_count().await, 1);

    let mut revoke = Box::pin(server.revoke_peer("COMPANION"));
    tokio::select! {
        biased;
        result = &mut revoke => panic!("unexpected synchronous completion: {result:?}"),
        () = std::future::ready(()) => {}
    }
    wait_for_revocation(&server, &attached, &id).await?;
    assert_revoked(revoke.await?.expect("known peer"), &attached, &id);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn dropping_the_waiter_does_not_cancel_revocation() -> anyhow::Result<()> {
    let (_dir, _host, server, attached, id) = paired_lease().await?;
    let mut revoke = Box::pin(server.revoke_peer("COMPANION"));
    tokio::select! {
        biased;
        result = &mut revoke => panic!("unexpected synchronous completion: {result:?}"),
        () = std::future::ready(()) => {}
    }
    drop(revoke);
    wait_for_revocation(&server, &attached, &id).await?;
    server.shutdown().await;
    Ok(())
}

async fn wait_for_revocation(
    server: &IrohRemoteServer,
    attached: &super::RemoteAttachedNamespace,
    id: &str,
) -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(5), async {
        attached.closed().await;
        while server.store.removal_pending(id) {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert!(!server.store.is_allowed(id)?);
    assert!(server.connected_peer_ids().is_empty());
    assert!(
        server
            .service
            .list_leases()
            .await
            .iter()
            .any(|lease| lease.lease_id == attached.lease_id
                && lease.status == RemoteLeaseStatus::Revoked)
    );
    Ok(())
}
