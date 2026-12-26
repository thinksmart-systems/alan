//! Installed release provenance receipt (`<system_store>/services/updater/install-receipt.json`)
//! and commit-aware update decision logic for channel-neutral builds.

use super::ReleaseChannel;
use super::app_bundle::app_bundle_version_matches;
use super::archive::{is_valid_sha256_hex, sha256_file};
use super::ownership::canonicalize_with_existing_ancestor;
use super::semver::parse_semver;
use alan_os_host::SystemStorePaths;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const RECEIPT_FILE_NAME: &str = "install-receipt.json";
const APP_RECEIPT_FILE_NAME: &str = "app-install-receipt.json";
const MAX_RECEIPT_BYTES: u64 = 64 * 1024;

const fn default_receipt_schema_version() -> u64 {
    1
}

/// Persisted release provenance written by `alan update` and `install.sh` under System Store.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct InstallReceipt {
    #[serde(default = "default_receipt_schema_version")]
    pub schema_version: u64,
    pub version: String,
    pub channel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_bundle_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_at_rfc3339: Option<String>,
}

/// Pure comparison outcome between the running build and a candidate release manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UpdateDecision {
    pub effective_current_version: String,
    pub effective_current_channel: ReleaseChannel,
    pub is_newer: bool,
    pub is_same: bool,
    pub is_older: bool,
    pub is_channel_switch: bool,
    pub same_commit_build: bool,
}

/// Resolve `<system_store>/services/updater/install-receipt.json`.
pub(crate) fn install_receipt_path(store: &SystemStorePaths) -> Result<PathBuf> {
    Ok(store.service("updater")?.join(RECEIPT_FILE_NAME))
}

/// Resolve `<system_store>/services/updater/app-install-receipt.json`.
pub(crate) fn app_install_receipt_path(store: &SystemStorePaths) -> Result<PathBuf> {
    Ok(store.service("updater")?.join(APP_RECEIPT_FILE_NAME))
}

/// Return `true` when `raw` is a valid 7..=40 ASCII hex Git commit SHA.
pub(crate) fn is_git_commit_hex(raw: &str) -> bool {
    let trimmed = raw.trim();
    (7..=40).contains(&trimmed.len()) && trimmed.bytes().all(|c| c.is_ascii_hexdigit())
}

/// Return `true` when `a` and `b` are valid hex Git SHAs (7..=40 chars) that match exactly or by prefix.
pub(crate) fn commits_match(a: &str, b: &str) -> bool {
    let a = a.trim();
    let b = b.trim();
    if !is_git_commit_hex(a) || !is_git_commit_hex(b) {
        return false;
    }
    let a_lower = a.to_ascii_lowercase();
    let b_lower = b.to_ascii_lowercase();
    if a_lower.len() <= b_lower.len() {
        b_lower.starts_with(&a_lower)
    } else {
        a_lower.starts_with(&b_lower)
    }
}

fn cached_current_exe_sha256() -> Option<String> {
    static CURRENT_EXE_SHA256: OnceLock<Option<String>> = OnceLock::new();
    CURRENT_EXE_SHA256
        .get_or_init(|| {
            let exe = std::env::current_exe().ok()?;
            sha256_file(&exe).ok()
        })
        .clone()
}

fn write_receipt_file(
    receipt_path: &Path,
    receipt: &InstallReceipt,
    clear_passive_cache: bool,
) -> Result<()> {
    let parent = receipt_path
        .parent()
        .context("install receipt path has no parent directory")?;
    std::fs::create_dir_all(parent)
        .with_context(|| format!("create updater state directory `{}`", parent.display()))?;
    if let Ok(meta) = std::fs::symlink_metadata(receipt_path) {
        ensure!(
            meta.is_file() && !meta.file_type().is_symlink(),
            "refusing to overwrite non-regular install receipt `{}`",
            receipt_path.display()
        );
    }

    let tmp_path = parent.join(format!(".install-receipt.tmp.{}", uuid::Uuid::new_v4()));
    let encoded = serde_json::to_vec_pretty(receipt).context("serialize install receipt")?;
    std::fs::write(&tmp_path, encoded)
        .with_context(|| format!("write temporary install receipt `{}`", tmp_path.display()))?;
    if let Ok(file) = std::fs::File::open(&tmp_path) {
        let _ = file.sync_all();
    }
    if let Err(err) = std::fs::rename(&tmp_path, receipt_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err).with_context(|| {
            format!(
                "atomically publish install receipt `{}`",
                receipt_path.display()
            )
        });
    }

    if clear_passive_cache {
        let cache_path = parent.join("last-check.json");
        if let Ok(meta) = std::fs::symlink_metadata(&cache_path)
            && meta.is_file()
            && !meta.file_type().is_symlink()
        {
            let _ = std::fs::remove_file(&cache_path);
        }
    }
    Ok(())
}

