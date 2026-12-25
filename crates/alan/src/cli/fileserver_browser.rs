//! Hidden internal CLI entrypoint backing the `browser-fileserver` Quartermaster package.

use std::path::PathBuf;
use std::sync::Arc;

use alan_service_manager::browserfs::{
    BROWSER_HOST_CONFIRM_KEY_ENV, BrowserFs, CdpBrowserBackend, IsolatedChromiumConfig,
    PrimaryBridgePolicy, WsCdpTransport, parse_browser_confirm_key_hex,
    resolve_browser_storage_dirs, serve_stdio,
};
use anyhow::{Context, Result};
use clap::Args;

const ENV_PROFILE_DIR: &str = "ALAN_BROWSERFS_PROFILE_DIR";
const ENV_DOWNLOADS_DIR: &str = "ALAN_BROWSERFS_DOWNLOADS_DIR";
const ENV_CHROMIUM_BIN: &str = "ALAN_BROWSERFS_CHROMIUM_BIN";
const ENV_CDP_URL: &str = "ALAN_BROWSERFS_CDP_URL";
const ENV_HEADLESS: &str = "ALAN_BROWSERFS_HEADLESS";
const ENV_BRIDGE_ENABLED: &str = "ALAN_BROWSERFS_PRIMARY_BRIDGE_ENABLED";
const ENV_BRIDGE_URL: &str = "ALAN_BROWSERFS_PRIMARY_BRIDGE_URL";
const ENV_BRIDGE_DOMAINS: &str = "ALAN_BROWSERFS_PRIMARY_BRIDGE_DOMAINS";
const ENV_BRIDGE_TABS: &str = "ALAN_BROWSERFS_PRIMARY_BRIDGE_TABS";
const ENV_BRIDGE_ALLOW_MUTATIONS: &str = "ALAN_BROWSERFS_PRIMARY_BRIDGE_ALLOW_MUTATIONS";

/// Hidden arguments for `alan __fileserver-browser`.
#[derive(Debug, Default, Args)]
pub struct FileserverBrowserArgs {
    /// Dedicated Workstation-owned isolated Chromium profile directory.
    #[arg(long = "profile-dir", hide = true)]
    pub profile_dir: Option<PathBuf>,
    /// Dedicated Workstation-owned downloads staging directory.
    #[arg(long = "downloads-dir", hide = true)]
    pub downloads_dir: Option<PathBuf>,
    /// Optional explicit Chromium/Chrome executable path.
    #[arg(long = "chromium-bin", hide = true)]
    pub chromium_bin: Option<PathBuf>,
    /// Optional loopback CDP HTTP base URL (for externally managed VM Chromium or tests).
    #[arg(long = "cdp-url", hide = true)]
    pub cdp_url: Option<String>,
    /// Run isolated Chromium headless when spawning lazily.
    #[arg(long = "headless", hide = true)]
    pub headless: bool,
    /// Enforce read-only mode even if mounted read-write.
    #[arg(long = "read-only", hide = true)]
    pub read_only: bool,
    /// Explicitly opt in to the primary browser bridge (disabled by default).
    #[arg(long = "primary-bridge-enabled", hide = true)]
    pub primary_bridge_enabled: bool,
    /// Loopback CDP/extension relay URL for the opt-in primary browser bridge.
    #[arg(long = "primary-bridge-url", hide = true)]
    pub primary_bridge_url: Option<String>,
    /// Operator-approved domain for the opt-in primary browser bridge (repeatable).
    #[arg(long = "primary-bridge-domain", hide = true)]
    pub primary_bridge_domains: Vec<String>,
    /// Operator-approved tab ID for the opt-in primary browser bridge (repeatable).
    #[arg(long = "primary-bridge-tab", hide = true)]
    pub primary_bridge_tabs: Vec<String>,
    /// Permit mutations on explicitly bridged primary-browser tabs (default: read-only).
    #[arg(long = "primary-bridge-allow-mutations", hide = true)]
    pub primary_bridge_allow_mutations: bool,
}

