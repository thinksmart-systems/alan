//! Host-owned Workstation Read Root configuration, Two-Layer Secret Guard export, and bounded
//! Workstation repository discovery for `/mnt/catalog`.
//!
//! Configuration lives strictly inside the Host-private `Host Store` (`workstation.toml`),
//! never inside Agent-facing config or mounted project files. Raw Host OS paths never cross
//! into `alan-service-manager`, AgentFS, Machine state, or `/mnt/catalog`.

use std::collections::{BTreeSet, VecDeque};
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

static SAVE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

use alan_agent_engine::tools::SandboxSpec;
use alan_service_manager::{CatalogWorkstationRepoHint, HostMountExport, WORKSTATION_MOUNT_PATH};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::canonical_host_path;
use super::secret_guard::{ensure_host_path_not_layer1_excluded, native_export_workstation};
use super::workstation_allowlist::validate_and_normalize_allowed_subpaths;

const MAX_DISCOVERY_DEPTH: usize = 4;
const MAX_DIRS_VISITED: usize = 2_048;
const MAX_DISCOVERED_REPOS: usize = 256;

const SKIPPED_DISCOVERY_DIRS: &[&str] = &[
    "Applications",
    "DerivedData",
    "Downloads",
    "Library",
    "Movies",
    "Music",
    "Pictures",
    "Pods",
    "Public",
    "__pycache__",
    "build",
    "dist",
    "node_modules",
    "snap",
    "target",
    "vendor",
    "venv",
];

/// Host-private Workstation configuration stored at `Host Store/workstation.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkstationConfig {
    /// Configuration for `Personal` Root's default read-only `/mnt/workstation` mount.
    #[serde(default)]
    pub read_root: WorkstationReadRootConfig,
}

/// Configuration for `Personal` Root's default read-only `/mnt/workstation` mount.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkstationReadRootConfig {
    /// Whether canonical Workstation Host boot mounts `/mnt/workstation` read-only.
    /// Defaults to `true`. Set to `false` to disable `/mnt/workstation` completely.
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// Optional explicit directory narrowing the Workstation Read Root (e.g. `~/Developer` or an
    /// absolute path). When omitted, defaults to `$HOME`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    /// Optional allowlist of clean relative subdirectories beneath the resolved read root (e.g.
    /// `["Projects", "Documents", "Notes"]`). When non-empty, only these subtrees are visible
    /// under `/mnt/workstation` and projected into native Tool sandboxes; all other siblings
    /// fail closed as Layer 1 exclusions. When empty, the entire resolved read root (subject to
    /// the Two-Layer Secret Guard) is readable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_subpaths: Vec<PathBuf>,
    /// Additional Layer 1 read-denylist paths (relative to the resolved read root or absolute)
    /// appended on top of the non-removable Two-Layer Secret Guard exclusions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_denylist: Vec<PathBuf>,
}

const fn default_enabled() -> bool {
    true
}

impl Default for WorkstationReadRootConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            path: None,
            allowed_subpaths: Vec::new(),
            extra_denylist: Vec::new(),
        }
    }
}

impl WorkstationConfig {
    /// Return a Workstation config that disables `/mnt/workstation` completely.
    pub fn disabled() -> Self {
        Self {
            read_root: WorkstationReadRootConfig {
                enabled: false,
                path: None,
                allowed_subpaths: Vec::new(),
                extra_denylist: Vec::new(),
            },
        }
    }

    /// Return a Workstation config narrowing `/mnt/workstation` to `path`.
    pub fn narrowed(path: impl Into<PathBuf>) -> Self {
        Self {
            read_root: WorkstationReadRootConfig {
                enabled: true,
                path: Some(path.into()),
                allowed_subpaths: Vec::new(),
                extra_denylist: Vec::new(),
            },
        }
    }

    /// Return a Workstation config allowing only the specified clean relative subpaths beneath
    /// the default `$HOME` Workstation Read Root (e.g. `["Projects", "Documents", "Notes"]`).
    pub fn allowlisted<I, P>(subpaths: I) -> Self
    where
        I: IntoIterator<Item = P>,
        P: Into<PathBuf>,
    {
        Self {
            read_root: WorkstationReadRootConfig {
                enabled: true,
                path: None,
                allowed_subpaths: subpaths.into_iter().map(Into::into).collect(),
                extra_denylist: Vec::new(),
            },
        }
    }

