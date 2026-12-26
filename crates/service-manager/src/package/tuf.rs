//! Ed25519 TUF-style signed Git-backed Tap verification (`root`, `timestamp`, `snapshot`,
//! `targets` role separation, expiry, anti-rollback monotonicity, freeze defense, key
//! rotation/revocation, and optional attestation digest checks) for Quartermaster Phase 2.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, TimeZone, Utc};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::types::validate_package_id;

/// Canonical alias for Alan's bundled first-party official Tap.
pub const OFFICIAL_TAP_ALIAS: &str = "alan-official";
/// Default HTTPS origin URL for the bundled `alan-official` Tap.
pub const OFFICIAL_TAP_DEFAULT_URL: &str = "https://taps.alan.thinksmart.systems/alan-official";
/// TUF specification version enforced by this verifier.
pub const TUF_SPEC_VERSION: &str = "1.0";

/// Maximum root-rotation chain length processed in one sync.
pub(super) const MAX_ROOT_CHAIN_STEPS: usize = 32;

/// One detached Ed25519 signature over canonical `signed` JSON bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TufSignature {
    /// SHA-256 hex digest of the raw 32-byte Ed25519 public key.
    pub keyid: String,
    /// Lowercase hex-encoded 64-byte Ed25519 signature.
    pub sig: String,
}

/// Public key material inside `root.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TufKeyVal {
    /// Lowercase hex-encoded 32-byte Ed25519 verifying key.
    pub public: String,
}

/// Public key descriptor inside `root.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TufPublicKey {
    /// Must be `"ed25519"`.
    pub keytype: String,
    /// Ed25519 public key value.
    pub keyval: TufKeyVal,
}

/// Role key assignment and threshold inside `root.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TufRoleAuth {
    /// Distinct authorized key IDs for this role.
    pub keyids: Vec<String>,
    /// Minimum distinct valid signatures required (`>= 1`).
    pub threshold: usize,
}

/// Separated TUF top-level role assignments (`root` MUST be disjoint from online roles).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TufRootRoles {
    /// Offline root role governing key assignment and rotation.
    pub root: TufRoleAuth,
    /// Short-lived online timestamp role preventing freeze attacks.
    pub timestamp: TufRoleAuth,
    /// Online snapshot role preventing mix-and-match attacks.
    pub snapshot: TufRoleAuth,
    /// Online/CI targets role signing package index metadata.
    pub targets: TufRoleAuth,
}

/// Signed `root.json` payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TufRootMetadata {
    /// Must equal `"root"`.
    #[serde(rename = "_type")]
    pub role_type: String,
    /// Specification version (`"1.0"`).
    pub spec_version: String,
    /// Monotonically increasing root metadata version (`>= 1`).
    pub version: u64,
    /// UTC expiration timestamp.
    pub expires: DateTime<Utc>,
    /// Map of keyid -> Ed25519 public key descriptor.
    pub keys: BTreeMap<String, TufPublicKey>,
    /// Role key assignments with strict offline root separation.
    pub roles: TufRootRoles,
}

/// Hash + byte-length + version pin for downstream metadata files (`snapshot.json`, `targets.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TufMetaFileRef {
    /// Exact required metadata version.
    pub version: u64,
    /// Exact lowercase hex SHA-256 of the raw metadata JSON bytes.
    pub sha256: String,
    /// Exact byte length of the raw metadata JSON bytes.
    pub length: usize,
}

/// Signed `timestamp.json` payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TufTimestampMetadata {
    /// Must equal `"timestamp"`.
    #[serde(rename = "_type")]
    pub role_type: String,
    /// Specification version (`"1.0"`).
    pub spec_version: String,
    /// Monotonically increasing timestamp version (`>= 1`).
    pub version: u64,
    /// Short-lived UTC expiration timestamp.
    pub expires: DateTime<Utc>,
    /// Cryptographic pin of `snapshot.json`.
    pub snapshot: TufMetaFileRef,
}

