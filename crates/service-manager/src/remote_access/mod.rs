//! Remote Access Service (`/srv/remote-access`, ADR-0028 & ADR-0072 M2.1).
//!
//! Owns authenticated cross-host bootstrap (`new/clone` -> `request`, `status`,
//! `handoff`, `ctl`), Remote Entry Process creation cloning the Login Namespace
//! Template, bounded Remote Attachment Leases (`leases/`), lineage-local
//! `/mnt/remote` provenance mounts, and immediate lineage termination on peer
//! revocation or lease expiry.

mod agent_guard;
mod file_server;
mod reverse_export;
#[cfg(test)]
mod tests;
mod types;

pub use reverse_export::{
    REVERSE_EXPORT_MOUNT_PREFIX, ReverseExportAccess, ReverseExportMount, validate_export_name,
};
pub use types::{
    PeerRole, RemoteAccessConfig, RemoteBootstrapRequest, RemoteHandoffReceipt,
    RemoteLeaseMetadata, RemoteLeaseStatus, RemoteNamespaceAttachment, RemotePeerProvenance,
    RemoteRevocationSignal, RemoteTransportRevocationHook, RevocationReport,
};

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use alan_agentfs::{AgentActorView, AgentRootFs};
use alan_ap::{ErrorCode, FileServer, InProcessTransport, WireError, export_file_server};
use alan_kernel::{Access, Credentials, LiveNamespace, MountFs, Pid, ProcFs, ProcessRunner};
use chrono::{DateTime, Utc};
use tokio::io::{AsyncBufRead, AsyncWrite};
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::{process_runner::SystemProcessRunner, process_spawn::spawn_process};

use agent_guard::{SubmittedWorkSet, cancel_submitted_work};
use file_server::RemoteBootstrapFileServer;

/// Executable path for the Service-Manager-started Remote Access Service.
pub const REMOTE_ACCESS_EXECUTABLE: &str = "/bin/remote-access-service";

const SHELL_EXECUTABLE: &str = "/bin/alan-shell";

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
    pub(crate) admission_gen: u64,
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
    pub(crate) role: PeerRole,
    pub(crate) status: RemoteLeaseStatus,
    pub(crate) ttl: Duration,
    pub(crate) expires_at_instant: Instant,
    pub(crate) expires_at_utc: DateTime<Utc>,
    pub(crate) namespace: LiveNamespace,
    pub(crate) submitted_work: SubmittedWorkSet,
    pub(crate) commit_gate: Arc<Mutex<()>>,
    pub(crate) attachment_gen: u64,
    pub(crate) revoked_tx: watch::Sender<bool>,
    pub(crate) reverse_exports: BTreeMap<String, reverse_export::ActiveReverseExport>,
    pub(crate) companion_cancels: BTreeMap<u64, watch::Sender<bool>>,
}

