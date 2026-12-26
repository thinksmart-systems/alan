//! Hidden internal CLI entrypoint backing the `desktop-fileserver` Quartermaster package
//! (`/srv/desktop` -> `/mnt/desktop`) and Phase C3 `Alan.app` local `/mnt/term/ui/<app>` export.

use std::path::PathBuf;
use std::sync::Arc;

use alan_service_manager::desktopfs::{
    DesktopFs, DesktopFsConfig, UnixNshAgentBridge, default_nsh_discovery_dirs, default_platform,
    serve_stdio,
};
use anyhow::Result;
use clap::Args;

const ENV_DESKTOPFS_ALLOW_APPS: &str = "ALAN_DESKTOPFS_ALLOW_APPS";
const ENV_DESKTOPFS_ALLOW_FULL_SCREEN: &str = "ALAN_DESKTOPFS_ALLOW_FULL_SCREEN";
pub(crate) const ENV_DESKTOPFS_NSH_DISCOVERY_DIRS: &str = "ALAN_DESKTOPFS_NSH_DISCOVERY_DIRS";
const ENV_DESKTOPFS_TAINTED: &str = "ALAN_DESKTOPFS_TAINTED";

/// Hidden arguments for `alan __fileserver-desktop`.
#[derive(Debug, Default, Args)]
pub struct FileserverDesktopArgs {
    /// Explicit allowlisted app/bundle IDs (repeatable; also `ALAN_DESKTOPFS_ALLOW_APPS`).
    #[arg(long = "allow-app", hide = true)]
    pub allow_apps: Vec<String>,
    /// Explicit `nsh-agent/0.3` discovery directories (repeatable; also `ALAN_DESKTOPFS_NSH_DISCOVERY_DIRS`).
    #[arg(long = "nsh-discovery-dir", hide = true)]
    pub nsh_discovery_dirs: Vec<PathBuf>,
    /// Explicitly opt into whole-screen observation on `/mnt/desktop/screen` (default: window-scoped).
    #[arg(long = "allow-full-screen", hide = true)]
    pub allow_full_screen: bool,
    /// Enforce read-only mode even if mounted read-write.
    #[arg(long = "read-only", hide = true)]
    pub read_only: bool,
    /// Start with `context_tainted = true` so all GUI mutations require single-action human Yield.
    #[arg(long = "tainted", hide = true)]
    pub tainted: bool,
}

fn parse_allow_apps(args: &[String], env_val: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = args
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    if let Some(raw) = env_val {
        for part in raw.split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
                out.push(trimmed.to_string());
            }
        }
    }
    out
}

pub(crate) fn parse_discovery_dirs(
    args: &[PathBuf],
    env_val: Option<&std::ffi::OsStr>,
) -> Vec<PathBuf> {
    let mut out = Vec::with_capacity(args.len());
    for path in args {
        if !path.as_os_str().is_empty() && !out.contains(path) {
            out.push(path.clone());
        }
    }
    if let Some(raw) = env_val {
        for path in std::env::split_paths(raw) {
            if !path.as_os_str().is_empty() && !out.contains(&path) {
                out.push(path);
            }
        }
    }
    out
}

/// Resolve `nsh-agent/0.3` discovery dirs: explicit CLI flags or `ALAN_DESKTOPFS_NSH_DISCOVERY_DIRS`
/// take precedence; when both are unset, fall back to existing default ThinkSmart app discovery dirs.
pub(crate) fn resolve_discovery_dirs(
    args: &[PathBuf],
    env_val: Option<&std::ffi::OsStr>,
) -> Vec<PathBuf> {
    resolve_discovery_dirs_with_defaults(args, env_val, default_nsh_discovery_dirs)
}

fn resolve_discovery_dirs_with_defaults(
    args: &[PathBuf],
    env_val: Option<&std::ffi::OsStr>,
    defaults: impl FnOnce() -> Vec<PathBuf>,
) -> Vec<PathBuf> {
    if !args.is_empty() || env_val.is_some() {
        parse_discovery_dirs(args, env_val)
    } else {
        defaults()
    }
}

