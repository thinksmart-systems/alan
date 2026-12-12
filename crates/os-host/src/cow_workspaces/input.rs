//! Private, short-lived inputs. A comparison never projects its source tree.
use std::path::PathBuf;

use alan_branchfs::BranchWorkspacePortError;
use alan_kernel::Pid;
use anyhow::{Result, ensure};

use super::{CloneFallbackPolicy, CowWorkspaceManager, WorkspaceRecord, WorkspaceRef, clone};

#[derive(Debug)]
pub(super) struct ArenaInput {
    pub host: PathBuf,
    pub grant: String,
    pub pid: Pid,
    pub git_head: Option<String>,
    dir: tempfile::TempDir,
}

impl ArenaInput {
    pub fn tree(&self) -> PathBuf {
        self.dir.path().join("tree")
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
        let instance = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .instance_dir
            .clone();
        let dir = tempfile::Builder::new()
            .prefix("arena-")
            .tempdir_in(instance)?;
        ensure!(
            host.symlink_metadata()?.is_dir()
                && !dir.path().canonicalize()?.starts_with(host.canonicalize()?),
            "invalid arena source"
        );
        let input = ArenaInput {
            git_head: clone::git_head(&host)?,
            host,
            grant,
            pid,
            dir,
        };
        clone::freeze(&input.host, &input.tree(), policy)?;
        Ok(input)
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
