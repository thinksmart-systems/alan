//! macOS Seatbelt profile generation and path projection rules.

use crate::tools::SandboxSpec;
use std::path::{Component, Path, PathBuf};

/// Explicit read-only roots override shared temporary-directory write allowances.
pub(crate) fn seatbelt_read_only(spec: &SandboxSpec) -> String {
    spec.readable_roots
        .iter()
        .filter(|root| !spec.writable_roots.contains(root))
        .map(|root| {
            let exceptions = spec
                .writable_roots
                .iter()
                .filter(|writable| writable.starts_with(root))
                .map(|writable| {
                    format!(
                        "(require-not (subpath {}))",
                        sbpl_quote(&canonical_string(writable))
                    )
                })
                .collect::<Vec<_>>()
                .join(" ");
            format!(
                "(deny file-write* (require-all (subpath {}) {exceptions}))\n",
                sbpl_quote(&canonical_string(root))
            )
        })
        .collect()
}

/// Generate a macOS Seatbelt (SBPL) profile that confines filesystem writes to
/// writable roots (plus the temp dir) and denies outbound network.
///
/// Uses an allow-by-default base then denies the two effects we care about
/// (network and out-of-host_mount writes) and re-allows writes to the host_mount
/// and temp locations. This keeps process exec, dynamic linking, and reads
/// working while still blocking network and writes that escape writable roots —
/// which is what the auto-approve boundary relies on.
pub fn seatbelt_profile(
    writable_roots: &[PathBuf],
    read_denylist: &[PathBuf],
    allow_network: bool,
) -> String {
    let network_rule = if allow_network {
        ""
    } else {
        "(deny network*)\n"
    };
    seatbelt_profile_with_network_rule(writable_roots, read_denylist, network_rule)
}

/// Generate a macOS Seatbelt (SBPL) profile that confines filesystem writes to
/// writable roots (plus the temp dir) and allows outbound TCP only to `127.0.0.1:<proxy_port>`.
pub fn seatbelt_profile_for_loopback_proxy(
    writable_roots: &[PathBuf],
    read_denylist: &[PathBuf],
    proxy_port: u16,
) -> String {
    let network_rule = format!(
        "(deny network*)\n(allow network-outbound (remote tcp \"localhost:{proxy_port}\"))\n"
    );
    seatbelt_profile_with_network_rule(writable_roots, read_denylist, &network_rule)
}

fn seatbelt_profile_with_network_rule(
    writable_roots: &[PathBuf],
    read_denylist: &[PathBuf],
    network_rule: &str,
) -> String {
    // sandbox-exec evaluates real (symlink-resolved) paths, so the subpath
    // rules must use canonical paths (e.g. /var -> /private/var on macOS).
    let tmpdir = std::env::var("TMPDIR").ok();
    let mut writable = writable_roots
        .iter()
        .map(|root| sbpl_quote(&canonical_string(root)))
        .collect::<Vec<_>>();
    writable.extend([
        sbpl_quote("/tmp"),
        sbpl_quote("/private/tmp"),
        sbpl_quote("/private/var/folders"),
    ]);
    if let Some(tmpdir) = tmpdir.as_deref().filter(|value| !value.is_empty()) {
        writable.push(sbpl_quote(
            canonical_string(Path::new(tmpdir.trim_end_matches('/'))).as_str(),
        ));
    }
    let write_allows = writable
        .iter()
        .map(|path| format!("(allow file-write* (subpath {path}))"))
        .collect::<Vec<_>>()
        .join("\n");
    let read_denylist = read_denylist_excluding_writable_roots(read_denylist, writable_roots);
    // Preserve wildcard metadata from each original deny entry before canonicalizing
    // symlinks (e.g. `~/.cargo -> ~/dotfiles/cargo_home`) so `.cargo/credentials*`
    // still emits a regex rule on the resolved target path.
    let mut emitted_read_denies = std::collections::BTreeMap::<String, bool>::new();
    let mut ordered_read_denies = Vec::new();
    for path in &read_denylist {
        let wildcard = is_cargo_credentials_deny_path(path);
        for target in read_deny_target_strings(path) {
            let entry_wildcard = wildcard || is_cargo_credentials_deny_path(Path::new(&target));
            match emitted_read_denies.entry(target.clone()) {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    slot.insert(entry_wildcard);
                    ordered_read_denies.push(target);
                }
                std::collections::btree_map::Entry::Occupied(mut slot) => {
                    if entry_wildcard {
                        *slot.get_mut() = true;
                    }
                }
            }
        }
    }
    let read_denies = ordered_read_denies
        .into_iter()
        .map(|target| {
            let quoted = sbpl_quote(&target);
            let mut rule = format!("(deny file-read* (literal {quoted}) (subpath {quoted}))\n");
            if emitted_read_denies.get(&target).copied().unwrap_or(false) {
                let regex = sbpl_regex_prefix(&target);
                rule.push_str(&format!("(deny file-read* (regex {regex}))\n"));
            }
            rule
        })
        .collect::<String>();
    // NOTE: we do NOT kernel-deny the protected subpaths (`.git`/`.alan`/
    // `.agents`). The kernel cannot distinguish a tool's tampering from the
    // legitimate program-internal writes those dirs are designed for — denying
    // `.git` breaks `git` itself (init/add/commit all write `.git`), and denying
    // `.alan` breaks the agent's channel-scoped Memory Store. Protected-subpath
    // tampering is instead blocked by the path-guard parser (direct +
    // shell-wrapper-nested path writes), which leaves program-internal writes
    // (git porcelain, memory) intact.
    // The OS sandbox's role here is the host_mount + network boundary.
    format!(
        "(version 1)\n\
         (allow default)\n\
         {network_rule}\
         {read_denies}\
         (deny file-write*)\n\
         {write_allows}\n\
         (allow file-write-data (literal \"/dev/null\") (literal \"/dev/stdout\") (literal \"/dev/stderr\") (literal \"/dev/tty\") (literal \"/dev/dtracehelper\"))\n"
    )
}

