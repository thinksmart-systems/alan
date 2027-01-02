use std::collections::BTreeSet;

use super::*;
use crate::cow_workspaces::ReclaimPolicy;

#[derive(Clone, Debug)]
pub(in crate::cow_workspaces) struct ManagedWorkstreamMeta {
    pub(in crate::cow_workspaces) source_grant_id: String,
    pub(super) projected_grant_id: String,
    pub(super) workstream_name: String,
    pub(super) rollout_ref: Option<String>,
    pub(super) why: String,
}

/// Scrub raw Host paths before returning CoW workspace errors across Ring-3/4 ports (`ADR-0050`).
pub(in crate::cow_workspaces) fn sanitize_port_error(err: CowWorkspaceError) -> anyhow::Error {
    match &err {
        CowWorkspaceError::Io(io_err) => {
            anyhow::anyhow!("workspace I/O error ({:?})", io_err.kind())
        }
        CowWorkspaceError::Other(_) => {
            anyhow::anyhow!("isolated workspace operation failed on Host storage")
        }
        _ => {
            let msg = err.to_string();
            let has_abs_unix = msg.starts_with('/')
                || msg.contains(" /")
                || msg.contains("`/ ")
                || msg.contains("`/");
            if validate_no_raw_host_path(&msg).is_ok()
                && !has_abs_unix
                && !msg.contains("/mnt/")
                && !msg.contains("/srv/")
            {
                anyhow::anyhow!("{msg}")
            } else {
                anyhow::anyhow!("isolated workspace operation rejected on Host storage")
            }
        }
    }
}

impl CowWorkspaceIsolationAdapter {
    /// Both the native operator and the typed Workstream port use the same
    /// frozen change and the live source grant. Never resolve a caller's path.
    pub(crate) async fn promote_workspace(
        &self,
        workspace: &str,
        reviewed_patch: &str,
    ) -> Result<(), CowWorkspaceError> {
        let id = WorkspaceRef::parse(workspace)?;
        let prepared = self
            .manager
            .prepared_handoff(&id)
            .ok_or(CowWorkspaceError::NoChangesToExport)?;
        if reviewed_patch.strip_prefix("evidence://patches/") != Some(&prepared.patch_file_name) {
            return Err(CowWorkspaceError::InvalidInput(
                "stale or mismatched handoff".into(),
            ));
        }
        let source = self
            .managed_workspaces
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(workspace)
            .map(|meta| meta.source_grant_id.clone())
            .ok_or_else(|| CowWorkspaceError::UnknownWorkspace(workspace.into()))?;
        let (mount, pid) = self.require_host_and_pid()?;
        let manager = self.manager.clone();
        tokio::task::spawn_blocking(move || {
            manager
                .sync_authorized(&id, &prepared.provenance, &prepared.patch_file_name, || {
                    anyhow::ensure!(
                        mount.process_can_write_grant(pid, &source),
                        "source grant is not writable"
                    );
                    Ok(())
                })
                .map(|_| ())
        })
        .await
        .map_err(anyhow::Error::from)?
    }

    pub(super) async fn reclaim_managed_workspace(&self, workspace_ref: &str) -> Result<()> {
        let ws_ref = WorkspaceRef::parse(workspace_ref)?;
        let meta = self
            .managed_workspaces
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(workspace_ref)
            .cloned();
        let manager = self.manager.clone();
        let host_mount = self.host_mount.get().cloned();
        let parent_pid = self
            .parent_pid
            .get()
            .map(|pid| Pid::new(pid.load(Ordering::Acquire)));
        let policy = ReclaimPolicy {
            allow_flushed_evidence: true,
            allow_conflicted_with_flushed_evidence: true,
        };
        let res = tokio::task::spawn_blocking(move || {
            let allowed_parent = meta
                .as_ref()
                .zip(parent_pid)
                .map(|(m, pid)| (m.projected_grant_id.as_str(), pid));
            manager.reclaim_workspace_with_allowed_parent_grant(
                &ws_ref,
                host_mount.as_deref(),
                allowed_parent,
                "workstream-discard",
                policy,
            )
        })
        .await?;
        match res {
            Ok(()) | Err(CowWorkspaceError::UnknownWorkspace(_)) => {
                self.managed_workspaces
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(workspace_ref);
                Ok(())
            }
            Err(err) => Err(sanitize_port_error(err)),
        }
    }

