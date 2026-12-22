//! Remote Access Service (`/srv/remote-access`, ADR-0028 & ADR-0072 M2.1).
//!
//! Owns authenticated cross-host bootstrap (`new/clone` -> `request`, `status`,
//! `handoff`, `ctl`), Remote Entry Process creation cloning the Login Namespace
//! Template, bounded Remote Attachment Leases (`leases/`), lineage-local
//! `/mnt/remote` provenance mounts, and immediate lineage termination on peer
//! revocation or lease expiry.

mod context_fs;
mod file_server;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use alan_agentfs::{AgentActorView, AgentRootFs};
use alan_ap::{
    ErrorCode, Fid, FileKind, FileServer, InProcessTransport, Offset, OpenMode, Qid, Stat,
    WireError, export_file_server,
};
use alan_kernel::{Access, Credentials, LiveNamespace, MountFs, Pid, ProcFs, ProcessRunner};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufRead, AsyncWrite};
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::{process_runner::SystemProcessRunner, process_spawn::spawn_process};

use context_fs::{RemoteContextFs, RemoteContextSnapshot};
use file_server::RemoteBootstrapFileServer;

/// Executable path for the Service-Manager-started Remote Access Service.
pub const REMOTE_ACCESS_EXECUTABLE: &str = "/bin/remote-access-service";

const SHELL_EXECUTABLE: &str = "/bin/alan-shell";
const DEFAULT_USER: &str = "alan";
const DEFAULT_LEASE_TTL: Duration = Duration::from_secs(300);
const MIN_LEASE_TTL: Duration = Duration::from_secs(1);
const MAX_LEASE_TTL: Duration = Duration::from_secs(86_400);

/// Verified remote peer identity and transport provenance supplied by the
/// authenticated byte transport (for example, Iroh TLS 1.3 Ed25519 `NodeId`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotePeerProvenance {
    pub peer_id: String,
    pub device_label: String,
    pub transport_path: String,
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

    fn is_reattachable(self) -> bool {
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
/// proxying through [`RemoteAccessService`], while `revoked` cancels immediately
/// on peer revocation or lease expiry.
pub struct RemoteNamespaceAttachment {
    pub lease_id: String,
    pub entry_pid: Pid,
    pub namespace: Arc<MountFs>,
    pub revoked: RemoteRevocationSignal,
}

/// Observable summary of a peer revocation or lease expiry sweep.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RevocationReport {
    pub peer_id: String,
    pub revoked_leases: Vec<String>,
    pub terminated_pids: Vec<Pid>,
    pub cancelled_bootstraps: Vec<String>,
}

/// Replaceable byte-transport hook invoked when a peer is revoked so the
/// transport can drop active connections (e.g., Iroh QUIC endpoints) immediately.
#[async_trait]
pub trait RemoteTransportRevocationHook: Send + Sync {
    async fn on_peer_revoked(&self, peer_id: &str);
}

/// Configurable bounds for [`RemoteAccessService`].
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BootstrapPhase {
    Pending,
    Preparing,
    Ready(RemoteHandoffReceipt),
    Consumed,
    Cancelled,
    Failed(String),
}

impl BootstrapPhase {
    pub(crate) fn status_label(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Preparing => "preparing",
            Self::Ready(_) => "ready",
            Self::Consumed => "consumed",
            Self::Cancelled => "cancelled",
            Self::Failed(_) => "failed",
        }
    }
}

pub(crate) struct BootstrapEntry {
    pub(crate) peer: RemotePeerProvenance,
    pub(crate) phase: BootstrapPhase,
    pub(crate) phase_tx: watch::Sender<BootstrapPhase>,
    pub(crate) lease_id: Option<String>,
    pub(crate) entry_pid: Option<Pid>,
}

