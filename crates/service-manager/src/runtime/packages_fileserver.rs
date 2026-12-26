//! Confined Host mount and environment wiring for explicit Quartermaster
//! `fileserver` directory grants and default `desktop-fileserver` discovery dirs.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use alan_agent_engine::tools::{ReifiedMountAccess, SandboxHostMount};
use anyhow::{Context, Result, ensure};

use crate::{FileserverGrantDir, FileserverMountAccess, validate_fileserver_grant_dir};

/// Whether a confined fileserver `SandboxHostMount` namespace path should be
/// re-allowed for reads inside macOS Seatbelt / Linux Landlock while keeping
/// surrounding `~/Library` and `Alan/Host Store` denied.
pub(crate) fn is_staged_fileserver_mount(namespace_path: &Path) -> bool {
    namespace_path.to_str().is_some_and(|ns| {
        matches!(
            ns,
            "/lib/pkg" | "/host/browser-profile" | "/host/browser-downloads"
        ) || ns.starts_with("/host/grant-dir-")
            || ns.starts_with("/host/desktop-nsh-")
    })
}

/// Validate every explicit user-approved `--grant-dir` fail-closed at launch time,
/// attach each canonical directory as a confined [`SandboxHostMount`], and expose
/// `ALAN_FILESERVER_DATA_DIR` + `ALAN_FILESERVER_GRANT_DIRS_JSON` to the subprocess.
pub(super) fn apply_explicit_fileserver_grant_dirs(
    grant_dirs: &[FileserverGrantDir],
    host_mounts: &mut Vec<SandboxHostMount>,
    runtime_env: &mut BTreeMap<String, String>,
) -> Result<()> {
    apply_explicit_fileserver_grant_dirs_with(
        grant_dirs,
        host_mounts,
        runtime_env,
        validate_fileserver_grant_dir,
    )
}

pub(super) fn apply_explicit_fileserver_grant_dirs_with(
    grant_dirs: &[FileserverGrantDir],
    host_mounts: &mut Vec<SandboxHostMount>,
    runtime_env: &mut BTreeMap<String, String>,
    validator: impl Fn(&Path) -> Result<PathBuf>,
) -> Result<()> {
    if grant_dirs.is_empty() {
        return Ok(());
    }
    let mut resolved: Vec<(PathBuf, FileserverMountAccess)> = Vec::with_capacity(grant_dirs.len());
    for grant_dir in grant_dirs {
        let canonical = validator(&grant_dir.path)?;
        if let Some((_, existing_access)) = resolved.iter().find(|(path, _)| path == &canonical) {
            ensure!(
                *existing_access == grant_dir.access,
                "conflicting access modes for fileserver grant directory `{}`",
                canonical.display()
            );
            continue;
        }
        resolved.push((canonical, grant_dir.access));
    }

    for (idx, (canonical, access)) in resolved.iter().enumerate() {
        let mount_access = match access {
            FileserverMountAccess::ReadOnly => ReifiedMountAccess::ReadOnly,
            FileserverMountAccess::ReadWrite => ReifiedMountAccess::ReadWrite,
        };
        if let Some(existing) = host_mounts
            .iter_mut()
            .find(|mount| mount.host_path == *canonical)
        {
            if mount_access == ReifiedMountAccess::ReadWrite {
                existing.access = ReifiedMountAccess::ReadWrite;
            }
        } else {
            host_mounts.push(SandboxHostMount {
                namespace_path: PathBuf::from(format!("/host/grant-dir-{idx}")),
                host_path: canonical.clone(),
                access: mount_access,
            });
        }
    }

    if let Some((first_dir, _)) = resolved.first() {
        runtime_env.insert(
            "ALAN_FILESERVER_DATA_DIR".to_string(),
            first_dir.display().to_string(),
        );
        let entries: Vec<serde_json::Value> = resolved
            .iter()
            .map(|(path, access)| {
                serde_json::json!({
                    "path": path.display().to_string(),
                    "access": access.as_short_str(),
                })
            })
            .collect();
        let encoded =
            serde_json::to_string(&entries).context("serialize ALAN_FILESERVER_GRANT_DIRS_JSON")?;
        runtime_env.insert("ALAN_FILESERVER_GRANT_DIRS_JSON".to_string(), encoded);
    }
    Ok(())
}

/// Mount read-only `nsh-agent/0.3` discovery dirs into `desktop-fileserver`'s confined grant.
///
/// Honors explicit `ALAN_DESKTOPFS_NSH_DISCOVERY_DIRS` when set (including empty string to
/// opt out); when unset, falls back to existing default ThinkSmart app discovery dirs
/// (never granting `~/Library` itself).
pub(super) fn configure_desktop_fileserver_discovery(
    env_override: Option<&OsStr>,
    defaults: impl FnOnce() -> Vec<PathBuf>,
    host_mounts: &mut Vec<SandboxHostMount>,
    runtime_env: &mut BTreeMap<String, String>,
    allow_local_unix_sockets: &mut bool,
) {
    let raw_dirs: Vec<PathBuf> = match env_override {
        Some(raw) => {
            let lossy = raw.to_string_lossy();
            if lossy.trim().is_empty() || lossy.contains(['\0', '\n', '\r']) {
                return;
            }
            std::env::split_paths(raw).collect()
        }
        None => defaults(),
    };

    let mut canonical_dirs = Vec::new();
    for (idx, raw) in raw_dirs.into_iter().enumerate() {
        if !raw.is_dir() {
            continue;
        }
        let canonical = std::fs::canonicalize(&raw).unwrap_or(raw);
        if !canonical.is_dir() || matches!(canonical.to_str(), Some("/" | "/bin" | "/usr/bin")) {
            continue;
        }
        if !host_mounts
            .iter()
            .any(|existing| existing.host_path == canonical)
        {
            host_mounts.push(SandboxHostMount {
                namespace_path: PathBuf::from(format!("/host/desktop-nsh-{idx}")),
                host_path: canonical.clone(),
                access: ReifiedMountAccess::ReadOnly,
            });
        }
        if !canonical_dirs.contains(&canonical) {
            canonical_dirs.push(canonical);
        }
    }

    if let Ok(joined) = std::env::join_paths(&canonical_dirs)
        && let Some(val) = joined.to_str()
        && !val.is_empty()
    {
        *allow_local_unix_sockets = true;
        runtime_env.insert(
            "ALAN_DESKTOPFS_NSH_DISCOVERY_DIRS".to_string(),
            val.to_string(),
        );
    }
}
