//! Phase 2 wire DTOs and UI state for signed remote Taps, `q.lock`, Capability Diffs,
//! `/man` unified diffs, and human-gated staged reviews over `/mnt/package`.

use nsh_ui_sdk::AgentChoice;
use nsh_ui_sdk::nsh_ui_agent::AgentItem;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::types::{CapabilityBillDto, PackageManifestDoc, SecretRequirementDto};

/// Official bundled first-party Tap alias (sole owner of unqualified short package IDs).
pub const OFFICIAL_TAP_ALIAS: &str = "alan-official";

/// Sub-view selector inside the singleton `Quartermaster` (`/mnt/package`) Desktop Tile.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum QuartermasterSection {
    #[default]
    Installed,
    Discover,
    Taps,
    Reviews,
}

impl QuartermasterSection {
    pub const ALL: [Self; 4] = [Self::Installed, Self::Discover, Self::Taps, Self::Reviews];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Installed => "Installed",
            Self::Discover => "Discover",
            Self::Taps => "Taps & Lock",
            Self::Reviews => "Reviews",
        }
    }
}

impl AgentChoice for QuartermasterSection {
    fn to_wire(&self) -> &'static str {
        match self {
            Self::Installed => "installed",
            Self::Discover => "discover",
            Self::Taps => "taps",
            Self::Reviews => "reviews",
        }
    }

    fn from_wire(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "installed" => Some(Self::Installed),
            "discover" | "search" => Some(Self::Discover),
            "taps" | "lock" | "taps_and_lock" => Some(Self::Taps),
            "reviews" | "staged" | "upgrades" => Some(Self::Reviews),
            _ => None,
        }
    }

    fn agent_items() -> Vec<AgentItem> {
        vec![
            AgentItem::new("installed", "Installed"),
            AgentItem::new("discover", "Discover"),
            AgentItem::new("taps", "Taps & Lock"),
            AgentItem::new("reviews", "Reviews"),
        ]
    }
}

/// Wire DTO for `/mnt/package/taps/<tap>/meta.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TapMetaDoc {
    #[serde(default)]
    pub alias: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub official: bool,
    #[serde(default)]
    pub trusted: bool,
    #[serde(default)]
    pub pending_tofu: bool,
    #[serde(default)]
    pub root_fingerprint: String,
    #[serde(default)]
    pub root_key_ids: Vec<String>,
    #[serde(default)]
    pub root_version: u64,
    #[serde(default)]
    pub timestamp_version: u64,
    #[serde(default)]
    pub snapshot_version: u64,
    #[serde(default)]
    pub targets_version: u64,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub last_synced_at: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

/// Optional build provenance attestation link inside a signed Tap target entry.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TapAttestationRef {
    #[serde(default)]
    pub digest: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub predicate_type: Option<String>,
}

/// One signed package entry in `/mnt/package/taps/<tap>/index.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TapIndexPackageEntry {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub package_ref: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub commit: String,
    #[serde(default)]
    pub artifact_url: String,
    #[serde(default)]
    pub tree_sha256: String,
    #[serde(default)]
    pub facets: Vec<String>,
    #[serde(default)]
    pub network_domains: Vec<String>,
    #[serde(default)]
    pub attestation: Option<TapAttestationRef>,
}

impl TapIndexPackageEntry {
    pub fn canonical_ref(&self, tap_alias: &str, official: bool) -> String {
        if !self.package_ref.trim().is_empty() {
            return self.package_ref.clone();
        }
        if official || tap_alias == OFFICIAL_TAP_ALIAS {
            self.id.clone()
        } else {
            format!("{tap_alias}/{}", self.id)
        }
    }
}

/// Wire DTO for `/mnt/package/taps/<tap>/index.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TapIndexDoc {
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub tap: String,
    #[serde(default)]
    pub targets_version: u64,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub packages: Vec<TapIndexPackageEntry>,
}

/// Wire DTO for `/mnt/package/taps/<tap>/status`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TapStatusDoc {
    #[serde(default)]
    pub alias: String,
    #[serde(default)]
    pub official: bool,
    #[serde(default)]
    pub trusted: bool,
    #[serde(default)]
    pub synced: bool,
    #[serde(default)]
    pub pending_tofu: bool,
    #[serde(default)]
    pub root_fingerprint: String,
    #[serde(default)]
    pub package_count: usize,
    #[serde(default)]
    pub last_synced_at: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

