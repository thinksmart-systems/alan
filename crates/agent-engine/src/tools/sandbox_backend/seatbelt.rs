//! macOS Seatbelt profile generation and path projection rules.

use crate::tools::SandboxSpec;
use crate::tools::sandbox::secret_rules::{
    canonicalize_preserving_missing_suffix, comparable_path_variants, component_matches,
    is_cargo_credentials_deny_path,
};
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

/// Generate a strict fail-closed macOS Seatbelt (SBPL) profile for a zero-authority
/// `codemode` worker subprocess.
///
/// Denies all operations by default (`(deny default)`), explicitly denies network,
/// filesystem writes, and process forking, and allows only executing and reading
/// the resolved worker executable plus minimal read-only macOS system runtime paths
/// required by `dyld` and the Rust runtime. Inherited `stdin`/`stdout`/`stderr` pipes
/// remain usable without granting any user-filesystem (`/Users`, `$HOME`, `/Volumes`,
/// `/tmp`) or network access.
pub fn codemode_worker_seatbelt_profile(worker_exe: &Path) -> String {
    let mut exe_targets = Vec::new();
    let canonical = canonical_string(worker_exe);
    exe_targets.push(canonical);
    let raw = worker_exe.display().to_string();
    if !raw.is_empty() && !exe_targets.contains(&raw) {
        exe_targets.push(raw);
    }
    if worker_exe.is_absolute()
        && let Some(resolved) = canonicalize_preserving_missing_suffix(worker_exe)
    {
        let resolved_str = resolved.display().to_string();
        if !exe_targets.contains(&resolved_str) {
            exe_targets.push(resolved_str);
        }
    }

    let mut exe_rules = String::new();
    for target in &exe_targets {
        let quoted = sbpl_quote(target);
        exe_rules.push_str(&format!(
            "(allow process-exec (literal {quoted}))\n\
             (allow file-read* (literal {quoted}))\n\
             (allow file-map-executable (literal {quoted}))\n"
        ));
    }

    format!(
        "(version 1)\n\
         (deny default)\n\
         (deny network*)\n\
         (deny file-write*)\n\
         (deny process-fork)\n\
         {exe_rules}\
         (allow file-read*\n\
           (literal \"/\")\n\
           (subpath \"/usr/lib\")\n\
           (subpath \"/System/Library\")\n\
           (subpath \"/Library/Apple\")\n\
           (subpath \"/System/Cryptexes\")\n\
           (subpath \"/System/Volumes/Preboot/Cryptexes\")\n\
           (subpath \"/private/var/db/dyld\")\n\
           (literal \"/dev/null\")\n\
           (literal \"/dev/random\")\n\
           (literal \"/dev/urandom\"))\n\
         (allow file-map-executable\n\
           (subpath \"/usr/lib\")\n\
           (subpath \"/System/Library\")\n\
           (subpath \"/Library/Apple\")\n\
           (subpath \"/System/Cryptexes\")\n\
           (subpath \"/System/Volumes/Preboot/Cryptexes\"))\n\
         (allow file-read-metadata)\n\
         (allow sysctl-read)\n\
         (allow mach-lookup (global-name \"com.apple.system.logger\"))\n\
         (allow process-info* (target self))\n\
         (allow signal (target self))\n\
         (allow file-ioctl (literal \"/dev/null\"))\n"
    )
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
    let canonical_writables: Vec<PathBuf> = writable_roots
        .iter()
        .map(|root| PathBuf::from(canonical_string(root)))
        .collect();
    let read_deny_write_blocks = ordered_read_denies
        .iter()
        .map(|target| {
            let quoted = sbpl_quote(target);
            let target_path = Path::new(target);
            let nested_exceptions = canonical_writables
                .iter()
                .filter(|writable| writable.starts_with(target_path) && writable.as_path() != target_path)
                .map(|writable| format!("(require-not (subpath {}))", sbpl_quote(&writable.display().to_string())))
                .collect::<Vec<_>>()
                .join(" ");
            let mut rule = if nested_exceptions.is_empty() {
                format!("(deny file-write* file-clone file-link (literal {quoted}) (subpath {quoted}))\n")
            } else {
                format!(
                    "(deny file-write* file-clone file-link (require-all (require-any (literal {quoted}) (subpath {quoted})) {nested_exceptions}))\n"
                )
            };
            if emitted_read_denies.get(target).copied().unwrap_or(false) {
                let regex = sbpl_regex_prefix(target);
                rule.push_str(&format!(
                    "(deny file-write* file-clone file-link (regex {regex}))\n"
                ));
            }
            rule
        })
        .collect::<String>();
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
    let protected_subpath_write_blocks =
        seatbelt_protected_subpath_write_denies(&canonical_writables);
    // Deny writes to `.git/hooks`, `.git/config`, `.agents`, and `.alan` at the
    // macOS Seatbelt kernel boundary (case-insensitively for APFS) while
    // leaving ordinary git staging/commit objects (`.git/index`, `.git/HEAD`,
    // `.git/objects`, `.git/refs`) and explicitly granted `.alan` memory roots
    // writable.
    format!(
        "(version 1)\n\
         (allow default)\n\
         {network_rule}\
         {read_denies}\
         (deny file-write*)\n\
         {write_allows}\n\
         {read_deny_write_blocks}\
         {protected_subpath_write_blocks}\
         (allow file-write-data (literal \"/dev/null\") (literal \"/dev/stdout\") (literal \"/dev/stderr\") (literal \"/dev/tty\") (literal \"/dev/dtracehelper\"))\n"
    )
}