pub(crate) struct LeaseEntry {
    pub(crate) lease_id: String,
    pub(crate) entry_pid: Pid,
    pub(crate) peer_id: String,
    pub(crate) device_label: String,
    pub(crate) transport_path: String,
    pub(crate) status: RemoteLeaseStatus,
    pub(crate) ttl: Duration,
    pub(crate) expires_at_instant: Instant,
    pub(crate) expires_at_utc: DateTime<Utc>,
    pub(crate) namespace: LiveNamespace,
    pub(crate) context_fs: Arc<RemoteContextFs>,
    pub(crate) revoked_tx: watch::Sender<bool>,
}

impl LeaseEntry {
    pub(crate) fn metadata(&self) -> RemoteLeaseMetadata {
        RemoteLeaseMetadata {
            lease_id: self.lease_id.clone(),
            entry_pid: self.entry_pid.as_u64(),
            peer_id: self.peer_id.clone(),
            device_label: self.device_label.clone(),
            transport_path: self.transport_path.clone(),
            status: self.status,
            expires_at: self.expires_at_utc.to_rfc3339(),
        }
    }

    fn is_expired_at(&self, now: Instant) -> bool {
        self.status.is_reattachable() && now >= self.expires_at_instant
    }
}

pub(crate) struct RemoteAccessState {
    pub(crate) service_pid: Option<Pid>,
    pub(crate) next_bootstrap_id: u64,
    pub(crate) next_lease_id: u64,
    pub(crate) bootstraps: BTreeMap<String, BootstrapEntry>,
    pub(crate) leases: BTreeMap<String, LeaseEntry>,
    pub(crate) revocation_hook: Option<Arc<dyn RemoteTransportRevocationHook>>,
}

/// Service-Manager-owned File-Server Service posted at `/srv/remote-access`.
pub struct RemoteAccessService {
    procfs: ProcFs,
    agent_root: Option<Arc<AgentRootFs>>,
    login_namespace: LiveNamespace,
    command_runner: Arc<dyn ProcessRunner>,
    config: RemoteAccessConfig,
    pub(crate) state: Mutex<RemoteAccessState>,
    local_view: Mutex<Option<Arc<RemoteBootstrapFileServer>>>,
}

impl RemoteAccessService {
    /// Service Handle Registry name (`/srv/remote-access`).
    pub const SRV_HANDLE: &'static str = "remote-access";
    /// Lineage-local remote provenance mount path (`/mnt/remote`).
    pub const CONTEXT_MOUNT_PATH: &'static str = "/mnt/remote";

    /// Create a new Remote Access Service cloning from `login_namespace`.
    pub fn new(
        procfs: ProcFs,
        login_namespace: LiveNamespace,
        agent_root: Option<Arc<AgentRootFs>>,
        config: RemoteAccessConfig,
    ) -> Arc<Self> {
        Self::new_with_runner(
            procfs,
            login_namespace,
            agent_root,
            config,
            Arc::new(SystemProcessRunner::new(None, None)),
        )
    }

    pub(crate) fn new_with_runner(
        procfs: ProcFs,
        login_namespace: LiveNamespace,
        agent_root: Option<Arc<AgentRootFs>>,
        config: RemoteAccessConfig,
        command_runner: Arc<dyn ProcessRunner>,
    ) -> Arc<Self> {
        let login_namespace = LiveNamespace::new(login_namespace.snapshot().child());
        if let Some(agent_root) = &agent_root {
            login_namespace.replace_mount(
                "/agent",
                InProcessTransport::new(agent_root.actor_view(AgentActorView::Client)),
                Access::ReadWrite,
            );
        }
        Arc::new(Self {
            procfs,
            agent_root,
            login_namespace,
            command_runner,
            config,
            state: Mutex::new(RemoteAccessState {
                service_pid: None,
                next_bootstrap_id: 1,
                next_lease_id: 1,
                bootstraps: BTreeMap::new(),
                leases: BTreeMap::new(),
                revocation_hook: None,
            }),
            local_view: Mutex::new(None),
        })
    }

    /// Bind the Service-Manager-spawned Process ID for `/bin/remote-access-service`.
    pub async fn set_service_pid(&self, pid: Pid) {
        self.state.lock().await.service_pid = Some(pid);
    }

