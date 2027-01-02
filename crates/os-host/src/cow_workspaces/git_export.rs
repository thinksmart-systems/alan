//! Materialize clean CoW workspace changes onto a fresh Git branch in the Host repository.
//!
//! Uses a temporary detached worktree so the Host repository's checked-out branch
//! and working tree are never modified or clobbered.

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, ensure};

use super::clone::is_git_repo_root;
use super::hash::sha256_hex;
use super::manifest::{ManifestEntry, TreeManifest, compute_diff_summary};
use super::types::{
    CowWorkspaceError, FileChangeKind, GitBranchExportReport, IntentProvenance, WorkspaceRef,
};
use super::{ManagerState, WorkspaceRecord};

/// RAII guard clearing `record.exporting` on early return or panic.
pub(super) struct ExportGuard {
    state: Arc<Mutex<ManagerState>>,
    workspace_ref: WorkspaceRef,
}

impl ExportGuard {
    pub(super) fn new(state: Arc<Mutex<ManagerState>>, workspace_ref: &WorkspaceRef) -> Self {
        Self {
            state,
            workspace_ref: workspace_ref.clone(),
        }
    }
}

impl Drop for ExportGuard {
    fn drop(&mut self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(record) = guard.workspaces.get_mut(&self.workspace_ref) {
            record.exporting = false;
        }
    }
}

fn git_cmd(repo: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.env("LC_ALL", "C").arg("-C").arg(repo);
    cmd
}

pub(crate) fn export_workspace_to_git_branch(
    record: &WorkspaceRecord,
    branch_name: &str,
    provenance: &IntentProvenance,
) -> std::result::Result<(GitBranchExportReport, TreeManifest), CowWorkspaceError> {
    let workspace_ref = &record.workspace_ref;
    let base = &record.base_manifest;
    let workspace_tree = &record.tree_path;
    let host_root = &record.host_root;
    let excludes = &record.excludes;
    if !record.source_is_git || !is_git_repo_root(host_root) {
        return Err(CowWorkspaceError::NotAGitRepository);
    }
    let Some(expected_base_oid) = record.source_git_head.as_deref() else {
        return Err(CowWorkspaceError::UnbornGitHead);
    };

    let branch_name = branch_name.trim();
    if branch_name.is_empty()
        || branch_name.starts_with('-')
        || branch_name == "@"
        || branch_name == "HEAD"
        || branch_name.starts_with("refs/")
    {
        return Err(CowWorkspaceError::InvalidInput(format!(
            "invalid Git branch name `{branch_name}`"
        )));
    }

    let ref_check = git_cmd(host_root)
        .args(["check-ref-format", "--branch", branch_name])
        .output()?;
    if !ref_check.status.success()
        || String::from_utf8_lossy(&ref_check.stdout).trim() != branch_name
    {
        return Err(CowWorkspaceError::InvalidInput(format!(
            "invalid Git branch name `{branch_name}`"
        )));
    }

    let exists = git_cmd(host_root)
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch_name}"),
        ])
        .status()?;
    if exists.success() {
        return Err(CowWorkspaceError::BranchAlreadyExists(
            branch_name.to_string(),
        ));
    }

    let head_check = git_cmd(host_root)
        .args(["rev-parse", "--verify", "HEAD"])
        .output()?;
    if !head_check.status.success() {
        return Err(CowWorkspaceError::UnbornGitHead);
    }
    let current_head = String::from_utf8_lossy(&head_check.stdout)
        .trim()
        .to_string();
    if current_head != expected_base_oid {
        return Err(CowWorkspaceError::BaseRevisionMismatch {
            expected: expected_base_oid.to_string(),
            actual: current_head,
        });
    }

    let workspace_now = TreeManifest::scan(workspace_tree, excludes)?;
    let diff_summary = compute_diff_summary(base, &workspace_now);
    if diff_summary.is_empty() {
        return Err(CowWorkspaceError::NoChangesToExport);
    }

    let temp_parent = tempfile::tempdir()?;
    let temp_wt = temp_parent.path().join("branch-export");
    let add_out = git_cmd(host_root)
        .args(["worktree", "add", "--detach"])
        .arg(&temp_wt)
        .arg(expected_base_oid)
        .output()?;
    if !add_out.status.success() {
        drop(temp_parent);
        let _ = git_cmd(host_root).args(["worktree", "prune"]).output();
        return Err(CowWorkspaceError::Other(anyhow::anyhow!(
            "git worktree add failed with status {}",
            add_out.status
        )));
    }

    let result = apply_commit_and_branch(
        &temp_wt,
        host_root,
        workspace_tree,
        &workspace_now,
        &diff_summary,
        branch_name,
        provenance,
    );

    let _ = git_cmd(host_root)
        .args(["worktree", "remove", "--force"])
        .arg(&temp_wt)
        .output();
    drop(temp_parent);
    let _ = git_cmd(host_root).args(["worktree", "prune"]).output();

    let (commit_oid, staged_paths) = result?;
    let mut exported_manifest = base.clone();
    for rel in &staged_paths {
        if let Some(entry) = workspace_now.entries.get(rel) {
            exported_manifest.entries.insert(rel.clone(), entry.clone());
        } else {
            exported_manifest.entries.remove(rel);
        }
    }
    let committed_diff = compute_diff_summary(base, &exported_manifest);
    Ok((
        GitBranchExportReport {
            workspace_ref: workspace_ref.clone(),
            branch_name: branch_name.to_string(),
            commit_oid,
            diff_summary: committed_diff,
            provenance: provenance.clone(),
        },
        exported_manifest,
    ))
}

