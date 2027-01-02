//! Fail-closed workspace reclamation checking ownership, delivery/integration state,
//! active process grants, and clean vs recoverable dirty edits before cleanup.

use std::fs;
use std::sync::{Arc, Mutex};

use alan_branchfs::DeliveryStatus;
use alan_kernel::Pid;
use alan_service_manager::HostMountService;

use super::gc::{WORKSPACE_META_FILE, WorkspaceMetadata};
use super::manifest::{TreeManifest, compute_diff_summary};
use super::types::{CowWorkspaceError, ReclaimPolicy, WorkspaceRef};
use super::{CowWorkspaceManager, ManagerState, evidence, journal};

/// RAII guard clearing `record.reclaiming` if safe reclamation returns early or panics.
struct ReclaimGuard {
    state: Arc<Mutex<ManagerState>>,
    workspace_ref: WorkspaceRef,
}

impl Drop for ReclaimGuard {
    fn drop(&mut self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(record) = guard.workspaces.get_mut(&self.workspace_ref) {
            record.reclaiming = false;
        }
    }
}

impl CowWorkspaceManager {
    /// Reclaim an owned workspace only after rechecking ownership, delivery status,
    /// active projected grants, and whether any unapplied edits would be lost.
    ///
    /// Never deletes Git branches, active workspaces, uncertain sync outcomes, or
    /// unapplied dirty edits lacking verified integration or flushed patch evidence.
    pub fn reclaim_workspace_if_safe(
        &self,
        workspace_ref: &WorkspaceRef,
        service: Option<&HostMountService>,
        actor: &str,
        policy: ReclaimPolicy,
    ) -> std::result::Result<(), CowWorkspaceError> {
        self.reclaim_workspace_with_allowed_parent_grant(
            workspace_ref,
            service,
            None,
            actor,
            policy,
        )
    }

    /// Reclaim helper allowing an adapter-owned parent projection grant when zero
    /// other (child) processes hold an active projection on that grant.
    pub(super) fn reclaim_workspace_with_allowed_parent_grant(
        &self,
        workspace_ref: &WorkspaceRef,
        service: Option<&HostMountService>,
        allowed_parent_grant: Option<(&str, Pid)>,
        actor: &str,
        policy: ReclaimPolicy,
    ) -> std::result::Result<(), CowWorkspaceError> {
        let (record, system_store) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let system_store = guard.config.system_store.clone();
            let record = guard
                .workspaces
                .get_mut(workspace_ref)
                .ok_or_else(|| CowWorkspaceError::UnknownWorkspace(workspace_ref.to_string()))?;
            if record.delivering
                || record.syncing
                || record.exporting
                || record.reclaiming
                || record.workspace_dir.join(evidence::PENDING).try_exists()?
            {
                return Err(CowWorkspaceError::UnsafeReclamation(format!(
                    "workspace `{workspace_ref}` has an active delivery or reclamation in progress"
                )));
            }
            record.reclaiming = true;
            (record.clone(), system_store)
        };
        let _reclaim_guard = ReclaimGuard {
            state: Arc::clone(&self.state),
            workspace_ref: workspace_ref.clone(),
        };

        // Verify ownership metadata matches this workspace ref before removing anything.
        let meta_path = record.workspace_dir.join(WORKSPACE_META_FILE);
        let raw_meta = fs::read(&meta_path).map_err(|_| {
            CowWorkspaceError::UnsafeReclamation(format!(
                "workspace `{workspace_ref}` ownership metadata is missing"
            ))
        })?;
        let disk_meta: WorkspaceMetadata = serde_json::from_slice(&raw_meta).map_err(|_| {
            CowWorkspaceError::UnsafeReclamation(format!(
                "workspace `{workspace_ref}` ownership metadata is unreadable"
            ))
        })?;
        if disk_meta.workspace_ref != workspace_ref.as_str()
            || disk_meta.tree_path != record.tree_path
        {
            return Err(CowWorkspaceError::UnsafeReclamation(format!(
                "workspace `{workspace_ref}` ownership metadata does not match"
            )));
        }