    /// Underlying kernel [`ProcFs`] owning Remote Entry Process lineages.
    pub fn procfs(&self) -> ProcFs {
        self.procfs.clone()
    }

    /// Register a transport-layer hook notified whenever a peer is revoked.
    pub async fn set_revocation_hook(&self, hook: Arc<dyn RemoteTransportRevocationHook>) {
        self.state.lock().await.revocation_hook = Some(hook);
    }

    /// Return a peer-scoped `aP` [`FileServer`] view of `/srv/remote-access`
    /// for an authenticated byte transport to export via [`export_file_server`].
    pub fn bootstrap_server_for_peer(
        self: &Arc<Self>,
        peer: RemotePeerProvenance,
    ) -> Arc<dyn FileServer> {
        Arc::new(RemoteBootstrapFileServer::new(Arc::clone(self), Some(peer)))
    }

    /// Bind an authenticated peer to an active lease's Remote Entry Process
    /// namespace root (used after `handoff` or `leases/` reattachment).
    ///
    /// Updates `/mnt/remote/{device_label,transport_path,lease_expires_at}` and
    /// extends the lease window without re-driving any execution.
    pub async fn attach_lease(
        &self,
        peer: &RemotePeerProvenance,
        lease_id: &str,
    ) -> Result<RemoteNamespaceAttachment, ErrorCode> {
        self.expire_due_leases().await;
        let now = Instant::now();
        let now_utc = Utc::now();
        let mut state = self.state.lock().await;
        let lease = state.leases.get_mut(lease_id).ok_or(ErrorCode::NotFound)?;
        if lease.peer_id != peer.peer_id || !lease.status.is_reattachable() {
            return Err(ErrorCode::NoAccess);
        }
        lease.status = RemoteLeaseStatus::Active;
        lease.device_label = peer.device_label.clone();
        lease.transport_path = peer.transport_path.clone();
        lease.expires_at_instant = now + lease.ttl;
        lease.expires_at_utc = now_utc + chrono::Duration::from_std(lease.ttl).unwrap_or_default();
        lease.context_fs.update(
            lease.device_label.clone(),
            lease.transport_path.clone(),
            lease.expires_at_utc.to_rfc3339(),
        );
        Ok(RemoteNamespaceAttachment {
            lease_id: lease.lease_id.clone(),
            entry_pid: lease.entry_pid,
            namespace: Arc::new(MountFs::from_live_namespace(lease.namespace.clone())),
            revoked: RemoteRevocationSignal {
                rx: lease.revoked_tx.subscribe(),
            },
        })
    }

    /// Mark an active lease as detached after transport loss.
    /// The Remote Entry Process remains alive until lease expiry or revocation.
    pub async fn mark_lease_detached(&self, lease_id: &str) {
        let mut state = self.state.lock().await;
        if let Some(lease) = state.leases.get_mut(lease_id)
            && lease.status == RemoteLeaseStatus::Active
        {
            lease.status = RemoteLeaseStatus::Detached;
        }
    }

    /// Serve a direct `aP` stream for an attached remote namespace, racing
    /// [`export_file_server`] against [`RemoteRevocationSignal::cancelled`].
    ///
    /// Automatically marks the lease detached if the byte stream closes without
    /// revocation.
    pub async fn serve_attached_namespace<R, W>(
        &self,
        mut attachment: RemoteNamespaceAttachment,
        reader: R,
        writer: W,
    ) -> Result<(), WireError>
    where
        R: AsyncBufRead + Send + Unpin + 'static,
        W: AsyncWrite + Unpin,
    {
        let lease_id = attachment.lease_id.clone();
        let export_fut = export_file_server(attachment.namespace, reader, writer);
        tokio::pin!(export_fut);
        tokio::select! {
            biased;
            () = attachment.revoked.cancelled() => {
                Err(WireError::Closed)
            }
            result = &mut export_fut => {
                self.mark_lease_detached(&lease_id).await;
                result
            }
        }
    }

