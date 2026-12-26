//! Phase 2 remote Tap registry, isolated `RemoteFetcher` trait, staged human-review store,
//! and anti-typosquatting package reference parsing (ADR-0074).

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::diff::CapabilityDiff;
use super::fs_safety::{ensure_owned_directory, ensure_owned_file};
use super::hygiene::ManualFileDiff;
use super::materializer::materialize_in_memory;
use super::risk::RunnerPinningNote;
use super::tuf::{
    OFFICIAL_TAP_ALIAS, OFFICIAL_TAP_DEFAULT_URL, PreviousTapVersions, TapAttestationRef,
    TapTargetEntry, TufRootMetadata, TufTargetsMetadata, bundled_official_root_json,
    parse_trusted_root_unexpired_allowed, root_fingerprint, validate_remote_url,
};
use super::types::{PackageSnapshot, validate_package_id};
use super::wire_docs::{PackageCapabilityBill, PackageManifestDoc};

const TAPS_FILE: &str = "taps.json";
const STAGED_FILE: &str = "staged.json";
const MAX_STORE_FILE_BYTES: u64 = 64 * 1024 * 1024;
const RESERVED_TAP_ALIASES: &[&str] = &[
    "local",
    "preinstalled",
    "mcp",
    "system",
    "installed",
    "staged",
    "taps",
    "lock",
    "catalog",
    "result",
    "status",
    "events",
    "ctl",
];

/// Default metadata fetch cap (1 MiB per TUF document or attestation).
pub const DEFAULT_REMOTE_METADATA_MAX_BYTES: usize = 1024 * 1024;
/// Default artifact snapshot byte cap (32 MiB).
pub const DEFAULT_REMOTE_ARTIFACT_MAX_BYTES: usize = 32 * 1024 * 1024;
/// Default artifact file count cap.
pub const DEFAULT_REMOTE_MAX_FILES: usize = 1_024;
/// Default wall-clock fetch timeout in seconds.
pub const DEFAULT_REMOTE_TIMEOUT_SECS: u64 = 30;

/// Strict download bounds enforced by [`RemoteFetcher`] implementations.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteFetchLimits {
    /// Maximum response or snapshot payload bytes accepted.
    pub max_bytes: usize,
    /// Maximum number of regular files accepted inside a package snapshot.
    pub max_files: usize,
    /// Wall-clock timeout in seconds for the confined fetch operation.
    pub timeout_secs: u64,
}

impl Default for RemoteFetchLimits {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_REMOTE_ARTIFACT_MAX_BYTES,
            max_files: DEFAULT_REMOTE_MAX_FILES,
            timeout_secs: DEFAULT_REMOTE_TIMEOUT_SECS,
        }
    }
}

impl RemoteFetchLimits {
    /// Tighter limits used when fetching signed TUF JSON metadata or attestation bundles.
    pub fn metadata() -> Self {
        Self {
            max_bytes: DEFAULT_REMOTE_METADATA_MAX_BYTES,
            max_files: 1,
            timeout_secs: DEFAULT_REMOTE_TIMEOUT_SECS,
        }
    }
}

/// Isolated, network-only remote fetcher implemented by the Host (`crates/os-host`).
///
/// Implementations MUST execute inside OS confinement with:
/// - outbound HTTPS strictly origin-bound to `allowed_origin`,
/// - zero Host filesystem read access and zero Host Store credentials,
/// - strict byte, file-count, and wall-clock limits from [`RemoteFetchLimits`],
/// - zero install-time execution (`zero postinstall`).
pub trait RemoteFetcher: std::fmt::Debug + Send + Sync {
    /// Fetches raw UTF-8/binary bytes from `url` (bounded to `allowed_origin` and `limits`).
    fn fetch_bytes(
        &self,
        url: &str,
        allowed_origin: &str,
        limits: &RemoteFetchLimits,
    ) -> Result<Vec<u8>>;

    /// Fetches a pinned remote package artifact from `artifact_url` into a bounded immutable
    /// [`PackageSnapshot`] (regular files only, zero `.git/`, zero executed scripts).
    fn fetch_package_snapshot(
        &self,
        artifact_url: &str,
        allowed_origin: &str,
        expected_commit: Option<&str>,
        limits: &RemoteFetchLimits,
    ) -> Result<PackageSnapshot>;
}

