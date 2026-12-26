//! Fast, pruned, cached Layer 2 target discovery for macOS Seatbelt.
//!
//! macOS Seatbelt enforces Layer 2 filename patterns dynamically via SBPL regex
//! rules across mounted roots, `$HOME`, ambient temp dirs, and external symlink
//! targets. This scanner therefore does not enumerate regular non-secret files
//! against the scan budget; it discovers only external directory symlinks,
//! symlink-resolved Layer 2 secret files, and unreadable/unvisited directories
//! (fail-closed), pruning heavy generated/VCS/toolchain trees and caching
//! results with directory metadata validation.

use std::collections::{BTreeSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use super::landlock_rules::{
    Layer2SeatbeltTargets, canonical_existing_set, collect_layer1_exclusions,
    deduplicate_ancestor_roots, is_layer2_path_name, is_path_covered_by, is_pruned_heavy_dir_name,
};

/// Upper bound on directories and symlinks visited during a Seatbelt scan.
/// Regular non-symlink files do not consume this budget; any unvisited frontier
/// directories remaining when the budget is reached are recorded fail-closed in
/// `unscannable_dirs` rather than bricking `bash`.
pub(super) const MAX_SEATBELT_SCAN_NODES: usize = 50_000;

const MAX_FINGERPRINTED_DIRS: usize = 2_048;
const LARGE_TREE_CACHE_TTL: Duration = Duration::from_secs(5);
const MAX_CACHE_ENTRIES: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
struct SeatbeltScanCacheKey {
    roots: Vec<PathBuf>,
    read_denylist: Vec<PathBuf>,
    writable_roots: Vec<PathBuf>,
    exempt_read_roots: Vec<PathBuf>,
    max_scan_nodes: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DirFingerprint {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    mode: u32,
    #[cfg(unix)]
    nlink: u64,
    #[cfg(unix)]
    size: u64,
    #[cfg(unix)]
    mtime: i64,
    #[cfg(unix)]
    mtime_nsec: i64,
    #[cfg(unix)]
    ctime: i64,
    #[cfg(unix)]
    ctime_nsec: i64,
    #[cfg(not(unix))]
    modified_secs: u64,
    #[cfg(not(unix))]
    modified_nanos: u32,
}

#[derive(Debug, Clone)]
enum CacheValidation {
    ExactDirs(Vec<(PathBuf, DirFingerprint)>),
    RootsWithTtl {
        roots: Vec<(PathBuf, DirFingerprint)>,
        expires_at: Instant,
    },
}

impl CacheValidation {
    fn is_valid(&self) -> bool {
        match self {
            Self::ExactDirs(entries) => entries
                .iter()
                .all(|(path, fp)| dir_fingerprint(path).is_some_and(|current| current == *fp)),
            Self::RootsWithTtl { roots, expires_at } => {
                Instant::now() < *expires_at
                    && roots.iter().all(|(path, fp)| {
                        dir_fingerprint(path).is_some_and(|current| current == *fp)
                    })
            }
        }
    }
}

#[derive(Debug, Clone)]
struct CachedSeatbeltScan {
    key: SeatbeltScanCacheKey,
    validation: CacheValidation,
    targets: Layer2SeatbeltTargets,
}

static SEATBELT_SCAN_CACHE: LazyLock<Mutex<Vec<CachedSeatbeltScan>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

pub(super) fn collect_layer2_seatbelt_targets(
    roots: &[PathBuf],
    read_denylist: &[PathBuf],
    writable_roots: &[PathBuf],
    exempt_read_roots: &[PathBuf],
) -> io::Result<Layer2SeatbeltTargets> {
    collect_layer2_seatbelt_targets_with_limit(
        roots,
        read_denylist,
        writable_roots,
        exempt_read_roots,
        MAX_SEATBELT_SCAN_NODES,
    )
}

pub(super) fn collect_layer2_seatbelt_targets_with_limit(
    roots: &[PathBuf],
    read_denylist: &[PathBuf],
    writable_roots: &[PathBuf],
    exempt_read_roots: &[PathBuf],
    max_scan_nodes: usize,
) -> io::Result<Layer2SeatbeltTargets> {
    let initial_roots = canonical_existing_set(roots);
    let deduped_roots = deduplicate_ancestor_roots(initial_roots.clone());
    let canonical_exempt = canonical_existing_set(exempt_read_roots);
    let key = SeatbeltScanCacheKey {
        roots: deduped_roots.clone(),
        read_denylist: read_denylist.to_vec(),
        writable_roots: writable_roots.to_vec(),
        exempt_read_roots: canonical_exempt.iter().cloned().collect(),
        max_scan_nodes,
    };

    if let Ok(cache) = SEATBELT_SCAN_CACHE.lock()
        && let Some(hit) = cache.iter().find(|entry| entry.key == key)
        && hit.validation.is_valid()
    {
        return Ok(hit.targets.clone());
    }

    let (targets, validation) = scan_seatbelt_targets_uncached(
        &initial_roots,
        &deduped_roots,
        read_denylist,
        writable_roots,
        &canonical_exempt,
        max_scan_nodes,
    );

    if let Some(validation) = validation
        && let Ok(mut cache) = SEATBELT_SCAN_CACHE.lock()
    {
        cache.retain(|entry| entry.key != key);
        if cache.len() >= MAX_CACHE_ENTRIES {
            cache.remove(0);
        }
        cache.push(CachedSeatbeltScan {
            key,
            validation,
            targets: targets.clone(),
        });
    }

    Ok(targets)
}

fn scan_seatbelt_targets_uncached(
    initial_roots: &BTreeSet<PathBuf>,
    deduped_roots: &[PathBuf],
    read_denylist: &[PathBuf],
    writable_roots: &[PathBuf],
    canonical_exempt: &BTreeSet<PathBuf>,
    max_scan_nodes: usize,
) -> (Layer2SeatbeltTargets, Option<CacheValidation>) {
    let layer1 = collect_layer1_exclusions(read_denylist, writable_roots);
    let mut targets = Layer2SeatbeltTargets::default();
    let mut visited_dirs = BTreeSet::new();
    let mut queue = VecDeque::new();
    let mut nodes_scanned = 0usize;
    let mut has_broken_symlink = false;

    for root in deduped_roots {
        let Ok(meta) = std::fs::symlink_metadata(root) else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        if visited_dirs.insert(root.clone()) {
            queue.push_back(root.clone());
        }
    }

    'bfs: while let Some(dir) = queue.pop_front() {
        if is_path_covered_by(&dir, &layer1) && !overlaps_exempt(&dir, canonical_exempt) {
            continue;
        }
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => {
                targets.unscannable_dirs.insert(dir);
                continue;
            }
        };
        for entry_res in entries {
            let Ok(entry) = entry_res else {
                targets.unscannable_dirs.insert(dir);
                continue 'bfs;
            };
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                targets.unscannable_dirs.insert(path);
                continue;
            };
            if file_type.is_symlink() {
                nodes_scanned = nodes_scanned.saturating_add(1);
                if nodes_scanned > max_scan_nodes {
                    // Fail closed on `dir` itself so remaining unread sibling
                    // entries in this `read_dir` iterator cannot escape scanning,
                    // plus the symlink target and every queued frontier dir.
                    targets.unscannable_dirs.insert(dir);
                    if let Ok(target) = std::fs::canonicalize(&path) {
                        targets.unscannable_dirs.insert(target);
                    }
                    drain_unvisited_frontier(&mut queue, &mut targets.unscannable_dirs);
                    break 'bfs;
                }
                let name_is_secret = is_layer2_path_name(&path);
                match std::fs::canonicalize(&path) {
                    Ok(target) => {
                        if target.is_dir() {
                            let allowed = !is_path_covered_by(&target, &layer1)
                                || overlaps_exempt(&target, canonical_exempt);
                            if allowed {
                                if !is_path_covered_by(&target, initial_roots) {
                                    targets.external_symlink_dirs.insert(target.clone());
                                }
                                if visited_dirs.insert(target.clone()) {
                                    queue.push_back(target);
                                }
                            }
                        } else if name_is_secret || is_layer2_path_name(&target) {
                            targets.literal_secret_files.insert(target);
                        }
                    }
                    Err(_) => {
                        has_broken_symlink = true;
                    }
                }
            } else if file_type.is_dir() {
                if is_pruned_seatbelt_dir(&path, initial_roots, canonical_exempt) {
                    continue;
                }
                if is_path_covered_by(&path, &layer1) && !overlaps_exempt(&path, canonical_exempt) {
                    continue;
                }
                nodes_scanned = nodes_scanned.saturating_add(1);
                if nodes_scanned > max_scan_nodes {
                    // Fail closed on `dir` itself (covering `path` and all
                    // remaining unread entries in `dir`) plus the queued frontier.
                    targets.unscannable_dirs.insert(dir);
                    targets.unscannable_dirs.insert(path);
                    drain_unvisited_frontier(&mut queue, &mut targets.unscannable_dirs);
                    break 'bfs;
                }
                if visited_dirs.insert(path.clone()) {
                    queue.push_back(path);
                }
            }
            // Regular non-symlink files are enforced dynamically by Seatbelt's
            // SBPL filename regex rules; do not stat or count them here.
        }
    }

    let validation = if has_broken_symlink {
        None
    } else if visited_dirs.len() <= MAX_FINGERPRINTED_DIRS {
        visited_dirs
            .iter()
            .map(|dir| dir_fingerprint(dir).map(|fp| (dir.clone(), fp)))
            .collect::<Option<Vec<_>>>()
            .map(CacheValidation::ExactDirs)
    } else {
        deduped_roots
            .iter()
            .map(|dir| dir_fingerprint(dir).map(|fp| (dir.clone(), fp)))
            .collect::<Option<Vec<_>>>()
            .map(|roots| CacheValidation::RootsWithTtl {
                roots,
                expires_at: Instant::now() + LARGE_TREE_CACHE_TTL,
            })
    };

    (targets, validation)
}

fn drain_unvisited_frontier(queue: &mut VecDeque<PathBuf>, unscannable: &mut BTreeSet<PathBuf>) {
    while let Some(pending) = queue.pop_front() {
        unscannable.insert(pending);
    }
}

fn overlaps_exempt(path: &Path, canonical_exempt: &BTreeSet<PathBuf>) -> bool {
    canonical_exempt
        .iter()
        .any(|exempt| exempt.starts_with(path) || path.starts_with(exempt))
}

fn is_pruned_seatbelt_dir(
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
    name == ".cargo" || is_pruned_heavy_dir_name(name)
}

fn dir_fingerprint(path: &Path) -> Option<DirFingerprint> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(DirFingerprint {
            dev: meta.dev(),
            ino: meta.ino(),
            mode: meta.mode(),
            nlink: meta.nlink(),
            size: meta.size(),
            mtime: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
            ctime: meta.ctime(),
            ctime_nsec: meta.ctime_nsec(),
        })
    }
    #[cfg(not(unix))]
    {
        let modified = meta
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?;
        Some(DirFingerprint {
            modified_secs: modified.as_secs(),
            modified_nanos: modified.subsec_nanos(),
        })
    }
}
