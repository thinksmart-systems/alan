//! `/mnt/package` wire documents and commit-on-clunk `ctl` command envelopes (ADR-0074).

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::diff::CapabilityDiff;
use super::hygiene::ManualFileDiff;
use super::remote::{StagedPackageReview, StagedRequester, TapMetaDoc, TapSearchHit};
use super::risk::RunnerPinningNote;
use super::root_bindings::{
    FileserverGrantDir, FileserverMountAccess, RootBindingMode, RootPackageBinding,
};
use super::types::{
    CredentialProbe, PackageCatalog, PackageFacets, PackageKind, PackageRecord, PackageRiskFlag,
    PackageSnapshot, PackageState, default_provenance_source_kind,
};

fn default_requested_access() -> String {
    "none".to_string()
}

/// Credential kind in a package's declared capability bill and status readiness table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequiredSecretKind {
    /// Environment-variable secret stored in Host `SecretStore`.
    Secret,
    /// Ephemeral `0600` ADC JSON file stored in Host `SecretStore`.
    Adc,
}

/// Non-secret declaration of one required Host Store credential in a package's capability bill.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequiredSecretBill {
    /// Opaque Host Store credential identifier (never a raw secret value).
    pub credential_id: String,
    /// Environment variable name projected into confined child processes.
    pub env: String,
    /// Secret delivery kind (`secret` or `adc`).
    pub kind: RequiredSecretKind,
}

/// Compact Capability Bill computed deterministically from a package's facets and risk markers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageCapabilityBill {
    /// Contributed UI/CLI facet tags (`"manuals"`, `"commands"`, `"fileserver"`, `"mcp_bridge"`, `"llm_driver"`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub facet_tags: Vec<String>,
    /// Namespace mount paths projected by services (`/mnt/<id>` or `/mnt/mcp/<id>`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mount_paths: Vec<String>,
    /// Namespace command paths projected by commands (`/bin/<name>`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command_paths: Vec<String>,
    /// Exact relative manual paths openable at `/mnt/package/installed/<pkg>/man/<path>`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub manual_paths: Vec<String>,
    /// True if any command or service declares outbound network usage.
    #[serde(default)]
    pub allow_network: bool,
    /// Sorted unique outbound network domains declared across all facets.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub network_domains: Vec<String>,
    /// Sorted mount/command paths declaring `allow_network = true` without a domain allowlist.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unrestricted_network_targets: Vec<String>,
    /// Sorted unique Host Store credentials required across all facets (never raw values).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_secrets: Vec<RequiredSecretBill>,
    /// Conservative requested runtime access tier (`"none"`, `"read_only"`, or `"read_write"`).
    #[serde(default = "default_requested_access")]
    pub requested_access: String,
    /// Non-dismissible risk markers detected during materialization.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub risk_flags: Vec<PackageRiskFlag>,
}

/// Provenance and content-integrity document served at `/mnt/package/installed/<pkg>/provenance.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageProvenance {
    /// Origin category (`"local"`, `"preinstalled"`, `"mcp_json"`, or `"tap"`).
    #[serde(default = "default_provenance_source_kind")]
    pub source_kind: String,
    /// Source leaf name recorded at install time (never a raw Host OS path).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_name: Option<String>,
    /// Remote Tap identifier (populated in Phase 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tap: Option<String>,
    /// Declared package version, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Remote source URL (populated in Phase 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    /// Remote Git commit SHA (populated in Phase 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// SHA-256 content revision digest.
    pub revision: String,
    /// SHA-256 materialized `content/` tree digest.
    pub tree_sha256: String,
    /// Signer Ed25519 key identifier (populated in Phase 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer_key_id: Option<String>,
    /// Build provenance attestation reference (populated in Phase 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attestation: Option<String>,
    /// UTC timestamp when this revision was locked in `q.lock` (Phase 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked_at: Option<DateTime<Utc>>,
}

