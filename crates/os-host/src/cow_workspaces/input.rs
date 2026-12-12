//! Private, short-lived inputs. A comparison never projects its source tree.
use std::path::PathBuf;

use alan_branchfs::BranchWorkspacePortError;
use alan_kernel::Pid;
use anyhow::Result;

use super::{
    CloneFallbackPolicy, CowWorkspaceManager, CreateWorkspaceOptions, WorkspaceRecord,
    WorkspaceRef, clone,
};

pub(super) struct ArenaInput {
    pub host: PathBuf,
    pub grant: String,
    pub pid: Pid,
    pub record: WorkspaceRecord,
}

impl std::fmt::Debug for ArenaInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ArenaInput")
            .field("pid", &self.pid)
            .finish_non_exhaustive()
    }
}

impl Drop for ArenaInput {
    fn drop(&mut self) {
        let r = &self.record;
        if clone::remove_cloned_tree(
            &r.host_root,
            &r.tree_path,
            r.backing_kind,
            r.sibling_root.as_deref(),
        )
        .is_ok()
        {
            let _ = std::fs::remove_dir_all(&r.workspace_dir);
        }
    }
}

impl CowWorkspaceManager {
    pub(super) fn pin_input(
        &self,
        host: PathBuf,
        grant: String,
        pid: Pid,
        policy: CloneFallbackPolicy,
    ) -> Result<ArenaInput> {
        let record = self.prepare_workspace(
            &host,
            CreateWorkspaceOptions {
                fallback_policy: policy,
                ..Default::default()
            },
            None,
        )?;
        Ok(ArenaInput {
            host,
            grant,
            pid,
            record,
        })
    }

    pub(super) fn parent_input(
        &self,
        raw: &str,
    ) -> Result<WorkspaceRecord, BranchWorkspacePortError> {
        let id = WorkspaceRef::parse(raw)
            .map_err(|err| BranchWorkspacePortError::rejected(err.to_string()))?;
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .workspaces
            .get(&id)
            .cloned()
            .ok_or_else(|| {
                BranchWorkspacePortError::not_found("parent CoW workspace is not active")
            })
    }
}
