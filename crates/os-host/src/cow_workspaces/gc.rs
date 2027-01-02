//! Startup dead-PID orphan garbage collection and instance metadata locks.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::clone::remove_cloned_tree;
use super::journal;
use super::types::{GcReport, WorkspaceBacking, WorkspaceRef};
use crate::paths::SystemStorePaths;

const INSTANCE_META_FILE: &str = "instance.json";
pub(crate) const WORKSPACE_META_FILE: &str = "metadata.json";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct InstanceMetadata {
    pub(crate) instance_id: String,
    pub(crate) pid: u32,
    pub(crate) created_at_ms: u128,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct WorkspaceMetadata {
    pub(crate) workspace_ref: String,
    pub(crate) backing_kind: WorkspaceBacking,
    pub(crate) host_root: PathBuf,
    pub(crate) tree_path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) sibling_root: Option<PathBuf>,
    pub(crate) source_is_git: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) source_git_head: Option<String>,
    #[serde(default)]
    pub(crate) source_was_dirty: bool,
    pub(crate) created_at_ms: u128,
    pub(crate) applied_to_host: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) projected_grant_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) projected_namespace_path: Option<String>,
    #[serde(default)]
    pub(crate) excludes: Vec<String>,
}

pub(crate) fn write_instance_metadata(instance_dir: &Path, instance_id: &str) -> Result<()> {
    fs::create_dir_all(instance_dir).context("create instance workspace dir")?;
    let meta_path = instance_dir.join(INSTANCE_META_FILE);
    let meta = InstanceMetadata {
        instance_id: instance_id.to_string(),
        pid: std::process::id(),
        created_at_ms: now_ms(),
    };
    let encoded = serde_json::to_vec_pretty(&meta).context("serialize instance metadata")?;
    let tmp_path = instance_dir.join(format!(".{INSTANCE_META_FILE}.tmp-{}", std::process::id()));
    fs::write(&tmp_path, encoded)?;
    fs::rename(&tmp_path, &meta_path)?;
    Ok(())
}

pub(crate) fn write_workspace_metadata(
    workspace_dir: &Path,
    meta: &WorkspaceMetadata,
) -> Result<()> {
    let meta_path = workspace_dir.join(WORKSPACE_META_FILE);
    let encoded = serde_json::to_vec_pretty(meta).context("serialize workspace metadata")?;
    let tmp_path = workspace_dir.join(format!(".{WORKSPACE_META_FILE}.tmp-{}", std::process::id()));
    fs::write(&tmp_path, encoded)?;
    fs::rename(&tmp_path, &meta_path)?;
    Ok(())
}

