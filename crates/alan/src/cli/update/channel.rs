//! Persisted release channel selection (`<system_store>/services/updater/channel.json`)
//! and `alan update channel` subcommand.

use super::app_bundle::AppUpdatePlan;
use super::semver::display_tag;
use super::{
    ReleaseChannel, ReleaseManifest, TargetArtifact, UpdateReport, current_binary_channel,
};
use alan_os_host::SystemStorePaths;
use anyhow::{Context, Result, ensure};
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const CHANNEL_FILE_NAME: &str = "channel.json";
const MAX_CHANNEL_BYTES: u64 = 4096;

/// Subcommands under `alan update`.
#[derive(Debug, Clone, Subcommand)]
pub enum UpdateCommand {
    /// Show or select the persisted release channel (`stable` or `beta`)
    Channel {
        /// Release channel to select (`stable` or `beta`); omit to show current selection
        #[arg(value_enum)]
        channel: Option<ReleaseChannel>,
        /// Emit structured JSON output
        #[arg(long)]
        json: bool,
    },
}

/// Source of the active effective release channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelSource {
    /// Explicitly saved in `<system_store>/services/updater/channel.json`.
    Configured,
    /// Inherited from the compiled channel of the running `alan` binary.
    BinaryDefault,
}

impl ChannelSource {
    /// Lowercase machine-readable identifier for JSON reports and display.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Configured => "configured",
            Self::BinaryDefault => "binary_default",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct PersistedChannel {
    channel: String,
}

/// Structured status output emitted for `alan update channel [--json]`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChannelStatusReport {
    /// Effective release channel (`"stable"` or `"beta"`).
    pub channel: String,
    /// Where the effective channel came from (`"configured"` or `"binary_default"`).
    pub source: String,
    /// Release channel compiled into the running `alan` binary.
    pub binary_channel: String,
    /// Version compiled into the running `alan` binary.
    pub binary_version: String,
    /// Whether the effective channel differs from the running binary's compiled channel.
    pub switch_pending: bool,
}

/// Resolve `<system_store>/services/updater/channel.json`.
pub fn configured_channel_path(store: &SystemStorePaths) -> Result<PathBuf> {
    Ok(store.service("updater")?.join(CHANNEL_FILE_NAME))
}

/// Read the persisted release channel selection, ignoring missing or invalid files cleanly.
pub fn read_configured_channel(store: &SystemStorePaths) -> Option<ReleaseChannel> {
    let path = configured_channel_path(store).ok()?;
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > MAX_CHANNEL_BYTES {
        return None;
    }
    let bytes = std::fs::read(&path).ok()?;
    let parsed = serde_json::from_slice::<PersistedChannel>(&bytes).ok()?;
    ReleaseChannel::parse(&parsed.channel).ok()
}

/// Atomically persist the selected release channel to `<system_store>/services/updater/channel.json`
/// and invalidate any cached `last-check.json` passive update notice.
pub fn write_configured_channel(store: &SystemStorePaths, channel: ReleaseChannel) -> Result<()> {
    let channel_path = configured_channel_path(store)?;
    let parent = channel_path
        .parent()
        .context("configured channel path has no parent directory")?;
    std::fs::create_dir_all(parent)
        .with_context(|| format!("create updater config directory `{}`", parent.display()))?;
    if let Ok(meta) = std::fs::symlink_metadata(&channel_path) {
        ensure!(
            meta.is_file() && !meta.file_type().is_symlink(),
            "refusing to overwrite non-regular channel file `{}`",
            channel_path.display()
        );
    }

    let tmp_path = parent.join(format!(".channel.tmp.{}", uuid::Uuid::new_v4()));
    let encoded = serde_json::to_vec_pretty(&PersistedChannel {
        channel: channel.as_str().to_string(),
    })
    .context("serialize configured release channel")?;
    std::fs::write(&tmp_path, encoded)
        .with_context(|| format!("write temporary channel config `{}`", tmp_path.display()))?;
    if let Err(err) = std::fs::rename(&tmp_path, &channel_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err).with_context(|| {
            format!(
                "atomically publish channel config `{}`",
                channel_path.display()
            )
        });
    }

    let cache_path = parent.join("last-check.json");
    remove_regular_file_if_present(&cache_path);
    Ok(())
}

fn remove_regular_file_if_present(path: &Path) {
    if let Ok(meta) = std::fs::symlink_metadata(path)
        && meta.is_file()
        && !meta.file_type().is_symlink()
    {
        let _ = std::fs::remove_file(path);
    }
}

