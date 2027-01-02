//! Host Store persistence for the Iroh Ed25519 host identity key,
//! mutual Ed25519 paired-peer allowlist, and relay configuration.

use std::collections::BTreeMap;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

pub use alan_service_manager::PeerRole;
use anyhow::{Context, Result, ensure};
use iroh::{EndpointAddr, EndpointId, RelayUrl, SecretKey, TransportAddr};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::HostStorePaths;

const HOST_KEY_FILE: &str = "host_key";
const PEERS_FILE: &str = "peers.json";
const PEERS_LOCK_FILE: &str = "peers.lock";
const CONFIG_FILE: &str = "config.json";
const DEFAULT_WAKE_DEBOUNCE_SECS: u64 = 30;

/// Validate a hex-encoded APNs device token.
pub fn validate_apns_token(token: &str) -> Result<()> {
    let trimmed = token.trim();
    ensure!(
        (64..=256).contains(&trimmed.len()) && trimmed.chars().all(|c| c.is_ascii_hexdigit()),
        "APNs device token must be 64..=256 ASCII hex characters"
    );
    Ok(())
}

/// Validate a per-pair random wake secret.
pub fn validate_wake_secret(secret: &str) -> Result<()> {
    let trimmed = secret.trim();
    ensure!(
        (32..=256).contains(&trimmed.len())
            && trimmed
                .bytes()
                .all(|b| b.is_ascii_graphic() && !b.is_ascii_whitespace()),
        "wake_secret must be 32..=256 non-whitespace ASCII characters"
    );
    Ok(())
}

/// Validate a stateless APNs wake bridge URL (HTTPS required; loopback HTTP allowed only in unit tests).
pub fn validate_wake_bridge_url(raw: &str) -> Result<()> {
    let parsed = Url::parse(raw.trim()).context("invalid wake_bridge_url")?;
    let is_https = parsed.scheme() == "https";
    #[cfg(test)]
    let is_loopback_http = parsed.scheme() == "http"
        && matches!(
            parsed.host_str(),
            Some("127.0.0.1") | Some("localhost") | Some("[::1]") | Some("::1")
        );
    #[cfg(not(test))]
    let is_loopback_http = false;
    ensure!(
        is_https || is_loopback_http,
        "wake_bridge_url must use https://"
    );
    ensure!(
        parsed.username().is_empty() && parsed.password().is_none(),
        "wake_bridge_url must not contain embedded credentials"
    );
    Ok(())
}

/// Persisted allowlist record for one mutually paired peer.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedPeerRecord {
    /// Peer's authenticated Ed25519 `NodeId` (`iroh::EndpointId`).
    pub peer_id: String,
    /// Human-readable device label exchanged during pairing (e.g. `mac-studio`).
    pub device_label: String,
    /// Optional relay URL hint for dialing the peer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    /// Optional direct socket address hints (useful on LAN / loopback).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub direct_addrs: Vec<String>,
    /// RFC-3339 UTC timestamp when pairing completed.
    pub paired_at: String,
    /// Optional RFC-3339 UTC timestamp of last verified connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<String>,
    /// Authorization role (`standard` or `owner_mobile`).
    #[serde(default)]
    pub role: PeerRole,
    /// Optional hex-encoded APNs device token for `owner_mobile` wake signals (stored `0600`, never logged).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apns_token: Option<String>,
    /// Optional per-pair random wake secret for stateless wake bridge auth (stored `0600`, never logged).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_secret: Option<String>,
    /// Optional custom stateless APNs wake bridge URL override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_bridge_url: Option<String>,
}

impl PairedPeerRecord {
    /// Whether this peer holds `owner_mobile` Owner Human Yield authority.
    pub fn is_owner_mobile(&self) -> bool {
        self.role.can_resolve_human_only_yield()
    }

    /// Whether this peer has complete mobile wake credentials (`owner_mobile` + APNs token + wake secret).
    pub fn has_mobile_wake_target(&self) -> bool {
        self.is_owner_mobile() && self.apns_token.is_some() && self.wake_secret.is_some()
    }