/// Signed `snapshot.json` payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TufSnapshotMetadata {
    /// Must equal `"snapshot"`.
    #[serde(rename = "_type")]
    pub role_type: String,
    /// Specification version (`"1.0"`).
    pub spec_version: String,
    /// Monotonically increasing snapshot version (`>= 1`).
    pub version: u64,
    /// UTC expiration timestamp.
    pub expires: DateTime<Utc>,
    /// Cryptographic pin of `targets.json`.
    pub targets: TufMetaFileRef,
}

/// Optional Sigstore / GitHub Artifact Attestation reference carried in `targets.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TapAttestationRef {
    /// Expected lowercase hex SHA-256 digest of the attestation bundle bytes.
    pub digest: String,
    /// Optional origin-bound URL to fetch the attestation bundle bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Optional SLSA / Sigstore predicate type label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predicate_type: Option<String>,
}

/// One signed package release published inside a Tap's `targets.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TapTargetEntry {
    /// Canonical package identifier within this Tap.
    pub id: String,
    /// Package release version string.
    pub version: String,
    /// Optional 1-line description shown in Discover/Search.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Pinned Git commit SHA (40 or 64 lowercase hex chars).
    pub commit: String,
    /// Pinned HTTPS artifact URL (or loopback HTTP for hermetic test servers).
    pub artifact_url: String,
    /// Deterministic SHA-256 of the normalized materialized `content/` tree.
    pub tree_sha256: String,
    /// Summary facet tags for Discover/Search before fetching.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub facets: Vec<String>,
    /// Summary outbound domains for Discover/Search before fetching.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub network_domains: Vec<String>,
    /// Optional Sigstore / build-provenance attestation reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attestation: Option<TapAttestationRef>,
}

/// Signed `targets.json` payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TufTargetsMetadata {
    /// Must equal `"targets"`.
    #[serde(rename = "_type")]
    pub role_type: String,
    /// Specification version (`"1.0"`).
    pub spec_version: String,
    /// Monotonically increasing targets version (`>= 1`).
    pub version: u64,
    /// UTC expiration timestamp.
    pub expires: DateTime<Utc>,
    /// Canonical package ID -> pinned release metadata.
    #[serde(default)]
    pub packages: BTreeMap<String, TapTargetEntry>,
}

/// Previously verified monotonic state used for anti-rollback and freeze protection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreviousTapVersions {
    /// Previously verified root metadata version.
    pub root_version: u64,
    /// Previously verified timestamp metadata version.
    pub timestamp_version: u64,
    /// Previously verified snapshot metadata version.
    pub snapshot_version: u64,
    /// Previously verified targets metadata version.
    pub targets_version: u64,
    /// Previously verified `snapshot.json` SHA-256 (enforces immutability at equal timestamp version).
    pub snapshot_sha256: Option<String>,
}

/// Complete cryptographically verified TUF metadata bundle for one Tap sync.
#[derive(Clone, Debug)]
pub struct VerifiedTapBundle {
    /// Verified active `root.json` metadata (after any verified root rotation chain).
    pub root: TufRootMetadata,
    /// Raw verified `root.json` bytes to persist as the new pinned root.
    pub root_json: Vec<u8>,
    /// Verified `timestamp.json` metadata.
    pub timestamp: TufTimestampMetadata,
    /// Verified `snapshot.json` metadata.
    pub snapshot: TufSnapshotMetadata,
    /// Verified `targets.json` metadata.
    pub targets: TufTargetsMetadata,
    /// Primary verified targets signer key ID (recorded in provenance/`q.lock`).
    pub targets_signer_key_id: String,
    /// Lowercase SHA-256 of verified `snapshot.json` bytes.
    pub snapshot_sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSignedEnvelope {
    signatures: Vec<TufSignature>,
    signed: serde_json::Value,
}

#[derive(Serialize)]
struct OutboundSignedEnvelope {
    signatures: Vec<TufSignature>,
    signed: serde_json::Value,
}

/// Deterministic Ed25519 key pair helper for Tap signing tools and hermetic verification tests.
#[derive(Clone)]
pub struct TufKeyPair {
    signing: SigningKey,
}

impl std::fmt::Debug for TufKeyPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TufKeyPair")
            .field("keyid", &self.keyid())
            .finish_non_exhaustive()
    }
}

