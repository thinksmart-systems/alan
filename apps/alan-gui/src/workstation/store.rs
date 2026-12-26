//! Reactive `Store` orchestration for Local Persistent VM Workstation controls (`Task 3.1`).
//!
//! Runs every `alan workstation ... --json` CLI call in a cancellable background task with
//! monotonic request-ID correlation so slow CLI calls never block the UI thread and stale or
//! cancelled completions never overwrite newer state.

use std::path::PathBuf;
use std::sync::Arc;

use nsh_core::prelude::*;

use crate::state::{Store, spawn_detached};

use super::cli::{
    RealWorkstationCliRunner, WorkstationCancelToken, WorkstationCliRequest, WorkstationCliRunner,
    execute_snapshot_request, execute_status_request,
};
use super::{
    PlacementSelectionOutcome, WorkstationOperation, WorkstationPlacement, validate_identifier,
};

/// Non-reactive runtime handles owned by `Store` for Workstation CLI execution & cancellation.
pub struct WorkstationRuntimeHandles {
    pub active_cancel: Option<WorkstationCancelToken>,
    pub runner: Arc<dyn WorkstationCliRunner>,
}

impl Default for WorkstationRuntimeHandles {
    fn default() -> Self {
        Self {
            active_cancel: None,
            runner: Arc::new(RealWorkstationCliRunner),
        }
    }
}

impl Store {
    /// Override the Workstation CLI runner for hermetic mock-CLI tests.
    #[cfg(test)]
    pub(crate) fn set_workstation_cli_runner(&self, runner: Arc<dyn WorkstationCliRunner>) {
        self.workstation_runtime.with(|rt| {
            rt.runner = runner;
        });
    }

    /// Cancel any active `alan workstation` CLI operation and invalidate its request ID.
    pub fn cancel_workstation_operation(&self) {
        self.workstation_runtime.with(|rt| {
            if let Some(token) = rt.active_cancel.take() {
                token.cancel();
            }
        });
        let cancelled = self.workstation.with_untracked(|w| w.is_busy());
        if cancelled {
            self.workstation.update(|w| {
                w.cancel_in_flight();
            });
            self.toast
                .set(Some(("Cancelled workstation operation".into(), true)));
        }
    }

    /// Switch placement between Local Host-Native and Local VM Workstation.
    ///
    /// Fails closed if `LocalVm` is selected while the VM substrate is unavailable (never
    /// silently downgrades to Local Host-Native).
    pub fn select_workstation_placement(&self, next: WorkstationPlacement) {
        let mut outcome = PlacementSelectionOutcome::Selected(next);
        let needs_probe = self.workstation.with_untracked(|w| w.status.is_none());
        self.workstation.update(|w| {
            outcome = w.select_placement(next);
        });
        self.persist_prefs();
        match outcome {
            PlacementSelectionOutcome::Selected(WorkstationPlacement::LocalHostNative) => {
                self.toast.set(Some((
                    "Workstation placement: Local Host-Native".into(),
                    true,
                )));
            }
            PlacementSelectionOutcome::Selected(WorkstationPlacement::LocalVm) => {
                self.toast.set(Some((
                    "Workstation placement: Local VM Workstation".into(),
                    true,
                )));
                if needs_probe {
                    self.refresh_workstation_status();
                }
            }
            PlacementSelectionOutcome::FailClosedUnavailable(msg) => {
                self.toast.set(Some((msg, false)));
            }
        }
    }

    /// Refresh live Local VM Workstation substrate, disk, and snapshot status asynchronously.
    ///
    /// Never interrupts or kills an in-flight mutating VM operation (`boot`, `stop`, `snapshot`,
    /// `rollback`, `reset`).
    pub fn refresh_workstation_status(&self) {
        if self
            .workstation
            .with_untracked(|w| w.mutating_in_flight().is_some())
        {
            return;
        }
        let name = self.workstation.with_untracked(|w| {
            validate_identifier("workstation name", &w.workstation_name)
                .unwrap_or_else(|_| super::DEFAULT_WORKSTATION_NAME.to_string())
        });
        self.run_workstation_status_request(WorkstationCliRequest::Status { name });
    }

    fn reject_if_mutating_in_flight(&self) -> bool {
        if let Some(active) = self.workstation.with_untracked(|w| w.mutating_in_flight()) {
            let msg = format!(
                "Cannot start operation while `{}` is still running; wait for completion or click Cancel first.",
                active.wire()
            );
            self.workstation
                .update(|w| w.last_error = Some(msg.clone()));
            self.toast.set(Some((msg, false)));
            return true;
        }
        false
    }

