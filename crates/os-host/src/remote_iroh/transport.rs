//! Pure-Rust Iroh QUIC server and client carrying raw `aP` streams (`alan/ap/1`)
//! and single-use mutual Ed25519 pairing (`alan/pair/1`).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use alan_ap::{ImportedFileServer, InProcessTransport, export_file_server};
use alan_service_manager::{
    RemoteAccessService, RemotePeerProvenance, RemoteTransportRevocationHook, RevocationReport,
};
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use iroh::endpoint::{Connection, VarInt};
use iroh::{Endpoint, EndpointAddr, EndpointId};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::dial::{
    build_endpoint, connect_with_relay_fallback, perform_remote_bootstrap,
    verify_reattachable_lease,
};

use super::pairing::{
    MobilePairingCredentials, PairRequest, PairResponse, PairingToken, PendingPairingRegistry,
};
use super::sleep_guard::{SleepAssertionGuard, SleepAssertionStatus};
use super::store::{
    PairedPeerRecord, PeerRole, RemoteHostStore, classify_transport_path,
    normalize_dialable_socket, now_unix_rfc3339, peer_record_to_endpoint_addr,
};
use super::wake::{HostWakeDispatcher, WakeDispatchConfig};
use super::{
    ALPN_AP_V1, ALPN_PAIR_V1, ActiveConnections, IrohRelayConfig, IrohTransportConfig,
    RevocationListenerList, read_stream_header,
};

const QUIC_CLOSE_UNAUTHORIZED: u32 = 403;
const QUIC_CLOSE_BAD_ALPN: u32 = 400;
const MAX_PAIR_FRAME_BYTES: usize = 16 * 1024;

/// Truthful error returned when a remote host is unreachable, sleeping, or offline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteHostOffline {
    pub peer: String,
    pub reason: String,
}

impl std::fmt::Display for RemoteHostOffline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "remote host `{}` is offline or unreachable: {}",
            self.peer, self.reason
        )
    }
}

impl std::error::Error for RemoteHostOffline {}

struct IrohRevocationHook {
    store: RemoteHostStore,
    active: ActiveConnections,
    listeners: RevocationListenerList,
}

#[async_trait]
impl RemoteTransportRevocationHook for IrohRevocationHook {
    async fn on_peer_revoked(&self, peer_id: &str) -> Result<(), alan_ap::ErrorCode> {
        self.store.remove_peer(peer_id).map_err(|error| {
            tracing::error!(
                %error,
                peer_id = %peer_id,
                "failed to remove revoked peer from Host Store"
            );
            alan_ap::ErrorCode::Io
        })?;
        self.active.close_peer(peer_id, b"peer revoked");
        self.listeners.notify(peer_id).await
    }
}

/// Host-side Iroh QUIC transport server exposing `alan/ap/1` and `alan/pair/1`.
pub struct IrohRemoteServer {
    endpoint: Endpoint,
    store: RemoteHostStore,
    service: Arc<RemoteAccessService>,
    pairing: Arc<PendingPairingRegistry>,
    active: ActiveConnections,
    revocation_listeners: RevocationListenerList,
    host_label: String,
    sleep_guard: SleepAssertionGuard,
    shutdown_tx: watch::Sender<bool>,
    accept_task: Mutex<Option<JoinHandle<()>>>,
    wake_observer_task: Mutex<Option<JoinHandle<()>>>,
}

impl IrohRemoteServer {
    /// Bind an Iroh endpoint with the Host Store's persistent Ed25519 key and start accepting.
    pub async fn start(
        store: RemoteHostStore,
        service: Arc<RemoteAccessService>,
        config: IrohTransportConfig,
    ) -> Result<Self> {
        let secret_key = store.load_or_create_secret_key()?;
        let relay_mode = config.relay.to_relay_mode()?;
        let endpoint = build_endpoint(
            secret_key,
            vec![ALPN_AP_V1.to_vec(), ALPN_PAIR_V1.to_vec()],
            &config.relay,
            relay_mode,
        )
        .await?;

        let active = ActiveConnections::default();
        let revocation_listeners = RevocationListenerList::default();
        service
            .set_revocation_hook(Arc::new(IrohRevocationHook {
                store: store.clone(),
                active: active.clone(),
                listeners: revocation_listeners.clone(),
            }))
            .await;

        let sleep_guard = SleepAssertionGuard::acquire_for_remote_reachability(
            config.prevent_idle_sleep_on_ac,
            "Alan Remote Reachability",
        );

        let pairing = Arc::new(PendingPairingRegistry::new());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let accept_task = tokio::spawn(run_accept_loop(
            endpoint.clone(),
            store.clone(),
            Arc::clone(&service),
            Arc::clone(&pairing),
            active.clone(),
            shutdown_rx,
        ));

        Ok(Self {
            endpoint,
            store,
            service,
            pairing,
            active,
            revocation_listeners,
            host_label: config.host_label,
            sleep_guard,
            shutdown_tx,
            accept_task: Mutex::new(Some(accept_task)),
            wake_observer_task: Mutex::new(None),
        })
    }