    /// Return a redacted copy safe for CLI output or diagnostics (strips `apns_token` and `wake_secret`).
    pub fn redacted(&self) -> Self {
        let mut copy = self.clone();
        copy.apns_token = None;
        copy.wake_secret = None;
        copy
    }
}

impl std::fmt::Debug for PairedPeerRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairedPeerRecord")
            .field("peer_id", &self.peer_id)
            .field("device_label", &self.device_label)
            .field("relay_url", &self.relay_url)
            .field("direct_addrs", &self.direct_addrs)
            .field("paired_at", &self.paired_at)
            .field("last_seen_at", &self.last_seen_at)
            .field("role", &self.role)
            .field(
                "apns_token",
                &self.apns_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "wake_secret",
                &self.wake_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("wake_bridge_url", &self.wake_bridge_url)
            .finish()
    }
}

/// Optional Host Store configuration for remote reachability, relay URLs, and mobile wake dispatch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteHostConfig {
    /// Custom self-hosted `iroh-relay` URLs (empty means Iroh's public default relays).
    #[serde(default)]
    pub relay_urls: Vec<String>,
    /// Acquire a macOS AC sleep-prevention assertion while Remote Reachability is active.
    #[serde(default = "default_true")]
    pub prevent_idle_sleep_on_ac: bool,
    /// Explicit opt-in toggle for dispatching content-free APNs wake signals to paired `owner_mobile` peers.
    #[serde(default)]
    pub wake_notifications_enabled: bool,
    /// Optional default stateless APNs wake bridge URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_bridge_url: Option<String>,
    /// Minimum debounce window in seconds for repeated wake signals on the same Yield/Proposal.
    #[serde(default = "default_wake_debounce_secs")]
    pub wake_debounce_secs: u64,
}