/// Normalized v2 manifest + capability bill served at `/mnt/package/installed/<pkg>/manifest.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageManifestDoc {
    /// Always `2` for the unified composable manifest model.
    pub schema_version: u16,
    /// Canonical package identifier.
    pub id: String,
    /// Ownership tier (`preinstalled` or `installed`).
    pub ownership: PackageKind,
    /// Optional semantic package version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Optional package description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// SHA-256 content revision digest.
    pub revision: String,
    /// SHA-256 materialized `content/` tree digest.
    pub materialized_fingerprint: String,
    /// Composable package facets.
    pub facets: PackageFacets,
    /// Compact Capability Bill derived from `facets` and `risk_flags`.
    pub capability_bill: PackageCapabilityBill,
}

/// Opaque boolean secret-readiness row surfaced inside `/mnt/package/installed/<pkg>/status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretReadiness {
    /// Opaque Host Store credential identifier (never a raw secret value).
    pub credential_id: String,
    /// Environment variable name projected into confined child processes.
    pub env: String,
    /// Secret delivery kind (`secret` or `adc`).
    pub kind: RequiredSecretKind,
    /// True when the Host Store currently holds a non-empty value for `credential_id`.
    pub present: bool,
}

/// Live package status served at `/mnt/package/installed/<pkg>/status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageStatusDoc {
    /// Canonical package identifier.
    pub package_id: String,
    /// Ownership tier (`preinstalled` or `installed`).
    pub ownership: PackageKind,
    /// Lifecycle state (`installed` or `retiring`).
    pub state: PackageState,
    /// Active content revision digest.
    pub revision: String,
    /// Number of active immutable revision leases held by running Processes.
    pub reference_count: u64,
    /// Effective Root binding state (`catalog`, `manuals`, or `active`).
    pub binding_mode: RootBindingMode,
    /// Non-dismissible risk markers detected during materialization.
    #[serde(default)]
    pub risk_flags: Vec<PackageRiskFlag>,
    /// Opaque boolean secret-readiness entries (zero secret bytes).
    #[serde(default)]
    pub secrets: Vec<SecretReadiness>,
    /// True when a capability-expanding upgrade is held pending human review (Phase 2).
    #[serde(default)]
    pub upgrade_held: bool,
    /// Staged review identifier of the currently held upgrade, if any (Phase 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_upgrade_id: Option<String>,
}

/// One pinned package row inside `/mnt/package/lock`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageLockEntry {
    /// Canonical package identifier.
    pub id: String,
    /// Canonical operator-facing Tap reference (`<pkg>` or `<tap>/<pkg>`), if remote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_ref: Option<String>,
    /// Ownership tier (`preinstalled` or `installed`).
    pub ownership: PackageKind,
    /// Remote Tap identifier (Phase 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tap: Option<String>,
    /// Declared package version, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Remote source URL (Phase 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    /// Remote Git commit SHA (Phase 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// SHA-256 source revision digest.
    pub revision: String,
    /// SHA-256 materialized `content/` tree digest.
    pub tree_sha256: String,
    /// Ed25519 signer key identifier (Phase 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer_key_id: Option<String>,
    /// Build provenance attestation reference (Phase 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attestation: Option<String>,
    /// UTC timestamp when this revision was locked in `q.lock` (Phase 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked_at: Option<DateTime<Utc>>,
}

/// Canonical content-addressed lock view served at `/mnt/package/lock`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageLockDoc {
    /// Lock schema version (`1`).
    pub schema_version: u16,
    /// Monotonic catalog generation.
    pub generation: u64,
    /// Sorted pinned package entries.
    pub packages: Vec<PackageLockEntry>,
}

/// One target package entry passed inside [`PackageCommand::Sync`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageSyncEntry {
    /// Canonical package identifier.
    pub package_id: String,
    /// Immutable source snapshot for this package.
    pub snapshot: PackageSnapshot,
}