impl TufKeyPair {
    /// Constructs a deterministic Ed25519 key pair from a 32-byte seed.
    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self {
            signing: SigningKey::from_bytes(&seed),
        }
    }

    /// Returns the lowercase hex-encoded 32-byte public verifying key.
    pub fn public_hex(&self) -> String {
        hex::encode(self.signing.verifying_key().to_bytes())
    }

    /// Returns the canonical TUF key ID (`sha256(public_key_bytes)` lowercase hex).
    pub fn keyid(&self) -> String {
        keyid_from_public_bytes(&self.signing.verifying_key().to_bytes())
    }

    /// Builds a [`TufPublicKey`] descriptor for inclusion in `root.json`.
    pub fn public_key_descriptor(&self) -> TufPublicKey {
        TufPublicKey {
            keytype: "ed25519".to_string(),
            keyval: TufKeyVal {
                public: self.public_hex(),
            },
        }
    }

    /// Signs `message` using Ed25519 and returns a [`TufSignature`].
    pub fn sign_bytes(&self, message: &[u8]) -> TufSignature {
        let sig = self.signing.sign(message);
        TufSignature {
            keyid: self.keyid(),
            sig: hex::encode(sig.to_bytes()),
        }
    }
}

/// Computes canonical TUF key ID (`sha256` hex of 32-byte Ed25519 public key).
pub fn keyid_from_public_bytes(public_bytes: &[u8; 32]) -> String {
    hex::encode(Sha256::digest(public_bytes))
}

/// Computes the canonical human-verifiable TOFU root fingerprint (`"sha256:<64-hex>"`)
/// from the sorted Ed25519 public keys assigned to the `root` role.
pub fn root_fingerprint(root: &TufRootMetadata) -> String {
    let mut pubs: Vec<&str> = root
        .roles
        .root
        .keyids
        .iter()
        .filter_map(|id| root.keys.get(id).map(|k| k.keyval.public.as_str()))
        .collect();
    pubs.sort_unstable();
    let mut hasher = Sha256::new();
    hasher.update(b"alan-tap-root-v1:");
    for (idx, pk) in pubs.iter().enumerate() {
        if idx > 0 {
            hasher.update(b",");
        }
        hasher.update(pk.as_bytes());
    }
    format!("sha256:{}", hex::encode(hasher.finalize()))
}

/// Serializes any JSON value into canonical sorted-key compact UTF-8 bytes for Ed25519 signing.
pub fn canonical_json_bytes(value: &serde_json::Value) -> Result<Vec<u8>> {
    let normalized = canonicalize_json_value(value);
    serde_json::to_vec(&normalized).context("serialize canonical TUF JSON")
}

fn canonicalize_json_value(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut sorted = BTreeMap::new();
            for (k, v) in map {
                sorted.insert(k.clone(), canonicalize_json_value(v));
            }
            let mut out = serde_json::Map::with_capacity(sorted.len());
            for (k, v) in sorted {
                out.insert(k, v);
            }
            serde_json::Value::Object(out)
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(canonicalize_json_value).collect())
        }
        other => other.clone(),
    }
}

/// Signs any TUF metadata payload with one or more [`TufKeyPair`]s into a canonical JSON envelope.
pub fn sign_envelope<T: Serialize>(payload: &T, signers: &[&TufKeyPair]) -> Result<Vec<u8>> {
    ensure!(!signers.is_empty(), "TUF envelope requires >= 1 signer");
    let value = serde_json::to_value(payload).context("encode TUF payload")?;
    let canonical = canonical_json_bytes(&value)?;
    let signatures = signers
        .iter()
        .map(|signer| signer.sign_bytes(&canonical))
        .collect();
    serde_json::to_vec_pretty(&OutboundSignedEnvelope {
        signatures,
        signed: canonicalize_json_value(&value),
    })
    .context("encode signed TUF envelope")
}