/// Parsed canonical Tap + target + installed Package Store identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedPackageRef {
    /// Registered Tap alias (`"alan-official"` for unqualified names).
    pub tap: String,
    /// Package ID within the Tap's `targets.json`.
    pub target_id: String,
    /// Canonical Package Store catalog ID (`<target_id>` for `alan-official`, `<tap>-<target_id>` for third-party Taps).
    pub installed_id: String,
    /// True when targeting the bundled `alan-official` Tap.
    pub official: bool,
    /// Canonical operator-facing reference (`<pkg>` for `alan-official`, `<tap>/<pkg>` for third-party Taps).
    pub display_ref: String,
}

/// Validates a canonical Tap alias (`1..=32` `[a-z0-9]+(?:-[a-z0-9]+)*`, excluding reserved names).
pub fn validate_tap_alias(alias: &str) -> Result<()> {
    ensure!(
        !alias.is_empty() && alias.len() <= 32,
        "invalid tap alias `{alias}` (expected 1..=32 lowercase alphanumeric/hyphen chars)"
    );
    ensure!(
        alias.split('-').all(|part| !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())),
        "invalid tap alias `{alias}`"
    );
    ensure!(
        !RESERVED_TAP_ALIASES.contains(&alias),
        "tap alias `{alias}` is reserved"
    );
    Ok(())
}

/// Parses a package reference (`<pkg>` for `alan-official` or `<tap>/<pkg>` for any Tap).
///
/// Rejects raw URLs (`http://`, `https://`, `ssh://`, `git://`, `file://`, `git@...`) and
/// raw Host filesystem paths fail-closed.
pub fn parse_package_ref(raw: &str) -> Result<ParsedPackageRef> {
    let trimmed = raw.trim();
    ensure!(!trimmed.is_empty(), "package reference must not be empty");
    let lower = trimmed.to_ascii_lowercase();
    for forbidden in [
        "http://", "https://", "ssh://", "git://", "file://", "git@", "ftp://",
    ] {
        if lower.starts_with(forbidden) {
            bail!(
                "unsigned remote URL `{trimmed}` is rejected; register a signed Tap via `alan q tap add` and reference `<tap>/<pkg>` instead"
            );
        }
    }
    ensure!(
        !trimmed.starts_with('/') && !trimmed.starts_with('.'),
        "raw path `{trimmed}` is not a Tap package reference"
    );

    if let Some((tap, pkg)) = trimmed.split_once('/') {
        ensure!(
            !pkg.contains('/'),
            "invalid package reference `{trimmed}` (expected `<tap>/<pkg>`)"
        );
        validate_tap_alias(tap)?;
        validate_package_id(pkg)?;
        let official = tap == OFFICIAL_TAP_ALIAS;
        let installed_id = if official {
            pkg.to_string()
        } else {
            let qualified = format!("{tap}-{pkg}");
            validate_package_id(&qualified).with_context(|| {
                format!("qualified package id `{qualified}` for `{trimmed}` exceeds 64 chars")
            })?;
            qualified
        };
        let display_ref = if official {
            pkg.to_string()
        } else {
            format!("{tap}/{pkg}")
        };
        Ok(ParsedPackageRef {
            tap: tap.to_string(),
            target_id: pkg.to_string(),
            installed_id,
            official,
            display_ref,
        })
    } else {
        validate_package_id(trimmed)?;
        Ok(ParsedPackageRef {
            tap: OFFICIAL_TAP_ALIAS.to_string(),
            target_id: trimmed.to_string(),
            installed_id: trimmed.to_string(),
            official: true,
            display_ref: trimmed.to_string(),
        })
    }
}

/// Computes the deterministic `tree_sha256` (materialized `content/` tree digest) for a snapshot
/// completely offline without mutating any Package Store.
pub fn compute_package_tree_sha256(snapshot: &PackageSnapshot) -> Result<String> {
    let (_files, materialization) = materialize_in_memory(snapshot)?;
    Ok(materialization.tree_fingerprint)
}

