//! Pure-Rust Iroh QUIC server carrying raw `aP` streams (`alan/ap/1`)
//! and single-use mutual Ed25519 pairing (`alan/pair/1`).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use alan_ap::{InProcessTransport, export_file_server};
use alan_service_manager::{
    RemoteAccessService, RemotePeerProvenance, RemoteTransportRevocationHook, RevocationReport,
};
use anyhow::Result;
use async_trait::async_trait;
use iroh::endpoint::{Connection, VarInt};
use iroh::{Endpoint, EndpointAddr, EndpointId};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinHandle;

use super::dial::build_endpoint;
use super::pairing::{PairRequest, PairResponse, PairingToken, PendingPairingRegistry};
use super::sleep_guard::{SleepAssertionGuard, SleepAssertionStatus};
use super::store::{
    PairedPeerRecord, PeerRole, RemoteHostStore, classify_transport_path,
    normalize_dialable_socket, now_unix_rfc3339,
};
use super::wake::{HostWakeDispatcher, WakeDispatchConfig};
use super::{
    ALPN_AP_V1, ALPN_PAIR_V1, ActiveConnections, IrohTransportConfig, RevocationListenerList,
    read_stream_header,
};

pub use super::client::{IrohRemoteClient, RemoteAttachedNamespace};

const QUIC_CLOSE_BAD_ALPN: u32 = 400;
const QUIC_CLOSE_UNAUTHORIZED: u32 = 403;
const QUIC_CLOSE_TIMEOUT: u32 = 408;
const QUIC_CLOSE_BUSY: u32 = 429;
pub(super) const MAX_PAIR_FRAME_BYTES: usize = 16 * 1024;
const MAX_CONCURRENT_PAIRING_HANDLERS: usize = 8;
const PAIRING_HANDLER_TIMEOUT: Duration = Duration::from_secs(10);
const PAIRING_CLOSE_GRACE: Duration = Duration::from_secs(2);
const AP_STREAM_HEADER_TIMEOUT: Duration = Duration::from_secs(10);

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
        self.store
            .remove_peer_async(peer_id.to_string())
            .await
            .map_err(|error| {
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
        let secret_key = store.load_or_create_secret_key_async().await?;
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

    /// Issue a short-lived single-use `alan-pair-v1:...` token authorizing [`PeerRole::Standard`].
    pub fn issue_pairing_token(
        &self,
        ttl: Duration,
        host_label_override: Option<&str>,
    ) -> PairingToken {
        self.issue_pairing_token_for_role(ttl, host_label_override, PeerRole::Standard)
    }

    /// Issue a short-lived single-use `alan-pair-v1:...` token bound strictly to `allowed_role`.
    pub fn issue_pairing_token_for_role(
        &self,
        ttl: Duration,
        host_label_override: Option<&str>,
        allowed_role: PeerRole,
    ) -> PairingToken {
        let label = host_label_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.host_label)
            .to_string();
        let pairing_nonce = self.pairing.issue_with_role(ttl, label, allowed_role);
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
        // The caller may stop polling or drop its future after the allowlist
        // changes. One task drives the entire operation independently.
        let selector = selector.trim().to_owned();
        let store = self.store.clone();
        let service = self.service.clone();
        let active = self.active.clone();
        tokio::spawn(async move {
            let removed = store.remove_peer_async(selector.clone()).await?;
            let peer_id = match &removed {
                Some(record) => record.peer_id.as_str(),
                // A direct NodeId can still have sessions after a prior removal.
                None if selector.parse::<EndpointId>().is_ok() => selector.as_str(),
                None => return Ok(None),
            };
            let report = service.revoke_peer(peer_id).await;
            active.close_peer(peer_id, b"peer revoked");
            Ok(Some(report))
        })
        .await?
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
    let pairing_permits = Arc::new(Semaphore::new(MAX_CONCURRENT_PAIRING_HANDLERS));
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
        let pairing_permits = Arc::clone(&pairing_permits);
        tokio::spawn(async move {
            let conn = match tokio::time::timeout(PAIRING_HANDLER_TIMEOUT, incoming).await {
                Ok(Ok(conn)) => conn,
                Ok(Err(error)) => {
                    tracing::debug!(%error, "incoming Iroh QUIC handshake failed");
                    return;
                }
                Err(_) => {
                    tracing::debug!("incoming Iroh QUIC handshake timed out");
                    return;
                }
            };
            let alpn = conn.alpn().to_vec();
            if alpn == ALPN_PAIR_V1 {
                serve_bounded_pairing_connection(
                    conn,
                    store,
                    pairing,
                    pairing_permits,
                    PAIRING_HANDLER_TIMEOUT,
                    PAIRING_CLOSE_GRACE,
                )
                .await;
            } else if alpn == ALPN_AP_V1 {
                handle_ap_connection(conn, store, service, active).await;
            } else {
                conn.close(VarInt::from_u32(QUIC_CLOSE_BAD_ALPN), b"unsupported alpn");
            }
        });
    }
}