/// Verifies a self-signed `root.json` (used for initial TOFU inspection before human confirmation).
pub fn verify_root_self_signed(root_json: &[u8], now: DateTime<Utc>) -> Result<TufRootMetadata> {
    let envelope: RawSignedEnvelope =
        serde_json::from_slice(root_json).context("parse signed root.json envelope")?;
    let canonical = canonical_json_bytes(&envelope.signed)?;
    let root: TufRootMetadata =
        serde_json::from_value(envelope.signed).context("decode root.json metadata")?;
    validate_root_structure(&root)?;
    let _ = verify_role_signatures(&root, &root.roles.root, &canonical, &envelope.signatures)
        .context("verify self-signed root.json signatures")?;
    ensure!(
        now < root.expires,
        "Tap root metadata expired at {}",
        root.expires.to_rfc3339()
    );
    Ok(root)
}

/// Parses an already-trusted pinned `root.json` without checking expiry (allows offline rotation).
pub fn parse_trusted_root_unexpired_allowed(root_json: &[u8]) -> Result<TufRootMetadata> {
    let envelope: RawSignedEnvelope =
        serde_json::from_slice(root_json).context("parse trusted root.json envelope")?;
    let canonical = canonical_json_bytes(&envelope.signed)?;
    let root: TufRootMetadata =
        serde_json::from_value(envelope.signed).context("decode trusted root.json")?;
    validate_root_structure(&root)?;
    let _ = verify_role_signatures(&root, &root.roles.root, &canonical, &envelope.signatures)
        .context("verify trusted root.json signatures")?;
    Ok(root)
}

/// Reads just the `signed.version` from a `root.json` envelope (for deciding root-chain steps).
pub fn peek_root_version(root_json: &[u8]) -> Result<u64> {
    let envelope: RawSignedEnvelope =
        serde_json::from_slice(root_json).context("parse root.json envelope")?;
    let root: TufRootMetadata =
        serde_json::from_value(envelope.signed).context("decode root.json metadata")?;
    ensure!(root.role_type == "root", "root.json _type must be `root`");
    ensure!(root.version >= 1, "root.json version must be >= 1");
    Ok(root.version)
}

/// Verifies an ordered root-rotation chain (`N+1`, `N+2`, ..., `M`) from a trusted `current_root`.
pub fn verify_root_rotation(
    current_root: &TufRootMetadata,
    current_root_json: &[u8],
    chain: &[Vec<u8>],
    now: DateTime<Utc>,
) -> Result<(TufRootMetadata, Vec<u8>)> {
    ensure!(
        chain.len() <= MAX_ROOT_CHAIN_STEPS,
        "root rotation chain exceeds maximum length ({MAX_ROOT_CHAIN_STEPS})"
    );
    let mut active_root = current_root.clone();
    let mut active_bytes = current_root_json.to_vec();

    for step_bytes in chain {
        let envelope: RawSignedEnvelope =
            serde_json::from_slice(step_bytes).context("parse rotated root.json envelope")?;
        let canonical = canonical_json_bytes(&envelope.signed)?;
        let next_root: TufRootMetadata =
            serde_json::from_value(envelope.signed).context("decode rotated root.json")?;
        validate_root_structure(&next_root)?;
        let expected_version = active_root
            .version
            .checked_add(1)
            .context("root metadata version overflow")?;
        ensure!(
            next_root.version == expected_version,
            "root rotation version mismatch: expected {expected_version}, got {}",
            next_root.version
        );
        // Must satisfy BOTH the previous root threshold AND the new root threshold.
        let _ = verify_role_signatures(
            &active_root,
            &active_root.roles.root,
            &canonical,
            &envelope.signatures,
        )
        .with_context(|| {
            format!(
                "rotated root v{} failed verification under prior root v{}",
                next_root.version, active_root.version
            )
        })?;
        let _ = verify_role_signatures(
            &next_root,
            &next_root.roles.root,
            &canonical,
            &envelope.signatures,
        )
        .with_context(|| {
            format!(
                "rotated root v{} failed self-verification under new root keys",
                next_root.version
            )
        })?;
        active_root = next_root;
        active_bytes = step_bytes.clone();
    }

    ensure!(
        now < active_root.expires,
        "active Tap root metadata v{} expired at {}",
        active_root.version,
        active_root.expires.to_rfc3339()
    );
    Ok((active_root, active_bytes))
}