/// Serve `browserfs` over stdio using framed `aP` wire transport.
pub async fn run(args: FileserverBrowserArgs) -> Result<()> {
    let profile_override = args
        .profile_dir
        .map(|p| p.display().to_string())
        .or_else(|| env_non_empty(ENV_PROFILE_DIR));
    let downloads_override = args
        .downloads_dir
        .map(|p| p.display().to_string())
        .or_else(|| env_non_empty(ENV_DOWNLOADS_DIR));
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let xdg_data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);

    let (profile_dir, downloads_dir) = resolve_browser_storage_dirs(
        profile_override.as_deref(),
        downloads_override.as_deref(),
        home.as_deref(),
        xdg_data_home.as_deref(),
    )
    .context("resolve isolated Workstation browser profile directory")?;

    let chromium_bin = args
        .chromium_bin
        .or_else(|| env_non_empty(ENV_CHROMIUM_BIN).map(PathBuf::from));
    let cdp_endpoint_url = args.cdp_url.or_else(|| env_non_empty(ENV_CDP_URL));

    let headless = resolve_headless_mode(
        args.headless,
        env_non_empty(ENV_HEADLESS).as_deref(),
        cfg!(target_os = "linux"),
        env_non_empty("DISPLAY").as_deref(),
        env_non_empty("WAYLAND_DISPLAY").as_deref(),
    )?;

    let isolated_config = IsolatedChromiumConfig {
        profile_dir: profile_dir.clone(),
        downloads_dir: downloads_dir.clone(),
        chromium_bin,
        cdp_endpoint_url,
        headless,
    };
    let isolated_transport = Arc::new(
        WsCdpTransport::isolated(isolated_config)
            .context("configure isolated Chromium CDP transport")?,
    );
    let isolated_backend = Arc::new(
        CdpBrowserBackend::isolated(isolated_transport, &profile_dir, &downloads_dir)
            .context("initialize isolated Chromium browser backend")?,
    );

    let bridge_enabled = args.primary_bridge_enabled || env_truthy(ENV_BRIDGE_ENABLED);
    let primary_bridge = if bridge_enabled {
        let relay_url = args
            .primary_bridge_url
            .or_else(|| env_non_empty(ENV_BRIDGE_URL))
            .context("primary browser bridge enabled without loopback relay URL")?;
        let mut domains = args.primary_bridge_domains;
        if let Some(raw) = env_non_empty(ENV_BRIDGE_DOMAINS) {
            domains.extend(split_csv(&raw));
        }
        let mut tabs = args.primary_bridge_tabs;
        if let Some(raw) = env_non_empty(ENV_BRIDGE_TABS) {
            tabs.extend(split_csv(&raw));
        }
        let allow_mutations =
            args.primary_bridge_allow_mutations || env_truthy(ENV_BRIDGE_ALLOW_MUTATIONS);
        let policy = PrimaryBridgePolicy::enabled_for(domains, tabs, allow_mutations)
            .context("validate primary browser bridge scope")?;
        let relay_transport = Arc::new(
            WsCdpTransport::connect_loopback(relay_url)
                .context("validate primary browser bridge loopback relay endpoint")?,
        );
        let relay_backend = Arc::new(CdpBrowserBackend::primary_bridge_relay(relay_transport));
        Some((relay_backend, policy))
    } else {
        None
    };

    let mut fs = BrowserFs::with_primary_bridge(isolated_backend, primary_bridge, args.read_only);
    if let Some(raw_key) = env_non_empty(BROWSER_HOST_CONFIRM_KEY_ENV) {
        let key = parse_browser_confirm_key_hex(&raw_key)
            .context("invalid ALAN_BROWSERFS_HOST_CONFIRM_KEY hex")?;
        fs = fs.with_host_confirm_key(key);
    }
    let server = Arc::new(fs);
    serve_stdio(server)
        .await
        .map_err(|err| anyhow::anyhow!("browserfs stdio server failed: {err}"))
}

fn env_non_empty(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn env_truthy(key: &str) -> bool {
    env_non_empty(key).is_some_and(|v| matches!(v.as_str(), "1" | "true" | "TRUE" | "yes" | "YES"))
}

fn resolve_headless_mode(
    cli_headless: bool,
    env_headless: Option<&str>,
    is_linux: bool,
    display: Option<&str>,
    wayland_display: Option<&str>,
) -> Result<bool> {
    if cli_headless {
        return Ok(true);
    }
    if let Some(raw) = env_headless.map(str::trim).filter(|v| !v.is_empty()) {
        return match raw.to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" => Ok(true),
            "0" | "false" | "no" => Ok(false),
            _ => anyhow::bail!(
                "invalid {ENV_HEADLESS} value `{raw}`; expected 1/0, true/false, or yes/no"
            ),
        };
    }
    let has_display = display.is_some_and(|v| !v.trim().is_empty())
        || wayland_display.is_some_and(|v| !v.trim().is_empty());
    Ok(is_linux && !has_display)
}