/// JSON control command written to `/mnt/package/ctl` (commits on clunk).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum PackageCommand {
    /// Install a new operator package from a bounded snapshot.
    Install {
        /// Caller-supplied correlation identifier echoed in `/mnt/package/result`.
        request_id: String,
        /// Canonical package identifier.
        package_id: String,
        /// Source snapshot tree.
        snapshot: PackageSnapshot,
    },
    /// Validate and preview a package snapshot without committing to the catalog.
    Stage {
        /// Caller-supplied correlation identifier echoed in `/mnt/package/result`.
        request_id: String,
        /// Canonical package identifier.
        package_id: String,
        /// Source snapshot tree.
        snapshot: PackageSnapshot,
    },
    /// Import one or more MCP servers from a Claude/Cursor `mcp.json` document.
    ImportMcpJson {
        /// Caller-supplied correlation identifier echoed in `/mnt/package/result`.
        request_id: String,
        /// Raw UTF-8 `mcp.json` text (`{"mcpServers": {...}}`).
        raw_json: String,
        /// Whether imported stdio MCP services declare `allow_network = true` in their capability bill.
        #[serde(default)]
        allow_network: bool,
        /// Optional explicit package ID bundling all servers into one package.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        package_id: Option<String>,
        /// Optional stage-time version pins (`package_spec -> exact_version`) for floating runners.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        pin_versions: BTreeMap<String, String>,
    },
    /// Dry-run preview of an `mcp.json` import (returns normalized manifests, risk flags, and pinning notes).
    StageMcpJson {
        /// Caller-supplied correlation identifier echoed in `/mnt/package/result`.
        request_id: String,
        /// Raw UTF-8 `mcp.json` text (`{"mcpServers": {...}}`).
        raw_json: String,
        /// Whether imported stdio MCP services declare `allow_network = true` in their capability bill.
        #[serde(default)]
        allow_network: bool,
        /// Optional explicit package ID bundling all servers into one package.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        package_id: Option<String>,
        /// Optional stage-time version pins (`package_spec -> exact_version`) for floating runners.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        pin_versions: BTreeMap<String, String>,
    },
    /// Query the current package catalog.
    List {
        /// Caller-supplied correlation identifier.
        request_id: String,
    },
    /// Upgrade an existing installed operator package to a new snapshot.
    Upgrade {
        /// Caller-supplied correlation identifier.
        request_id: String,
        /// Canonical package identifier.
        package_id: String,
        /// New source snapshot tree.
        snapshot: PackageSnapshot,
    },
    /// Uninstall an operator package (retiring immediately if referenced by active Processes).
    Uninstall {
        /// Caller-supplied correlation identifier.
        request_id: String,
        /// Canonical package identifier.
        package_id: String,
    },
    /// Atomically install/upgrade a set of packages (or verify catalog integrity when empty).
    Sync {
        /// Caller-supplied correlation identifier.
        request_id: String,
        /// Optional ordered list of target packages to upsert atomically.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        packages: Vec<PackageSyncEntry>,
        /// When true and `packages` is non-empty, retire/remove operator packages absent from `packages`.
        #[serde(default)]
        prune: bool,
    },
    /// Verify integrity of all cataloged packages without mutating state.
    Verify {
        /// Caller-supplied correlation identifier.
        request_id: String,
    },
    /// Set the Root binding state (`catalog`, `manuals`, or `active`) for an installed package.
    Bind {
        /// Caller-supplied correlation identifier.
        request_id: String,
        /// Canonical package identifier.
        package_id: String,
        /// Target binding mode (`catalog`, `manuals`, or `active`).
        mode: RootBindingMode,
        /// Service mount access (`read_only` or `read_write`; defaults to `read_only`).
        #[serde(default)]
        access: FileserverMountAccess,
        /// Explicit outbound network grant (requires manifest `allow_network = true`).
        #[serde(default)]
        allow_network: bool,
        /// Explicit Host Mount Grant IDs.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        host_grant_ids: Vec<String>,
        /// Explicit per-Workstream allowed mount paths.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        allowed_mounts: Vec<String>,
        /// Explicit host directory grants for confined `ap` fileservers (`None` preserves existing `Active` grants).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grant_dirs: Option<Vec<FileserverGrantDir>>,
        /// Explicit local AF_UNIX socket grant for confined `ap` fileservers (`None` preserves existing `Active` flag).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allow_local_unix_sockets: Option<bool>,
    },
    /// Register a third-party signed Git-backed Tap (requires TOFU fingerprint confirmation).
    TapAdd {
        request_id: String,
        alias: String,
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confirm_fingerprint: Option<String>,
    },
    /// Approve a pending third-party Tap after explicit human TOFU fingerprint verification.
    ApproveTapTofu {
        request_id: String,
        alias: String,
        expected_fingerprint: String,
    },
    /// Sync verified TUF metadata for one Tap (or all trusted Taps when `alias` is omitted).
    TapSync {
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
    },
    /// Remove a third-party Tap (`alan-official` cannot be removed).
    TapRemove { request_id: String, alias: String },
    /// Search verified trusted Tap indices.
    Search {
        request_id: String,
        query: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tap: Option<String>,
    },
    /// Fetch and verify a signed remote Tap package into `/mnt/package/staged/<id>/review.json` without committing.
    StageRemote {
        request_id: String,
        package_ref: String,
        #[serde(default)]
        requested_by: StagedRequester,
    },
    /// Fetch, verify, and atomically commit a signed remote Tap package into `Catalog` mode + `q.lock`.
    InstallRemote {
        request_id: String,
        package_ref: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_tree_sha256: Option<String>,
    },
    /// Fetch and verify a signed upgrade from a Tap (commits if non-expanding, else holds for Permission-Diff approval).
    UpgradeRemote {
        request_id: String,
        package_ref: String,
    },
    /// Explicitly approve a pending staged install or held capability-expanding upgrade.
    ApproveStaged {
        request_id: String,
        staged_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_tree_sha256: Option<String>,
    },
    /// Explicitly reject and discard a pending staged install or held upgrade.
    RejectStaged {
        request_id: String,
        staged_id: String,
    },
    /// Verify/synchronize installed packages strictly against `q.lock` (failing closed on digest/signature tamper).
    SyncLocked {
        request_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lock_doc: Option<PackageLockDoc>,
    },
}