/// Atomically persist `install-receipt.json` under System Store and invalidate any stale passive cache.
pub(crate) fn write_install_receipt(
    store: &SystemStorePaths,
    receipt: &InstallReceipt,
) -> Result<()> {
    let receipt_path = install_receipt_path(store)?;
    write_receipt_file(&receipt_path, receipt, true)
}

/// Atomically persist `app-install-receipt.json` independently of standalone CLI updates.
pub(crate) fn write_app_install_receipt(
    store: &SystemStorePaths,
    receipt: &InstallReceipt,
) -> Result<()> {
    let receipt_path = app_install_receipt_path(store)?;
    write_receipt_file(&receipt_path, receipt, false)
}

fn read_receipt_file(path: &Path) -> Option<(InstallReceipt, ReleaseChannel)> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > MAX_RECEIPT_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let parsed = serde_json::from_slice::<InstallReceipt>(&bytes).ok()?;
    if parsed.schema_version != 1 {
        return None;
    }
    let channel = ReleaseChannel::parse(&parsed.channel).ok()?;
    let _ = parse_semver(&parsed.version).ok()?;
    Some((parsed, channel))
}

/// Read persisted provenance for an installed `Alan.app` bundle independently of standalone CLI
/// receipts, checking `app-install-receipt.json` first and falling back to `install-receipt.json`.
pub(crate) fn read_matching_app_receipt_in(
    store: &SystemStorePaths,
    app_path: &Path,
    installed_version: &str,
    installed_commit: Option<&str>,
) -> Option<(InstallReceipt, ReleaseChannel)> {
    let canonical_app = canonicalize_with_existing_ancestor(app_path).ok()?;
    let bundled_cli = app_path.join("Contents/Resources/bin/alan");
    let mut cached_bundled_sha: Option<Option<String>> = None;

    for path in [
        app_install_receipt_path(store).ok(),
        install_receipt_path(store).ok(),
    ]
    .into_iter()
    .flatten()
    {
        let Some((parsed, channel)) = read_receipt_file(&path) else {
            continue;
        };
        if !app_bundle_version_matches(installed_version, &parsed.version) {
            continue;
        }
        let Some(receipt_app_path) = parsed.app_bundle_path.as_deref() else {
            continue;
        };
        let Ok(canonical_receipt) =
            canonicalize_with_existing_ancestor(Path::new(receipt_app_path))
        else {
            continue;
        };
        if canonical_receipt != canonical_app {
            continue;
        }

        let norm_installed_commit = installed_commit.map(str::trim).filter(|s| !s.is_empty());
        let norm_receipt_commit = parsed
            .commit
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut bound = false;
        if let (Some(inst_c), Some(rec_c)) = (norm_installed_commit, norm_receipt_commit) {
            if !commits_match(rec_c, inst_c) {
                continue;
            }
            bound = true;
        }
        if let Some(expected_sha) = parsed
            .binary_sha256
            .as_deref()
            .map(str::trim)
            .filter(|s| is_valid_sha256_hex(s))
        {
            let actual = cached_bundled_sha
                .get_or_insert_with(|| sha256_file(&bundled_cli).ok())
                .as_deref();
            if !actual.is_some_and(|a| a.eq_ignore_ascii_case(expected_sha)) {
                continue;
            }
            bound = true;
        }
        if bound {
            return Some((parsed, channel));
        }
    }
    None
}

/// Sibling `./manifest.json` packaged alongside `./alan` inside release tarballs.
#[derive(Debug, Deserialize)]
struct SiblingArchiveManifest {
    version: String,
    channel: String,
    #[serde(default)]
    commit: Option<String>,
    #[serde(default)]
    binary_sha256: Option<String>,
}

