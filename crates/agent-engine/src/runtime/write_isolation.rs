//! Tiered Host Mount write isolation: `read_only` concurrency, per-grant FIFO
//! `shared_queue` serialization, and explicit `cow_workspace` / `worktree` isolation port.

use std::collections::{BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use alan_agent_protocol::{SpawnHostMount, SpawnMountAccess};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::project_workstreams::WorkstreamWriteMode;

/// Backing mechanism used for an isolated write workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IsolatedWorkspaceBacking {
    /// Native OS copy-on-write clone (APFS `clonefile` / Linux `FICLONE`).
    OsCowClone,
    /// Isolated `git worktree` fallback when native CoW cloning is unavailable.
    GitWorktree,
}

/// Source capture policy for an isolated writable workspace allocation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IsolatedSourceMode {
    /// Snapshot the current Host working tree (including uncommitted edits).
    #[default]
    WorkingTreeSnapshot,
    /// Require a verified Git commit or branch and materialize a strictly clean
    /// detached worktree without copying uncommitted Host edits.
    CleanGitBase {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_rev: Option<String>,
        #[serde(default)]
        require_clean_host_tree: bool,
    },
}

const fn default_allow_commit() -> bool {
    true
}

/// Request sent by Root to allocate an isolated writable workspace for a child workstream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IsolatedWorkspaceRequest {
    pub workstream_name: String,
    pub source_grant_id: String,
    pub source_namespace_path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollout_ref: Option<String>,
    pub why: String,
    #[serde(default)]
    pub source_mode: IsolatedSourceMode,
    #[serde(default = "default_allow_commit")]
    pub allow_commit: bool,
}

/// Opaque isolated workspace allocation returned by [`WorkspaceIsolationPort`].
///
/// Never exposes raw Host filesystem staging paths to Ring 3/4 callers (`ADR-0050`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IsolatedWorkspaceAllocation {
    pub workspace_ref: String,
    pub backing: IsolatedWorkspaceBacking,
    /// Narrowed `ReadWrite` Host Mount grant covering only the isolated workspace.
    pub narrowed_grant: SpawnHostMount,
    /// Optional Git branch name when backed by `git worktree`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_ref: Option<String>,
}

/// Sync-back outcome for an isolated write workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceSyncStatus {
    /// Diff collected and awaiting explicit Root/user merge or sync-back confirmation.
    PendingMerge,
    /// Synced back cleanly into the primary Host working tree after 3-way check.
    SyncedBack,
    /// Aborted fail-closed due to concurrent Host edits detected in 3-way check.
    ConflictAborted,
}

/// Typed conflict entry reported when 3-way sync-back detects concurrent Host edits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSyncConflict {
    pub path: String,
    pub reason: String,
}

/// Explicit diff and merge/sync-back handoff contract returned on isolated workstream completion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceMergeHandoff {
    pub workspace_ref: String,
    pub backing: IsolatedWorkspaceBacking,
    pub source_grant_id: String,
    pub workstream_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollout_ref: Option<String>,
    pub why: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed_files: Vec<String>,
    pub diff_summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch_evidence_ref: Option<String>,
    pub sync_status: WorkspaceSyncStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<WorkspaceSyncConflict>,
}

/// Opaque canonical resource ancestry path identifying a writable Host directory
/// without exposing raw Host filesystem paths above `alan-os-host` (`ADR-0050`).
///
/// Two resource paths overlap iff one is a prefix of the other (identical path,
/// symlink/grant alias, or parent/child nesting). Disjoint sibling paths never overlap.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct OpaqueResourcePath(Vec<String>);

impl OpaqueResourcePath {
    /// Construct an opaque resource path from non-empty ordered root-to-leaf identity tokens.
    pub fn from_tokens(tokens: Vec<String>) -> Option<Self> {
        (!tokens.is_empty() && tokens.iter().all(|t| !t.is_empty())).then_some(Self(tokens))
    }

    /// Fallback resource key scoped to a single grant identifier when no Host
    /// path resolver is attached.
    pub fn from_grant_id(grant_id: &str) -> Self {
        Self(vec![format!("grant:{grant_id}")])
    }

    /// Returns true when `self` and `other` target the same directory, an alias,
    /// or a parent/child nested directory. Empty deserialized paths fail closed.
    pub fn overlaps(&self, other: &Self) -> bool {
        if self.0.is_empty() || other.0.is_empty() {
            return true;
        }
        let shared = self.0.len().min(other.0.len());
        self.0[..shared] == other.0[..shared]
    }
}

