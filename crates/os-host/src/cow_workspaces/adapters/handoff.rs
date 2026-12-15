use super::*;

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
            .source_grants
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(workspace)
            .cloned()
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
        .await??;

        let changed_files = diff
            .changed_paths
            .iter()
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>();
        let diff_summary = format_opaque_diff_summary(&diff);
        validate_no_raw_host_path(&diff_summary)
            .map_err(|_| anyhow::anyhow!("diff summary unexpectedly contained a raw Host path"))?;

        let source_grant_id = self
            .source_grants
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&allocation.workspace_ref)
            .cloned()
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
