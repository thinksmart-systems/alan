//! Per-export path policy enforced inside `HostDirFs`.
//!
//! Default exports (such as `/memory`, `/lib/agents/root`, and Quartermaster
//! package trees) use [`HostDirPolicy::default`], which imposes no extra path
//! restrictions. Delegated Host Mounts construct a [`HostDirPolicy`] via
//! [`HostDirPolicy::for_host_mount`] so sensitive read exclusions and protected
//! write subpaths stay enforced at the Host file-server boundary across every
//! aP consumer.

use std::ffi::CStr;
use std::os::unix::io::IntoRawFd;
use std::path::{Component, Path, PathBuf};

use alan_ap::ErrorCode;

#[derive(Debug, Clone, PartialEq, Eq)]
struct ReadDenyRule {
    prefix: Vec<String>,
    wildcard_tail: bool,
}

/// Read-denylist, Layer 2 filename redaction, and protected-subpath write policy
/// for one `HostDirFs` export.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostDirPolicy {
    read_denied_subpaths: Vec<ReadDenyRule>,
    write_protected_components: Vec<String>,
    root_write_protected: bool,
    redact_secret_filenames: bool,
}

impl HostDirPolicy {
    /// Derive a `HostDirPolicy` for one delegated Host Mount rooted at `host_root`.
    ///
    /// - Any entry in `read_denylist` at or above `host_root` denies the entire
    ///   export (`vec![]` prefix); entries inside `host_root` are stored as
    ///   mount-relative component prefixes; entries outside `host_root` are ignored.
    /// - Any path containing a component in `write_protected_components` (or any
    ///   path inside an export whose `host_root` itself contains one) is blocked
    ///   from write, create, and remove operations while remaining readable unless
    ///   also covered by `read_denylist`.
    pub fn for_host_mount(
        host_root: &Path,
        read_denylist: &[PathBuf],
        write_protected_components: &[&str],
    ) -> Self {
        let normalized_root = lexically_normalize(host_root);
        let canonical_root = resolve_with_existing_parents(&normalized_root);

        let protected: Vec<String> = write_protected_components
            .iter()
            .filter(|component| !component.is_empty())
            .map(|component| (*component).to_string())
            .collect();
        let root_write_protected = path_has_protected_component(&canonical_root, &protected)
            || path_has_protected_component(&normalized_root, &protected);

        let mut read_denied_subpaths = Vec::new();
        for deny_path in read_denylist {
            let normalized_deny = lexically_normalize(deny_path);
            let resolved_deny = resolve_with_existing_parents(&normalized_deny);
            let wildcard_tail = is_cargo_credentials_path(&resolved_deny)
                || is_cargo_credentials_path(&normalized_deny);

            let denies_root = strip_prefix_components_with_wildcard(
                &canonical_root,
                &resolved_deny,
                wildcard_tail,
            )
            .is_some()
                || strip_prefix_components_with_wildcard(
                    &normalized_root,
                    &normalized_deny,
                    wildcard_tail,
                )
                .is_some();
            if denies_root {
                let root_rule = ReadDenyRule {
                    prefix: Vec::new(),
                    wildcard_tail: false,
                };
                if !read_denied_subpaths.contains(&root_rule) {
                    read_denied_subpaths.push(root_rule);
                }
                continue;
            }

            if let Some(subpath) = strip_prefix_components(&resolved_deny, &canonical_root)
                .or_else(|| strip_prefix_components(&normalized_deny, &normalized_root))
            {
                let rule = ReadDenyRule {
                    prefix: subpath,
                    wildcard_tail,
                };
                if !read_denied_subpaths.contains(&rule) {
                    read_denied_subpaths.push(rule);
                }
            }
        }

        debug_assert!(
            protected.iter().all(|c| !c.is_empty()),
            "write_protected_components must filter out empty entries"
        );
        Self {
            read_denied_subpaths,
            write_protected_components: protected,
            root_write_protected,
            redact_secret_filenames: true,
        }
    }