/// Host-agnostic port for allocating, inspecting, syncing back, and discarding isolated
/// `cow_workspace` / `worktree` clones (`Task 3.1` / `@cow-substrate` integration seam).
#[async_trait]
pub trait WorkspaceIsolationPort: Send + Sync + std::fmt::Debug {
    /// Resolve `grant_id` into an opaque canonical Host resource path so coupled writes
    /// serialize even when different grants alias or nest the same directory.
    fn resolve_write_resource(&self, _grant_id: &str) -> Option<OpaqueResourcePath> {
        None
    }
    /// Execute an explicit offline check. Only the supplied files may enter the
    /// disposable guest. A missing Host implementation must never run it locally.
    async fn check_in_guest(
        &self,
        _isolation: alan_agent_protocol::ExecutionIsolation,
        _owner: u64,
        _grant: &str,
        _command: String,
        _files: Vec<(PathBuf, Vec<u8>)>,
        _timeout: std::time::Duration,
    ) -> Result<crate::tools::ExecResult> {
        bail!("this Host cannot provide guest isolation")
    }

    /// Allocate an isolated writable workspace and return its narrowed Host Mount grant.
    async fn allocate_workspace(
        &self,
        request: IsolatedWorkspaceRequest,
    ) -> Result<IsolatedWorkspaceAllocation>;

    /// Collect the non-destructive diff / `.patch` merge handoff after child execution finishes.
    async fn collect_handoff(
        &self,
        allocation: &IsolatedWorkspaceAllocation,
        workstream_name: &str,
        rollout_ref: Option<&str>,
        why: &str,
    ) -> Result<WorkspaceMergeHandoff>;

    /// Apply only the handoff the caller explicitly authorized after preview.
    /// No implicit collection, upgrade to a newer revision or authority from evidence.
    async fn sync_back(
        &self,
        allocation: &IsolatedWorkspaceAllocation,
        approved: &WorkspaceMergeHandoff,
    ) -> Result<WorkspaceMergeHandoff>;

    /// Discard an isolated workspace after merge or cancellation.
    async fn discard_workspace(&self, workspace_ref: &str) -> Result<()>;
}

#[derive(Debug)]
struct ActiveResourceLock {
    lock_id: u64,
    owner: String,
    resources: Vec<OpaqueResourcePath>,
}

#[derive(Debug)]
struct ResourceWaiter {
    waiter_id: u64,
    owner: String,
    resources: Vec<OpaqueResourcePath>,
    tx: oneshot::Sender<u64>,
}

#[derive(Default, Debug)]
struct SharedWriteQueueState {
    next_id: u64,
    active: Vec<ActiveResourceLock>,
    waiters: VecDeque<ResourceWaiter>,
}

impl SharedWriteQueueState {
    fn alloc_id(&mut self) -> u64 {
        self.next_id = self.next_id.saturating_add(1);
        self.next_id
    }

    fn resources_overlap(a: &[OpaqueResourcePath], b: &[OpaqueResourcePath]) -> bool {
        a.iter().any(|ra| b.iter().any(|rb| ra.overlaps(rb)))
    }

    fn promote_waiters(&mut self) {
        let mut remaining = VecDeque::with_capacity(self.waiters.len());
        let mut blocked_resources: Vec<OpaqueResourcePath> = Vec::new();
        while let Some(waiter) = self.waiters.pop_front() {
            if waiter.tx.is_closed() {
                continue;
            }
            let conflicts_active = self
                .active
                .iter()
                .any(|lock| Self::resources_overlap(&lock.resources, &waiter.resources));
            let conflicts_earlier_waiter =
                Self::resources_overlap(&blocked_resources, &waiter.resources);
            if !conflicts_active && !conflicts_earlier_waiter {
                let lock_id = self.alloc_id();
                let owner = waiter.owner;
                let resources = waiter.resources;
                if waiter.tx.send(lock_id).is_ok() {
                    self.active.push(ActiveResourceLock {
                        lock_id,
                        owner,
                        resources,
                    });
                }
            } else {
                blocked_resources.extend(waiter.resources.iter().cloned());
                remaining.push_back(waiter);
            }
        }
        self.waiters = remaining;
    }

    fn release_lock(&mut self, lock_id: u64) {
        let before = self.active.len();
        self.active.retain(|lock| lock.lock_id != lock_id);
        if self.active.len() != before {
            self.promote_waiters();
        }
    }
}

/// In-instance strict FIFO queue serializing coupled `shared_queue` writers across
/// identical, aliased, and parent/child overlapping Host resources.
#[derive(Clone, Default, Debug)]
pub struct SharedWriteQueueRegistry {
    state: Arc<Mutex<SharedWriteQueueState>>,
}

/// Composite RAII guard holding exclusive FIFO permits across all target write resources.
#[derive(Debug, Default)]
pub struct SharedWriteGuard {
    state: Option<Arc<Mutex<SharedWriteQueueState>>>,
    lock_id: u64,
    resource_count: usize,
    released: bool,
}

impl SharedWriteGuard {
    /// Returns the number of serialized write resources held.
    pub fn len(&self) -> usize {
        self.resource_count
    }