fn seatbelt_protected_subpath_write_denies(canonical_writables: &[PathBuf]) -> String {
    let mut rules = String::new();
    let mut emitted = std::collections::BTreeSet::new();
    for writable in canonical_writables {
        let canonical = writable.display().to_string();
        if !emitted.insert(canonical.clone()) {
            continue;
        }
        let quoted = sbpl_quote(&canonical);
        // Preserve writes when the writable root itself is an explicitly
        // mounted `.alan` subtree (e.g. channel-scoped process memory).
        let writable_is_under_alan = writable.components().any(|component| {
            matches!(
                component,
                Component::Normal(name)
                    if name.to_str().is_some_and(|segment| component_matches(".alan", segment))
            )
        });
        let alan_branch = if writable_is_under_alan {
            ""
        } else {
            " (regex #\"/\\.[aA][lL][aA][nN](/|$)\")"
        };
        rules.push_str(&format!(
            "(deny file-write* file-clone file-link (require-all (subpath {quoted}) (require-any \
             (regex #\"/\\.[gG][iI][tT]/[hH][oO][oO][kK][sS](/|$)\") \
             (regex #\"/\\.[gG][iI][tT]/[cC][oO][nN][fF][iI][gG](\\.[^/]+|/|$)\") \
             (regex #\"/\\.[aA][gG][eE][nN][tT][sS](/|$)\"){alan_branch})))\n"
        ));
    }
    rules
}

/// Re-allow reading explicitly Host-staged trees (CoW workspaces, installed
/// packages, explicit fileserver data grants, and `desktopfs` discovery dirs)
/// while keeping surrounding `~/Library` and any strictly nested Alan `Host Store`
/// / `System Store` subtrees denied.
///
/// Also grants `file-read-metadata` on exact `(literal ...)` strict ancestor
/// directories of each staged root (never `file-read-data`, never `(subpath ...)`)
/// so callers such as SQLite `unixFullPathname()` can `lstat()` parent components
/// during path traversal while directory listings (`readdir`) and sibling reads
/// under denied ancestors such as `~/Library` remain kernel-denied.
pub(crate) fn seatbelt_staged_workspace_read_allows(staged_roots: &[PathBuf]) -> String {
    let mut emitted_ancestors = std::collections::BTreeSet::new();
    let mut rules = String::new();
    for root in staged_roots {
        let canonical_root_str = std::fs::canonicalize(root)
            .ok()
            .or_else(|| canonicalize_preserving_missing_suffix(root))
            .map(|resolved| resolved.display().to_string())
            .unwrap_or_else(|| root.display().to_string());
        let canonical_root = Path::new(&canonical_root_str);
        let mut strict_ancestors = Vec::new();
        let mut cursor = canonical_root.parent();
        while let Some(ancestor) = cursor {
            if ancestor.parent().is_none() || ancestor.as_os_str().is_empty() {
                break;
            }
            strict_ancestors.push(ancestor.display().to_string());
            cursor = ancestor.parent();
        }
        for ancestor in strict_ancestors.into_iter().rev() {
            if emitted_ancestors.insert(ancestor.clone()) {
                let quoted_ancestor = sbpl_quote(&ancestor);
                rules.push_str(&format!(
                    "(allow file-read-metadata (literal {quoted_ancestor}))\n"
                ));
            }
        }
        let quoted_root = sbpl_quote(&canonical_root_str);
        let nested_store_denies = staged_root_nested_store_exclusions(canonical_root);
        if nested_store_denies.is_empty() {
            rules.push_str(&format!("(allow file-read* (subpath {quoted_root}))\n"));
        } else {
            rules.push_str(&format!(
                "(allow file-read* (require-all (subpath {quoted_root}){nested_store_denies}))\n"
            ));
        }
    }
    rules
}