fn split_csv(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::dispatch::{Cli, Commands, uses_product_stores};
    use clap::{CommandFactory, Parser};

    #[test]
    fn hidden_fileserver_browser_subcommand_parses_and_stays_hidden_from_help() {
        let mut help = Vec::new();
        Cli::command().write_long_help(&mut help).unwrap();
        let help_text = String::from_utf8(help).unwrap();
        assert!(
            !help_text.contains("__fileserver-browser"),
            "hidden subcommand leaked into help:\n{help_text}"
        );

        let parsed = Cli::try_parse_from(["alan", "__fileserver-browser"]).unwrap();
        assert!(!uses_product_stores(parsed.command.as_ref()));
        assert!(matches!(
            parsed.command,
            Some(Commands::FileserverBrowser(FileserverBrowserArgs {
                profile_dir: None,
                downloads_dir: None,
                chromium_bin: None,
                cdp_url: None,
                headless: false,
                read_only: false,
                primary_bridge_enabled: false,
                primary_bridge_url: None,
                primary_bridge_allow_mutations: false,
                ..
            }))
        ));

        let with_flags = Cli::try_parse_from([
            "alan",
            "__fileserver-browser",
            "--profile-dir",
            "/tmp/alan-browser-profile",
            "--cdp-url",
            "http://127.0.0.1:9222",
            "--primary-bridge-enabled",
            "--primary-bridge-url",
            "http://127.0.0.1:9333",
            "--primary-bridge-domain",
            "example.com",
            "--read-only",
        ])
        .unwrap();
        assert!(matches!(
            with_flags.command,
            Some(Commands::FileserverBrowser(FileserverBrowserArgs {
                profile_dir: Some(ref p),
                cdp_url: Some(ref url),
                read_only: true,
                primary_bridge_enabled: true,
                primary_bridge_url: Some(ref bridge_url),
                ref primary_bridge_domains,
                ..
            })) if p == std::path::Path::new("/tmp/alan-browser-profile")
                && url == "http://127.0.0.1:9222"
                && bridge_url == "http://127.0.0.1:9333"
                && primary_bridge_domains == &vec!["example.com".to_string()]
        ));
    }

    #[test]
    fn resolve_headless_mode_applies_cli_env_and_linux_display_precedence() {
        // CLI --headless always wins, even over ALAN_BROWSERFS_HEADLESS=0.
        assert!(resolve_headless_mode(true, Some("0"), true, Some(":0"), None).unwrap());
        // Explicit env overrides display detection on both Linux and non-Linux hosts.
        assert!(resolve_headless_mode(false, Some("1"), false, Some(":0"), None).unwrap());
        assert!(resolve_headless_mode(false, Some("true"), false, None, None).unwrap());
        assert!(!resolve_headless_mode(false, Some("0"), true, None, None).unwrap());
        assert!(!resolve_headless_mode(false, Some("false"), true, None, None).unwrap());
        // Invalid explicit env fails closed instead of silently ignoring typos.
        assert!(resolve_headless_mode(false, Some("maybe"), true, None, None).is_err());
        // Headless Linux without DISPLAY or WAYLAND_DISPLAY automatically selects headless.
        assert!(resolve_headless_mode(false, None, true, None, None).unwrap());
        assert!(resolve_headless_mode(false, None, true, Some("  "), Some("")).unwrap());
        // Desktop Linux with DISPLAY or WAYLAND_DISPLAY stays headed unless opted in.
        assert!(!resolve_headless_mode(false, None, true, Some(":0"), None).unwrap());
        assert!(!resolve_headless_mode(false, None, true, None, Some("wayland-0")).unwrap());
        // Non-Linux hosts (macOS) stay headed by default when unset.
        assert!(!resolve_headless_mode(false, None, false, None, None).unwrap());
    }
}