/// Serve `desktopfs` over stdio using framed `aP` wire transport.
pub async fn run(args: FileserverDesktopArgs) -> Result<()> {
    let env_allow = std::env::var(ENV_DESKTOPFS_ALLOW_APPS).ok();
    let allowlisted_apps = parse_allow_apps(&args.allow_apps, env_allow.as_deref());
    let env_dirs = std::env::var_os(ENV_DESKTOPFS_NSH_DISCOVERY_DIRS);
    let discovery_dirs = resolve_discovery_dirs(&args.nsh_discovery_dirs, env_dirs.as_deref());
    let env_tainted = std::env::var(ENV_DESKTOPFS_TAINTED)
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
    let env_full_screen = std::env::var(ENV_DESKTOPFS_ALLOW_FULL_SCREEN)
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"));

    let config = DesktopFsConfig::new()
        .with_read_only(args.read_only)
        .with_allowlisted_apps(allowlisted_apps)
        .with_allow_full_screen_capture(args.allow_full_screen || env_full_screen)
        .with_context_tainted(args.tainted || env_tainted);
    let platform = default_platform();
    let nsh_bridge = Arc::new(UnixNshAgentBridge::new(discovery_dirs));
    let server = Arc::new(DesktopFs::new(platform, nsh_bridge, config));
    serve_stdio(server)
        .await
        .map_err(|err| anyhow::anyhow!("desktopfs stdio server failed: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::dispatch::{Cli, Commands, uses_product_stores};
    use clap::{CommandFactory, Parser};

    #[test]
    fn hidden_fileserver_desktop_subcommand_parses_and_stays_hidden_from_help() {
        let mut help = Vec::new();
        Cli::command().write_long_help(&mut help).unwrap();
        let help_text = String::from_utf8(help).unwrap();
        assert!(
            !help_text.contains("__fileserver-desktop"),
            "hidden subcommand leaked into help:\n{help_text}"
        );

        let parsed = Cli::try_parse_from(["alan", "__fileserver-desktop"]).unwrap();
        assert!(!uses_product_stores(parsed.command.as_ref()));
        assert!(matches!(
            parsed.command,
            Some(Commands::FileserverDesktop(FileserverDesktopArgs {
                ref allow_apps,
                ref nsh_discovery_dirs,
                allow_full_screen: false,
                read_only: false,
                tainted: false,
            })) if allow_apps.is_empty() && nsh_discovery_dirs.is_empty()
        ));

        let with_flags = Cli::try_parse_from([
            "alan",
            "__fileserver-desktop",
            "--allow-app",
            "com.apple.TextEdit",
            "--allow-app",
            "alan-gui",
            "--nsh-discovery-dir",
            "/tmp/nsh-apps",
            "--allow-full-screen",
            "--read-only",
            "--tainted",
        ])
        .unwrap();
        assert!(matches!(
            with_flags.command,
            Some(Commands::FileserverDesktop(FileserverDesktopArgs {
                ref allow_apps,
                ref nsh_discovery_dirs,
                allow_full_screen: true,
                read_only: true,
                tainted: true,
            })) if allow_apps == &vec!["com.apple.TextEdit".to_string(), "alan-gui".to_string()]
                && nsh_discovery_dirs == &vec![PathBuf::from("/tmp/nsh-apps")]
        ));
    }

    #[test]
    fn allow_app_and_discovery_dir_mergers_deduplicate_cleanly() {
        let apps = parse_allow_apps(
            &["com.apple.TextEdit".to_string()],
            Some("com.apple.TextEdit, alan-gui, , cadio"),
        );
        assert_eq!(apps, vec!["com.apple.TextEdit", "alan-gui", "cadio"]);

        let joined =
            std::env::join_paths([PathBuf::from("/tmp/a"), PathBuf::from("/tmp/b")]).unwrap();
        let dirs = parse_discovery_dirs(&[PathBuf::from("/tmp/a")], Some(joined.as_os_str()));
        assert_eq!(dirs, vec![PathBuf::from("/tmp/a"), PathBuf::from("/tmp/b")]);

        // Unset args and unset env falls back to default ThinkSmart discovery dirs.
        let defaults = vec![PathBuf::from("/tmp/default-m3")];
        assert_eq!(
            resolve_discovery_dirs_with_defaults(&[], None, || defaults.clone()),
            defaults
        );
        // Explicitly empty env overrides defaults (fail-closed opt-out).
        assert!(
            resolve_discovery_dirs_with_defaults(&[], Some(std::ffi::OsStr::new("")), || {
                vec![PathBuf::from("/tmp/default-m3")]
            })
            .is_empty()
        );
    }
}