/// Re-allow reading explicitly Host-staged CoW workspace trees located under
/// System Store `workspaces/` while keeping all surrounding `~/Library` and
/// `System Store` paths denied.
pub(crate) fn seatbelt_staged_workspace_read_allows(staged_roots: &[PathBuf]) -> String {
    staged_roots
        .iter()
        .map(|root| {
            let root = sbpl_quote(&canonical_string(root));
            format!("(allow file-read* (subpath {root}))\n")
        })
        .collect()
}

/// Enforce Layer 2 filename-pattern redaction at the macOS Seatbelt kernel
/// boundary (`file-read-data`) within granted Host Mount roots and any
/// symlinked directory/file targets reachable from them.
///
/// Denies reading `.env`, `.env.*` (excluding `.env.example`, `.env.sample`,
/// `.env.template`), `*.pem`, `*.key`, `*.p12`, and `*credentials*.json`
/// while preserving directory listings / `stat` (`file-read-metadata`) and
/// leaving system TLS certificates outside granted roots unaffected.
pub(crate) fn seatbelt_layer2_secret_read_denies(
    roots: &[PathBuf],
    read_denylist: &[PathBuf],
    writable_roots: &[PathBuf],
    exempt_read_roots: &[PathBuf],
) -> std::io::Result<String> {
    let targets = super::landlock_rules::collect_layer2_seatbelt_targets(
        roots,
        read_denylist,
        writable_roots,
        exempt_read_roots,
    )?;
    let mut emitted_subpaths = std::collections::BTreeSet::new();
    let mut emitted_literals = std::collections::BTreeSet::new();
    let mut rules = String::new();
    let subpath_roots = roots.iter().chain(
        targets
            .external_symlink_dirs
            .iter()
            .filter(|dir| !is_system_tls_cert_prefix(dir)),
    );
    for root in subpath_roots {
        for canonical in read_deny_target_strings(root) {
            if !emitted_subpaths.insert(canonical.clone()) {
                continue;
            }
            let quoted = sbpl_quote(&canonical);
            rules.push_str(&format!(
                "(deny file-read-data (require-all (subpath {quoted}) (require-any \
                 (require-all (regex #\"/\\.[eE][nN][vV](\\.[^/]+)?$\") \
                 (require-not (regex #\"/\\.[eE][nN][vV]\\.([eE][xX][aA][mM][pP][lL][eE]|[sS][aA][mM][pP][lL][eE]|[tT][eE][mM][pP][lL][aA][tT][eE])$\"))) \
                 (regex #\"/[^/]*\\.([pP][eE][mM]|[kK][eE][yY]|[pP]12)$\") \
                 (regex #\"/[^/]*[cC][rR][eE][dD][eE][nN][tT][iI][aA][lL][sS][^/]*\\.[jJ][sS][oO][nN]$\"))))\n"
            ));
        }
    }
    for secret_file in targets
        .literal_secret_files
        .iter()
        .filter(|path| !is_system_tls_cert_path(path))
    {
        for canonical in read_deny_target_strings(secret_file) {
            if !emitted_literals.insert(canonical.clone()) {
                continue;
            }
            let quoted = sbpl_quote(&canonical);
            rules.push_str(&format!("(deny file-read-data (literal {quoted}))\n"));
        }
    }
    Ok(rules)
}

fn is_system_tls_cert_prefix(path: &Path) -> bool {
    const SYSTEM_TLS_ROOTS: &[&str] = &["/etc/ssl", "/private/etc/ssl", "/System/Library/OpenSSL"];
    SYSTEM_TLS_ROOTS.iter().any(|sys_root| {
        let sys_path = Path::new(sys_root);
        sys_path.starts_with(path) || path.starts_with(sys_path)
    })
}