    /// Persistent Ed25519 `NodeId` (`iroh::EndpointId`) for this host.
    pub fn node_id(&self) -> EndpointId {
        self.endpoint.id()
    }

    /// Current `EndpointAddr` (NodeId + relay URLs + bound socket addresses).
    pub fn endpoint_addr(&self) -> EndpointAddr {
        let mut addr = self.endpoint.addr();
        if addr.ip_addrs().next().is_none() {
            for sock in self.endpoint.bound_sockets() {
                addr = addr.with_ip_addr(normalize_dialable_socket(sock));
            }
        }
        addr
    }

    /// Current macOS AC sleep-prevention assertion status.
    pub fn sleep_assertion_status(&self) -> SleepAssertionStatus {
        self.sleep_guard.status()
    }

    /// Issue a short-lived single-use `alan-pair-v1:...` token registered on this live server.
    pub fn issue_pairing_token(
        &self,
        ttl: Duration,
        host_label_override: Option<&str>,
    ) -> PairingToken {
        let label = host_label_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.host_label)
            .to_string();
        let pairing_nonce = self.pairing.issue(ttl, label);
        let addr = self.endpoint_addr();
        let relay_hint = addr.relay_urls().next().map(ToString::to_string);
        let direct_addrs = addr.ip_addrs().map(ToString::to_string).collect();
        PairingToken {
            host_node_id: self.endpoint.id().to_string(),
            pairing_nonce,
            relay_hint,
            direct_addrs,
        }
    }

    /// Revoke a paired peer: remove from allowlist, drop active QUIC connections,
    /// and terminate its remote Process lineage immediately.
    pub async fn revoke_peer(&self, selector: &str) -> Result<Option<RevocationReport>> {
        let removed = self.store.remove_peer(selector)?;
        let peer_id = match removed {
            Some(record) => record.peer_id,
            None => {
                // Even if already removed from allowlist, allow direct NodeId revocation
                // to terminate any lingering session/connection.
                if selector.trim().parse::<EndpointId>().is_ok() {
                    selector.trim().to_string()
                } else {
                    return Ok(None);
                }
            }
        };
        let report = self.service.revoke_peer(&peer_id).await;
        self.active.close_peer(&peer_id, b"peer revoked");
        Ok(Some(report))
    }

    /// Register a listener notified whenever a peer is revoked via any revocation path.
    pub fn add_revocation_listener(&self, listener: Arc<dyn RemoteTransportRevocationHook>) {
        self.revocation_listeners.push(listener);
    }

    /// Currently connected remote peer IDs.
    pub fn connected_peer_ids(&self) -> Vec<String> {
        self.active.connected_peer_ids()
    }

    /// Count currently active remote attachment leases on `/srv/remote-access`.
    pub async fn active_lease_count(&self) -> usize {
        self.service
            .list_leases()
            .await
            .into_iter()
            .filter(|lease| lease.status == alan_service_manager::RemoteLeaseStatus::Active)
            .count()
    }

    /// Construct a host-side content-free APNs wake dispatcher bound to this server's `NodeId` and Host Store.
    pub fn wake_dispatcher(&self) -> Result<HostWakeDispatcher> {
        let cfg = self.store.load_config()?;
        let wake_cfg = WakeDispatchConfig::from_host_config(&cfg);
        HostWakeDispatcher::new(self.endpoint.id().to_string(), self.store.clone(), wake_cfg)
    }

    /// Attach a host-side event observer watching `/agent/` for pending blocking Yields and
    /// Proposals and dispatching content-free APNs wakes via [`HostWakeDispatcher`].
    pub fn spawn_wake_observer(&self, root_transport: InProcessTransport) -> Result<()> {
        let dispatcher = Arc::new(self.wake_dispatcher()?);
        let handle = super::wake::spawn_host_wake_observer(
            dispatcher,
            root_transport,
            self.shutdown_tx.subscribe(),
            super::wake::DEFAULT_WAKE_OBSERVER_POLL,
        );
        let mut slot = self
            .wake_observer_task
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if let Some(prev) = slot.replace(handle) {
            prev.abort();
        }
        Ok(())
    }

    /// Stop accepting new connections, close active remote streams and endpoint,
    /// and immediately release the macOS AC sleep assertion.
    pub async fn stop(&self) {
        let _ = self.shutdown_tx.send(true);
        let wake_task = {
            self.wake_observer_task
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .take()
        };
        if let Some(task) = wake_task {
            task.abort();
            let _ = task.await;
        }
        self.service
            .revoke_remote_companions(
                alan_service_manager::CompanionRevocationReason::TransportDisconnected,
            )
            .await;
        self.active.close_all(b"remote reachability disabled");
        self.endpoint.close().await;
        let accept_task = {
            self.accept_task
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .take()
        };
        if let Some(task) = accept_task {
            task.abort();
            let _ = task.await;
        }
        self.sleep_guard.release();
    }

    /// Stop accepting new connections, close the endpoint, and release the sleep assertion.
    pub async fn shutdown(self) {
        self.stop().await;
    }
}

