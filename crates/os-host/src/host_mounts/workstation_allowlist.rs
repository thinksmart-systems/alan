//! Allowlist validation, normalization, coverage checks, and per-subtree OS Sandbox projection
//! for multi-root `/mnt/workstation` mounts.
//!
//! When `WorkstationReadRootConfig::allowed_subpaths` is non-empty, raw `$HOME` is NEVER
//! projected into `NativeToolMount` or `SandboxHostMount`; only existing validated allowlisted
//! subdirectories (e.g. `/mnt/workstation/Projects -> $HOME/Projects`) become read-only sandbox
//! roots while `HostDirFs` enforces the exact same allowlist across `aP` operations.

use std::path::{Component, Path, PathBuf};

use alan_agent_engine::tools::{ReifiedMountAccess, SandboxHostMount};
use alan_hostfs::component_matches;
use alan_service_manager::{HostMountAccess, HostMountToolProjection};
use anyhow::{Context, Result, ensure};

use super::secret_guard::ensure_host_path_not_layer1_excluded;
use super::{NativeHostMountExport, NativeToolMount, canonical_host_path};

/// Validate, check Layer 1 / symlink confinement, deduplicate, and collapse redundant descendants
/// for configured `WorkstationReadRootConfig::allowed_subpaths`.
pub(super) fn validate_and_normalize_allowed_subpaths(
    configured: &[PathBuf],
    canonical_root: &Path,
    denylist: &[PathBuf],
) -> Result<Vec<Vec<String>>> {
    let mut validated: Vec<Vec<String>> = Vec::with_capacity(configured.len());
    for entry in configured {
        let segments = parse_allowed_subpath(entry)?;
        validate_allowed_subpath_target(entry, &segments, canonical_root, denylist)?;
        if !validated
            .iter()
            .any(|existing| segments_eq(existing, &segments))
        {
            validated.push(segments);
        }
    }

    // Collapse redundant descendants (e.g. `["Projects", "Projects/sub"]` -> `["Projects"]`)
    // AFTER every configured entry has passed syntax, symlink, and Layer 1 validation so a
    // forbidden descendant still fails closed and expanded `NativeToolMount`s stay non-overlapping.
    let mut collapsed = Vec::with_capacity(validated.len());
    for candidate in &validated {
        let covered_by_shorter = validated
            .iter()
            .any(|other| other.len() < candidate.len() && segments_starts_with(candidate, other));
        if !covered_by_shorter {
            collapsed.push(candidate.clone());
        }
    }
    Ok(collapsed)
}

/// Return `true` when `rel` is covered by (equal to or descending from) at least one allowlisted
/// subpath, or when `allowed_subpaths` is empty.
///
/// Unlike `HostDirPolicy` traversal (which permits strict ancestor prefixes for `walk`/`readdir`),
/// JIT Read-Only Lease derivation MUST require full coverage so deriving a strict ancestor can
/// never expose non-allowlisted siblings.
pub(super) fn is_rel_covered_by_allowlist(
    allowed_subpaths: &[Vec<String>],
    rel: &[String],
) -> bool {
    if allowed_subpaths.is_empty() {
        return true;
    }
    allowed_subpaths
        .iter()
        .any(|allowed| !allowed.is_empty() && segments_starts_with(rel, allowed))
}

/// Expand all active `HostMountToolProjection`s into native Tool mounts and deduplicated extra
/// Layer 1 read-denylist paths.
///
/// Allowlisted Workstation Read Root exports expand into one read-only `NativeToolMount` per
/// existing validated allowlisted subtree (skipping not-yet-created subdirectories without
/// failing) and NEVER project raw `$HOME`.
pub(super) fn collect_native_tool_mounts(
    projections: &[HostMountToolProjection],
) -> Result<(Vec<NativeToolMount>, Vec<PathBuf>)> {
    let mut mounts = Vec::with_capacity(projections.len());
    let mut extra_read_denylist = Vec::new();
    for projection in projections {
        expand_projection_into_tool_mounts(projection, &mut mounts, &mut extra_read_denylist)?;
    }
    Ok((mounts, extra_read_denylist))
}