impl Default for RemoteHostConfig {
    fn default() -> Self {
        Self {
            relay_urls: Vec::new(),
            prevent_idle_sleep_on_ac: true,
            wake_notifications_enabled: false,
            wake_bridge_url: None,
            wake_debounce_secs: DEFAULT_WAKE_DEBOUNCE_SECS,
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_wake_debounce_secs() -> u64 {
    DEFAULT_WAKE_DEBOUNCE_SECS
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct PeersFile {
    #[serde(default)]
    peers: BTreeMap<String, PairedPeerRecord>,
}

/// Host Store persistence for remote identity and paired-peer allowlists.
///
/// Stored exclusively under `<Host Store>/remote/` with `0700` directory and
/// `0600` file permissions, outside any Host project directory.
#[derive(Clone, Debug)]
pub struct RemoteHostStore {
    root: PathBuf,
    // Coalesce concurrent reconnects without holding a filesystem lock over HTTP.
    pub(super) wake_registration: Arc<tokio::sync::Mutex<()>>,
    revoking: Arc<Mutex<Vec<String>>>,
}

// The local worker owns the first lease transition and its report. An early
// exit returns any persisted removal to the periodic reconciler.
pub(super) struct PeerRemoval {
    pub(super) peer_id: String,
    revoking: Arc<Mutex<Vec<String>>>,
}

impl Drop for PeerRemoval {
    fn drop(&mut self) {
        let mut pending = self.revoking.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(index) = pending.iter().position(|id| id == &self.peer_id) {
            pending.swap_remove(index);
        }
    }
}

impl RemoteHostStore {
    /// Open or prepare a `RemoteHostStore` at an explicit absolute directory.
    pub fn from_root(root: PathBuf) -> Result<Self> {
        ensure!(
            root.is_absolute(),
            "remote Host Store root must be absolute: {}",
            root.display()
        );
        Ok(Self {
            root,
            wake_registration: Default::default(),
            revoking: Default::default(),
        })
    }

    /// Open the `RemoteHostStore` beneath a `HostStorePaths` instance.
    pub fn from_host_store(host_store: &HostStorePaths) -> Result<Self> {
        Self::from_root(host_store.remote())
    }

    /// Detect the canonical Host Store remote directory.
    pub fn detect() -> Result<Self> {
        let host_store = HostStorePaths::detect()?;
        Self::from_host_store(&host_store)
    }

    /// Root directory of this remote Host Store.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Load the persistent Ed25519 `SecretKey`, generating and saving a fresh one if absent.
    pub fn load_or_create_secret_key(&self) -> Result<SecretKey> {
        let _lock = self.lock_store()?;
        let key_path = self.root.join(HOST_KEY_FILE);
        if key_path.exists() {
            let raw = std::fs::read_to_string(&key_path)
                .with_context(|| format!("read remote host key at {}", key_path.display()))?;
            let bytes = hex::decode(raw.trim()).context("decode hex remote host key")?;
            let arr: [u8; 32] = bytes
                .try_into()
                .map_err(|_| anyhow::anyhow!("remote host key must be 32 bytes"))?;
            return Ok(SecretKey::from_bytes(&arr));
        }

        let key = SecretKey::generate();
        let encoded = format!("{}\n", hex::encode(key.to_bytes()));
        self.write_private_file(&key_path, encoded.as_bytes())?;
        Ok(key)
    }

    /// Return this host's persistent `EndpointId` (`NodeId`), generating a key if absent.
    pub fn node_id(&self) -> Result<EndpointId> {
        Ok(self.load_or_create_secret_key()?.public())
    }

    /// Load optional remote relay/power configuration.
    pub fn load_config(&self) -> Result<RemoteHostConfig> {
        let path = self.root.join(CONFIG_FILE);
        if !path.exists() {
            return Ok(RemoteHostConfig::default());
        }
        let raw = std::fs::read_to_string(&path)
            .with_context(|| format!("read remote config at {}", path.display()))?;
        serde_json::from_str(&raw).context("parse remote config JSON")
    }

    /// Save remote relay/power configuration atomically.
    pub fn save_config(&self, config: &RemoteHostConfig) -> Result<()> {
        let _lock = self.lock_store()?;
        let path = self.root.join(CONFIG_FILE);
        let json = serde_json::to_string_pretty(config).context("serialize remote config")?;
        self.write_private_file(&path, json.as_bytes())
    }

    /// List all paired peers sorted by `peer_id`.
    pub fn list_peers(&self) -> Result<Vec<PairedPeerRecord>> {
        Ok(self.read_peers_file()?.peers.into_values().collect())
    }

    /// List paired `owner_mobile` peers that carry valid wake credentials.
    pub fn owner_mobile_wake_peers(&self) -> Result<Vec<PairedPeerRecord>> {
        Ok(self
            .read_peers_file()?
            .peers
            .into_values()
            .filter(PairedPeerRecord::has_mobile_wake_target)
            .collect())
    }

    /// Check whether `peer_id` is present in the local mutual allowlist.
    pub fn is_allowed(&self, peer_id: &str) -> Result<bool> {
        Ok(self.read_peers_file()?.peers.contains_key(peer_id))
    }

    /// Look up a paired peer by exact `peer_id` or case-insensitive `device_label`.
    pub fn find_peer(&self, selector: &str) -> Result<Option<PairedPeerRecord>> {
        let trimmed = selector.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let peers = self.read_peers_file()?.peers;
        if let Some(record) = peers.get(trimmed) {
            return Ok(Some(record.clone()));
        }
        let matches: Vec<&PairedPeerRecord> = peers
            .values()
            .filter(|record| record.device_label.eq_ignore_ascii_case(trimmed))
            .collect();
        match matches.as_slice() {
            [] => Ok(None),
            [single] => Ok(Some((*single).clone())),
            _ => anyhow::bail!(
                "multiple paired peers match label `{trimmed}`; specify the full peer NodeId"
            ),
        }
    }

    /// Insert or update a mutually paired peer in the local allowlist.
    pub fn upsert_peer(&self, record: PairedPeerRecord) -> Result<()> {
        let _: EndpointId = record
            .peer_id
            .parse()
            .with_context(|| format!("invalid peer NodeId `{}`", record.peer_id))?;
        validate_peer_mobile_fields(&record)?;
        let _lock = self.lock_store()?;
        let mut file = self.read_peers_file()?;
        file.peers.insert(record.peer_id.clone(), record);
        self.write_peers_file(&file)
    }

    fn checked_mobile_peer<'a>(
        &self,
        file: &'a mut PeersFile,
        peer_id: &str,
        paired_at: &str,
    ) -> Result<&'a mut PairedPeerRecord> {
        let config = self.load_config()?;
        ensure!(
            config.wake_notifications_enabled
                && config
                    .wake_bridge_url
                    .as_deref()
                    .is_none_or(|url| url == super::wake::DEFAULT_WAKE_BRIDGE_URL),
            "host wake registration unavailable"
        );
        // Never use the label fallback in find_peer for an authenticated stream.
        file.peers
            .get_mut(peer_id)
            .filter(|peer| {
                peer.peer_id == peer_id && peer.is_owner_mobile() && peer.paired_at == paired_at
            })
            .context("mobile pairing unavailable")
    }

    pub(super) fn mobile_wake_snapshot(
        &self,
        peer_id: &str,
        paired_at: &str,
    ) -> Result<PairedPeerRecord> {
        let _lock = self.lock_store()?;
        Ok(self
            .checked_mobile_peer(&mut self.read_peers_file()?, peer_id, paired_at)?
            .clone())
    }

    // Re-read under the same lock as revoke and configuration changes. Never upsert
    // a stale snapshot or overwrite a concurrent rotation or unrelated metadata.
    pub(super) fn commit_mobile_wake(
        &self,
        before: PairedPeerRecord,
        token: String,
        secret: String,
    ) -> Result<()> {
        let _lock = self.lock_store()?;
        let mut file = self.read_peers_file()?;
        let peer = self.checked_mobile_peer(&mut file, &before.peer_id, &before.paired_at)?;
        ensure!(
            peer.apns_token == before.apns_token && peer.wake_secret == before.wake_secret,
            "mobile wake credentials changed"
        );
        peer.apns_token = Some(token);
        peer.wake_secret = Some(secret);
        validate_peer_mobile_fields(peer)?;
        self.write_peers_file(&file)
    }

    /// Update `last_seen_at` for an already-allowed peer.
    pub fn touch_peer(&self, peer_id: &str, timestamp: String) -> Result<()> {
        let _lock = self.lock_store()?;
        let mut file = self.read_peers_file()?;
        if let Some(entry) = file.peers.get_mut(peer_id) {
            entry.last_seen_at = Some(timestamp);
            self.write_peers_file(&file)?;
        }
        Ok(())
    }

    /// Remove a peer by `peer_id` or unique `device_label`, returning the removed record.
    pub fn remove_peer(&self, selector: &str) -> Result<Option<PairedPeerRecord>> {
        self.remove_peer_with(selector, std::convert::identity)
    }

    fn remove_peer_with<T>(
        &self,
        selector: &str,
        claim: impl FnOnce(PairedPeerRecord) -> T,
    ) -> Result<Option<T>> {
        let _lock = self.lock_store()?;
        let trimmed = selector.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let mut file = self.read_peers_file()?;
        let peer_id = if file.peers.contains_key(trimmed) {
            trimmed.to_string()
        } else {
            let matches: Vec<String> = file
                .peers
                .values()
                .filter(|record| record.device_label.eq_ignore_ascii_case(trimmed))
                .map(|record| record.peer_id.clone())
                .collect();
            match matches.as_slice() {
                [] => return Ok(None),
                [single] => single.clone(),
                _ => anyhow::bail!(
                    "multiple paired peers match label `{trimmed}`; specify the full peer NodeId"
                ),
            }
        };
        // Claim the exact resolved ID before publishing the changed allowlist.
        let removed = file.peers.remove(&peer_id).map(claim);
        self.write_peers_file(&file)?;
        Ok(removed)
    }

    /// Offload [`Self::load_or_create_secret_key`] onto Tokio's blocking pool.
    pub(crate) async fn load_or_create_secret_key_async(&self) -> Result<SecretKey> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || store.load_or_create_secret_key())
            .await
            .context("join blocking load_or_create_secret_key task")?
    }

