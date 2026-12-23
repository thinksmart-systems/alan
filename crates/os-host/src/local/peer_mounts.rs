//! Directional `/mnt/peer/<alias>` peer mounting for [`super::AlanOsHost`] and
//! [`super::HostCommandPlane`] (ADR-0028 D12 & ADR-0072 M4).
//!
//! Importing a paired peer's exported `aP` tree opens only an outbound
//! `alan/ap/1` attachment and mounts it at `/mnt/peer/<alias>` inside either
//! the canonical host namespace or a targeted local Process's `LiveNamespace`.
//! It never exposes the importing host's local namespace back to the peer.

use std::collections::BTreeMap;

use alan_kernel::{Access, LiveNamespace, Pid};
use alan_service_manager::{RemoteTransportRevocationHook, ServiceManager, validate_export_name};
use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::remote_iroh::{
    DEFAULT_REMOTE_CONNECT_TIMEOUT, IrohRelayConfig, IrohRemoteClient, RemoteAttachedNamespace,
    RemoteHostStore,
};

use super::{HostCommandPlane, LocalRequest, LocalResponse};

/// Canonical namespace mount root for directional peer imports (ADR-0028 D12).
pub const PEER_MOUNT_PREFIX: &str = "/mnt/peer";

/// Request to directionally mount a paired peer's `aP` tree at `/mnt/peer/<alias>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountPeerRequest {
    /// Paired peer selector (device label or Ed25519 `NodeId`).
    pub peer: String,
    /// Optional mount alias under `/mnt/peer/<alias>` (defaults to sanitized peer label).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// Optional local Process PID whose `LiveNamespace` receives the mount.
    /// When omitted, mounts into the canonical host namespace (Login Namespace + Root Agent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_pid: Option<u64>,
    /// Optional custom `iroh-relay` URLs overriding the Host Store default.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub relays: Vec<String>,
    /// Bypass direct IP addresses and dial strictly over the configured relay.
    #[serde(default)]
    pub relay_only: bool,
}

/// Observable summary of an active directional `/mnt/peer/<alias>` mount.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerMountRecord {
    pub alias: String,
    pub mount_path: String,
    pub peer_id: String,
    pub device_label: String,
    pub lease_id: String,
    pub entry_pid: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_pid: Option<u64>,
    pub transport_path: String,
    pub mounted_at: String,
}

struct ActivePeerMount {
    record: PeerMountRecord,
    attached: RemoteAttachedNamespace,
    target_namespaces: Vec<LiveNamespace>,
}

#[derive(Default)]
struct PeerMountState {
    mounts: BTreeMap<(Option<u64>, String), ActivePeerMount>,
    revocation_gens: BTreeMap<String, u64>,
}

/// Host-owned registry of active directional `/mnt/peer/<alias>` mounts.
pub(super) struct PeerMountManager {
    state: Mutex<PeerMountState>,
    store_override: Option<RemoteHostStore>,
    relay_override: Option<IrohRelayConfig>,
}

impl PeerMountManager {
    pub(super) fn new(
        store_override: Option<RemoteHostStore>,
        relay_override: Option<IrohRelayConfig>,
    ) -> Self {
        Self {
            state: Mutex::new(PeerMountState::default()),
            store_override,
            relay_override,
        }
    }

    fn resolve_store(&self) -> Result<RemoteHostStore> {
        match &self.store_override {
            Some(store) => Ok(store.clone()),
            None => RemoteHostStore::detect(),
        }
    }

    fn resolve_relay(
        &self,
        store: &RemoteHostStore,
        cli_relays: &[String],
    ) -> Result<IrohRelayConfig> {
        if !cli_relays.is_empty() {
            return Ok(IrohRelayConfig::from_urls(cli_relays.to_vec()));
        }
        if let Some(override_cfg) = &self.relay_override {
            return Ok(override_cfg.clone());
        }
        let cfg = store.load_config()?;
        Ok(IrohRelayConfig::from_urls(cfg.relay_urls))
    }

