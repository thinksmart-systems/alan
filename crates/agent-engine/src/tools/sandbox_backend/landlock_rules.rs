//! Linux kernel-level secret-guard planning for Landlock and reified namespaces.
//!
//! Computes exact Layer 1 (`read_denylist`, including `.cargo/credentials*`
//! wildcards preserved before symlink resolution) and Layer 2 filename-pattern
//! (`.env`, `*.pem`, `*.key`, `*.p12`, `*credentials*.json`) exclusions, then
//! splits Landlock allow-list hierarchies so excluded paths never receive
//! `AccessFs::ReadFile` while preserving `AccessFs::ReadDir` on split parents
//! and stripping `AccessFs::Refer` to block cross-directory rename/link
//! laundering.

use crate::tools::SandboxSpec;
use crate::tools::reified_namespace::{ReifiedSecretMask, ReifiedSecretMaskKind};
use crate::tools::sandbox::secret_rules::{
    component_bytes_starts_with, is_cargo_credentials_deny_path,
};
use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

use super::seatbelt::read_denylist_excluding_writable_roots;

/// Upper bound on filesystem entries scanned when discovering Layer 2 secrets.
/// Exceeding this fails closed rather than silently skipping secret enforcement.
pub const MAX_LAYER2_SCAN_ENTRIES: usize = 500_000;

/// Standard ambient writable paths preserved by the Linux Landlock backend.
#[cfg(target_os = "linux")]
const STANDARD_LINUX_WRITABLE_EXTRAS: &[&str] = &[
    "/tmp",
    "/var/tmp",
    // Standard writable device files must stay writable so ordinary commands
    // (e.g. `echo > /dev/null`) are not broken by confinement. Block-device
    // writes are denied earlier by the policy red line, not here.
    "/dev/null",
    "/dev/zero",
    "/dev/full",
    "/dev/tty",
    "/dev/random",
    "/dev/urandom",
];

/// Precomputed Landlock filesystem rule buckets built before `fork()`/`pre_exec`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LandlockFsPlan {
    /// Directories/files granted `AccessFs::from_read(fs_abi)`.
    pub read_full: Vec<PathBuf>,
    /// Split ancestor directories granted only `AccessFs::ReadDir`.
    pub read_dir_only: Vec<PathBuf>,
    /// Directories/files granted `AccessFs::from_all(fs_abi)`.
    pub write_full: Vec<PathBuf>,
    /// Split ancestor directories under writable roots granted
    /// `(AccessFs::from_write(fs_abi) & !AccessFs::Refer) | AccessFs::ReadDir`.
    pub write_without_read_file: Vec<PathBuf>,
}

/// Build a Linux Landlock filesystem plan rooted at `/` that enforces both
/// Layer 1 `read_denylist` exclusions and Layer 2 filename-pattern redaction
/// across granted roots while honoring `exempt_read_roots` carve-outs (such as
/// Host-staged workspaces and installed package scripts under `System Store`).
#[cfg(target_os = "linux")]
pub(crate) fn plan_landlock_fs(
    readable_roots: &[PathBuf],
    writable_roots: &[PathBuf],
    read_denylist: &[PathBuf],
    exempt_read_roots: &[PathBuf],
) -> io::Result<LandlockFsPlan> {
    let mut extra_writable = STANDARD_LINUX_WRITABLE_EXTRAS
        .iter()
        .map(PathBuf::from)
        .collect::<Vec<_>>();
    if let Ok(tmpdir) = std::env::var("TMPDIR")
        && !tmpdir.is_empty()
    {
        extra_writable.push(PathBuf::from(tmpdir));
    }
    plan_landlock_fs_anchored(
        Path::new("/"),
        readable_roots,
        writable_roots,
        &extra_writable,
        read_denylist,
        exempt_read_roots,
        MAX_LAYER2_SCAN_ENTRIES,
    )
}

