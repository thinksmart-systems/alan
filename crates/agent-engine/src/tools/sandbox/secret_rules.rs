//! Single-source-of-truth Secret Guard filename/path matchers and path
//! normalization helpers shared across `sandbox` and `sandbox_backend`.
//!
//! Keeps Layer 1 `.cargo/credentials*` detection, Layer 2 secret filename
//! classification, lexical normalization, and platform-consistent component
//! case-folding in one internal module so `Sandbox`, `SandboxSpec`,
//! `path_literals`, `path_safety`, `seatbelt`, and `landlock_rules` never drift.

use std::path::{Component, Path, PathBuf};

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

/// Canonicalize `path` or, when the leaf does not exist yet, canonicalize its
/// deepest existing ancestor and re-attach the remaining relative tail.
pub(in crate::tools) fn canonicalize_preserving_missing_suffix(path: &Path) -> Option<PathBuf> {
    if let Ok(canonical) = dunce::canonicalize(path) {
        return Some(canonical);
    }
    let mut suffix = Vec::new();
    let mut current = Some(path);
    while let Some(candidate) = current {
        if let Ok(canonical_ancestor) = dunce::canonicalize(candidate) {
            let mut resolved = canonical_ancestor;
            for part in suffix.into_iter().rev() {
                resolved.push(part);
            }
            return Some(resolved);
        }
        let file_name = candidate.file_name()?;
        suffix.push(file_name.to_os_string());
        current = candidate.parent();
    }
    None
}

/// Return the lexically normalized form of `path` together with its resolved
/// canonical form (preserving any non-existent trailing suffix) when distinct.
pub(in crate::tools) fn comparable_path_variants(path: &Path) -> Vec<PathBuf> {
    let normalized = lexically_normalize_path(path);
    let mut variants = vec![normalized.clone()];
    if let Some(canonical) = canonicalize_preserving_missing_suffix(path)
        .or_else(|| canonicalize_preserving_missing_suffix(&normalized))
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
}
