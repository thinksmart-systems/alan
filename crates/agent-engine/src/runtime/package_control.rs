//! Host-owned package search and staging authority injected into the Root Agent Process.
//!
//! Enables the Root Agent to search registered trusted Taps and stage verified remote packages
//! for human review while enforcing an explicit human Yield confirmation before any staged
//! package is committed to the Package Store (in zero-authority `Catalog` state).

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

/// Concise summary of one remote package hit returned by [`PackageControlAuthority::search_packages`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageSearchHitSummary {
    /// Trusted Tap alias that publishes this package (e.g. `"alan-official"` or `"community"`).
    pub tap: String,
    /// Whether this package comes from the pinned official `alan-official` Tap.
    #[serde(default)]
    pub official: bool,
    /// Unqualified package identifier inside the Tap (e.g. `"github-fileserver"`).
    pub id: String,
    /// Canonical Tap-qualified package reference (`"<pkg>"` for official, `"<tap>/<pkg>"` otherwise).
    pub package_ref: String,
    /// Canonical local Package Store identifier (`"<pkg>"` or `"<tap>-<pkg>"`).
    pub installed_id: String,
    /// Published package version string.
    pub version: String,
    /// Concise 1-line synopsis, if provided.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Declared package facet labels (e.g. `["manual", "command", "service:mcp"]`).
    #[serde(default)]
    pub facets: Vec<String>,
    /// Outbound network domains declared by package services.
    #[serde(default)]
    pub network_domains: Vec<String>,
    /// Verified canonical `tree_sha256` digest of the package payload.
    pub tree_sha256: String,
    /// Optional provenance attestation metadata (`{ digest, url?, predicate_type? }`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attestation: Option<serde_json::Value>,
    /// Whether this canonical package ID is already installed locally.
    #[serde(default)]
    pub installed: bool,
}

/// Verified review payload returned after staging a remote package under `/mnt/package/staged/<id>`.
///
/// Staging NEVER commits the package into the Package Store and NEVER activates runtime authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedPackageYieldInfo {
    /// Unique staged artifact identifier under `/mnt/package/staged/<staged_id>`.
    pub staged_id: String,
    /// Canonical local Package Store identifier (`"<pkg>"` or `"<tap>-<pkg>"`).
    pub package_id: String,
    /// Tap-qualified reference requested by the caller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_ref: Option<String>,
    /// Source Tap alias.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tap: Option<String>,
    /// Verified package version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Verified canonical `tree_sha256` digest bound to the staged artifact.
    pub tree_sha256: String,
    /// Whether staging targets an upgrade of an already-installed package.
    #[serde(default)]
    pub is_upgrade: bool,
    /// Structured Capability Bill (manuals, commands, services, network domains, credentials, runner pinning).
    pub capability_bill: serde_json::Value,
    /// Structured Permission Diff when upgrading an existing package.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_diff: Option<serde_json::Value>,
    /// Structured `/man` unified file diffs when upgrading an existing package.
    #[serde(default)]
    pub manual_diffs: Vec<serde_json::Value>,
    /// High-signal risk flags surfaced to the human reviewer (e.g. `["unpinned_runner"]`).
    #[serde(default)]
    pub risk_flags: Vec<String>,
}

/// Result returned when the human explicitly approves a staged package via Yield confirmation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovedStagedPackage {
    /// Staged artifact identifier that was committed.
    pub staged_id: String,
    /// Canonical local Package Store identifier.
    pub package_id: String,
    /// Tap-qualified reference, if remote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_ref: Option<String>,
    /// Source Tap alias, if remote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tap: Option<String>,
    /// Committed package version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Verified canonical `tree_sha256` digest written to `q.lock`.
    pub tree_sha256: String,
    /// Effective root binding state after commit (zero-authority `"catalog"` for fresh installs).
    pub binding_mode: String,
}

/// Root-only authority for searching trusted Taps and staging/resolving remote packages.
#[async_trait]
pub trait PackageControlAuthority: Send + Sync {
    /// Search registered trusted Taps (or one explicit `tap` alias) without mutating local state.
    async fn search_packages(
        &self,
        query: &str,
        tap: Option<&str>,
    ) -> Result<Vec<PackageSearchHitSummary>, String>;

    /// Fetch via the isolated Fetcher, verify TUF metadata and `tree_sha256`, and stage a package
    /// for human review without committing it into the Package Store.
    async fn stage_remote_package(
        &self,
        package_ref: &str,
        requested_by: &str,
    ) -> Result<StagedPackageYieldInfo, String>;

    /// Commit a previously staged package after explicit human Yield approval.
    ///
    /// Implementations MUST verify `expected_tree_sha256` (when provided) to reject TOCTOU swaps
    /// and MUST commit fresh installs in zero-authority `Catalog` state.
    async fn approve_staged(
        &self,
        staged_id: &str,
        expected_tree_sha256: Option<&str>,
    ) -> Result<ApprovedStagedPackage, String>;

    /// Discard a previously staged package after human rejection or invalidation.
    async fn reject_staged(&self, staged_id: &str) -> Result<(), String>;
}