    /// Whether `rel` falls under any Layer 1 read-denied subpath.
    pub(crate) fn is_read_denied(&self, rel: &[String]) -> bool {
        self.read_denied_subpaths
            .iter()
            .any(|rule| subpath_matches_rule(rule, rel))
    }

    /// Whether `[parent_rel..., child_name]` falls under any Layer 1 read-denied subpath.
    pub(crate) fn is_child_read_denied(&self, parent_rel: &[String], child_name: &str) -> bool {
        self.read_denied_subpaths
            .iter()
            .any(|rule| child_matches_rule(rule, parent_rel, child_name))
    }

    /// Whether `rel` is subject to Layer 2 filename-pattern redaction (visible in
    /// `readdir`/`stat`, denied on `open`/`read`/`write`/`create`/`remove` with
    /// `SecretRedacted` unless a single-use read override is active).
    pub(crate) fn is_layer2_redacted(&self, rel: &[String]) -> bool {
        self.redact_secret_filenames
            && !self.is_read_denied(rel)
            && rel
                .last()
                .is_some_and(|name| crate::secret_guard::is_layer2_secret_filename(name))
    }

    /// Whether `[parent_rel..., child_name]` matches Layer 2 filename-pattern redaction.
    pub(crate) fn is_child_layer2_redacted(&self, parent_rel: &[String], child_name: &str) -> bool {
        self.redact_secret_filenames
            && !self.is_child_read_denied(parent_rel, child_name)
            && crate::secret_guard::is_layer2_secret_filename(child_name)
    }

    /// Whether writes, creates, or removes at `rel` are blocked by policy.
    pub(crate) fn is_write_protected(&self, rel: &[String]) -> bool {
        self.root_write_protected
            || self.is_read_denied(rel)
            || rel
                .iter()
                .any(|segment| self.is_protected_component(segment))
            || self.is_layer2_redacted(rel)
    }

    /// Whether creating `child_name` under `parent_rel` is blocked by policy.
    pub(crate) fn is_child_write_protected(&self, parent_rel: &[String], child_name: &str) -> bool {
        self.root_write_protected
            || self.is_child_read_denied(parent_rel, child_name)
            || self.is_protected_component(child_name)
            || parent_rel
                .iter()
                .any(|segment| self.is_protected_component(segment))
            || self.is_child_layer2_redacted(parent_rel, child_name)
    }

    pub(crate) fn check_read(&self, rel: &[String]) -> Result<(), ErrorCode> {
        if self.is_read_denied(rel) {
            Err(ErrorCode::NoAccess)
        } else {
            Ok(())
        }
    }

    pub(crate) fn check_write(&self, rel: &[String]) -> Result<(), ErrorCode> {
        if !self.is_write_protected(rel) {
            Ok(())
        } else if self.is_layer2_redacted(rel)
            && !self.root_write_protected
            && !rel
                .iter()
                .any(|segment| self.is_protected_component(segment))
        {
            Err(ErrorCode::SecretRedacted)
        } else {
            Err(ErrorCode::NoAccess)
        }
    }

    pub(crate) fn check_create(
        &self,
        parent_rel: &[String],
        child_name: &str,
    ) -> Result<(), ErrorCode> {
        if !self.is_child_write_protected(parent_rel, child_name) {
            Ok(())
        } else if self.is_child_layer2_redacted(parent_rel, child_name)
            && !self.root_write_protected
            && !self.is_protected_component(child_name)
            && !parent_rel
                .iter()
                .any(|segment| self.is_protected_component(segment))
        {
            Err(ErrorCode::SecretRedacted)
        } else {
            Err(ErrorCode::NoAccess)
        }
    }

    fn is_protected_component(&self, segment: &str) -> bool {
        self.write_protected_components
            .iter()
            .any(|protected| component_matches(protected, segment))
    }
}