/// Expand one `NativeHostMountExport` projection into `SandboxHostMount` entries and its
/// extra Layer 1 read-denylist paths for callers (such as `WorkstationHostMountExportAdapter`)
/// that combine native projections into a unified sandbox without ever exposing raw `$HOME` for
/// an allowlisted Workstation Read Root or dropping workstation exclusions when all allowlisted
/// subdirectories are missing.
///
/// Returns `Ok(None)` when `projection` is not backed by `NativeHostMountExport`.
pub(crate) fn native_export_sandbox_mounts(
    projection: &HostMountToolProjection,
) -> Result<Option<(Vec<SandboxHostMount>, Vec<PathBuf>)>> {
    if projection
        .export()
        .as_any()
        .downcast_ref::<NativeHostMountExport>()
        .is_none()
    {
        return Ok(None);
    }
    let mut mounts = Vec::new();
    let mut extra_read_denylist = Vec::new();
    expand_projection_into_tool_mounts(projection, &mut mounts, &mut extra_read_denylist)?;
    let sandbox_mounts = mounts
        .into_iter()
        .map(|mount| SandboxHostMount {
            namespace_path: mount.namespace_path,
            host_path: mount.host_path,
            access: match mount.access {
                HostMountAccess::ReadOnly => ReifiedMountAccess::ReadOnly,
                HostMountAccess::ReadWrite => ReifiedMountAccess::ReadWrite,
            },
        })
        .collect();
    Ok(Some((sandbox_mounts, extra_read_denylist)))
}

fn expand_projection_into_tool_mounts(
    projection: &HostMountToolProjection,
    mounts: &mut Vec<NativeToolMount>,
    extra_read_denylist: &mut Vec<PathBuf>,
) -> Result<()> {
    let export = projection
        .export()
        .as_any()
        .downcast_ref::<NativeHostMountExport>()
        .context("Host Mount export was not produced by the native Host adapter")?;
    ensure!(
        export.maximum_access == HostMountAccess::ReadWrite
            || projection.access == HostMountAccess::ReadOnly,
        "Host Mount Tool authority cannot amplify export access"
    );
    // Sandbox construction must not move authority to a retargeted root.
    ensure!(
        export.root_is_current(),
        "Host Mount backing changed or is unavailable at {}",
        projection.namespace_path.display()
    );
    for entry in &export.extra_read_denylist {
        if !extra_read_denylist.iter().any(|existing| existing == entry) {
            extra_read_denylist.push(entry.clone());
        }
    }

    if export.workstation_allowed_subpaths.is_empty() {
        mounts.push(NativeToolMount {
            commands: export.commands.clone(),
            namespace_path: projection.namespace_path.clone(),
            host_path: export.host_path.clone(),
            access: projection.access,
            staged_workspace: export.staged_workspace,
            workstation_read_root: export.workstation_read_root,
            extra_read_denylist: export.extra_read_denylist.clone(),
        });
        return Ok(());
    }

    for segments in &export.workstation_allowed_subpaths {
        let Some(canonical_sub) = resolve_live_allowlisted_subtree(
            &export.host_path,
            segments,
            &export.extra_read_denylist,
        )?
        else {
            // Missing allowlisted subdirectory (e.g. `~/Notes` not yet created): skip in
            // native Tool mounts while `HostDirFs` keeps enforcing the allowlist policy.
            continue;
        };
        let canonical_rel = canonical_sub
            .strip_prefix(&export.host_path)
            .context("live Workstation allowlisted subtree resolved outside Read Root")?;
        let namespace_path = projection.namespace_path.join(canonical_rel);
        if mounts
            .iter()
            .any(|existing| existing.namespace_path == namespace_path)
        {
            continue;
        }
        mounts.push(NativeToolMount {
            commands: export.commands.clone(),
            namespace_path,
            host_path: canonical_sub,
            access: HostMountAccess::ReadOnly,
            staged_workspace: false,
            workstation_read_root: true,
            extra_read_denylist: export.extra_read_denylist.clone(),
        });
    }
    Ok(())
}

fn parse_allowed_subpath(entry: &Path) -> Result<Vec<String>> {
    ensure!(
        !entry.as_os_str().is_empty(),
        "Workstation allowed_subpaths entry must not be empty"
    );
    let raw = entry.to_str().with_context(|| {
        format!(
            "Workstation allowed_subpaths entry must be valid UTF-8: {}",
            entry.display()
        )
    })?;
    ensure!(
        !raw.starts_with('/')
            && !entry.is_absolute()
            && raw != "~"
            && !raw.starts_with("~/")
            && !raw.contains(['\0', '\n', '\r', '\\']),
        "Workstation allowed_subpaths entry must be a clean relative subpath: {}",
        entry.display()
    );

    let mut segments = Vec::new();
    for raw_seg in raw.split('/') {
        ensure!(
            !raw_seg.is_empty() && !matches!(raw_seg, "." | ".."),
            "Workstation allowed_subpaths entry contains invalid segment `{raw_seg}`: {}",
            entry.display()
        );
        segments.push(raw_seg.to_string());
    }

    let mut comp_count = 0usize;
    for component in entry.components() {
        ensure!(
            matches!(component, Component::Normal(_)),
            "Workstation allowed_subpaths entry must contain only normal path components: {}",
            entry.display()
        );
        comp_count += 1;
    }
    ensure!(
        !segments.is_empty() && comp_count == segments.len(),
        "Workstation allowed_subpaths entry must be a clean relative subpath: {}",
        entry.display()
    );
    Ok(segments)
}