    /// Offload [`Self::find_peer`] onto Tokio's blocking pool.
    pub(crate) async fn find_peer_async(
        &self,
        selector: String,
    ) -> Result<Option<PairedPeerRecord>> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || store.find_peer(&selector))
            .await
            .context("join blocking find_peer task")?
    }

    /// Offload [`Self::is_allowed`] onto Tokio's blocking pool.
    pub(crate) async fn is_allowed_async(&self, peer_id: String) -> Result<bool> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || store.is_allowed(&peer_id))
            .await
            .context("join blocking is_allowed task")?
    }

    pub(super) fn removal_pending(&self, peer_id: &str) -> bool {
        self.revoking
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|id| id == peer_id)
    }

    /// Offload a batched allowlist check onto Tokio's blocking pool (single file read).
    pub(crate) async fn filter_disallowed_async(
        &self,
        peer_ids: Vec<String>,
    ) -> Result<Vec<String>> {
        if peer_ids.is_empty() {
            return Ok(Vec::new());
        }
        let store = self.clone();
        tokio::task::spawn_blocking(move || {
            let peers = store.read_peers_file()?.peers;
            Ok(peer_ids
                .into_iter()
                .filter(|peer_id| !peers.contains_key(peer_id))
                .collect())
        })
        .await
        .context("join blocking filter_disallowed task")?
    }

    /// Offload [`Self::upsert_peer`] onto Tokio's blocking pool.
    pub(crate) async fn upsert_peer_async(&self, record: PairedPeerRecord) -> Result<()> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || store.upsert_peer(record))
            .await
            .context("join blocking upsert_peer task")?
    }

    /// Offload [`Self::touch_peer`] onto Tokio's blocking pool.
    pub(crate) async fn touch_peer_async(&self, peer_id: String, timestamp: String) -> Result<()> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || store.touch_peer(&peer_id, timestamp))
            .await
            .context("join blocking touch_peer task")?
    }

    pub(super) async fn remove_peer_async(&self, selector: String) -> Result<Option<PeerRemoval>> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || {
            store.remove_peer_with(&selector, |peer| {
                let revoking = store.revoking.clone();
                revoking
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(peer.peer_id.clone());
                PeerRemoval {
                    peer_id: peer.peer_id,
                    revoking,
                }
            })
        })
        .await
        .context("join blocking remove_peer task")?
    }

    /// Offload [`Self::owner_mobile_wake_peers`] onto Tokio's blocking pool.
    pub(crate) async fn owner_mobile_wake_peers_async(&self) -> Result<Vec<PairedPeerRecord>> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || store.owner_mobile_wake_peers())
            .await
            .context("join blocking owner_mobile_wake_peers task")?
    }

    fn lock_store(&self) -> Result<std::fs::File> {
        std::fs::create_dir_all(&self.root)
            .with_context(|| format!("create remote Host Store dir {}", self.root.display()))?;
        std::fs::set_permissions(&self.root, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("chmod 0700 {}", self.root.display()))?;
        let lock_path = self.root.join(PEERS_LOCK_FILE);
        let lock_file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .with_context(|| format!("open remote Host Store lock {}", lock_path.display()))?;
        std::fs::set_permissions(&lock_path, std::fs::Permissions::from_mode(0o600))
            .with_context(|| format!("chmod 0600 {}", lock_path.display()))?;
        lock_file
            .lock()
            .with_context(|| format!("lock remote Host Store {}", lock_path.display()))?;
        Ok(lock_file)
    }

    fn read_peers_file(&self) -> Result<PeersFile> {
        let path = self.root.join(PEERS_FILE);
        if !path.exists() {
            return Ok(PeersFile::default());
        }
        let raw = std::fs::read_to_string(&path)
            .with_context(|| format!("read paired peers at {}", path.display()))?;
        serde_json::from_str(&raw).context("parse paired peers JSON")
    }

    fn write_peers_file(&self, file: &PeersFile) -> Result<()> {
        let path = self.root.join(PEERS_FILE);
        let json = serde_json::to_string_pretty(file).context("serialize paired peers")?;
        self.write_private_file(&path, json.as_bytes())
    }

    fn write_private_file(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        std::fs::create_dir_all(&self.root)
            .with_context(|| format!("create remote Host Store dir {}", self.root.display()))?;
        std::fs::set_permissions(&self.root, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("chmod 0700 {}", self.root.display()))?;

        let tmp_name = format!(
            ".{}.tmp-{}",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("remote"),
            uuid::Uuid::new_v4()
        );
        let tmp_path = self.root.join(tmp_name);
        {
            let mut file = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&tmp_path)
                .with_context(|| format!("create temp file {}", tmp_path.display()))?;
            std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600))
                .with_context(|| format!("chmod 0600 {}", tmp_path.display()))?;
            file.write_all(bytes)
                .with_context(|| format!("write temp file {}", tmp_path.display()))?;
            file.sync_all()
                .with_context(|| format!("sync temp file {}", tmp_path.display()))?;
        }
        std::fs::rename(&tmp_path, path).with_context(|| {
            format!(
                "atomically rename {} to {}",
                tmp_path.display(),
                path.display()
            )
        })?;
        Ok(())
    }
}