/// Sweep crashed-instance directories under `workspaces_root` whose PIDs are no longer alive.
pub(crate) fn gc_orphaned_instances(
    workspaces_root: &Path,
    current_instance_id: &str,
    system_store: &SystemStorePaths,
) -> Result<GcReport> {
    let mut report = GcReport::default();
    if !workspaces_root.exists() {
        return Ok(report);
    }

    for entry in fs::read_dir(workspaces_root)
        .with_context(|| format!("read workspaces root {}", workspaces_root.display()))?
    {
        let entry = entry?;
        let instance_dir = entry.path();
        if !instance_dir.is_dir() {
            continue;
        }
        let Some(name) = instance_dir.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name == current_instance_id {
            continue;
        }

        let meta_path = instance_dir.join(INSTANCE_META_FILE);
        let Ok(raw) = fs::read(&meta_path) else {
            // Do not blindly wipe unknown directories that lack an instance lock file.
            continue;
        };
        let Ok(meta) = serde_json::from_slice::<InstanceMetadata>(&raw) else {
            continue;
        };

        if is_pid_alive(meta.pid) {
            report.skipped_live_instances.push(meta.instance_id);
            continue;
        }

        // A dead PID does not imply a failed delivery or uncertain state can be discarded.
        let mut retained = false;
        let mut swept_count = 0usize;
        for ws_entry in fs::read_dir(&instance_dir)? {
            let ws_dir = ws_entry?.path();
            if !ws_dir.is_dir() {
                continue;
            }
            if ws_dir.join(super::evidence::PENDING).try_exists()? {
                retained = true;
                report.retained_unsafe_workspaces += 1;
                continue;
            }
            let ws_meta_path = ws_dir.join(WORKSPACE_META_FILE);
            let parsed_meta = match fs::read(&ws_meta_path) {
                Err(err) if err.kind() == ErrorKind::NotFound => None,
                Err(_) => {
                    // Present or unreadable metadata -> fail closed and retain.
                    retained = true;
                    report.retained_unsafe_workspaces += 1;
                    continue;
                }
                Ok(raw) => match serde_json::from_slice::<WorkspaceMetadata>(&raw) {
                    Ok(ws_meta) => Some(ws_meta),
                    Err(_) => {
                        // Corrupt metadata.json -> fail closed and retain uncertain workspace.
                        retained = true;
                        report.retained_unsafe_workspaces += 1;
                        continue;
                    }
                },
            };
            if let Some(ws_meta) = parsed_meta.as_ref()
                && should_retain_orphan_workspace(&ws_dir, ws_meta, system_store)
            {
                retained = true;
                report.retained_unsafe_workspaces += 1;
                continue;
            }
            if let Some(ws_meta) = parsed_meta.as_ref()
                && remove_cloned_tree(
                    &ws_meta.host_root,
                    &ws_meta.tree_path,
                    ws_meta.backing_kind,
                    ws_meta.sibling_root.as_deref(),
                )
                .is_err()
            {
                retained = true;
                report.retained_unsafe_workspaces += 1;
                continue;
            }
            fs::remove_dir_all(&ws_dir)?;
            swept_count += 1;
        }
        report.swept_workspaces += swept_count;

        if retained {
            continue;
        }
        fs::remove_dir_all(&instance_dir).with_context(|| {
            format!(
                "remove orphaned workspace instance dir {}",
                instance_dir.display()
            )
        })?;
        report.swept_instances.push(meta.instance_id);
    }

    report.swept_instances.sort();
    report.skipped_live_instances.sort();
    Ok(report)
}

#[allow(unsafe_code, reason = "POSIX kill(pid, 0) liveness probe")]
pub(crate) fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let Ok(pid_t) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: `kill(pid, 0)` performs existence/permission check without sending a signal.
    let rc = unsafe { libc::kill(pid_t, 0) };
    if rc == 0 {
        return true;
    }
    matches!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM)
    )
}

pub(crate) fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

fn should_retain_orphan_workspace(
    ws_dir: &Path,
    ws_meta: &WorkspaceMetadata,
    system_store: &SystemStorePaths,
) -> bool {
    let Ok(ws_ref) = WorkspaceRef::parse(&ws_meta.workspace_ref) else {
        return true;
    };
    // Never delete a workspace with an unapplied or unreadable sync journal.
    match journal::path(system_store, &ws_ref).and_then(|jpath| journal::read(&jpath)) {
        Ok(Some(intent)) if !intent.applied => return true,
        Err(_) => return true,
        Ok(_) => {}
    }

    // Fail closed if the authoritative baseline/delivered manifest is missing or corrupt.
    let reference_file = if ws_meta.applied_to_host {
        super::DELIVERED_MANIFEST_FILE
    } else {
        super::BASE_MANIFEST_FILE
    };
    let manifest_path = ws_dir.join(reference_file);
    let Ok(raw_manifest) = fs::read(&manifest_path) else {
        return true;
    };
    let Ok(reference_manifest) =
        serde_json::from_slice::<super::manifest::TreeManifest>(&raw_manifest)
    else {
        return true;
    };
    match fs::symlink_metadata(&ws_meta.tree_path) {
        Ok(meta) if meta.is_dir() => {}
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return ws_meta.sibling_root.is_some()
                || ws_meta.backing_kind == WorkspaceBacking::SiblingVolumeCow;
        }
        Ok(_) | Err(_) => return true,
    }
    match super::manifest::TreeManifest::scan(&ws_meta.tree_path, &ws_meta.excludes) {
        Ok(current) => {
            !super::manifest::compute_diff_summary(&reference_manifest, &current).is_empty()
        }
        Err(_) => true,
    }
}