impl Drop for IrohRemoteServer {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(task) = self
            .wake_observer_task
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            task.abort();
        }
        if let Some(task) = self
            .accept_task
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            task.abort();
        }
        self.sleep_guard.release();
    }
}

async fn run_accept_loop(
    endpoint: Endpoint,
    store: RemoteHostStore,
    service: Arc<RemoteAccessService>,
    pairing: Arc<PendingPairingRegistry>,
    active: ActiveConnections,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut allowlist_recheck = tokio::time::interval(Duration::from_secs(2));
    allowlist_recheck.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    allowlist_recheck.tick().await;
    loop {
        let incoming = tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
                continue;
            }
            _ = allowlist_recheck.tick() => {
                reconcile_revoked_peers(&store, &service, &active).await;
                continue;
            }
            incoming = endpoint.accept() => incoming,
        };
        let Some(incoming) = incoming else {
            break;
        };
        let store = store.clone();
        let service = Arc::clone(&service);
        let pairing = Arc::clone(&pairing);
        let active = active.clone();
        tokio::spawn(async move {
            let conn = match incoming.await {
                Ok(conn) => conn,
                Err(error) => {
                    tracing::debug!(%error, "incoming Iroh QUIC handshake failed");
                    return;
                }
            };
            let alpn = conn.alpn().to_vec();
            if alpn == ALPN_PAIR_V1 {
                handle_pairing_connection(conn, store, pairing).await;
            } else if alpn == ALPN_AP_V1 {
                handle_ap_connection(conn, store, service, active).await;
            } else {
                conn.close(VarInt::from_u32(QUIC_CLOSE_BAD_ALPN), b"unsupported alpn");
            }
        });
    }
}

/// Observe persisted Host Store deauthorization (e.g., from an external CLI
/// `alan remote revoke` process) and immediately revoke active leases and drop
/// QUIC connections for any peer no longer present in the allowlist.
async fn reconcile_revoked_peers(
    store: &RemoteHostStore,
    service: &Arc<RemoteAccessService>,
    active: &ActiveConnections,
) {
    let mut candidate_peers = active.connected_peer_ids();
    for lease in service.list_leases().await {
        if matches!(
            lease.status,
            alan_service_manager::RemoteLeaseStatus::Active
                | alan_service_manager::RemoteLeaseStatus::Detached
        ) && !candidate_peers.contains(&lease.peer_id)
        {
            candidate_peers.push(lease.peer_id);
        }
    }
    for peer_id in candidate_peers {
        if matches!(store.is_allowed(&peer_id), Ok(false)) {
            let _ = service.revoke_peer(&peer_id).await;
            active.close_peer(&peer_id, b"peer revoked");
        }
    }
}