/// Return the effective release channel and whether it came from `channel.json` or the binary/receipt.
pub fn effective_channel(store: Option<&SystemStorePaths>) -> (ReleaseChannel, ChannelSource) {
    if let Some(store) = store
        && let Some(configured) = read_configured_channel(store)
    {
        return (configured, ChannelSource::Configured);
    }
    let installed_channel = store
        .and_then(|s| {
            super::receipt::read_matching_receipt_in(
                s,
                env!("ALAN_VERSION"),
                super::current_build_commit(),
            )
        })
        .map(|(_, ch)| ch)
        .unwrap_or_else(current_binary_channel);
    (installed_channel, ChannelSource::BinaryDefault)
}

/// Persist `channel` in `store` and return whether it already matches the installed binary's channel.
pub fn set_configured_channel(store: &SystemStorePaths, channel: ReleaseChannel) -> Result<bool> {
    write_configured_channel(store, channel)?;
    let installed_channel = super::receipt::read_matching_receipt_in(
        store,
        env!("ALAN_VERSION"),
        super::current_build_commit(),
    )
    .map(|(_, ch)| ch)
    .unwrap_or_else(current_binary_channel);
    Ok(channel == installed_channel)
}

pub(super) fn run_channel_command(channel: Option<ReleaseChannel>, json: bool) -> Result<()> {
    let store = SystemStorePaths::detect()?;
    let matching_receipt = super::receipt::read_matching_receipt_in(
        &store,
        env!("ALAN_VERSION"),
        super::current_build_commit(),
    );
    let (installed_channel, installed_version) = match &matching_receipt {
        Some((receipt, receipt_channel)) => (*receipt_channel, receipt.version.as_str()),
        None => (current_binary_channel(), env!("ALAN_VERSION")),
    };
    let report =
        run_channel_command_with_store(&store, channel, installed_channel, installed_version)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_channel_report(&report, channel.is_some());
    }
    Ok(())
}

pub(crate) fn run_channel_command_with_store(
    store: &SystemStorePaths,
    selected: Option<ReleaseChannel>,
    binary_channel: ReleaseChannel,
    binary_version: &str,
) -> Result<ChannelStatusReport> {
    let (channel, source) = match selected {
        Some(chosen) => {
            write_configured_channel(store, chosen)?;
            (chosen, ChannelSource::Configured)
        }
        None => match read_configured_channel(store) {
            Some(configured) => (configured, ChannelSource::Configured),
            None => (binary_channel, ChannelSource::BinaryDefault),
        },
    };
    Ok(ChannelStatusReport {
        channel: channel.as_str().to_string(),
        source: source.as_str().to_string(),
        binary_channel: binary_channel.as_str().to_string(),
        binary_version: binary_version.to_string(),
        switch_pending: channel != binary_channel,
    })
}

fn print_channel_report(report: &ChannelStatusReport, updated_selection: bool) {
    let display_ver = display_tag(&report.binary_version);
    if updated_selection {
        if report.switch_pending {
            println!(
                "Release channel set to {} (active binary is {} {}). Run 'alan update' to switch.",
                report.channel, report.binary_channel, display_ver
            );
        } else {
            println!(
                "Release channel set to {} (matches active binary {}).",
                report.channel, display_ver
            );
        }
        return;
    }

    let source_label = if report.source == ChannelSource::Configured.as_str() {
        "configured"
    } else {
        "binary default"
    };
    println!("Release channel: {} ({source_label})", report.channel);
    println!("Active binary: {} {}", report.binary_channel, display_ver);
    if report.switch_pending {
        println!("Run 'alan update' to switch to {}.", report.channel);
    }
}