/// Verifies a full TUF bundle (`root` rotation -> `timestamp` -> `snapshot` -> `targets`)
/// enforcing role separation, expiry, hash chaining, and monotonic anti-rollback versions.
pub fn verify_tap_bundle(
    trusted_root_json: &[u8],
    root_chain: &[Vec<u8>],
    timestamp_json: &[u8],
    snapshot_json: &[u8],
    targets_json: &[u8],
    previous: Option<&PreviousTapVersions>,
    now: DateTime<Utc>,
) -> Result<VerifiedTapBundle> {
    let base_root = parse_trusted_root_unexpired_allowed(trusted_root_json)?;
    if let Some(prev) = previous {
        ensure!(
            base_root.version >= prev.root_version,
            "root metadata rollback detected (v{} < v{})",
            base_root.version,
            prev.root_version
        );
    }
    let (root, root_json) = verify_root_rotation(&base_root, trusted_root_json, root_chain, now)?;
    if let Some(prev) = previous {
        ensure!(
            root.version >= prev.root_version,
            "root metadata rollback detected (v{} < v{})",
            root.version,
            prev.root_version
        );
    }

    // 1. Verify `timestamp.json`
    let ts_env: RawSignedEnvelope =
        serde_json::from_slice(timestamp_json).context("parse timestamp.json envelope")?;
    let ts_canonical = canonical_json_bytes(&ts_env.signed)?;
    let timestamp: TufTimestampMetadata =
        serde_json::from_value(ts_env.signed).context("decode timestamp.json")?;
    ensure!(
        timestamp.role_type == "timestamp" && timestamp.spec_version == TUF_SPEC_VERSION,
        "invalid timestamp.json header"
    );
    ensure!(timestamp.version >= 1, "timestamp version must be >= 1");
    let _ = verify_role_signatures(
        &root,
        &root.roles.timestamp,
        &ts_canonical,
        &ts_env.signatures,
    )
    .context("verify timestamp.json signature")?;
    ensure!(
        now < timestamp.expires,
        "Tap timestamp metadata expired at {} (freeze defense)",
        timestamp.expires.to_rfc3339()
    );
    if let Some(prev) = previous {
        ensure!(
            timestamp.version >= prev.timestamp_version,
            "timestamp metadata rollback detected (v{} < v{})",
            timestamp.version,
            prev.timestamp_version
        );
        if timestamp.version == prev.timestamp_version
            && let Some(prev_snap_hash) = prev.snapshot_sha256.as_deref()
        {
            ensure!(
                timestamp.snapshot.sha256 == prev_snap_hash,
                "timestamp v{} substituted snapshot digest without version bump",
                timestamp.version
            );
        }
    }

    // 2. Verify `snapshot.json` against `timestamp.snapshot` pin + signature
    let actual_snap_sha = hex::encode(Sha256::digest(snapshot_json));
    ensure!(
        snapshot_json.len() == timestamp.snapshot.length
            && actual_snap_sha == timestamp.snapshot.sha256,
        "snapshot.json digest/length mismatch against signed timestamp.json"
    );
    let snap_env: RawSignedEnvelope =
        serde_json::from_slice(snapshot_json).context("parse snapshot.json envelope")?;
    let snap_canonical = canonical_json_bytes(&snap_env.signed)?;
    let snapshot: TufSnapshotMetadata =
        serde_json::from_value(snap_env.signed).context("decode snapshot.json")?;
    ensure!(
        snapshot.role_type == "snapshot" && snapshot.spec_version == TUF_SPEC_VERSION,
        "invalid snapshot.json header"
    );
    ensure!(
        snapshot.version == timestamp.snapshot.version,
        "snapshot.json version {} does not match timestamp pin {}",
        snapshot.version,
        timestamp.snapshot.version
    );
    let _ = verify_role_signatures(
        &root,
        &root.roles.snapshot,
        &snap_canonical,
        &snap_env.signatures,
    )
    .context("verify snapshot.json signature")?;
    ensure!(
        now < snapshot.expires,
        "Tap snapshot metadata expired at {}",
        snapshot.expires.to_rfc3339()
    );
    if let Some(prev) = previous {
        ensure!(
            snapshot.version >= prev.snapshot_version,
            "snapshot metadata rollback detected (v{} < v{})",
            snapshot.version,
            prev.snapshot_version
        );
    }

    // 3. Verify `targets.json` against `snapshot.targets` pin + signature
    let actual_targets_sha = hex::encode(Sha256::digest(targets_json));
    ensure!(
        targets_json.len() == snapshot.targets.length
            && actual_targets_sha == snapshot.targets.sha256,
        "targets.json digest/length mismatch against signed snapshot.json"
    );
    let targets_env: RawSignedEnvelope =
        serde_json::from_slice(targets_json).context("parse targets.json envelope")?;
    let targets_canonical = canonical_json_bytes(&targets_env.signed)?;
    let targets: TufTargetsMetadata =
        serde_json::from_value(targets_env.signed).context("decode targets.json")?;
    ensure!(
        targets.role_type == "targets" && targets.spec_version == TUF_SPEC_VERSION,
        "invalid targets.json header"
    );
    ensure!(
        targets.version == snapshot.targets.version,
        "targets.json version {} does not match snapshot pin {}",
        targets.version,
        snapshot.targets.version
    );
    let signer_key_ids = verify_role_signatures(
        &root,
        &root.roles.targets,
        &targets_canonical,
        &targets_env.signatures,
    )
    .context("verify targets.json signature")?;
    ensure!(
        now < targets.expires,
        "Tap targets metadata expired at {}",
        targets.expires.to_rfc3339()
    );
    if let Some(prev) = previous {
        ensure!(
            targets.version >= prev.targets_version,
            "targets metadata rollback detected (v{} < v{})",
            targets.version,
            prev.targets_version
        );
    }

    // 4. Validate every target entry inside `targets.json`
    for (key, entry) in &targets.packages {
        validate_package_id(key)?;
        ensure!(
            entry.id == *key,
            "targets.json entry id `{}` does not match key `{key}`",
            entry.id
        );
        ensure!(
            !entry.version.trim().is_empty() && entry.version.len() <= 64,
            "invalid version for target `{key}`"
        );
        validate_hex_digest(&entry.tree_sha256, 64, "tree_sha256")?;
        validate_commit_sha(&entry.commit)?;
        validate_remote_url(&entry.artifact_url, "artifact_url")?;
        if let Some(att) = entry.attestation.as_ref() {
            validate_hex_digest(&att.digest, 64, "attestation.digest")?;
            if let Some(url) = att.url.as_deref() {
                validate_remote_url(url, "attestation.url")?;
            }
        }
    }

    let targets_signer_key_id = signer_key_ids
        .into_iter()
        .next()
        .context("targets.json had no valid signer key id")?;

    Ok(VerifiedTapBundle {
        root,
        root_json,
        timestamp,
        snapshot,
        targets,
        targets_signer_key_id,
        snapshot_sha256: actual_snap_sha,
    })
}