async fn handle_pairing_connection(
    conn: Connection,
    store: RemoteHostStore,
    pairing: Arc<PendingPairingRegistry>,
) {
    let remote_id = conn.remote_id().to_string();
    let Ok((mut send, mut recv)) = conn.accept_bi().await else {
        return;
    };
    let mut raw = Vec::new();
    let read_result = (&mut recv)
        .take(MAX_PAIR_FRAME_BYTES as u64)
        .read_to_end(&mut raw)
        .await;
    let response = match read_result {
        Ok(_) => match serde_json::from_slice::<PairRequest>(&raw) {
            Ok(req) => match pairing.consume(&req.secret) {
                Ok(host_label) => {
                    let label = if req.device_label.trim().is_empty() {
                        remote_id.clone()
                    } else {
                        req.device_label.trim().to_string()
                    };
                    let record = PairedPeerRecord {
                        peer_id: remote_id.clone(),
                        device_label: label,
                        relay_url: req.relay_url,
                        direct_addrs: req.direct_addrs,
                        paired_at: now_unix_rfc3339(),
                        last_seen_at: Some(now_unix_rfc3339()),
                        role: req.role,
                        apns_token: req.apns_token.map(|v| v.trim().to_string()),
                        wake_secret: req.wake_secret.map(|v| v.trim().to_string()),
                        wake_bridge_url: req.wake_bridge_url.map(|v| v.trim().to_string()),
                    };
                    match store.upsert_peer(record) {
                        Ok(()) => PairResponse {
                            accepted: true,
                            host_label: Some(host_label),
                            error: None,
                        },
                        Err(error) => PairResponse {
                            accepted: false,
                            host_label: None,
                            error: Some(format!("failed to persist paired peer: {error}")),
                        },
                    }
                }
                Err(error) => PairResponse {
                    accepted: false,
                    host_label: None,
                    error: Some(error.to_string()),
                },
            },
            Err(error) => PairResponse {
                accepted: false,
                host_label: None,
                error: Some(format!("invalid pairing request: {error}")),
            },
        },
        Err(error) => PairResponse {
            accepted: false,
            host_label: None,
            error: Some(format!("failed to read pairing request: {error}")),
        },
    };
    if let Ok(encoded) = serde_json::to_vec(&response) {
        let _ = send.write_all(&encoded).await;
        let _ = send.finish();
    }
    let _ = conn.closed().await;
}

async fn handle_ap_connection(
    conn: Connection,
    store: RemoteHostStore,
    service: Arc<RemoteAccessService>,
    active: ActiveConnections,
) {
    let peer_id = conn.remote_id().to_string();
    let peer_record = match store.find_peer(&peer_id) {
        Ok(Some(record)) => record,
        Ok(None) | Err(_) => {
            tracing::warn!(peer_id = %peer_id, "rejected unpaired remote NodeId on alan/ap/1");
            conn.close(VarInt::from_u32(QUIC_CLOSE_UNAUTHORIZED), b"unpaired peer");
            return;
        }
    };

    let _ = store.touch_peer(&peer_id, now_unix_rfc3339());
    let stable_id = conn.stable_id();
    active.register(&peer_id, conn.clone());

    let transport_path = classify_transport_path(&conn);
    let provenance = RemotePeerProvenance {
        peer_id: peer_id.clone(),
        device_label: peer_record.device_label,
        transport_path,
        role: peer_record.role,
    };

    loop {
        let (send, recv) = match conn.accept_bi().await {
            Ok(streams) => streams,
            Err(_) => break,
        };
        let service = Arc::clone(&service);
        let provenance = provenance.clone();
        let store = store.clone();
        let peer_id_check = peer_id.clone();
        tokio::spawn(async move {
            // Re-verify allowlist before opening any stream in case revocation raced accept_bi.
            if !store.is_allowed(&peer_id_check).unwrap_or(false) {
                return;
            }
            if let Err(error) = handle_ap_stream(service, provenance, recv, send).await {
                tracing::debug!(%error, "remote aP stream ended");
            }
        });
    }

    active.unregister(&peer_id, stable_id);
}

