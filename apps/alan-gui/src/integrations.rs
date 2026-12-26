//! External client integration setup (`alan-external-control` skill, Codex MCP,
//! and Antigravity MCP). Pure logic + crash-safe atomic file IO with zero extra
//! dependencies.

mod codex_toml;

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};

pub(crate) use codex_toml::{
    CodexMcpStatus, configure_codex_mcp, format_codex_toml_snippet, inspect_codex_config,
};
#[cfg(test)]
pub(crate) use codex_toml::{inspect_codex_toml, upsert_codex_toml};

/// Raw canonical `alan-external-control` skill bundled into Alan.app at compile time.
const CANONICAL_SKILL_MD_RAW: &str =
    include_str!("../../../.agents/skills/alan-external-control/SKILL.md");

/// Companion orchestration templates referenced by `SKILL.md`.
pub(crate) const CANONICAL_ORCHESTRATION_TEMPLATES_MD: &str = include_str!(
    "../../../.agents/skills/alan-external-control/references/orchestration-templates.md"
);

/// Companion Python RPC client referenced by `SKILL.md`.
pub(crate) const CANONICAL_ALAN_RPC_CLIENT_PY: &str =
    include_str!("../../../scripts/external-control/alan_rpc_client.py");

/// Default bundled CLI path when Alan.app is installed in `/Applications`.
pub(crate) const BUNDLED_APP_ALAN_BIN: &str = "/Applications/Alan.app/Contents/Resources/bin/alan";

const SKILL_REL_PATH: &str = ".agents/skills/alan-external-control/SKILL.md";
const SKILL_TEMPLATES_SUBPATH: &str = "references/orchestration-templates.md";
const SKILL_RPC_CLIENT_SUBPATH: &str = "scripts/alan_rpc_client.py";
const REPO_RPC_CLIENT_LINK: &str = "../../../scripts/external-control/alan_rpc_client.py";
const INSTALLED_RPC_CLIENT_LINK: &str = "./scripts/alan_rpc_client.py";

const CODEX_CONFIG_REL_PATH: &str = ".codex/config.toml";
const CLI_LINK_REL_PATH: &str = ".local/bin/alan";
const ANTIGRAVITY_CONFIG_REL_PATHS: [&str; 2] = [
    ".gemini/config/mcp_config.json",
    ".gemini/antigravity/mcp_config.json",
];

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Installation status of `~/.agents/skills/alan-external-control/`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SkillStatus {
    Installed,
    Outdated,
    NotInstalled,
}

/// Detection status of `alan` MCP server in known local Antigravity config files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AntigravityMcpStatus {
    Configured {
        path: PathBuf,
        server_name: String,
    },
    Outdated {
        path: PathBuf,
        server_name: String,
        current_command: Option<String>,
    },
    NotConfigured {
        path: Option<PathBuf>,
    },
}

/// Detection status of the user-local `alan` CLI link (`~/.local/bin/alan`).
///
/// The link is expected to be a symlink resolving to the bundled
/// `Alan.app/Contents/Resources/bin/alan`. Anything else is drift that
/// [`relink_cli_to_bundle_at`] repairs atomically.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CliLinkStatus {
    /// `link_path` is a symlink resolving to the bundled CLI (`target_path`).
    Linked {
        link_path: PathBuf,
        target_path: PathBuf,
    },
    /// `link_path` exists but is an unowned standalone copy, a symlink pointing
    /// somewhere else, or a broken symlink.
    Drifted {
        link_path: PathBuf,
        actual_target: Option<PathBuf>,
        expected_target: PathBuf,
    },
    /// `link_path` does not exist yet.
    Missing {
        link_path: PathBuf,
        expected_target: PathBuf,
    },
    /// The bundled CLI (`expected_target`) is not on disk, so no relink is possible.
    BundleUnavailable {
        link_path: PathBuf,
        expected_target: PathBuf,
    },
}

/// True when `target` looks like a bundled `Alan.app/Contents/Resources/bin/alan` CLI path.
pub(crate) fn is_alan_bundle_cli_target(target: &Path) -> bool {
    target.ends_with("Alan.app/Contents/Resources/bin/alan")
}