/// Aggregated projection of one Tap under `/mnt/package/taps/<tap>/`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TapView {
    pub alias: String,
    pub meta: TapMetaDoc,
    pub status: TapStatusDoc,
    pub index: TapIndexDoc,
}

/// One search hit returned from `/mnt/package/ctl` `search` or Discover filtering.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TapSearchHit {
    #[serde(default)]
    pub tap: String,
    #[serde(default)]
    pub official: bool,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub package_ref: String,
    #[serde(default)]
    pub installed_id: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub commit: String,
    #[serde(default)]
    pub tree_sha256: String,
    #[serde(default)]
    pub facets: Vec<String>,
    #[serde(default)]
    pub network_domains: Vec<String>,
    #[serde(default)]
    pub installed: bool,
    #[serde(default)]
    pub has_attestation: bool,
    #[serde(default)]
    pub attestation: Option<TapAttestationRef>,
}

impl TapSearchHit {
    pub fn is_attested(&self) -> bool {
        self.has_attestation || self.attestation.is_some()
    }
}

/// One content-addressed lock record inside `/mnt/package/lock` (`q.lock`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageLockEntryDoc {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub package_ref: Option<String>,
    #[serde(default)]
    pub ownership: String,
    #[serde(default)]
    pub tap: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub commit: Option<String>,
    #[serde(default)]
    pub revision: String,
    #[serde(default)]
    pub tree_sha256: String,
    #[serde(default)]
    pub signer_key_id: Option<String>,
    #[serde(default)]
    pub attestation: Option<String>,
    #[serde(default)]
    pub locked_at: Option<String>,
}

/// Wire DTO for `/mnt/package/lock` (`q.lock`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageLockDoc {
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub generated_at: Option<String>,
    #[serde(default)]
    pub packages: Vec<PackageLockEntryDoc>,
}

/// Deterministic upgrade capability diff surfaced by Package Service on upgrades.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityDiffDto {
    #[serde(default)]
    pub expands_authority: bool,
    #[serde(default)]
    pub expansion_reasons: Vec<String>,
    #[serde(default)]
    pub added_facets: Vec<String>,
    #[serde(default)]
    pub removed_facets: Vec<String>,
    #[serde(default)]
    pub added_commands: Vec<String>,
    #[serde(default)]
    pub removed_commands: Vec<String>,
    #[serde(default)]
    pub added_mounts: Vec<String>,
    #[serde(default)]
    pub removed_mounts: Vec<String>,
    #[serde(default)]
    pub added_network_domains: Vec<String>,
    #[serde(default)]
    pub removed_network_domains: Vec<String>,
    #[serde(default)]
    pub network_enabled: bool,
    #[serde(default)]
    pub added_secrets: Vec<SecretRequirementDto>,
    #[serde(default)]
    pub removed_secrets: Vec<SecretRequirementDto>,
    #[serde(default)]
    pub access_escalated: bool,
    #[serde(default)]
    pub old_requested_access: Option<String>,
    #[serde(default)]
    pub new_requested_access: Option<String>,
    #[serde(default)]
    pub added_risk_flags: Vec<String>,
    #[serde(default)]
    pub removed_risk_flags: Vec<String>,
}

/// One readable unified text diff for a `/man` file changed during an upgrade.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManualFileDiffDto {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub unified_diff: String,
    #[serde(default)]
    pub added_lines: usize,
    #[serde(default)]
    pub removed_lines: usize,
}

/// Stage-time pinning note for legacy external runners (`npx`, `uvx`, `bunx`, `pip`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunnerPinningNoteDto {
    #[serde(default)]
    pub target_id: String,
    #[serde(default)]
    pub runner: String,
    #[serde(default)]
    pub package_spec: String,
    #[serde(default)]
    pub pinned_version: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub warning: String,
}

/// Wire DTO for `/mnt/package/staged/<staged_id>/review.json` and
/// `/mnt/package/installed/<pkg>/pending_upgrade.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedPackageReviewDto {
    #[serde(default)]
    pub staged_id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub package_id: String,
    #[serde(default)]
    pub package_ref: Option<String>,
    #[serde(default)]
    pub tap: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub commit: Option<String>,
    #[serde(default)]
    pub revision: String,
    #[serde(default)]
    pub tree_sha256: String,
    #[serde(default)]
    pub signer_key_id: Option<String>,
    #[serde(default)]
    pub attestation: Option<String>,
    #[serde(default)]
    pub requested_by: String,
    #[serde(default)]
    pub manifest: PackageManifestDoc,
    #[serde(default)]
    pub capability_bill: CapabilityBillDto,
    #[serde(default)]
    pub capability_diff: Option<CapabilityDiffDto>,
    #[serde(default)]
    pub manual_diffs: Vec<ManualFileDiffDto>,
    #[serde(default)]
    pub pinning_notes: Vec<RunnerPinningNoteDto>,
    #[serde(default)]
    pub created_at: String,
}