impl PackageCommand {
    /// Returns the correlation `request_id` for this command.
    pub(crate) fn request_id(&self) -> &str {
        match self {
            Self::Install { request_id, .. }
            | Self::Stage { request_id, .. }
            | Self::ImportMcpJson { request_id, .. }
            | Self::StageMcpJson { request_id, .. }
            | Self::List { request_id }
            | Self::Upgrade { request_id, .. }
            | Self::Uninstall { request_id, .. }
            | Self::Sync { request_id, .. }
            | Self::Verify { request_id }
            | Self::Bind { request_id, .. }
            | Self::TapAdd { request_id, .. }
            | Self::ApproveTapTofu { request_id, .. }
            | Self::TapSync { request_id, .. }
            | Self::TapRemove { request_id, .. }
            | Self::Search { request_id, .. }
            | Self::StageRemote { request_id, .. }
            | Self::InstallRemote { request_id, .. }
            | Self::UpgradeRemote { request_id, .. }
            | Self::ApproveStaged { request_id, .. }
            | Self::RejectStaged { request_id, .. }
            | Self::SyncLocked { request_id, .. } => request_id,
        }
    }

    /// Returns the verb string stored on [`PackageCommandResult::action`].
    pub(crate) fn action(&self) -> &'static str {
        match self {
            Self::Install { .. } => "install",
            Self::Stage { .. } => "stage",
            Self::ImportMcpJson { .. } => "import_mcp_json",
            Self::StageMcpJson { .. } => "stage_mcp_json",
            Self::List { .. } => "list",
            Self::Upgrade { .. } => "upgrade",
            Self::Uninstall { .. } => "uninstall",
            Self::Sync { .. } => "sync",
            Self::Verify { .. } => "verify",
            Self::Bind { .. } => "bind",
            Self::TapAdd { .. } => "tap_add",
            Self::ApproveTapTofu { .. } => "approve_tap_tofu",
            Self::TapSync { .. } => "tap_sync",
            Self::TapRemove { .. } => "tap_remove",
            Self::Search { .. } => "search",
            Self::StageRemote { .. } => "stage_remote",
            Self::InstallRemote { .. } => "install_remote",
            Self::UpgradeRemote { .. } => "upgrade_remote",
            Self::ApproveStaged { .. } => "approve_staged",
            Self::RejectStaged { .. } => "reject_staged",
            Self::SyncLocked { .. } => "sync_locked",
        }
    }
}

fn default_enable_mode() -> RootBindingMode {
    RootBindingMode::Active
}

