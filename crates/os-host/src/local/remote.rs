//! Host Command Plane and `AlanOsHost` Remote Reachability wiring (`--remote`).

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::remote_iroh::{
    IrohRemoteServer, IrohTransportConfig, PairingToken, RemoteHostStore, RevocationReport,
    SleepAssertionStatus,
};

use super::{AlanOsHost, HostCommandPlane, LocalRequest, LocalResponse};

/// Observable summary of active Remote Reachability on an `AlanOsHost`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteReachabilityInfo {
    /// Persistent Ed25519 `NodeId` (`iroh::EndpointId`) of this host.
    pub node_id: String,
    /// Status of the macOS AC sleep-prevention `IOPMAssertion`.
    pub sleep_assertion: SleepAssertionStatus,
}

impl AlanOsHost {
    /// Explicitly enable opt-in Remote Reachability (`alan/ap/1` + `alan/pair/1`) on this Host,
    /// backed directly by Service Manager's `/srv/remote-access` `RemoteAccessService`.
    pub async fn enable_remote_reachability(
        &mut self,
        store: RemoteHostStore,
        config: IrohTransportConfig,
    ) -> Result<RemoteReachabilityInfo> {
        let service = self.enable_remote_access().await?;
        let server = IrohRemoteServer::start(store, service, config).await?;
        let login_ns = self.service_manager.local_entry().login_namespace();
        let root_transport = alan_ap::InProcessTransport::new(Arc::new(
            alan_kernel::MountFs::from_live_namespace(login_ns),
        ));
        server.spawn_wake_observer(root_transport)?;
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
    pub async fn revoke_remote_peer(&self, selector: &str) -> Result<Option<RevocationReport>> {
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
            root_trust_posture: None,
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
            root_trust_posture: None,
            pair_token: None,
            revocation: None,
            error: None,
        },
    }
}