    /// Immediately revoke `peer_id`: cancel pending bootstraps, expire all
    /// leases, signal active streams, invoke the transport revocation hook,
    /// and terminate every Remote Entry Process lineage (root + descendants).
    pub async fn revoke_peer(&self, peer_id: &str) -> RevocationReport {
        let (cancelled_bootstraps, revoked_leases, pids_to_kill, hook) = {
            let mut state = self.state.lock().await;
            let mut cancelled_bootstraps = Vec::new();
            let mut revoked_leases = Vec::new();
            let mut pids_to_kill = Vec::new();

            for (id, bootstrap) in &mut state.bootstraps {
                if bootstrap.peer.peer_id == peer_id
                    && !matches!(
                        bootstrap.phase,
                        BootstrapPhase::Consumed | BootstrapPhase::Cancelled
                    )
                {
                    bootstrap.phase = BootstrapPhase::Cancelled;
                    let _ = bootstrap.phase_tx.send_replace(BootstrapPhase::Cancelled);
                    cancelled_bootstraps.push(id.clone());
                    if let Some(pid) = bootstrap.entry_pid.take() {
                        pids_to_kill.push(pid);
                    }
                }
            }

            for (lease_id, lease) in &mut state.leases {
                if lease.peer_id == peer_id && lease.status.is_reattachable() {
                    lease.status = RemoteLeaseStatus::Revoked;
                    let _ = lease.revoked_tx.send_replace(true);
                    revoked_leases.push(lease_id.clone());
                    pids_to_kill.push(lease.entry_pid);
                }
            }

            (
                cancelled_bootstraps,
                revoked_leases,
                pids_to_kill,
                state.revocation_hook.clone(),
            )
        };

        let mut terminated_pids = Vec::new();
        for pid in pids_to_kill {
            for exit in self.procfs.terminate_lineage(pid).await {
                if !terminated_pids.contains(&exit.pid) {
                    terminated_pids.push(exit.pid);
                }
            }
        }

        if let Some(hook) = hook {
            hook.on_peer_revoked(peer_id).await;
        }

        RevocationReport {
            peer_id: peer_id.to_string(),
            revoked_leases,
            terminated_pids,
            cancelled_bootstraps,
        }
    }

    /// Revoke a single lease by ID and terminate its Remote Entry Process lineage.
    pub async fn revoke_lease(
        &self,
        lease_id: &str,
        caller_peer_id: Option<&str>,
    ) -> Result<RevocationReport, ErrorCode> {
        let (peer_id, entry_pid) = {
            let mut state = self.state.lock().await;
            let lease = state.leases.get_mut(lease_id).ok_or(ErrorCode::NotFound)?;
            if let Some(expected_peer) = caller_peer_id
                && lease.peer_id != expected_peer
            {
                return Err(ErrorCode::NoAccess);
            }
            if !lease.status.is_reattachable() {
                return Err(ErrorCode::BadRequest);
            }
            lease.status = RemoteLeaseStatus::Revoked;
            let _ = lease.revoked_tx.send_replace(true);
            (lease.peer_id.clone(), lease.entry_pid)
        };

        let terminated_pids = self
            .procfs
            .terminate_lineage(entry_pid)
            .await
            .into_iter()
            .map(|exit| exit.pid)
            .collect();

        Ok(RevocationReport {
            peer_id,
            revoked_leases: vec![lease_id.to_string()],
            terminated_pids,
            cancelled_bootstraps: Vec::new(),
        })
    }