/// Wire document served at `/mnt/package/taps/<tap>/meta.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TapMetaDoc {
    pub alias: String,
    pub url: String,
    pub official: bool,
    pub trusted: bool,
    pub pending_tofu: bool,
    pub root_fingerprint: String,
    #[serde(default)]
    pub root_key_ids: Vec<String>,
    pub root_version: u64,
    pub timestamp_version: u64,
    pub snapshot_version: u64,
    pub targets_version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// One target summary row inside `/mnt/package/taps/<tap>/index.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TapTargetSummary {
    pub id: String,
    pub package_ref: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub commit: String,
    pub artifact_url: String,
    pub tree_sha256: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub facets: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub network_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attestation: Option<TapAttestationRef>,
}

/// Wire document served at `/mnt/package/taps/<tap>/index.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TapIndexDoc {
    pub schema_version: u16,
    pub tap: String,
    pub targets_version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub packages: Vec<TapTargetSummary>,
}

/// Wire document served at `/mnt/package/taps/<tap>/status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TapStatusDoc {
    pub alias: String,
    pub official: bool,
    pub trusted: bool,
    pub synced: bool,
    pub pending_tofu: bool,
    pub root_fingerprint: String,
    pub package_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Search hit returned by `PackageCommand::Search` and `PackageService::search_taps`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TapSearchHit {
    pub tap: String,
    pub official: bool,
    pub id: String,
    pub package_ref: String,
    pub installed_id: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub facets: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub network_domains: Vec<String>,
    pub tree_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attestation: Option<TapAttestationRef>,
    pub installed: bool,
}

/// Whether a staged review represents a fresh install or a capability-expanding upgrade.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StagedReviewKind {
    Install,
    Upgrade,
}

/// Who initiated staging (`operator` via CLI/GUI or `agent` via control-plane tool).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StagedRequester {
    #[default]
    Operator,
    Agent,
}

/// Wire document served at `/mnt/package/staged/<staged_id>/review.json` and
/// `/mnt/package/installed/<pkg>/pending_upgrade.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StagedPackageReview {
    pub staged_id: String,
    pub kind: StagedReviewKind,
    pub package_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tap: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    pub revision: String,
    pub tree_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer_key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attestation: Option<String>,
    #[serde(default)]
    pub requested_by: StagedRequester,
    pub manifest: PackageManifestDoc,
    pub capability_bill: PackageCapabilityBill,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_diff: Option<CapabilityDiff>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub manual_diffs: Vec<ManualFileDiff>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinning_notes: Vec<RunnerPinningNote>,
    pub created_at: DateTime<Utc>,
}

/// Durable persisted state for one registered Tap in `store_root/taps.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StoredTapRecord {
    pub(super) alias: String,
    pub(super) url: String,
    pub(super) official: bool,
    pub(super) trusted: bool,
    pub(super) root_json: Vec<u8>,
    pub(super) root_fingerprint: String,
    pub(super) root_key_ids: Vec<String>,
    pub(super) root_version: u64,
    pub(super) timestamp_version: u64,
    pub(super) snapshot_version: u64,
    pub(super) targets_version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) snapshot_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) targets_signer_key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) expires_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) last_synced_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) targets: Option<TufTargetsMetadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) last_error: Option<String>,
}

impl StoredTapRecord {
    pub(super) fn bundled_official() -> Result<Self> {
        let root_json = bundled_official_root_json()?;
        Self::from_official_root(OFFICIAL_TAP_DEFAULT_URL.to_string(), root_json)
    }

    pub(super) fn from_official_root(url: String, root_json: Vec<u8>) -> Result<Self> {
        validate_remote_url(&url, "official tap")?;
        let root = parse_trusted_root_unexpired_allowed(&root_json)?;
        Ok(Self::from_root_meta(
            OFFICIAL_TAP_ALIAS.to_string(),
            url,
            true,
            true,
            root_json,
            &root,
        ))
    }