/// Verifies an optional Sigstore/GitHub Artifact Attestation bundle against its pinned SHA-256.
pub fn verify_attestation_digest(attestation: &TapAttestationRef, bytes: &[u8]) -> Result<String> {
    let actual = hex::encode(Sha256::digest(bytes));
    ensure!(
        actual == attestation.digest,
        "build attestation digest mismatch (expected {}, got {actual})",
        attestation.digest
    );
    Ok(actual)
}

/// Validates a remote HTTPS URL (or loopback HTTP URL for local hermetic test servers).
pub fn validate_remote_url(raw: &str, label: &str) -> Result<()> {
    let parsed = url::Url::parse(raw).with_context(|| format!("invalid {label} URL `{raw}`"))?;
    ensure!(
        parsed.username().is_empty() && parsed.password().is_none(),
        "{label} URL must not embed credentials"
    );
    match parsed.scheme() {
        "https" => {
            ensure!(parsed.host_str().is_some(), "{label} URL must include host");
            Ok(())
        }
        "http" if crate::connection::provider_packages::is_loopback_base_url(raw) => Ok(()),
        scheme => bail!(
            "{label} URL scheme `{scheme}` is forbidden (only HTTPS or loopback test HTTP allowed)"
        ),
    }
}

/// Returns the bundled initial Ed25519-signed `root.json` for `alan-official`.
pub fn bundled_official_root_json() -> Result<Vec<u8>> {
    // Deterministic placeholder initial offline root metadata for `alan-official`
    // (real release ceremonies rotate via signed `2.root.json`; tests may override via
    // `ServiceManagerConfig::with_official_tap_override`).
    let root_kp = TufKeyPair::from_seed(*b"alan-official-root-seed-v1-00001");
    let ts_kp = TufKeyPair::from_seed(*b"alan-official-ts-seed-v1-0000002");
    let snap_kp = TufKeyPair::from_seed(*b"alan-official-snap-seed-v1-00003");
    let targets_kp = TufKeyPair::from_seed(*b"alan-official-targ-seed-v1-00004");
    let mut keys = BTreeMap::new();
    for kp in [&root_kp, &ts_kp, &snap_kp, &targets_kp] {
        keys.insert(kp.keyid(), kp.public_key_descriptor());
    }
    let expires = Utc
        .with_ymd_and_hms(2036, 1, 1, 0, 0, 0)
        .single()
        .context("valid bundled root expiry")?;
    let root = TufRootMetadata {
        role_type: "root".to_string(),
        spec_version: TUF_SPEC_VERSION.to_string(),
        version: 1,
        expires,
        keys,
        roles: TufRootRoles {
            root: TufRoleAuth {
                keyids: vec![root_kp.keyid()],
                threshold: 1,
            },
            timestamp: TufRoleAuth {
                keyids: vec![ts_kp.keyid()],
                threshold: 1,
            },
            snapshot: TufRoleAuth {
                keyids: vec![snap_kp.keyid()],
                threshold: 1,
            },
            targets: TufRoleAuth {
                keyids: vec![targets_kp.keyid()],
                threshold: 1,
            },
        },
    };
    sign_envelope(&root, &[&root_kp])
}