pub(crate) fn directory_listing(
    file: std::fs::File,
    parent_rel: &[String],
    policy: &HostDirPolicy,
) -> Result<Vec<u8>, ErrorCode> {
    let fd = file.into_raw_fd();
    // SAFETY: fd is an owned open directory descriptor. On success fdopendir takes ownership.
    let dir = unsafe { libc::fdopendir(fd) };
    if dir.is_null() {
        // SAFETY: fdopendir failed and therefore did not take ownership of fd;
        // close it exactly once.
        unsafe {
            libc::close(fd);
        }
        return Err(ErrorCode::Io);
    }
    let mut names = Vec::new();
    loop {
        // SAFETY: dir is a non-null DIR pointer owned by this function until closedir below.
        let entry = unsafe { libc::readdir(dir) };
        if entry.is_null() {
            break;
        }
        // SAFETY: readdir returned a live dirent whose d_name field is NUL-terminated and remains
        // valid until the next readdir call.
        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
        if name.to_bytes() == b"." || name.to_bytes() == b".." {
            continue;
        }
        let entry_name = String::from_utf8_lossy(name.to_bytes()).to_string();
        if policy.is_child_read_denied(parent_rel, &entry_name) {
            continue;
        }
        names.push(entry_name);
    }
    // SAFETY: dir is still owned here and has not previously been passed to closedir.
    let close_result = unsafe { libc::closedir(dir) };
    if close_result != 0 {
        return Err(ErrorCode::Io);
    }
    names.sort();
    Ok(names.join("\n").into_bytes())
}

pub(crate) fn component_matches(expected: &str, actual: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        expected.eq_ignore_ascii_case(actual)
    }
    #[cfg(not(target_os = "macos"))]
    {
        expected == actual
    }
}

fn component_starts_with(prefix: &str, actual: &str) -> bool {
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

/// Recognize an absolute Layer 1 `.cargo/credentials` entry before mount-root
/// stripping so mounting `~/.cargo` directly preserves `.cargo/credentials*`.
fn is_cargo_credentials_path(path: &Path) -> bool {
    let Some(parts) = absolute_normal_components(path) else {
        return false;
    };
    parts.len() >= 2
        && component_matches(".cargo", &parts[parts.len() - 2])
        && component_matches("credentials", &parts[parts.len() - 1])
}

fn subpath_matches_rule(rule: &ReadDenyRule, rel: &[String]) -> bool {
    if rel.len() < rule.prefix.len() {
        return false;
    }
    rule.prefix.iter().enumerate().all(|(idx, denied)| {
        let actual = rel[idx].as_str();
        if rule.wildcard_tail && idx + 1 == rule.prefix.len() {
            component_starts_with(denied, actual)
        } else {
            component_matches(denied, actual)
        }
    })
}

fn child_matches_rule(rule: &ReadDenyRule, parent_rel: &[String], child_name: &str) -> bool {
    if rule.prefix.len() > parent_rel.len() + 1 {
        return false;
    }
    rule.prefix.iter().enumerate().all(|(idx, denied)| {
        let candidate = if idx < parent_rel.len() {
            parent_rel[idx].as_str()
        } else {
            child_name
        };
        if rule.wildcard_tail && idx + 1 == rule.prefix.len() {
            component_starts_with(denied, candidate)
        } else {
            component_matches(denied, candidate)
        }
    })
}

fn path_has_protected_component(path: &Path, protected: &[String]) -> bool {
    path.components().any(|component| {
        let Component::Normal(part) = component else {
            return false;
        };
        part.to_str().is_some_and(|candidate| {
            protected
                .iter()
                .any(|item| component_matches(item, candidate))
        })
    })
}

fn lexically_normalize(path: &Path) -> PathBuf {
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

fn resolve_with_existing_parents(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    let mut tail = Vec::new();
    let mut current = path;
    while let Some(parent) = current.parent() {
        if let Some(name) = current.file_name() {
            tail.push(name.to_os_string());
        }
        if let Ok(mut canonical_parent) = std::fs::canonicalize(parent) {
            for part in tail.into_iter().rev() {
                canonical_parent.push(part);
            }
            return canonical_parent;
        }
        current = parent;
    }
    path.to_path_buf()
}

fn absolute_normal_components(path: &Path) -> Option<Vec<String>> {
    if !path.is_absolute() {
        return None;
    }
    let mut components = Vec::new();
    for component in path.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(part) => components.push(part.to_str()?.to_string()),
            Component::ParentDir | Component::Prefix(_) => return None,
        }
    }
    Some(components)
}

