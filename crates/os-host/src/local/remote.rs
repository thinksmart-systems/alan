//! Host Command Plane and `AlanOsHost` Remote Reachability wiring (`--remote`).

use std::sync::Arc;
use std::time::Duration;

use alan_service_manager::ServiceManager;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::remote_iroh::{
    IrohRelayConfig, IrohRemoteServer, IrohTransportConfig, PairingToken, PeerRole,
    RemoteHostStore, RevocationReport, SleepAssertionStatus, default_device_label,
};

use super::peer_mounts::PeerMountManager;
use super::{AlanOsHost, HostCommandPlane, LocalRequest, LocalResponse};

/// Observable summary of active Remote Reachability on an `AlanOsHost`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteReachabilityInfo {
    /// Persistent Ed25519 `NodeId` (`iroh::EndpointId`) of this host.
    pub node_id: String,
    /// Status of the macOS AC sleep-prevention `IOPMAssertion`.
    pub sleep_assertion: SleepAssertionStatus,
}

/// Live truthful status of Remote Reachability on a running `AlanOsHost`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteReachabilityStatus {
    /// Whether inbound Iroh Remote Reachability (`alan/ap/1` + `alan/pair/1`) is active.
    pub enabled: bool,
    /// Persistent Ed25519 `NodeId` (`iroh::EndpointId`) of this host, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    /// Live status of the macOS AC sleep-prevention `IOPMAssertion`.
    pub sleep_assertion: SleepAssertionStatus,
    /// Currently connected remote peer `NodeId`s.
    #[serde(default)]
    pub connected_peers: Vec<String>,
    /// Count of currently active remote attachment leases on `/srv/remote-access`.
    #[serde(default)]
    pub active_lease_count: usize,
    /// Count of mutually paired peers currently in the local Host Store allowlist.
    #[serde(default)]
    pub paired_peer_count: usize,
}

impl AlanOsHost {
    /// Configure the outbound remote Host Store and default relay policy used by
    /// directional `/mnt/peer/<alias>` mounts without enabling inbound Remote Reachability.
    pub fn set_remote_client_config(&mut self, store: RemoteHostStore, relay: IrohRelayConfig) {
        self.remote_store_override = Some(store);
        self.remote_relay_override = Some(relay);
    }

    /// Explicitly enable opt-in Remote Reachability (`alan/ap/1` + `alan/pair/1`) on this Host,
    /// backed directly by Service Manager's `/srv/remote-access` `RemoteAccessService`.
    pub async fn enable_remote_reachability(
        &mut self,
        store: RemoteHostStore,
        config: IrohTransportConfig,
    ) -> Result<RemoteReachabilityInfo> {
        let relay_override = config.relay.clone();
        let service = self.enable_remote_access().await?;
        let server = IrohRemoteServer::start(store.clone(), service, config).await?;
        let login_ns = self.service_manager.local_entry().login_namespace();
        let root_transport = alan_ap::InProcessTransport::new(Arc::new(
            alan_kernel::MountFs::from_live_namespace(login_ns),
        ));
        server.spawn_wake_observer(root_transport)?;
        let info = RemoteReachabilityInfo {
            node_id: server.node_id().to_string(),
            sleep_assertion: server.sleep_assertion_status(),
        };
        self.remote_store_override = Some(store);
        self.remote_relay_override = Some(relay_override);
        self.remote_server = Some(Arc::new(server));
        Ok(info)
    }
}

impl HostCommandPlane {
    /// Request a short-lived single-use `alan-pair-v1:...` pairing token from the running host
    /// authorizing [`PeerRole::Standard`].
    pub async fn issue_remote_pair_token(
        &self,
        ttl_secs: u64,
        host_label: Option<String>,
    ) -> Result<PairingToken> {
        self.issue_remote_pair_token_for_role(ttl_secs, host_label, PeerRole::Standard)
            .await
    }

    /// Request a short-lived single-use `alan-pair-v1:...` pairing token from the running host
    /// bound strictly to `role`.
    pub async fn issue_remote_pair_token_for_role(
        &self,
        ttl_secs: u64,
        host_label: Option<String>,
        role: PeerRole,
    ) -> Result<PairingToken> {
        let response = self
            .call(LocalRequest::IssueRemotePairToken {
                ttl_secs,
                host_label,
                role,
            })
            .await?;
        response
            .pair_token
            .context("Host response did not include a pairing token")
    }