/// Per-package JSON control command written to `/mnt/package/installed/<pkg>/ctl` (commits on clunk).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum PackageItemCommand {
    /// Enable the package in `manuals` or `active` mode (defaults to `active` + `read_only`).
    Enable {
        /// Optional correlation identifier recorded in `/mnt/package/result`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        /// Target binding mode (`manuals` or `active`; defaults to `active`).
        #[serde(default = "default_enable_mode")]
        mode: RootBindingMode,
        /// Service mount access (`read_only` or `read_write`; defaults to `read_only`).
        #[serde(default)]
        access: FileserverMountAccess,
        /// Explicit outbound network grant.
        #[serde(default)]
        allow_network: bool,
        /// Explicit Host Mount Grant IDs.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        host_grant_ids: Vec<String>,
        /// Explicit per-Workstream allowed mount paths.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        allowed_mounts: Vec<String>,
        /// Explicit host directory grants for confined `ap` fileservers (`None` preserves existing `Active` grants).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grant_dirs: Option<Vec<FileserverGrantDir>>,
        /// Explicit local AF_UNIX socket grant for confined `ap` fileservers (`None` preserves existing `Active` flag).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allow_local_unix_sockets: Option<bool>,
    },
    /// Disable runtime activation (either dropping to `catalog` or keeping `manuals`).
    Disable {
        /// Optional correlation identifier recorded in `/mnt/package/result`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        /// When true, transitions to `manuals` instead of `catalog`.
        #[serde(default)]
        keep_manuals: bool,
    },
    /// Explicitly set the 3-state binding (`catalog`, `manuals`, or `active`) and grants.
    SetBinding {
        /// Optional correlation identifier recorded in `/mnt/package/result`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        /// Target binding mode (`catalog`, `manuals`, or `active`).
        mode: RootBindingMode,
        /// Service mount access (`read_only` or `read_write`; defaults to `read_only`).
        #[serde(default)]
        access: FileserverMountAccess,
        /// Explicit outbound network grant.
        #[serde(default)]
        allow_network: bool,
        /// Explicit Host Mount Grant IDs.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        host_grant_ids: Vec<String>,
        /// Explicit per-Workstream allowed mount paths.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        allowed_mounts: Vec<String>,
        /// Explicit host directory grants for confined `ap` fileservers (`None` preserves existing `Active` grants).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grant_dirs: Option<Vec<FileserverGrantDir>>,
        /// Explicit local AF_UNIX socket grant for confined `ap` fileservers (`None` preserves existing `Active` flag).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allow_local_unix_sockets: Option<bool>,
    },
    /// Upgrade this installed package to a new snapshot.
    Upgrade {
        /// Optional correlation identifier recorded in `/mnt/package/result`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        /// New source snapshot tree.
        snapshot: PackageSnapshot,
    },
    /// Uninstall this operator-installed package.
    Uninstall {
        /// Optional correlation identifier recorded in `/mnt/package/result`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
    },
    /// Explicitly approve the held capability-expanding upgrade for this package.
    ApproveUpgrade {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        staged_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_tree_sha256: Option<String>,
    },
    /// Reject and discard the held upgrade for this package.
    RejectUpgrade {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        staged_id: Option<String>,
    },
}

/// Terminal command response stored under `/mnt/package/result`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageCommandResult {
    /// Request identifier echoed from [`PackageCommand`] or [`PackageItemCommand`].
    pub request_id: String,
    /// True if the command succeeded without error.
    pub success: bool,
    /// Executed command verb (`install`, `stage`, `import_mcp_json`, `bind`, etc.).
    pub action: String,
    /// Bounded human-readable outcome message.
    pub message: String,
    /// Resulting package record for single-package mutations and `stage` previews.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<PackageRecord>,
    /// Resulting package records for multi-package commands (`import_mcp_json`, `stage_mcp_json`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packages: Vec<PackageRecord>,
    /// Pre-install normalized [`PackageManifestDoc`] previews (with `capability_bill`) for `stage` / `stage_mcp_json`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub staged_manifests: Vec<PackageManifestDoc>,
    /// Resulting catalog for `list`, `verify`, and `sync` operations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog: Option<PackageCatalog>,
    /// Resulting Root binding for `bind` / `enable` / `disable` / `set_binding`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<RootPackageBinding>,
    /// Staged review item created by `stage_remote` or a held upgrade (Phase 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged_review: Option<StagedPackageReview>,
    /// All staged review items created by multi-package commands (e.g. `import_mcp_json` holding
    /// multiple expanding upgrades).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub staged_reviews: Vec<StagedPackageReview>,
    /// Deterministic capability diff computed on upgrade (Phase 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_diff: Option<CapabilityDiff>,
    /// Readable unified `/man` text diffs computed on upgrade (Phase 2).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub manual_diffs: Vec<ManualFileDiff>,
    /// Stage-time floating-runner pinning notes (Phase 2).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinning_notes: Vec<RunnerPinningNote>,
    /// Tap metadata returned by `tap_add`, `approve_tap_tofu`, or `tap_sync` (Phase 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tap_meta: Option<TapMetaDoc>,
    /// Search hits returned by `search` (Phase 2).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub search_results: Vec<TapSearchHit>,
}

