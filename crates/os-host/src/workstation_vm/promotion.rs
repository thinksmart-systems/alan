//! Reviewed Host repository promotion bridge for Local VM Workstations.
//!
//! Preserves Alan's `container-execution-arena` contract: VM Workstream edits targeting
//! a Host repository always run in an isolated CoW clone under `System Store/workspaces/`
//! and apply back to the source Host repository ONLY after explicit Host review of the
//! exact frozen `evidence://patches/<file>` handoff (with 3-way conflict detection).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::cow_workspaces::{
    CloneFallbackPolicy, CowWorkspaceConfig, CowWorkspaceError, CowWorkspaceManager,
    CreateWorkspaceOptions, DiffSummary, IntentProvenance, SyncBackReport, WorkspaceBacking,
    WorkspaceRef,
};
use crate::host_mounts::ensure_host_path_not_layer1_excluded;
use crate::paths::SystemStorePaths;
use alan_agent_engine::tools::SandboxSpec;

/// Prefix required for every reviewed patch reference passed to promotion.
pub const REVIEWED_PATCH_URI_PREFIX: &str = "evidence://patches/";

/// Isolated CoW checkout staged for a VM Workstream targeting a Host repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedVmRepo {
    pub workspace_ref: WorkspaceRef,
    pub backing_kind: WorkspaceBacking,
    pub workstream_tree_path: PathBuf,
}

/// Frozen, reviewable patch handoff produced from a VM Workstream's isolated repository edits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkstationRepoHandoff {
    pub workspace_ref: WorkspaceRef,
    pub backing_kind: WorkspaceBacking,
    pub reviewed_patch_ref: String,
    pub diff_summary: DiffSummary,
    pub patch_text: String,
    pub provenance: IntentProvenance,
}

/// Host-side coordinator staging isolated CoW repository copies for a Local VM Workstation
/// and enforcing explicit reviewed promotion back to the source Host repository.
#[derive(Clone, Debug)]
pub struct WorkstationRepoPromotion {
    manager: CowWorkspaceManager,
    denylist_override: Option<Vec<PathBuf>>,
}

impl WorkstationRepoPromotion {
    /// Initialize a Host-side repository promotion coordinator for `workstation_name`.
    pub fn new(system_store: SystemStorePaths, workstation_name: &str) -> Result<Self> {
        let instance_id = format!("vmws-{workstation_name}");
        let config = CowWorkspaceConfig::new(system_store, instance_id)?;
        let (manager, _gc) = CowWorkspaceManager::new(config)?;
        Ok(Self {
            manager,
            denylist_override: None,
        })
    }

    /// Override the Layer 1 Secret Guard denylist (used by hermetic tests with synthetic `$HOME`).
    pub fn with_denylist(mut self, denylist: Vec<PathBuf>) -> Self {
        self.denylist_override = Some(denylist);
        self
    }

    /// Stage an isolated CoW copy of `host_repo_root` strictly inside `System Store/workspaces/`.
    ///
    /// Fails closed if `host_repo_root` lies under any Layer 1 Secret Guard exclusion.
    /// Edits inside the returned `workstream_tree_path` never mutate `host_repo_root`.
    pub fn stage_repo_copy(&self, host_repo_root: &Path) -> Result<StagedVmRepo> {
        let denylist = self
            .denylist_override
            .clone()
            .unwrap_or_else(SandboxSpec::default_sensitive_read_denylist);
        ensure_host_path_not_layer1_excluded(host_repo_root, &denylist)?;
        let canonical = dunce::canonicalize(host_repo_root).with_context(|| {
            format!(
                "canonicalize host repository root {}",
                host_repo_root.display()
            )
        })?;
        ensure_host_path_not_layer1_excluded(&canonical, &denylist)?;

        let summary = self.manager.create_workspace(
            &canonical,
            CreateWorkspaceOptions {
                fallback_policy: CloneFallbackPolicy::Auto,
                ..Default::default()
            },
        )?;
        let tree_path = self
            .workspace_tree_path(&summary.workspace_ref)
            .context("resolve staged CoW workspace tree path")?;
        Ok(StagedVmRepo {
            workspace_ref: summary.workspace_ref,
            backing_kind: summary.backing_kind,
            workstream_tree_path: tree_path,
        })
    }

    /// Freeze a reviewable unified patch and delivery manifest without touching the source Host repo.
    pub fn prepare_reviewed_handoff(
        &self,
        workspace_ref: &WorkspaceRef,
        provenance: &IntentProvenance,
    ) -> std::result::Result<WorkstationRepoHandoff, CowWorkspaceError> {
        let patch = self.manager.export_patch(workspace_ref, provenance)?;
        let evidence = self.manager.prepare_handoff(workspace_ref, provenance)?;
        Ok(WorkstationRepoHandoff {
            workspace_ref: evidence.workspace_ref,
            backing_kind: evidence.backing_kind,
            reviewed_patch_ref: format!("{REVIEWED_PATCH_URI_PREFIX}{}", evidence.patch_file_name),
            diff_summary: evidence.diff_summary,
            patch_text: patch.patch_text,
            provenance: evidence.provenance,
        })
    }

    /// Apply ONLY the explicitly reviewed `reviewed_patch_ref` (`evidence://patches/<name>`)
    /// back to the source Host repository after rechecking write authorization and 3-way conflicts.
    pub fn promote_reviewed_handoff(
        &self,
        workspace_ref: &WorkspaceRef,
        reviewed_patch_ref: &str,
        provenance: &IntentProvenance,
        authorize_write: impl Fn() -> Result<()>,
    ) -> std::result::Result<SyncBackReport, CowWorkspaceError> {
        let Some(patch_file_name) = reviewed_patch_ref.strip_prefix(REVIEWED_PATCH_URI_PREFIX)
        else {
            return Err(CowWorkspaceError::InvalidInput(format!(
                "reviewed patch reference must start with `{REVIEWED_PATCH_URI_PREFIX}`"
            )));
        };
        let report = self.manager.sync_authorized(
            workspace_ref,
            provenance,
            patch_file_name,
            authorize_write,
        )?;
        Ok(report)
    }

    /// Discard an isolated CoW repository copy without applying any edits to the Host repository.
    pub fn discard_repo_copy(
        &self,
        workspace_ref: &WorkspaceRef,
    ) -> std::result::Result<(), CowWorkspaceError> {
        self.manager
            .discard_workspace(workspace_ref, None, "workstation-vm-discard")
    }

    /// Access the underlying `CowWorkspaceManager` for diff/status inspection.
    pub fn manager(&self) -> &CowWorkspaceManager {
        &self.manager
    }

    fn workspace_tree_path(&self, workspace_ref: &WorkspaceRef) -> Result<PathBuf> {
        self.manager
            .workspace_tree_path(workspace_ref)
            .with_context(|| format!("unknown CoW workspace `{workspace_ref}`"))
    }
}
