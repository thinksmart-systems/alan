//! Pure-Rust M2 Iroh `aP` client and zero-account mobile pairing protocol.
//!
//! Speaks `alan/pair/1` (with M3 `owner_mobile`, `apns_token`, `wake_secret`,
//! and `wake_bridge_url` fields) and `alan/ap/1` (`bootstrap` -> `/new/clone`
//! -> `handoff` and `/leases/<lease_id>/{status,pid}` -> `attach <lease_id>`).

use std::collections::HashMap;
use std::fmt;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;

use alan_ap::{ErrorCode, ImportedFileServer, InProcessTransport};
use alan_shell::Shell;
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use iroh::endpoint::{Connection, VarInt, presets};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, RelayUrl, SecretKey, TransportAddr};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use crate::platform_ios::validate_apns_token;

/// ALPN for raw `aP` remote attachment streams over Iroh QUIC.
pub const ALPN_AP_V1: &[u8] = b"alan/ap/1";

/// ALPN for short-lived single-use zero-account mutual Ed25519 pairing.
pub const ALPN_PAIR_V1: &[u8] = b"alan/pair/1";

/// Prefix for QR-encoded pairing tokens issued by `Alan.app` or `alan remote pair`.
pub const PAIR_TOKEN_PREFIX: &str = "alan-pair-v1:";

const MAX_PAIR_FRAME_BYTES: usize = 16 * 1024;
const MAX_STREAM_HEADER_BYTES: usize = 512;
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const RELAY_FALLBACK_GRACE: Duration = Duration::from_secs(3);

/// Peer authorization role in the host's allowlist (matches M3 Section 1 contract).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerRole {
    #[default]
    Standard,
    OwnerMobile,
}

/// Wire request sent by `alan-ios` on `alan/pair/1`.
///
/// `apns_token` and `wake_secret` are redacted in `Debug` output so secrets never
/// enter logs.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobilePairRequest {
    /// One-time secret scanned from the host's `alan-pair-v1:...` QR code.
    pub secret: String,
    /// Human-readable label for this iPhone (e.g., `"Morris iPhone"`).
    pub device_label: String,
    /// Optional relay URL hint for the joining device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    /// Optional direct addresses for the joining device.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub direct_addrs: Vec<String>,
    /// Explicit mobile owner role enabling biometric-gated human-only Yields.
    #[serde(default)]
    pub role: PeerRole,
    /// Optional hex-encoded APNs device token (64..=256 hex chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apns_token: Option<String>,
    /// Optional freshly generated per-pair wake secret (>= 32 chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_secret: Option<String>,
    /// Optional stateless APNs wake bridge URL (e.g. `https://wake.alan.example/v1/wake`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_bridge_url: Option<String>,
}

impl fmt::Debug for MobilePairRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MobilePairRequest")
            .field("secret", &"<redacted>")
            .field("device_label", &self.device_label)
            .field("relay_url", &self.relay_url)
            .field("direct_addrs", &self.direct_addrs)
            .field("role", &self.role)
            .field(
                "apns_token",
                &self.apns_token.as_ref().map(|_| "<redacted>"),
            )
            .field(
                "wake_secret",
                &self.wake_secret.as_ref().map(|_| "<redacted>"),
            )
            .field("wake_bridge_url", &self.wake_bridge_url)
            .finish()
    }
}

impl MobilePairRequest {
    /// Build a validated `owner_mobile` pairing request carrying a bridge-provisioned
    /// device-bound `wake_secret` capability (`wk1.<nonce>.<hmac>`).
    pub fn for_owner_mobile(
        secret: String,
        device_label: String,
        apns_token: Option<String>,
        wake_secret: Option<String>,
        wake_bridge_url: Option<String>,
    ) -> Result<Self> {
        let validated_token = match apns_token {
            Some(token) => Some(validate_apns_token(&token)?),
            None => None,
        };
        let validated_secret = match (validated_token.is_some(), wake_secret) {
            (true, Some(secret)) => {
                let trimmed = secret.trim();
                ensure!(
                    trimmed.starts_with("wk1.") && trimmed.len() >= 32,
                    "wake_secret must be a bridge-provisioned wk1 capability token"
                );
                Some(trimmed.to_string())
            }
            (true, None) => {
                anyhow::bail!(
                    "owner_mobile pairing with apns_token requires a bridge-provisioned wake_secret"
                );
            }
            (false, _) => None,
        };
        Ok(Self {
            secret,
            device_label,
            relay_url: None,
            direct_addrs: Vec::new(),
            role: PeerRole::OwnerMobile,
            apns_token: validated_token,
            wake_secret: validated_secret,
            wake_bridge_url,
        })
    }
}