/// Recover provenance from a cryptographically verified sibling `manifest.json` next to `exe`
/// (e.g. a manually extracted release tarball `./alan` + `./manifest.json`).
pub(crate) fn read_matching_sibling_manifest_for_exe(
    exe: Option<&Path>,
    compiled_version: &str,
    compiled_commit: &str,
) -> Option<(InstallReceipt, ReleaseChannel)> {
    let exe_path = exe?;
    read_matching_sibling_manifest_with_hash(exe_path, compiled_version, compiled_commit, || {
        sha256_file(exe_path).ok()
    })
}

pub(crate) fn read_matching_sibling_manifest_with_hash(
    exe_path: &Path,
    compiled_version: &str,
    compiled_commit: &str,
    resolve_exe_sha256: impl FnOnce() -> Option<String>,
) -> Option<(InstallReceipt, ReleaseChannel)> {
    let manifest_path = exe_path.parent()?.join("manifest.json");
    let meta = std::fs::symlink_metadata(&manifest_path).ok()?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > MAX_RECEIPT_BYTES {
        return None;
    }
    let bytes = std::fs::read(&manifest_path).ok()?;
    let parsed = serde_json::from_slice::<SiblingArchiveManifest>(&bytes).ok()?;
    let channel = ReleaseChannel::parse(&parsed.channel).ok()?;
    let manifest_sv = parse_semver(&parsed.version).ok()?;
    let compiled_sv = parse_semver(compiled_version).ok()?;
    if (manifest_sv.major, manifest_sv.minor, manifest_sv.patch)
        != (compiled_sv.major, compiled_sv.minor, compiled_sv.patch)
    {
        return None;
    }
    let expected_sha = parsed
        .binary_sha256
        .as_deref()
        .map(str::trim)
        .filter(|s| is_valid_sha256_hex(s))?
        .to_ascii_lowercase();
    let norm_compiled = compiled_commit.trim();
    if let Some(manifest_commit) = parsed
        .commit
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && is_git_commit_hex(norm_compiled)
        && !commits_match(manifest_commit, norm_compiled)
    {
        return None;
    }
    let actual_sha = resolve_exe_sha256()?;
    if !actual_sha.eq_ignore_ascii_case(&expected_sha) {
        return None;
    }
    Some((
        InstallReceipt {
            schema_version: 1,
            version: parsed.version,
            channel: channel.as_str().to_string(),
            tag: None,
            commit: parsed.commit,
            archive_sha256: None,
            binary_sha256: Some(expected_sha),
            app_bundle_path: None,
            cli_path: Some(exe_path.display().to_string()),
            installed_at_rfc3339: None,
        },
        channel,
    ))
}

/// Read `install-receipt.json` (or a verified sibling `manifest.json` next to `current_exe`) when
/// it cryptographically or commit-wise matches the running binary.
pub(crate) fn read_matching_receipt_in(
    store: &SystemStorePaths,
    compiled_version: &str,
    compiled_commit: &str,
) -> Option<(InstallReceipt, ReleaseChannel)> {
    read_matching_receipt_with_hash_in(
        store,
        compiled_version,
        compiled_commit,
        cached_current_exe_sha256,
    )
    .or_else(|| {
        let exe = std::env::current_exe().ok()?;
        read_matching_sibling_manifest_with_hash(
            &exe,
            compiled_version,
            compiled_commit,
            cached_current_exe_sha256,
        )
    })
}

pub(crate) fn read_matching_receipt_with_hash_in(
    store: &SystemStorePaths,
    compiled_version: &str,
    compiled_commit: &str,
    resolve_exe_sha256: impl FnOnce() -> Option<String>,
) -> Option<(InstallReceipt, ReleaseChannel)> {
    let path = install_receipt_path(store).ok()?;
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > MAX_RECEIPT_BYTES {
        return None;
    }
    let bytes = std::fs::read(&path).ok()?;
    let parsed = serde_json::from_slice::<InstallReceipt>(&bytes).ok()?;
    if parsed.schema_version != 1 {
        return None;
    }
    let channel = ReleaseChannel::parse(&parsed.channel).ok()?;
    let receipt_sv = parse_semver(&parsed.version).ok()?;
    let compiled_sv = parse_semver(compiled_version).ok()?;
    if (receipt_sv.major, receipt_sv.minor, receipt_sv.patch)
        != (compiled_sv.major, compiled_sv.minor, compiled_sv.patch)
    {
        return None;
    }

    let norm_compiled = compiled_commit.trim();
    if let Some(receipt_commit) = parsed
        .commit
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !norm_compiled.is_empty()
    {
        return commits_match(receipt_commit, norm_compiled).then_some((parsed, channel));
    }

    // Legacy receipts written without `commit` (or dev/test builds with empty ALAN_BUILD_COMMIT)
    // recover provenance by cryptographically verifying `binary_sha256` against the running binary.
    let expected_sha = parsed
        .binary_sha256
        .as_deref()
        .map(str::trim)
        .filter(|s| is_valid_sha256_hex(s))?
        .to_ascii_lowercase();
    let actual_sha = resolve_exe_sha256()?;
    (actual_sha.eq_ignore_ascii_case(&expected_sha)).then_some((parsed, channel))
}

