//! Unit tests for `IrohRemoteServer` pairing concurrency semaphore, slowloris
//! timeouts, `ALPN_AP_V1` header timeout, and host-bound `PendingPairingRegistry` roles.

use std::sync::Arc;
use std::time::Duration;

use alan_ap::InProcessTransport;
use alan_kernel::{Access, Credentials, LiveNamespace, Namespace, ProcFs};
use alan_service_manager::{REMOTE_ACCESS_EXECUTABLE, RemoteAccessConfig, RemoteAccessService};
use tokio::sync::Semaphore;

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

async fn dummy_service() -> Arc<RemoteAccessService> {
    let procfs = ProcFs::new();
    let mut ns = Namespace::new();
    ns.mount(
        "/proc",
        InProcessTransport::new(Arc::new(procfs.for_spawner(
            None,
            Namespace::new(),
            Credentials::system(),
        ))),
        Access::ReadWrite,
    );
    for exec in [REMOTE_ACCESS_EXECUTABLE, "/bin/alan-shell"] {
        ns.mount(
            exec,
            InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::empty())),
            Access::ReadOnly,
        );
    }
    let live_ns = LiveNamespace::new(ns);
    RemoteAccessService::new(procfs, live_ns, None, RemoteAccessConfig::default())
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
    let service = dummy_service().await;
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
    let service = dummy_service().await;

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
            handle_ap_stream_with_timeout(
                service,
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