fn validate_allowed_subpath_target(
    original: &Path,
    segments: &[String],
    canonical_root: &Path,
    denylist: &[PathBuf],
) -> Result<()> {
    let mut lexical = canonical_root.to_path_buf();
    for segment in segments {
        lexical.push(segment);
    }
    ensure_host_path_not_layer1_excluded(&lexical, denylist)?;

    let mut step = canonical_root.to_path_buf();
    let mut exists = true;
    for segment in segments {
        step.push(segment);
        match std::fs::symlink_metadata(&step) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    if let Ok(target) = canonical_host_path(&step) {
                        ensure_host_path_not_layer1_excluded(&target, denylist)?;
                        ensure!(
                            target.starts_with(canonical_root),
                            "Workstation allowed_subpaths entry symlinks outside Read Root: {}",
                            original.display()
                        );
                    }
                    anyhow::bail!(
                        "Workstation allowed_subpaths entry must not traverse a symlink: {}",
                        original.display()
                    );
                }
                ensure!(
                    meta.is_dir(),
                    "Workstation allowed_subpaths entry is not a directory: {}",
                    original.display()
                );
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                exists = false;
                break;
            }
            Err(err) => {
                return Err(err).with_context(|| {
                    format!(
                        "inspect Workstation allowed_subpaths entry {}",
                        original.display()
                    )
                });
            }
        }
    }

    if exists {
        let canonical_entry = canonical_host_path(&lexical).with_context(|| {
            format!(
                "canonicalize Workstation allowed_subpaths entry {}",
                original.display()
            )
        })?;
        ensure!(
            canonical_entry.is_dir(),
            "Workstation allowed_subpaths entry is not a directory: {}",
            original.display()
        );
        ensure!(
            canonical_entry.starts_with(canonical_root),
            "Workstation allowed_subpaths entry resolves outside Read Root: {}",
            original.display()
        );
        ensure_host_path_not_layer1_excluded(&canonical_entry, denylist)?;
    }
    Ok(())
}

fn resolve_live_allowlisted_subtree(
    canonical_root: &Path,
    segments: &[String],
    denylist: &[PathBuf],
) -> Result<Option<PathBuf>> {
    let mut step = canonical_root.to_path_buf();
    for segment in segments {
        step.push(segment);
        match std::fs::symlink_metadata(&step) {
            Ok(meta) => {
                ensure!(
                    !meta.file_type().is_symlink(),
                    "Workstation allowlisted subtree traverses a symlink at {}",
                    segments.join("/")
                );
                ensure!(
                    meta.is_dir(),
                    "Workstation allowlisted subtree is not a directory at {}",
                    segments.join("/")
                );
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => {
                return Err(err).with_context(|| {
                    format!(
                        "inspect live Workstation allowlisted subtree {}",
                        segments.join("/")
                    )
                });
            }
        }
    }
    let canonical_sub = canonical_host_path(&step).with_context(|| {
        format!(
            "canonicalize live Workstation allowlisted subtree {}",
            segments.join("/")
        )
    })?;
    ensure!(
        canonical_sub.is_dir() && canonical_sub.starts_with(canonical_root),
        "Workstation allowlisted subtree moved outside Read Root at {}",
        segments.join("/")
    );
    ensure_host_path_not_layer1_excluded(&canonical_sub, denylist)?;
    Ok(Some(canonical_sub))
}

fn segments_eq(left: &[String], right: &[String]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right.iter())
            .all(|(lhs, rhs)| component_matches(lhs, rhs))
}

fn segments_starts_with(path: &[String], prefix: &[String]) -> bool {
    path.len() >= prefix.len()
        && prefix
            .iter()
            .zip(path.iter())
            .all(|(expected, actual)| component_matches(expected, actual))
}

#[cfg(test)]
#[path = "workstation_allowlist_tests.rs"]
mod tests;
