use super::*;

impl CowWorkspaceIsolationAdapter {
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
            let evidence = match manager.prepared_handoff(&ws_ref_clone) {
                Some(e) if reuse => Some(e),
                _ => manager.deliver(&ws_ref_clone, &provenance_clone, None, false)?,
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