/// Core Landlock planner parameterized by filesystem anchor and scan bound so
/// it can be unit-tested exhaustively on both macOS and Linux.
pub fn plan_landlock_fs_anchored(
    root_anchor: &Path,
    readable_roots: &[PathBuf],
    writable_roots: &[PathBuf],
    extra_writable: &[PathBuf],
    read_denylist: &[PathBuf],
    exempt_read_roots: &[PathBuf],
    max_scan_entries: usize,
) -> io::Result<LandlockFsPlan> {
    let anchor = canonical_or_existing(root_anchor);
    let mut layer2_scan_roots =
        Vec::with_capacity(readable_roots.len() + writable_roots.len() + exempt_read_roots.len());
    layer2_scan_roots.extend(readable_roots.iter().cloned());
    layer2_scan_roots.extend(writable_roots.iter().cloned());
    layer2_scan_roots.extend(exempt_read_roots.iter().cloned());

    let exclusions = collect_secret_exclusions(
        &layer2_scan_roots,
        read_denylist,
        writable_roots,
        exempt_read_roots,
        max_scan_entries,
    )?;

    let canonical_writable = canonical_existing_set(writable_roots);
    let canonical_exempt = canonical_existing_set(exempt_read_roots);
    let read_only_roots = canonical_existing_set(readable_roots)
        .into_iter()
        .filter(|root| !is_path_covered_by(root, &canonical_writable))
        .collect::<BTreeSet<_>>();

    let mut read_full = BTreeSet::new();
    let mut read_dir_only = BTreeSet::new();
    let mut write_full = BTreeSet::new();
    let mut write_without_read_file = BTreeSet::new();
    let empty_skips = BTreeSet::new();

    if anchor.exists() {
        split_tree(
            &anchor,
            &exclusions.combined,
            &empty_skips,
            &mut read_full,
            &mut read_dir_only,
        );
    }

    // Re-allow explicitly exempted read roots (Host-staged workspaces and
    // installed package script roots under System Store) while still enforcing
    // Layer 2 and nested Layer 1 exclusions inside them.
    for exempt in &canonical_exempt {
        let scoped_forbidden = forbidden_for_exempt_root(exempt, &exclusions.combined);
        split_tree(
            exempt,
            &scoped_forbidden,
            &empty_skips,
            &mut read_full,
            &mut read_dir_only,
        );
    }

    // Ambient writable paths (/tmp, /var/tmp, $TMPDIR, /dev/*) honor both
    // secret exclusions and explicit read-only roots beneath them.
    for extra in canonical_existing_set(extra_writable) {
        split_tree(
            &extra,
            &exclusions.combined,
            &read_only_roots,
            &mut write_full,
            &mut write_without_read_file,
        );
    }

    // Explicit writable roots override broader read-only ancestors. When a
    // writable root contains Layer 1/Layer 2 secrets or unscannable dirs, split
    // the tree so every clean subdirectory and existing non-secret file receives
    // full read/write access while split ancestor directories receive only
    // `ReadDir` (keeping the secret unreadable, unwritable, and undeletable
    // fail-closed without bricking everyday repositories that contain `.env`).
    for writable in &canonical_writable {
        let scoped_forbidden = if is_path_covered_by(writable, &canonical_exempt) {
            forbidden_for_exempt_root(writable, &exclusions.combined)
        } else {
            exclusions.combined.clone()
        };
        split_tree(
            writable,
            &scoped_forbidden,
            &empty_skips,
            &mut write_full,
            &mut read_dir_only,
        );
    }

    Ok(LandlockFsPlan {
        read_full: read_full.into_iter().collect(),
        read_dir_only: read_dir_only.into_iter().collect(),
        write_full: write_full.into_iter().collect(),
        write_without_read_file: write_without_read_file.into_iter().collect(),
    })
}

