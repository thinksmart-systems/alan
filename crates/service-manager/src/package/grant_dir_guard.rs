//! Fail-closed validation for explicit user-approved Quartermaster `fileserver`
//! host directory grants (`--grant-dir <path>[:ro|:rw]`).
//!
//! Personal Root's ADR-0073 Two-Layer Secret Guard continues to exclude all of
//! `~/Library/` from `/mnt/workstation`. This guard runs at BOTH `alan q enable`
//! (`PackageService::bind_for_root`) and `prepare_fileserver_launch_grant`,
//! permitting only concrete non-sensitive directories (such as a user project
//! directory or a specific app-data subtree like
//! `~/Library/Application Support/app.slowpage.reader`,
//! `~/Library/Application Support/M3`, or `~/Library/Caches/Cadio/run`) while
//! rejecting home root, `~/Library` itself, OS roots, Alan stores, and all
//! Layer 1 credential roots.

use std::path::{Component, Path, PathBuf};

use alan_agent_engine::tools::SandboxSpec;
use alan_hostfs::{
    HostDirPolicy, PathClass, component_matches, is_cargo_credentials_path,
    path_matches_layer1_deny_entry, resolve_with_existing_parents,
};
use anyhow::{Context, Result, bail, ensure};

use crate::host_mount::is_unambiguous_layer1_relative_components;

/// Exact broad OS directories that may never be granted directly (specific safe
/// user subdirectories underneath `/Users`, `/home`, `/tmp`, or macOS
/// `/private/var/folders` remain grantable).
const FORBIDDEN_EXACT_SYSTEM_ROOTS: &[&str] = &[
    "/",
    "/Users",
    "/home",
    "/var",
    "/private/var",
    "/tmp",
    "/private/tmp",
    "/Volumes",
    "/usr",
    "/opt",
    "/Library",
];

/// OS directory trees that may never be granted (neither root nor descendants).
const FORBIDDEN_SYSTEM_SUBTREES: &[&str] = &[
    "/etc",
    "/private/etc",
    "/System",
    "/bin",
    "/sbin",
    "/usr/bin",
    "/usr/sbin",
    "/usr/lib",
    "/usr/libexec",
    "/dev",
    "/proc",
    "/sys",
    "/root",
    "/var/db",
    "/private/var/db",
    "/var/root",
    "/private/var/root",
    "/var/log",
    "/private/var/log",
    "/var/run",
    "/private/var/run",
    "/Library/Keychains",
    "/Library/Security",
    "/Library/Preferences",
];

/// Sensitive app-data buckets under `~/Library/Application Support/` or
/// `~/Library/Caches/` that must remain denied even when explicitly requested.
const FORBIDDEN_LIBRARY_APP_BUCKETS: &[&str] = &[
    "alan",
    "apple",
    "addressbook",
    "callhistorydb",
    "clouddocs",
    "dock",
    "icloud",
    "mobilesync",
    "syncservices",
    "google",
    "chromium",
    "firefox",
    "mozilla",
    "bravesoftware",
    "arc",
    "microsoft edge",
    "opera",
    "vivaldi",
    "1password",
    "bitwarden",
    "dashlane",
    "keepassxc",
    "lastpass",
    "keychain",
];

/// Canonicalize and validate an explicit `fileserver` host directory grant using
/// the current process's `HOME` and `XDG_DATA_HOME` environment variables.
pub fn validate_fileserver_grant_dir(raw: &Path) -> Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|val| !val.is_empty())
        .map(PathBuf::from);
    let xdg_data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|val| !val.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    validate_fileserver_grant_dir_for_env(raw, home.as_deref(), xdg_data_home.as_deref())
}

