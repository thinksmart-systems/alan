//! Tiered Host Mount write isolation: `read_only` concurrency, per-grant FIFO
//! `shared_queue` serialization, and explicit `cow_workspace` / `worktree` isolation port.

use std::collections::{BTreeSet, HashMap, VecDeque};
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

/// Request sent by Root to allocate an isolated writable workspace for a child workstream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IsolatedWorkspaceRequest {
    pub workstream_name: String,
    pub source_grant_id: String,
    pub source_namespace_path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollout_ref: Option<String>,
    pub why: String,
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

/// Host-agnostic port for allocating, inspecting, syncing back, and discarding isolated
/// `cow_workspace` / `worktree` clones (`Task 3.1` / `@cow-substrate` integration seam).
#[async_trait]
pub trait WorkspaceIsolationPort: Send + Sync + std::fmt::Debug {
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
struct FifoWaiter {
    owner: String,
    tx: oneshot::Sender<()>,
}

#[derive(Default, Debug)]
struct GrantQueueState {
    active_owner: Option<String>,
    waiters: VecDeque<FifoWaiter>,
}

/// In-instance per-grant strict FIFO queue serializing routine `shared_queue` writers.
#[derive(Clone, Default, Debug)]
pub struct SharedWriteQueueRegistry {
    queues: Arc<Mutex<HashMap<String, GrantQueueState>>>,
}

/// RAII permit holding exclusive `shared_queue` access for one grant.
#[derive(Debug)]
struct SingleGrantWritePermit {
    queues: Arc<Mutex<HashMap<String, GrantQueueState>>>,
    grant_id: String,
    released: bool,
}

impl SingleGrantWritePermit {
    fn release_now(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        let mut queues = self
            .queues
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(state) = queues.get_mut(&self.grant_id) else {
            return;
        };
        while let Some(waiter) = state.waiters.pop_front() {
            let next_owner = waiter.owner.clone();
            if waiter.tx.send(()).is_ok() {
                state.active_owner = Some(next_owner);
                return;
            }
        }
        state.active_owner = None;
    }
}

impl Drop for SingleGrantWritePermit {
    fn drop(&mut self) {
        self.release_now();
    }
}

/// Composite RAII guard holding per-grant FIFO permits across all target write grants.
#[derive(Debug, Default)]
pub struct SharedWriteGuard {
    permits: Vec<SingleGrantWritePermit>,
}

impl SharedWriteGuard {
    /// Returns the number of serialized grant permits held.
    pub fn len(&self) -> usize {
        self.permits.len()
    }

    /// Returns true when no grant permits are held.
    pub fn is_empty(&self) -> bool {
        self.permits.is_empty()
    }
}

impl SharedWriteQueueRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns true if `grant_id` currently has an active `shared_queue` writer.
    pub fn is_grant_busy(&self, grant_id: &str) -> bool {
        let queues = self
            .queues
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        queues
            .get(grant_id)
            .is_some_and(|state| state.active_owner.is_some())
    }

    /// Returns the current active writer label for `grant_id`, if any.
    pub fn active_writer(&self, grant_id: &str) -> Option<String> {
        let queues = self
            .queues
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        queues
            .get(grant_id)
            .and_then(|state| state.active_owner.clone())
    }

    /// Acquire exclusive FIFO `shared_queue` permits for all `grant_ids` in sorted order.
    pub async fn acquire_grants_fifo(
        &self,
        grant_ids: &[String],
        owner_label: &str,
        cancel: &CancellationToken,
    ) -> Result<SharedWriteGuard> {
        let unique_sorted: BTreeSet<String> = grant_ids.iter().cloned().collect();
        let mut permits = Vec::with_capacity(unique_sorted.len());
        for grant_id in unique_sorted {
            let permit = self.acquire_single(&grant_id, owner_label, cancel).await?;
            permits.push(permit);
        }
        Ok(SharedWriteGuard { permits })
    }

    async fn acquire_single(
        &self,
        grant_id: &str,
        owner_label: &str,
        cancel: &CancellationToken,
    ) -> Result<SingleGrantWritePermit> {
        if cancel.is_cancelled() {
            bail!("Shared write queue acquisition cancelled for grant `{grant_id}`");
        }
        let maybe_rx = {
            let mut queues = self
                .queues
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let state = queues.entry(grant_id.to_string()).or_default();
            if state.active_owner.is_none() && state.waiters.is_empty() {
                state.active_owner = Some(owner_label.to_string());
                None
            } else {
                let (tx, rx) = oneshot::channel();
                state.waiters.push_back(FifoWaiter {
                    owner: owner_label.to_string(),
                    tx,
                });
                Some(rx)
            }
        };

        let Some(mut rx) = maybe_rx else {
            return Ok(SingleGrantWritePermit {
                queues: Arc::clone(&self.queues),
                grant_id: grant_id.to_string(),
                released: false,
            });
        };

        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                // If ownership was handed to us concurrently with cancellation, release it so
                // subsequent FIFO waiters are never starved.
                if rx.try_recv().is_ok() {
                    let permit = SingleGrantWritePermit {
                        queues: Arc::clone(&self.queues),
                        grant_id: grant_id.to_string(),
                        released: false,
                    };
                    drop(permit);
                }
                bail!("Shared write queue acquisition cancelled for grant `{grant_id}`");
            }
            res = &mut rx => {
                res.context("shared write queue waiter dropped unexpectedly")?;
                Ok(SingleGrantWritePermit {
                    queues: Arc::clone(&self.queues),
                    grant_id: grant_id.to_string(),
                    released: false,
                })
            }
        }
    }
}

/// Resolve the effective [`WorkstreamWriteMode`] from request flags and active grant contention.
pub(crate) fn resolve_effective_write_mode(
    read_only: bool,
    requested_mode: Option<WorkstreamWriteMode>,
    escalate_on_contention: bool,
    host_mounts: &[SpawnHostMount],
    queue: &SharedWriteQueueRegistry,
) -> std::result::Result<WorkstreamWriteMode, String> {
    let rw_grants: Vec<&str> = host_mounts
        .iter()
        .filter(|m| m.access == SpawnMountAccess::ReadWrite)
        .map(|m| m.grant.as_str())
        .collect();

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
            if !rw_grants.is_empty() {
                return Err(
                    "Workstream with `write_mode = \"read_only\"` cannot request `read_write` host_mounts."
                        .to_string(),
                );
            }
            Ok(WorkstreamWriteMode::ReadOnly)
        }
        Some(WorkstreamWriteMode::Worktree) => {
            if rw_grants.is_empty() {
                return Err(
                    "Workstream with `write_mode = \"worktree\"` requires at least one `read_write` host_mount."
                        .to_string(),
                );
            }
            Ok(WorkstreamWriteMode::Worktree)
        }
        Some(WorkstreamWriteMode::SharedQueue) => {
            if rw_grants.is_empty() {
                Ok(WorkstreamWriteMode::ReadOnly)
            } else if escalate_on_contention
                && rw_grants.iter().any(|grant| queue.is_grant_busy(grant))
            {
                Ok(WorkstreamWriteMode::Worktree)
            } else {
                Ok(WorkstreamWriteMode::SharedQueue)
            }
        }
        None => {
            if rw_grants.is_empty() {
                Ok(WorkstreamWriteMode::ReadOnly)
            } else if escalate_on_contention
                && rw_grants.iter().any(|grant| queue.is_grant_busy(grant))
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
