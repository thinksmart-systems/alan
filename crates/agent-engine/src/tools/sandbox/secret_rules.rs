//! Single-source-of-truth Secret Guard filename/path matchers and path
//! normalization helpers shared across `sandbox` and `sandbox_backend`.
//!
//! Keeps Layer 1 `.cargo/credentials*` detection, Layer 2 secret filename
//! classification, lexical normalization, and platform-consistent component
//! case-folding in one internal module so `Sandbox`, `SandboxSpec`,
//! `path_literals`, `path_safety`, `seatbelt`, and `landlock_rules` never drift.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

const MAX_SYMLINK_HOPS: usize = 40;

/// Return `true` when `name` matches a Layer 2 secret filename pattern:
/// `.env`, `.env.*` (excluding `.env.example`, `.env.sample`, `.env.template`),
/// `*.pem`, `*.key`, `*.p12`, or `*credentials*.json`.
pub(in crate::tools) fn is_layer2_secret_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower == ".env" {
        return true;
    }
    if lower.starts_with(".env.") {
        return !matches!(
            lower.as_str(),
            ".env.example" | ".env.sample" | ".env.template"
        );
    }
    if lower.ends_with(".pem") || lower.ends_with(".key") || lower.ends_with(".p12") {
        return true;
    }
    lower.ends_with(".json") && lower.contains("credentials")
}

/// Compare two path components using host filesystem case semantics
/// (ASCII case-insensitive on macOS APFS/HFS+, exact on other platforms).
pub(in crate::tools) fn component_matches(expected: &str, actual: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        expected.eq_ignore_ascii_case(actual)
    }
    #[cfg(not(target_os = "macos"))]
    {
        expected == actual
    }
}

/// Check whether `actual` starts with `prefix` using host filesystem case
/// semantics (ASCII case-insensitive on macOS, exact on other platforms).
pub(in crate::tools) fn component_starts_with(prefix: &str, actual: &str) -> bool {
    component_bytes_starts_with(prefix.as_bytes(), actual.as_bytes())
}

/// Byte-level prefix comparison using host filesystem case semantics so raw
/// `OsStr::as_encoded_bytes()` checks (such as `.cargo/credentials*` directory
/// scans) never panic on non-UTF-8 entries and stay aligned with
/// [`component_starts_with`].
pub(in crate::tools) fn component_bytes_starts_with(prefix: &[u8], actual: &[u8]) -> bool {
    #[cfg(target_os = "macos")]
    {
        actual
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    }
    #[cfg(not(target_os = "macos"))]
    {
        actual.starts_with(prefix)
    }
}

/// Lexically normalize `.` and `..` components without touching the filesystem.
pub(in crate::tools) fn lexically_normalize_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}

#[derive(Clone)]
enum CachedMetadata {
    Symlink(PathBuf),
    NotSymlink,
    NotFound,
    Error,
}

/// Per-check memoization of filesystem lookups used while resolving paths.
/// Created fresh for each candidate check and never reused across checks, so
/// live symlink changes are always observed on the next check.
#[derive(Default)]
pub(in crate::tools) struct PathResolutionCache {
    metadata: HashMap<PathBuf, CachedMetadata>,
    canonical: HashMap<PathBuf, Option<PathBuf>>,
}

impl PathResolutionCache {
    fn metadata(&mut self, path: &Path) -> CachedMetadata {
        if let Some(cached) = self.metadata.get(path) {
            return cached.clone();
        }
        #[cfg(test)]
        record_fs_op();
        let result = match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                #[cfg(test)]
                record_fs_op();
                match std::fs::read_link(path) {
                    Ok(target) => CachedMetadata::Symlink(target),
                    Err(_) => CachedMetadata::Error,
                }
            }
            Ok(_) => CachedMetadata::NotSymlink,
            Err(err) if err.kind() == ErrorKind::NotFound => CachedMetadata::NotFound,
            Err(_) => CachedMetadata::Error,
        };
        self.metadata.insert(path.to_path_buf(), result.clone());
        result
    }

    fn canonicalize(&mut self, path: &Path) -> Option<PathBuf> {
        if let Some(cached) = self.canonical.get(path) {
            return cached.clone();
        }
        #[cfg(test)]
        record_fs_op();
        let result = dunce::canonicalize(path).ok();
        self.canonical.insert(path.to_path_buf(), result.clone());
        result
    }
}

/// Expand symlinks component-by-component (including dangling, chained, and
/// relative symlink targets) with a bounded hop count, then canonicalize the
/// deepest existing ancestor while preserving any missing trailing suffix.
///
/// Returns `None` on symlink loops or non-`NotFound` metadata errors so callers
/// fail closed.
pub(in crate::tools) fn resolve_path_expanding_symlinks(path: &Path) -> Option<PathBuf> {
    let mut cache = PathResolutionCache::default();
    resolve_path_expanding_symlinks_cached(path, &mut cache)
}

