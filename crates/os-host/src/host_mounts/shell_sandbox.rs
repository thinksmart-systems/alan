use std::path::{Component, Path, PathBuf};

use alan_agent_engine::tools::{ReifiedMountAccess, Sandbox, SandboxHostMount, SandboxSpec};
use alan_service_manager::{HostMountAccess, PackageScriptProjection};
use anyhow::{Context, Result};

use super::NativeToolMount;

pub(super) fn longest_namespace_mount<'a>(
    mounts: &'a [NativeToolMount],
    path: &Path,
) -> Option<&'a NativeToolMount> {
    mounts
        .iter()
        .filter(|mount| path.starts_with(&mount.namespace_path))
        .max_by_key(|mount| mount.namespace_path.components().count())
}

pub(super) fn longest_host_mount<'a>(
    mounts: &'a [NativeToolMount],
    path: &Path,
) -> Option<&'a NativeToolMount> {
    mounts
        .iter()
        .filter(|mount| path.starts_with(&mount.host_path))
        .max_by_key(|mount| {
            (
                mount.host_path.components().count(),
                !mount.workstation_read_root,
            )
        })
}

pub(super) fn sandbox_host_mounts(mounts: &[NativeToolMount]) -> Vec<SandboxHostMount> {
    mounts
        .iter()
        .map(|mount| SandboxHostMount {
            namespace_path: mount.namespace_path.clone(),
            host_path: mount.host_path.clone(),
            access: match mount.access {
                HostMountAccess::ReadOnly => ReifiedMountAccess::ReadOnly,
                HostMountAccess::ReadWrite => ReifiedMountAccess::ReadWrite,
            },
        })
        .collect()
}

pub(super) fn sandbox_spec_for_mounts(
    mounts: &[NativeToolMount],
    extra_read_denylist: &[PathBuf],
) -> SandboxSpec {
    let mut spec = SandboxSpec::from_host_mounts(&sandbox_host_mounts(mounts));
    append_extra_read_denylist(&mut spec, mounts);
    append_extra_denylist_paths(&mut spec, extra_read_denylist);
    spec
}

pub(super) fn validate_native_tool_mounts(mounts: &[NativeToolMount]) -> Result<()> {
    for (index, left) in mounts.iter().enumerate() {
        for right in mounts.iter().skip(index + 1) {
            anyhow::ensure!(
                !(left.namespace_path.starts_with(&right.namespace_path)
                    || right.namespace_path.starts_with(&left.namespace_path)),
                "overlapping Host Mount projections are not supported: {} and {}",
                left.namespace_path.display(),
                right.namespace_path.display()
            );
            if left.access != right.access {
                let (ro, rw) = if left.access == HostMountAccess::ReadOnly {
                    (left, right)
                } else {
                    (right, left)
                };
                let allowed_under_workstation =
                    ro.workstation_read_root && rw.host_path.starts_with(&ro.host_path);
                anyhow::ensure!(
                    allowed_under_workstation
                        || !(left.host_path.starts_with(&right.host_path)
                            || right.host_path.starts_with(&left.host_path)),
                    "read-only and read-write Host Mount projections overlap native backing"
                );
            }
        }
    }
    Ok(())
}

fn append_extra_read_denylist(spec: &mut SandboxSpec, mounts: &[NativeToolMount]) {
    for mount in mounts {
        append_extra_denylist_paths(spec, &mount.extra_read_denylist);
    }
}

fn append_extra_denylist_paths(spec: &mut SandboxSpec, paths: &[PathBuf]) {
    for entry in paths {
        if !spec.read_denylist.iter().any(|existing| existing == entry) {
            spec.read_denylist.push(entry.clone());
        }
    }
}

/// Validate and convert active package `scripts/` projections into strictly read-only
/// `NativeToolMount` entries. Rejects path traversal, non-`/lib/pkg/.../scripts` targets,
/// retargeted backing directories, and symlink escapes outside each `scripts/` root.
pub(super) fn validate_package_script_projections(
    projections: &[PackageScriptProjection],
) -> Result<Vec<NativeToolMount>> {
    let mut validated = Vec::with_capacity(projections.len());
    for projection in projections {
        let ns = &projection.namespace_path;
        anyhow::ensure!(
            ns.is_absolute()
                && ns.starts_with("/lib/pkg")
                && ns.file_name().is_some_and(|name| name == "scripts")
                && ns
                    .components()
                    .all(|c| matches!(c, Component::RootDir | Component::Normal(_))),
            "invalid package scripts projection namespace path: {}",
            ns.display()
        );
        let expected = dunce::simplified(projection.host_path()).to_path_buf();
        let canonical = dunce::canonicalize(&expected).with_context(|| {
            format!(
                "package scripts directory at {} is unavailable",
                ns.display()
            )
        })?;
        anyhow::ensure!(
            canonical.is_dir(),
            "package scripts projection at {} is not a directory",
            ns.display()
        );
        anyhow::ensure!(
            canonical == expected,
            "package scripts directory at {} resolved outside its pinned backing root",
            ns.display()
        );
        ensure_no_escaping_symlinks(&canonical, ns)?;
        if !validated
            .iter()
            .any(|existing: &NativeToolMount| existing.host_path == canonical)
        {
            validated.push(NativeToolMount {
                namespace_path: ns.clone(),
                host_path: canonical,
                access: HostMountAccess::ReadOnly,
                staged_workspace: false,
                workstation_read_root: false,
                extra_read_denylist: Vec::new(),
            });
        }
    }
    Ok(validated)
}