    /// Boot the Local Persistent VM Workstation (fails closed when the VM substrate is unavailable).
    pub fn boot_workstation_vm(&self) {
        if self.reject_if_mutating_in_flight() {
            return;
        }
        let validation = self.workstation.with_untracked(|w| {
            w.validate_boot().map(|name| {
                let trimmed_root = w.host_root_draft.trim();
                let host_root = (!trimmed_root.is_empty()).then(|| PathBuf::from(trimmed_root));
                WorkstationCliRequest::Boot {
                    name,
                    disk_size_gib: w.disk_size_gib,
                    cpus: w.cpus,
                    memory_mib: w.memory_mib,
                    host_root,
                    network: w.network_enabled,
                }
            })
        });
        match validation {
            Ok(req) => self.run_workstation_status_request(req),
            Err(err) => {
                self.workstation
                    .update(|w| w.last_error = Some(err.clone()));
                self.toast.set(Some((err, false)));
            }
        }
    }

    /// Attach `Alan.app` over standard `aP` to the currently running Local VM Workstation.
    pub fn attach_workstation_vm(&self) {
        let endpoint = self.workstation.with_untracked(|w| {
            w.status
                .as_ref()
                .filter(|s| s.state == super::WorkstationLifecycleState::Running)
                .and_then(|s| s.endpoint_dir.clone())
        });
        let Some(endpoint_dir) = endpoint else {
            let msg =
                "Local VM Workstation is not running or has no active aP endpoint.".to_string();
            self.workstation
                .update(|w| w.last_error = Some(msg.clone()));
            self.toast.set(Some((msg, false)));
            return;
        };
        match crate::discovery::inspect_live(&endpoint_dir) {
            Ok(candidate) => {
                let boot_id = candidate.status.boot_id.clone();
                self.workstation.update(|w| w.remember_boot_id(boot_id));
                self.attach(candidate);
                self.toast.set(Some((
                    "Attached to Local VM Workstation over aP".into(),
                    true,
                )));
            }
            Err(err) => {
                let msg = format!(
                    "Cannot attach to Local VM endpoint {} ({err:?})",
                    endpoint_dir.display()
                );
                self.workstation
                    .update(|w| w.last_error = Some(msg.clone()));
                self.toast.set(Some((msg, false)));
            }
        }
    }

    /// Gracefully stop the running Local VM Workstation.
    pub fn stop_workstation_vm(&self) {
        if self.reject_if_mutating_in_flight() {
            return;
        }
        let name = match self
            .workstation
            .with_untracked(|w| validate_identifier("workstation name", &w.workstation_name))
        {
            Ok(name) => name,
            Err(err) => {
                self.workstation
                    .update(|w| w.last_error = Some(err.clone()));
                self.toast.set(Some((err, false)));
                return;
            }
        };
        self.run_workstation_status_request(WorkstationCliRequest::Stop { name });
    }

    /// Create an offline CoW snapshot of the Local VM Workstation private disk.
    pub fn create_workstation_snapshot(&self, snapshot_id: String, note: Option<String>) {
        if self.reject_if_mutating_in_flight() {
            return;
        }
        let validated = self.workstation.with_untracked(|w| {
            let name = w.validate_offline_mutation("snapshot")?;
            let id = validate_identifier("snapshot ID", &snapshot_id)?;
            Ok::<_, String>((name, id))
        });
        let (name, id) = match validated {
            Ok(pair) => pair,
            Err(err) => {
                self.workstation
                    .update(|w| w.last_error = Some(err.clone()));
                self.toast.set(Some((err, false)));
                return;
            }
        };
        let req = WorkstationCliRequest::Snapshot {
            name,
            snapshot_id: id,
            note,
        };
        let (request_id, cancel, runner) =
            self.prepare_workstation_request(WorkstationOperation::Snapshot);
        let store = *self;
        spawn_detached(async move {
            let cancel_for_bg = cancel.clone();
            let res =
                blocking(move || execute_snapshot_request(runner.as_ref(), &req, &cancel_for_bg))
                    .await
                    .map_err(|err| format!("{err}"))
                    .and_then(|inner| inner.map_err(|err| format!("{err:#}")));
            if cancel.is_cancelled() {
                return;
            }
            let Some(_) = untracked(|| store.workstation.try_get()) else {
                return;
            };
            let mut applied = false;
            let mut toast_msg: Option<(String, bool)> = None;
            store.workstation.update(|w| {
                let ok = res.is_ok();
                let err_copy = res.as_ref().err().cloned();
                applied = w.apply_snapshot_response(request_id, res);
                if applied {
                    if ok {
                        if let Some(notice) = w.last_notice.clone() {
                            toast_msg = Some((notice, true));
                        }
                    } else if let Some(err) = err_copy {
                        toast_msg = Some((err, false));
                    }
                }
            });
            if applied {
                store.clear_workstation_cancel_if_idle();
                if let Some(msg) = toast_msg {
                    let _ = store.toast.try_set(Some(msg));
                }
            }
        });
    }