impl CliLinkStatus {
    /// Returns a human-readable confirmation prompt when replacing `link_path` would overwrite
    /// a regular file or a symlink pointing outside an `Alan.app` bundle.
    pub(crate) fn overwrite_warning(&self) -> Option<String> {
        match self {
            Self::Drifted {
                link_path,
                actual_target: None,
                expected_target,
            } => Some(format!(
                "{} is an existing standalone file, not an Alan.app symlink. Replace it with a symlink to {}?",
                link_path.display(),
                expected_target.display()
            )),
            Self::Drifted {
                link_path,
                actual_target: Some(actual),
                expected_target,
            } if !is_alan_bundle_cli_target(actual) => Some(format!(
                "{} currently links to {} (outside Alan.app). Replace it with a symlink to {}?",
                link_path.display(),
                actual.display(),
                expected_target.display()
            )),
            Self::Linked { .. }
            | Self::Drifted { .. }
            | Self::Missing { .. }
            | Self::BundleUnavailable { .. } => None,
        }
    }
}

/// Returns the installed `SKILL.md` content with its RPC client link rewritten
/// to `./scripts/alan_rpc_client.py` so every relative link resolves inside
/// `~/.agents/skills/alan-external-control/`.
pub(crate) fn installed_skill_md() -> String {
    CANONICAL_SKILL_MD_RAW.replace(REPO_RPC_CLIENT_LINK, INSTALLED_RPC_CLIENT_LINK)
}

/// Resolves the `alan` binary path for external MCP configs, preferring a bundled
/// `Alan.app/Contents/Resources/bin/alan` (current bundle or `/Applications/Alan.app`),
/// then falling back to [`crate::host_runner::resolve_alan_bin`].
pub(crate) fn resolve_mcp_alan_bin() -> (PathBuf, bool) {
    resolve_mcp_alan_bin_with(
        Path::new(BUNDLED_APP_ALAN_BIN),
        crate::host_runner::resolve_alan_bin(),
    )
}