    /// Returns true when no write resources are held.
    pub fn is_empty(&self) -> bool {
        self.resource_count == 0
    }

    fn release_now(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        if let Some(state) = &self.state {
            let mut guard = state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.release_lock(self.lock_id);
        }
    }
}

impl Drop for SharedWriteGuard {
    fn drop(&mut self) {
        self.release_now();
    }
}

impl SharedWriteQueueRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns true if `grant_id` currently has an active `shared_queue` writer.
    pub fn is_grant_busy(&self, grant_id: &str) -> bool {
        self.is_resource_busy(&OpaqueResourcePath::from_grant_id(grant_id))
    }

    /// Returns true if any active or queued `shared_queue` writer overlaps `resource`.
    pub fn is_resource_busy(&self, resource: &OpaqueResourcePath) -> bool {
        self.is_any_resource_busy(std::slice::from_ref(resource))
    }

    /// Returns true if any active or queued `shared_queue` writer overlaps any item in `resources`.
    pub fn is_any_resource_busy(&self, resources: &[OpaqueResourcePath]) -> bool {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state
            .active
            .iter()
            .any(|lock| SharedWriteQueueState::resources_overlap(&lock.resources, resources))
            || state.waiters.iter().any(|waiter| {
                !waiter.tx.is_closed()
                    && SharedWriteQueueState::resources_overlap(&waiter.resources, resources)
            })
    }

    /// Returns the current active writer label for `grant_id`, if any.
    pub fn active_writer(&self, grant_id: &str) -> Option<String> {
        self.active_writer_for_resource(&OpaqueResourcePath::from_grant_id(grant_id))
    }

    /// Returns the current active writer label overlapping `resource`, if any.
    pub fn active_writer_for_resource(&self, resource: &OpaqueResourcePath) -> Option<String> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state
            .active
            .iter()
            .find(|lock| lock.resources.iter().any(|r| r.overlaps(resource)))
            .map(|lock| lock.owner.clone())
    }

    /// Acquire exclusive FIFO `shared_queue` permits for all `grant_ids` in sorted order.
    pub async fn acquire_grants_fifo(
        &self,
        grant_ids: &[String],
        owner_label: &str,
        cancel: &CancellationToken,
    ) -> Result<SharedWriteGuard> {
        let unique_sorted: BTreeSet<String> = grant_ids.iter().cloned().collect();
        let resources: Vec<OpaqueResourcePath> = unique_sorted
            .into_iter()
            .map(|id| OpaqueResourcePath::from_grant_id(&id))
            .collect();
        self.acquire_resources_fifo(&resources, owner_label, cancel)
            .await
    }

    /// Acquire exclusive FIFO `shared_queue` permits for all `resources`, serializing
    /// identical, aliased, and parent/child overlapping directories atomically.
    pub async fn acquire_resources_fifo(
        &self,
        resources: &[OpaqueResourcePath],
        owner_label: &str,
        cancel: &CancellationToken,
    ) -> Result<SharedWriteGuard> {
        let unique: Vec<OpaqueResourcePath> = resources
            .iter()
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if unique.is_empty() {
            return Ok(SharedWriteGuard::default());
        }
        if cancel.is_cancelled() {
            bail!("Shared write queue acquisition cancelled for `{owner_label}`");
        }

        let resource_count = unique.len();
        let queued = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let conflicts_active = state
                .active
                .iter()
                .any(|lock| SharedWriteQueueState::resources_overlap(&lock.resources, &unique));
            let conflicts_waiters = state
                .waiters
                .iter()
                .any(|w| SharedWriteQueueState::resources_overlap(&w.resources, &unique));
            if !conflicts_active && !conflicts_waiters {
                let lock_id = state.alloc_id();
                state.active.push(ActiveResourceLock {
                    lock_id,
                    owner: owner_label.to_string(),
                    resources: unique,
                });
                Ok(lock_id)
            } else {
                let waiter_id = state.alloc_id();
                let (tx, rx) = oneshot::channel();
                state.waiters.push_back(ResourceWaiter {
                    waiter_id,
                    owner: owner_label.to_string(),
                    resources: unique,
                    tx,
                });
                Err((waiter_id, rx))
            }
        };

        struct PendingWaiter {
            state: Arc<Mutex<SharedWriteQueueState>>,
            waiter_id: u64,
            rx: oneshot::Receiver<u64>,
            disarmed: bool,
        }

        impl Drop for PendingWaiter {
            fn drop(&mut self) {
                if self.disarmed {
                    return;
                }
                let mut state = self
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if let Ok(lock_id) = self.rx.try_recv() {
                    state.release_lock(lock_id);
                } else {
                    state.waiters.retain(|w| w.waiter_id != self.waiter_id);
                    state.promote_waiters();
                }
            }
        }

        let (waiter_id, rx) = match queued {
            Ok(lock_id) => {
                return Ok(SharedWriteGuard {
                    state: Some(Arc::clone(&self.state)),
                    lock_id,
                    resource_count,
                    released: false,
                });
            }
            Err(pair) => pair,
        };
        let mut pending = PendingWaiter {
            state: Arc::clone(&self.state),
            waiter_id,
            rx,
            disarmed: false,
        };

        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                drop(pending);
                bail!("Shared write queue acquisition cancelled for `{owner_label}`");
            }
            res = &mut pending.rx => {
                pending.disarmed = true;
                let lock_id = res.context("shared write queue waiter dropped unexpectedly")?;
                Ok(SharedWriteGuard {
                    state: Some(Arc::clone(&self.state)),
                    lock_id,
                    resource_count,
                    released: false,
                })
            }
        }
    }
}

