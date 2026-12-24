//! Public data types and hooks for [`super::RemoteAccessService`].

use std::sync::Arc;
use std::time::Duration;

use alan_ap::ErrorCode;
use alan_kernel::{MountFs, Pid};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

const DEFAULT_USER: &str = "alan";
const DEFAULT_LEASE_TTL: Duration = Duration::from_secs(300);
const MIN_LEASE_TTL: Duration = Duration::from_secs(1);
const MAX_LEASE_TTL: Duration = Duration::from_secs(86_400);

/// Authorization role of a paired remote peer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerRole {
    /// Standard remote peer (e.g., another Mac). Cannot resolve ADR-0071 human-only Yields
    /// or mount Owner Companion `/mnt/term` into `Personal` Root.
    #[default]
    Standard,
    /// Hardware-key + biometric owner mobile device (`alan-ios`).
    /// Permitted to resolve ADR-0071 human-only Yields after local biometric confirmation.
    OwnerMobile,
    /// Owner's primary desktop companion (`Alan.app` on primary MacBook, ADR-0073 §3).
    /// Explicitly authorized to project opt-in, human-present `/mnt/term` into `Personal` Root.
    OwnerCompanion,
}

impl PeerRole {
    /// Whether this peer role holds Owner Human authority for ADR-0071 human-only Yields.
    pub fn can_resolve_human_only_yield(self) -> bool {
        matches!(self, Self::OwnerMobile)
    }

    /// Whether this peer role is explicitly authorized to project Owner Companion `/mnt/term`
    /// into `Personal` Root (ADR-0073 §3).
    pub fn can_mount_owner_companion(self) -> bool {
        matches!(self, Self::OwnerCompanion)
    }

    /// Canonical snake_case role label.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::OwnerMobile => "owner_mobile",
            Self::OwnerCompanion => "owner_companion",
        }
    }
}

/// Verified remote peer identity and transport provenance supplied by the
/// authenticated byte transport (for example, Iroh TLS 1.3 Ed25519 `NodeId`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotePeerProvenance {
    pub peer_id: String,
    pub device_label: String,
    pub transport_path: String,
    /// Authorized role from the local Host Store allowlist (`standard` or `owner_mobile`).
    #[serde(default)]
    pub role: PeerRole,
}

impl RemotePeerProvenance {
    /// Whether this authenticated remote peer holds Owner Human authority for ADR-0071 human-only Yields.
    pub fn is_owner_mobile(&self) -> bool {
        self.role.can_resolve_human_only_yield()
    }

    /// Whether this authenticated remote peer is authorized to project Owner Companion `/mnt/term`
    /// into `Personal` Root (ADR-0073 §3).
    pub fn is_owner_companion(&self) -> bool {
        self.role.can_mount_owner_companion()
    }
}

/// Optional request document written to `new/<id>/request` before handoff.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteBootstrapRequest {
    /// Requested lease TTL in seconds (clamped to configured service bounds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_ttl_secs: Option<u64>,
    /// Optional target user credential name (defaults to the host user).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
}

/// One-shot handoff receipt returned by reading `new/<id>/handoff`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteHandoffReceipt {
    pub bootstrap_id: String,
    pub lease_id: String,
    pub entry_pid: u64,
    pub peer_id: String,
    pub lease_expires_at: String,
}

/// Lifecycle state of a Remote Attachment Lease.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteLeaseStatus {
    Active,
    Detached,
    Expired,
    Revoked,
}

impl RemoteLeaseStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Detached => "detached",
            Self::Expired => "expired",
            Self::Revoked => "revoked",
        }
    }

    pub(crate) fn is_reattachable(self) -> bool {
        matches!(self, Self::Active | Self::Detached)
    }
}

/// Neutral lease metadata exposed under `leases/<lease_id>/`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteLeaseMetadata {
    pub lease_id: String,
    pub entry_pid: u64,
    pub peer_id: String,
    pub device_label: String,
    pub transport_path: String,
    #[serde(default)]
    pub role: PeerRole,
    pub status: RemoteLeaseStatus,
    pub expires_at: String,
}

/// Cheaply cloneable cancellation signal fired immediately when a lease expires
/// or its peer is revoked.
#[derive(Clone, Debug)]
pub struct RemoteRevocationSignal {
    rx: watch::Receiver<bool>,
}

impl RemoteRevocationSignal {
    /// Create a revocation signal backed by a `watch::Receiver<bool>`.
    pub fn new(rx: watch::Receiver<bool>) -> Self {
        Self { rx }
    }

    /// Resolves as soon as the lease is revoked or expired.
    pub async fn cancelled(&mut self) {
        if *self.rx.borrow() {
            return;
        }
        while self.rx.changed().await.is_ok() {
            if *self.rx.borrow() {
                return;
            }
        }
    }

    /// Returns `true` if revocation or lease expiry has already fired.
    pub fn is_cancelled(&self) -> bool {
        *self.rx.borrow()
    }
}

/// Direct handle to a Remote Entry Process namespace root for a verified peer.
///
/// Steady-state `aP` traffic executes directly against `namespace` rather than
/// proxying through [`super::RemoteAccessService`], while `revoked` cancels immediately
/// on peer revocation or lease expiry.
pub struct RemoteNamespaceAttachment {
    pub lease_id: String,
    pub entry_pid: Pid,
    pub namespace: Arc<MountFs>,
    pub revoked: RemoteRevocationSignal,
    pub(crate) attachment_gen: u64,
}

mod pid_vec_serde {
    use alan_kernel::Pid;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S>(pids: &[Pid], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let raw: Vec<u64> = pids.iter().map(|pid| pid.as_u64()).collect();
        raw.serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<Pid>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = Vec::<u64>::deserialize(deserializer)?;
        Ok(raw.into_iter().map(Pid::new).collect())
    }
}

/// Observable summary of a peer revocation or lease expiry sweep.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevocationReport {
    pub peer_id: String,
    pub revoked_leases: Vec<String>,
    #[serde(with = "pid_vec_serde")]
    pub terminated_pids: Vec<Pid>,
    pub cancelled_bootstraps: Vec<String>,
}

/// Replaceable byte-transport hook invoked when a peer is revoked so the
/// transport can persist deauthorization and drop active connections immediately.
#[async_trait]
pub trait RemoteTransportRevocationHook: Send + Sync {
    async fn on_peer_revoked(&self, peer_id: &str) -> Result<(), ErrorCode>;
}

/// Configurable bounds for [`super::RemoteAccessService`].
#[derive(Clone, Debug)]
pub struct RemoteAccessConfig {
    pub default_lease_ttl: Duration,
    pub min_lease_ttl: Duration,
    pub max_lease_ttl: Duration,
    pub default_user: String,
}

impl Default for RemoteAccessConfig {
    fn default() -> Self {
        Self {
            default_lease_ttl: DEFAULT_LEASE_TTL,
            min_lease_ttl: MIN_LEASE_TTL,
            max_lease_ttl: MAX_LEASE_TTL,
            default_user: DEFAULT_USER.to_string(),
        }
    }
}
