//! Process-bound access to an existing Machine ledger, never a new task manager.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow, ensure};
use sha2::{Digest, Sha256};

use super::{Admission, AtomicUsize, Exhausted, InheritedExhaustion, Ordering, Phase, TaskBudget};

pub(super) struct DescendantLease {
    active: Vec<Arc<AtomicUsize>>,
    changed: Arc<tokio::sync::Notify>,
}

impl Drop for DescendantLease {
    fn drop(&mut self) {
        for active in &self.active {
            active.fetch_sub(1, Ordering::AcqRel);
        }
        self.changed.notify_waiters();
    }
}

// Only completed Workers are eligible for a second opinion. These small
// receipts share one coordinator lease and expire with it.
#[derive(Debug, PartialEq, Eq)]
struct WorkerEvidence {
    action: String,
    digest: [u8; 32],
}

type WorkerSlots = Arc<Mutex<Vec<Option<[u8; 32]>>>>;

/// Only the trusted Root may mint coordinator authority when admitting an
/// asynchronous Workstream. Neither a role label nor telemetry grants it.
#[derive(Clone, Debug, Default)]
enum Delegation {
    #[default]
    Ordinary,
    Coordinator {
        stream: String,
        objective: Option<String>,
        // One slot per launch attempt for this Process. Consumed slots stay
        // spent, even when a Worker fails or an inherited budget is extended.
        workers: WorkerSlots,
        evidence: Arc<Mutex<HashMap<String, WorkerEvidence>>>,
    },
    Worker,
}

/// Hold until the Host has consumed the grant. Rejection, cancellation or
/// reconnecting to a live child releases any unused authority and objective.
pub(crate) struct AsyncWorkstreamLease {
    pub(crate) id: String,
    pending: Arc<Mutex<HashMap<String, Delegation>>>,
}

impl Drop for AsyncWorkstreamLease {
    fn drop(&mut self) {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.id);
    }
}

/// Trusted runtime binding carried by Agent Runtime Service across Process launch.
/// Agent arguments and configuration cannot select or replace the parent ledger.
#[derive(Clone, Debug, Default)]
pub struct TaskBudgetBinding {
    current: Arc<Mutex<Option<TaskBudget>>>,
    parent: Option<TaskBudget>,
    process_stop: super::CancellationToken,
    authorized_workstreams: Arc<Mutex<HashMap<String, Delegation>>>,
    delegation: Delegation,
}

impl TaskBudgetBinding {
    /// Capture the current parent task; subsequent parent tasks cannot replace it.
    pub fn child(&self) -> Result<Self> {
        ensure!(
            matches!(self.delegation, Delegation::Ordinary),
            "coordinators and Workers may not launch ordinary children"
        );
        self.inherited_child(Delegation::Ordinary)
    }

    fn inherited_child(&self, delegation: Delegation) -> Result<Self> {
        ensure!(
            !self.process_stop.is_cancelled(),
            "parent Agent Process has exited"
        );
        let parent = self
            .current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .context("parent Agent Process has no admitted task budget")?;
        Ok(Self {
            delegation,
            parent: Some(parent),
            process_stop: self.process_stop.child_token(),
            ..Self::default()
        })
    }

    /// Mint a single-use in-memory lease authorizing a Root-dispatched async
    /// child workstream to run beyond Root's immediate dispatch turn while
    /// staying bound to the parent Process lifetime (`process_stop`).
    pub(crate) async fn authorize_async_workstream(
        &self,
        coordinator: Option<(&str, Option<String>)>,
    ) -> Result<Option<AsyncWorkstreamLease>> {
        ensure!(
            matches!(self.delegation, Delegation::Ordinary),
            "only Root can launch a Workstream"
        );
        ensure!(
            !self.process_stop.is_cancelled(),
            "parent Agent Process has exited"
        );
        let current = self
            .current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let Some(budget) = current else {
            ensure!(
                coordinator.is_none(),
                "coordination requires an admitted task budget"
            );
            return Ok(None);
        };
        let snapshot = budget.snapshot().await;
        ensure!(
            snapshot.phase == Phase::Running && !snapshot.foreground_complete,
            "parent Agent Process task budget is not active"
        );
        let lease_id = uuid::Uuid::new_v4().to_string();
        let delegation = coordinator.map_or(Delegation::Ordinary, |(name, objective)| {
            Delegation::Coordinator {
                stream: name.to_owned(),
                objective,
                workers: Default::default(),
                evidence: Default::default(),
            }
        });
        self.authorized_workstreams
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(lease_id.clone(), delegation);
        Ok(Some(AsyncWorkstreamLease {
            id: lease_id,
            pending: self.authorized_workstreams.clone(),
        }))
    }

    /// Consume a single-use async workstream lease minted by the trusted Root runtime.
    pub fn child_for_async_workstream(&self, lease_id: &str) -> Result<Self> {
        ensure!(
            !self.process_stop.is_cancelled(),
            "parent Agent Process has exited"
        );
        let delegation = self
            .authorized_workstreams
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(lease_id)
            .context("child Agent Process async workstream lease is invalid or already consumed")?;
        Ok(Self {
            process_stop: self.process_stop.child_token(),
            delegation,
            ..Self::default()
        })
    }

