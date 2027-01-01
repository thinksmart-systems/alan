//! Workstation Read Root grant projection and logical discovery helpers for `HostMountService`.
//!
//! Keeps raw Host OS paths completely out of `alan-service-manager`: the Host adapter supplies an
//! opaque read-only [`HostMountExport`], and this module projects it exclusively onto `Personal`
//! Root (`/mnt/workstation`) while exposing only logical relative metadata to `/mnt/catalog`.

use std::sync::Arc;

use alan_kernel::Pid;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::{
    AuditRecord, HostMountAccess, HostMountExport, HostMountGrantRecord, HostMountService,
    Projection, State,
};
use std::time::{SystemTime, UNIX_EPOCH};

// In-memory diagnostics only. Grant authority lives in State::grants.
const AUDIT_RECORDS: usize = 1024;

pub(super) fn audit(
    state: &mut State,
    action: &str,
    grant_id: &str,
    actor: String,
    affected_processes: Vec<u64>,
) {
    if state.audit.len() == AUDIT_RECORDS {
        state.audit.pop_front();
    }
    state.audit.push_back(AuditRecord {
        action: action.to_string(),
        grant_id: grant_id.to_string(),
        actor,
        timestamp_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
        affected_processes,
    });
}

/// Canonical `alan9` namespace mount path for `Personal` Root's Workstation Read Root.
pub const WORKSTATION_MOUNT_PATH: &str = "/mnt/workstation";
/// Canonical logical Host Mount grant ID for the Workstation Read Root.
pub const WORKSTATION_GRANT_ID: &str = "workstation";
/// Human-readable label for the Workstation Read Root grant record.
pub const WORKSTATION_GRANT_LABEL: &str = "Workstation";
/// Provenance tag distinguishing the automatic Workstation Read Root from user project grants.
pub const WORKSTATION_GRANT_PROVENANCE: &str = "workstation-read-root";

/// Logical repository hint returned by a Host Mount export during bounded Workstation discovery.
///
/// Contains strictly relative path segments inside `/mnt/workstation` and repository kind markers
/// (never raw Host OS paths).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogWorkstationRepoHint {
    /// Relative path segments beneath `/mnt/workstation` (empty only if the root itself is a repo).
    pub relative_path: Vec<String>,
    /// Sorted repository/project markers detected inside the directory (e.g. `git`, `cargo`).
    pub markers: Vec<String>,
}

impl HostMountService {
    /// Project the configured read-only Workstation Read Root onto `Personal` Root (`pid`).
    ///
    /// - On initial boot, creates and activates the logical `workstation` grant at
    ///   `/mnt/workstation` (`HostMountAccess::ReadOnly`).
    /// - On `root-agent` restart or `reset_session`, re-projects the existing active grant onto
    ///   the replacement `Personal` Root PID without duplicating grants.
    /// - If the operator explicitly revoked the `workstation` grant during this boot, respects
    ///   that revocation and returns `Ok(None)` without silently re-granting access.
    pub fn project_workstation_read_root(
        &self,
        pid: Pid,
        export: Arc<dyn HostMountExport>,
    ) -> Result<Option<HostMountGrantRecord>> {
        let existing_state = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state
                .grants
                .get(WORKSTATION_GRANT_ID)
                .map(|grant| grant.public.active)
        };

        match existing_state {
            None => {
                let record = self.grant_direct_with_scopes(
                    pid,
                    WORKSTATION_GRANT_ID.to_string(),
                    WORKSTATION_GRANT_LABEL.to_string(),
                    WORKSTATION_MOUNT_PATH.to_string(),
                    HostMountAccess::ReadOnly,
                    export,
                    WORKSTATION_GRANT_PROVENANCE,
                    Vec::new(),
                )?;
                Ok(Some(record))
            }
            Some(false) => Ok(None),
            Some(true) => {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let namespace = state
                    .processes
                    .get(&pid)
                    .map(|entry| entry.namespace.clone())
                    .with_context(|| format!("unknown Process {pid:?}"))?;
                let grant = state
                    .grants
                    .get_mut(WORKSTATION_GRANT_ID)
                    .context("active workstation grant disappeared")?;
                if !grant.public.active {
                    return Ok(None);
                }
                ensure!(
                    grant.public.namespace_path == WORKSTATION_MOUNT_PATH
                        && grant.public.access == HostMountAccess::ReadOnly,
                    "existing `{WORKSTATION_GRANT_ID}` grant does not match read-only `{WORKSTATION_MOUNT_PATH}`"
                );
                grant.owner = pid;
                let tree = grant.export.file_tree_for_process(pid.as_u64());
                namespace.replace_mount(
                    WORKSTATION_MOUNT_PATH,
                    tree,
                    HostMountAccess::ReadOnly.kernel(),
                );
                grant.projections.retain(|projection| projection.pid != pid);
                grant.projections.push(Projection {
                    pid,
                    namespace,
                    namespace_path: WORKSTATION_MOUNT_PATH.to_string(),
                    access: HostMountAccess::ReadOnly,
                });
                let record = grant.public.clone();
                audit(
                    &mut state,
                    "reproject_workstation_read_root",
                    WORKSTATION_GRANT_ID,
                    "service-manager".to_string(),
                    vec![pid.as_u64()],
                );
                drop(state);
                self.bump_generation();
                Ok(Some(record))
            }
        }
    }

    /// Return the active read-only Workstation Read Root grant and opaque export, if mounted.
    pub fn active_workstation_export(
        &self,
    ) -> Option<(HostMountGrantRecord, Arc<dyn HostMountExport>)> {
        self.active_grant_export(WORKSTATION_GRANT_ID)
            .filter(|(record, _)| {
                record.namespace_path == WORKSTATION_MOUNT_PATH
                    && record.access == HostMountAccess::ReadOnly
            })
    }

    /// Return sorted logical `/mnt/...` namespace paths currently projected onto `pid`.
    pub fn active_mounts_for_process(&self, pid: Pid) -> Vec<String> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut mounts = state
            .grants
            .values()
            .filter(|grant| grant.public.active)
            .flat_map(|grant| {
                grant
                    .projections
                    .iter()
                    .filter(|projection| projection.pid == pid)
                    .map(|projection| projection.namespace_path.clone())
            })
            .collect::<Vec<_>>();
        mounts.sort();
        mounts.dedup();
        mounts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_audit_retains_recent_records_in_order() {
        let mut state = State::default();
        for id in 0..AUDIT_RECORDS + 2 {
            audit(
                &mut state,
                "approve",
                &id.to_string(),
                "test".into(),
                vec![],
            );
        }
        assert_eq!(state.audit.len(), AUDIT_RECORDS);
        assert_eq!(state.audit.front().unwrap().grant_id, "2");
        assert_eq!(
            state.audit.back().unwrap().grant_id,
            (AUDIT_RECORDS + 1).to_string()
        );
    }
}