pub(in crate::tools) fn resolve_path_expanding_symlinks_cached(
    path: &Path,
    cache: &mut PathResolutionCache,
) -> Option<PathBuf> {
    let mut queue: VecDeque<Component<'_>> = path.components().collect();
    let mut owned_queue: VecDeque<OsString> = VecDeque::new();
    let mut current = PathBuf::new();

    while let Some(comp) = queue.pop_front() {
        match comp {
            Component::Prefix(prefix) => current.push(prefix.as_os_str()),
            Component::RootDir => current.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => owned_queue.push_back(OsString::from("..")),
            Component::Normal(part) => owned_queue.push_back(part.to_os_string()),
        }
    }

    let mut hops = 0usize;
    while let Some(part) = owned_queue.pop_front() {
        if part == "." {
            continue;
        }
        if part == ".." {
            if matches!(current.components().next_back(), Some(Component::Normal(_))) {
                current.pop();
            } else if !current.has_root() {
                current.push("..");
            }
            continue;
        }
        let candidate = current.join(&part);
        match cache.metadata(&candidate) {
            CachedMetadata::Symlink(target) => {
                hops += 1;
                if hops > MAX_SYMLINK_HOPS {
                    return None;
                }
                let mut expanded = Vec::new();
                for comp in target.components() {
                    match comp {
                        Component::Prefix(prefix) => {
                            current = PathBuf::from(prefix.as_os_str());
                        }
                        Component::RootDir => {
                            if current
                                .components()
                                .any(|c| matches!(c, Component::Prefix(_)))
                            {
                                current.push(comp.as_os_str());
                            } else {
                                current = PathBuf::from(comp.as_os_str());
                            }
                        }
                        Component::CurDir => {}
                        Component::ParentDir => expanded.push(OsString::from("..")),
                        Component::Normal(seg) => expanded.push(seg.to_os_string()),
                    }
                }
                for seg in expanded.into_iter().rev() {
                    owned_queue.push_front(seg);
                }
            }
            CachedMetadata::NotSymlink | CachedMetadata::NotFound => {
                current = candidate;
            }
            CachedMetadata::Error => return None,
        }
    }

    let mut suffix = Vec::new();
    let mut ancestor = current.as_path();
    loop {
        if let Some(canonical_ancestor) = cache.canonicalize(ancestor) {
            let mut resolved = canonical_ancestor;
            for part in suffix.into_iter().rev() {
                resolved.push(part);
            }
            return Some(resolved);
        }
        let Some(file_name) = ancestor.file_name() else {
            break;
        };
        suffix.push(file_name.to_os_string());
        match ancestor.parent() {
            Some(parent) if parent != ancestor => ancestor = parent,
            _ => break,
        }
    }
    Some(lexically_normalize_path(&current))
}

/// Canonicalize `path` (expanding symlinks, including dangling symlinks) or,
/// when the leaf does not exist yet, canonicalize its deepest existing ancestor
/// and re-attach the remaining relative tail.
pub(in crate::tools) fn canonicalize_preserving_missing_suffix(path: &Path) -> Option<PathBuf> {
    resolve_path_expanding_symlinks(path)
}