fn validate_root_structure(root: &TufRootMetadata) -> Result<()> {
    ensure!(
        root.role_type == "root" && root.spec_version == TUF_SPEC_VERSION,
        "invalid root.json header"
    );
    ensure!(root.version >= 1, "root.json version must be >= 1");

    for (keyid, key) in &root.keys {
        ensure!(
            key.keytype == "ed25519",
            "unsupported TUF keytype `{}` (only `ed25519` is permitted)",
            key.keytype
        );
        let pub_bytes = decode_fixed_hex::<32>(&key.keyval.public, "ed25519 public key")?;
        let _ = VerifyingKey::from_bytes(&pub_bytes)
            .with_context(|| format!("invalid Ed25519 public key `{keyid}`"))?;
        let expected_id = keyid_from_public_bytes(&pub_bytes);
        ensure!(
            *keyid == expected_id,
            "TUF keyid `{keyid}` does not match sha256(public_key) `{expected_id}`"
        );
    }

    for (name, role) in [
        ("root", &root.roles.root),
        ("timestamp", &root.roles.timestamp),
        ("snapshot", &root.roles.snapshot),
        ("targets", &root.roles.targets),
    ] {
        ensure!(
            role.threshold >= 1,
            "TUF role `{name}` threshold must be >= 1"
        );
        ensure!(
            role.keyids.len() >= role.threshold,
            "TUF role `{name}` has fewer keyids than threshold"
        );
        let mut seen = BTreeSet::new();
        for keyid in &role.keyids {
            ensure!(
                seen.insert(keyid.as_str()),
                "TUF role `{name}` contains duplicate keyid `{keyid}`"
            );
            ensure!(
                root.keys.contains_key(keyid),
                "TUF role `{name}` references unknown keyid `{keyid}`"
            );
        }
    }

    // Strict offline-root role separation: offline root keys MUST NOT be reused as online keys.
    let root_ids: BTreeSet<&str> = root.roles.root.keyids.iter().map(String::as_str).collect();
    for (role_name, role) in [
        ("timestamp", &root.roles.timestamp),
        ("snapshot", &root.roles.snapshot),
        ("targets", &root.roles.targets),
    ] {
        for keyid in &role.keyids {
            ensure!(
                !root_ids.contains(keyid.as_str()),
                "TUF role separation violated: root key `{keyid}` cannot also sign online `{role_name}` role"
            );
        }
    }
    Ok(())
}

