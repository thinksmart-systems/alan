//! Host-owned Native OS Copy-on-Write Workspace Substrate (`alan-os-host`).
//!
//! Materializes isolated full-tree workspaces under `System Store/workspaces/<instance_id>/<workspace_id>/`
//! using macOS APFS `clonefile(2)` or Linux `FICLONE` reflinks (with deterministic
//! `git worktree` / optional sibling-volume fallback), enforces per-instance clone
//! caps and startup dead-PID orphan GC, and provides explicit 3-way conflict-checked
//! sync-back, unified `.patch` export, Git branch export, and `/mnt` Host Mount
//! projection helpers without leaking raw Host paths above `alan-os-host` (`ADR-0050`).

pub mod adapters;
#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
mod apple_guest_tests;
mod clone;
mod evidence;
#[cfg(test)]
mod evidence_tests;
mod gc;
mod git_base;
mod git_export;
#[cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]
mod guest;
mod hash;
mod input;
#[cfg(test)]
mod input_tests;
mod journal;
#[cfg(test)]
mod journal_tests;
#[cfg(target_os = "linux")]
mod linux_guest;
mod manifest;
mod patch;
mod reclaim;
mod sync;
pub use journal::SyncInspection;
pub mod types;

#[cfg(test)]
mod isolation_p9_4_hardening_tests;
#[cfg(test)]
mod isolation_p9_4_tests;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use alan_agent_engine::GitPushDelegationScope;
use alan_branchfs::DeliveryStatus;
use alan_kernel::Pid;
use alan_service_manager::{
    HostMountAccess, HostMountExport, HostMountGrantRecord, HostMountService,
};
use anyhow::{Context, Result};
use serde::Serialize;

use clone::{materialize_clone, remove_cloned_tree};
use gc::{
    WORKSPACE_META_FILE, WorkspaceMetadata, gc_orphaned_instances, now_ms, write_instance_metadata,
    write_workspace_metadata,
};
use git_export::export_workspace_to_git_branch;
use manifest::{TreeManifest, compute_diff_summary};
use patch::generate_patch;
use sync::perform_sync_back;

pub use adapters::{
    CowArenaWorkspaceAdapter, CowBranchWorkspaceAdapter, CowHostRuntime,
    CowWorkspaceIsolationAdapter,
};
pub use types::{
    CloneFallbackPolicy, ConflictReason, CowWorkspaceConfig, CowWorkspaceError,
    CowWorkspaceSummary, CreateWorkspaceOptions, DEFAULT_COW_EXCLUDES,
    DEFAULT_MAX_ACTIVE_COW_WORKSPACES, DEFAULT_MIN_FREE_DISK_BYTES, DiffPathEntry, DiffSummary,
    ExitFlushReport, FileChangeKind, FlushedWorkspaceEvidence, GcReport, GitBranchExportReport,
    IntentProvenance, PatchExportReport, ReclaimPolicy, SourceIsolationMode, SyncBackReport,
    SyncConflict, WorkspaceBacking, WorkspaceRef,
};

pub(crate) fn embedded_guest_mount_helper() -> &'static [u8] {
    #[cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]
    {
        guest::HELPER
    }
    #[cfg(not(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64"))))]
    {
        &[]
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn embedded_guest_busybox() -> &'static [u8] {
    linux_guest::BUSYBOX
}

const BASE_BLOBS_FILE: &str = "base.blobs";
pub(crate) const BASE_MANIFEST_FILE: &str = "base_manifest.json";
pub(crate) const DELIVERED_MANIFEST_FILE: &str = "delivered_manifest.json";

#[derive(Clone)]
struct WorkspaceRecord {
    delivering: bool,
    syncing: bool,
    exporting: bool,
    reclaiming: bool,
    delivery: Option<DeliveryStatus>,
    handoff: Option<FlushedWorkspaceEvidence>,
    workspace_ref: WorkspaceRef,
    backing_kind: WorkspaceBacking,
    host_root: PathBuf,
    workspace_dir: PathBuf,
    tree_path: PathBuf,
    sibling_root: Option<PathBuf>,
    source_is_git: bool,
    source_git_head: Option<String>,
    source_was_dirty: bool,
    allow_commit: bool,
    created_at_ms: u128,
    applied_to_host: bool,
    exported_branch: Option<(String, String, TreeManifest)>,
    verified_synced_manifest: Option<TreeManifest>,
    verified_flushed_manifest: Option<(String, TreeManifest)>,
    excludes: Vec<String>,
    base_manifest: TreeManifest,
    base_blob_path: PathBuf,
    projected_grant_ids: Vec<String>,
    latest_namespace_path: Option<String>,
}