fn staged_root_nested_store_exclusions(canonical_root: &Path) -> String {
    let mut candidates = Vec::new();
    if canonical_root
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| component_matches("Alan", name))
    {
        for store in ["Host Store", "System Store"] {
            candidates.push(canonical_root.join(store));
        }
    }
    if let Some(data_dir) = dirs::data_dir() {
        for store in ["Host Store", "System Store"] {
            candidates.push(data_dir.join("Alan").join(store));
        }
    }
    let mut emitted = std::collections::BTreeSet::new();
    let mut clauses = String::new();
    for candidate in candidates {
        for target in read_deny_target_strings(&candidate) {
            let target_path = Path::new(&target);
            if target_path.starts_with(canonical_root)
                && target_path != canonical_root
                && emitted.insert(target.clone())
            {
                let quoted = sbpl_quote(&target);
                clauses.push_str(&format!(
                    " (require-not (literal {quoted})) (require-not (subpath {quoted}))"
                ));
            }
        }
    }
    clauses
}

/// Enforce Layer 2 filename-pattern redaction at the macOS Seatbelt kernel
/// boundary (`file-read-data`, `file-write*`, `file-clone`, `file-link`) within
/// granted Host Mount roots, ambient writable temp roots, and any symlinked
/// directory/file targets reachable from them.
///
/// Denies reading, renaming, linking, or cloning `.env`, `.env.*` (excluding
/// `.env.example`, `.env.sample`, `.env.template`), `*.pem`, `*.key`, `*.p12`,
/// and `*credentials*.json` while preserving directory listings / `stat`
/// (`file-read-metadata`) and leaving system TLS certificates outside granted
/// roots unaffected.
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
    let mut emitted_unlink_locks = std::collections::BTreeSet::new();
    let mut rules = String::new();
    let mut ambient_temp_roots = vec![
        PathBuf::from("/tmp"),
        PathBuf::from("/private/tmp"),
        PathBuf::from("/private/var/folders"),
    ];
    if let Ok(tmpdir) = std::env::var("TMPDIR")
        && !tmpdir.is_empty()
    {
        ambient_temp_roots.push(PathBuf::from(tmpdir.trim_end_matches('/')));
    }
    let home_roots = layer2_global_home_roots(read_denylist);
    let subpath_roots = roots
        .iter()
        .chain(home_roots.iter())
        .chain(ambient_temp_roots.iter())
        .chain(targets.external_symlink_dirs.iter());
    for root in subpath_roots {
        for canonical in read_deny_target_strings(root) {
            let canonical_path = Path::new(&canonical);
            if is_system_tls_cert_path(canonical_path)
                || !emitted_subpaths.insert(canonical.clone())
            {
                continue;
            }
            let quoted = sbpl_quote(&canonical);
            let tls_exclusions = system_tls_exclusions_for_ancestor(canonical_path);
            rules.push_str(&format!(
                "(deny file-read-data file-write* file-clone file-link (require-all (subpath {quoted}){tls_exclusions} (require-any \
                 (require-all (regex #\"/\\.[eE][nN][vV](\\.[^/]+)?$\") \
                 (require-not (regex #\"/\\.[eE][nN][vV]\\.([eE][xX][aA][mM][pP][lL][eE]|[sS][aA][mM][pP][lL][eE]|[tT][eE][mM][pP][lL][aA][tT][eE])$\"))) \
                 (regex #\"/[^/]*\\.([pP][eE][mM]|[kK][eE][yY]|[pP]12)$\") \
                 (regex #\"/[^/]*[cC][rR][eE][dD][eE][nN][tT][iI][aA][lL][sS][^/]*\\.[jJ][sS][oO][nN]$\"))))\n"
            ));
        }
    }
    let canonical_writables: Vec<PathBuf> = writable_roots
        .iter()
        .chain(ambient_temp_roots.iter())
        .map(|root| PathBuf::from(canonical_string(root)))
        .collect();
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
            rules.push_str(&format!(
                "(deny file-read-data file-write* file-clone file-link (literal {quoted}))\n"
            ));
        }
        // If a secret-named symlink targets a plain-named file inside a writable
        // directory, also deny renaming ancestor directories above that target so
        // `mv sub sub2 && cat sub2/plain.txt` cannot move it off its literal rule.
        let target_name_is_layer2 = secret_file
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(SandboxSpec::is_layer2_secret_filename);
        if !target_name_is_layer2 {
            emit_ancestor_unlink_locks(
                secret_file,
                &canonical_writables,
                &mut emitted_unlink_locks,
                &mut rules,
            );
        }
    }
    for unscannable in targets
        .unscannable_dirs
        .iter()
        .filter(|path| !is_system_tls_cert_prefix(path))
    {
        for canonical in read_deny_target_strings(unscannable) {
            if !emitted_literals.insert(canonical.clone()) {
                continue;
            }
            let quoted = sbpl_quote(&canonical);
            rules.push_str(&format!(
                "(deny file-read* file-write* file-clone file-link (literal {quoted}) (subpath {quoted}))\n"
            ));
        }
        emit_ancestor_unlink_locks(
            unscannable,
            &canonical_writables,
            &mut emitted_unlink_locks,
            &mut rules,
        );
    }
    Ok(rules)
}