impl LeaseEntry {
    pub(crate) fn metadata(&self) -> RemoteLeaseMetadata {
        RemoteLeaseMetadata {
            lease_id: self.lease_id.clone(),
            entry_pid: self.entry_pid.as_u64(),
            peer_id: self.peer_id.clone(),
            device_label: self.device_label.clone(),
            transport_path: self.transport_path.clone(),
            role: self.role,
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
    pub(crate) next_reverse_export_gen: u64,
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
    peer_revocation_gen: StdMutex<BTreeMap<String, u64>>,
    pub(crate) owner_companion:
        StdMutex<Option<(Arc<AtomicU64>, Arc<crate::OwnerCompanionManager>)>>,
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
        let mut child_ns = login_namespace.snapshot().child();
        // Withhold host-Root `/mnt/work` from remote namespaces so remote peers
        // submit work solely through the lease-tracked `/agent` surface.
        child_ns.unmount("/mnt/work");
        let login_namespace = LiveNamespace::new(child_ns);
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
            peer_revocation_gen: StdMutex::new(BTreeMap::new()),
            owner_companion: StdMutex::new(None),
            state: Mutex::new(RemoteAccessState {
                service_pid: None,
                next_bootstrap_id: 1,
                next_lease_id: 1,
                next_reverse_export_gen: 0,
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

    pub(crate) fn peer_revocation_gen(&self, peer_id: &str) -> u64 {
        self.peer_revocation_gen
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(peer_id)
            .copied()
            .unwrap_or(0)
    }

    fn bump_peer_revocation_gen(&self, peer_id: &str) -> u64 {
        let mut map = self
            .peer_revocation_gen
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let entry = map.entry(peer_id.to_string()).or_insert(0);
        *entry = entry.saturating_add(1);
        *entry
    }

    /// Return a peer-scoped `aP` [`FileServer`] view of `/srv/remote-access`
    /// for an authenticated byte transport to export via [`export_file_server`].
    pub fn bootstrap_server_for_peer(
        self: &Arc<Self>,
        peer: RemotePeerProvenance,
    ) -> Arc<dyn FileServer> {
        let admission_gen = self.peer_revocation_gen(&peer.peer_id);
        Arc::new(RemoteBootstrapFileServer::new(
            Arc::clone(self),
            Some(peer),
            admission_gen,
        ))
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
        lease.attachment_gen = lease.attachment_gen.saturating_add(1);
        let attachment_gen = lease.attachment_gen;
        lease.device_label = peer.device_label.clone();
        lease.transport_path = peer.transport_path.clone();
        lease.role = peer.role;
        lease.expires_at_instant = now + lease.ttl;
        lease.expires_at_utc = now_utc + chrono::Duration::from_std(lease.ttl).unwrap_or_default();
        Ok(RemoteNamespaceAttachment {
            lease_id: lease.lease_id.clone(),
            entry_pid: lease.entry_pid,
            namespace: Arc::new(MountFs::from_live_namespace(lease.namespace.clone())),
            revoked: RemoteRevocationSignal::new(lease.revoked_tx.subscribe()),
            attachment_gen,
        })
    }

    /// Mark an active lease as detached after transport loss.
    /// The Remote Entry Process remains alive for its bounded TTL survival window.
    pub async fn mark_lease_detached(&self, lease_id: &str) {
        self.mark_lease_detached_if_gen(lease_id, None).await;
    }

    async fn mark_lease_detached_if_gen(&self, lease_id: &str, expected_gen: Option<u64>) {
        let now = Instant::now();
        let now_utc = Utc::now();
        let mut state = self.state.lock().await;
        if let Some(lease) = state.leases.get_mut(lease_id)
            && lease.status == RemoteLeaseStatus::Active
            && expected_gen.is_none_or(|expected| lease.attachment_gen == expected)
        {
            lease.status = RemoteLeaseStatus::Detached;
            lease.expires_at_instant = now + lease.ttl;
            lease.expires_at_utc =
                now_utc + chrono::Duration::from_std(lease.ttl).unwrap_or_default();
            reverse_export::clear_lease_reverse_exports(lease);
        }
    }

    async fn renew_active_lease(&self, lease_id: &str, expected_gen: u64) {
        let now = Instant::now();
        let now_utc = Utc::now();
        let mut state = self.state.lock().await;
        if let Some(lease) = state.leases.get_mut(lease_id)
            && lease.status == RemoteLeaseStatus::Active
            && lease.attachment_gen == expected_gen
        {
            lease.expires_at_instant = now + lease.ttl;
            lease.expires_at_utc =
                now_utc + chrono::Duration::from_std(lease.ttl).unwrap_or_default();
        }
    }

    async fn lease_ttl(&self, lease_id: &str) -> Option<Duration> {
        self.state
            .lock()
            .await
            .leases
            .get(lease_id)
            .map(|lease| lease.ttl)
    }

    /// Serve a direct `aP` stream for an attached remote namespace, renewing the
    /// active lease while connected and racing [`export_file_server`] against
    /// [`RemoteRevocationSignal::cancelled`].
    ///
    /// Automatically marks the lease detached if the byte stream closes without
    /// revocation and no newer replacement stream has already attached.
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
        let attachment_gen = attachment.attachment_gen;
        let renew_interval = self
            .lease_ttl(&lease_id)
            .await
            .map(|ttl| (ttl / 2).max(Duration::from_millis(10)))
            .unwrap_or(Duration::from_secs(60));
        let mut renew_ticker = tokio::time::interval(renew_interval);
        renew_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        renew_ticker.tick().await;
        let export_fut = export_file_server(attachment.namespace, reader, writer);
        tokio::pin!(export_fut);
        loop {
            tokio::select! {
                biased;
                () = attachment.revoked.cancelled() => {
                    return Err(WireError::Closed);
                }
                result = &mut export_fut => {
                    if !attachment.revoked.is_cancelled() {
                        self.mark_lease_detached_if_gen(&lease_id, Some(attachment_gen))
                            .await;
                    }
                    return result;
                }
                _ = renew_ticker.tick() => {
                    self.renew_active_lease(&lease_id, attachment_gen).await;
                }
            }
        }
    }

    /// Immediately revoke `peer_id`: cancel pending bootstraps, expire all
    /// leases, signal active streams, invoke the transport revocation hook,
    /// and terminate every Remote Entry Process lineage (root + descendants).
    pub async fn revoke_peer(&self, peer_id: &str) -> RevocationReport {
        match self.revoke_peer_checked(peer_id).await {
            Ok(report) => report,
            Err(_) => RevocationReport {
                peer_id: peer_id.to_string(),
                ..RevocationReport::default()
            },
        }
    }

    /// Same as [`Self::revoke_peer`], propagating any transport deauthorization
    /// persistence error returned by [`RemoteTransportRevocationHook`].
    pub async fn revoke_peer_checked(&self, peer_id: &str) -> Result<RevocationReport, ErrorCode> {
        let (cancelled_bootstraps, revoked_leases, pids_to_kill, lease_guards, hook) = {
            let mut state = self.state.lock().await;
            self.bump_peer_revocation_gen(peer_id);
            let mut cancelled_bootstraps = Vec::new();
            let mut revoked_leases = Vec::new();
            let mut pids_to_kill = Vec::new();
            let mut lease_guards = Vec::new();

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
                    reverse_export::clear_lease_reverse_exports(lease);
                    revoked_leases.push(lease_id.clone());
                    pids_to_kill.push(lease.entry_pid);
                    lease_guards.push((
                        Arc::clone(&lease.commit_gate),
                        Arc::clone(&lease.submitted_work),
                    ));
                }
            }

            (
                cancelled_bootstraps,
                revoked_leases,
                pids_to_kill,
                lease_guards,
                state.revocation_hook.clone(),
            )
        };

        let mut submitted_work = BTreeSet::new();
        for (gate, work_set) in lease_guards {
            let _guard = gate.lock().await;
            submitted_work.extend(
                work_set
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .iter()
                    .cloned(),
            );
        }
        cancel_submitted_work(
            self.agent_root.as_ref(),
            submitted_work.into_iter().collect(),
        )
        .await;

        let mut terminated_pids = Vec::new();
        for pid in pids_to_kill {
            for exit in self.procfs.terminate_lineage(pid).await {
                if !terminated_pids.contains(&exit.pid) {
                    terminated_pids.push(exit.pid);
                }
            }
        }

        if let Some(hook) = hook {
            hook.on_peer_revoked(peer_id).await?;
        }

        Ok(RevocationReport {
            peer_id: peer_id.to_string(),
            revoked_leases,
            terminated_pids,
            cancelled_bootstraps,
        })
    }

    /// Revoke a single lease by ID and terminate its Remote Entry Process lineage.
    pub async fn revoke_lease(
        &self,
        lease_id: &str,
        caller_peer_id: Option<&str>,
    ) -> Result<RevocationReport, ErrorCode> {
        let (peer_id, entry_pid, commit_gate, work_set) = {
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
            reverse_export::clear_lease_reverse_exports(lease);
            (
                lease.peer_id.clone(),
                lease.entry_pid,
                Arc::clone(&lease.commit_gate),
                Arc::clone(&lease.submitted_work),
            )
        };

        let submitted_work = {
            let _guard = commit_gate.lock().await;
            work_set
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .iter()
                .cloned()
                .collect()
        };
        cancel_submitted_work(self.agent_root.as_ref(), submitted_work).await;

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
        let expired = {
            let mut state = self.state.lock().await;
            let mut due = Vec::new();
            for (lease_id, lease) in &mut state.leases {
                if lease.is_expired_at(now) {
                    lease.status = RemoteLeaseStatus::Expired;
                    let _ = lease.revoked_tx.send_replace(true);
                    reverse_export::clear_lease_reverse_exports(lease);
                    due.push((
                        lease.peer_id.clone(),
                        lease_id.clone(),
                        lease.entry_pid,
                        Arc::clone(&lease.commit_gate),
                        Arc::clone(&lease.submitted_work),
                    ));
                }
            }
            due
        };

        let mut reports = Vec::new();
        for (peer_id, lease_id, entry_pid, commit_gate, work_set) in expired {
            let submitted_work = {
                let _guard = commit_gate.lock().await;
                work_set
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .iter()
                    .cloned()
                    .collect()
            };
            cancel_submitted_work(self.agent_root.as_ref(), submitted_work).await;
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
        admission_gen: u64,
    ) -> Result<String, ErrorCode> {
        let mut state = self.state.lock().await;
        if self.peer_revocation_gen(&peer.peer_id) != admission_gen {
            return Err(ErrorCode::NoAccess);
        }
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
                admission_gen,
                phase: BootstrapPhase::Pending,
                phase_tx,
                lease_id: None,
                entry_pid: None,
            },
        );
        Ok(id)
    }