/// Wire response returned by the Mac host on `alan/pair/1`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairResponse {
    pub accepted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Parsed `alan-pair-v1:<host_node_id>:<one_time_secret>:<relay_hint>[:<direct_addrs>]` token.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingToken {
    pub host_node_id: String,
    pub one_time_secret: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub direct_addrs: Vec<String>,
}

impl PairingToken {
    /// Parse a QR-scanned `alan-pair-v1:...` string.
    pub fn parse(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        let body = trimmed
            .strip_prefix(PAIR_TOKEN_PREFIX)
            .with_context(|| format!("pairing token must start with `{PAIR_TOKEN_PREFIX}`"))?;
        let parts: Vec<&str> = body.split(':').collect();
        ensure!(
            parts.len() == 3 || parts.len() == 4,
            "invalid pairing token format; expected `{PAIR_TOKEN_PREFIX}<node_id>:<secret>:<relay_hint>`"
        );
        let host_node_id = parts[0].trim();
        let _: EndpointId = host_node_id
            .parse()
            .with_context(|| format!("invalid host NodeId `{host_node_id}`"))?;
        let one_time_secret = parts[1].trim();
        ensure!(
            one_time_secret.len() >= 32 && one_time_secret.chars().all(|c| c.is_ascii_hexdigit()),
            "pairing token secret must be at least 32 hex characters"
        );
        let relay_hint = if parts[2].trim().is_empty() {
            None
        } else {
            let decoded = percent_decode(parts[2].trim())?;
            let _: RelayUrl = decoded
                .parse()
                .with_context(|| format!("invalid relay hint `{decoded}`"))?;
            Some(decoded)
        };
        let mut direct_addrs = Vec::new();
        if let Some(raw_addrs) = parts.get(3)
            && !raw_addrs.trim().is_empty()
        {
            for item in raw_addrs.split(',') {
                let decoded = percent_decode(item.trim())?;
                let _: SocketAddr = decoded
                    .parse()
                    .with_context(|| format!("invalid direct addr `{decoded}`"))?;
                direct_addrs.push(decoded);
            }
        }
        Ok(Self {
            host_node_id: host_node_id.to_string(),
            one_time_secret: one_time_secret.to_string(),
            relay_hint,
            direct_addrs,
        })
    }

    /// Convert this token into a dialable `iroh::EndpointAddr`.
    pub fn to_endpoint_addr(&self) -> Result<EndpointAddr> {
        let id: EndpointId = self.host_node_id.parse().context("parse host NodeId")?;
        let mut addr = EndpointAddr::new(id);
        if let Some(relay) = &self.relay_hint {
            let url: RelayUrl = relay.parse().context("parse relay hint")?;
            addr = addr.with_relay_url(url);
        }
        for raw_sock in &self.direct_addrs {
            let sock: SocketAddr = raw_sock.parse().context("parse direct socket addr")?;
            addr = addr.with_ip_addr(sock);
        }
        Ok(addr)
    }
}

/// Stored metadata for a paired Mac host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedHost {
    pub peer_id: String,
    pub host_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub direct_addrs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_bridge_url: Option<String>,
}

impl PairedHost {
    /// Convert stored peer routing hints into an `iroh::EndpointAddr`.
    pub fn to_endpoint_addr(&self) -> Result<EndpointAddr> {
        let id: EndpointId = self
            .peer_id
            .parse()
            .with_context(|| format!("invalid stored peer NodeId `{}`", self.peer_id))?;
        let mut addr = EndpointAddr::new(id);
        if let Some(raw_relay) = &self.relay_url {
            let url: RelayUrl = raw_relay
                .parse()
                .with_context(|| format!("invalid relay URL `{raw_relay}`"))?;
            addr = addr.with_relay_url(url);
        }
        for raw_sock in &self.direct_addrs {
            if let Ok(sock) = raw_sock.parse::<SocketAddr>() {
                addr = addr.with_ip_addr(sock);
            }
        }
        Ok(addr)
    }
}

/// Observable transport connection status rendered truthfully in the mobile chrome.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TransportState {
    #[default]
    Disconnected,
    Connecting,
    Connected {
        transport_path: String,
    },
    Suspended {
        lease_id: String,
    },
    Offline {
        reason: String,
    },
}