fn apply_commit_and_branch(
    temp_wt: &Path,
    host_root: &Path,
    workspace_tree: &Path,
    workspace_now: &TreeManifest,
    diff_summary: &super::types::DiffSummary,
    branch_name: &str,
    provenance: &IntentProvenance,
) -> std::result::Result<(String, BTreeSet<String>), CowWorkspaceError> {
    // Apply deletions first (and prune emptied parent dirs) so directory-to-file
    // replacements (`a/b` deleted, `a` added) never collide with `EISDIR`.
    for changed in &diff_summary.changed_paths {
        if changed.kind != FileChangeKind::Deleted {
            continue;
        }
        let dst = temp_wt.join(&changed.path);
        if dst.symlink_metadata().is_ok() {
            fs::remove_file(&dst)?;
            let mut cur = dst.parent();
            while let Some(dir) = cur {
                if dir == temp_wt {
                    break;
                }
                if fs::remove_dir(dir).is_err() {
                    break;
                }
                cur = dir.parent();
            }
        }
    }
    for changed in &diff_summary.changed_paths {
        if matches!(
            changed.kind,
            FileChangeKind::Added | FileChangeKind::Modified
        ) {
            let rel = &changed.path;
            let dst = temp_wt.join(rel);
            let entry = workspace_now
                .entries
                .get(rel)
                .context("missing changed workspace entry")?;
            copy_entry_into_worktree(workspace_tree, rel, entry, &dst)?;
        }
    }

    let stage_out = git_cmd(temp_wt).args(["add", "-A"]).output()?;
    if !stage_out.status.success() {
        return Err(CowWorkspaceError::Other(anyhow::anyhow!(
            "git add failed with status {}",
            stage_out.status
        )));
    }
    // Use plumbing `diff-index` (never runs rename detection and ignores user
    // porcelain `diff.*` config) so renamed source paths stay in `staged_paths`.
    let cached_out = git_cmd(temp_wt)
        .args(["diff-index", "--cached", "--name-only", "-z", "HEAD"])
        .output()?;
    if !cached_out.status.success() {
        return Err(CowWorkspaceError::Other(anyhow::anyhow!(
            "git diff-index --cached failed with status {}",
            cached_out.status
        )));
    }
    let staged_paths: BTreeSet<String> = cached_out
        .stdout
        .split(|&b| b == 0)
        .filter(|slice| !slice.is_empty())
        .map(|slice| String::from_utf8_lossy(slice).into_owned())
        .collect();
    if staged_paths.is_empty() {
        return Err(CowWorkspaceError::NoChangesToExport);
    }

    let commit_msg = format!(
        "{}\n\nAlan-Workstream: {}\nAlan-Rollout: {}\n",
        provenance.why, provenance.workstream, provenance.rollout_ref
    );

    let mut commit_cmd = git_cmd(temp_wt);
    if !git_config_present(host_root, "user.name") {
        commit_cmd.env("GIT_AUTHOR_NAME", "Alan");
        commit_cmd.env("GIT_COMMITTER_NAME", "Alan");
    }
    if !git_config_present(host_root, "user.email") {
        commit_cmd.env("GIT_AUTHOR_EMAIL", "alan@local");
        commit_cmd.env("GIT_COMMITTER_EMAIL", "alan@local");
    }
    let commit_out = commit_cmd.args(["commit", "-m", &commit_msg]).output()?;
    if !commit_out.status.success() {
        return Err(CowWorkspaceError::Other(anyhow::anyhow!(
            "git commit failed with status {}",
            commit_out.status
        )));
    }

    let oid_out = git_cmd(temp_wt).args(["rev-parse", "HEAD"]).output()?;
    if !oid_out.status.success() {
        return Err(CowWorkspaceError::Other(anyhow::anyhow!(
            "git rev-parse HEAD failed with status {}",
            oid_out.status
        )));
    }
    let commit_oid = String::from_utf8_lossy(&oid_out.stdout).trim().to_string();

    // Create the branch ref atomically only when it does not already exist (empty oldvalue "").
    let full_ref = format!("refs/heads/{branch_name}");
    let ref_out = git_cmd(host_root)
        .args(["update-ref", &full_ref, &commit_oid, ""])
        .output()?;
    if !ref_out.status.success() {
        let already_exists = git_cmd(host_root)
            .args(["show-ref", "--verify", "--quiet", &full_ref])
            .status()
            .is_ok_and(|s| s.success());
        if already_exists {
            return Err(CowWorkspaceError::BranchAlreadyExists(
                branch_name.to_string(),
            ));
        }
        return Err(CowWorkspaceError::Other(anyhow::anyhow!(
            "git update-ref failed with status {}",
            ref_out.status
        )));
    }

    Ok((commit_oid, staged_paths))
}