#[cfg(test)]
thread_local! {
    static FS_OP_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn record_fs_op() {
    FS_OP_COUNT.with(|calls| calls.set(calls.get() + 1));
}

#[cfg(test)]
pub(in crate::tools) fn reset_fs_op_count() {
    FS_OP_COUNT.with(|calls| calls.set(0));
}

#[cfg(test)]
pub(in crate::tools) fn fs_op_count() -> usize {
    FS_OP_COUNT.with(|calls| calls.get())
}

/// Return the lexically normalized form of `path` together with its resolved
/// canonical form (preserving any non-existent trailing suffix) when distinct.
pub(in crate::tools) fn comparable_path_variants(path: &Path) -> Vec<PathBuf> {
    let mut cache = PathResolutionCache::default();
    comparable_path_variants_cached(path, &mut cache)
}

pub(in crate::tools) fn comparable_path_variants_cached(
    path: &Path,
    cache: &mut PathResolutionCache,
) -> Vec<PathBuf> {
    let normalized = lexically_normalize_path(path);
    let mut variants = vec![normalized.clone()];
    if let Some(canonical) = resolve_path_expanding_symlinks_cached(path, cache)
        .or_else(|| resolve_path_expanding_symlinks_cached(&normalized, cache))
        && !variants.contains(&canonical)
    {
        variants.push(canonical);
    }
    variants
}

fn parts_match_cargo_credentials(parts: &[&str]) -> bool {
    parts.len() >= 2
        && component_matches(".cargo", parts[parts.len() - 2])
        && component_matches("credentials", parts[parts.len() - 1])
}

/// Recognize a Layer 1 `.cargo/credentials` denylist entry using host
/// filesystem case semantics so `.cargo/credentials*` wildcard matching stays
/// consistent across `Sandbox`, Seatbelt, and Landlock.
pub(in crate::tools) fn is_cargo_credentials_deny_path(deny: &Path) -> bool {
    let normalized = lexically_normalize_path(deny);
    let deny_parts: Vec<&str> = normalized
        .components()
        .filter_map(|c| match c {
            Component::Normal(part) => part.to_str(),
            _ => None,
        })
        .collect();
    parts_match_cargo_credentials(&deny_parts)
}

pub(in crate::tools) fn path_matches_read_deny_entry(
    candidate: &Path,
    deny: &Path,
    wildcard_tail: bool,
) -> bool {
    let candidate_parts: Vec<&str> = candidate
        .components()
        .filter_map(|c| match c {
            Component::Normal(part) => part.to_str(),
            _ => None,
        })
        .collect();
    let deny_parts: Vec<&str> = deny
        .components()
        .filter_map(|c| match c {
            Component::Normal(part) => part.to_str(),
            _ => None,
        })
        .collect();
    if candidate.is_absolute() != deny.is_absolute()
        || deny_parts.is_empty()
        || candidate_parts.len() < deny_parts.len()
    {
        return false;
    }
    let cargo_credentials_wildcard = wildcard_tail || parts_match_cargo_credentials(&deny_parts);
    deny_parts.iter().enumerate().all(|(idx, expected)| {
        let actual = candidate_parts[idx];
        if cargo_credentials_wildcard && idx + 1 == deny_parts.len() {
            component_starts_with(expected, actual)
        } else {
            component_matches(expected, actual)
        }
    })
}

pub(in crate::tools) fn path_matches_read_denylist(path: &Path, read_denylist: &[PathBuf]) -> bool {
    let path_variants = comparable_path_variants(path);
    read_denylist.iter().any(|deny_path| {
        let wildcard = is_cargo_credentials_deny_path(deny_path);
        let deny_variants = comparable_path_variants(deny_path);
        path_variants.iter().any(|candidate| {
            deny_variants
                .iter()
                .any(|deny| path_matches_read_deny_entry(candidate, deny, wildcard))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cargo_credentials_matcher_follows_platform_case_folding() {
        assert!(is_cargo_credentials_deny_path(Path::new(
            "/Users/alice/.cargo/credentials"
        )));
        assert!(!is_cargo_credentials_deny_path(Path::new(
            "/Users/alice/.cargo/credentials.toml"
        )));
        assert!(!is_cargo_credentials_deny_path(Path::new(
            "/Users/alice/.cargo/credentials/.."
        )));

        let upper_case = Path::new("/Users/alice/.CARGO/CREDENTIALS");
        #[cfg(target_os = "macos")]
        {
            assert!(is_cargo_credentials_deny_path(upper_case));
            assert!(component_matches(".cargo", ".CARGO"));
            assert!(component_starts_with("credentials", "Credentials.toml"));
        }
        #[cfg(not(target_os = "macos"))]
        {
            assert!(!is_cargo_credentials_deny_path(upper_case));
            assert!(!component_matches(".cargo", ".CARGO"));
            assert!(!component_starts_with("credentials", "Credentials.toml"));
        }
    }

    #[test]
    fn layer2_secret_filename_rules_cover_secrets_and_templates() {
        assert!(is_layer2_secret_filename(".env"));
        assert!(is_layer2_secret_filename(".env.local"));
        assert!(is_layer2_secret_filename("server.PEM"));
        assert!(is_layer2_secret_filename("private.key"));
        assert!(is_layer2_secret_filename("cert.p12"));
        assert!(is_layer2_secret_filename("gcp_credentials.json"));

        assert!(!is_layer2_secret_filename(".env.example"));
        assert!(!is_layer2_secret_filename(".env.sample"));
        assert!(!is_layer2_secret_filename(".env.template"));
        assert!(!is_layer2_secret_filename("config.json"));
    }

    #[cfg(unix)]
    #[test]
    fn resolve_path_expanding_symlinks_follows_dangling_and_blocks_loops() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        let root = dunce::canonicalize(dir.path()).expect("canonical root");
        let repo = root.join("repo");
        let ssh = root.join(".ssh");
        std::fs::create_dir_all(&repo).expect("repo");
        std::fs::create_dir_all(&ssh).expect("ssh");

        let dangling_ssh = repo.join("dangling_ssh");
        symlink(ssh.join("new_key"), &dangling_ssh).expect("dangling ssh symlink");
        assert_eq!(
            resolve_path_expanding_symlinks(&dangling_ssh),
            Some(ssh.join("new_key"))
        );

        let chain_hop = repo.join("hop");
        let chain_start = repo.join("start");
        symlink("../.ssh/chained_key", &chain_hop).expect("relative hop symlink");
        symlink("hop", &chain_start).expect("chain start symlink");
        assert_eq!(
            resolve_path_expanding_symlinks(&chain_start),
            Some(ssh.join("chained_key"))
        );

        let loop_a = repo.join("loop_a");
        let loop_b = repo.join("loop_b");
        symlink(&loop_b, &loop_a).expect("loop_a");
        symlink(&loop_a, &loop_b).expect("loop_b");
        assert_eq!(resolve_path_expanding_symlinks(&loop_a), None);
    }
}