/// Caller-held lease and stream offset state preserved across iOS background/foreground cycles.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LeaseSessionState {
    pub peer_id: Option<String>,
    pub lease_id: Option<String>,
    pub entry_pid: Option<u64>,
    pub transport_state: TransportState,
    /// Caller-held `io/output` byte offsets per agent path so foreground reattach never replays.
    pub stream_offsets: HashMap<String, u64>,
}

/// Live attached remote `aP` namespace returned by a `RemoteNamespaceConnector`.
pub struct RemoteAttachment {
    pub peer_id: String,
    pub lease_id: String,
    pub entry_pid: u64,
    pub transport_path: String,
    pub shell: Shell,
    disconnect_hook: Option<Box<dyn FnOnce() + Send + Sync>>,
}

impl RemoteAttachment {
    /// Create a live attachment handle with an optional transport suspension callback.
    pub fn new(
        peer_id: String,
        lease_id: String,
        entry_pid: u64,
        transport_path: String,
        shell: Shell,
        disconnect_hook: Option<Box<dyn FnOnce() + Send + Sync>>,
    ) -> Self {
        Self {
            peer_id,
            lease_id,
            entry_pid,
            transport_path,
            shell,
            disconnect_hook,
        }
    }

    /// Cleanly suspend the underlying transport without revoking the server-side lease.
    pub fn suspend(mut self) {
        if let Some(hook) = self.disconnect_hook.take() {
            hook();
        }
    }
}

impl Drop for RemoteAttachment {
    fn drop(&mut self) {
        if let Some(hook) = self.disconnect_hook.take() {
            hook();
        }
    }
}

/// Replaceable transport connector trait (implemented by `IrohApConnector` in production
/// and in-memory test harnesses for deterministic headless verification).
#[async_trait]
pub trait RemoteNamespaceConnector: Send + Sync {
    /// Complete zero-account mutual Ed25519 pairing with a host using its QR token.
    async fn pair(
        &self,
        device_key_seed: [u8; 32],
        token: &PairingToken,
        request: MobilePairRequest,
    ) -> Result<PairedHost>;

    /// Provision a device-bound `wk1.<nonce>.<hmac>` wake capability token from the
    /// stateless APNs wake bridge (`POST /v1/register`) for `apns_token`, returning
    /// `Ok(None)` when optional wake-bridge registration is not configured on the device.
    async fn provision_wake_secret(
        &self,
        apns_token: &str,
        wake_bridge_url: &str,
    ) -> Result<Option<String>>;

    /// Connect to a paired host over `alan/ap/1`, either bootstrapping a fresh lease
    /// or reattaching an existing `lease_id` via `/leases/<id>/{status,pid}`.
    async fn attach(
        &self,
        device_key_seed: [u8; 32],
        host: &PairedHost,
        reattach_lease_id: Option<&str>,
    ) -> Result<RemoteAttachment>;
}

/// Pure-Rust Iroh QUIC `aP` connector matching M2 (`crates/os-host/src/remote_iroh/`).
#[derive(Clone, Debug)]
pub struct IrohApConnector {
    // Only live connections pin the endpoint. Never register the same phone
    // twice at its relay, or close a sibling's transport on a single failure.
    endpoint: Arc<tokio::sync::Mutex<std::sync::Weak<Endpoint>>>,
    pub timeout: Duration,
    pub use_default_relay: bool,
    /// Optional app-configured registration secret for `POST /v1/register` on the
    /// stateless APNs wake bridge (persisted `0600` in Application Support on iOS).
    pub wake_register_secret: Option<String>,
}

impl Default for IrohApConnector {
    fn default() -> Self {
        Self {
            endpoint: Default::default(),
            timeout: DEFAULT_CONNECT_TIMEOUT,
            use_default_relay: true,
            wake_register_secret: None,
        }
    }
}

#[derive(Serialize, Default)]
struct BootstrapRequestPayload {}

#[derive(Deserialize)]
struct HandoffReceiptPayload {
    lease_id: String,
    entry_pid: u64,
}

/// Validate and normalize the stateless wake bridge registration URL, requiring `https://`
/// (allowing loopback `http://` only under `#[cfg(test)]`).
pub(crate) fn validate_wake_register_url(wake_bridge_url: &str) -> Result<String> {
    validate_wake_register_url_with_loopback(wake_bridge_url, cfg!(test))
}

