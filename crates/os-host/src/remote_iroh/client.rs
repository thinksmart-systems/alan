//! Client-side Iroh QUIC pairing and remote `aP` attachment over `alan/pair/1` and `alan/ap/1`.

use std::sync::Arc;
use std::time::Duration;

use alan_ap::{ImportedFileServer, InProcessTransport};
use anyhow::{Context, Result, ensure};
use iroh::endpoint::{Connection, VarInt};
use iroh::{Endpoint, EndpointAddr};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};

use super::dial::{
    connect_with_relay_fallback, perform_remote_bootstrap, verify_reattachable_lease,
};
use super::pairing::{MobilePairingCredentials, PairRequest, PairResponse, PairingToken};
use super::store::{
    PairedPeerRecord, PeerRole, RemoteHostStore, classify_transport_path, now_unix_rfc3339,
    peer_record_to_endpoint_addr,
};
use super::transport::{MAX_PAIR_FRAME_BYTES, RemoteHostOffline};
use super::{ALPN_AP_V1, ALPN_PAIR_V1, IrohRelayConfig, read_stream_header};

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
        let secret_key = store.load_or_create_secret_key_async().await?;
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
            store.upsert_peer_async(record.clone()).await?;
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
            .find_peer_async(peer_selector.to_string())
            .await?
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
        let secret_key = store.load_or_create_secret_key_async().await?;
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
