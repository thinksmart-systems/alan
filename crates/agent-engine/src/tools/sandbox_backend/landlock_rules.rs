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
use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

use super::seatbelt::{is_cargo_credentials_deny_path, read_denylist_excluding_writable_roots};

/// Upper bound on filesystem entries scanned when discovering Layer 2 secrets.
/// Exceeding this fails closed rather than silently skipping secret enforcement.
pub(crate) const MAX_LAYER2_SCAN_ENTRIES: usize = 500_000;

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
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct LandlockFsPlan {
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
#[cfg(any(target_os = "linux", test))]
pub(crate) fn plan_landlock_fs_anchored(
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

    // Explicit writable roots override broader read-only ancestors. Landlock's
    // additive allow-list model cannot both deny `ReadFile` on an existing
    // secret inside a writable directory and permit `ReadFile`/`O_RDWR` on
    // newly created non-secret files in that same directory, so fail closed
    // whenever a secret resides inside an explicit writable root.
    for writable in &canonical_writable {
        let scoped_forbidden = if is_path_covered_by(writable, &canonical_exempt) {
            forbidden_for_exempt_root(writable, &exclusions.combined)
        } else {
            exclusions.combined.clone()
        };
        if let Some(conflict) = first_forbidden_in_root(writable, &scoped_forbidden) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "Landlock cannot enforce Two-Layer Secret Guard on writable root '{}' containing secret '{}' without blocking reads of newly created files; use LinuxReifiedNamespace or mount this directory read-only",
                    writable.display(),
                    conflict.display()
                ),
            ));
        }
        split_tree(
            writable,
            &scoped_forbidden,
            &empty_skips,
            &mut write_full,
            &mut write_without_read_file,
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
            // Do not over-mount an ancestor directory of an explicit exempt root.
            if canonical_exempt
                .iter()
                .any(|exempt| exempt.starts_with(path))
            {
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

    // Sort shortest paths first and prune any mask nested beneath an already
    // masked directory (mounting inside an empty tmpfs over-mount would fail).
    raw_masks.sort_by(|a, b| {
        a.path
            .components()
            .count()
            .cmp(&b.path.components().count())
            .then_with(|| a.path.cmp(&b.path))
    });
    let mut masked_dirs = BTreeSet::new();
    let mut pruned = Vec::with_capacity(raw_masks.len());
    for mask in raw_masks {
        if masked_dirs
            .iter()
            .any(|dir: &PathBuf| mask.path.starts_with(dir))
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

/// Layer 2 targets discovered for macOS Seatbelt kernel rules when granted
/// roots contain symlinks pointing to external directories or secret targets.
#[derive(Debug, Default)]
pub(super) struct Layer2SeatbeltTargets {
    /// Canonical directory-symlink targets discovered outside the initial scan roots.
    pub external_symlink_dirs: BTreeSet<PathBuf>,
    /// Canonical secret files discovered via symlinks or inside external symlink dirs.
    pub literal_secret_files: BTreeSet<PathBuf>,
}

/// Discover external directory-symlink targets and symlink-resolved Layer 2
/// secret files for macOS Seatbelt, using the same cycle-tracked and
/// entry-budgeted scanner as Linux Landlock.
pub(super) fn collect_layer2_seatbelt_targets(
    roots: &[PathBuf],
    read_denylist: &[PathBuf],
    writable_roots: &[PathBuf],
    exempt_read_roots: &[PathBuf],
) -> io::Result<Layer2SeatbeltTargets> {
    let exclusions = collect_secret_exclusions(
        roots,
        read_denylist,
        writable_roots,
        exempt_read_roots,
        MAX_LAYER2_SCAN_ENTRIES,
    )?;
    Ok(Layer2SeatbeltTargets {
        external_symlink_dirs: exclusions.external_symlink_dirs,
        literal_secret_files: exclusions.seatbelt_literal_secrets,
    })
}

#[derive(Debug, Default)]
struct SecretExclusions {
    combined: BTreeSet<PathBuf>,
    external_symlink_dirs: BTreeSet<PathBuf>,
    seatbelt_literal_secrets: BTreeSet<PathBuf>,
}

fn collect_secret_exclusions(
    layer2_scan_roots: &[PathBuf],
    read_denylist: &[PathBuf],
    writable_roots: &[PathBuf],
    exempt_read_roots: &[PathBuf],
    max_scan_entries: usize,
) -> io::Result<SecretExclusions> {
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

    let canonical_exempt = canonical_existing_set(exempt_read_roots);
    let mut layer2 = BTreeSet::new();
    let mut external_symlink_dirs = BTreeSet::new();
    let mut seatbelt_literal_secrets = BTreeSet::new();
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
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                scanned += 1;
                if scanned > max_scan_entries {
                    return Err(scan_limit_error(max_scan_entries));
                }
                let path = entry.path();
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                if file_type.is_dir() {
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
                            if allowed {
                                if !is_path_covered_by(&target, &initial_roots) {
                                    external_symlink_dirs.insert(target.clone());
                                }
                                if visited_dirs.insert(target.clone()) {
                                    stack.push(target);
                                }
                            }
                        } else if name_is_secret || is_layer2_path_name(&target) {
                            seatbelt_literal_secrets.insert(target.clone());
                            layer2.insert(target);
                        }
                    }
                } else if is_layer2_path_name(&path) {
                    if !is_path_covered_by(&path, &initial_roots) {
                        seatbelt_literal_secrets.insert(path.clone());
                    }
                    layer2.insert(path);
                }
            }
        }
    }

    let mut combined = layer1;
    combined.extend(layer2);
    Ok(SecretExclusions {
        combined,
        external_symlink_dirs,
        seatbelt_literal_secrets,
    })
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
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry
                .file_name()
                .as_encoded_bytes()
                .get(..b"credentials".len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"credentials"))
            {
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

#[cfg(any(target_os = "linux", test))]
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

#[cfg(any(target_os = "linux", test))]
fn first_forbidden_in_root<'a>(
    root: &Path,
    forbidden: &'a BTreeSet<PathBuf>,
) -> Option<&'a PathBuf> {
    forbidden.iter().find(|path| path.starts_with(root))
}