fn ensure_no_escaping_symlinks(root: &Path, namespace_path: &Path) -> Result<()> {
    let mut visited = std::collections::HashSet::new();
    let mut active = std::collections::HashSet::new();
    let mut stack = vec![(root.to_path_buf(), false)];
    while let Some((dir, exiting)) = stack.pop() {
        if exiting {
            active.remove(&dir);
            visited.insert(dir);
            continue;
        }
        if visited.contains(&dir) {
            continue;
        }
        anyhow::ensure!(
            active.insert(dir.clone()),
            "cyclic symlink inside package scripts at {}",
            namespace_path.display()
        );
        stack.push((dir.clone(), true));
        for entry in std::fs::read_dir(&dir).with_context(|| {
            format!(
                "read projected package scripts directory {}",
                namespace_path.display()
            )
        })? {
            let entry = entry?;
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() {
                let target = dunce::canonicalize(&path).with_context(|| {
                    format!(
                        "symlink inside package scripts at {} cannot be resolved",
                        namespace_path.display()
                    )
                })?;
                anyhow::ensure!(
                    target.starts_with(root),
                    "symlink inside package scripts at {} escapes package root",
                    namespace_path.display()
                );
                if target.is_dir() {
                    anyhow::ensure!(
                        !active.contains(&target),
                        "cyclic symlink inside package scripts at {}",
                        namespace_path.display()
                    );
                    if !visited.contains(&target) {
                        stack.push((target, false));
                    }
                }
            } else if meta.is_dir() {
                let canonical_child = dunce::canonicalize(&path)?;
                if !visited.contains(&canonical_child) {
                    stack.push((canonical_child, false));
                }
            }
        }
    }
    Ok(())
}

/// Build a shell sandbox confined to `selected` (plus read-only sibling grants and active
/// package `scripts/` directories) while excluding every other `ReadWrite` Host Mount backing root.
pub(super) fn build_shell_sandbox_for_mount(
    mounts: &[NativeToolMount],
    package_scripts: &[NativeToolMount],
    extra_read_denylist: &[PathBuf],
    selected: &NativeToolMount,
) -> Sandbox {
    let sandbox_mounts = sandbox_host_mounts(mounts);
    // Keep the cwd grant first for command/runtime inspection. Omit the broad
    // `workstation_read_root` (`$HOME` / `/mnt/workstation`) from sibling
    // shell mounts when `selected` is a narrower project mount; Personal Root
    // still reads `/mnt/workstation` through `HostDirFs` without expanding
    // every project `bash` sandbox to `$HOME`.
    let mut shell_mounts: Vec<_> = sandbox_mounts
        .iter()
        .filter(|mount| mount.namespace_path == selected.namespace_path)
        .cloned()
        .collect();
    shell_mounts.extend(
        mounts
            .iter()
            .zip(sandbox_mounts.iter())
            .filter(|(native, mount)| {
                mount.access == ReifiedMountAccess::ReadOnly
                    && mount.namespace_path != selected.namespace_path
                    && !native.workstation_read_root
            })
            .map(|(_, mount)| mount.clone()),
    );
    let mut package_script_roots = Vec::with_capacity(package_scripts.len());
    for script_mount in package_scripts {
        if !shell_mounts
            .iter()
            .any(|existing| existing.host_path == script_mount.host_path)
        {
            shell_mounts.push(SandboxHostMount {
                namespace_path: script_mount.namespace_path.clone(),
                host_path: script_mount.host_path.clone(),
                access: ReifiedMountAccess::ReadOnly,
            });
        }
        package_script_roots.push(script_mount.host_path.clone());
    }
    let excluded_roots = mounts
        .iter()
        .filter(|mount| {
            mount.access == HostMountAccess::ReadWrite
                && !mount.host_path.starts_with(&selected.host_path)
        })
        .map(|mount| mount.host_path.clone())
        .collect();
    let staged_workspace_roots = mounts
        .iter()
        .filter(|mount| {
            mount.staged_workspace
                && (mount.namespace_path == selected.namespace_path
                    || mount.access == HostMountAccess::ReadOnly)
        })
        .map(|mount| mount.host_path.clone())
        .collect();
    let mut spec = SandboxSpec::from_host_mounts(&shell_mounts);
    append_extra_read_denylist(&mut spec, mounts);
    append_extra_denylist_paths(&mut spec, extra_read_denylist);
    Sandbox::from_spec(spec)
        .with_excluded_host_roots(excluded_roots)
        .with_package_script_roots(package_script_roots)
        .with_staged_workspace_roots(staged_workspace_roots)
}