/// Collect host-side secret masks (Layer 1 directories/files and Layer 2 files)
/// inside mounted host roots for `LinuxReifiedNamespace`.
pub(crate) fn collect_reified_secret_masks(
    host_roots: &[PathBuf],
    read_denylist: &[PathBuf],
    writable_roots: &[PathBuf],
    exempt_read_roots: &[PathBuf],
) -> io::Result<Vec<ReifiedSecretMask>> {
    collect_reified_secret_masks_with_limit(
        host_roots,
        read_denylist,
        writable_roots,
        exempt_read_roots,
        MAX_LAYER2_SCAN_ENTRIES,
    )
}

fn collect_reified_secret_masks_with_limit(
    host_roots: &[PathBuf],
    read_denylist: &[PathBuf],
    writable_roots: &[PathBuf],
    exempt_read_roots: &[PathBuf],
    max_scan_entries: usize,
) -> io::Result<Vec<ReifiedSecretMask>> {
    let exclusions = collect_secret_exclusions(
        host_roots,
        read_denylist,
        writable_roots,
        exempt_read_roots,
        max_scan_entries,
    )?;
    let canonical_mounts = canonical_existing_set(host_roots);
    let canonical_exempt = canonical_existing_set(exempt_read_roots);

    let mut raw_masks = Vec::new();
    for path in &exclusions.combined {
        if !is_path_covered_by(path, &canonical_mounts) {
            continue;
        }
        // Never mask a symlink directly (pre-chroot bind mounts follow symlinks
        // against the host root). Real targets inside the mount are already in
        // `exclusions.combined`; targets outside the mount do not exist in chroot.
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            // If an explicit exempt root resides beneath this excluded ancestor
            // (e.g. `System Store/packages/<pkg>/scripts` under `System Store`),
            // split the ancestor so every private sibling remains masked while
            // leaving only the exempt subtree open.
            if canonical_exempt.contains(path) {
                continue;
            }
            if canonical_exempt
                .iter()
                .any(|exempt| exempt.starts_with(path))
            {
                split_reified_dir_around_exempt(
                    path,
                    &canonical_mounts,
                    &canonical_exempt,
                    &mut raw_masks,
                )?;
                continue;
            }
            raw_masks.push(ReifiedSecretMask {
                path: path.clone(),
                kind: ReifiedSecretMaskKind::Directory,
            });
        } else if meta.is_file() {
            raw_masks.push(ReifiedSecretMask {
                path: path.clone(),
                kind: ReifiedSecretMaskKind::File,
            });
        }
    }

    // Sort shortest paths first (directories before files on ties) and prune
    // any mask nested beneath an already masked directory.
    raw_masks.sort_by(|a, b| {
        let kind_rank = |kind| match kind {
            ReifiedSecretMaskKind::Directory => 0u8,
            ReifiedSecretMaskKind::File => 1u8,
        };
        a.path
            .components()
            .count()
            .cmp(&b.path.components().count())
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| kind_rank(a.kind).cmp(&kind_rank(b.kind)))
    });
    let mut masked_dirs = BTreeSet::new();
    let mut seen_paths = BTreeSet::new();
    let mut pruned = Vec::with_capacity(raw_masks.len());
    for mask in raw_masks {
        if masked_dirs
            .iter()
            .any(|dir: &PathBuf| mask.path.starts_with(dir))
            || !seen_paths.insert(mask.path.clone())
        {
            continue;
        }
        if mask.kind == ReifiedSecretMaskKind::Directory {
            masked_dirs.insert(mask.path.clone());
        }
        pruned.push(mask);
    }
    Ok(pruned)
}