    /// Load `workstation.toml` from `path`, returning [`Self::default`] if the file does not exist.
    ///
    /// Rejects symlinks and unknown fields fail-closed.
    pub fn load_from_path(path: &Path) -> Result<Self> {
        let meta = match std::fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("inspect Workstation config {}", path.display()));
            }
        };
        ensure!(
            !meta.file_type().is_symlink() && meta.file_type().is_file(),
            "Workstation config must be a regular non-symlink file: {}",
            path.display()
        );
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("read Workstation config {}", path.display()))?;
        toml::from_str(&raw).with_context(|| format!("parse Workstation config {}", path.display()))
    }

    /// Persist `workstation.toml` atomically (`0600`) to `path`.
    pub fn save_to_path(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create Host Store directory {}", parent.display()))?;
        }
        let encoded = toml::to_string_pretty(self).context("serialize Workstation config")?;
        let seq = SAVE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let temp = path.with_extension(format!("toml.tmp.{}.{seq}", std::process::id()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&temp)
            .with_context(|| format!("open temporary Workstation config {}", temp.display()))?;
        let write_result = (|| -> Result<()> {
            file.write_all(encoded.as_bytes())?;
            file.sync_all()?;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            Ok(())
        })();
        drop(file);
        if let Err(err) = write_result {
            let _ = std::fs::remove_file(&temp);
            return Err(err);
        }
        if let Err(err) = std::fs::rename(&temp, path) {
            let _ = std::fs::remove_file(&temp);
            return Err(err)
                .with_context(|| format!("install Workstation config {}", path.display()));
        }
        Ok(())
    }
}

/// Validated Host-private resolution of the Workstation Read Root and its Layer 1 denylist.
#[derive(Clone, Debug)]
pub(crate) struct ResolvedWorkstationReadRoot {
    pub(crate) host_path: PathBuf,
    pub(crate) denylist: Vec<PathBuf>,
    pub(crate) allowed_subpaths: Vec<Vec<String>>,
    pub(crate) is_default_home_root: bool,
}

/// Resolve and validate the configured Workstation Read Root and its full Layer 1 denylist.
///
/// Returns `Ok(None)` when disabled (`enabled = false`) or when using the default `$HOME` root
/// and no usable `$HOME` directory exists in the environment. Explicit `read_root.path` values
/// fail closed if missing, non-directory, relative, or inside any Layer 1 structural exclusion.
pub(crate) fn resolve_workstation_read_root(
    config: &WorkstationReadRootConfig,
    home_dir_override: Option<&Path>,
    store_exclusions: &[PathBuf],
) -> Result<Option<ResolvedWorkstationReadRoot>> {
    if !config.enabled {
        return Ok(None);
    }

    let effective_home = home_dir_override.map(PathBuf::from).or_else(dirs::home_dir);
    let (raw_target, explicit_path) = match &config.path {
        Some(configured) => (
            expand_configured_root(configured, effective_home.as_deref())?,
            true,
        ),
        None => match &effective_home {
            Some(home) if home.is_dir() => (home.clone(), false),
            Some(home) => {
                tracing::warn!(
                    path = %home.display(),
                    "skipping default Workstation Read Root because home directory does not exist"
                );
                return Ok(None);
            }
            None => {
                tracing::warn!(
                    "skipping default Workstation Read Root because home directory could not be determined"
                );
                return Ok(None);
            }
        },
    };

    let mut denylist = build_layer1_denylist(effective_home.as_deref(), store_exclusions);
    // Reject configured paths targeting any Layer 1 exclusion before canonicalizing or opening.
    ensure_host_path_not_layer1_excluded(&raw_target, &denylist)?;

    let canonical = match canonical_host_path(&raw_target) {
        Ok(path) if path.is_dir() => path,
        Ok(_) if explicit_path => {
            anyhow::bail!(
                "configured Workstation Read Root is not a directory: {}",
                raw_target.display()
            );
        }
        Err(err) if explicit_path => {
            return Err(err).with_context(|| {
                format!(
                    "configured Workstation Read Root is unavailable: {}",
                    raw_target.display()
                )
            });
        }
        _ => return Ok(None),
    };

    for entry in &config.extra_denylist {
        let resolved = resolve_extra_denylist_entry(entry, &canonical, effective_home.as_deref())?;
        if !denylist.iter().any(|existing| existing == &resolved) {
            denylist.push(resolved);
        }
    }
    ensure_host_path_not_layer1_excluded(&canonical, &denylist)?;

    let allowed_subpaths =
        validate_and_normalize_allowed_subpaths(&config.allowed_subpaths, &canonical, &denylist)?;

    // Whole-home lease restrictions follow the resolved directory, including aliases.
    let is_default_home_root = allowed_subpaths.is_empty()
        && effective_home
            .as_deref()
            .and_then(|home| canonical_host_path(home).ok())
            .is_some_and(|home| home == canonical);
    Ok(Some(ResolvedWorkstationReadRoot {
        host_path: canonical,
        denylist,
        is_default_home_root,
        allowed_subpaths,
    }))
}