fn resolve_mcp_alan_bin_with(bundled_app_bin: &Path, fallback: Option<PathBuf>) -> (PathBuf, bool) {
    if let Some(ref bin) = fallback
        && bin.ends_with("Contents/Resources/bin/alan")
    {
        return (bin.clone(), true);
    }
    if fs::metadata(bundled_app_bin).is_ok_and(|m| m.is_file()) {
        return (bundled_app_bin.to_path_buf(), true);
    }
    if let Some(bin) = fallback {
        return (bin, true);
    }
    (PathBuf::from("alan"), false)
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// Returns `~/.agents/skills/alan-external-control/SKILL.md`.
pub(crate) fn default_skill_path() -> Option<PathBuf> {
    home_dir().map(|h| h.join(SKILL_REL_PATH))
}

/// Returns `~/.codex/config.toml`.
pub(crate) fn default_codex_config_path() -> Option<PathBuf> {
    home_dir().map(|h| h.join(CODEX_CONFIG_REL_PATH))
}

/// Returns known local Antigravity MCP config file locations.
pub(crate) fn default_antigravity_config_candidates() -> Vec<PathBuf> {
    let Some(home) = home_dir() else {
        return Vec::new();
    };
    ANTIGRAVITY_CONFIG_REL_PATHS
        .iter()
        .map(|rel| home.join(rel))
        .collect()
}

/// Writes `content` to `target` atomically (create parent dirs, write unique temp file
/// with restrictive `0o600` mode on Unix, preserve existing permissions if `target`
/// already exists, `sync_all()`, then `fs::rename`).
pub(crate) fn atomic_write_file(target: &Path, content: &[u8]) -> Result<()> {
    let parent = target
        .parent()
        .ok_or_else(|| anyhow!("target path has no parent directory: {}", target.display()))?;
    fs::create_dir_all(parent)
        .with_context(|| format!("create parent directory {}", parent.display()))?;

    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let pid = std::process::id();
    let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{file_name}.{pid}.{seq}.tmp"));

    let existing_perms = fs::metadata(target).ok().map(|m| m.permissions());

    let write_result = (|| -> Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts
            .open(&tmp)
            .with_context(|| format!("create temporary file {}", tmp.display()))?;
        file.write_all(content)
            .with_context(|| format!("write temporary file {}", tmp.display()))?;
        file.sync_all()
            .with_context(|| format!("sync temporary file {}", tmp.display()))?;
        drop(file);
        if let Some(perms) = existing_perms {
            fs::set_permissions(&tmp, perms)
                .with_context(|| format!("preserve permissions on {}", tmp.display()))?;
        }
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(err).with_context(|| {
            format!(
                "atomically rename {} to {}",
                tmp.display(),
                target.display()
            )
        });
    }
    Ok(())
}

/// Checks whether `SKILL.md` and its companion resources (`references/orchestration-templates.md`,
/// `scripts/alan_rpc_client.py`) are installed and match the bundled versions.
pub(crate) fn inspect_skill(skill_md_path: &Path) -> SkillStatus {
    let Ok(existing_skill) = fs::read_to_string(skill_md_path) else {
        return SkillStatus::NotInstalled;
    };
    let Some(skill_dir) = skill_md_path.parent() else {
        return SkillStatus::Outdated;
    };
    let expected_skill = installed_skill_md();
    let templates_ok = fs::read_to_string(skill_dir.join(SKILL_TEMPLATES_SUBPATH))
        .is_ok_and(|s| s == CANONICAL_ORCHESTRATION_TEMPLATES_MD);
    let rpc_client_ok = fs::read_to_string(skill_dir.join(SKILL_RPC_CLIENT_SUBPATH))
        .is_ok_and(|s| s == CANONICAL_ALAN_RPC_CLIENT_PY);

    if existing_skill == expected_skill && templates_ok && rpc_client_ok {
        SkillStatus::Installed
    } else {
        SkillStatus::Outdated
    }
}

/// Atomically installs or updates `alan-external-control/SKILL.md` and its
/// bundled companion resources (`references/orchestration-templates.md` and
/// `scripts/alan_rpc_client.py`).
pub(crate) fn install_skill(skill_md_path: &Path) -> Result<()> {
    let skill_dir = skill_md_path.parent().ok_or_else(|| {
        anyhow!(
            "skill path has no parent directory: {}",
            skill_md_path.display()
        )
    })?;
    atomic_write_file(
        &skill_dir.join(SKILL_TEMPLATES_SUBPATH),
        CANONICAL_ORCHESTRATION_TEMPLATES_MD.as_bytes(),
    )?;
    atomic_write_file(
        &skill_dir.join(SKILL_RPC_CLIENT_SUBPATH),
        CANONICAL_ALAN_RPC_CLIENT_PY.as_bytes(),
    )?;
    let skill_content = installed_skill_md();
    atomic_write_file(skill_md_path, skill_content.as_bytes())
}

/// Renders the canonical Antigravity `mcpServers.alan` JSON snippet.
pub(crate) fn format_antigravity_mcp_json(alan_bin: &Path) -> String {
    let payload = json!({
        "mcpServers": {
            "alan": {
                "command": alan_bin.display().to_string(),
                "args": ["mcp-serve"],
            }
        }
    });
    serde_json::to_string_pretty(&payload).unwrap_or_else(|_| {
        format!(
            "{{\n  \"mcpServers\": {{\n    \"alan\": {{\n      \"command\": {},\n      \"args\": [\"mcp-serve\"]\n    }}\n  }}\n}}",
            codex_toml::toml_basic_string(&alan_bin.display().to_string())
        )
    })
}

/// Inspects candidate Antigravity MCP config files (read-only) to detect whether
/// `alan` is configured.
pub(crate) fn inspect_antigravity_configs(
    candidates: &[PathBuf],
    expected_bin: &Path,
) -> AntigravityMcpStatus {
    let expected = expected_bin.display().to_string();
    let mut first_existing: Option<PathBuf> = None;
    let mut first_outdated: Option<AntigravityMcpStatus> = None;

    for path in candidates {
        let Ok(raw) = fs::read_to_string(path) else {
            continue;
        };
        if first_existing.is_none() {
            first_existing = Some(path.clone());
        }
        let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let Some(servers) = doc.get("mcpServers").and_then(Value::as_object) else {
            continue;
        };

        let matched = servers
            .get("alan")
            .map(|entry| ("alan", entry))
            .or_else(|| {
                servers.iter().find_map(|(name, entry)| {
                    is_alan_mcp_entry(entry).then_some((name.as_str(), entry))
                })
            });

        if let Some((name, entry)) = matched {
            let cmd = entry
                .get("command")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let args_ok = entry
                .get("args")
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.len() == 1 && arr[0].as_str().is_some_and(|a| a == "mcp-serve")
                });
            if cmd.as_deref() == Some(expected.as_str()) && args_ok {
                return AntigravityMcpStatus::Configured {
                    path: path.clone(),
                    server_name: name.to_string(),
                };
            }
            if first_outdated.is_none() {
                first_outdated = Some(AntigravityMcpStatus::Outdated {
                    path: path.clone(),
                    server_name: name.to_string(),
                    current_command: cmd,
                });
            }
        }
    }

    first_outdated.unwrap_or(AntigravityMcpStatus::NotConfigured {
        path: first_existing,
    })
}