    /// Ask the running host to revoke a paired peer, close its Iroh connections, and kill its lineage.
    pub async fn revoke_remote_peer(&self, selector: &str) -> Result<Option<RevocationReport>> {
        let response = self
            .call(LocalRequest::RevokeRemotePeer {
                selector: selector.to_string(),
            })
            .await?;
        Ok(response.revocation)
    }

    /// Query live Remote Reachability, AC sleep-guard, connected peers, and paired-peer count.
    pub async fn remote_status(&self) -> Result<RemoteReachabilityStatus> {
        let response = self.call(LocalRequest::RemoteStatus).await?;
        response
            .remote_status
            .context("Host response did not include remote reachability status")
    }

    /// Toggle opt-in Remote Reachability live on the running host without restarting workstreams.
    pub async fn set_remote_reachability(
        &self,
        enabled: bool,
        relays: Vec<String>,
    ) -> Result<RemoteReachabilityStatus> {
        let response = self
            .call(LocalRequest::SetRemoteReachability { enabled, relays })
            .await?;
        response
            .remote_status
            .context("Host response did not include updated remote reachability status")
    }
}

async fn build_remote_status(
    server: Option<&Arc<IrohRemoteServer>>,
    store_override: Option<&RemoteHostStore>,
) -> RemoteReachabilityStatus {
    let store = store_override
        .cloned()
        .or_else(|| RemoteHostStore::detect().ok());
    let paired_peer_count = store
        .as_ref()
        .and_then(|s| s.list_peers().ok())
        .map_or(0, |peers| peers.len());
    match server {
        Some(server) => {
            let mut connected_peers = server.connected_peer_ids();
            connected_peers.sort();
            RemoteReachabilityStatus {
                enabled: true,
                node_id: Some(server.node_id().to_string()),
                sleep_assertion: server.sleep_assertion_status(),
                connected_peers,
                active_lease_count: server.active_lease_count().await,
                paired_peer_count,
            }
        }
        None => RemoteReachabilityStatus {
            enabled: false,
            node_id: store
                .as_ref()
                .and_then(|s| s.node_id().ok())
                .map(|id| id.to_string()),
            sleep_assertion: SleepAssertionStatus::Disabled,
            connected_peers: Vec::new(),
            active_lease_count: 0,
            paired_peer_count,
        },
    }
}

pub(super) async fn handle_remote_status(
    remote_server: &Mutex<Option<Arc<IrohRemoteServer>>>,
    store_override: Option<&RemoteHostStore>,
    boot_id: uuid::Uuid,
) -> LocalResponse {
    let current = remote_server.lock().await.clone();
    let status = build_remote_status(current.as_ref(), store_override).await;
    LocalResponse {
        remote_status: Some(status),
        ..LocalResponse::empty(boot_id)
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "Host Command Plane reachability toggle coordinates service manager, peer mounts, and overrides"
)]
pub(super) async fn handle_set_remote_reachability(
    remote_server: &Mutex<Option<Arc<IrohRemoteServer>>>,
    service_manager: &ServiceManager,
    peer_mounts: &Arc<PeerMountManager>,
    store_override: Option<&RemoteHostStore>,
    relay_override: Option<&IrohRelayConfig>,
    boot_id: uuid::Uuid,
    enabled: bool,
    relays: Vec<String>,
) -> LocalResponse {
    if !enabled {
        let previous = { remote_server.lock().await.take() };
        if let Some(server) = previous {
            server.stop().await;
        }
        let status = build_remote_status(None, store_override).await;
        return LocalResponse {
            remote_status: Some(status),
            ..LocalResponse::empty(boot_id)
        };
    }

    let mut slot = remote_server.lock().await;
    if slot.is_none() {
        let started = start_remote_server(
            service_manager,
            peer_mounts,
            store_override,
            relay_override,
            relays,
        )
        .await;
        match started {
            Ok(server) => *slot = Some(server),
            Err(error) => {
                return LocalResponse {
                    error: Some(error.to_string()),
                    ..LocalResponse::empty(boot_id)
                };
            }
        }
    }
    let active = slot.clone();
    drop(slot);
    let status = build_remote_status(active.as_ref(), store_override).await;
    LocalResponse {
        remote_status: Some(status),
        ..LocalResponse::empty(boot_id)
    }
}