pub(super) fn check_cwd_policy(sandbox: &Sandbox, path: &Path) -> Result<()> {
    sandbox
        .validate_cwd_policy(path)
        .map_err(|_| anyhow::anyhow!("directory is unavailable under the active Host Mount policy"))
}

pub(super) fn build_adapter_sandboxes(
    mounts: &[NativeToolMount],
    package_scripts: &[NativeToolMount],
    extra_read_denylist: &[PathBuf],
    requested_namespace_cwd: &Path,
) -> Result<(Option<PathBuf>, Option<Sandbox>, Option<Sandbox>)> {
    let at_namespace_root = requested_namespace_cwd == Path::new("/");
    if mounts.is_empty() && at_namespace_root {
        return Ok((None, None, None));
    }
    let selected = if at_namespace_root {
        mounts
            .iter()
            .find(|mount| mount.access == HostMountAccess::ReadWrite)
            .or_else(|| mounts.first())
    } else {
        longest_namespace_mount(mounts, requested_namespace_cwd)
    }
    .context("Tool cwd is outside live Host Mount authority; choose an explicit directory")?;
    let cwd = requested_namespace_cwd
        .strip_prefix(&selected.namespace_path)
        .ok()
        .map(|suffix| selected.host_path.join(suffix));
    let sandbox_spec = sandbox_spec_for_mounts(mounts, extra_read_denylist);
    let staged_workspace_roots = mounts
        .iter()
        .filter(|mount| mount.staged_workspace)
        .map(|mount| mount.host_path.clone())
        .collect::<Vec<_>>();
    let sandbox =
        Sandbox::from_spec(sandbox_spec).with_staged_workspace_roots(staged_workspace_roots);
    if let Some(path) = cwd.as_deref() {
        check_cwd_policy(&sandbox, path)?;
    }
    let shell_sandbox =
        build_shell_sandbox_for_mount(mounts, package_scripts, extra_read_denylist, selected);
    Ok((cwd, Some(sandbox), Some(shell_sandbox)))
}

pub(super) fn resolve_shell_execution_for_directory(
    mounts: &[NativeToolMount],
    package_scripts: &[NativeToolMount],
    extra_read_denylist: &[PathBuf],
    resolved_namespace_dir: &Path,
) -> Result<(PathBuf, Sandbox)> {
    anyhow::ensure!(
        resolved_namespace_dir != Path::new("/"),
        "Process cwd `/` is outside delegated Host Mounts (available mounts: {})",
        format_available_mounts(mounts)
    );
    let selected = longest_namespace_mount(mounts, resolved_namespace_dir).with_context(|| {
        format!(
            "directory {} is outside delegated Host Mounts (available mounts: {})",
            resolved_namespace_dir.display(),
            format_available_mounts(mounts)
        )
    })?;
    let suffix = resolved_namespace_dir
        .strip_prefix(&selected.namespace_path)
        .context("selected Host Mount is a namespace prefix")?;
    let host_dir = selected.host_path.join(suffix);
    anyhow::ensure!(
        host_dir.is_dir(),
        "{} is not a directory",
        resolved_namespace_dir.display()
    );
    Ok((
        host_dir,
        build_shell_sandbox_for_mount(mounts, package_scripts, extra_read_denylist, selected),
    ))
}

pub(super) fn normalize_tool_namespace_path(path: PathBuf) -> Result<PathBuf> {
    anyhow::ensure!(path.is_absolute(), "Tool namespace path must be absolute");
    let mut normalized = PathBuf::from("/");
    for component in path.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(part) => normalized.push(part),
            Component::ParentDir => {
                anyhow::ensure!(normalized.pop(), "Tool namespace path escapes root");
            }
            Component::Prefix(_) => anyhow::bail!("Tool namespace path contains a Host prefix"),
        }
    }
    Ok(normalized)
}

pub(super) fn format_available_mounts(mounts: &[NativeToolMount]) -> String {
    if mounts.is_empty() {
        return "none".to_string();
    }
    mounts
        .iter()
        .map(|mount| mount.namespace_path.display().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}