    /// The Workstream that can delegate a bounded foreground verification.
    pub fn coordinator(&self) -> Option<&str> {
        match &self.delegation {
            Delegation::Coordinator { stream, .. } => Some(stream),
            _ => None,
        }
    }

    pub(crate) fn owner_objective(&self) -> Option<&str> {
        match &self.delegation {
            Delegation::Coordinator { objective, .. } => objective.as_deref(),
            _ => None,
        }
    }

    /// Record the revision written to AgentFS, never a preview or model summary.
    /// A repeated completion cannot overwrite the original receipt.
    pub(crate) fn record_worker_output(&self, run: &str, action: &str, output: &str) {
        if let Delegation::Coordinator { evidence, .. } = &self.delegation {
            let mut receipts = evidence.lock().unwrap_or_else(|e| e.into_inner());
            receipts
                .entry(run.to_owned())
                .or_insert_with(|| WorkerEvidence {
                    action: action.to_owned(),
                    digest: Sha256::digest(output.as_bytes()).into(),
                });
        }
    }

    pub(crate) fn accepts_worker_output(&self, run: &str, action: &str, bytes: &[u8]) -> bool {
        let Delegation::Coordinator { evidence, .. } = &self.delegation else {
            return !self.is_worker();
        };
        if self.process_stop.is_cancelled() {
            return false;
        }
        let receipts = evidence.lock().unwrap_or_else(|e| e.into_inner());
        let Some(original) = receipts.get(run) else {
            return false;
        };
        original.action == action && original.digest == <[u8; 32]>::from(Sha256::digest(bytes))
    }

    /// A terminal delegation level. No further Agent launch is permitted.
    pub fn is_worker(&self) -> bool {
        matches!(self.delegation, Delegation::Worker)
    }

    /// Bind a Worker to the exact exec document after tool and mount narrowing.
    /// The document includes the namespace generation, descriptors and parent link.
    pub(crate) fn authorize_worker(&self, exec: &[u8]) -> Result<()> {
        ensure!(!self.is_worker(), "Workers cannot delegate");
        if let Delegation::Coordinator { workers, .. } = &self.delegation {
            let mut slots = workers.lock().unwrap_or_else(|e| e.into_inner());
            ensure!(slots.len() < 4, "Workstream Worker limit reached");
            slots.push(Some(Sha256::digest(exec).into()));
        }
        Ok(())
    }

    /// Atomically consume the matching launch. A hand-written clone that edits
    /// even one mount or detaches from its parent has no matching admission.
    pub fn child_for_worker(&self, exec: &[u8]) -> Result<Self> {
        let Delegation::Coordinator { workers, .. } = &self.delegation else {
            return Err(anyhow!("Worker needs an authorized coordinator"));
        };
        let digest: [u8; 32] = Sha256::digest(exec).into();
        let mut slots = workers.lock().unwrap_or_else(|e| e.into_inner());
        let slot = slots
            .iter_mut()
            .find(|s| **s == Some(digest))
            .context("Worker launch not authorized or already consumed")?;
        *slot = None;
        self.inherited_child(Delegation::Worker)
    }

    /// Notify the trusted host's Process-exit guard; captured work cannot outlive it.
    pub fn process_exited(&self) {
        self.process_stop.cancel();
    }

    pub(crate) fn parent(&self) -> Option<TaskBudget> {
        self.parent.clone()
    }

    pub(crate) fn current(&self) -> Option<TaskBudget> {
        self.current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(crate) async fn bind(&self, budget: &mut TaskBudget) -> Result<()> {
        ensure!(
            !self.process_stop.is_cancelled(),
            "Agent Process has exited"
        );
        budget.attach_ancestors(parent_chain(self.parent())).await?;
        budget.process_stop = self.process_stop.clone();
        *self
            .current
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(budget.clone());
        Ok(())
    }
}

pub(super) fn parent_chain(parent: Option<TaskBudget>) -> Vec<TaskBudget> {
    let Some(mut parent) = parent else {
        return Vec::new();
    };
    let mut ancestors = std::mem::take(&mut parent.ancestors);
    ancestors.push(parent);
    ancestors
}

pub(super) async fn task_ids(ancestors: &[TaskBudget]) -> Vec<String> {
    let mut ids = Vec::with_capacity(ancestors.len());
    for ancestor in ancestors {
        ids.push(ancestor.snapshot().await.task_id);
    }
    ids
}

impl TaskBudget {
    async fn inherited_error(&self, error: anyhow::Error) -> anyhow::Error {
        if let Some(exhausted) = error.downcast_ref::<Exhausted>() {
            // Keep ownership typed without exposing local Exhausted in the source chain.
            InheritedExhaustion {
                ancestor_task_id: self.snapshot().await.task_id,
                dimension: exhausted.dimension,
            }
            .into()
        } else {
            error.context("Parent task budget prevents continuation")
        }
    }