/// Build the read-only `NativeHostMountExport` enforcing the full Two-Layer Secret Guard on
/// `/mnt/workstation`.
pub(crate) fn export_workstation_read_root(
    resolved: &ResolvedWorkstationReadRoot,
) -> Result<Arc<dyn HostMountExport>> {
    native_export_workstation(
        WORKSTATION_MOUNT_PATH,
        &resolved.host_path,
        &resolved.denylist,
        resolved.is_default_home_root,
        &resolved.allowed_subpaths,
    )
}

/// Bounded, symlink-safe, Layer-1-enforced BFS discovery of Workstation repositories beneath
/// `root`. Returns strictly relative path segments and repo markers (never raw Host OS paths).
///
/// When `skip_root_markers` is `true` (default `$HOME` root), markers directly inside `$HOME`
/// (such as dotfiles `~/.git` or an accidental `~/package.json`) do not turn `$HOME` itself into
/// a terminal repo root that hides repositories under `~/Developer/*`.
pub(crate) fn discover_repositories_under_root(
    root: &Path,
    skip_root_markers: bool,
    is_layer1_excluded: impl Fn(&[String]) -> bool,
) -> Vec<CatalogWorkstationRepoHint> {
    let mut results = Vec::new();
    let mut queue = VecDeque::<(PathBuf, Vec<String>)>::new();
    queue.push_back((root.to_path_buf(), Vec::new()));
    let mut visited_dirs = 0usize;

    while let Some((dir, rel)) = queue.pop_front() {
        if visited_dirs >= MAX_DIRS_VISITED || results.len() >= MAX_DISCOVERED_REPOS {
            break;
        }
        visited_dirs += 1;

        if !rel.is_empty() && is_layer1_excluded(&rel) {
            continue;
        }

        let entries = match std::fs::read_dir(&dir) {
            Ok(iter) => iter,
            Err(_) => continue,
        };

        let mut markers = BTreeSet::new();
        let mut child_dirs = Vec::new();

        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            let mut child_rel = rel.clone();
            child_rel.push(name.to_string());
            if is_layer1_excluded(&child_rel) {
                continue;
            }
            if let Some(marker) = repo_marker_for_entry(name) {
                markers.insert(marker.to_string());
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() || !file_type.is_dir() {
                continue;
            }
            if should_skip_discovery_dir(name) {
                continue;
            }
            if child_rel.len() <= MAX_DISCOVERY_DEPTH {
                child_dirs.push((entry.path(), child_rel));
            }
        }

        if !markers.is_empty() && !(skip_root_markers && rel.is_empty()) {
            results.push(CatalogWorkstationRepoHint {
                relative_path: rel,
                markers: markers.into_iter().collect(),
            });
            // Stop descending once a repository root is identified so nested crates/packages
            // do not flood `/mnt/catalog`.
            continue;
        }

        child_dirs.sort_by(|left, right| left.1.cmp(&right.1));
        for child in child_dirs {
            queue.push_back(child);
        }
    }

    results
}

fn expand_configured_root(configured: &Path, home: Option<&Path>) -> Result<PathBuf> {
    let raw = configured.to_string_lossy();
    let expanded = if raw == "~" {
        home.context("cannot expand `~` without a home directory")?
            .to_path_buf()
    } else if let Some(rest) = raw.strip_prefix("~/") {
        home.context("cannot expand `~/` without a home directory")?
            .join(rest)
    } else {
        configured.to_path_buf()
    };
    ensure!(
        expanded.is_absolute(),
        "Workstation Read Root path must be absolute (or start with `~/`): {}",
        configured.display()
    );
    ensure!(
        !expanded
            .components()
            .any(|component| matches!(component, Component::ParentDir)),
        "Workstation Read Root path must not contain `..`: {}",
        configured.display()
    );
    Ok(expanded)
}