async fn serve_bounded_pairing_connection(
    conn: Connection,
    store: RemoteHostStore,
    pairing: Arc<PendingPairingRegistry>,
    permits: Arc<Semaphore>,
    handler_timeout: Duration,
    close_grace: Duration,
) {
    let Ok(_permit) = permits.try_acquire_owned() else {
        tracing::warn!("rejected pairing connection: max concurrent pairing handlers reached");
        conn.close(VarInt::from_u32(QUIC_CLOSE_BUSY), b"pairing busy");
        return;
    };
    let handle_fut = handle_pairing_connection(conn.clone(), store, pairing, close_grace);
    if tokio::time::timeout(handler_timeout, handle_fut)
        .await
        .is_err()
    {
        tracing::debug!("pairing connection timed out");
        conn.close(VarInt::from_u32(QUIC_CLOSE_TIMEOUT), b"pairing timeout");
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
    let Ok(revoked_peers) = store.filter_disallowed_async(candidate_peers).await else {
        return;
    };
    for peer_id in revoked_peers {
        // Leave the first lease transition to a local worker, but always
        // close connections as soon as the persisted removal is observed.
        if !store.removal_pending(&peer_id) {
            let _ = service.revoke_peer(&peer_id).await;
        }
        active.close_peer(&peer_id, b"peer revoked");
    }
}

async fn handle_pairing_connection(
    conn: Connection,
    store: RemoteHostStore,
    pairing: Arc<PendingPairingRegistry>,
    close_grace: Duration,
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
                Ok((host_label, allowed_role)) => {
                    if req.role != allowed_role {
                        PairResponse {
                            accepted: false,
                            host_label: None,
                            error: Some(format!(
                                "pairing token authorizes role `{}` (requested `{}`)",
                                allowed_role.as_str(),
                                req.role.as_str()
                            )),
                        }
                    } else {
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
                            role: allowed_role,
                            apns_token: req.apns_token.map(|v| v.trim().to_string()),
                            wake_secret: req.wake_secret.map(|v| v.trim().to_string()),
                            // Never persist untrusted peer-supplied wake bridge URL overrides.
                            wake_bridge_url: None,
                        };
                        match store.upsert_peer_async(record).await {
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
    if tokio::time::timeout(close_grace, conn.closed())
        .await
        .is_err()
    {
        conn.close(VarInt::from_u32(0), b"pairing finished");
    }
}

async fn handle_ap_connection(
    conn: Connection,
    store: RemoteHostStore,
    service: Arc<RemoteAccessService>,
    active: ActiveConnections,
) {
    let peer_id = conn.remote_id().to_string();
    let peer_record = match store.find_peer_async(peer_id.clone()).await {
        Ok(Some(record)) if record.peer_id == peer_id => record,
        _ => {
            tracing::warn!(peer_id = %peer_id, "rejected unpaired remote NodeId on alan/ap/1");
            conn.close(VarInt::from_u32(QUIC_CLOSE_UNAUTHORIZED), b"unpaired peer");
            return;
        }
    };

    let _ = store
        .touch_peer_async(peer_id.clone(), now_unix_rfc3339())
        .await;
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
        let paired_at = peer_record.paired_at.clone();
        tokio::spawn(async move {
            // Re-verify allowlist off the async runtime before opening any stream.
            if !store.is_allowed_async(peer_id_check).await.unwrap_or(false) {
                return;
            }
            if let Err(error) = handle_ap_stream_with_timeout(
                service,
                &store,
                &paired_at,
                provenance,
                recv,
                send,
                AP_STREAM_HEADER_TIMEOUT,
            )
            .await
            {
                tracing::debug!(%error, "remote aP stream ended");
            }
        });
    }

    active.unregister(&peer_id, stable_id);
}

async fn handle_ap_stream_with_timeout(
    service: Arc<RemoteAccessService>,
    store: &RemoteHostStore,
    paired_at: &str,
    provenance: RemotePeerProvenance,
    recv: iroh::endpoint::RecvStream,
    mut send: iroh::endpoint::SendStream,
    header_timeout: Duration,
) -> Result<()> {
    let mut reader = BufReader::new(recv);
    let header = tokio::time::timeout(header_timeout, read_stream_header(&mut reader))
        .await
        .map_err(|_| anyhow::anyhow!("timed out reading aP stream header"))??;
    if let Some(token) = header.strip_prefix("wake-register ") {
        let reply = super::wake_register::register(store, &provenance, paired_at, token).await;
        send.write_all(reply).await?;
        send.finish()?;
        return Ok(());
    }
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

#[cfg(test)]
#[path = "transport_tests.rs"]
mod tests;