impl WorkspaceRecord {
    fn summary(&self) -> CowWorkspaceSummary {
        CowWorkspaceSummary {
            workspace_ref: self.workspace_ref.clone(),
            backing_kind: self.backing_kind,
            source_is_git: self.source_is_git,
            source_git_head: self.source_git_head.clone(),
            source_was_dirty: self.source_was_dirty,
            allow_commit: self.allow_commit,
            created_at_ms: self.created_at_ms,
            applied_to_host: self.applied_to_host,
            projected_grant_id: self.projected_grant_ids.last().cloned(),
            projected_namespace_path: self.latest_namespace_path.clone(),
        }
    }

    fn disk_metadata(&self) -> WorkspaceMetadata {
        WorkspaceMetadata {
            workspace_ref: self.workspace_ref.as_str().to_string(),
            backing_kind: self.backing_kind,
            host_root: self.host_root.clone(),
            tree_path: self.tree_path.clone(),
            sibling_root: self.sibling_root.clone(),
            source_is_git: self.source_is_git,
            source_git_head: self.source_git_head.clone(),
            source_was_dirty: self.source_was_dirty,
            created_at_ms: self.created_at_ms,
            applied_to_host: self.applied_to_host,
            projected_grant_id: self.projected_grant_ids.last().cloned(),
            projected_namespace_path: self.latest_namespace_path.clone(),
            excludes: self.excludes.clone(),
        }
    }
}

struct ManagerState {
    config: CowWorkspaceConfig,
    instance_dir: PathBuf,
    workspaces: BTreeMap<WorkspaceRef, WorkspaceRecord>,
}

/// Host-owned manager for Native OS Copy-on-Write workspaces.
#[derive(Clone)]
pub struct CowWorkspaceManager {
    state: Arc<Mutex<ManagerState>>,
}

impl fmt::Debug for CowWorkspaceManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let guard = self.state.lock().ok();
        let active = guard.as_ref().map_or(0, |s| s.workspaces.len());
        let instance_id = guard
            .as_ref()
            .map_or("<locked>", |s| s.config.instance_id.as_str());
        f.debug_struct("CowWorkspaceManager")
            .field("instance_id", &instance_id)
            .field("active_workspaces", &active)
            .finish_non_exhaustive()
    }
}

impl CowWorkspaceManager {
    /// Initialize a CoW workspace manager for an Alan instance and sweep any dead-PID orphans.
    pub fn new(config: CowWorkspaceConfig) -> Result<(Self, GcReport)> {
        let workspaces_root = config.system_store.workspaces()?;
        fs::create_dir_all(&workspaces_root).with_context(|| {
            format!(
                "create System Store workspaces root {}",
                workspaces_root.display()
            )
        })?;
        let gc_report =
            gc_orphaned_instances(&workspaces_root, &config.instance_id, &config.system_store)?;
        let instance_dir = config
            .system_store
            .instance_workspaces(&config.instance_id)?;
        write_instance_metadata(&instance_dir, &config.instance_id)?;

        Ok((
            Self {
                state: Arc::new(Mutex::new(ManagerState {
                    config,
                    instance_dir,
                    workspaces: BTreeMap::new(),
                })),
            },
            gc_report,
        ))
    }