    /// Safely handle workstream-owned workspaces on Host exit: reclaim verified/clean ones,
    /// flush dirty non-conflicted ones into System Store evidence before reclaiming, and
    /// retain conflicted or uncertain workspaces on disk rather than discarding them.
    pub(super) async fn flush_managed_workspaces_on_exit(
        &self,
        explicit_host_mount: Option<&HostMountService>,
    ) -> (ExitFlushReport, BTreeSet<WorkspaceRef>) {
        let entries: Vec<(String, ManagedWorkstreamMeta)> = {
            let guard = self
                .managed_workspaces
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
        };
        let mut report = ExitFlushReport::default();
        let mut retained = BTreeSet::new();
        let parent_pid = self
            .parent_pid
            .get()
            .map(|pid| Pid::new(pid.load(Ordering::Acquire)));
        let attached_mount = self.host_mount.get().cloned();
        let exit_policy = ReclaimPolicy {
            allow_flushed_evidence: true,
            allow_conflicted_with_flushed_evidence: false,
        };

        for (ws_str, meta) in entries {
            let Ok(ws_ref) = WorkspaceRef::parse(&ws_str) else {
                continue;
            };
            let service_ref = explicit_host_mount.or(attached_mount.as_deref());
            let allowed_parent = parent_pid.map(|pid| (meta.projected_grant_id.as_str(), pid));
            match self.manager.reclaim_workspace_with_allowed_parent_grant(
                &ws_ref,
                service_ref,
                allowed_parent,
                "host-exit",
                exit_policy,
            ) {
                Ok(()) => {
                    self.managed_workspaces
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&ws_str);
                    report.discarded_workspaces.push(ws_ref);
                }
                Err(CowWorkspaceError::UnknownWorkspace(_)) => {
                    self.managed_workspaces
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&ws_str);
                }
                Err(CowWorkspaceError::UnsafeReclamation(reason))
                    if reason.contains("unapplied edit(s)") =>
                {
                    let provenance = build_single_line_provenance(
                        Some(&meta.workstream_name),
                        meta.rollout_ref.as_deref(),
                        Some(&meta.why),
                        "Unapplied isolated workstream flushed on Host exit",
                    );
                    if let Ok(prov) = provenance
                        && let Ok(Some(evidence)) = self.manager.deliver(&ws_ref, &prov, None, true)
                        && self
                            .manager
                            .reclaim_workspace_with_allowed_parent_grant(
                                &ws_ref,
                                service_ref,
                                allowed_parent,
                                "host-exit",
                                exit_policy,
                            )
                            .is_ok()
                    {
                        self.managed_workspaces
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&ws_str);
                        report.flushed_workspaces.push(evidence);
                        continue;
                    }
                    retained.insert(ws_ref);
                }
                Err(_) => {
                    retained.insert(ws_ref);
                }
            }
        }
        (report, retained)
    }

    pub(super) async fn describe_handoff(
        &self,
        allocation: &IsolatedWorkspaceAllocation,
        workstream_name: &str,
        rollout_ref: Option<&str>,
        why: &str,
        reuse: bool,
    ) -> Result<WorkspaceMergeHandoff> {
        let ws_ref = WorkspaceRef::parse(&allocation.workspace_ref)?;
        let provenance = build_single_line_provenance(
            Some(workstream_name),
            rollout_ref,
            Some(why),
            "Isolated M8.3 CoW workstream delta",
        )
        .map_err(anyhow::Error::msg)?;

        let manager = self.manager.clone();
        let ws_ref_clone = ws_ref.clone();
        let provenance_clone = provenance.clone();
        let (diff, patch_evidence_ref) = tokio::task::spawn_blocking(move || {
            let evidence = if reuse {
                manager
                    .prepared_handoff(&ws_ref_clone)
                    .filter(|e| e.provenance == provenance_clone)
            } else {
                manager.deliver(&ws_ref_clone, &provenance_clone, None, false)?
            };
            Ok::<_, CowWorkspaceError>(match evidence {
                Some(e) => (
                    e.diff_summary,
                    Some(format!("evidence://patches/{}", e.patch_file_name)),
                ),
                None => (DiffSummary::default(), None),
            })
        })
        .await?
        .map_err(sanitize_port_error)?;

        let changed_files = diff
            .changed_paths
            .iter()
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>();
        let diff_summary = format_opaque_diff_summary(&diff);
        validate_no_raw_host_path(&diff_summary)
            .map_err(|_| anyhow::anyhow!("diff summary unexpectedly contained a raw Host path"))?;

        let source_grant_id = self
            .managed_workspaces
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&allocation.workspace_ref)
            .map(|meta| meta.source_grant_id.clone())
            .unwrap_or_default();

        Ok(WorkspaceMergeHandoff {
            workspace_ref: allocation.workspace_ref.clone(),
            backing: allocation.backing,
            source_grant_id,
            workstream_name: workstream_name.to_string(),
            rollout_ref: rollout_ref.map(str::to_string),
            why: why.to_string(),
            branch_ref: allocation.branch_ref.clone(),
            changed_files,
            diff_summary,
            patch_evidence_ref,
            sync_status: WorkspaceSyncStatus::PendingMerge,
            conflicts: Vec::new(),
        })
    }
}