    /// Expire all leases whose deadline has elapsed and terminate their lineages.
    pub async fn expire_due_leases(&self) -> Vec<RevocationReport> {
        let now = Instant::now();
        let expired: Vec<(String, String, Pid)> = {
            let mut state = self.state.lock().await;
            let mut due = Vec::new();
            for (lease_id, lease) in &mut state.leases {
                if lease.is_expired_at(now) {
                    lease.status = RemoteLeaseStatus::Expired;
                    let _ = lease.revoked_tx.send_replace(true);
                    due.push((lease.peer_id.clone(), lease_id.clone(), lease.entry_pid));
                }
            }
            due
        };

        let mut reports = Vec::new();
        for (peer_id, lease_id, entry_pid) in expired {
            let terminated_pids = self
                .procfs
                .terminate_lineage(entry_pid)
                .await
                .into_iter()
                .map(|exit| exit.pid)
                .collect();
            reports.push(RevocationReport {
                peer_id,
                revoked_leases: vec![lease_id],
                terminated_pids,
                cancelled_bootstraps: Vec::new(),
            });
        }
        reports
    }

    /// Spawn a background task that periodically reaps expired leases.
    pub fn spawn_lease_reaper(self: &Arc<Self>, interval: Duration) -> JoinHandle<()> {
        let service = Arc::clone(self);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                let _ = service.expire_due_leases().await;
            }
        })
    }

    /// List current leases for operator inspection (`alan remote peers`).
    pub async fn list_leases(&self) -> Vec<RemoteLeaseMetadata> {
        self.expire_due_leases().await;
        self.state
            .lock()
            .await
            .leases
            .values()
            .map(LeaseEntry::metadata)
            .collect()
    }

    pub(crate) async fn allocate_bootstrap(
        &self,
        peer: RemotePeerProvenance,
    ) -> Result<String, ErrorCode> {
        let mut state = self.state.lock().await;
        if state.service_pid.is_none() {
            return Err(ErrorCode::Io);
        }
        let id = format!("b-{}", state.next_bootstrap_id);
        state.next_bootstrap_id += 1;
        let (phase_tx, _phase_rx) = watch::channel(BootstrapPhase::Pending);
        state.bootstraps.insert(
            id.clone(),
            BootstrapEntry {
                peer,
                phase: BootstrapPhase::Pending,
                phase_tx,
                lease_id: None,
                entry_pid: None,
            },
        );
        Ok(id)
    }

    pub(crate) async fn submit_bootstrap_request(
        &self,
        bootstrap_id: &str,
        caller_peer_id: Option<&str>,
        request: RemoteBootstrapRequest,
    ) -> Result<(), ErrorCode> {
        let (service_pid, peer, ttl, user) = {
            let mut state = self.state.lock().await;
            let service_pid = state.service_pid.ok_or(ErrorCode::Io)?;
            let entry = state
                .bootstraps
                .get_mut(bootstrap_id)
                .ok_or(ErrorCode::NotFound)?;
            if let Some(expected) = caller_peer_id
                && entry.peer.peer_id != expected
            {
                return Err(ErrorCode::NoAccess);
            }
            if entry.phase != BootstrapPhase::Pending {
                return Err(ErrorCode::BadRequest);
            }
            entry.phase = BootstrapPhase::Preparing;
            let _ = entry.phase_tx.send_replace(BootstrapPhase::Preparing);
            let requested_ttl = request
                .lease_ttl_secs
                .map(Duration::from_secs)
                .unwrap_or(self.config.default_lease_ttl);
            let ttl = requested_ttl.clamp(self.config.min_lease_ttl, self.config.max_lease_ttl);
            let user = request
                .user
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| self.config.default_user.clone());
            (service_pid, entry.peer.clone(), ttl, user)
        };

        let lease_id = {
            let mut state = self.state.lock().await;
            let id = format!("lease-{}", state.next_lease_id);
            state.next_lease_id += 1;
            id
        };

        let now = Instant::now();
        let now_utc = Utc::now();
        let expires_at_instant = now + ttl;
        let expires_at_utc = now_utc + chrono::Duration::from_std(ttl).unwrap_or_default();
        let expires_at_str = expires_at_utc.to_rfc3339();

        let context_fs = RemoteContextFs::new(RemoteContextSnapshot {
            lease_id: lease_id.clone(),
            peer_id: peer.peer_id.clone(),
            device_label: peer.device_label.clone(),
            transport_path: peer.transport_path.clone(),
            lease_expires_at: expires_at_str.clone(),
        });

        let namespace = LiveNamespace::new(self.login_namespace.snapshot().child());
        if let Some(agent_root) = &self.agent_root {
            namespace.replace_mount(
                "/agent",
                InProcessTransport::new(agent_root.actor_view(AgentActorView::Client)),
                Access::ReadWrite,
            );
        }
        namespace.replace_mount(
            Self::CONTEXT_MOUNT_PATH,
            InProcessTransport::new(context_fs.clone()),
            Access::ReadOnly,
        );

        let entry_pid = match spawn_process(
            &self.procfs,
            Some(service_pid),
            namespace.clone(),
            Credentials::user(&user),
            SHELL_EXECUTABLE,
        )
        .await
        {
            Ok(pid) => pid,
            Err(error) => {
                let mut state = self.state.lock().await;
                if let Some(entry) = state.bootstraps.get_mut(bootstrap_id)
                    && entry.phase == BootstrapPhase::Preparing
                {
                    let failed = BootstrapPhase::Failed(error.to_string());
                    entry.phase = failed.clone();
                    let _ = entry.phase_tx.send_replace(failed);
                }
                return Err(ErrorCode::Io);
            }
        };

        self.procfs
            .bind_live_namespace(entry_pid, namespace.clone())
            .await;
        let command_procfs = self
            .procfs
            .clone()
            .with_runner(Arc::clone(&self.command_runner));
        namespace.replace_mount(
            "/proc",
            InProcessTransport::new(Arc::new(command_procfs.for_live_spawner(
                Some(entry_pid),
                namespace.clone(),
                Credentials::user(&user),
            ))),
            Access::ReadWrite,
        );

        let receipt = RemoteHandoffReceipt {
            bootstrap_id: bootstrap_id.to_string(),
            lease_id: lease_id.clone(),
            entry_pid: entry_pid.as_u64(),
            peer_id: peer.peer_id.clone(),
            lease_expires_at: expires_at_str,
        };

        let cancelled_during_prepare = {
            let mut state = self.state.lock().await;
            if let Some(entry) = state.bootstraps.get_mut(bootstrap_id) {
                if entry.phase != BootstrapPhase::Preparing {
                    true
                } else {
                    let (revoked_tx, _revoked_rx) = watch::channel(false);
                    entry.lease_id = Some(lease_id.clone());
                    entry.entry_pid = Some(entry_pid);
                    entry.phase = BootstrapPhase::Ready(receipt.clone());
                    let _ = entry.phase_tx.send_replace(BootstrapPhase::Ready(receipt));
                    state.leases.insert(
                        lease_id.clone(),
                        LeaseEntry {
                            lease_id,
                            entry_pid,
                            peer_id: peer.peer_id,
                            device_label: peer.device_label,
                            transport_path: peer.transport_path,
                            status: RemoteLeaseStatus::Active,
                            ttl,
                            expires_at_instant,
                            expires_at_utc,
                            namespace,
                            context_fs,
                            revoked_tx,
                        },
                    );
                    false
                }
            } else {
                true
            }
        };

        if cancelled_during_prepare {
            let _ = self.procfs.terminate_lineage(entry_pid).await;
            return Err(ErrorCode::BadRequest);
        }

        Ok(())
    }

    pub(crate) async fn consume_handoff(
        &self,
        bootstrap_id: &str,
        caller_peer_id: Option<&str>,
    ) -> Result<RemoteHandoffReceipt, ErrorCode> {
        let mut rx = {
            let state = self.state.lock().await;
            let entry = state
                .bootstraps
                .get(bootstrap_id)
                .ok_or(ErrorCode::NotFound)?;
            if let Some(expected) = caller_peer_id
                && entry.peer.peer_id != expected
            {
                return Err(ErrorCode::NoAccess);
            }
            entry.phase_tx.subscribe()
        };

        loop {
            let current = rx.borrow().clone();
            match current {
                BootstrapPhase::Pending | BootstrapPhase::Preparing => {
                    if rx.changed().await.is_err() {
                        return Err(ErrorCode::Io);
                    }
                }
                BootstrapPhase::Ready(_) => {
                    let mut state = self.state.lock().await;
                    let entry = state
                        .bootstraps
                        .get_mut(bootstrap_id)
                        .ok_or(ErrorCode::NotFound)?;
                    match std::mem::replace(&mut entry.phase, BootstrapPhase::Consumed) {
                        BootstrapPhase::Ready(receipt) => {
                            let _ = entry.phase_tx.send_replace(BootstrapPhase::Consumed);
                            return Ok(receipt);
                        }
                        other => {
                            entry.phase = other;
                            return Err(ErrorCode::NoAccess);
                        }
                    }
                }
                BootstrapPhase::Consumed => return Err(ErrorCode::NoAccess),
                BootstrapPhase::Cancelled | BootstrapPhase::Failed(_) => {
                    return Err(ErrorCode::Io);
                }
            }
        }
    }

    pub(crate) async fn cancel_bootstrap(
        &self,
        bootstrap_id: &str,
        caller_peer_id: Option<&str>,
    ) -> Result<(), ErrorCode> {
        let pid_to_kill = {
            let mut state = self.state.lock().await;
            let (lease_id, entry_pid) = {
                let entry = state
                    .bootstraps
                    .get_mut(bootstrap_id)
                    .ok_or(ErrorCode::NotFound)?;
                if let Some(expected) = caller_peer_id
                    && entry.peer.peer_id != expected
                {
                    return Err(ErrorCode::NoAccess);
                }
                match entry.phase {
                    BootstrapPhase::Consumed => return Err(ErrorCode::BadRequest),
                    BootstrapPhase::Cancelled => return Ok(()),
                    BootstrapPhase::Pending
                    | BootstrapPhase::Preparing
                    | BootstrapPhase::Ready(_)
                    | BootstrapPhase::Failed(_) => {
                        entry.phase = BootstrapPhase::Cancelled;
                        let _ = entry.phase_tx.send_replace(BootstrapPhase::Cancelled);
                        (entry.lease_id.take(), entry.entry_pid.take())
                    }
                }
            };
            if let Some(lease_id) = lease_id
                && let Some(lease) = state.leases.remove(&lease_id)
            {
                let _ = lease.revoked_tx.send_replace(true);
            }
            entry_pid
        };

        if let Some(pid) = pid_to_kill {
            let _ = self.procfs.terminate_lineage(pid).await;
        }
        Ok(())
    }

    async fn local_inspection_server(&self) -> Result<Arc<RemoteBootstrapFileServer>, ErrorCode> {
        let guard = self.local_view.lock().await;
        guard.clone().ok_or(ErrorCode::Io)
    }

    /// Initialize the default local-inspection `FileServer` adapter for `/srv/remote-access`.
    pub async fn init_local_view(self: &Arc<Self>) {
        let mut guard = self.local_view.lock().await;
        if guard.is_none() {
            *guard = Some(Arc::new(RemoteBootstrapFileServer::new(
                Arc::clone(self),
                None,
            )));
        }
    }
}

#[async_trait]
impl FileServer for RemoteAccessService {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        self.local_inspection_server()
            .await?
            .walk(fid, newfid, names)
            .await
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        self.local_inspection_server().await?.open(fid, mode).await
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        self.local_inspection_server()
            .await?
            .read(fid, offset, count)
            .await
    }

    async fn write(&self, fid: Fid, offset: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        self.local_inspection_server()
            .await?
            .write(fid, offset, data)
            .await
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        self.local_inspection_server().await?.stat(fid).await
    }

    async fn create(
        &self,
        fid: Fid,
        newfid: Fid,
        name: &str,
        kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        self.local_inspection_server()
            .await?
            .create(fid, newfid, name, kind)
            .await
    }

    async fn remove(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.local_inspection_server().await?.remove(fid).await
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.local_inspection_server().await?.clunk(fid).await
    }
}