    pub(super) fn from_root_meta(
        alias: String,
        url: String,
        official: bool,
        trusted: bool,
        root_json: Vec<u8>,
        root: &TufRootMetadata,
    ) -> Self {
        Self {
            alias,
            url,
            official,
            trusted,
            root_json,
            root_fingerprint: root_fingerprint(root),
            root_key_ids: root.roles.root.keyids.clone(),
            root_version: root.version,
            timestamp_version: 0,
            snapshot_version: 0,
            targets_version: 0,
            snapshot_sha256: None,
            targets_signer_key_id: None,
            expires_at: Some(root.expires),
            last_synced_at: None,
            targets: None,
            last_error: None,
        }
    }

    pub(super) fn previous_versions(&self) -> Option<PreviousTapVersions> {
        if self.timestamp_version == 0 {
            return None;
        }
        Some(PreviousTapVersions {
            root_version: self.root_version,
            timestamp_version: self.timestamp_version,
            snapshot_version: self.snapshot_version,
            targets_version: self.targets_version,
            snapshot_sha256: self.snapshot_sha256.clone(),
        })
    }

    pub(super) fn meta_doc(&self) -> TapMetaDoc {
        TapMetaDoc {
            alias: self.alias.clone(),
            url: self.url.clone(),
            official: self.official,
            trusted: self.trusted,
            pending_tofu: !self.trusted,
            root_fingerprint: self.root_fingerprint.clone(),
            root_key_ids: self.root_key_ids.clone(),
            root_version: self.root_version,
            timestamp_version: self.timestamp_version,
            snapshot_version: self.snapshot_version,
            targets_version: self.targets_version,
            expires_at: self.expires_at,
            last_synced_at: self.last_synced_at,
            error: self.last_error.clone(),
        }
    }