async fn start_remote_server(
    service_manager: &ServiceManager,
    peer_mounts: &Arc<PeerMountManager>,
    store_override: Option<&RemoteHostStore>,
    relay_override: Option<&IrohRelayConfig>,
    relays: Vec<String>,
) -> Result<Arc<IrohRemoteServer>> {
    let store = match store_override {
        Some(store) => store.clone(),
        None => RemoteHostStore::detect()?,
    };
    let host_cfg = store.load_config()?;
    let relay = if !relays.is_empty() {
        IrohRelayConfig::from_urls(relays)
    } else if let Some(override_cfg) = relay_override {
        override_cfg.clone()
    } else {
        IrohRelayConfig::from_urls(host_cfg.relay_urls)
    };
    let service = service_manager.enable_remote_access().await?;
    let server = IrohRemoteServer::start(
        store,
        service,
        IrohTransportConfig {
            relay,
            host_label: default_device_label(),
            prevent_idle_sleep_on_ac: host_cfg.prevent_idle_sleep_on_ac,
        },
    )
    .await?;
    let login_ns = service_manager.local_entry().login_namespace();
    let root_transport = alan_ap::InProcessTransport::new(Arc::new(
        alan_kernel::MountFs::from_live_namespace(login_ns),
    ));
    server.spawn_wake_observer(root_transport)?;
    server.add_revocation_listener(
        Arc::clone(peer_mounts) as Arc<dyn alan_service_manager::RemoteTransportRevocationHook>
    );
    server.add_revocation_listener(service_manager.companion_term()
        as Arc<dyn alan_service_manager::RemoteTransportRevocationHook>);
    Ok(Arc::new(server))
}

pub(super) fn handle_issue_pair_token(
    remote_server: Option<&Arc<IrohRemoteServer>>,
    boot_id: uuid::Uuid,
    ttl_secs: u64,
    host_label: Option<String>,
    role: PeerRole,
) -> LocalResponse {
    match remote_server {
        Some(server) => {
            let ttl = Duration::from_secs(ttl_secs.clamp(15, 3600));
            let token = server.issue_pairing_token_for_role(ttl, host_label.as_deref(), role);
            LocalResponse {
                pair_token: Some(token),
                ..LocalResponse::empty(boot_id)
            }
        }
        None => LocalResponse {
            error: Some(
                "Remote Reachability is not enabled on this Alan host; start with `alan host serve --remote`"
                    .to_string(),
            ),
            ..LocalResponse::empty(boot_id)
        },
    }
}

pub(super) async fn handle_revoke_remote_peer(
    remote_server: Option<&Arc<IrohRemoteServer>>,
    service_manager: &ServiceManager,
    store_override: Option<&RemoteHostStore>,
    boot_id: uuid::Uuid,
    selector: &str,
) -> LocalResponse {
    match remote_server {
        Some(server) => match server.revoke_peer(selector).await {
            Ok(report) => LocalResponse {
                revocation: report,
                ..LocalResponse::empty(boot_id)
            },
            Err(error) => LocalResponse {
                error: Some(error.to_string()),
                ..LocalResponse::empty(boot_id)
            },
        },
        None => {
            let store = match store_override {
                Some(store) => Ok(store.clone()),
                None => RemoteHostStore::detect(),
            };
            let removed = match store {
                Ok(store) => match store.remove_peer(selector) {
                    Ok(removed) => removed,
                    Err(error) => {
                        return LocalResponse {
                            error: Some(error.to_string()),
                            ..LocalResponse::empty(boot_id)
                        };
                    }
                },
                Err(error) => {
                    return LocalResponse {
                        error: Some(error.to_string()),
                        ..LocalResponse::empty(boot_id)
                    };
                }
            };
            let Some(service) = service_manager.remote_access() else {
                return LocalResponse::empty(boot_id);
            };
            let peer_id = match removed {
                Some(record) => Some(record.peer_id),
                None => {
                    let trimmed = selector.trim();
                    if trimmed.parse::<iroh::EndpointId>().is_ok() {
                        Some(trimmed.to_string())
                    } else {
                        service
                            .list_leases()
                            .await
                            .into_iter()
                            .find(|lease| {
                                lease.peer_id == trimmed
                                    || lease.device_label.eq_ignore_ascii_case(trimmed)
                            })
                            .map(|lease| lease.peer_id)
                    }
                }
            };
            let revocation = match peer_id {
                Some(peer_id) => Some(service.revoke_peer(&peer_id).await),
                None => None,
            };
            LocalResponse {
                revocation,
                ..LocalResponse::empty(boot_id)
            }
        }
    }
}