impl StagedPackageReviewDto {
    pub fn is_upgrade(&self) -> bool {
        self.kind == "upgrade" || self.capability_diff.is_some()
    }

    pub fn is_agent_requested(&self) -> bool {
        self.requested_by == "agent"
    }

    pub fn has_unpinned_runner(&self) -> bool {
        self.capability_bill
            .risk_flags
            .iter()
            .any(|f| f == "unpinned_runner")
            || self
                .capability_diff
                .as_ref()
                .is_some_and(|d| d.added_risk_flags.iter().any(|f| f == "unpinned_runner"))
    }

    pub fn display_ref(&self) -> String {
        self.package_ref
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.package_id.clone())
    }
}

/// Structured Quartermaster Yield metadata parsed from an Agent's `package_stage_confirmation`
/// request envelope (`#46`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct QuartermasterYieldMeta {
    pub staged_id: String,
    pub package_id: String,
    pub tap: Option<String>,
    pub version: Option<String>,
    pub tree_sha256: Option<String>,
    pub is_upgrade: bool,
    pub risk_flags: Vec<String>,
    pub reason: Option<String>,
}

impl QuartermasterYieldMeta {
    /// Parses `options` JSON from `/agent/<pid>/requests/<id>/options` when it represents
    /// a `package_stage_confirmation` Yield request.
    pub fn parse_from_request(payload: &Value) -> Option<Self> {
        let checkpoint_type = payload.get("checkpoint_type").and_then(Value::as_str);
        let details = payload.get("details");
        let capability = payload
            .get("capability")
            .and_then(Value::as_str)
            .or_else(|| {
                details
                    .and_then(|d| d.get("capability"))
                    .and_then(Value::as_str)
            });
        if checkpoint_type != Some("package_stage_confirmation")
            && capability != Some("package_stage")
        {
            return None;
        }
        let d = details?;
        let staged_id = d.get("staged_id").and_then(Value::as_str)?.trim();
        if staged_id.is_empty() {
            return None;
        }
        let str_opt = |k: &str| {
            d.get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let risk_flags = d
            .get("risk_flags")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        Some(Self {
            staged_id: staged_id.to_string(),
            package_id: str_opt("package_id").unwrap_or_else(|| staged_id.to_string()),
            tap: str_opt("tap"),
            version: str_opt("version"),
            tree_sha256: str_opt("tree_sha256"),
            is_upgrade: d
                .get("is_upgrade")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            risk_flags,
            reason: str_opt("reason").or_else(|| {
                payload
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            }),
        })
    }

    pub fn has_unpinned_runner(&self) -> bool {
        self.risk_flags.iter().any(|f| f == "unpinned_runner")
    }
}

/// Phase 2 remote-distribution UI state embedded inside `QuartermasterState`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuartermasterPhase2State {
    pub section: QuartermasterSection,
    pub taps: Vec<TapView>,
    pub lock_doc: Option<PackageLockDoc>,
    pub staged_reviews: Vec<StagedPackageReviewDto>,
    pub selected_review_id: Option<String>,
    pub discover_query: String,
    pub discover_tap_filter: String,
    pub tap_alias_draft: String,
    pub tap_url_draft: String,
    pub pending_tofu: Option<TapMetaDoc>,
    pub verify_summary: Option<(bool, String)>,
}