fn verify_role_signatures(
    root: &TufRootMetadata,
    role: &TufRoleAuth,
    canonical_payload: &[u8],
    signatures: &[TufSignature],
) -> Result<Vec<String>> {
    let authorized: BTreeSet<&str> = role.keyids.iter().map(String::as_str).collect();
    let mut valid_signers = BTreeSet::new();

    for sig in signatures {
        if !authorized.contains(sig.keyid.as_str()) {
            continue;
        }
        let Some(key_desc) = root.keys.get(&sig.keyid) else {
            continue;
        };
        let pub_bytes = decode_fixed_hex::<32>(&key_desc.keyval.public, "public key")?;
        let verifying_key = VerifyingKey::from_bytes(&pub_bytes)
            .with_context(|| format!("decode Ed25519 key `{}`", sig.keyid))?;
        let sig_bytes = decode_fixed_hex::<64>(&sig.sig, "ed25519 signature")?;
        let signature = Signature::from_bytes(&sig_bytes);
        if verifying_key
            .verify_strict(canonical_payload, &signature)
            .is_ok()
        {
            valid_signers.insert(sig.keyid.clone());
        }
    }

    ensure!(
        valid_signers.len() >= role.threshold,
        "insufficient valid Ed25519 signatures (valid={}, threshold={})",
        valid_signers.len(),
        role.threshold
    );
    Ok(valid_signers.into_iter().collect())
}

fn decode_fixed_hex<const N: usize>(raw: &str, label: &str) -> Result<[u8; N]> {
    let bytes = hex::decode(raw).with_context(|| format!("invalid hex in {label}"))?;
    let arr: [u8; N] = bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("{label} must be exactly {N} bytes"))?;
    Ok(arr)
}

fn validate_hex_digest(raw: &str, expected_len: usize, label: &str) -> Result<()> {
    ensure!(
        raw.len() == expected_len
            && raw
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f')),
        "invalid {label} hex digest"
    );
    Ok(())
}

fn validate_commit_sha(raw: &str) -> Result<()> {
    ensure!(
        matches!(raw.len(), 40 | 64)
            && raw
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f')),
        "invalid Git commit SHA `{raw}`"
    );
    Ok(())
}