/// Resolve opaque writable resource keys for `host_mounts` using `port` when available.
pub(crate) fn resolve_write_resources(
    host_mounts: &[SpawnHostMount],
    port: Option<&Arc<dyn WorkspaceIsolationPort>>,
) -> Vec<OpaqueResourcePath> {
    let mut resources: BTreeSet<OpaqueResourcePath> = BTreeSet::new();
    for mount in host_mounts
        .iter()
        .filter(|m| m.access == SpawnMountAccess::ReadWrite)
    {
        let resolved = port
            .and_then(|p| p.resolve_write_resource(&mount.grant))
            .unwrap_or_else(|| OpaqueResourcePath::from_grant_id(&mount.grant));
        resources.insert(resolved);
    }
    resources.into_iter().collect()
}

/// Resolve the effective [`WorkstreamWriteMode`] from request flags and active grant contention.
#[cfg(test)]
pub(crate) fn resolve_effective_write_mode(
    read_only: bool,
    requested_mode: Option<WorkstreamWriteMode>,
    escalate_on_contention: bool,
    host_mounts: &[SpawnHostMount],
    queue: &SharedWriteQueueRegistry,
) -> std::result::Result<WorkstreamWriteMode, String> {
    let resources = resolve_write_resources(host_mounts, None);
    resolve_effective_write_mode_with_resources(
        read_only,
        requested_mode,
        escalate_on_contention,
        host_mounts,
        &resources,
        queue,
    )
}

/// Resolve the effective [`WorkstreamWriteMode`] from request flags and resolved
/// canonical Host resource contention (covering aliased and nested grants).
pub(crate) fn resolve_effective_write_mode_with_resources(
    read_only: bool,
    requested_mode: Option<WorkstreamWriteMode>,
    escalate_on_contention: bool,
    host_mounts: &[SpawnHostMount],
    rw_resources: &[OpaqueResourcePath],
    queue: &SharedWriteQueueRegistry,
) -> std::result::Result<WorkstreamWriteMode, String> {
    let rw_mount_count = host_mounts
        .iter()
        .filter(|m| m.access == SpawnMountAccess::ReadWrite)
        .count();
    let has_rw_mounts = rw_mount_count > 0;

    if read_only {
        if matches!(
            requested_mode,
            Some(WorkstreamWriteMode::SharedQueue | WorkstreamWriteMode::Worktree)
        ) {
            return Err(
                "Read-only subagent cannot request `shared_queue` or `worktree` write_mode."
                    .to_string(),
            );
        }
        return Ok(WorkstreamWriteMode::ReadOnly);
    }

    match requested_mode {
        Some(WorkstreamWriteMode::ReadOnly) => {
            if has_rw_mounts {
                return Err(
                    "Workstream with `write_mode = \"read_only\"` cannot request `read_write` host_mounts."
                        .to_string(),
                );
            }
            Ok(WorkstreamWriteMode::ReadOnly)
        }
        Some(WorkstreamWriteMode::Worktree) => {
            if !has_rw_mounts {
                return Err(
                    "Workstream with `write_mode = \"worktree\"` requires at least one `read_write` host_mount."
                        .to_string(),
                );
            }
            Ok(WorkstreamWriteMode::Worktree)
        }
        Some(WorkstreamWriteMode::SharedQueue) => {
            if !has_rw_mounts {
                Ok(WorkstreamWriteMode::ReadOnly)
            } else {
                Ok(WorkstreamWriteMode::SharedQueue)
            }
        }
        None => {
            if !has_rw_mounts {
                Ok(WorkstreamWriteMode::ReadOnly)
            } else if escalate_on_contention
                && rw_mount_count == 1
                && queue.is_any_resource_busy(rw_resources)
            {
                Ok(WorkstreamWriteMode::Worktree)
            } else {
                Ok(WorkstreamWriteMode::SharedQueue)
            }
        }
    }
}

#[cfg(test)]
#[path = "write_isolation_tests.rs"]
mod tests;
