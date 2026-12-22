//! Host Command Plane and `AlanOsHost` Remote Reachability wiring (`--remote`).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use alan_ap::FileServer;
use alan_kernel::Pid;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::remote_iroh::{
    IrohRemoteServer, IrohTransportConfig, PairingToken, RemoteAccessBackend, RemoteHostStore,
    RemoteRevocationReport, SleepAssertionStatus, StandaloneRemoteAccessBackend,
};

use super::{AlanOsHost, HostCommandPlane, LocalRequest, LocalResponse};

const DEFAULT_REMOTE_LEASE_TTL_SECS: u64 = 1_800;

/// Observable summary of active Remote Reachability on an `AlanOsHost`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteReachabilityInfo {
    /// Persistent Ed25519 `NodeId` (`iroh::EndpointId`) of this host.
    pub node_id: String,
    /// Status of the macOS AC sleep-prevention `IOPMAssertion`.
    pub sleep_assertion: SleepAssertionStatus,
}

impl AlanOsHost {
    /// Explicitly enable opt-in Remote Reachability (`alan/ap/1` + `alan/pair/1`) on this Host.
    pub async fn enable_remote_reachability(
        &mut self,
        store: RemoteHostStore,
        config: IrohTransportConfig,
    ) -> Result<RemoteReachabilityInfo> {
        let local_entry = self.service_manager.local_entry();
        let next_pid = Arc::new(AtomicU64::new(10_000));
        let backend: Arc<dyn RemoteAccessBackend> = Arc::new(StandaloneRemoteAccessBackend::new(
            Arc::new(move |_peer| {
                let pid = Pid::new(next_pid.fetch_add(1, Ordering::SeqCst));
                let ns: Arc<dyn FileServer> = local_entry.namespace_for_local_client();
                (pid, ns)
            }),
            Arc::new(|pid| {
                tracing::info!(
                    entry_pid = pid.as_u64(),
                    "terminated remote entry lineage on revocation"
                );
            }),
            Duration::from_secs(DEFAULT_REMOTE_LEASE_TTL_SECS),
        ));

        let server = IrohRemoteServer::start(store, backend, config).await?;
        let info = RemoteReachabilityInfo {
            node_id: server.node_id().to_string(),
            sleep_assertion: server.sleep_assertion_status(),
        };
        self.remote_server = Some(Arc::new(server));
        Ok(info)
    }
}

impl HostCommandPlane {
    /// Request a short-lived single-use `alan-pair-v1:...` pairing token from the running host.
    pub async fn issue_remote_pair_token(
        &self,
        ttl_secs: u64,
        host_label: Option<String>,
    ) -> Result<PairingToken> {
        let response = self
            .call(LocalRequest::IssueRemotePairToken {
                ttl_secs,
                host_label,
            })
            .await?;
        response
            .pair_token
            .context("Host response did not include a pairing token")
    }

    /// Ask the running host to revoke a paired peer, close its Iroh connections, and kill its lineage.
    pub async fn revoke_remote_peer(
        &self,
        selector: &str,
    ) -> Result<Option<RemoteRevocationReport>> {
        let response = self
            .call(LocalRequest::RevokeRemotePeer {
                selector: selector.to_string(),
            })
            .await?;
        Ok(response.revocation)
    }
}

pub(super) fn handle_issue_pair_token(
    remote_server: Option<&Arc<IrohRemoteServer>>,
    boot_id: uuid::Uuid,
    ttl_secs: u64,
    host_label: Option<String>,
) -> LocalResponse {
    match remote_server {
        Some(server) => {
            let ttl = Duration::from_secs(ttl_secs.clamp(15, 3600));
            let token = server.issue_pairing_token(ttl, host_label.as_deref());
            LocalResponse {
                operation_id: None,
                boot_id,
                grant: None,
                host_path: None,
                session: None,
                root_trust_posture: None,
                pair_token: Some(token),
                revocation: None,
                error: None,
            }
        }
        None => LocalResponse {
            operation_id: None,
            boot_id,
            grant: None,
            host_path: None,
            session: None,
            pair_token: None,
            revocation: None,
            error: Some(
                "Remote Reachability is not enabled on this Alan host; start with `alan host serve --remote`"
                    .to_string(),
            ),
        },
    }
}

pub(super) async fn handle_revoke_remote_peer(
    remote_server: Option<&Arc<IrohRemoteServer>>,
    boot_id: uuid::Uuid,
    selector: &str,
) -> LocalResponse {
    match remote_server {
        Some(server) => match server.revoke_peer(selector).await {
            Ok(report) => LocalResponse {
                operation_id: None,
                boot_id,
                grant: None,
                host_path: None,
                session: None,
                root_trust_posture: None,
                pair_token: None,
                revocation: report,
                error: None,
            },
            Err(error) => LocalResponse {
                operation_id: None,
                boot_id,
                grant: None,
                host_path: None,
                session: None,
                root_trust_posture: None,
                pair_token: None,
                revocation: None,
                error: Some(error.to_string()),
            },
        },
        None => LocalResponse {
            operation_id: None,
            boot_id,
            grant: None,
            host_path: None,
            session: None,
            pair_token: None,
            revocation: None,
            error: None,
        },
    }
}