/// Evaluate whether a candidate release represents an upgrade, channel switch, downgrade, or
/// identical channel-neutral build promoted byte-for-byte from `beta` to `stable`.
#[expect(
    clippy::too_many_arguments,
    reason = "pure decision helper accepts explicit build, receipt, and manifest provenance"
)]
pub(crate) fn evaluate_update_decision(
    current_version: &str,
    current_commit: &str,
    binary_channel: ReleaseChannel,
    configured_channel: Option<ReleaseChannel>,
    selected_channel: Option<ReleaseChannel>,
    matching_receipt: Option<(&str, ReleaseChannel)>,
    candidate_version: &str,
    candidate_channel: ReleaseChannel,
    candidate_commit: Option<&str>,
    explicit_version: bool,
    explicit_channel_arg: Option<ReleaseChannel>,
) -> Result<UpdateDecision> {
    let current_bin_sv = parse_semver(current_version)
        .with_context(|| format!("invalid current binary version `{current_version}`"))?;
    let candidate_sv = parse_semver(candidate_version)
        .with_context(|| format!("invalid candidate release version `{candidate_version}`"))?;

    let (effective_version, effective_channel) = match matching_receipt {
        Some((receipt_ver, receipt_ch)) if parse_semver(receipt_ver).is_ok() => {
            (receipt_ver, receipt_ch)
        }
        // Receipt-less channel-neutral beta installed via an older updater that persisted
        // `channel.json = beta`: returning to Stable must still be treated as a channel switch
        // rather than a blocked downgrade when beta's base version exceeds Stable.
        _ if current_bin_sv.pre.is_empty()
            && configured_channel == Some(ReleaseChannel::Beta)
            && candidate_channel == ReleaseChannel::Stable
            && selected_channel == Some(ReleaseChannel::Stable) =>
        {
            (current_version, ReleaseChannel::Beta)
        }
        _ => (current_version, binary_channel),
    };

    let norm_current_commit = current_commit.trim();
    let norm_candidate_commit = candidate_commit.map(str::trim).filter(|s| !s.is_empty());
    let same_commit = !norm_current_commit.is_empty()
        && norm_candidate_commit.is_some_and(|cand| commits_match(norm_current_commit, cand));
    let same_base_semver = (
        current_bin_sv.major,
        current_bin_sv.minor,
        current_bin_sv.patch,
    ) == (candidate_sv.major, candidate_sv.minor, candidate_sv.patch);

    // Channel-neutral builds at the exact same Git commit and base SemVer are byte-for-byte
    // identical across `beta` and promoted `stable`, avoiding both beta loops and redundant downloads.
    if !explicit_version && same_commit && same_base_semver && current_bin_sv.pre.is_empty() {
        return Ok(UpdateDecision {
            effective_current_version: effective_version.to_string(),
            effective_current_channel: candidate_channel,
            is_newer: false,
            is_same: true,
            is_older: false,
            is_channel_switch: false,
            same_commit_build: true,
        });
    }

    // Channel-neutral binary on `beta` without an install receipt (e.g. upgraded by an older
    // updater that did not write `install-receipt.json`): a newer `beta` at a different commit
    // on the same or higher base SemVer must be recognized as an update rather than a downgrade.
    if !explicit_version
        && matching_receipt.is_none()
        && current_bin_sv.pre.is_empty()
        && selected_channel == Some(ReleaseChannel::Beta)
        && candidate_channel == ReleaseChannel::Beta
        && !candidate_sv.pre.is_empty()
        && !norm_current_commit.is_empty()
        && norm_candidate_commit.is_some()
        && !same_commit
        && (candidate_sv.major, candidate_sv.minor, candidate_sv.patch)
            >= (
                current_bin_sv.major,
                current_bin_sv.minor,
                current_bin_sv.patch,
            )
    {
        return Ok(UpdateDecision {
            effective_current_version: effective_version.to_string(),
            effective_current_channel: ReleaseChannel::Beta,
            is_newer: true,
            is_same: false,
            is_older: false,
            is_channel_switch: false,
            same_commit_build: false,
        });
    }

    // Channel-neutral binary without an install receipt (e.g. manually extracted beta archive)
    // evaluated against a Stable release on the exact same base SemVer: when both carry valid
    // commit metadata and the commits differ, treat the Stable build as an update instead of
    // declaring the older build current.
    if matching_receipt.is_none()
        && current_bin_sv.pre.is_empty()
        && candidate_channel == ReleaseChannel::Stable
        && candidate_sv.pre.is_empty()
        && same_base_semver
        && is_git_commit_hex(norm_current_commit)
        && norm_candidate_commit.is_some_and(is_git_commit_hex)
        && !same_commit
    {
        return Ok(UpdateDecision {
            effective_current_version: effective_version.to_string(),
            effective_current_channel: effective_channel,
            is_newer: true,
            is_same: false,
            is_older: false,
            is_channel_switch: false,
            same_commit_build: false,
        });
    }

    let effective_sv = parse_semver(effective_version)?;
    let is_newer = candidate_sv > effective_sv;
    let is_same = candidate_sv == effective_sv;
    let is_older = candidate_sv < effective_sv;
    let is_channel_switch = selected_channel == Some(candidate_channel)
        && candidate_channel != effective_channel
        && !(explicit_version && explicit_channel_arg.is_none());

    Ok(UpdateDecision {
        effective_current_version: effective_version.to_string(),
        effective_current_channel: effective_channel,
        is_newer,
        is_same,
        is_older,
        is_channel_switch,
        same_commit_build: false,
    })
}