async fn handle_ap_stream(
    service: Arc<RemoteAccessService>,
    provenance: RemotePeerProvenance,
    recv: iroh::endpoint::RecvStream,
    mut send: iroh::endpoint::SendStream,
) -> Result<()> {
    let mut reader = BufReader::new(recv);
    let header = read_stream_header(&mut reader).await?;
    if header == "bootstrap" {
        let bootstrap_server = service.bootstrap_server_for_peer(provenance);
        send.write_all(b"ok\n").await?;
        send.flush().await?;
        export_file_server(bootstrap_server, reader, send).await?;
        return Ok(());
    }
    if let Some(lease_id) = header.strip_prefix("attach ") {
        let lease_id = lease_id.trim();
        let attachment = match service.attach_lease(&provenance, lease_id).await {
            Ok(attachment) => attachment,
            Err(code) => {
                let _ = send.write_all(format!("err {code:?}\n").as_bytes()).await;
                let _ = send.finish();
                return Ok(());
            }
        };
        send.write_all(b"ok\n").await?;
        send.flush().await?;
        service
            .serve_attached_namespace(attachment, reader, send)
            .await?;
        return Ok(());
    }
    if let Some(args) = header.strip_prefix("export ") {
        return super::reverse_export::handle_reverse_export_stream(
            service, provenance, args, reader, send,
        )
        .await;
    }
    if let Some(args) = header.strip_prefix("companion ") {
        return super::companion_term::handle_companion_term_stream(
            service, provenance, args, reader, send,
        )
        .await;
    }
    if let Some(args) = header.strip_prefix("companion-refresh ") {
        return super::companion_term::handle_companion_refresh_stream(
            service, provenance, args, send,
        )
        .await;
    }
    let _ = send.write_all(b"err invalid_header\n").await;
    let _ = send.finish();
    Ok(())
}

/// Active client-side remote `aP` namespace attachment over Iroh QUIC.
pub struct RemoteAttachedNamespace {
    /// Authenticated remote host `NodeId`.
    pub peer_id: String,
    /// Human-readable peer label from local Host Store.
    pub device_label: String,
    /// Active Remote Attachment Lease ID on the destination host.
    pub lease_id: String,
    /// Remote Entry Process PID.
    pub entry_pid: u64,
    /// Observed transport path (`"direct"` or `"relay"`).
    pub transport_path: String,
    /// Ready `aP` transport rooted at the handed-off remote namespace.
    pub root: InProcessTransport,
    /// Underlying Iroh QUIC connection (kept alive for the attachment).
    connection: Connection,
    /// Client Iroh endpoint (kept alive for the attachment).
    endpoint: Endpoint,
    /// Whether this attachment was established in strict relay-only mode.
    relay_only: bool,
}

impl RemoteAttachedNamespace {
    pub(super) fn connection(&self) -> &Connection {
        &self.connection
    }

    /// Wait until the underlying Iroh QUIC connection closes, returning a human-readable reason.
    pub async fn closed(&self) -> String {
        self.connection.closed().await.to_string()
    }

    /// Close the underlying QUIC transport (simulating or performing disconnect without revoking the lease).
    pub async fn disconnect(self) {
        self.connection.close(VarInt::from_u32(0), b"detached");
        self.endpoint.close().await;
    }

    /// Re-establish Iroh transport and reattach the same `lease_id` without re-driving execution.
    pub async fn reattach(
        &self,
        store: &RemoteHostStore,
        relay: IrohRelayConfig,
        timeout: Duration,
    ) -> Result<Self> {
        IrohRemoteClient::connect_peer_with_relay_only(
            store,
            &self.peer_id,
            relay,
            self.relay_only,
            Some(&self.lease_id),
            timeout,
        )
        .await
    }
}

/// Client-side Iroh pairing and remote `aP` attachment helper.
pub struct IrohRemoteClient;

impl IrohRemoteClient {
    /// Complete zero-account mutual Ed25519 pairing with a host using its `alan-pair-v1:...` token.
    pub async fn pair_with_token(
        store: &RemoteHostStore,
        token: &PairingToken,
        device_label: &str,
        relay: IrohRelayConfig,
        timeout: Duration,
    ) -> Result<PairedPeerRecord> {
        Self::pair_with_token_relay_only(store, token, device_label, relay, false, timeout).await
    }

    /// Complete zero-account mutual Ed25519 pairing with explicit `relay_only` control.
    pub async fn pair_with_token_relay_only(
        store: &RemoteHostStore,
        token: &PairingToken,
        device_label: &str,
        relay: IrohRelayConfig,
        relay_only: bool,
        timeout: Duration,
    ) -> Result<PairedPeerRecord> {
        Self::pair_with_role_and_mobile(
            store,
            token,
            device_label,
            PeerRole::Standard,
            None,
            relay,
            relay_only,
            timeout,
        )
        .await
    }