fn copy_entry_into_worktree(
    workspace_tree: &Path,
    rel: &str,
    entry: &ManifestEntry,
    dst: &Path,
) -> Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    match entry {
        ManifestEntry::File {
            mode, sha256, size, ..
        } => {
            let bytes = fs::read(workspace_tree.join(rel))?;
            ensure!(
                bytes.len() as u64 == *size && sha256_hex(&bytes) == *sha256,
                "workspace file changed during Git branch export"
            );
            if let Ok(meta) = fs::symlink_metadata(dst)
                && meta.file_type().is_symlink()
            {
                fs::remove_file(dst)?;
            }
            let mut file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(dst)?;
            file.write_all(&bytes)?;
            file.flush()?;
            fs::set_permissions(dst, fs::Permissions::from_mode(*mode))?;
        }
        ManifestEntry::Symlink { target } => {
            let actual = fs::read_link(workspace_tree.join(rel))?;
            ensure!(
                actual == *target,
                "workspace symlink changed during Git branch export"
            );
            if fs::symlink_metadata(dst).is_ok() {
                fs::remove_file(dst)?;
            }
            std::os::unix::fs::symlink(target, dst)?;
        }
    }
    Ok(())
}

fn git_config_present(repo: &Path, key: &str) -> bool {
    git_cmd(repo)
        .args(["config", "--get", key])
        .output()
        .is_ok_and(|out| out.status.success() && !out.stdout.is_empty())
}