/// Best-effort persistence of `install-receipt.json` after an update or same-commit promotion.
pub(crate) fn persist_receipt_best_effort(
    store: &SystemStorePaths,
    manifest: &super::ReleaseManifest,
    channel: ReleaseChannel,
    archive_sha256: &str,
    binary_sha256: Option<&str>,
    app_bundle_path: Option<&std::path::Path>,
    installed_binary: &std::path::Path,
) {
    let rec = InstallReceipt {
        schema_version: 1,
        version: manifest.version.clone(),
        channel: channel.as_str().to_string(),
        tag: Some(manifest.tag.clone()),
        commit: manifest
            .commit
            .clone()
            .or_else(|| manifest.target_sha.clone()),
        archive_sha256: Some(archive_sha256.to_string()),
        binary_sha256: binary_sha256.map(ToString::to_string),
        app_bundle_path: app_bundle_path.map(|p| p.display().to_string()),
        cli_path: Some(installed_binary.display().to_string()),
        installed_at_rfc3339: Some(chrono::Utc::now().to_rfc3339()),
    };
    let _ = write_install_receipt(store, &rec);
}

/// Best-effort persistence of `app-install-receipt.json` whenever `Alan.app` is installed or
/// confirmed on a same-commit promotion, leaving it untouched during `--no-app` CLI updates.
pub(crate) fn persist_app_receipt_best_effort(
    store: &SystemStorePaths,
    manifest: &super::ReleaseManifest,
    channel: ReleaseChannel,
    app_archive_sha256: &str,
    bundled_cli_sha256: Option<&str>,
    app_bundle_path: &Path,
) {
    let rec = InstallReceipt {
        schema_version: 1,
        version: manifest.version.clone(),
        channel: channel.as_str().to_string(),
        tag: Some(manifest.tag.clone()),
        commit: manifest
            .commit
            .clone()
            .or_else(|| manifest.target_sha.clone()),
        archive_sha256: Some(app_archive_sha256.to_string()),
        binary_sha256: bundled_cli_sha256.map(ToString::to_string),
        app_bundle_path: Some(app_bundle_path.display().to_string()),
        cli_path: None,
        installed_at_rfc3339: Some(chrono::Utc::now().to_rfc3339()),
    };
    let _ = write_app_install_receipt(store, &rec);
}

#[cfg(test)]
#[path = "receipt_tests.rs"]
mod tests;