pub(crate) fn validate_wake_register_url_with_loopback(
    wake_bridge_url: &str,
    allow_loopback_http: bool,
) -> Result<String> {
    let trimmed = wake_bridge_url.trim();
    ensure!(!trimmed.is_empty(), "wake_bridge_url must not be empty");
    let register_url = if let Some(base) = trimmed.strip_suffix("/v1/wake") {
        format!("{base}/v1/register")
    } else {
        format!("{}/v1/register", trimmed.trim_end_matches('/'))
    };
    let parsed = reqwest::Url::parse(&register_url)
        .with_context(|| format!("invalid wake_bridge_url `{trimmed}`"))?;
    let is_https = parsed.scheme() == "https";
    let is_loopback_http = allow_loopback_http
        && parsed.scheme() == "http"
        && matches!(
            parsed.host_str(),
            Some("127.0.0.1") | Some("localhost") | Some("[::1]") | Some("::1")
        );
    ensure!(
        is_https || is_loopback_http,
        "wake_bridge_url must use https://"
    );
    ensure!(
        parsed.username().is_empty() && parsed.password().is_none(),
        "wake_bridge_url must not contain embedded credentials"
    );
    Ok(register_url)
}

#[async_trait]
impl RemoteNamespaceConnector for IrohApConnector {
    async fn provision_wake_secret(
        &self,
        apns_token: &str,
        wake_bridge_url: &str,
    ) -> Result<Option<String>> {
        #[derive(Deserialize)]
        struct RegisterResponse {
            wake_secret: String,
        }

        let register_url = validate_wake_register_url(wake_bridge_url)?;
        let Some(register_secret) = self
            .wake_register_secret
            .clone()
            .or_else(|| {
                let path = crate::platform_ios::default_wake_config_path();
                std::fs::read_to_string(path)
                    .ok()
                    .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
                    .and_then(|v| {
                        v.get("register_secret")
                            .and_then(|s| s.as_str())
                            .map(str::to_string)
                    })
            })
            .or_else(|| std::env::var("ALAN_WAKE_REGISTER_SECRET").ok())
            .filter(|s| !s.trim().is_empty())
        else {
            return Ok(None);
        };
        crate::ota_update::ensure_crypto_provider();
        let client = reqwest::Client::builder()
            .timeout(self.timeout)
            .build()
            .context("build HTTP client for wake bridge registration")?;
        let resp = client
            .post(&register_url)
            .bearer_auth(register_secret.trim())
            .json(&serde_json::json!({ "apns_token": apns_token }))
            .send()
            .await
            .context("contact stateless APNs wake bridge /v1/register")?;
        ensure!(
            resp.status().is_success(),
            "wake bridge /v1/register rejected registration with HTTP {}",
            resp.status().as_u16()
        );
        let body: RegisterResponse = resp
            .json()
            .await
            .context("parse wake bridge /v1/register JSON response")?;
        ensure!(
            body.wake_secret.starts_with("wk1.") && body.wake_secret.len() >= 32,
            "wake bridge returned malformed wake_secret"
        );
        Ok(Some(body.wake_secret))
    }

    async fn pair(
        &self,
        device_key_seed: [u8; 32],
        token: &PairingToken,
        mut request: MobilePairRequest,
    ) -> Result<PairedHost> {
        let secret_key = SecretKey::from_bytes(&device_key_seed);
        let dest_addr = token.to_endpoint_addr()?;
        let (endpoint, conn) = connect_with_relay_fallback(
            &self.endpoint,
            secret_key,
            dest_addr,
            ALPN_PAIR_V1,
            self.use_default_relay,
            "pairing host",
            self.timeout,
        )
        .await
        .context("connect to host over alan/pair/1")?;

        let local_addr = endpoint.addr();
        request.relay_url = local_addr.relay_urls().next().map(ToString::to_string);
        request.direct_addrs = local_addr.ip_addrs().map(ToString::to_string).collect();

        let result = tokio::time::timeout(self.timeout, async {
            let remote_id = conn.remote_id().to_string();
            ensure!(
                remote_id == token.host_node_id,
                "remote NodeId mismatch during pairing"
            );
            let (mut send, mut recv) = conn.open_bi().await.context("open pairing stream")?;
            let encoded = serde_json::to_vec(&request).context("serialize MobilePairRequest")?;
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
            ensure!(
                response.accepted,
                "{}",
                response
                    .error
                    .unwrap_or_else(|| "pairing rejected by host".to_string())
            );
            Ok(PairedHost {
                peer_id: remote_id,
                host_label: response
                    .host_label
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| token.host_node_id.clone()),
                relay_url: token.relay_hint.clone(),
                direct_addrs: token.direct_addrs.clone(),
                wake_bridge_url: request.wake_bridge_url.clone(),
            })
        })
        .await;