fn split_reified_dir_around_exempt(
    excluded_ancestor: &Path,
    canonical_mounts: &BTreeSet<PathBuf>,
    canonical_exempt: &BTreeSet<PathBuf>,
    out: &mut Vec<ReifiedSecretMask>,
) -> io::Result<()> {
    let mut stack = vec![excluded_ancestor.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => {
                return Err(io::Error::new(
                    err.kind(),
                    format!(
                        "cannot split excluded reified ancestor '{}' around exempt root: {err}",
                        dir.display()
                    ),
                ));
            }
        };
        for entry_res in entries {
            let entry = entry_res.map_err(|err| {
                io::Error::new(
                    err.kind(),
                    format!(
                        "cannot enumerate excluded reified ancestor '{}': {err}",
                        dir.display()
                    ),
                )
            })?;
            let child = entry.path();
            let file_type = entry.file_type()?;
            if canonical_exempt.contains(&child) {
                continue;
            }
            if file_type.is_dir() {
                if canonical_exempt
                    .iter()
                    .any(|exempt| exempt.starts_with(&child))
                {
                    stack.push(child);
                } else {
                    out.push(ReifiedSecretMask {
                        path: child,
                        kind: ReifiedSecretMaskKind::Directory,
                    });
                }
            } else if file_type.is_file() {
                out.push(ReifiedSecretMask {
                    path: child,
                    kind: ReifiedSecretMaskKind::File,
                });
            } else if file_type.is_symlink()
                && let Ok(target) = std::fs::canonicalize(&child)
                && is_path_covered_by(&target, canonical_mounts)
                && !is_path_covered_by(&target, canonical_exempt)
                && !canonical_exempt
                    .iter()
                    .any(|exempt| exempt.starts_with(&target))
            {
                if target.is_dir() {
                    out.push(ReifiedSecretMask {
                        path: target,
                        kind: ReifiedSecretMaskKind::Directory,
                    });
                } else if target.is_file() {
                    out.push(ReifiedSecretMask {
                        path: target,
                        kind: ReifiedSecretMaskKind::File,
                    });
                }
            }
        }
    }
    Ok(())
}

/// Layer 2 targets discovered for macOS Seatbelt kernel rules when granted
/// roots contain symlinks pointing to external directories, secret targets,
/// or unscannable (e.g. execute-only) directories.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Layer2SeatbeltTargets {
    /// Canonical directory-symlink targets discovered outside the initial scan roots.
    pub external_symlink_dirs: BTreeSet<PathBuf>,
    /// Canonical secret files discovered via symlinks or inside external symlink dirs.
    pub literal_secret_files: BTreeSet<PathBuf>,
    /// Canonical directories that could not be enumerated (fail-closed exclusion).
    pub unscannable_dirs: BTreeSet<PathBuf>,
}

/// Heavy generated, VCS, cache, and toolchain directory names safe to prune
/// during secret-guard walks (real directories only, never symlinks or
/// explicit scan roots).
pub(super) fn is_pruned_heavy_dir_name(name: &str) -> bool {
    matches!(
        name,
        "target"
            | "node_modules"
            | ".git"
            | ".rustup"
            | ".cache"
            | ".npm"
            | ".pnpm-store"
            | ".yarn"
            | "DerivedData"
            | "Pods"
            | "__pycache__"
            | ".venv"
            | "venv"
            | ".gradle"
            | ".m2"
            | ".pyenv"
            | ".nvm"
            | ".rbenv"
            | ".Trash"
            | "bower_components"
            | ".next"
            | ".nuxt"
            | ".turbo"
    )
}

fn is_pruned_landlock_dir(
    path: &Path,
    initial_roots: &BTreeSet<PathBuf>,
    canonical_exempt: &BTreeSet<PathBuf>,
) -> bool {
    if initial_roots.contains(path)
        || canonical_exempt
            .iter()
            .any(|exempt| exempt.starts_with(path))
    {
        return false;
    }
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if is_pruned_heavy_dir_name(name) {
        return true;
    }
    // Keep top-level `.cargo` so Layer 1 `.cargo/credentials*` checks stay intact,
    // while pruning massive downloaded crate/toolchain caches underneath it.
    matches!(name, "registry" | "git" | "bin")
        && path
            .parent()
            .and_then(|parent| parent.file_name())
            .and_then(|parent| parent.to_str())
            .is_some_and(|parent| parent == ".cargo")
}