    /// Complete zero-account mutual Ed25519 pairing as an `owner_mobile` device (`alan-ios`),
    /// transferring the APNs device token and per-pair `wake_secret` over the encrypted pairing stream.
    pub async fn pair_mobile_with_token(
        store: &RemoteHostStore,
        token: &PairingToken,
        device_label: &str,
        mobile: MobilePairingCredentials,
        relay: IrohRelayConfig,
        timeout: Duration,
    ) -> Result<PairedPeerRecord> {
        mobile.validate()?;
        Self::pair_with_role_and_mobile(
            store,
            token,
            device_label,
            PeerRole::OwnerMobile,
            Some(mobile),
            relay,
            false,
            timeout,
        )
        .await
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "internal pairing helper shared by standard and mobile flows"
    )]
    pub(super) async fn pair_with_role_and_mobile(
        store: &RemoteHostStore,
        token: &PairingToken,
        device_label: &str,
        role: PeerRole,
        mobile: Option<MobilePairingCredentials>,
        relay: IrohRelayConfig,
        relay_only: bool,
        timeout: Duration,
    ) -> Result<PairedPeerRecord> {
        let secret_key = store.load_or_create_secret_key()?;
        let dest_addr = token.to_endpoint_addr()?;
        let deadline = tokio::time::Instant::now() + timeout;

        let (endpoint, conn) = connect_with_relay_fallback(
            secret_key,
            dest_addr,
            ALPN_PAIR_V1,
            &relay,
            relay_only,
            &token.host_node_id,
            timeout,
        )
        .await?;

        let result = tokio::time::timeout_at(deadline, async {
            let remote_id = conn.remote_id().to_string();
            ensure!(
                remote_id == token.host_node_id,
                "remote NodeId mismatch during pairing (expected {}, got {remote_id})",
                token.host_node_id
            );

            let local_addr = endpoint.addr();
            let (apns_token, wake_secret, wake_bridge_url) = match mobile {
                Some(creds) => (
                    Some(creds.apns_token),
                    Some(creds.wake_secret),
                    creds.wake_bridge_url,
                ),
                None => (None, None, None),
            };
            let request = PairRequest {
                secret: token.pairing_nonce.clone(),
                device_label: device_label.trim().to_string(),
                relay_url: local_addr.relay_urls().next().map(ToString::to_string),
                direct_addrs: local_addr.ip_addrs().map(ToString::to_string).collect(),
                role,
                apns_token,
                wake_secret,
                wake_bridge_url,
            };

            let (mut send, mut recv) = conn
                .open_bi()
                .await
                .context("open pairing stream on alan/pair/1")?;
            let encoded = serde_json::to_vec(&request).context("serialize PairRequest")?;
            send.write_all(&encoded)
                .await
                .context("write PairRequest")?;
            send.finish().context("finish PairRequest stream")?;

            let mut resp_bytes = Vec::new();
            (&mut recv)
                .take(MAX_PAIR_FRAME_BYTES as u64)
                .read_to_end(&mut resp_bytes)
                .await
                .context("read PairResponse")?;
            let response: PairResponse =
                serde_json::from_slice(&resp_bytes).context("parse PairResponse")?;
            if !response.accepted {
                let msg = response
                    .error
                    .unwrap_or_else(|| "pairing rejected by host".to_string());
                anyhow::bail!("{msg}");
            }

            let record = PairedPeerRecord {
                peer_id: remote_id,
                device_label: response
                    .host_label
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| token.host_node_id.clone()),
                relay_url: token.relay_hint.clone(),
                direct_addrs: token.direct_addrs.clone(),
                paired_at: now_unix_rfc3339(),
                last_seen_at: Some(now_unix_rfc3339()),
                role: PeerRole::Standard,
                apns_token: None,
                wake_secret: None,
                wake_bridge_url: None,
            };
            store.upsert_peer(record.clone())?;
            Ok(record)
        })
        .await;

        endpoint.close().await;
        match result {
            Ok(inner) => inner,
            Err(_) => Err(RemoteHostOffline {
                peer: token.host_node_id.clone(),
                reason: format!("pairing timed out after {}s", timeout.as_secs()),
            }
            .into()),
        }
    }

    /// Connect to a paired remote peer over `alan/ap/1`, complete `/srv/remote-access`
    /// handoff (or reattach `reattach_lease_id`), and return the live `aP` namespace root.
    pub async fn connect_peer(
        store: &RemoteHostStore,
        peer_selector: &str,
        relay: IrohRelayConfig,
        reattach_lease_id: Option<&str>,
        timeout: Duration,
    ) -> Result<RemoteAttachedNamespace> {
        Self::connect_peer_with_relay_only(
            store,
            peer_selector,
            relay,
            false,
            reattach_lease_id,
            timeout,
        )
        .await
    }

    /// Connect to a paired remote peer over `alan/ap/1` with explicit `relay_only` control.
    pub async fn connect_peer_with_relay_only(
        store: &RemoteHostStore,
        peer_selector: &str,
        relay: IrohRelayConfig,
        relay_only: bool,
        reattach_lease_id: Option<&str>,
        timeout: Duration,
    ) -> Result<RemoteAttachedNamespace> {
        let peer = store
            .find_peer(peer_selector)?
            .with_context(|| {
                format!(
                    "paired peer `{peer_selector}` not found in Host Store; run `alan remote pair --join <TOKEN>` first"
                )
            })?;
        let dest_addr = peer_record_to_endpoint_addr(&peer)?;
        Self::connect_endpoint_addr_with_relay_only(
            store,
            dest_addr,
            &peer.device_label,
            relay,
            relay_only,
            reattach_lease_id,
            timeout,
        )
        .await
    }

    /// Connect directly to an explicit `EndpointAddr` over `alan/ap/1` (used by `connect_peer` and tests).
    pub async fn connect_endpoint_addr(
        store: &RemoteHostStore,
        dest_addr: EndpointAddr,
        device_label: &str,
        relay: IrohRelayConfig,
        reattach_lease_id: Option<&str>,
        timeout: Duration,
    ) -> Result<RemoteAttachedNamespace> {
        Self::connect_endpoint_addr_with_relay_only(
            store,
            dest_addr,
            device_label,
            relay,
            false,
            reattach_lease_id,
            timeout,
        )
        .await
    }

    async fn connect_endpoint_addr_with_relay_only(
        store: &RemoteHostStore,
        dest_addr: EndpointAddr,
        device_label: &str,
        relay: IrohRelayConfig,
        relay_only: bool,
        reattach_lease_id: Option<&str>,
        timeout: Duration,
    ) -> Result<RemoteAttachedNamespace> {
        let secret_key = store.load_or_create_secret_key()?;
        let peer_id_str = dest_addr.id.to_string();
        let deadline = tokio::time::Instant::now() + timeout;

        let (endpoint, conn) = connect_with_relay_fallback(
            secret_key,
            dest_addr,
            ALPN_AP_V1,
            &relay,
            relay_only,
            device_label,
            timeout,
        )
        .await?;

        let connect_result = tokio::time::timeout_at(deadline, async {
            let transport_path = classify_transport_path(&conn);

            let (lease_id, entry_pid) = match reattach_lease_id {
                Some(existing_lease) => {
                    let pid = verify_reattachable_lease(&conn, existing_lease).await?;
                    (existing_lease.to_string(), pid)
                }
                None => {
                    let receipt = perform_remote_bootstrap(&conn).await?;
                    (receipt.lease_id, receipt.entry_pid)
                }
            };

            let (mut attach_send, attach_recv) = conn
                .open_bi()
                .await
                .context("open attach stream on alan/ap/1")?;
            attach_send
                .write_all(format!("attach {lease_id}\n").as_bytes())
                .await
                .context("write attach header")?;
            attach_send.flush().await.context("flush attach header")?;
            let mut attach_reader = BufReader::new(attach_recv);
            let status_line = read_stream_header(&mut attach_reader).await?;
            ensure!(
                status_line == "ok",
                "remote lease attachment rejected: {status_line}"
            );

            let imported = Arc::new(ImportedFileServer::new(attach_reader, attach_send));
            let root = InProcessTransport::new(imported);

            Ok::<_, anyhow::Error>(RemoteAttachedNamespace {
                peer_id: peer_id_str.clone(),
                device_label: device_label.to_string(),
                lease_id,
                entry_pid,
                transport_path,
                root,
                connection: conn,
                endpoint: endpoint.clone(),
                relay_only,
            })
        })
        .await;

        match connect_result {
            Ok(Ok(attached)) => Ok(attached),
            Ok(Err(error)) => {
                endpoint.close().await;
                Err(error)
            }
            Err(_) => {
                endpoint.close().await;
                Err(RemoteHostOffline {
                    peer: device_label.to_string(),
                    reason: format!("connection timed out after {}s", timeout.as_secs()),
                }
                .into())
            }
        }
    }
}