fn emit_ancestor_unlink_locks(
    path: &Path,
    canonical_writables: &[PathBuf],
    emitted_unlink_locks: &mut std::collections::BTreeSet<String>,
    rules: &mut String,
) {
    let mut ancestor = path.parent();
    while let Some(dir) = ancestor {
        let inside_writable = canonical_writables
            .iter()
            .any(|writable| dir.starts_with(writable) && dir != writable.as_path());
        if !inside_writable {
            break;
        }
        for canonical in read_deny_target_strings(dir) {
            if emitted_unlink_locks.insert(canonical.clone()) {
                let quoted = sbpl_quote(&canonical);
                rules.push_str(&format!("(deny file-write-unlink (literal {quoted}))\n"));
            }
        }
        ancestor = dir.parent();
    }
}

const SYSTEM_TLS_ROOTS: &[&str] = &["/etc/ssl", "/private/etc/ssl", "/System/Library/OpenSSL"];

fn layer2_global_home_roots(read_denylist: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(dirs::home_dir)
    {
        roots.push(home);
    }
    // Also cover synthetic home roots inferred from `read_denylist` (e.g.
    // `<home>/.ssh`) so unmounted sibling repos under a test/override home
    // enforce the same global Layer 2 protection.
    for entry in read_denylist {
        if entry
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name == ".ssh")
            && let Some(parent) = entry.parent()
            && !parent.as_os_str().is_empty()
            && !roots.iter().any(|existing| existing == parent)
        {
            roots.push(parent.to_path_buf());
        }
    }
    roots
}

fn system_tls_exclusions_for_ancestor(path: &Path) -> String {
    let mut exclusions = String::new();
    for sys_root in SYSTEM_TLS_ROOTS {
        let sys_path = Path::new(sys_root);
        if sys_path.starts_with(path) && sys_path != path {
            exclusions.push_str(&format!(
                " (require-not (subpath {}))",
                sbpl_quote(sys_root)
            ));
        }
    }
    exclusions
}

fn is_system_tls_cert_prefix(path: &Path) -> bool {
    SYSTEM_TLS_ROOTS.iter().any(|sys_root| {
        let sys_path = Path::new(sys_root);
        sys_path.starts_with(path) || path.starts_with(sys_path)
    })
}

fn is_system_tls_cert_path(path: &Path) -> bool {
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
    if path.is_absolute()
        && let Some(resolved) = canonicalize_preserving_missing_suffix(path)
    {
        let resolved_str = resolved.display().to_string();
        if !targets.contains(&resolved_str) {
            targets.push(resolved_str);
        }
    }
    targets
}

/// Resolve a path to its canonical (symlink-free) string, falling back to the
/// lexical path when it cannot be canonicalized (e.g. it does not exist yet).
fn canonical_string(path: &Path) -> String {
    std::fs::canonicalize(path)
        .map(|resolved| resolved.display().to_string())
        .unwrap_or_else(|_| path.display().to_string())
}

#[cfg(test)]
#[path = "seatbelt_tests.rs"]
mod tests;