fn resolve_extra_denylist_entry(
    entry: &Path,
    canonical_root: &Path,
    home: Option<&Path>,
) -> Result<PathBuf> {
    ensure!(
        !entry.as_os_str().is_empty()
            && !entry
                .components()
                .any(|component| matches!(component, Component::ParentDir)),
        "Workstation extra_denylist entry is invalid: {}",
        entry.display()
    );
    let raw = entry.to_string_lossy();
    if let Some(rest) = raw.strip_prefix("~/") {
        return Ok(home
            .context("cannot expand `~/` in Workstation extra_denylist without home directory")?
            .join(rest));
    }
    if entry.is_absolute() {
        Ok(entry.to_path_buf())
    } else {
        Ok(canonical_root.join(entry))
    }
}

fn build_layer1_denylist(
    effective_home: Option<&Path>,
    store_exclusions: &[PathBuf],
) -> Vec<PathBuf> {
    let mut denylist = SandboxSpec::default_sensitive_read_denylist();
    if let Some(home) = effective_home {
        for path in SandboxSpec::sensitive_read_denylist_for_home(home) {
            if !denylist.iter().any(|existing| existing == &path) {
                denylist.push(path);
            }
        }
    }
    for store in store_exclusions {
        if !denylist.iter().any(|existing| existing == store) {
            denylist.push(store.clone());
        }
    }
    denylist
}

/// Avoid prompting for user files or downloading cloud content during
/// automatic whole-home discovery. Explicitly selected trees stay discoverable.
pub(super) fn skip_ambient_home_entry(rel: &[String]) -> bool {
    matches!(rel, [name] if ["Desktop", "Documents", "Dropbox", "Google Drive", "OneDrive"]
        .iter().any(|entry| alan_hostfs::component_matches(name, entry)))
}

fn should_skip_discovery_dir(name: &str) -> bool {
    name.starts_with('.') || SKIPPED_DISCOVERY_DIRS.contains(&name)
}