    pub(super) async fn mount_peer(
        &self,
        service_manager: &ServiceManager,
        request: MountPeerRequest,
    ) -> Result<PeerMountRecord> {
        let store = self.resolve_store()?;
        let peer_record = store
            .find_peer(&request.peer)?
            .with_context(|| {
                format!(
                    "paired peer `{}` not found in Host Store; run `alan remote pair --join <TOKEN>` first",
                    request.peer
                )
            })?;

        let alias = match request.alias.as_deref() {
            Some(explicit) => validate_export_name(explicit)
                .map_err(|_| anyhow::anyhow!("invalid peer mount alias `{explicit}`"))?,
            None => sanitize_default_alias(&peer_record.device_label, &peer_record.peer_id),
        };
        let mount_path = format!("{PEER_MOUNT_PREFIX}/{alias}");
        let key = (request.target_pid, alias.clone());
        let root_pid = service_manager.root_pid().as_u64();

        let start_revocation_gen = {
            let guard = self.state.lock().await;
            ensure!(
                !has_overlapping_alias(&guard.mounts, &alias, request.target_pid, root_pid),
                "peer mount `{mount_path}` is already active for an overlapping namespace target (requested {:?})",
                request.target_pid
            );
            guard
                .revocation_gens
                .get(&peer_record.peer_id)
                .copied()
                .unwrap_or(0)
        };

        let target_namespaces =
            resolve_target_namespaces(service_manager, request.target_pid).await?;
        let relay = self.resolve_relay(&store, &request.relays)?;

        let attached = IrohRemoteClient::connect_peer_with_relay_only(
            &store,
            &peer_record.peer_id,
            relay,
            request.relay_only,
            None,
            DEFAULT_REMOTE_CONNECT_TIMEOUT,
        )
        .await?;

        let record = PeerMountRecord {
            alias: alias.clone(),
            mount_path: mount_path.clone(),
            peer_id: attached.peer_id.clone(),
            device_label: attached.device_label.clone(),
            lease_id: attached.lease_id.clone(),
            entry_pid: attached.entry_pid,
            target_pid: request.target_pid,
            transport_path: attached.transport_path.clone(),
            mounted_at: crate::remote_iroh::store::now_unix_rfc3339(),
        };

        let mut guard = self.state.lock().await;
        let current_revocation_gen = guard
            .revocation_gens
            .get(&peer_record.peer_id)
            .copied()
            .unwrap_or(0);
        if current_revocation_gen != start_revocation_gen
            || store.find_peer(&peer_record.peer_id)?.is_none()
        {
            drop(guard);
            attached.disconnect().await;
            bail!(
                "paired peer `{}` was revoked while mounting `{mount_path}`",
                peer_record.device_label
            );
        }
        if has_overlapping_alias(&guard.mounts, &alias, request.target_pid, root_pid) {
            drop(guard);
            attached.disconnect().await;
            bail!(
                "peer mount `{mount_path}` was concurrently mounted for an overlapping namespace target (requested {:?})",
                request.target_pid
            );
        }

        for ns in &target_namespaces {
            ns.replace_mount(&mount_path, attached.root.clone(), Access::ReadWrite);
        }

        guard.mounts.insert(
            key,
            ActivePeerMount {
                record: record.clone(),
                attached,
                target_namespaces,
            },
        );
        Ok(record)
    }

    pub(super) async fn unmount_peer(
        &self,
        alias: &str,
        target_pid: Option<u64>,
    ) -> Result<PeerMountRecord> {
        let clean_alias = validate_export_name(alias)
            .map_err(|_| anyhow::anyhow!("invalid peer mount alias `{alias}`"))?;
        let active = {
            let mut guard = self.state.lock().await;
            let Some(active) = guard.mounts.remove(&(target_pid, clean_alias.clone())) else {
                bail!(
                    "peer mount `{PEER_MOUNT_PREFIX}/{clean_alias}` is not active for target {target_pid:?}"
                );
            };
            for ns in &active.target_namespaces {
                ns.unmount(&active.record.mount_path);
            }
            active
        };
        active.attached.disconnect().await;
        Ok(active.record)
    }

    pub(super) async fn list_peer_mounts(&self) -> Vec<PeerMountRecord> {
        self.state
            .lock()
            .await
            .mounts
            .values()
            .map(|entry| entry.record.clone())
            .collect()
    }

    pub(super) async fn unmount_for_peer(&self, selector: &str) -> Result<Option<String>> {
        let trimmed = selector.trim();
        let removed = self.resolve_store()?.remove_peer(trimmed)?;
        let removed_peer_id = removed.as_ref().map(|r| r.peer_id.clone());
        let match_peer_id = removed_peer_id.as_deref().unwrap_or(trimmed);
        self.unmount_for_peer_id(match_peer_id).await;
        Ok(removed_peer_id)
    }

    pub(super) async fn unmount_for_peer_id(&self, peer_id: &str) {
        let entries: Vec<ActivePeerMount> = {
            let mut guard = self.state.lock().await;
            let gen_entry = guard
                .revocation_gens
                .entry(peer_id.to_string())
                .or_insert(0);
            *gen_entry = gen_entry.saturating_add(1);
            let keys: Vec<_> = guard
                .mounts
                .iter()
                .filter(|(_, entry)| entry.record.peer_id == peer_id)
                .map(|(k, _)| k.clone())
                .collect();
            let entries: Vec<_> = keys
                .into_iter()
                .filter_map(|k| guard.mounts.remove(&k))
                .collect();
            for active in &entries {
                for ns in &active.target_namespaces {
                    ns.unmount(&active.record.mount_path);
                }
            }
            entries
        };
        for active in entries {
            active.attached.disconnect().await;
        }
    }