/// Discover external directory-symlink targets, symlink-resolved Layer 2
/// secret files, and unscannable directories for macOS Seatbelt using the
/// pruned, cached Seatbelt scanner.
pub(super) fn collect_layer2_seatbelt_targets(
    roots: &[PathBuf],
    read_denylist: &[PathBuf],
    writable_roots: &[PathBuf],
    exempt_read_roots: &[PathBuf],
) -> io::Result<Layer2SeatbeltTargets> {
    super::seatbelt_scan::collect_layer2_seatbelt_targets(
        roots,
        read_denylist,
        writable_roots,
        exempt_read_roots,
    )
}

pub(super) fn collect_layer1_exclusions(
    read_denylist: &[PathBuf],
    writable_roots: &[PathBuf],
) -> BTreeSet<PathBuf> {
    let mut layer1 = BTreeSet::new();
    let effective_denylist = read_denylist_excluding_writable_roots(read_denylist, writable_roots);
    for deny_path in &effective_denylist {
        // Check wildcard status BEFORE symlink canonicalization so
        // `~/.cargo -> ~/dotfiles/cargo_home` still expands `credentials*`.
        if is_cargo_credentials_deny_path(deny_path) {
            collect_cargo_credentials_wildcard_matches(deny_path, &mut layer1);
        } else {
            insert_existing_path_and_target(deny_path, &mut layer1);
        }
    }
    layer1
}

#[derive(Debug, Default)]
struct SecretExclusions {
    combined: BTreeSet<PathBuf>,
}

fn collect_secret_exclusions(
    layer2_scan_roots: &[PathBuf],
    read_denylist: &[PathBuf],
    writable_roots: &[PathBuf],
    exempt_read_roots: &[PathBuf],
    max_scan_entries: usize,
) -> io::Result<SecretExclusions> {
    let layer1 = collect_layer1_exclusions(read_denylist, writable_roots);

    let canonical_exempt = canonical_existing_set(exempt_read_roots);
    let mut layer2 = BTreeSet::new();
    let initial_roots = canonical_existing_set(layer2_scan_roots);
    let deduped_roots = deduplicate_ancestor_roots(initial_roots.clone());
    let mut visited_dirs = BTreeSet::new();
    let mut scanned = 0usize;

    for root in deduped_roots {
        let Ok(meta) = std::fs::symlink_metadata(&root) else {
            continue;
        };
        if !meta.is_dir() {
            scanned += 1;
            if scanned > max_scan_entries {
                return Err(scan_limit_error(max_scan_entries));
            }
            if is_layer2_path_name(&root) {
                layer2.insert(root);
            }
            continue;
        }
        if !visited_dirs.insert(root.clone()) {
            continue;
        }

        let mut stack = vec![root];
        while let Some(dir) = stack.pop() {
            if is_path_covered_by(&dir, &layer1)
                && !canonical_exempt
                    .iter()
                    .any(|exempt| exempt.starts_with(&dir) || dir.starts_with(exempt))
            {
                continue;
            }
            let entries = match std::fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => {
                    // An execute-only (e.g. mode 0111) or otherwise unlistable
                    // directory may conceal secrets reachable by exact path.
                    // Exclude the unscannable directory fail-closed.
                    layer2.insert(dir);
                    continue;
                }
            };
            for entry_res in entries {
                let Ok(entry) = entry_res else {
                    layer2.insert(dir);
                    break;
                };
                scanned += 1;
                if scanned > max_scan_entries {
                    return Err(scan_limit_error(max_scan_entries));
                }
                let path = entry.path();
                let Ok(file_type) = entry.file_type() else {
                    layer2.insert(path);
                    continue;
                };
                if file_type.is_dir() {
                    if is_pruned_landlock_dir(&path, &initial_roots, &canonical_exempt) {
                        continue;
                    }
                    if (!is_path_covered_by(&path, &layer1)
                        || canonical_exempt
                            .iter()
                            .any(|exempt| exempt.starts_with(&path) || path.starts_with(exempt)))
                        && visited_dirs.insert(path.clone())
                    {
                        stack.push(path);
                    }
                } else if file_type.is_symlink() {
                    let name_is_secret = is_layer2_path_name(&path);
                    if let Ok(target) = std::fs::canonicalize(&path) {
                        if target.is_dir() {
                            // Follow directory symlinks with cycle tracking and
                            // entry-budget enforcement so `repo/linked -> /ext`
                            // cannot expose `/ext/.env` via ambient reads.
                            let allowed = !is_path_covered_by(&target, &layer1)
                                || canonical_exempt.iter().any(|exempt| {
                                    exempt.starts_with(&target) || target.starts_with(exempt)
                                });
                            if allowed && visited_dirs.insert(target.clone()) {
                                stack.push(target);
                            }
                        } else if name_is_secret || is_layer2_path_name(&target) {
                            layer2.insert(target);
                        }
                    }
                } else if is_layer2_path_name(&path) {
                    layer2.insert(path);
                }
            }
        }
    }

    let mut combined = layer1;
    combined.extend(layer2);
    Ok(SecretExclusions { combined })
}