fn repo_marker_for_entry(name: &str) -> Option<&'static str> {
    match name {
        ".git" => Some("git"),
        "Cargo.toml" => Some("cargo"),
        "package.json" => Some("node"),
        "pyproject.toml" | "setup.py" => Some("python"),
        "go.mod" => Some("go"),
        "Package.swift" => Some("swift"),
        "pom.xml" | "build.gradle" | "build.gradle.kts" => Some("jvm"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workstation_config_defaults_and_roundtrips_narrowing_and_disabling() {
        let temp = tempfile::tempdir().unwrap();
        let config_path = temp.path().join("workstation.toml");

        let default_cfg = WorkstationConfig::load_from_path(&config_path).unwrap();
        assert!(default_cfg.read_root.enabled);
        assert!(default_cfg.read_root.path.is_none());
        assert!(default_cfg.read_root.extra_denylist.is_empty());

        let narrowed = WorkstationConfig {
            read_root: WorkstationReadRootConfig {
                enabled: true,
                path: Some(PathBuf::from("~/Developer")),
                allowed_subpaths: Vec::new(),
                extra_denylist: vec![PathBuf::from("private-notes")],
            },
        };
        narrowed.save_to_path(&config_path).unwrap();
        assert_eq!(
            WorkstationConfig::load_from_path(&config_path).unwrap(),
            narrowed
        );

        let disabled = WorkstationConfig::disabled();
        disabled.save_to_path(&config_path).unwrap();
        assert!(
            !WorkstationConfig::load_from_path(&config_path)
                .unwrap()
                .read_root
                .enabled
        );
    }

    #[test]
    fn resolve_workstation_read_root_rejects_layer1_paths_and_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        std::fs::create_dir_all(home.join("Library/Keychains")).unwrap();
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::create_dir_all(home.join("Developer")).unwrap();
        std::os::unix::fs::symlink(home.join(".ssh"), home.join("sneaky")).unwrap();

        for forbidden in [
            home.join("Library"),
            home.join("Library/Keychains"),
            home.join(".ssh"),
            home.join("sneaky"),
        ] {
            let cfg = WorkstationReadRootConfig {
                enabled: true,
                path: Some(forbidden.clone()),
                allowed_subpaths: Vec::new(),
                extra_denylist: Vec::new(),
            };
            assert!(
                resolve_workstation_read_root(&cfg, Some(home), &[]).is_err(),
                "{} must fail closed",
                forbidden.display()
            );
        }

        let ok = resolve_workstation_read_root(
            &WorkstationReadRootConfig {
                enabled: true,
                path: Some(PathBuf::from("~/Developer")),
                allowed_subpaths: Vec::new(),
                extra_denylist: vec![PathBuf::from("secret-sub")],
            },
            Some(home),
            &[],
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            ok.host_path,
            std::fs::canonicalize(home.join("Developer")).unwrap()
        );
        assert!(ok.denylist.contains(&ok.host_path.join("secret-sub")));
    }

    #[test]
    fn whole_home_lease_scope_is_independent_of_configuration_spelling() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let alias = temp.path().join("alias");
        std::fs::create_dir_all(home.join("Projects")).unwrap();
        std::os::unix::fs::symlink(&home, &alias).unwrap();
        for path in [
            None,
            Some(PathBuf::from("~")),
            Some(home.clone()),
            Some(alias),
        ] {
            let config = WorkstationReadRootConfig {
                path,
                ..Default::default()
            };
            let resolved = resolve_workstation_read_root(&config, Some(&home), &[])
                .unwrap()
                .unwrap();
            assert!(resolved.is_default_home_root);
            let export = export_workstation_read_root(&resolved).unwrap();
            assert!(export.is_default_home_workstation_root());
        }
        let config = WorkstationReadRootConfig {
            path: Some(home.join("Projects")),
            ..Default::default()
        };
        assert!(
            !resolve_workstation_read_root(&config, Some(&home), &[])
                .unwrap()
                .unwrap()
                .is_default_home_root
        );
    }

    #[test]
    fn discover_repositories_skips_layer1_symlinks_and_nested_crates() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        std::fs::create_dir_all(home.join("Developer/github.com/org/alan/.git")).unwrap();
        std::fs::write(home.join("Developer/github.com/org/alan/Cargo.toml"), "").unwrap();
        std::fs::create_dir_all(home.join("Developer/github.com/org/alan/crates/sub")).unwrap();
        std::fs::write(
            home.join("Developer/github.com/org/alan/crates/sub/Cargo.toml"),
            "",
        )
        .unwrap();
        std::fs::create_dir_all(home.join("Library/fake-repo/.git")).unwrap();
        std::fs::create_dir_all(home.join(".ssh/fake-repo/.git")).unwrap();
        std::fs::create_dir_all(home.join("snap/firefox/common/.git")).unwrap();
        std::fs::create_dir_all(home.join("Projects/web")).unwrap();
        std::fs::write(home.join("Projects/web/package.json"), "{}").unwrap();
        std::os::unix::fs::symlink(home.join("Projects/web"), home.join("Projects/web-symlink"))
            .unwrap();

        for name in [
            "Desktop",
            "Documents",
            "Dropbox",
            "Google Drive",
            "OneDrive",
        ] {
            std::fs::create_dir_all(home.join(name).join("repo/.git")).unwrap();
        }

        // Dotfiles `.git` or accidental `package.json` directly in `$HOME` must not hide
        // repositories inside subdirectories when `skip_root_markers` is enabled.
        std::fs::create_dir_all(home.join(".git")).unwrap();
        std::fs::write(home.join("package.json"), "{}").unwrap();

        let resolved =
            resolve_workstation_read_root(&WorkstationReadRootConfig::default(), Some(home), &[])
                .unwrap()
                .unwrap();
        let hints = export_workstation_read_root(&resolved)
            .unwrap()
            .discover_workstation_repositories();

        let paths: Vec<Vec<String>> = hints.into_iter().map(|h| h.relative_path).collect();
        assert_eq!(
            paths,
            vec![
                vec!["Projects".to_string(), "web".to_string()],
                vec![
                    "Developer".to_string(),
                    "github.com".to_string(),
                    "org".to_string(),
                    "alan".to_string(),
                ],
            ]
        );

        // When narrowed directly to a repository root (`skip_root_markers = false`), the root
        // itself is reported and nested workspace crates are not expanded.
        let narrowed_hints = discover_repositories_under_root(
            &home.join("Developer/github.com/org/alan"),
            false,
            |_| false,
        );
        assert_eq!(narrowed_hints.len(), 1);
        assert!(narrowed_hints[0].relative_path.is_empty());
        assert_eq!(narrowed_hints[0].markers, vec!["cargo", "git"]);
    }
}