fn is_alan_mcp_entry(entry: &Value) -> bool {
    let cmd_is_alan = entry
        .get("command")
        .and_then(Value::as_str)
        .is_some_and(|c| {
            Path::new(c)
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == "alan")
        });
    let has_mcp_serve = entry
        .get("args")
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some("mcp-serve")));
    cmd_is_alan && has_mcp_serve
}

/// Returns `~/.local/bin/alan`.
pub(crate) fn default_cli_link_path() -> Option<PathBuf> {
    home_dir().map(|h| h.join(CLI_LINK_REL_PATH))
}

/// Resolves only a bundled `Alan.app/Contents/Resources/bin/alan` path,
/// never falling back to standalone `~/.local/bin/alan` or `PATH` binaries.
pub(crate) fn resolve_bundled_app_cli() -> PathBuf {
    resolve_bundled_app_cli_with(
        Path::new(BUNDLED_APP_ALAN_BIN),
        crate::host_runner::resolve_alan_bin(),
    )
}

pub(crate) fn resolve_bundled_app_cli_with(
    default_bundled_bin: &Path,
    running_candidate: Option<PathBuf>,
) -> PathBuf {
    if let Some(bin) = running_candidate
        && bin.ends_with("Contents/Resources/bin/alan")
    {
        return bin;
    }
    default_bundled_bin.to_path_buf()
}

/// Inspects the user-local `alan` CLI link against the bundled `Alan.app` CLI.
///
/// Returns `None` when `HOME` is unset.
pub(crate) fn inspect_cli_link() -> Option<CliLinkStatus> {
    let link_path = default_cli_link_path()?;
    let expected = resolve_bundled_app_cli();
    Some(inspect_cli_link_at(&link_path, &expected))
}