fn collect_cargo_credentials_wildcard_matches(deny_path: &Path, out: &mut BTreeSet<PathBuf>) {
    let Some(parent) = deny_path.parent() else {
        return;
    };
    let mut parent_dirs = BTreeSet::new();
    if parent.exists() {
        parent_dirs.insert(canonical_or_existing(parent));
    }
    if let (Some(grandparent), Some(name)) = (parent.parent(), parent.file_name())
        && let Ok(canonical_grandparent) = std::fs::canonicalize(grandparent)
    {
        let lexical_parent = canonical_grandparent.join(name);
        if lexical_parent.exists() {
            parent_dirs.insert(lexical_parent);
        }
    }
    for dir in parent_dirs {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => {
                // Fail closed: an unlistable `.cargo` directory may still hold
                // `credentials*` reachable by exact path.
                insert_existing_path_and_target(&dir, out);
                continue;
            }
        };
        for entry_res in entries {
            let Ok(entry) = entry_res else {
                insert_existing_path_and_target(&dir, out);
                break;
            };
            if component_bytes_starts_with(b"credentials", entry.file_name().as_encoded_bytes()) {
                insert_existing_path_and_target(&entry.path(), out);
            }
        }
    }
}

fn insert_existing_path_and_target(path: &Path, out: &mut BTreeSet<PathBuf>) {
    if std::fs::symlink_metadata(path).is_err() {
        return;
    }
    if let Ok(canonical) = std::fs::canonicalize(path) {
        out.insert(canonical);
    }
}

fn split_tree(
    root: &Path,
    forbidden: &BTreeSet<PathBuf>,
    skip_subtrees: &BTreeSet<PathBuf>,
    full_out: &mut BTreeSet<PathBuf>,
    split_dir_out: &mut BTreeSet<PathBuf>,
) {
    if is_path_covered_by(root, forbidden) || is_path_covered_by(root, skip_subtrees) {
        return;
    }
    let Ok(meta) = std::fs::metadata(root) else {
        return;
    };
    if !meta.is_dir() {
        full_out.insert(root.to_path_buf());
        return;
    }

    let mut split_ancestors = BTreeSet::new();
    for target in forbidden.iter().chain(skip_subtrees.iter()) {
        if target.starts_with(root) && target != root {
            let mut current = target.parent();
            while let Some(dir) = current {
                if !split_ancestors.insert(dir.to_path_buf()) {
                    break;
                }
                if dir == root {
                    break;
                }
                current = dir.parent();
            }
        }
    }

    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if !split_ancestors.contains(&dir) {
            full_out.insert(dir);
            continue;
        }
        split_dir_out.insert(dir.clone());
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            // Never attach Landlock rules to symlinks: `PathFd::new` follows
            // symlinks, which would otherwise grant access directly onto a
            // forbidden target, a split ancestor, or an out-of-mount directory.
            if file_type.is_symlink() {
                continue;
            }
            let child = entry.path();
            if forbidden.contains(&child) || skip_subtrees.contains(&child) {
                continue;
            }
            if file_type.is_dir() {
                if split_ancestors.contains(&child) {
                    stack.push(child);
                } else {
                    full_out.insert(child);
                }
            } else {
                full_out.insert(child);
            }
        }
    }
}