pub(super) fn to_branch_backing_kind(backing: WorkspaceBacking) -> WorkspaceBackingKind {
    match backing {
        WorkspaceBacking::NativeCow | WorkspaceBacking::SiblingVolumeCow => {
            WorkspaceBackingKind::NativeCow
        }
        WorkspaceBacking::GitWorktree => WorkspaceBackingKind::GitWorktree,
    }
}

pub(super) fn to_arena_backing_kind(backing: WorkspaceBacking) -> ArenaWorkspaceBackingKind {
    match backing {
        WorkspaceBacking::NativeCow | WorkspaceBacking::SiblingVolumeCow => {
            ArenaWorkspaceBackingKind::NativeCow
        }
        WorkspaceBacking::GitWorktree => ArenaWorkspaceBackingKind::GitWorktree,
    }
}

pub(super) fn to_source_isolation_mode(mode: IsolatedSourceMode) -> SourceIsolationMode {
    match mode {
        IsolatedSourceMode::WorkingTreeSnapshot => SourceIsolationMode::WorkingTreeSnapshot,
        IsolatedSourceMode::CleanGitBase {
            expected_rev,
            require_clean_host_tree,
        } => SourceIsolationMode::CleanGitBase {
            expected_rev,
            require_clean_host_tree,
        },
    }
}

pub(super) fn to_isolated_backing(backing: WorkspaceBacking) -> IsolatedWorkspaceBacking {
    match backing {
        WorkspaceBacking::NativeCow | WorkspaceBacking::SiblingVolumeCow => {
            IsolatedWorkspaceBacking::OsCowClone
        }
        WorkspaceBacking::GitWorktree => IsolatedWorkspaceBacking::GitWorktree,
    }
}

pub(in crate::cow_workspaces) fn map_cow_err_to_branch(
    err: CowWorkspaceError,
) -> BranchWorkspacePortError {
    match err {
        CowWorkspaceError::UnknownWorkspace(msg) => {
            let sanitized = sanitize_port_error(CowWorkspaceError::UnknownWorkspace(msg));
            BranchWorkspacePortError::not_found(sanitized.to_string())
        }
        CowWorkspaceError::InvalidInput(_)
        | CowWorkspaceError::NativeCowRequiredButUnavailable(_)
        | CowWorkspaceError::ActiveCapacityReached { .. }
        | CowWorkspaceError::CrossVolumeNonGitUnsupported => {
            BranchWorkspacePortError::rejected(sanitize_port_error(err).to_string())
        }
        other => BranchWorkspacePortError::io(sanitize_port_error(other).to_string()),
    }
}

pub(super) fn format_opaque_diff_summary(diff: &DiffSummary) -> String {
    if diff.is_empty() {
        return "0 files changed (+0 ~0 -0)".to_string();
    }
    let count = diff.changed_paths.len();
    let preview = diff
        .changed_paths
        .iter()
        .take(12)
        .map(|entry| {
            let tag = match entry.kind {
                FileChangeKind::Added => "A",
                FileChangeKind::Modified => "M",
                FileChangeKind::Deleted => "D",
            };
            format!("{tag} {}", entry.path)
        })
        .collect::<Vec<_>>()
        .join(", ");
    if count > 12 {
        format!(
            "{count} file(s) changed ({}): {preview}, (+{} more)",
            diff.short_summary(),
            count - 12
        )
    } else {
        format!(
            "{count} file(s) changed ({}): {preview}",
            diff.short_summary()
        )
    }
}

fn sanitize_single_line(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn build_single_line_provenance(
    workstream: Option<&str>,
    rollout_ref: Option<&str>,
    why: Option<&str>,
    default_why: &str,
) -> std::result::Result<IntentProvenance, String> {
    let ws = workstream
        .map(sanitize_single_line)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "alan-arena".to_string());
    let rollout = rollout_ref
        .map(sanitize_single_line)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "rollout-unknown".to_string());
    let why_clean = why
        .map(sanitize_single_line)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default_why.to_string());
    IntentProvenance::new(ws, rollout, why_clean).map_err(|err| err.to_string())
}

pub(super) fn format_scorecard_summary(
    score: Option<f64>,
    summary: Option<&str>,
    diff_summary: Option<&str>,
    checks_summary: Option<&str>,
) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(score) = score {
        parts.push(format!("score={score:.3}"));
    }
    if let Some(summary) = summary.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(format!("summary={}", sanitize_single_line(summary)));
    }
    if let Some(diff) = diff_summary.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(format!("diff={}", sanitize_single_line(diff)));
    }
    if let Some(checks) = checks_summary.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(format!("checks={}", sanitize_single_line(checks)));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("; "))
    }
}