fn strip_prefix_components(path: &Path, base: &Path) -> Option<Vec<String>> {
    strip_prefix_components_with_wildcard(path, base, false)
}

fn strip_prefix_components_with_wildcard(
    path: &Path,
    base: &Path,
    wildcard_tail: bool,
) -> Option<Vec<String>> {
    let path_parts = absolute_normal_components(path)?;
    let base_parts = absolute_normal_components(base)?;
    if path_parts.len() < base_parts.len() {
        return None;
    }
    if base_parts.iter().enumerate().all(|(idx, b)| {
        let p = &path_parts[idx];
        if wildcard_tail && idx + 1 == base_parts.len() {
            component_starts_with(b, p)
        } else {
            component_matches(b, p)
        }
    }) {
        Some(path_parts[base_parts.len()..].to_vec())
    } else {
        None
    }
}

#[cfg(test)]
mod mutant_tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn strip_prefix_returns_empty_vec_on_exact_match() {
        assert_eq!(
            strip_prefix_components(Path::new("/a/b"), Path::new("/a/b")),
            Some(Vec::new())
        );
        assert_eq!(
            strip_prefix_components(Path::new("/a"), Path::new("/a/b")),
            None
        );
    }

    #[test]
    fn resolve_with_existing_parents_canonicalizes_missing_child_under_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = dir.path().join("link");
        symlink(&real, &link).unwrap();

        let expected = std::fs::canonicalize(&real).unwrap().join("future.txt");
        assert_eq!(
            resolve_with_existing_parents(&link.join("future.txt")),
            expected
        );
    }

    #[test]
    fn is_child_read_denied_matches_shorter_denied_ancestor_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let policy = HostDirPolicy::for_host_mount(dir.path(), &[dir.path().join("secret")], &[]);
        assert!(policy.is_child_read_denied(&["secret".into(), "nested".into()], "leaf.txt"));
        assert!(!policy.is_child_read_denied(&["public".into()], "leaf.txt"));
    }

    #[test]
    fn symlink_root_honors_both_canonical_and_lexical_policy_checks() {
        let dir = tempfile::tempdir().unwrap();
        let real_protected = dir.path().join(".git").join("work");
        std::fs::create_dir_all(&real_protected).unwrap();
        let plain_alias = dir.path().join("alias_work");
        symlink(&real_protected, &plain_alias).unwrap();

        let p_canonical = HostDirPolicy::for_host_mount(&plain_alias, &[], &[".git"]);
        assert!(p_canonical.is_write_protected(&[]));

        let plain_real = dir.path().join("plain_real");
        std::fs::create_dir_all(&plain_real).unwrap();
        let git_alias = dir.path().join(".git").join("link_plain");
        symlink(&plain_real, &git_alias).unwrap();

        let p_lexical = HostDirPolicy::for_host_mount(&git_alias, &[], &[".git"]);
        assert!(p_lexical.is_write_protected(&[]));

        let deny_via_canonical =
            HostDirPolicy::for_host_mount(&plain_alias, std::slice::from_ref(&real_protected), &[]);
        assert!(deny_via_canonical.is_read_denied(&[]));

        let deny_strict_ancestor = HostDirPolicy::for_host_mount(
            &plain_alias,
            &[real_protected.parent().unwrap().to_path_buf()],
            &[],
        );
        assert!(deny_strict_ancestor.is_read_denied(&[]));
    }
}