    /// Re-run dead-PID orphan garbage collection under `System Store/workspaces/`.
    pub fn gc_orphaned_instances(&self) -> Result<GcReport> {
        let (workspaces_root, instance_id, system_store) = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                guard.config.system_store.workspaces()?,
                guard.config.instance_id.clone(),
                guard.config.system_store.clone(),
            )
        };
        gc_orphaned_instances(&workspaces_root, &instance_id, &system_store)
    }

    /// Current number of active workspaces managed by this instance.
    pub fn active_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .workspaces
            .len()
    }

    /// Configured active clone cap for this instance.
    pub fn max_active(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .config
            .max_active_cow_workspaces
    }

    /// Return opaque summaries for all active workspaces in this instance.
    pub fn list_workspaces(&self) -> Vec<CowWorkspaceSummary> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .workspaces
            .values()
            .map(WorkspaceRecord::summary)
            .collect()
    }

    /// Look up one workspace's opaque summary.
    pub fn get_workspace(&self, workspace_ref: &WorkspaceRef) -> Option<CowWorkspaceSummary> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .workspaces
            .get(workspace_ref)
            .map(WorkspaceRecord::summary)
    }

    #[cfg(test)]
    pub(crate) fn workspace_tree_path(&self, workspace_ref: &WorkspaceRef) -> Option<PathBuf> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .workspaces
            .get(workspace_ref)
            .map(|record| record.tree_path.clone())
    }

    pub(super) fn projected_grant_ids(&self, workspace_ref: &WorkspaceRef) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .workspaces
            .get(workspace_ref)
            .map(|r| r.projected_grant_ids.clone())
            .unwrap_or_default()
    }

    pub(crate) fn existing_flushed_patch_name(&self, workspace_ref: &str) -> Option<String> {
        let system_store = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.config.system_store.clone()
        };
        let evidence_dir = system_store.cow_workspace_evidence().ok()?;
        let patch_name = format!("{workspace_ref}.patch");
        evidence_dir
            .join(&patch_name)
            .is_file()
            .then_some(patch_name)
    }

    /// Fork an isolated full-tree CoW workspace from `host_root`.
    pub fn create_workspace(
        &self,
        host_root: &Path,
        options: CreateWorkspaceOptions,
    ) -> std::result::Result<CowWorkspaceSummary, CowWorkspaceError> {
        self.create_from(host_root, options, None)
    }

    fn create_from(
        &self,
        host_root: &Path,
        options: CreateWorkspaceOptions,
        parent: Option<&WorkspaceRecord>,
    ) -> std::result::Result<CowWorkspaceSummary, CowWorkspaceError> {
        let record = self.prepare_workspace(host_root, options, parent)?;
        let summary = record.summary();
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let max = guard.config.max_active_cow_workspaces;
        if guard.workspaces.len() >= max {
            drop(guard);
            let _ = remove_cloned_tree(
                &record.host_root,
                &record.tree_path,
                record.backing_kind,
                record.sibling_root.as_deref(),
            );
            let _ = fs::remove_dir_all(&record.workspace_dir);
            return Err(CowWorkspaceError::ActiveCapacityReached { active: max, max });
        }
        guard
            .workspaces
            .insert(record.workspace_ref.clone(), record);
        Ok(summary)
    }

    // Private arena inputs use the same backing, baseline and orphan metadata
    // as writable candidates but are never registered or projected.
    fn prepare_workspace(
        &self,
        host_root: &Path,
        options: CreateWorkspaceOptions,
        parent: Option<&WorkspaceRecord>,
    ) -> std::result::Result<WorkspaceRecord, CowWorkspaceError> {
        let source = parent.map_or(host_root, |p| p.tree_path.as_path());
        let (config, instance_dir) = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let active = guard.workspaces.len();
            let max = guard.config.max_active_cow_workspaces;
            if active >= max {
                return Err(CowWorkspaceError::ActiveCapacityReached { active, max });
            }
            (guard.config.clone(), guard.instance_dir.clone())
        };

        let symlink_meta = fs::symlink_metadata(host_root)?;
        if symlink_meta.file_type().is_symlink() {
            return Err(CowWorkspaceError::InvalidInput(
                "CoW workspace source directory must not be a symlink".to_string(),
            ));
        }
        if !symlink_meta.is_dir() {
            return Err(CowWorkspaceError::InvalidInput(
                "CoW workspace source path must be a directory".to_string(),
            ));
        }
        let canonical_host_root = dunce::canonicalize(host_root)?;

        // Fail closed before staging if free disk space is below the configured floor.
        git_base::check_disk_space(&instance_dir, config.min_free_disk_bytes)?;

        let git_snapshot = git_base::inspect_git_base(&canonical_host_root);
        let clean_git_base = match &options.source_mode {
            SourceIsolationMode::WorkingTreeSnapshot => None,
            SourceIsolationMode::CleanGitBase {
                expected_rev,
                require_clean_host_tree,
            } => Some(git_base::verify_clean_git_base(
                &canonical_host_root,
                expected_rev.as_deref(),
                *require_clean_host_tree,
            )?),
        };

        let workspace_id = format!("cow-ws-{}", uuid::Uuid::new_v4());
        let workspace_ref = WorkspaceRef::parse(&workspace_id)?;
        let workspace_dir = instance_dir.join(&workspace_id);
        fs::create_dir_all(&workspace_dir)
            .map_err(|err| git_base::classify_io_error(err, config.min_free_disk_bytes))?;

        let (materialized, source_git_head, source_was_dirty) =
            if let Some(verified) = clean_git_base {
                let tree_path = workspace_dir.join("tree");
                if let Err(err) = git_base::materialize_clean_git_worktree(
                    &canonical_host_root,
                    &tree_path,
                    &verified.commit_oid,
                ) {
                    let _ = remove_cloned_tree(
                        &canonical_host_root,
                        &tree_path,
                        WorkspaceBacking::GitWorktree,
                        None,
                    );
                    let _ = fs::remove_dir_all(&workspace_dir);
                    return Err(err);
                }
                (
                    clone::MaterializedClone {
                        tree_path,
                        backing_kind: WorkspaceBacking::GitWorktree,
                        source_is_git: true,
                        sibling_root: None,
                    },
                    Some(verified.commit_oid),
                    false,
                )
            } else {
                let m = match materialize_clone(
                    &config,
                    &canonical_host_root,
                    source,
                    &workspace_dir,
                    &workspace_id,
                    options.fallback_policy,
                ) {
                    Ok(m) => m,
                    Err(CowWorkspaceError::Io(err)) => {
                        let _ = fs::remove_dir_all(&workspace_dir);
                        return Err(git_base::classify_io_error(err, config.min_free_disk_bytes));
                    }
                    Err(err) => {
                        let _ = fs::remove_dir_all(&workspace_dir);
                        return Err(err);
                    }
                };
                if let Some(parent) = parent {
                    (m, parent.source_git_head.clone(), parent.source_was_dirty)
                } else if m.source_is_git {
                    // Re-inspect the private materialized tree after cloning so concurrent
                    // Host edits during `materialize_clone` never pass as a clean Git base.
                    let post_snapshot = git_base::inspect_git_base(&m.tree_path);
                    let dirty = git_snapshot.dirty
                        || post_snapshot.dirty
                        || !post_snapshot.is_git
                        || git_snapshot.head_oid != post_snapshot.head_oid;
                    (m, post_snapshot.head_oid, dirty)
                } else {
                    (m, git_snapshot.head_oid, git_snapshot.dirty)
                }
            };

        let mut excludes = config.default_excludes.clone();
        for extra in options.extra_excludes {
            let trimmed = extra.trim().to_string();
            if !trimmed.is_empty() && !excludes.contains(&trimmed) {
                excludes.push(trimmed);
            }
        }

        let base_blob_path = workspace_dir.join(BASE_BLOBS_FILE);
        // A nested delivery includes its inherited edits against the original Host.
        let captured = if let Some(parent) = parent {
            excludes.clone_from(&parent.excludes);
            // The captured pack is immutable and outside both writable trees.
            // Each workspace owns a link so either can retire independently.
            fs::hard_link(&parent.base_blob_path, &base_blob_path)
                .or_else(|_| fs::copy(&parent.base_blob_path, &base_blob_path).map(|_| ()))
                .map(|_| parent.base_manifest.clone())
                .map_err(anyhow::Error::from)
        } else {
            TreeManifest::capture_base(
                &materialized.tree_path,
                &excludes,
                &base_blob_path,
                config.max_base_blob_bytes_per_file,
                config.max_total_base_blobs_bytes,
            )
        };
        let base_manifest = match captured {
            Ok(manifest) => manifest,
            Err(err) => {
                let _ = remove_cloned_tree(
                    &canonical_host_root,
                    &materialized.tree_path,
                    materialized.backing_kind,
                    materialized.sibling_root.as_deref(),
                );
                let _ = fs::remove_dir_all(&workspace_dir);
                return Err(git_base::classify_anyhow_error(
                    err,
                    config.min_free_disk_bytes,
                ));
            }
        };

        if let Err(err) = write_json_atomic(
            &workspace_dir.join(BASE_MANIFEST_FILE),
            &base_manifest,
            "base manifest",
        ) {
            let _ = remove_cloned_tree(
                &canonical_host_root,
                &materialized.tree_path,
                materialized.backing_kind,
                materialized.sibling_root.as_deref(),
            );
            let _ = fs::remove_dir_all(&workspace_dir);
            return Err(git_base::classify_anyhow_error(
                err,
                config.min_free_disk_bytes,
            ));
        }

        let created_at_ms = now_ms();
        let record = WorkspaceRecord {
            delivering: false,
            syncing: false,
            exporting: false,
            reclaiming: false,
            delivery: None,
            handoff: None,
            workspace_ref,
            backing_kind: materialized.backing_kind,
            host_root: canonical_host_root,
            workspace_dir: workspace_dir.clone(),
            tree_path: materialized.tree_path,
            sibling_root: materialized.sibling_root,
            source_is_git: materialized.source_is_git,
            source_git_head,
            source_was_dirty,
            allow_commit: options.allow_commit && parent.is_none_or(|p| p.allow_commit),
            created_at_ms,
            applied_to_host: false,
            exported_branch: None,
            verified_synced_manifest: None,
            verified_flushed_manifest: None,
            excludes,
            base_manifest,
            base_blob_path,
            projected_grant_ids: Vec::new(),
            latest_namespace_path: None,
        };

        if let Err(err) = write_workspace_metadata(&workspace_dir, &record.disk_metadata()) {
            let _ = remove_cloned_tree(
                &record.host_root,
                &record.tree_path,
                record.backing_kind,
                record.sibling_root.as_deref(),
            );
            let _ = fs::remove_dir_all(&workspace_dir);
            return Err(git_base::classify_anyhow_error(
                err,
                config.min_free_disk_bytes,
            ));
        }

        Ok(record)
    }

    /// Produce an opaque [`HostMountExport`] pinned strictly to the CoW clone directory.
    pub fn export_workspace(
        &self,
        workspace_ref: &WorkspaceRef,
        namespace_path: &str,
        access: HostMountAccess,
    ) -> Result<Arc<dyn HostMountExport>> {
        let tree_path = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let record = guard
                .workspaces
                .get(workspace_ref)
                .ok_or_else(|| CowWorkspaceError::UnknownWorkspace(workspace_ref.to_string()))?;
            if record.reclaiming {
                anyhow::bail!("workspace `{workspace_ref}` is being reclaimed");
            }
            record.tree_path.clone()
        };
        crate::host_mounts::native_export_workspace(namespace_path, &tree_path, access)
    }

    /// Project a CoW workspace directly into `pid`'s namespace on `HostMountService` at `/mnt/...`.
    pub fn project_into_process(
        &self,
        workspace_ref: &WorkspaceRef,
        service: &HostMountService,
        pid: Pid,
        namespace_path: &str,
        access: HostMountAccess,
    ) -> Result<HostMountGrantRecord> {
        self.project_into_process_with_scopes(
            workspace_ref,
            service,
            pid,
            namespace_path,
            access,
            Vec::new(),
        )
    }

    /// Project a CoW workspace into `pid`'s namespace with optional narrow `git push` scopes.
    pub fn project_into_process_with_scopes(
        &self,
        workspace_ref: &WorkspaceRef,
        service: &HostMountService,
        pid: Pid,
        namespace_path: &str,
        access: HostMountAccess,
        git_push_scopes: Vec<GitPushDelegationScope>,
    ) -> Result<HostMountGrantRecord> {
        let export = self.export_workspace(workspace_ref, namespace_path, access)?;
        let grant_id = format!("cow-grant-{}", uuid::Uuid::new_v4());
        let grant = service.grant_direct_with_scopes(
            pid,
            grant_id.clone(),
            format!("CoW Workspace ({workspace_ref})"),
            namespace_path.to_string(),
            access,
            export,
            format!("cow-workspace:{workspace_ref}"),
            git_push_scopes,
        )?;

        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(record) = guard.workspaces.get_mut(workspace_ref) else {
            drop(guard);
            let _ = service.revoke(&grant_id, "cow-project-rollback");
            anyhow::bail!("workspace `{workspace_ref}` was removed during projection");
        };
        if record.reclaiming {
            drop(guard);
            let _ = service.revoke(&grant_id, "cow-project-rollback");
            anyhow::bail!("workspace `{workspace_ref}` entered reclamation during projection");
        }
        record.projected_grant_ids.push(grant_id);
        record.latest_namespace_path = Some(namespace_path.to_string());
        let _ = write_workspace_metadata(&record.workspace_dir, &record.disk_metadata());
        Ok(grant)
    }

    /// Compute the workspace's diff summary relative to `BaseManifest` (excluding `.git/` and build caches).
    pub fn diff_summary(
        &self,
        workspace_ref: &WorkspaceRef,
    ) -> std::result::Result<DiffSummary, CowWorkspaceError> {
        let (tree_path, excludes, base_manifest) = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let record = guard
                .workspaces
                .get(workspace_ref)
                .ok_or_else(|| CowWorkspaceError::UnknownWorkspace(workspace_ref.to_string()))?;
            (
                record.tree_path.clone(),
                record.excludes.clone(),
                record.base_manifest.clone(),
            )
        };
        let workspace_now = TreeManifest::scan(&tree_path, &excludes)?;
        Ok(compute_diff_summary(&base_manifest, &workspace_now))
    }

    pub(super) fn prepared_handoff(&self, id: &WorkspaceRef) -> Option<FlushedWorkspaceEvidence> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .workspaces
            .get(id)
            .and_then(|r| r.handoff.clone())
    }

    /// Freeze a preview without writing to the Host. Pass its patch filename to
    /// sync_expected only after confirming the change.
    pub fn prepare_handoff(
        &self,
        id: &WorkspaceRef,
        provenance: &IntentProvenance,
    ) -> std::result::Result<FlushedWorkspaceEvidence, CowWorkspaceError> {
        self.deliver(id, provenance, None, false)?
            .ok_or(CowWorkspaceError::NoChangesToExport)
    }

    /// Apply only the specified previously exported handoff filename.
    /// A new handoff supersedes the reference and requires renewed selection.
    pub fn sync_expected(
        &self,
        id: &WorkspaceRef,
        provenance: &IntentProvenance,
        expected: &str,
    ) -> std::result::Result<SyncBackReport, CowWorkspaceError> {
        self.sync_authorized(id, provenance, expected, || Ok(()))
    }

    pub(crate) fn sync_authorized(
        &self,
        id: &WorkspaceRef,
        provenance: &IntentProvenance,
        expected: &str,
        authorize: impl Fn() -> Result<()>,
    ) -> std::result::Result<SyncBackReport, CowWorkspaceError> {
        authorize().map_err(|err| CowWorkspaceError::InvalidInput(err.to_string()))?;
        let (record, store) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let store = state.config.system_store.clone();
            let record = state
                .workspaces
                .get_mut(id)
                .ok_or_else(|| CowWorkspaceError::UnknownWorkspace(id.to_string()))?;
            if record.delivering
                || record.syncing
                || record.exporting
                || record.reclaiming
                || record.workspace_dir.join(evidence::PENDING).try_exists()?
                || record
                    .handoff
                    .as_ref()
                    .is_none_or(|e| e.patch_file_name != expected || &e.provenance != provenance)
            {
                return Err(CowWorkspaceError::InvalidInput(
                    "stale or busy handoff".into(),
                ));
            }
            record.syncing = true;
            record.delivery = Some(DeliveryStatus::Applying);
            (record.clone(), store)
        };
        let outcome =
            perform_sync_back(&record, &store, provenance, expected, authorize, |_| Ok(()));
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match outcome {
            Ok((report, verified_manifest)) => {
                if let Some(record) = state.workspaces.get_mut(id) {
                    record.syncing = false;
                    record.delivery = Some(DeliveryStatus::Applied);
                    write_json_atomic(
                        &record.workspace_dir.join(DELIVERED_MANIFEST_FILE),
                        &verified_manifest,
                        "delivered manifest",
                    )?;
                    record.applied_to_host = true;
                    record.verified_synced_manifest = Some(verified_manifest);
                    write_workspace_metadata(&record.workspace_dir, &record.disk_metadata())?;
                }
                Ok(report)
            }
            Err(err) => {
                if let Some(record) = state.workspaces.get_mut(id) {
                    record.syncing = false;
                    record.delivery = Some(match &err {
                        CowWorkspaceError::SyncConflict { .. } => DeliveryStatus::Conflict,
                        _ => DeliveryStatus::RecoveryRequired,
                    });
                }
                Err(err)
            }
        }
    }

    /// Export a clean unified `.patch` excluding `.git/` and build/cache directories,
    /// attaching `workstream` + opaque `rollout_ref` + 1-line `why` Intent Provenance.
    pub fn export_patch(
        &self,
        workspace_ref: &WorkspaceRef,
        provenance: &IntentProvenance,
    ) -> std::result::Result<PatchExportReport, CowWorkspaceError> {
        let record = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .workspaces
            .get(workspace_ref)
            .cloned()
            .ok_or_else(|| CowWorkspaceError::UnknownWorkspace(workspace_ref.to_string()))?;
        let current = TreeManifest::scan(&record.tree_path, &record.excludes)?;
        let patch = generate_patch(&record, &current, provenance)?;
        if patch.diff_summary.is_empty() {
            return Err(CowWorkspaceError::NoChangesToExport);
        }
        Ok(patch)
    }

    /// Materialize clean workspace changes onto a fresh Git branch in the Host repository
    /// with `Alan-Workstream:` and `Alan-Rollout:` commit trailers.
    pub fn export_to_git_branch(
        &self,
        workspace_ref: &WorkspaceRef,
        branch_name: &str,
        provenance: &IntentProvenance,
    ) -> std::result::Result<GitBranchExportReport, CowWorkspaceError> {
        let record = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let record = guard
                .workspaces
                .get_mut(workspace_ref)
                .ok_or_else(|| CowWorkspaceError::UnknownWorkspace(workspace_ref.to_string()))?;
            if record.delivering || record.syncing || record.exporting || record.reclaiming {
                return Err(CowWorkspaceError::InvalidInput(
                    "workspace is busy or reclaiming".into(),
                ));
            }
            record.exporting = true;
            record.clone()
        };
        let _export_guard = git_export::ExportGuard::new(Arc::clone(&self.state), workspace_ref);
        if !record.allow_commit {
            return Err(CowWorkspaceError::CommitProhibited);
        }
        if !record.source_is_git {
            return Err(CowWorkspaceError::NotAGitRepository);
        }
        if record.source_git_head.is_none() {
            return Err(CowWorkspaceError::UnbornGitHead);
        }
        if record.source_was_dirty {
            return Err(CowWorkspaceError::DirtySourceForCleanBranch);
        }
        let (report, exported_manifest) =
            export_workspace_to_git_branch(&record, branch_name, provenance)?;
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(record) = guard.workspaces.get_mut(workspace_ref) {
            record.exported_branch = Some((
                report.branch_name.clone(),
                report.commit_oid.clone(),
                exported_manifest,
            ));
        }
        Ok(report)
    }

    /// Revoke any active `HostMountService` projections for `workspace_ref` and delete the clone.
    pub fn discard_workspace(
        &self,
        workspace_ref: &WorkspaceRef,
        service: Option<&HostMountService>,
        actor: &str,
    ) -> std::result::Result<(), CowWorkspaceError> {
        self.discard_workspace_inner(workspace_ref, service, actor, false)
    }

    pub(super) fn discard_workspace_inner(
        &self,
        workspace_ref: &WorkspaceRef,
        service: Option<&HostMountService>,
        actor: &str,
        allow_reclaiming: bool,
    ) -> std::result::Result<(), CowWorkspaceError> {
        let record = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(record) = guard.workspaces.get(workspace_ref)
                && (record.delivering
                    || record.syncing
                    || record.exporting
                    || (!allow_reclaiming && record.reclaiming)
                    || record.workspace_dir.join(evidence::PENDING).try_exists()?)
            {
                return Err(CowWorkspaceError::InvalidInput(format!(
                    "pending delivery or reclamation for {workspace_ref}"
                )));
            }
            guard
                .workspaces
                .remove(workspace_ref)
                .ok_or_else(|| CowWorkspaceError::UnknownWorkspace(workspace_ref.to_string()))?
        };

        if let Some(svc) = service {
            for grant_id in &record.projected_grant_ids {
                let _ = svc.revoke(grant_id, actor);
            }
        }

        remove_cloned_tree(
            &record.host_root,
            &record.tree_path,
            record.backing_kind,
            record.sibling_root.as_deref(),
        )?;
        if record.workspace_dir.exists() {
            fs::remove_dir_all(&record.workspace_dir)?;
        }
        let _ = fs::remove_file(record.workspace_dir.join(WORKSPACE_META_FILE));
        Ok(())
    }

    /// Flush an unapplied winning workspace's `.patch` and scorecard summary into
    /// System Store rollout evidence, then delete the physical CoW clone directory.
    pub fn flush_unapplied_to_evidence(
        &self,
        workspace_ref: &WorkspaceRef,
        service: Option<&HostMountService>,
        provenance: &IntentProvenance,
        scorecard_summary: Option<&str>,
        actor: &str,
    ) -> std::result::Result<Option<FlushedWorkspaceEvidence>, CowWorkspaceError> {
        let applied = self
            .get_workspace(workspace_ref)
            .ok_or_else(|| CowWorkspaceError::UnknownWorkspace(workspace_ref.to_string()))?
            .applied_to_host;
        let flushed = if applied {
            None
        } else {
            self.deliver(workspace_ref, provenance, scorecard_summary, true)?
        };
        self.discard_workspace(workspace_ref, service, actor)?;
        Ok(flushed)
    }

    /// Exit cleanup helper: flush an optional unapplied winning workspace into System Store
    /// evidence and delete all remaining active clone directories for this instance.
    pub fn flush_all_on_exit(
        &self,
        service: Option<&HostMountService>,
        selected_winner: Option<(&WorkspaceRef, &IntentProvenance, Option<&str>)>,
        actor: &str,
    ) -> std::result::Result<ExitFlushReport, CowWorkspaceError> {
        let mut report = ExitFlushReport::default();

        if let Some((winner_ref, provenance, scorecard)) = selected_winner
            && self.get_workspace(winner_ref).is_some()
        {
            if let Some(evidence) =
                self.flush_unapplied_to_evidence(winner_ref, service, provenance, scorecard, actor)?
            {
                report.flushed_workspaces.push(evidence);
            } else {
                report.discarded_workspaces.push(winner_ref.clone());
            }
        }

        let remaining: Vec<WorkspaceRef> = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.workspaces.keys().cloned().collect()
        };
        for ws_ref in remaining {
            self.discard_workspace(&ws_ref, service, actor)?;
            report.discarded_workspaces.push(ws_ref);
        }

        Ok(report)
    }
}

#[derive(Serialize)]
struct EvidenceSummaryDoc {
    workspace_ref: WorkspaceRef,
    backing_kind: WorkspaceBacking,
    patch_file_name: String,
    diff_summary: DiffSummary,
    provenance: IntentProvenance,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scorecard_summary: Option<String>,
    flushed_at_ms: u128,
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T, label: &str) -> Result<()> {
    let encoded = serde_json::to_vec_pretty(value).with_context(|| format!("serialize {label}"))?;
    write_bytes_atomic(path, &encoded, label)
}

fn write_bytes_atomic(path: &Path, bytes: &[u8], label: &str) -> Result<()> {
    let tmp = path.with_file_name(format!(
        ".{}.tmp-{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("cow-file"),
        std::process::id()
    ));
    {
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&tmp)
            .with_context(|| format!("write temp {label}"))?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path).with_context(|| format!("replace {label}"))?;
    Ok(())
}