    pub(super) async fn unmount_all(&self) {
        let entries: Vec<ActivePeerMount> = {
            let mut guard = self.state.lock().await;
            let keys: Vec<_> = guard.mounts.keys().cloned().collect();
            let entries: Vec<_> = keys
                .into_iter()
                .filter_map(|k| guard.mounts.remove(&k))
                .collect();
            for active in &entries {
                for ns in &active.target_namespaces {
                    ns.unmount(&active.record.mount_path);
                }
            }
            entries
        };
        for active in entries {
            active.attached.disconnect().await;
        }
    }
}

#[async_trait]
impl RemoteTransportRevocationHook for PeerMountManager {
    async fn on_peer_revoked(&self, peer_id: &str) -> Result<(), alan_ap::ErrorCode> {
        self.unmount_for_peer_id(peer_id).await;
        Ok(())
    }
}

async fn resolve_target_namespaces(
    service_manager: &ServiceManager,
    target_pid: Option<u64>,
) -> Result<Vec<LiveNamespace>> {
    if let Some(pid_raw) = target_pid {
        let ns = service_manager
            .live_namespace_for_pid(Pid::new(pid_raw))
            .await
            .with_context(|| {
                format!("target Process PID {pid_raw} does not exist or has no live namespace")
            })?;
        return Ok(vec![ns]);
    }
    let mut targets = vec![service_manager.local_entry().login_namespace()];
    if let Some(root_ns) = service_manager
        .live_namespace_for_pid(service_manager.root_pid())
        .await
    {
        targets.push(root_ns);
    }
    Ok(targets)
}

fn has_overlapping_alias(
    mounts: &BTreeMap<(Option<u64>, String), ActivePeerMount>,
    alias: &str,
    requested_target_pid: Option<u64>,
    root_pid: u64,
) -> bool {
    mounts.values().any(|entry| {
        entry.record.alias == alias
            && scopes_overlap(entry.record.target_pid, requested_target_pid, root_pid)
    })
}

fn scopes_overlap(a: Option<u64>, b: Option<u64>, root_pid: u64) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => x == y,
        (None, Some(pid)) | (Some(pid), None) => pid == root_pid,
    }
}

fn sanitize_default_alias(device_label: &str, peer_id: &str) -> String {
    let cleaned: String = device_label
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(|c| c == '-' || c == '.');
    if !trimmed.is_empty() && validate_export_name(trimmed).is_ok() {
        return trimmed.to_string();
    }
    peer_id.chars().take(16).collect()
}

impl HostCommandPlane {
    /// Directionally mount a paired peer's exported `aP` tree at `/mnt/peer/<alias>`.
    pub async fn mount_peer(&self, request: MountPeerRequest) -> Result<PeerMountRecord> {
        let response = self.call(LocalRequest::MountPeer(request)).await?;
        response
            .peer_mount
            .context("Host response did not include peer mount record")
    }

    /// Unmount an active `/mnt/peer/<alias>` mount and close its Iroh transport.
    pub async fn unmount_peer(
        &self,
        alias: &str,
        target_pid: Option<u64>,
    ) -> Result<PeerMountRecord> {
        let response = self
            .call(LocalRequest::UnmountPeer {
                alias: alias.to_string(),
                target_pid,
            })
            .await?;
        response
            .peer_mount
            .context("Host response did not include unmounted peer mount record")
    }

    /// List all active directional `/mnt/peer/<alias>` mounts on the running host.
    pub async fn list_peer_mounts(&self) -> Result<Vec<PeerMountRecord>> {
        let response = self.call(LocalRequest::ListPeerMounts).await?;
        Ok(response.peer_mounts.unwrap_or_default())
    }
}

pub(super) async fn handle_mount_peer(
    manager: &PeerMountManager,
    service_manager: &ServiceManager,
    boot_id: Uuid,
    request: MountPeerRequest,
) -> LocalResponse {
    match manager.mount_peer(service_manager, request).await {
        Ok(record) => LocalResponse {
            peer_mount: Some(record),
            ..LocalResponse::empty(boot_id)
        },
        Err(error) => LocalResponse {
            error: Some(error.to_string()),
            ..LocalResponse::empty(boot_id)
        },
    }
}

pub(super) async fn handle_unmount_peer(
    manager: &PeerMountManager,
    boot_id: Uuid,
    alias: &str,
    target_pid: Option<u64>,
) -> LocalResponse {
    match manager.unmount_peer(alias, target_pid).await {
        Ok(record) => LocalResponse {
            peer_mount: Some(record),
            ..LocalResponse::empty(boot_id)
        },
        Err(error) => LocalResponse {
            error: Some(error.to_string()),
            ..LocalResponse::empty(boot_id)
        },
    }
}

pub(super) async fn handle_list_peer_mounts(
    manager: &PeerMountManager,
    boot_id: Uuid,
) -> LocalResponse {
    LocalResponse {
        peer_mounts: Some(manager.list_peer_mounts().await),
        ..LocalResponse::empty(boot_id)
    }
}