    /// Request explicit user confirmation before destructive VM snapshot rollback.
    pub fn request_rollback_workstation_snapshot(&self, snapshot_id: String) {
        let validated = self.workstation.with_untracked(|w| {
            let name = w.validate_offline_mutation("rollback")?;
            let id = validate_identifier("snapshot ID", &snapshot_id)?;
            Ok::<_, String>((name, id))
        });
        let (name, id) = match validated {
            Ok(pair) => pair,
            Err(err) => {
                self.workstation
                    .update(|w| w.last_error = Some(err.clone()));
                self.toast.set(Some((err, false)));
                return;
            }
        };
        let store = *self;
        let id_for_confirm = id.clone();
        self.request_confirm(
            format!("Roll back VM `{name}` to `{id}`?"),
            format!(
                "Replaces the current private disk and personal data of Local VM Workstation `{name}` with snapshot `{id}`. Unsaved changes since that snapshot will be permanently discarded. Primary-Mac files remain untouched."
            ),
            "Roll Back VM",
            move || store.rollback_workstation_snapshot_confirmed(name.clone(), id_for_confirm.clone()),
        );
    }

    /// Execute an already-confirmed rollback request.
    pub(crate) fn rollback_workstation_snapshot_confirmed(
        &self,
        name: String,
        snapshot_id: String,
    ) {
        if self.reject_if_mutating_in_flight() {
            return;
        }
        self.run_workstation_status_request(WorkstationCliRequest::Rollback { name, snapshot_id });
    }

    /// Request explicit user confirmation before destructive VM private disk reset.
    pub fn request_reset_workstation_vm(&self) {
        let validated = self.workstation.with_untracked(|w| {
            let name = w.validate_offline_mutation("reset")?;
            Ok::<_, String>((name, w.reset_purge_snapshots, w.disk_size_gib))
        });
        let (name, purge_snapshots, disk_size_gib) = match validated {
            Ok(v) => v,
            Err(err) => {
                self.workstation
                    .update(|w| w.last_error = Some(err.clone()));
                self.toast.set(Some((err, false)));
                return;
            }
        };
        let store = *self;
        let purge_note = if purge_snapshots {
            " All saved snapshots for this workstation will also be deleted."
        } else {
            " Existing saved snapshots will be preserved."
        };
        self.request_confirm(
            format!("Reset Local VM `{name}` private disk?"),
            format!(
                "Erases the private virtual disk, personal desk, caches, and isolated browser profile for `{name}` and creates a fresh {disk_size_gib} GiB sparse volume.{purge_note} Primary-Mac host files remain untouched."
            ),
            "Reset Private Disk",
            move || {
                store.reset_workstation_vm_confirmed(
                    name.clone(),
                    purge_snapshots,
                    Some(disk_size_gib),
                )
            },
        );
    }

    /// Execute an already-confirmed reset request.
    pub(crate) fn reset_workstation_vm_confirmed(
        &self,
        name: String,
        purge_snapshots: bool,
        disk_size_gib: Option<u64>,
    ) {
        if self.reject_if_mutating_in_flight() {
            return;
        }
        self.run_workstation_status_request(WorkstationCliRequest::Reset {
            name,
            purge_snapshots,
            disk_size_gib,
        });
    }

    fn prepare_workstation_request(
        &self,
        op: WorkstationOperation,
    ) -> (u64, WorkstationCancelToken, Arc<dyn WorkstationCliRunner>) {
        let mut request_id = 0;
        self.workstation.update(|w| {
            request_id = w.begin_operation(op);
        });
        let cancel = WorkstationCancelToken::new();
        let runner = self.workstation_runtime.with(|rt| {
            if let Some(prev) = rt.active_cancel.replace(cancel.clone()) {
                prev.cancel();
            }
            Arc::clone(&rt.runner)
        });
        (request_id, cancel, runner)
    }

    fn clear_workstation_cancel_if_idle(&self) {
        if !self.workstation.with_untracked(|w| w.is_busy()) {
            self.workstation_runtime.with(|rt| {
                rt.active_cancel = None;
            });
        }
    }

    fn run_workstation_status_request(&self, req: WorkstationCliRequest) {
        let op = req.operation();
        let (request_id, cancel, runner) = self.prepare_workstation_request(op);
        let store = *self;
        spawn_detached(async move {
            let cancel_for_bg = cancel.clone();
            let res =
                blocking(move || execute_status_request(runner.as_ref(), &req, &cancel_for_bg))
                    .await
                    .map_err(|err| format!("{err}"))
                    .and_then(|inner| inner.map_err(|err| format!("{err:#}")));
            if cancel.is_cancelled() {
                return;
            }
            let Some(_) = untracked(|| store.workstation.try_get()) else {
                return;
            };
            let mut applied = false;
            let mut toast_msg: Option<(String, bool)> = None;
            store.workstation.update(|w| {
                let ok = res.is_ok();
                let err_copy = res.as_ref().err().cloned();
                applied = w.apply_status_response(request_id, op, res);
                if applied && op != WorkstationOperation::RefreshStatus {
                    if ok {
                        if let Some(notice) = w.last_notice.clone() {
                            toast_msg = Some((notice, true));
                        }
                    } else if let Some(err) = err_copy {
                        toast_msg = Some((err, false));
                    }
                }
            });
            if applied {
                store.clear_workstation_cancel_if_idle();
                if let Some(msg) = toast_msg {
                    let _ = store.toast.try_set(Some(msg));
                }
            }
        });
    }
}