pub(super) fn print_human_report(report: &UpdateReport) {
    if report.checked_only {
        if report.update_available {
            if let Some(prev) = &report.previous_channel {
                println!(
                    "Update available (channel switch {prev} -> {}): {} -> {} ({})",
                    report.channel,
                    display_tag(&report.current_version),
                    display_tag(&report.target_version),
                    report.target
                );
                println!(
                    "Run `alan update --channel {}` to install into {}.",
                    report.channel, report.install_dir
                );
            } else {
                println!(
                    "Update available ({} channel): {} -> {} ({})",
                    report.channel,
                    display_tag(&report.current_version),
                    display_tag(&report.target_version),
                    report.target
                );
                println!("Run `alan update` to install into {}.", report.install_dir);
            }
        } else if report.status == "channel_switch" {
            let prev = report.previous_channel.as_deref().unwrap_or("current");
            println!(
                "Channel switch available ({prev} -> {}): {} -> {} ({})",
                report.channel,
                display_tag(&report.current_version),
                display_tag(&report.target_version),
                report.target
            );
            println!(
                "Run `alan update --channel {}` to install into {}.",
                report.channel, report.install_dir
            );
        } else if report.status == "downgrade_selected" {
            println!(
                "Selected version {} is older than installed {}.",
                display_tag(&report.target_version),
                display_tag(&report.current_version)
            );
        } else {
            println!(
                "alan is up to date ({}, {} channel).",
                display_tag(&report.current_version),
                report.channel
            );
        }
        print_human_app_status(report);
        return;
    }

    if !report.updated {
        println!(
            "alan is already up to date ({}, {} channel).",
            display_tag(&report.current_version),
            report.channel
        );
        print_human_app_status(report);
        return;
    }

    if report.cli_updated == Some(false) {
        println!(
            "alan CLI is already up to date ({}, {} channel) at {}.",
            display_tag(&report.current_version),
            report.channel,
            report.installed_binary
        );
    } else if let Some(prev) = &report.previous_channel {
        println!(
            "Updated alan {} -> {} ({}, switched {prev} -> {} channel) at {}.",
            display_tag(&report.current_version),
            display_tag(&report.target_version),
            report.target,
            report.channel,
            report.installed_binary
        );
    } else {
        println!(
            "Updated alan {} -> {} ({}, {} channel) at {}.",
            display_tag(&report.current_version),
            display_tag(&report.target_version),
            report.target,
            report.channel,
            report.installed_binary
        );
    }
    if !report.retired_legacy.is_empty() {
        println!(
            "Retired legacy installation files: {}.",
            report.retired_legacy.join(", ")
        );
    }
    print_human_app_status(report);
}

fn print_human_app_status(report: &UpdateReport) {
    let Some(app_path) = report.app_path.as_deref() else {
        return;
    };
    let target_ver = display_tag(&report.target_version);
    if report.checked_only {
        if report.app_update_available == Some(true) {
            if let Some(cur) = report.app_current_version.as_deref() {
                println!(
                    "Alan.app update available: {} -> {target_ver} at {app_path}.",
                    display_tag(cur)
                );
            } else {
                println!("Alan.app {target_ver} available (will install into {app_path}).");
            }
        } else {
            println!("Alan.app is up to date ({target_ver}) at {app_path}.");
        }
        return;
    }

    if report.app_updated == Some(true) {
        match report.app_current_version.as_deref() {
            Some(prev) => println!(
                "Updated Alan.app {} -> {target_ver} at {app_path}.",
                display_tag(prev)
            ),
            None => println!("Installed Alan.app {target_ver} at {app_path}."),
        }
    } else if let Some(cur) = report.app_current_version.as_deref() {
        println!(
            "Alan.app is up to date ({}) at {app_path}.",
            display_tag(cur)
        );
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "centralizes UpdateReport construction across check/up-to-date/update branches"
)]
pub(super) fn build_update_report(
    status: &str,
    manifest_channel: &ReleaseChannel,
    previous_channel: Option<String>,
    current_version: &str,
    manifest: &ReleaseManifest,
    target_triple: &str,
    update_available: bool,
    updated: bool,
    checked_only: bool,
    install_dir: &Path,
    installed_binary: &Path,
    manifest_url: &str,
    asset: String,
    target_artifact: &TargetArtifact,
    archive_sha256: String,
    binary_sha256: Option<String>,
    forced: bool,
    retired_legacy: Vec<String>,
    cli_updated: Option<bool>,
    app_plan: Option<&AppUpdatePlan>,
    app_updated: Option<bool>,
) -> UpdateReport {
    UpdateReport {
        status: status.to_string(),
        channel: manifest_channel.as_str().to_string(),
        previous_channel,
        current_version: current_version.to_string(),
        target_version: manifest.version.clone(),
        tag: manifest.tag.clone(),
        target: target_triple.to_string(),
        update_available,
        updated,
        checked_only,
        install_dir: install_dir.display().to_string(),
        installed_binary: installed_binary.display().to_string(),
        manifest_url: manifest_url.to_string(),
        asset,
        download_url: target_artifact.url.clone(),
        archive_sha256,
        binary_sha256,
        release_url: manifest.release_url.clone(),
        notes_url: manifest.notes_url.clone(),
        signed: target_artifact.signed,
        notarized: target_artifact.notarized,
        forced,
        retired_legacy,
        cli_updated,
        app_asset: app_plan.map(|p| p.asset.clone()),
        app_download_url: app_plan.map(|p| p.download_url.clone()),
        app_sha256: app_plan.map(|p| p.sha256.clone()),
        app_path: app_plan.map(|p| p.app_path.display().to_string()),
        app_current_version: app_plan.and_then(|p| p.current_version.clone()),
        app_update_available: app_plan.map(|p| p.needs_install),
        app_updated,
    }
}
