//! Fail-closed workspace reclamation checking ownership, delivery/integration state,
//! active process grants, and clean vs recoverable dirty edits before cleanup.

use std::fs;

use alan_branchfs::DeliveryStatus;
use alan_service_manager::HostMountService;

use super::gc::{WORKSPACE_META_FILE, WorkspaceMetadata};
use super::manifest::{TreeManifest, compute_diff_summary};
use super::types::{CowWorkspaceError, ReclaimPolicy, WorkspaceRef};
use super::{CowWorkspaceManager, evidence, journal};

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
        let (record, system_store) = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let record = guard
                .workspaces
                .get(workspace_ref)
                .cloned()
                .ok_or_else(|| CowWorkspaceError::UnknownWorkspace(workspace_ref.to_string()))?;
            (record, guard.config.system_store.clone())
        };

        if record.delivering
            || record.syncing
            || record.workspace_dir.join(evidence::PENDING).try_exists()?
        {
            return Err(CowWorkspaceError::UnsafeReclamation(format!(
                "workspace `{workspace_ref}` has an active or pending delivery"
            )));
        }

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

        // Never reclaim while any projected grant is still active on a live process.
        if let Some(svc) = service {
            let still_active = record
                .projected_grant_ids
                .iter()
                .any(|gid| svc.grant_record(gid).is_some_and(|g| g.active));
            if still_active {
                return Err(CowWorkspaceError::UnsafeReclamation(format!(
                    "workspace `{workspace_ref}` still has an active projected grant"
                )));
            }
        }

        // Never reclaim conflicted or unconfirmed sync outcomes.
        if matches!(
            record.delivery,
            Some(
                DeliveryStatus::Applying
                    | DeliveryStatus::Conflict
                    | DeliveryStatus::RecoveryRequired
            )
        ) {
            return Err(CowWorkspaceError::UnsafeReclamation(format!(
                "workspace `{workspace_ref}` has an unresolved or conflicted delivery outcome"
            )));
        }
        if let Ok(jpath) = journal::path(&system_store, workspace_ref)
            && journal::read(&jpath)?.is_some_and(|intent| !intent.applied)
        {
            return Err(CowWorkspaceError::UnsafeReclamation(format!(
                "workspace `{workspace_ref}` has an unconfirmed sync journal requiring inspection"
            )));
        }

        // Freshly inspect the working tree before reclaiming.
        let current = TreeManifest::scan(&record.tree_path, &record.excludes)?;
        let diff = compute_diff_summary(&record.base_manifest, &current);
        let unchanged_since_delivery = record
            .verified_delivered_manifest
            .as_ref()
            .is_some_and(|delivered| compute_diff_summary(delivered, &current).is_empty());
        let has_verified_delivery = record.applied_to_host
            && record.delivery == Some(DeliveryStatus::Applied)
            && unchanged_since_delivery;
        let has_verified_branch = record
            .exported_branch
            .as_ref()
            .is_some_and(|(branch, oid)| {
                unchanged_since_delivery
                    && super::git_base::verify_git_branch_oid(&record.host_root, branch, oid)
            });
        let has_flushed_patch = policy.allow_flushed_evidence
            && record
                .verified_flushed_manifest
                .as_ref()
                .is_some_and(|flushed| compute_diff_summary(flushed, &current).is_empty())
            && system_store
                .cow_workspace_evidence()
                .ok()
                .is_some_and(|dir| {
                    record
                        .handoff
                        .as_ref()
                        .is_some_and(|h| dir.join(&h.patch_file_name).is_file())
                        || self
                            .existing_flushed_patch_name(workspace_ref.as_str())
                            .is_some_and(|name| dir.join(name).is_file())
                });

        if !diff.is_empty() && !has_verified_delivery && !has_verified_branch && !has_flushed_patch
        {
            return Err(CowWorkspaceError::UnsafeReclamation(format!(
                "workspace `{workspace_ref}` contains {} unapplied edit(s) without verified delivery",
                diff.changed_paths.len()
            )));
        }

        self.discard_workspace(workspace_ref, service, actor)
    }
}