/// Canonicalize and validate an explicit `fileserver` host directory grant against
/// explicit `home` and `xdg_data_home` roots (deterministic for unit tests).
pub fn validate_fileserver_grant_dir_for_env(
    raw: &Path,
    home: Option<&Path>,
    xdg_data_home: Option<&Path>,
) -> Result<PathBuf> {
    let raw_str = raw.to_string_lossy();
    ensure!(
        !raw_str.trim().is_empty() && !raw_str.contains(['\0', '\n', '\r']),
        "fileserver grant directory path must be a non-empty single-line path"
    );

    let canonical = std::fs::canonicalize(raw).with_context(|| {
        format!(
            "cannot resolve fileserver grant directory `{}`",
            raw.display()
        )
    })?;
    ensure!(
        canonical.is_dir(),
        "fileserver grant path `{}` is not a directory",
        canonical.display()
    );

    reject_system_roots(&canonical)?;

    let normal_components: Vec<String> = canonical
        .components()
        .filter_map(|c| match c {
            Component::Normal(seg) => Some(seg.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    let comp_refs: Vec<&str> = normal_components.iter().map(String::as_str).collect();
    ensure!(
        !is_unambiguous_layer1_relative_components(&comp_refs),
        "fileserver grant directory `{}` targets a Layer 1 Secret Guard excluded path",
        canonical.display()
    );

    if let Some(data_home) = xdg_data_home {
        let canonical_data = canonical_or_resolved(data_home);
        let alan_data = canonical_data.join("Alan");
        let alan_data_lower = canonical_data.join("alan");
        ensure!(
            !path_is_same_or_descendant(&canonical, &alan_data)
                && !path_is_same_or_descendant(&canonical, &alan_data_lower),
            "fileserver grant directory `{}` cannot target Alan product stores",
            canonical.display()
        );
    }

    if let Some(home_dir) = home {
        let canonical_home = canonical_or_resolved(home_dir);
        validate_against_home(&canonical, &canonical_home)?;
    }

    Ok(canonical)
}

fn canonical_or_resolved(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| resolve_with_existing_parents(path))
}

fn reject_system_roots(canonical: &Path) -> Result<()> {
    for exact in FORBIDDEN_EXACT_SYSTEM_ROOTS {
        let target = Path::new(exact);
        if paths_equal_host(canonical, target) {
            bail!(
                "fileserver grant directory `{}` cannot grant broad OS root `{exact}`",
                canonical.display()
            );
        }
    }
    for subtree in FORBIDDEN_SYSTEM_SUBTREES {
        let target = Path::new(subtree);
        if path_is_same_or_descendant(canonical, target) {
            bail!(
                "fileserver grant directory `{}` cannot grant protected OS subtree `{subtree}`",
                canonical.display()
            );
        }
    }
    Ok(())
}

fn validate_against_home(canonical: &Path, canonical_home: &Path) -> Result<()> {
    ensure!(
        !paths_equal_host(canonical, canonical_home),
        "fileserver grant directory `{}` cannot grant home root",
        canonical.display()
    );

    // Enforce every non-`Library` Layer 1 entry from SandboxSpec / HostDirPolicy SSOT.
    let non_library_denylist: Vec<PathBuf> =
        SandboxSpec::sensitive_read_denylist_for_home(canonical_home)
            .into_iter()
            .filter(|entry| {
                entry
                    .strip_prefix(canonical_home)
                    .ok()
                    .and_then(|rel| rel.to_str())
                    .is_none_or(|rel| !rel.eq_ignore_ascii_case("Library"))
            })
            .collect();
    for deny in &non_library_denylist {
        let deny_resolved = resolve_with_existing_parents(deny);
        let wildcard = is_cargo_credentials_path(deny) || is_cargo_credentials_path(&deny_resolved);
        ensure!(
            !path_matches_layer1_deny_entry(canonical, &deny_resolved, wildcard)
                && !path_matches_layer1_deny_entry(canonical, deny, wildcard),
            "fileserver grant directory `{}` targets a Layer 1 Secret Guard excluded path",
            canonical.display()
        );
    }
    let policy = HostDirPolicy::for_host_mount(canonical, &non_library_denylist, &[]);
    ensure!(
        policy.classify_path(&[]) != PathClass::Layer1Excluded,
        "fileserver grant directory `{}` is classified as Layer1Excluded",
        canonical.display()
    );

    let Some(rel_under_home) = strip_prefix_host(canonical, canonical_home) else {
        return Ok(());
    };
    let lower: Vec<String> = rel_under_home
        .iter()
        .map(|seg| seg.to_ascii_lowercase())
        .collect();
    let refs: Vec<&str> = lower.iter().map(String::as_str).collect();

    // Reject broad user configuration/cache containers directly.
    if matches!(
        refs.as_slice(),
        [".config"] | [".local"] | [".local", "share"] | [".local", "state"] | [".cache"]
    ) {
        bail!(
            "fileserver grant directory `{}` must target a specific app subdirectory, not a broad user container",
            canonical.display()
        );
    }
    if refs.len() >= 3 && refs[0] == ".local" && refs[1] == "share" && refs[2] == "alan" {
        bail!(
            "fileserver grant directory `{}` cannot target Alan product stores",
            canonical.display()
        );
    }

    // Fail-closed macOS `~/Library/` policy: NEVER grant `~/Library` itself,
    // Keychains, Cookies, Safari, Mail, Messages, Containers, Group Containers,
    // Preferences, Alan stores, or broad `Application Support` / `Caches`.
    // Permit ONLY explicit non-sensitive app subdirectories under
    // `~/Library/Application Support/<app>` or `~/Library/Caches/<app>`.
    if refs.first() == Some(&"library") {
        let lib_rel = &refs[1..];
        if lib_rel.is_empty() {
            bail!(
                "fileserver grant directory `{}` cannot grant ~/Library root",
                canonical.display()
            );
        }
        let allowed_bucket = matches!(lib_rel[0], "application support" | "caches");
        if !allowed_bucket {
            bail!(
                "fileserver grant directory `{}` targets restricted ~/Library/{} subtree",
                canonical.display(),
                rel_under_home[1]
            );
        }
        if lib_rel.len() < 2 {
            bail!(
                "fileserver grant directory `{}` must target a specific app subdirectory under ~/Library/{}",
                canonical.display(),
                rel_under_home[1]
            );
        }
        let app_bucket = lib_rel[1];
        if app_bucket.starts_with("com.apple.")
            || FORBIDDEN_LIBRARY_APP_BUCKETS.contains(&app_bucket)
        {
            bail!(
                "fileserver grant directory `{}` targets restricted ~/Library/{}/{} subtree",
                canonical.display(),
                rel_under_home[1],
                rel_under_home[2]
            );
        }
    }

    Ok(())
}

fn path_normal_components(path: &Path) -> Vec<String> {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(seg) => Some(seg.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect()
}

fn paths_equal_host(left: &Path, right: &Path) -> bool {
    if left.is_absolute() != right.is_absolute() {
        return false;
    }
    let l = path_normal_components(left);
    let r = path_normal_components(right);
    l.len() == r.len() && l.iter().zip(r.iter()).all(|(a, b)| component_matches(a, b))
}

fn path_is_same_or_descendant(path: &Path, ancestor: &Path) -> bool {
    if path.is_absolute() != ancestor.is_absolute() {
        return false;
    }
    let p = path_normal_components(path);
    let a = path_normal_components(ancestor);
    p.len() >= a.len()
        && a.iter()
            .zip(p.iter())
            .all(|(expected, actual)| component_matches(expected, actual))
}

fn strip_prefix_host(path: &Path, ancestor: &Path) -> Option<Vec<String>> {
    if !path_is_same_or_descendant(path, ancestor) {
        return None;
    }
    let a_len = path_normal_components(ancestor).len();
    Some(
        path_normal_components(path)
            .into_iter()
            .skip(a_len)
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_sensitive_roots_symlinks_and_os_dirs_while_allowing_specific_app_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(tmp.path()).unwrap();

        let create = |rel: &str| {
            let p = home.join(rel);
            std::fs::create_dir_all(&p).unwrap();
            p
        };

        let forbidden_dirs = vec![
            home.clone(),
            create("Library"),
            create("Library/Keychains"),
            create("Library/Cookies"),
            create("Library/Safari"),
            create("Library/Mail"),
            create("Library/Messages"),
            create("Library/Preferences"),
            create("Library/Containers/com.apple.mail"),
            create("Library/Group Containers/group.example"),
            create("Library/Application Support"),
            create("Library/Caches"),
            create("Library/Application Support/Alan"),
            create("Library/Application Support/Alan/Host Store"),
            create("Library/Application Support/Alan/System Store"),
            create("Library/Application Support/Google/Chrome"),
            create("Library/Application Support/1Password"),
            create(".ssh"),
            create(".aws"),
            create(".gnupg"),
            create(".kube"),
            create(".docker"),
            create(".config"),
            create(".config/gh"),
            create(".config/gcloud"),
            create(".local"),
            create(".local/share"),
            create(".local/share/Alan"),
            create(".local/share/Alan/Host Store"),
            create(".alan"),
            create(".alan-dev"),
        ];

        for dir in &forbidden_dirs {
            assert!(
                validate_fileserver_grant_dir_for_env(dir, Some(&home), None).is_err(),
                "must reject sensitive directory: {}",
                dir.display()
            );
        }

        // System roots must be rejected.
        for sys in ["/", "/etc", "/var", "/Users"] {
            let p = Path::new(sys);
            if p.exists() {
                assert!(
                    validate_fileserver_grant_dir_for_env(p, Some(&home), None).is_err(),
                    "must reject system root `{sys}`"
                );
            }
        }
        #[cfg(target_os = "macos")]
        assert!(
            validate_fileserver_grant_dir_for_env(Path::new("/System"), Some(&home), None).is_err(),
            "must reject /System on macOS"
        );

        // Symlinks escaping into sensitive roots must fail closed.
        #[cfg(unix)]
        {
            let escape_ssh = home.join("Developer/escape-ssh");
            std::fs::create_dir_all(escape_ssh.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(home.join(".ssh"), &escape_ssh).unwrap();
            assert!(
                validate_fileserver_grant_dir_for_env(&escape_ssh, Some(&home), None).is_err(),
                "must reject symlink escaping to ~/.ssh"
            );

            let escape_keychains = home.join("Library/Application Support/fake-app");
            std::os::unix::fs::symlink(home.join("Library/Keychains"), &escape_keychains).unwrap();
            assert!(
                validate_fileserver_grant_dir_for_env(&escape_keychains, Some(&home), None)
                    .is_err(),
                "must reject symlink escaping to ~/Library/Keychains"
            );
        }

        // Nonexistent paths and plain files must be rejected.
        assert!(
            validate_fileserver_grant_dir_for_env(
                &home.join("Library/Application Support/does-not-exist"),
                Some(&home),
                None
            )
            .is_err()
        );
        let plain_file = home.join("Developer/file.txt");
        std::fs::write(&plain_file, b"hi").unwrap();
        assert!(validate_fileserver_grant_dir_for_env(&plain_file, Some(&home), None).is_err());

        // Specific app-data directories and user project directories must succeed.
        for allowed_rel in [
            "Library/Application Support/app.slowpage.reader",
            "Library/Application Support/M3",
            "Library/Caches/Cadio/run",
            "Developer/cadio-project",
            ".local/share/slowpage",
        ] {
            let dir = create(allowed_rel);
            let canonical = validate_fileserver_grant_dir_for_env(&dir, Some(&home), None).unwrap();
            assert_eq!(canonical, dir);
        }
    }
}