impl PackageCommandResult {
    /// Builds a minimal baseline result with all optional fields empty.
    pub(super) fn base(
        request_id: String,
        success: bool,
        action: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            request_id,
            success,
            action: action.into(),
            message: message.into(),
            package: None,
            packages: Vec::new(),
            staged_manifests: Vec::new(),
            catalog: None,
            binding: None,
            staged_review: None,
            staged_reviews: Vec::new(),
            capability_diff: None,
            manual_diffs: Vec::new(),
            pinning_notes: Vec::new(),
            tap_meta: None,
            search_results: Vec::new(),
        }
    }
}

impl PackageRecord {
    /// Builds the `/mnt/package/installed/<pkg>/provenance.json` view.
    pub fn provenance(&self) -> PackageProvenance {
        PackageProvenance {
            source_kind: self.source_kind.clone(),
            source_name: self.source_name.clone(),
            tap: self.tap.clone(),
            version: self.manifest_version.clone(),
            source_url: self.source_url.clone(),
            commit: self.commit.clone(),
            revision: self.revision.clone(),
            tree_sha256: self.materialized_fingerprint.clone(),
            signer_key_id: self.signer_key_id.clone(),
            attestation: self.attestation.clone(),
            locked_at: self.locked_at.or(Some(self.updated_at)),
        }
    }

    /// Builds the `/mnt/package/installed/<pkg>/manifest.json` view.
    pub fn manifest_doc(&self) -> PackageManifestDoc {
        PackageManifestDoc {
            schema_version: 2,
            id: self.id.clone(),
            ownership: self.kind,
            version: self.manifest_version.clone(),
            description: self.description.clone(),
            revision: self.revision.clone(),
            materialized_fingerprint: self.materialized_fingerprint.clone(),
            capability_bill: self.facets.capability_bill(&self.risk_flags),
            facets: self.facets.clone(),
        }
    }

    /// Builds the `/mnt/package/installed/<pkg>/status` view using an optional read-only probe.
    pub fn status_doc(
        &self,
        binding_mode: RootBindingMode,
        probe: Option<&dyn CredentialProbe>,
    ) -> PackageStatusDoc {
        self.status_doc_with_pending_upgrade(binding_mode, probe, None)
    }

    /// Builds `/mnt/package/installed/<pkg>/status` including optional held-upgrade marker.
    pub fn status_doc_with_pending_upgrade(
        &self,
        binding_mode: RootBindingMode,
        probe: Option<&dyn CredentialProbe>,
        pending_upgrade_id: Option<String>,
    ) -> PackageStatusDoc {
        let secrets = self
            .facets
            .required_secrets_bill()
            .into_iter()
            .map(|bill| {
                let present = probe.is_some_and(|p| p.has_credential(&bill.credential_id));
                SecretReadiness {
                    credential_id: bill.credential_id,
                    env: bill.env,
                    kind: bill.kind,
                    present,
                }
            })
            .collect();
        PackageStatusDoc {
            package_id: self.id.clone(),
            ownership: self.kind,
            state: self.state,
            revision: self.revision.clone(),
            reference_count: self.reference_count,
            binding_mode,
            risk_flags: self.risk_flags.clone(),
            secrets,
            upgrade_held: pending_upgrade_id.is_some(),
            pending_upgrade_id,
        }
    }
}