    pub(super) async fn acquire_ancestors(&self) -> Result<DescendantLease> {
        self.validate_ancestry().await?;
        let mut lease = DescendantLease {
            active: Vec::new(),
            changed: self.changed.clone(),
        };
        for ancestor in &self.ancestors {
            let state = ancestor.state.lock().await;
            ensure!(
                !ancestor.process_stop.is_cancelled()
                    && !state.poisoned
                    && state.snapshot.phase == Phase::Running
                    && !state.snapshot.foreground_complete,
                "Parent task budget stopped before child execution"
            );
            state
                .active_descendants
                .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                    count.checked_add(1)
                })
                .map_err(|_| anyhow!("too many active descendants"))?;
            lease.active.push(state.active_descendants.clone());
        }
        Ok(lease)
    }

    pub(super) async fn await_descendants(&self) {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self
                .state
                .lock()
                .await
                .active_descendants
                .load(Ordering::Acquire)
                == 0
            {
                return;
            }
            changed.await;
        }
    }

    pub(super) async fn attach_ancestors(&mut self, ancestors: Vec<TaskBudget>) -> Result<()> {
        ensure!(
            self.snapshot().await.parent_tasks == task_ids(&ancestors).await,
            "task budget recovery requires its original ancestor bindings"
        );
        if let Some(parent) = ancestors.last() {
            self.changed = parent.changed.clone();
            self.process_stop = parent.process_stop.child_token();
        }
        self.ancestors = ancestors;
        Ok(())
    }

    pub(super) async fn validate_ancestry(&self) -> Result<()> {
        ensure!(
            self.snapshot().await.parent_tasks == task_ids(&self.ancestors).await,
            "task budget ancestor binding is unavailable"
        );
        Ok(())
    }

    pub(crate) async fn reserve(&self, admission: Admission) -> Result<()> {
        self.validate_ancestry().await?;
        // Check local time/phase before charging ancestors. Recheck on admission:
        // failed or racing reservations remain charged rather than being refunded.
        self.remaining_time_local(false).await?;
        for ancestor in &self.ancestors {
            if let Err(error) = ancestor.reserve_local(admission, true).await {
                return Err(ancestor.inherited_error(error).await);
            }
        }
        self.reserve_local(admission, false).await
    }

    /// Whether the recorded ancestor currently admits `dimension` again.
    ///
    /// Read-only: lifting an inherited stop must never consume the allowance it
    /// observes, and an ancestor that cannot be found stays closed.
    pub(crate) async fn ancestor_admits(
        &self,
        ancestor_task_id: &str,
        dimension: super::Dimension,
    ) -> Result<bool> {
        self.validate_ancestry().await?;
        for ancestor in &self.ancestors {
            let state = ancestor.state.lock().await;
            if state.snapshot.task_id != ancestor_task_id {
                continue;
            }
            // An ancestor that is merely paused is usually paused *because* this
            // descendant is still running, so its phase cannot gate admission.
            // What gates it is what it already spent: a paused ancestor with no
            // room left still refuses, and a settled or completed one never
            // authorizes more work.
            if state.poisoned
                || state.snapshot.phase == Phase::Completed
                || state.snapshot.foreground_complete
            {
                return Ok(false);
            }
            let snapshot = &state.snapshot;
            let limits = &snapshot.limits;
            return Ok(match dimension {
                super::Dimension::ModelCalls => snapshot.model_calls < limits.model_calls.get(),
                super::Dimension::ToolCalls => snapshot.tool_calls < limits.tool_calls.get(),
                super::Dimension::Time => limits
                    .execution_seconds
                    .is_none_or(|s| snapshot.elapsed_millis < s.get().saturating_mul(1_000)),
            });
        }
        Ok(false)
    }

    pub(crate) async fn remaining_time(&self) -> Result<Option<std::time::Duration>> {
        self.validate_ancestry().await?;
        let mut remaining = self.remaining_time_local(false).await?;
        for ancestor in &self.ancestors {
            let ancestor_remaining = match ancestor.remaining_time_local(true).await {
                Ok(remaining) => remaining,
                Err(error) => return Err(ancestor.inherited_error(error).await),
            };
            remaining = match (remaining, ancestor_remaining) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
        Ok(remaining)
    }

    pub(super) async fn ancestor_time_error(&self) -> Option<anyhow::Error> {
        for ancestor in &self.ancestors {
            if let Err(error) = ancestor.remaining_time_local(true).await {
                return Some(ancestor.inherited_error(error).await);
            }
        }
        None
    }

    pub(super) async fn admission_stopped(&self) -> anyhow::Error {
        let ancestor_stopped = async {
            if self.ancestors.is_empty() {
                return std::future::pending().await;
            }
            loop {
                let changed = self.changed.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                for ancestor in &self.ancestors {
                    let state = ancestor.state.lock().await;
                    if state.poisoned
                        || state.snapshot.phase != Phase::Running
                        || state.snapshot.foreground_complete
                    {
                        return anyhow!("Parent task budget stopped; child work must settle");
                    }
                }
                changed.await;
            }
        };
        tokio::select! {
            _ = self.process_stop.cancelled() => anyhow!("Agent Process exited; task work must settle"),
            error = ancestor_stopped => error,
        }
    }
}

#[cfg(test)]
mod tests;