    pub(super) fn index_doc(&self) -> TapIndexDoc {
        // Untrusted (pending TOFU) Taps NEVER expose target entries to Discover/Install!
        let packages = if self.trusted {
            self.targets
                .as_ref()
                .map(|t| {
                    t.packages
                        .values()
                        .map(|entry| target_summary(&self.alias, self.official, entry))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        TapIndexDoc {
            schema_version: 1,
            tap: self.alias.clone(),
            targets_version: self.targets_version,
            updated_at: self.last_synced_at,
            packages,
        }
    }

    pub(super) fn status_doc(&self) -> TapStatusDoc {
        let package_count = if self.trusted {
            self.targets.as_ref().map_or(0, |t| t.packages.len())
        } else {
            0
        };
        TapStatusDoc {
            alias: self.alias.clone(),
            official: self.official,
            trusted: self.trusted,
            synced: self.last_synced_at.is_some() && self.targets.is_some(),
            pending_tofu: !self.trusted,
            root_fingerprint: self.root_fingerprint.clone(),
            package_count,
            last_synced_at: self.last_synced_at,
            expires_at: self.expires_at,
            error: self.last_error.clone(),
        }
    }
}

pub(super) fn target_summary(
    tap_alias: &str,
    official: bool,
    entry: &TapTargetEntry,
) -> TapTargetSummary {
    let package_ref = if official {
        entry.id.clone()
    } else {
        format!("{tap_alias}/{}", entry.id)
    };
    TapTargetSummary {
        id: entry.id.clone(),
        package_ref,
        version: entry.version.clone(),
        description: entry.description.clone(),
        commit: entry.commit.clone(),
        artifact_url: entry.artifact_url.clone(),
        tree_sha256: entry.tree_sha256.clone(),
        facets: entry.facets.clone(),
        network_domains: entry.network_domains.clone(),
        attestation: entry.attestation.clone(),
    }
}

/// Persisted staged review + immutable verified snapshot awaiting human approval.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StoredStagedEntry {
    pub(super) review: StagedPackageReview,
    pub(super) snapshot: PackageSnapshot,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TapStoreFile {
    schema_version: u16,
    taps: BTreeMap<String, StoredTapRecord>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StagedStoreFile {
    schema_version: u16,
    staged: BTreeMap<String, StoredStagedEntry>,
}

pub(super) fn default_tap_map() -> Result<BTreeMap<String, StoredTapRecord>> {
    let mut taps = BTreeMap::new();
    let official = StoredTapRecord::bundled_official()?;
    taps.insert(OFFICIAL_TAP_ALIAS.to_string(), official);
    Ok(taps)
}

pub(super) fn load_taps_store(store_root: &Path) -> Result<BTreeMap<String, StoredTapRecord>> {
    let path = store_root.join(TAPS_FILE);
    let mut taps = match read_owned_json_file::<TapStoreFile>(&path, "taps store")? {
        Some(file) => {
            ensure!(
                file.schema_version == 1,
                "unsupported taps.json schema_version"
            );
            file.taps
        }
        None => BTreeMap::new(),
    };
    if !taps.contains_key(OFFICIAL_TAP_ALIAS) {
        taps.insert(
            OFFICIAL_TAP_ALIAS.to_string(),
            StoredTapRecord::bundled_official()?,
        );
    }
    Ok(taps)
}

pub(super) fn persist_taps_store(
    store_root: &Path,
    taps: &BTreeMap<String, StoredTapRecord>,
) -> Result<()> {
    let file = TapStoreFile {
        schema_version: 1,
        taps: taps.clone(),
    };
    write_owned_json_atomic(store_root, TAPS_FILE, &file)
}

pub(super) fn load_staged_store(store_root: &Path) -> Result<BTreeMap<String, StoredStagedEntry>> {
    let path = store_root.join(STAGED_FILE);
    match read_owned_json_file::<StagedStoreFile>(&path, "staged reviews store")? {
        Some(file) => {
            ensure!(
                file.schema_version == 1,
                "unsupported staged.json schema_version"
            );
            Ok(file.staged)
        }
        None => Ok(BTreeMap::new()),
    }
}

pub(super) fn persist_staged_store(
    store_root: &Path,
    staged: &BTreeMap<String, StoredStagedEntry>,
) -> Result<()> {
    let file = StagedStoreFile {
        schema_version: 1,
        staged: staged.clone(),
    };
    write_owned_json_atomic(store_root, STAGED_FILE, &file)
}

pub(super) fn read_owned_json_file<T: for<'de> Deserialize<'de>>(
    path: &Path,
    label: &str,
) -> Result<Option<T>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                meta.file_type().is_file() && !meta.file_type().is_symlink(),
                "{label} is not an owned regular file"
            );
            ensure!(
                meta.len() <= MAX_STORE_FILE_BYTES,
                "{label} exceeds maximum size"
            );
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err).with_context(|| format!("inspect {label}")),
    }
    ensure_owned_file(path, &format!("{label} is not owned cleanly"))?;
    let bytes = fs::read(path).with_context(|| format!("read {}", path.display()))?;
    let parsed = serde_json::from_slice(&bytes).with_context(|| format!("parse {label}"))?;
    Ok(Some(parsed))
}

pub(super) fn write_owned_json_atomic<T: Serialize>(
    store_root: &Path,
    filename: &str,
    value: &T,
) -> Result<()> {
    ensure_owned_directory(store_root, "Package Store root is not an owned directory")?;
    let bytes = serde_json::to_vec_pretty(value)?;
    let target = store_root.join(filename);
    let tmp = store_root.join(format!(".{filename}.{}.tmp", uuid::Uuid::new_v4().simple()));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let write_res = (|| -> Result<()> {
        let mut f = opts.open(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    if let Ok(dir) = File::open(store_root) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Extracts origin (`scheme://host[:port]`) for origin-bound egress enforcement.
pub(super) fn origin_of_url(raw: &str) -> Result<String> {
    let parsed = url::Url::parse(raw).with_context(|| format!("parse URL `{raw}`"))?;
    let host = parsed
        .host_str()
        .with_context(|| format!("URL `{raw}` has no host"))?;
    let origin = match parsed.port() {
        Some(port) => format!("{}://{host}:{port}", parsed.scheme()),
        None => format!("{}://{host}", parsed.scheme()),
    };
    Ok(origin)
}

/// Joins a base Tap URL with a relative metadata filename cleanly.
pub(super) fn join_tap_url(base: &str, file: &str) -> String {
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        file.trim_start_matches('/')
    )
}