/// Classifies `link_path` against `expected_bundle_cli` without touching disk.
///
/// A missing bundle wins over every other state: without the bundled binary
/// there is nothing to link to, so drift cannot be repaired.
pub(crate) fn inspect_cli_link_at(link_path: &Path, expected_bundle_cli: &Path) -> CliLinkStatus {
    let expected_target = expected_bundle_cli.to_path_buf();
    if !fs::metadata(expected_bundle_cli).is_ok_and(|m| m.is_file()) {
        return CliLinkStatus::BundleUnavailable {
            link_path: link_path.to_path_buf(),
            expected_target,
        };
    }

    let meta = match fs::symlink_metadata(link_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return CliLinkStatus::Missing {
                link_path: link_path.to_path_buf(),
                expected_target,
            };
        }
        // Unreadable link path: report drift rather than claiming it is absent.
        Err(_) => {
            return CliLinkStatus::Drifted {
                link_path: link_path.to_path_buf(),
                actual_target: None,
                expected_target,
            };
        }
    };

    if !meta.file_type().is_symlink() {
        return CliLinkStatus::Drifted {
            link_path: link_path.to_path_buf(),
            actual_target: None,
            expected_target,
        };
    }

    let actual_target = fs::read_link(link_path).ok();
    let resolves_to_expected = actual_target
        .as_deref()
        .is_some_and(|target| target == expected_bundle_cli)
        || matches!(
            (
                fs::canonicalize(link_path),
                fs::canonicalize(expected_bundle_cli)
            ),
            (Ok(actual), Ok(expected)) if actual == expected
        );

    if resolves_to_expected {
        CliLinkStatus::Linked {
            link_path: link_path.to_path_buf(),
            target_path: expected_target,
        }
    } else {
        CliLinkStatus::Drifted {
            link_path: link_path.to_path_buf(),
            actual_target,
            expected_target,
        }
    }
}

/// Relinks `link_path` to `expected_bundle_cli`, failing closed when `allow_overwrite` is
/// `false` and the live path on disk would clobber a regular file or non-Alan symlink.
pub(crate) fn relink_cli_to_bundle_guarded(
    link_path: &Path,
    expected_bundle_cli: &Path,
    allow_overwrite: bool,
) -> Result<()> {
    if !allow_overwrite {
        let live = inspect_cli_link_at(link_path, expected_bundle_cli);
        if let Some(warning) = live.overwrite_warning() {
            return Err(anyhow!(
                "confirmation required before overwriting: {warning}"
            ));
        }
    }
    relink_cli_to_bundle_at(link_path, expected_bundle_cli)
}

/// Atomically points `link_path` at `expected_bundle_cli` by creating a sibling
/// temporary symlink and renaming it over `link_path`.
///
/// Refuses when `expected_bundle_cli` is not an existing file, and when
/// `link_path` is a directory. Any existing entry at `link_path` — an unowned
/// standalone copy, a stale symlink, or a broken symlink — is replaced by a
/// single `rename(2)`, so readers never observe a missing `alan`.
pub(crate) fn relink_cli_to_bundle_at(link_path: &Path, expected_bundle_cli: &Path) -> Result<()> {
    if !fs::metadata(expected_bundle_cli).is_ok_and(|m| m.is_file()) {
        return Err(anyhow!(
            "bundled alan CLI is not an existing file: {}",
            expected_bundle_cli.display()
        ));
    }
    if fs::symlink_metadata(link_path).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink()) {
        return Err(anyhow!(
            "refusing to replace directory at CLI link path: {}",
            link_path.display()
        ));
    }
    #[cfg(unix)]
    {
        atomic_symlink_replace(link_path, expected_bundle_cli)
    }
    #[cfg(not(unix))]
    {
        Err(anyhow!(
            "atomic CLI relink is only supported on Unix platforms: {}",
            link_path.display()
        ))
    }
}

#[cfg(unix)]
fn atomic_symlink_replace(link_path: &Path, expected_bundle_cli: &Path) -> Result<()> {
    let parent = link_path.parent().ok_or_else(|| {
        anyhow!(
            "CLI link path has no parent directory: {}",
            link_path.display()
        )
    })?;
    fs::create_dir_all(parent)
        .with_context(|| format!("create parent directory {}", parent.display()))?;

    let file_name = link_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("alan");
    let pid = std::process::id();
    let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{file_name}.{pid}.{seq}.link"));

    std::os::unix::fs::symlink(expected_bundle_cli, &tmp)
        .with_context(|| format!("create temporary symlink {}", tmp.display()))?;

    if let Err(err) = fs::rename(&tmp, link_path) {
        let _ = fs::remove_file(&tmp);
        return Err(err).with_context(|| {
            format!(
                "atomically rename {} to {}",
                tmp.display(),
                link_path.display()
            )
        });
    }
    Ok(())
}

#[cfg(test)]
#[path = "integrations_tests.rs"]
mod tests;