impl QuartermasterPhase2State {
    /// Returns all Discover hits across trusted Taps matching the active query and tap filter.
    /// Untrusted (`pending_tofu`) Taps are never surfaced in Discover until human TOFU approval.
    pub fn discover_hits(&self) -> Vec<TapSearchHit> {
        let q = self.discover_query.trim().to_ascii_lowercase();
        let tap_filter = self.discover_tap_filter.trim();
        let words: Vec<&str> = q.split_whitespace().collect();
        let mut out = Vec::new();
        for tap in &self.taps {
            if !tap.meta.trusted || tap.meta.pending_tofu {
                continue;
            }
            if !tap_filter.is_empty() && tap_filter != "all" && tap.alias != tap_filter {
                continue;
            }
            for pkg in &tap.index.packages {
                let pkg_ref = pkg.canonical_ref(&tap.alias, tap.meta.official);
                if !words.is_empty() {
                    let hay = format!(
                        "{} {} {} {} {} {}",
                        tap.alias,
                        pkg.id,
                        pkg_ref,
                        pkg.description.as_deref().unwrap_or_default(),
                        pkg.facets.join(" "),
                        pkg.network_domains.join(" ")
                    )
                    .to_ascii_lowercase();
                    if !words.iter().all(|w| hay.contains(w)) {
                        continue;
                    }
                }
                let installed_id = if tap.meta.official || tap.alias == OFFICIAL_TAP_ALIAS {
                    pkg.id.clone()
                } else {
                    format!("{}-{}", tap.alias, pkg.id)
                };
                out.push(TapSearchHit {
                    tap: tap.alias.clone(),
                    official: tap.meta.official,
                    id: pkg.id.clone(),
                    package_ref: pkg_ref,
                    installed_id,
                    version: pkg.version.clone(),
                    description: pkg.description.clone(),
                    commit: pkg.commit.clone(),
                    tree_sha256: pkg.tree_sha256.clone(),
                    facets: pkg.facets.clone(),
                    network_domains: pkg.network_domains.clone(),
                    installed: false,
                    has_attestation: pkg.attestation.is_some(),
                    attestation: pkg.attestation.clone(),
                });
            }
        }
        out.sort_by(|a, b| {
            b.official
                .cmp(&a.official)
                .then_with(|| a.package_ref.cmp(&b.package_ref))
        });
        out
    }

    /// Pending TOFU Tap awaiting explicit human fingerprint verification (explicit prompt or tap list).
    pub fn active_tofu_tap(&self) -> Option<&TapMetaDoc> {
        self.pending_tofu.as_ref().or_else(|| {
            self.taps
                .iter()
                .find(|t| t.meta.pending_tofu || !t.meta.trusted)
                .map(|t| &t.meta)
        })
    }

    pub fn selected_review(&self) -> Option<&StagedPackageReviewDto> {
        let id = self.selected_review_id.as_deref()?;
        self.staged_reviews.iter().find(|r| r.staged_id == id)
    }

    pub fn lock_entry_for(&self, package_id: &str) -> Option<&PackageLockEntryDoc> {
        self.lock_doc
            .as_ref()?
            .packages
            .iter()
            .find(|e| e.id == package_id)
    }
}

/// Phase 2 worker operations routed over `/mnt/package`.
#[derive(Clone, Debug)]
pub enum QuartermasterPhase2Op {
    RefreshRemoteState,
    TapAdd {
        alias: String,
        url: String,
        confirm_fingerprint: Option<String>,
    },
    ApproveTapTofu {
        alias: String,
        expected_fingerprint: String,
    },
    TapSync {
        alias: Option<String>,
    },
    TapRemove {
        alias: String,
    },
    StageRemote {
        package_ref: String,
        requested_by: String,
    },
    InstallRemote {
        package_ref: String,
        expected_tree_sha256: Option<String>,
    },
    UpgradeRemote {
        package_ref: String,
    },
    ApproveStaged {
        staged_id: String,
        expected_tree_sha256: Option<String>,
    },
    RejectStaged {
        staged_id: String,
    },
    ApproveUpgrade {
        package_id: String,
        staged_id: Option<String>,
        expected_tree_sha256: Option<String>,
    },
    RejectUpgrade {
        package_id: String,
        staged_id: Option<String>,
    },
    VerifyLocked,
    SyncLocked,
}

/// Phase 2 worker updates emitted back to the UI thread.
#[derive(Clone, Debug)]
pub enum QuartermasterPhase2Update {
    RemoteStateLoaded {
        key: String,
        taps: Vec<TapView>,
        lock_doc: Option<PackageLockDoc>,
        staged_reviews: Vec<StagedPackageReviewDto>,
    },
    TapTofuRequired {
        key: String,
        tap_meta: TapMetaDoc,
    },
    StagedReviewReady {
        key: String,
        review: Box<StagedPackageReviewDto>,
        message: String,
    },
    VerifyResult {
        key: String,
        ok: bool,
        message: String,
    },
}