        conn.close(VarInt::from_u32(0), b"pair_complete");
        match result {
            Ok(inner) => inner,
            Err(_) => anyhow::bail!("pairing timed out after {}s", self.timeout.as_secs()),
        }
    }

    async fn attach(
        &self,
        device_key_seed: [u8; 32],
        host: &PairedHost,
        reattach_lease_id: Option<&str>,
    ) -> Result<RemoteAttachment> {
        let secret_key = SecretKey::from_bytes(&device_key_seed);
        let dest_addr = host.to_endpoint_addr()?;
        let (endpoint, conn) = connect_with_relay_fallback(
            &self.endpoint,
            secret_key,
            dest_addr,
            ALPN_AP_V1,
            self.use_default_relay,
            &host.host_label,
            self.timeout,
        )
        .await
        .with_context(|| format!("connect to remote host `{}`", host.host_label))?;

        let connect_result = tokio::time::timeout(self.timeout, async {
            let transport_path = classify_transport_path(&conn);
            let (lease_id, entry_pid) = match reattach_lease_id {
                Some(existing) => {
                    let pid = verify_reattachable_lease(&conn, existing).await?;
                    (existing.to_string(), pid)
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
            let shell = Shell::new(InProcessTransport::new(imported));
            // The notification prompt and the host's registration call may
            // outlive the handshake. Never delay opening the live namespace.
            #[cfg(target_os = "ios")]
            tokio::spawn(register_wake_on_attach(conn.clone()));
            let conn_close = conn.clone();
            let keep_alive = endpoint;
            let hook: Box<dyn FnOnce() + Send + Sync> = Box::new(move || {
                conn_close.close(VarInt::from_u32(0), b"ios_background_suspend");
                drop(keep_alive);
            });

            Ok::<_, anyhow::Error>(RemoteAttachment::new(
                host.peer_id.clone(),
                lease_id,
                entry_pid,
                transport_path,
                shell,
                Some(hook),
            ))
        })
        .await;

        match connect_result {
            Ok(Ok(attached)) => Ok(attached),
            Ok(Err(err)) => Err(err),
            Err(_) => {
                anyhow::bail!(
                    "remote host `{}` timed out after {}s",
                    host.host_label,
                    self.timeout.as_secs()
                )
            }
        }
    }
}

#[cfg(target_os = "ios")]
async fn register_wake_on_attach(conn: Connection) {
    let register = async {
        let Some(token) = crate::platform_ios::await_apns_registration().await else {
            return;
        };
        let result = tokio::time::timeout(Duration::from_secs(10), async {
            let (mut send, mut recv) = conn.open_bi().await?;
            send.write_all(&wake_registration_header(&token)?).await?;
            send.finish()?;
            let reply = recv.read_to_end(MAX_STREAM_HEADER_BYTES).await?;
            ensure!(reply == b"ok\n", "host did not enable wake notifications");
            Ok::<_, anyhow::Error>(())
        })
        .await;
        if !matches!(result, Ok(Ok(()))) {
            tracing::warn!("wake registration unavailable; ordinary attachment is unaffected");
        }
    };
    tokio::select! {
        biased;
        _ = conn.closed() => {},
        _ = register => {},
    }
}

#[cfg(any(target_os = "ios", test))]
pub(crate) fn wake_registration_header(token: &str) -> Result<Vec<u8>> {
    let token = validate_apns_token(token)?;
    Ok(format!("wake-register {token}\n").into_bytes())
}

async fn perform_remote_bootstrap(conn: &Connection) -> Result<HandoffReceiptPayload> {
    let (mut send, recv) = conn
        .open_bi()
        .await
        .context("open bootstrap stream on alan/ap/1")?;
    send.write_all(b"bootstrap\n").await?;
    send.flush().await?;
    let mut reader = BufReader::new(recv);
    let status_line = read_stream_header(&mut reader).await?;
    ensure!(
        status_line == "ok",
        "remote bootstrap stream rejected: {status_line}"
    );
    let imported = Arc::new(ImportedFileServer::new(reader, send));
    let shell = Shell::new(InProcessTransport::new(imported));

    let raw_id = shell
        .cat("/new/clone")
        .await
        .map_err(|code| anyhow::anyhow!("remote /new/clone failed: {code:?}"))?;
    let bootstrap_id = String::from_utf8(raw_id)?.trim().to_string();
    ensure!(
        !bootstrap_id.is_empty(),
        "empty bootstrap id from /new/clone"
    );

    let req_bytes = serde_json::to_vec(&BootstrapRequestPayload::default())?;
    shell
        .write(&format!("/new/{bootstrap_id}/request"), &req_bytes)
        .await
        .map_err(|code| anyhow::anyhow!("write bootstrap request failed: {code:?}"))?;
    let receipt_bytes = shell
        .cat(&format!("/new/{bootstrap_id}/handoff"))
        .await
        .map_err(|code| anyhow::anyhow!("remote handoff failed: {code:?}"))?;
    serde_json::from_slice(&receipt_bytes).context("parse RemoteHandoffReceipt")
}

async fn verify_reattachable_lease(conn: &Connection, lease_id: &str) -> Result<u64> {
    let (mut send, recv) = conn
        .open_bi()
        .await
        .context("open bootstrap stream for lease discovery")?;
    send.write_all(b"bootstrap\n").await?;
    send.flush().await?;
    let mut reader = BufReader::new(recv);
    let status_line = read_stream_header(&mut reader).await?;
    ensure!(
        status_line == "ok",
        "remote bootstrap stream rejected: {status_line}"
    );
    let imported = Arc::new(ImportedFileServer::new(reader, send));
    let shell = Shell::new(InProcessTransport::new(imported));
    // A retained terminal lease still has a readable pid. Read both files on
    // this bootstrap stream without adding another round trip on the relay.
    let status_path = format!("/leases/{lease_id}/status");
    let pid_path = format!("/leases/{lease_id}/pid");
    let (status, pid) = tokio::join!(shell.cat(&status_path), shell.cat(&pid_path));
    checked_lease_pid(status, pid)
}

fn checked_lease_pid(
    status: Result<Vec<u8>, ErrorCode>,
    pid: Result<Vec<u8>, ErrorCode>,
) -> Result<u64> {
    if matches!(pid, Err(ErrorCode::NoAccess)) {
        anyhow::bail!("remote lease access denied: NoAccess");
    }
    match status {
        Ok(bytes) => match bytes.trim_ascii() {
            b"active" | b"detached" => {}
            b"expired" => anyhow::bail!("remote lease expired"),
            b"revoked" => anyhow::bail!("remote lease revoked"),
            _ => anyhow::bail!("invalid remote lease status"),
        },
        // A peer without a status file still needs the pid and Host attach checks.
        Err(ErrorCode::NotFound) => {}
        Err(code) => anyhow::bail!("remote lease status unavailable: {code:?}"),
    }
    let raw_pid = pid.map_err(|code| anyhow::anyhow!("remote lease not reattachable: {code:?}"))?;
    String::from_utf8(raw_pid)?
        .trim()
        .parse::<u64>()
        .context("parse lease entry_pid")
}

async fn build_client_endpoint(
    secret_key: SecretKey,
    use_default_relay: bool,
    disable_ip_transports: bool,
) -> Result<Endpoint> {
    let (mut builder, relay_mode) = if use_default_relay {
        (Endpoint::builder(presets::N0), RelayMode::Default)
    } else {
        (
            Endpoint::builder(presets::Minimal)
                .clear_ip_transports()
                .bind_addr(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
                .context("bind localhost UDP socket")?,
            RelayMode::Disabled,
        )
    };
    if disable_ip_transports && use_default_relay {
        builder = builder.clear_ip_transports();
    }
    builder
        .secret_key(secret_key)
        .relay_mode(relay_mode)
        .bind()
        .await
        .context("bind Iroh client endpoint")
}

fn relay_only_endpoint_addr(addr: &EndpointAddr) -> Option<EndpointAddr> {
    let mut relays = addr.relay_urls().peekable();
    relays.peek()?;
    let mut out = EndpointAddr::new(addr.id);
    for relay in relays {
        out = out.with_relay_url(relay.clone());
    }
    Some(out)
}

async fn connect_with_relay_fallback(
    pool: &tokio::sync::Mutex<std::sync::Weak<Endpoint>>,
    secret_key: SecretKey,
    dest_addr: EndpointAddr,
    alpn: &[u8],
    use_default_relay: bool,
    peer_label: &str,
    timeout: Duration,
) -> Result<(Arc<Endpoint>, Connection)> {
    let relay_addr = if use_default_relay {
        relay_only_endpoint_addr(&dest_addr)
    } else {
        None
    };
    let has_direct_addrs = dest_addr.ip_addrs().next().is_some();
    let can_fallback = has_direct_addrs && relay_addr.is_some();

    let primary_timeout = if can_fallback {
        timeout.min(RELAY_FALLBACK_GRACE)
    } else {
        timeout
    };

    let primary_ep = {
        let mut slot = pool.lock().await;
        if let Some(ep) = slot.upgrade() {
            ensure!(ep.id() == secret_key.public(), "different device identity");
            ep
        } else {
            let ep = Arc::new(
                build_client_endpoint(secret_key.clone(), use_default_relay, false).await?,
            );
            *slot = Arc::downgrade(&ep);
            ep
        }
    };
    let started = tokio::time::Instant::now();
    match tokio::time::timeout(primary_timeout, primary_ep.connect(dest_addr, alpn)).await {
        Ok(Ok(conn)) => return Ok((primary_ep, conn)),
        Ok(Err(err)) if !can_fallback => {
            return Err(err).with_context(|| format!("connect to `{peer_label}`"));
        }
        Err(_) if !can_fallback => {
            anyhow::bail!(
                "connecting to `{peer_label}` timed out after {}s",
                timeout.as_secs()
            );
        }
        Ok(Err(_)) | Err(_) => {}
    }

    let remaining = timeout.saturating_sub(started.elapsed());
    if remaining.is_zero() {
        anyhow::bail!(
            "connecting to `{peer_label}` timed out after {}s",
            timeout.as_secs()
        );
    }
    let Some(relay_dest) = relay_addr else {
        anyhow::bail!("no relay URL available for `{peer_label}`");
    };
    // Keep direct paths for other machines. When alone, retain the
    // existing hard relay-only retry for broken local routes.
    let relay_ep = {
        let mut slot = pool.lock().await;
        if Arc::strong_count(&primary_ep) == 1 {
            primary_ep.close().await;
            let ep = Arc::new(build_client_endpoint(secret_key, use_default_relay, true).await?);
            *slot = Arc::downgrade(&ep);
            ep
        } else {
            primary_ep
        }
    };
    match tokio::time::timeout(remaining, relay_ep.connect(relay_dest, alpn)).await {
        Ok(Ok(conn)) => Ok((relay_ep, conn)),
        Ok(Err(err)) => Err(err).with_context(|| format!("relay connect to `{peer_label}`")),
        Err(_) => {
            anyhow::bail!(
                "relay connect to `{peer_label}` timed out after {}s",
                timeout.as_secs()
            )
        }
    }
}

fn classify_transport_path(conn: &Connection) -> String {
    let paths = conn.paths();
    if let Some(selected) = paths.iter().find(|p| p.is_selected()) {
        return match selected.remote_addr() {
            TransportAddr::Ip(_) => "direct".to_string(),
            TransportAddr::Relay(_) => "relay".to_string(),
            _ => "other".to_string(),
        };
    }
    "direct".to_string()
}

async fn read_stream_header<R: AsyncBufReadExt + Unpin>(reader: &mut R) -> Result<String> {
    let mut line = String::new();
    let mut limited = reader.take(MAX_STREAM_HEADER_BYTES as u64);
    let read = limited
        .read_line(&mut line)
        .await
        .context("read stream header line")?;
    ensure!(read > 0, "remote stream closed before header");
    ensure!(line.ends_with('\n'), "stream header exceeded max length");
    Ok(line.trim().to_string())
}

fn percent_decode(raw: &str) -> Result<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            ensure!(i + 2 < bytes.len(), "truncated percent-encoding in token");
            let hex_pair = std::str::from_utf8(&bytes[i + 1..i + 3])
                .context("non-UTF8 percent escape in token")?;
            let val = u8::from_str_radix(hex_pair, 16)
                .with_context(|| format!("invalid hex escape `%{hex_pair}` in token"))?;
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).context("invalid UTF-8 in pairing token hint")
}

#[cfg(test)]
#[path = "remote_client_lease_tests.rs"]
mod lease_tests;