fn is_system_tls_cert_path(path: &Path) -> bool {
    const SYSTEM_TLS_ROOTS: &[&str] = &["/etc/ssl", "/private/etc/ssl", "/System/Library/OpenSSL"];
    SYSTEM_TLS_ROOTS
        .iter()
        .any(|sys_root| path.starts_with(Path::new(sys_root)))
}

/// Deny inactive grant backing while preserving authority inside active roots.
/// Explicit deny rules also override the shared temporary-directory write allow.
pub(crate) fn seatbelt_host_mount_exclusions(
    excluded_roots: &[PathBuf],
    active_roots: &[PathBuf],
) -> String {
    let exceptions = active_roots
        .iter()
        .map(|root| {
            format!(
                "(require-not (subpath {}))",
                sbpl_quote(&canonical_string(root))
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    excluded_roots
        .iter()
        .map(|root| {
            let root = sbpl_quote(&canonical_string(root));
            format!("(deny file-read* file-write* (require-all (subpath {root}) {exceptions}))\n")
        })
        .collect()
}

pub(crate) fn read_denylist_excluding_writable_roots(
    read_denylist: &[PathBuf],
    writable_roots: &[PathBuf],
) -> Vec<PathBuf> {
    read_denylist
        .iter()
        .filter(|deny_path| !read_deny_matches_any_writable_root(deny_path, writable_roots))
        .cloned()
        .collect()
}

fn read_deny_matches_any_writable_root(deny_path: &Path, writable_roots: &[PathBuf]) -> bool {
    let deny_variants = comparable_path_variants(deny_path);
    writable_roots.iter().any(|writable_root| {
        let writable_variants = comparable_path_variants(writable_root);
        deny_variants
            .iter()
            .any(|deny| writable_variants.iter().any(|writable| writable == deny))
    })
}

/// Quote a path for inclusion in an SBPL literal/subpath form.
fn sbpl_quote(path: &str) -> String {
    format!("\"{}\"", path.replace('\\', "\\\\").replace('"', "\\\""))
}

pub(super) fn is_cargo_credentials_deny_path(path: &Path) -> bool {
    let mut parts = path
        .components()
        .rev()
        .filter_map(|component| match component {
            Component::Normal(part) => part.to_str(),
            _ => None,
        });
    matches!(
        (parts.next(), parts.next()),
        (Some(file), Some(dir))
            if file.eq_ignore_ascii_case("credentials") && dir.eq_ignore_ascii_case(".cargo")
    )
}

/// Format an anchored, ASCII-case-folded SBPL POSIX ERE literal matching
/// `prefix*` (e.g. `.cargo/credentials*`). SBPL `(regex ...)` is case-sensitive
/// even on case-insensitive macOS APFS, so ASCII letters are folded as `[aA]`.
fn sbpl_regex_prefix(prefix: &str) -> String {
    let mut escaped = String::with_capacity(prefix.len() * 4 + 8);
    escaped.push_str("#\"^");
    for ch in prefix.chars() {
        if ch.is_ascii_alphabetic() {
            escaped.push('[');
            escaped.push(ch.to_ascii_lowercase());
            escaped.push(ch.to_ascii_uppercase());
            escaped.push(']');
        } else {
            if matches!(
                ch,
                '\\' | '.'
                    | '+'
                    | '*'
                    | '?'
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '^'
                    | '$'
                    | '|'
                    | '"'
            ) {
                escaped.push('\\');
            }
            escaped.push(ch);
        }
    }
    escaped.push('"');
    escaped
}

/// Collect canonicalized read-deny target path strings, including existing-parent
/// symlink resolution (e.g. `/var` -> `/private/var` on macOS when the target leaf
/// does not exist yet) without dropping the uncanonicalized form.
fn read_deny_target_strings(path: &Path) -> Vec<String> {
    let mut targets = vec![canonical_string(path)];
    if let Some(resolved) = canonicalize_with_existing_parents(path) {
        let resolved_str = resolved.display().to_string();
        if !targets.contains(&resolved_str) {
            targets.push(resolved_str);
        }
    }
    targets
}

fn canonicalize_with_existing_parents(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    if let Ok(resolved) = std::fs::canonicalize(path) {
        return Some(resolved);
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
            return Some(canonical_parent);
        }
        current = parent;
    }
    None
}

/// Resolve a path to its canonical (symlink-free) string, falling back to the
/// lexical path when it cannot be canonicalized (e.g. it does not exist yet).
fn canonical_string(path: &Path) -> String {
    std::fs::canonicalize(path)
        .map(|resolved| resolved.display().to_string())
        .unwrap_or_else(|_| path.display().to_string())
}

fn comparable_path_variants(path: &Path) -> Vec<PathBuf> {
    let mut variants = vec![lexically_normalize_path(path)];
    if let Ok(canonical) = std::fs::canonicalize(path)
        && !variants.contains(&canonical)
    {
        variants.push(canonical);
    }
    variants
}

fn lexically_normalize_path(path: &Path) -> PathBuf {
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

#[cfg(test)]
#[path = "seatbelt_tests.rs"]
mod tests;
