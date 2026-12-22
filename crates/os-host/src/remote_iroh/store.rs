//! Host Store persistence for the Iroh Ed25519 host identity key,
//! mutual Ed25519 paired-peer allowlist, and relay configuration.

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use iroh::{EndpointId, SecretKey};
use serde::{Deserialize, Serialize};

use crate::HostStorePaths;

const HOST_KEY_FILE: &str = "host_key";
const PEERS_FILE: &str = "peers.json";
const PEERS_LOCK_FILE: &str = "peers.lock";
const CONFIG_FILE: &str = "config.json";

/// Persisted allowlist record for one mutually paired peer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
}

/// Optional Host Store configuration for remote reachability and relay URLs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteHostConfig {
    /// Custom self-hosted `iroh-relay` URLs (empty means Iroh's public default relays).
    #[serde(default)]
    pub relay_urls: Vec<String>,
    /// Acquire a macOS AC sleep-prevention assertion while Remote Reachability is active.
    #[serde(default = "default_true")]
    pub prevent_idle_sleep_on_ac: bool,
}

impl Default for RemoteHostConfig {
    fn default() -> Self {
        Self {
            relay_urls: Vec::new(),
            prevent_idle_sleep_on_ac: true,
        }
    }
}

fn default_true() -> bool {
    true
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
}

impl RemoteHostStore {
    /// Open or prepare a `RemoteHostStore` at an explicit absolute directory.
    pub fn from_root(root: PathBuf) -> Result<Self> {
        ensure!(
            root.is_absolute(),
            "remote Host Store root must be absolute: {}",
            root.display()
        );
        Ok(Self { root })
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
        let path = self.root.join(CONFIG_FILE);
        let json = serde_json::to_string_pretty(config).context("serialize remote config")?;
        self.write_private_file(&path, json.as_bytes())
    }

    /// List all paired peers sorted by `peer_id`.
    pub fn list_peers(&self) -> Result<Vec<PairedPeerRecord>> {
        Ok(self.read_peers_file()?.peers.into_values().collect())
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
        let _lock = self.lock_store()?;
        let mut file = self.read_peers_file()?;
        file.peers.insert(record.peer_id.clone(), record);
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
        let removed = file.peers.remove(&peer_id);
        self.write_peers_file(&file)?;
        Ok(removed)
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