fn forbidden_for_exempt_root(
    exempt_root: &Path,
    combined: &BTreeSet<PathBuf>,
) -> BTreeSet<PathBuf> {
    combined
        .iter()
        .filter(|path| !(exempt_root.starts_with(path) && exempt_root != path.as_path()))
        .cloned()
        .collect()
}

pub(super) fn canonical_existing_set(paths: &[PathBuf]) -> BTreeSet<PathBuf> {
    paths
        .iter()
        .filter_map(|path| std::fs::canonicalize(path).ok())
        .collect()
}

fn canonical_or_existing(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

pub(super) fn deduplicate_ancestor_roots(roots: BTreeSet<PathBuf>) -> Vec<PathBuf> {
    let mut kept: Vec<PathBuf> = Vec::with_capacity(roots.len());
    for root in roots {
        if !kept.iter().any(|ancestor| root.starts_with(ancestor)) {
            kept.push(root);
        }
    }
    kept
}

pub(super) fn is_path_covered_by(path: &Path, set: &BTreeSet<PathBuf>) -> bool {
    let mut current = Some(path);
    while let Some(candidate) = current {
        if set.contains(candidate) {
            return true;
        }
        current = candidate.parent();
    }
    false
}

pub(super) fn is_layer2_path_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(SandboxSpec::is_layer2_secret_filename)
}

fn scan_limit_error(max_scan_entries: usize) -> io::Error {
    io::Error::other(format!(
        "secret-guard filesystem scan exceeded limit of {max_scan_entries} entries; failing closed"
    ))
}

#[cfg(target_os = "linux")]
pub(super) fn landlock_supports_codemode_confinement() -> bool {
    use landlock::{
        ABI, Access, AccessFs, AccessNet, CompatLevel, Compatible, Ruleset, RulesetAttr,
    };

    Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(AccessFs::from_all(ABI::V4))
        .and_then(|ruleset| ruleset.handle_access(AccessNet::from_all(ABI::V4)))
        .and_then(|ruleset| ruleset.create())
        .is_ok()
}

/// Apply a fail-closed zero-authority Landlock ruleset (zero filesystem rules, all TCP denied).
///
/// Requires at least Landlock ABI v4 (`AccessFs` + `AccessNet` TCP bind/connect denial) as a hard
/// requirement, while best-effort handling newer filesystem rights (`ABI::V5` `IOCTL_DEV`).
#[cfg(target_os = "linux")]
pub fn apply_codemode_worker_landlock() -> io::Result<()> {
    use landlock::{
        ABI, Access, AccessFs, AccessNet, CompatLevel, Compatible, Ruleset, RulesetAttr,
        RulesetStatus,
    };

    let to_io = |err| io::Error::other(format!("codemode landlock enforcement failed: {err}"));
    let status = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(AccessFs::from_all(ABI::V4))
        .map_err(to_io)?
        .handle_access(AccessNet::from_all(ABI::V4))
        .map_err(to_io)?
        .set_compatibility(CompatLevel::BestEffort)
        .handle_access(AccessFs::from_all(ABI::V5))
        .map_err(to_io)?
        .set_compatibility(CompatLevel::HardRequirement)
        .create()
        .map_err(to_io)?
        .restrict_self()
        .map_err(to_io)?;
    if matches!(status.ruleset, RulesetStatus::NotEnforced) {
        return Err(io::Error::other(
            "codemode landlock enforcement failed: ruleset not enforced by kernel",
        ));
    }
    Ok(())
}

#[cfg(test)]
#[path = "landlock_rules_tests.rs"]
mod tests;