        // Fail closed while any projected grant is active or cannot be verified inactive.
        if !record.projected_grant_ids.is_empty() {
            let Some(svc) = service else {
                return Err(CowWorkspaceError::UnsafeReclamation(format!(
                    "workspace `{workspace_ref}` has projected grant(s) without HostMountService verification"
                )));
            };
            for gid in &record.projected_grant_ids {
                if let Some((allowed_gid, parent_pid)) = allowed_parent_grant
                    && gid == allowed_gid
                {
                    let Some(pids) = svc.active_projection_pids(gid) else {
                        return Err(CowWorkspaceError::UnsafeReclamation(format!(
                            "workspace `{workspace_ref}` projected grant `{gid}` is unverifiable"
                        )));
                    };
                    if pids.iter().any(|&pid| pid != parent_pid) {
                        return Err(CowWorkspaceError::UnsafeReclamation(format!(
                            "workspace `{workspace_ref}` is still projected into a live child process"
                        )));
                    }
                    continue;
                }
                if svc.grant_record(gid).is_none_or(|g| g.active) {
                    return Err(CowWorkspaceError::UnsafeReclamation(format!(
                        "workspace `{workspace_ref}` still has an active or unverifiable projected grant"
                    )));
                }
            }
        }

        // Never reclaim uncertain in-progress or recovery-required sync outcomes.
        if matches!(
            record.delivery,
            Some(DeliveryStatus::Applying | DeliveryStatus::RecoveryRequired)
        ) {
            return Err(CowWorkspaceError::UnsafeReclamation(format!(
                "workspace `{workspace_ref}` has an unresolved delivery outcome requiring inspection"
            )));
        }
        if record.delivery == Some(DeliveryStatus::Conflict)
            && !policy.allow_conflicted_with_flushed_evidence
        {
            return Err(CowWorkspaceError::UnsafeReclamation(format!(
                "workspace `{workspace_ref}` has an unresolved conflict outcome"
            )));
        }
        let jpath = journal::path(&system_store, workspace_ref).map_err(|_| {
            CowWorkspaceError::UnsafeReclamation(format!(
                "workspace `{workspace_ref}` sync journal path is unavailable"
            ))
        })?;
        let unapplied = journal::read(&jpath)
            .map_err(|_| {
                CowWorkspaceError::UnsafeReclamation(format!(
                    "workspace `{workspace_ref}` sync journal is unreadable"
                ))
            })?
            .is_some_and(|intent| !intent.applied);
        if unapplied {
            return Err(CowWorkspaceError::UnsafeReclamation(format!(
                "workspace `{workspace_ref}` has an unconfirmed sync journal requiring inspection"
            )));
        }

        // Freshly inspect the working tree before reclaiming.
        let current = TreeManifest::scan(&record.tree_path, &record.excludes)?;
        let diff = compute_diff_summary(&record.base_manifest, &current);
        let has_verified_delivery = record.applied_to_host
            && record.delivery == Some(DeliveryStatus::Applied)
            && record
                .verified_synced_manifest
                .as_ref()
                .is_some_and(|synced| compute_diff_summary(synced, &current).is_empty());
        let has_verified_branch =
            record
                .exported_branch
                .as_ref()
                .is_some_and(|(branch, oid, exported_manifest)| {
                    compute_diff_summary(exported_manifest, &current).is_empty()
                        && super::git_base::verify_git_branch_oid(&record.host_root, branch, oid)
                });
        let has_flushed_patch = policy.allow_flushed_evidence
            && record
                .verified_flushed_manifest
                .as_ref()
                .is_some_and(|(patch_name, flushed)| {
                    compute_diff_summary(flushed, &current).is_empty()
                        && system_store
                            .cow_workspace_evidence()
                            .ok()
                            .is_some_and(|dir| dir.join(patch_name).is_file())
                });

        if record.delivery == Some(DeliveryStatus::Conflict) && !has_flushed_patch {
            return Err(CowWorkspaceError::UnsafeReclamation(format!(
                "workspace `{workspace_ref}` conflict lacks fresh verified patch evidence"
            )));
        }

        if !diff.is_empty() && !has_verified_delivery && !has_verified_branch && !has_flushed_patch
        {
            return Err(CowWorkspaceError::UnsafeReclamation(format!(
                "workspace `{workspace_ref}` contains {} unapplied edit(s) without verified delivery",
                diff.changed_paths.len()
            )));
        }

        self.discard_workspace_inner(workspace_ref, service, actor, true)
    }

    /// Exit cleanup helper excluding any workspaces intentionally retained by
    /// fail-closed workstream safety checks.
    pub(super) fn flush_remaining_excluding(
        &self,
        service: Option<&HostMountService>,
        retained: &std::collections::BTreeSet<WorkspaceRef>,
        actor: &str,
    ) -> std::result::Result<super::ExitFlushReport, CowWorkspaceError> {
        let mut report = super::ExitFlushReport::default();
        let remaining: Vec<WorkspaceRef> = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .workspaces
                .keys()
                .filter(|ws| !retained.contains(*ws))
                .cloned()
                .collect()
        };
        for ws_ref in remaining {
            self.discard_workspace(&ws_ref, service, actor)?;
            report.discarded_workspaces.push(ws_ref);
        }
        Ok(report)
    }
}