    pub(crate) async fn submit_bootstrap_request(
        self: &Arc<Self>,
        bootstrap_id: &str,
        caller_peer_id: Option<&str>,
        request: RemoteBootstrapRequest,
    ) -> Result<(), ErrorCode> {
        let (service_pid, peer, admission_gen, ttl, user) = {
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
            if self.peer_revocation_gen(&entry.peer.peer_id) != entry.admission_gen {
                entry.phase = BootstrapPhase::Cancelled;
                let _ = entry.phase_tx.send_replace(BootstrapPhase::Cancelled);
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
            (
                service_pid,
                entry.peer.clone(),
                entry.admission_gen,
                ttl,
                user,
            )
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

        let (revoked_tx, revoked_rx) = watch::channel(false);
        let submitted_work = Arc::new(StdMutex::new(BTreeSet::new()));
        let commit_gate = Arc::new(Mutex::new(()));
        let namespace = LiveNamespace::new(self.login_namespace.snapshot().child());
        if let Some(agent_root) = &self.agent_root {
            let tracked = RemoteBootstrapFileServer::for_lease_agent(
                Arc::clone(self),
                agent_root,
                Arc::clone(&submitted_work),
                Arc::clone(&commit_gate),
                revoked_rx.clone(),
            );
            namespace.replace_mount(
                "/agent",
                InProcessTransport::new(tracked),
                Access::ReadWrite,
            );
        }
        namespace.replace_mount(
            Self::CONTEXT_MOUNT_PATH,
            InProcessTransport::new(RemoteBootstrapFileServer::for_lease_context(
                Arc::clone(self),
                lease_id.clone(),
            )),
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
        let scoped_procfs = RemoteBootstrapFileServer::for_lease_proc(
            Arc::clone(self),
            Arc::new(command_procfs.for_live_spawner(
                Some(entry_pid),
                namespace.clone(),
                Credentials::user(&user),
            )),
            entry_pid,
            revoked_rx,
        );
        namespace.replace_mount(
            "/proc",
            InProcessTransport::new(scoped_procfs),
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
            if self.peer_revocation_gen(&peer.peer_id) != admission_gen {
                if let Some(entry) = state.bootstraps.get_mut(bootstrap_id) {
                    entry.phase = BootstrapPhase::Cancelled;
                    let _ = entry.phase_tx.send_replace(BootstrapPhase::Cancelled);
                }
                true
            } else if let Some(entry) = state.bootstraps.get_mut(bootstrap_id) {
                if entry.phase != BootstrapPhase::Preparing {
                    true
                } else {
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
                            role: peer.role,
                            status: RemoteLeaseStatus::Active,
                            ttl,
                            expires_at_instant,
                            expires_at_utc,
                            namespace,
                            submitted_work,
                            commit_gate,
                            attachment_gen: 0,
                            revoked_tx,
                            reverse_exports: BTreeMap::new(),
                            companion_cancels: BTreeMap::new(),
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
        let (pid_to_kill, lease_guard) = {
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
            let lease_guard = if let Some(lease_id) = lease_id
                && let Some(mut lease) = state.leases.remove(&lease_id)
            {
                let _ = lease.revoked_tx.send_replace(true);
                reverse_export::clear_lease_reverse_exports(&mut lease);
                Some((lease.commit_gate, lease.submitted_work))
            } else {
                None
            };
            (entry_pid, lease_guard)
        };

        if let Some((commit_gate, work_set)) = lease_guard {
            let submitted_work = {
                let _guard = commit_gate.lock().await;
                work_set
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .iter()
                    .cloned()
                    .collect()
            };
            cancel_submitted_work(self.agent_root.as_ref(), submitted_work).await;
        }

        if let Some(pid) = pid_to_kill {
            let _ = self.procfs.terminate_lineage(pid).await;
        }
        Ok(())
    }

    pub(crate) async fn local_inspection_server(
        &self,
    ) -> Result<Arc<RemoteBootstrapFileServer>, ErrorCode> {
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
                0,
            )));
        }
    }
}