#[cfg(any(target_os = "linux", test))]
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

fn canonical_existing_set(paths: &[PathBuf]) -> BTreeSet<PathBuf> {
    paths
        .iter()
        .filter_map(|path| std::fs::canonicalize(path).ok())
        .collect()
}

fn canonical_or_existing(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn deduplicate_ancestor_roots(roots: BTreeSet<PathBuf>) -> Vec<PathBuf> {
    let mut kept: Vec<PathBuf> = Vec::with_capacity(roots.len());
    for root in roots {
        if !kept.iter().any(|ancestor| root.starts_with(ancestor)) {
            kept.push(root);
        }
    }
    kept
}

fn is_path_covered_by(path: &Path, set: &BTreeSet<PathBuf>) -> bool {
    let mut current = Some(path);
    while let Some(candidate) = current {
        if set.contains(candidate) {
            return true;
        }
        current = candidate.parent();
    }
    false
}

fn is_layer2_path_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(SandboxSpec::is_layer2_secret_filename)
}

fn scan_limit_error(max_scan_entries: usize) -> io::Error {
    io::Error::other(format!(
        "secret-guard filesystem scan exceeded limit of {max_scan_entries} entries; failing closed"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn landlock_plan_splits_read_only_secrets_and_keeps_clean_writable_root_unsplit() {
        let root = tempfile::tempdir().unwrap();
        let anchor = std::fs::canonicalize(root.path()).unwrap();
        let home = anchor.join("home").join("alice");
        let ro_repo = home.join("ro_repo");
        let work_repo = home.join("work_repo");
        let src = ro_repo.join("src");
        let ssh = home.join(".ssh");
        let cargo_target = home.join("dotfiles").join("cargo_home");
        let etc_ssl = anchor.join("etc").join("ssl");
        let tmp = anchor.join("tmp");

        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&work_repo).unwrap();
        std::fs::create_dir_all(&ssh).unwrap();
        std::fs::create_dir_all(&cargo_target).unwrap();
        std::fs::create_dir_all(&etc_ssl).unwrap();
        std::fs::create_dir_all(&tmp).unwrap();

        std::fs::write(ssh.join("id_ed25519"), "SSH-KEY").unwrap();
        std::fs::write(cargo_target.join("config.toml"), "ok = true\n").unwrap();
        std::fs::write(cargo_target.join("credentials.toml"), "token = 'secret'\n").unwrap();
        std::fs::write(cargo_target.join("credentials.bak"), "backup = 'secret'\n").unwrap();
        symlink(&cargo_target, home.join(".cargo")).unwrap();

        std::fs::write(ro_repo.join(".env"), "API_KEY=secret\n").unwrap();
        std::fs::write(ro_repo.join(".env.example"), "API_KEY=placeholder\n").unwrap();
        std::fs::write(ro_repo.join("private.key"), "PRIVATE KEY\n").unwrap();
        std::fs::write(src.join("main.rs"), "fn main() {}\n").unwrap();
        // Symlink inside clean writable repo pointing to external .env must NOT leak .env
        // and still keeps work_repo itself unsplit for newly created files.
        symlink(ro_repo.join(".env"), work_repo.join("alias.txt")).unwrap();
        symlink(&ro_repo, home.join("repo_link")).unwrap();
        // System TLS cert outside granted roots must remain untouched.
        std::fs::write(etc_ssl.join("ca-bundle.pem"), "CERT\n").unwrap();

        let denylist = SandboxSpec::sensitive_read_denylist_for_home(&home);
        let plan = plan_landlock_fs_anchored(
            &anchor,
            &[ro_repo.clone(), work_repo.clone()],
            std::slice::from_ref(&work_repo),
            std::slice::from_ref(&tmp),
            &denylist,
            &[],
            MAX_LAYER2_SCAN_ENTRIES,
        )
        .unwrap();

        // Layer 1 & Layer 2 secrets are never granted full read or write rules.
        for forbidden in [
            ssh,
            cargo_target.join("credentials.toml"),
            cargo_target.join("credentials.bak"),
            ro_repo.join(".env"),
            ro_repo.join("private.key"),
            home.join("repo_link"),
            home.join(".cargo"),
        ] {
            assert!(
                !plan.read_full.contains(&forbidden),
                "unexpected read_full on {}",
                forbidden.display()
            );
            assert!(
                !plan.write_full.contains(&forbidden),
                "unexpected write_full on {}",
                forbidden.display()
            );
        }

        // Split read-only ancestors receive read_dir_only (no ReadFile).
        assert!(plan.read_dir_only.contains(&anchor));
        assert!(plan.read_dir_only.contains(&home));
        assert!(plan.read_dir_only.contains(&ro_repo));
        assert!(plan.read_dir_only.contains(&cargo_target));

        // Clean writable root receives full unsplit write_full so newly created
        // files (and O_RDWR opens) remain readable immediately.
        assert!(plan.write_full.contains(&work_repo));
        assert!(!plan.write_without_read_file.contains(&work_repo));

        // Safe siblings and subdirs keep full access, and /etc/ssl stays readable.
        assert!(
            plan.read_full
                .contains(&etc_ssl.parent().unwrap().to_path_buf())
        );
        assert!(plan.read_full.contains(&cargo_target.join("config.toml")));
        assert!(plan.read_full.contains(&ro_repo.join(".env.example")));
        assert!(plan.read_full.contains(&src));
        assert!(plan.write_full.contains(&tmp));
    }

    #[test]
    fn landlock_plan_fails_closed_when_writable_root_contains_secret() {
        let root = tempfile::tempdir().unwrap();
        let anchor = std::fs::canonicalize(root.path()).unwrap();
        let repo = anchor.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join(".env"), "API_KEY=secret\n").unwrap();

        let err = plan_landlock_fs_anchored(
            &anchor,
            std::slice::from_ref(&repo),
            std::slice::from_ref(&repo),
            &[],
            &[],
            &[],
            MAX_LAYER2_SCAN_ENTRIES,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Unsupported);
        assert!(
            err.to_string()
                .contains("Landlock cannot enforce Two-Layer Secret Guard on writable root"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn landlock_plan_respects_read_only_root_under_tmp_and_exempt_package_root() {
        let root = tempfile::tempdir().unwrap();
        let anchor = std::fs::canonicalize(root.path()).unwrap();
        let tmp = anchor.join("tmp");
        let ro_mount = tmp.join("ro_workspace");
        let sibling_tmp = tmp.join("scratch");
        let system_store = anchor
            .join("home")
            .join("alice")
            .join(".local")
            .join("share")
            .join("Alan")
            .join("System Store");
        let pkg_root = system_store.join("packages").join("github-fileserver");
        let other_store = system_store.join("other-secrets");

        std::fs::create_dir_all(&ro_mount).unwrap();
        std::fs::create_dir_all(&sibling_tmp).unwrap();
        std::fs::create_dir_all(&pkg_root).unwrap();
        std::fs::create_dir_all(&other_store).unwrap();

        std::fs::write(ro_mount.join("readme.md"), "hi\n").unwrap();
        std::fs::write(ro_mount.join(".env"), "SECRET=1\n").unwrap();
        std::fs::write(pkg_root.join("run.sh"), "#!/bin/sh\n").unwrap();
        std::fs::write(other_store.join("secret.txt"), "nope\n").unwrap();

        let plan = plan_landlock_fs_anchored(
            &anchor,
            std::slice::from_ref(&ro_mount),
            &[],
            std::slice::from_ref(&tmp),
            std::slice::from_ref(&system_store),
            std::slice::from_ref(&pkg_root),
            MAX_LAYER2_SCAN_ENTRIES,
        )
        .unwrap();

        // ro_mount under /tmp must NOT receive any write rules, while sibling_tmp stays writable.
        assert!(plan.write_without_read_file.contains(&tmp));
        assert!(plan.write_full.contains(&sibling_tmp));
        assert!(!plan.write_full.contains(&ro_mount));
        assert!(!plan.write_without_read_file.contains(&ro_mount));
        assert!(!plan.write_full.contains(&ro_mount.join("readme.md")));
        assert!(plan.read_full.contains(&ro_mount.join("readme.md")));
        assert!(!plan.read_full.contains(&ro_mount.join(".env")));

        // Exempt package root is readable while surrounding System Store remains denied.
        assert!(plan.read_full.contains(&pkg_root));
        assert!(!plan.read_full.contains(&system_store));
        assert!(!plan.read_full.contains(&other_store));
    }

    #[test]
    fn landlock_plan_fails_closed_when_scan_limit_exceeded() {
        let root = tempfile::tempdir().unwrap();
        let anchor = std::fs::canonicalize(root.path()).unwrap();
        for idx in 0..8 {
            std::fs::write(anchor.join(format!("file_{idx}.txt")), "ok").unwrap();
        }
        let err = plan_landlock_fs_anchored(
            &anchor,
            std::slice::from_ref(&anchor),
            std::slice::from_ref(&anchor),
            &[],
            &[],
            &[],
            3,
        )
        .unwrap_err();
        assert!(err.to_string().contains("failing closed"));
    }

    #[test]
    fn landlock_plan_scans_external_directory_symlinks_handles_cycles_and_utf8_cargo_names() {
        let root = tempfile::tempdir().unwrap();
        let anchor = std::fs::canonicalize(root.path()).unwrap();
        let home = anchor.join("home").join("alice");
        let work_repo = home.join("work_repo");
        let external = anchor.join("external_secrets");
        let cargo_dir = home.join(".cargo");

        std::fs::create_dir_all(&work_repo).unwrap();
        std::fs::create_dir_all(&external).unwrap();
        std::fs::create_dir_all(&cargo_dir).unwrap();

        std::fs::write(external.join(".env"), "EXT_SECRET=1\n").unwrap();
        std::fs::write(external.join("safe.txt"), "ok\n").unwrap();
        // Directory symlink escaping the granted root, plus a cycle back to work_repo.
        symlink(&external, work_repo.join("linked")).unwrap();
        symlink(&work_repo, external.join("cycle_back")).unwrap();
        // Unicode filename whose 11th byte lands inside multibyte 'é' must not panic.
        let unicode_file = cargo_dir.join("0123456789é");
        std::fs::write(&unicode_file, "harmless\n").unwrap();
        std::fs::write(cargo_dir.join("credentials.toml"), "secret\n").unwrap();

        let denylist = SandboxSpec::sensitive_read_denylist_for_home(&home);
        let plan = plan_landlock_fs_anchored(
            &anchor,
            std::slice::from_ref(&work_repo),
            std::slice::from_ref(&work_repo),
            &[],
            &denylist,
            &[],
            MAX_LAYER2_SCAN_ENTRIES,
        )
        .unwrap();

        assert!(plan.write_full.contains(&work_repo));
        assert!(!plan.read_full.contains(&external));
        assert!(!plan.read_full.contains(&external.join(".env")));
        assert!(plan.read_dir_only.contains(&external));
        assert!(plan.read_full.contains(&external.join("safe.txt")));
        assert!(plan.read_full.contains(&unicode_file));
        assert!(!plan.read_full.contains(&cargo_dir.join("credentials.toml")));
    }

    #[test]
    fn reified_secret_masks_prune_nested_entries_and_skip_symlinks() {
        let root = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(root.path()).unwrap();
        let ssh = home.join(".ssh");
        let repo = home.join("repo");
        std::fs::create_dir_all(&ssh).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(ssh.join("id_ed25519.pem"), "KEY").unwrap();
        std::fs::write(repo.join(".env"), "SECRET=1").unwrap();
        std::fs::write(repo.join(".env.example"), "EXAMPLE=1").unwrap();
        std::fs::write(repo.join("real_hidden.txt"), "HIDDEN").unwrap();
        symlink(
            repo.join("real_hidden.txt"),
            repo.join("app_credentials.json"),
        )
        .unwrap();

        let denylist = SandboxSpec::sensitive_read_denylist_for_home(&home);
        let masks =
            collect_reified_secret_masks(std::slice::from_ref(&home), &denylist, &[], &[]).unwrap();

        assert!(masks.contains(&ReifiedSecretMask {
            path: ssh.clone(),
            kind: ReifiedSecretMaskKind::Directory,
        }));
        // Nested file under masked .ssh dir is pruned so over-mounting never fails.
        assert!(
            !masks
                .iter()
                .any(|mask| mask.path == ssh.join("id_ed25519.pem"))
        );
        assert!(masks.contains(&ReifiedSecretMask {
            path: repo.join(".env"),
            kind: ReifiedSecretMaskKind::File,
        }));
        assert!(
            !masks
                .iter()
                .any(|mask| mask.path == repo.join(".env.example"))
        );
        // Symlink itself is skipped while its real in-mount target IS masked.
        assert!(
            !masks
                .iter()
                .any(|mask| mask.path == repo.join("app_credentials.json"))
        );
        assert!(masks.contains(&ReifiedSecretMask {
            path: repo.join("real_hidden.txt"),
            kind: ReifiedSecretMaskKind::File,
        }));
    }
}