fn validate_peer_mobile_fields(record: &PairedPeerRecord) -> Result<()> {
    let has_wake_creds = record.apns_token.is_some() || record.wake_secret.is_some();
    if has_wake_creds {
        ensure!(
            record.role == PeerRole::OwnerMobile,
            "mobile wake credentials require peer role `owner_mobile`"
        );
        let token = record.apns_token.as_deref().context(
            "owner_mobile wake registration requires both `apns_token` and `wake_secret`",
        )?;
        let secret = record.wake_secret.as_deref().context(
            "owner_mobile wake registration requires both `apns_token` and `wake_secret`",
        )?;
        validate_apns_token(token)?;
        validate_wake_secret(secret)?;
    }
    if let Some(url) = record.wake_bridge_url.as_deref() {
        ensure!(
            record.role == PeerRole::OwnerMobile,
            "wake_bridge_url requires peer role `owner_mobile`"
        );
        validate_wake_bridge_url(url)?;
    }
    Ok(())
}

pub(crate) fn now_unix_rfc3339() -> String {
    // A revoke and re-pair can happen within a single second.
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs();
    let nanos = now.subsec_nanos();
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{nanos:09}Z")
}

pub(crate) fn normalize_dialable_socket(sock: SocketAddr) -> SocketAddr {
    if sock.ip().is_unspecified() {
        match sock {
            SocketAddr::V4(v4) => SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), v4.port()),
            SocketAddr::V6(v6) => {
                SocketAddr::new(IpAddr::V6(std::net::Ipv6Addr::LOCALHOST), v6.port())
            }
        }
    } else {
        sock
    }
}

pub(crate) fn peer_record_to_endpoint_addr(peer: &PairedPeerRecord) -> Result<EndpointAddr> {
    let id: EndpointId = peer
        .peer_id
        .parse()
        .with_context(|| format!("invalid stored peer NodeId `{}`", peer.peer_id))?;
    let mut addr = EndpointAddr::new(id);
    if let Some(raw_relay) = &peer.relay_url {
        let url: RelayUrl = raw_relay
            .parse()
            .with_context(|| format!("invalid stored relay URL `{raw_relay}`"))?;
        addr = addr.with_relay_url(url);
    }
    for raw_sock in &peer.direct_addrs {
        if let Ok(sock) = raw_sock.parse::<SocketAddr>() {
            addr = addr.with_ip_addr(sock);
        }
    }
    Ok(addr)
}

pub(crate) fn classify_transport_path(conn: &iroh::endpoint::Connection) -> String {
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
