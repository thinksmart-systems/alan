//! Wire DTOs and UI state types for the pure-`aP` Quartermaster (`/mnt/package`) Desktop Tile.
//!
//! Field names match `alan-service-manager`'s `/mnt/package` `PackageFs` JSON schemas
//! byte-for-byte without depending on `alan-service-manager`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use nsh_ui_sdk::{AgentChoice, AgentItem};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::phase2_types::{
    CapabilityDiffDto, ManualFileDiffDto, QuartermasterPhase2Op, QuartermasterPhase2State,
    QuartermasterPhase2Update, RunnerPinningNoteDto, StagedPackageReviewDto, TapMetaDoc,
    TapSearchHit,
};

/// Canonical mount path for Package Service in the attached `aP` namespace.
pub const PACKAGE_MOUNT_PATH: &str = "/mnt/package";

/// Unified three-state package activation lifecycle (`Catalog` | `Manuals` | `Active`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingMode {
    #[default]
    Catalog,
    Manuals,
    Active,
}

impl BindingMode {
    pub const ALL: [Self; 3] = [Self::Catalog, Self::Manuals, Self::Active];

    pub const fn as_wire(self) -> &'static str {
        match self {
            Self::Catalog => "catalog",
            Self::Manuals => "manuals",
            Self::Active => "active",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Catalog => "Catalog",
            Self::Manuals => "Manuals",
            Self::Active => "Active",
        }
    }
}

impl AgentChoice for BindingMode {
    fn to_wire(&self) -> &'static str {
        self.as_wire()
    }

    fn from_wire(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "catalog" => Some(Self::Catalog),
            "manuals" | "skills_only" | "skills" => Some(Self::Manuals),
            "active" => Some(Self::Active),
            _ => None,
        }
    }

    fn agent_items() -> Vec<AgentItem> {
        vec![
            AgentItem::new("catalog", "Catalog"),
            AgentItem::new("manuals", "Manuals"),
            AgentItem::new("active", "Active"),
        ]
    }
}

/// Service mount access grant (`read_only` | `read_write`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MountAccess {
    #[default]
    ReadOnly,
    ReadWrite,
}

impl MountAccess {
    pub const fn as_wire(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::ReadWrite => "read_write",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::ReadOnly => "ReadOnly",
            Self::ReadWrite => "ReadWrite",
        }
    }
}

impl AgentChoice for MountAccess {
    fn to_wire(&self) -> &'static str {
        self.as_wire()
    }

    fn from_wire(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "read_only" | "read-only" | "ro" => Some(Self::ReadOnly),
            "read_write" | "read-write" | "rw" => Some(Self::ReadWrite),
            _ => None,
        }
    }

    fn agent_items() -> Vec<AgentItem> {
        vec![
            AgentItem::new("read_only", "ReadOnly"),
            AgentItem::new("read_write", "ReadWrite"),
        ]
    }
}

/// Facet filter chips shown above the unified `Installed` package list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FacetFilter {
    #[default]
    All,
    Manuals,
    Commands,
    FileServer,
    McpBridge,
    LlmDriver,
}

impl FacetFilter {
    pub const ALL: [Self; 6] = [
        Self::All,
        Self::Manuals,
        Self::Commands,
        Self::FileServer,
        Self::McpBridge,
        Self::LlmDriver,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Manuals => "Manuals",
            Self::Commands => "CLI",
            Self::FileServer => "FileServer",
            Self::McpBridge => "MCP Bridge",
            Self::LlmDriver => "LLM Driver",
        }
    }

    pub const fn facet_tag(self) -> Option<&'static str> {
        match self {
            Self::All => None,
            Self::Manuals => Some("manuals"),
            Self::Commands => Some("commands"),
            Self::FileServer => Some("fileserver"),
            Self::McpBridge => Some("mcp_bridge"),
            Self::LlmDriver => Some("llm_driver"),
        }
    }
}

impl AgentChoice for FacetFilter {
    fn to_wire(&self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Manuals => "manuals",
            Self::Commands => "commands",
            Self::FileServer => "fileserver",
            Self::McpBridge => "mcp_bridge",
            Self::LlmDriver => "llm_driver",
        }
    }

    fn from_wire(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" => Some(Self::All),
            "manuals" | "man" | "skills" => Some(Self::Manuals),
            "commands" | "cli" | "tools" => Some(Self::Commands),
            "fileserver" | "fs" | "ap" => Some(Self::FileServer),
            "mcp_bridge" | "mcp-bridge" | "mcp" => Some(Self::McpBridge),
            "llm_driver" | "llm-driver" | "provider" => Some(Self::LlmDriver),
            _ => None,
        }
    }

    fn agent_items() -> Vec<AgentItem> {
        Self::ALL
            .into_iter()
            .map(|f| AgentItem::new(f.to_wire(), f.label()))
            .collect()
    }
}

/// Active intake tab inside Quartermaster's Install / Import sheet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum InstallSourceTab {
    #[default]
    LocalDir,
    SkillBundle,
    McpJson,
}

impl InstallSourceTab {
    pub const ALL: [Self; 3] = [Self::LocalDir, Self::SkillBundle, Self::McpJson];

    pub const fn label(self) -> &'static str {
        match self {
            Self::LocalDir => "Local Directory",
            Self::SkillBundle => "SKILL.md Bundle",
            Self::McpJson => "mcp.json",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManualFacetDto {
    pub skill_id: String,
    #[serde(default)]
    pub root: String,
    #[serde(default)]
    pub entry_file: String,
    #[serde(default)]
    pub synopsis: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandFacetDto {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub entrypoint: String,
    #[serde(default)]
    pub arguments: String,
    #[serde(default)]
    pub allow_network: bool,
    #[serde(default)]
    pub network_domains: Vec<String>,
    #[serde(default)]
    pub timeout_secs: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServiceTransportDto {
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
        #[serde(default)]
        allow_network: bool,
    },
    UnixSocket {
        socket_name: String,
    },
    StreamableHttp {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceFacetDto {
    pub id: String,
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub entrypoint: Option<String>,
    #[serde(default)]
    pub transport: Option<ServiceTransportDto>,
    #[serde(default)]
    pub allow_network: bool,
    #[serde(default)]
    pub network_domains: Vec<String>,
    #[serde(default)]
    pub timeout_secs: usize,
    #[serde(default)]
    pub max_message_bytes: usize,
}

impl ServiceFacetDto {
    pub fn mount_path(&self) -> String {
        if self.protocol == "mcp" {
            format!("/mnt/mcp/{}", self.id)
        } else {
            format!("/mnt/{}", self.id)
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmDriverFacetDto {
    pub provider_id: String,
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub default_base_url: String,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub auth_mode: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageFacetsDto {
    #[serde(default)]
    pub manuals: Vec<ManualFacetDto>,
    #[serde(default)]
    pub commands: Vec<CommandFacetDto>,
    #[serde(default)]
    pub services: Vec<ServiceFacetDto>,
    #[serde(default)]
    pub llm_drivers: Vec<LlmDriverFacetDto>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretRequirementDto {
    pub credential_id: String,
    #[serde(default)]
    pub env: String,
    #[serde(default)]
    pub kind: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityBillDto {
    #[serde(default)]
    pub facet_tags: Vec<String>,
    #[serde(default)]
    pub mount_paths: Vec<String>,
    #[serde(default)]
    pub command_paths: Vec<String>,
    #[serde(default)]
    pub manual_paths: Vec<String>,
    #[serde(default)]
    pub allow_network: bool,
    #[serde(default)]
    pub network_domains: Vec<String>,
    #[serde(default)]
    pub required_secrets: Vec<SecretRequirementDto>,
    #[serde(default)]
    pub requested_access: String,
    #[serde(default)]
    pub risk_flags: Vec<String>,
}

/// Wire DTO for `/mnt/package/installed/<pkg>/manifest.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageManifestDoc {
    #[serde(default)]
    pub schema_version: u32,
    pub id: String,
    #[serde(default)]
    pub ownership: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub revision: String,
    #[serde(default)]
    pub materialized_fingerprint: String,
    #[serde(default)]
    pub facets: PackageFacetsDto,
    #[serde(default)]
    pub capability_bill: CapabilityBillDto,
}

/// Wire DTO for `/mnt/package/installed/<pkg>/provenance.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageProvenanceDoc {
    #[serde(default)]
    pub source_kind: String,
    #[serde(default)]
    pub source_name: Option<String>,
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

/// Wire DTO for `/mnt/package/installed/<pkg>/binding.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageBindingDoc {
    #[serde(default)]
    pub package_id: String,
    #[serde(default)]
    pub mode: BindingMode,
    #[serde(default)]
    pub access: MountAccess,
    #[serde(default)]
    pub allow_network: bool,
    #[serde(default)]
    pub host_grant_ids: Vec<String>,
    #[serde(default)]
    pub allowed_mounts: Vec<String>,
    #[serde(default)]
    pub grant_dirs: Vec<FileserverGrantDirDto>,
    #[serde(default)]
    pub allow_local_unix_sockets: bool,
    #[serde(default)]
    pub updated_at: String,
}

/// Opaque secret readiness entry in `/mnt/package/installed/<pkg>/status` (bool only, zero bytes).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SecretReadinessDto {
    pub credential_id: String,
    #[serde(default)]
    pub env: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub present: bool,
}

/// Wire DTO for `/mnt/package/installed/<pkg>/status`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageStatusDoc {
    #[serde(default)]
    pub package_id: String,
    #[serde(default)]
    pub ownership: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub revision: String,
    #[serde(default)]
    pub reference_count: u64,
    #[serde(default)]
    pub binding_mode: BindingMode,
    #[serde(default)]
    pub risk_flags: Vec<String>,
    #[serde(default)]
    pub secrets: Vec<SecretReadinessDto>,
    #[serde(default)]
    pub upgrade_held: bool,
    #[serde(default)]
    pub pending_upgrade_id: Option<String>,
}

/// Wire DTO for one NDJSON event line from `/mnt/package/events`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageEventDoc {
    #[serde(default)]
    pub seq: u64,
    #[serde(default)]
    pub timestamp: String,
    #[serde(default)]
    pub event: String,
    #[serde(default)]
    pub package_id: String,
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default)]
    pub binding_mode: Option<BindingMode>,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub staged_id: Option<String>,
    #[serde(default)]
    pub tap: Option<String>,
}

pub use super::ap_client::{FileserverGrantDirDto, PreservedBindingGrants};
pub use super::staging::{PackageSnapshot, PackageSnapshotEntry};

/// Wire DTO for one entry in `/mnt/package/result`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct PackageCommandResultDto {
    #[serde(default)]
    pub request_id: String,
    #[serde(default)]
    pub success: bool,
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub staged_manifests: Vec<PackageManifestDoc>,
    #[serde(default)]
    pub package: Option<Value>,
    #[serde(default)]
    pub packages: Vec<Value>,
    #[serde(default)]
    pub staged_review: Option<StagedPackageReviewDto>,
    #[serde(default)]
    pub capability_diff: Option<CapabilityDiffDto>,
    #[serde(default)]
    pub manual_diffs: Vec<ManualFileDiffDto>,
    #[serde(default)]
    pub pinning_notes: Vec<RunnerPinningNoteDto>,
    #[serde(default)]
    pub tap_meta: Option<TapMetaDoc>,
    #[serde(default)]
    pub search_results: Vec<TapSearchHit>,
}

impl StagePreviewItem {
    pub fn from_manifest(doc: &PackageManifestDoc) -> Self {
        Self {
            package_id: doc.id.clone(),
            description: doc.description.clone(),
            facet_tags: doc.capability_bill.facet_tags.clone(),
            mount_paths: doc.capability_bill.mount_paths.clone(),
            command_paths: doc.capability_bill.command_paths.clone(),
            manual_paths: doc.capability_bill.manual_paths.clone(),
            allow_network: doc.capability_bill.allow_network,
            network_domains: doc.capability_bill.network_domains.clone(),
            required_secrets: doc.capability_bill.required_secrets.clone(),
            risk_flags: doc.capability_bill.risk_flags.clone(),
        }
    }
}

/// Complete projected view of one installed package read from `/mnt/package/installed/<pkg>/`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InstalledPackageView {
    pub id: String,
    pub manifest: PackageManifestDoc,
    pub provenance: PackageProvenanceDoc,
    pub binding: PackageBindingDoc,
    /// Non-`None` when `/mnt/package/installed/<pkg>/binding.json` failed to read or decode
    /// (distinct from `ErrorCode::NotFound`); binding edits MUST fail closed while unknown.
    pub binding_error: Option<String>,
    pub status: PackageStatusDoc,
    /// Relative paths available under `/mnt/package/installed/<pkg>/man/`.
    pub manual_paths: Vec<String>,
    /// Held upgrade review loaded from `/mnt/package/installed/<pkg>/pending_upgrade.json`.
    pub pending_upgrade: Option<StagedPackageReviewDto>,
}

impl InstalledPackageView {
    pub fn binding_known(&self) -> bool {
        self.binding_error.is_none()
    }

    pub fn is_preinstalled(&self) -> bool {
        self.manifest.ownership == "preinstalled" || self.status.ownership == "preinstalled"
    }

    pub fn effective_binding_mode(&self) -> BindingMode {
        self.binding.mode
    }

    pub fn facet_tags(&self) -> Vec<&'static str> {
        let mut tags = Vec::new();
        let has_tag = |needle: &str| {
            self.manifest
                .capability_bill
                .facet_tags
                .iter()
                .any(|t| t == needle)
        };
        if !self.manifest.facets.manuals.is_empty()
            || !self.manual_paths.is_empty()
            || has_tag("manuals")
        {
            tags.push("manuals");
        }
        if !self.manifest.facets.commands.is_empty() || has_tag("commands") {
            tags.push("commands");
        }
        if self
            .manifest
            .facets
            .services
            .iter()
            .any(|s| s.protocol != "mcp")
            || has_tag("fileserver")
        {
            tags.push("fileserver");
        }
        if self
            .manifest
            .facets
            .services
            .iter()
            .any(|s| s.protocol == "mcp")
            || has_tag("mcp_bridge")
        {
            tags.push("mcp_bridge");
        }
        if !self.manifest.facets.llm_drivers.is_empty() || has_tag("llm_driver") {
            tags.push("llm_driver");
        }
        tags
    }

    pub fn facet_display_labels(&self) -> Vec<&'static str> {
        self.facet_tags()
            .into_iter()
            .map(|t| match t {
                "manuals" => "Man",
                "commands" => "CLI",
                "fileserver" => "FS",
                "mcp_bridge" => "MCP Bridge",
                "llm_driver" => "LLM Driver",
                _ => "Pkg",
            })
            .collect()
    }

    pub fn matches_facet(&self, filter: FacetFilter) -> bool {
        match filter.facet_tag() {
            None => true,
            Some(tag) => self.facet_tags().contains(&tag),
        }
    }

    pub fn matches_query(&self, query: &str) -> bool {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return true;
        }
        let hay = format!(
            "{} {} {} {} {}",
            self.id,
            self.manifest.description.as_deref().unwrap_or_default(),
            self.facet_tags().join(" "),
            self.mount_paths().join(" "),
            self.manifest
                .facets
                .commands
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        )
        .to_ascii_lowercase();
        q.split_whitespace().all(|word| hay.contains(word))
    }

    pub fn has_unpinned_runner(&self) -> bool {
        self.status
            .risk_flags
            .iter()
            .any(|f| f == "unpinned_runner")
            || self
                .manifest
                .capability_bill
                .risk_flags
                .iter()
                .any(|f| f == "unpinned_runner")
    }

    pub fn has_services(&self) -> bool {
        !self.manifest.facets.services.is_empty()
            || !self.manifest.capability_bill.mount_paths.is_empty()
    }

    pub fn mount_paths(&self) -> Vec<String> {
        let mut out = self.manifest.capability_bill.mount_paths.clone();
        for svc in &self.manifest.facets.services {
            let p = svc.mount_path();
            if !out.contains(&p) {
                out.push(p);
            }
        }
        out
    }

    pub fn declared_network_domains(&self) -> Vec<String> {
        let mut out = self.manifest.capability_bill.network_domains.clone();
        for cmd in &self.manifest.facets.commands {
            for d in &cmd.network_domains {
                if !out.contains(d) {
                    out.push(d.clone());
                }
            }
        }
        for svc in &self.manifest.facets.services {
            for d in &svc.network_domains {
                if !out.contains(d) {
                    out.push(d.clone());
                }
            }
        }
        out
    }

    pub fn declares_network(&self) -> bool {
        self.manifest.capability_bill.allow_network
            || self
                .manifest
                .facets
                .commands
                .iter()
                .any(|c| c.allow_network)
            || self
                .manifest
                .facets
                .services
                .iter()
                .any(|s| s.allow_network)
            || !self.declared_network_domains().is_empty()
    }

    pub fn effective_secrets(&self) -> Vec<SecretReadinessDto> {
        if !self.status.secrets.is_empty() {
            return self.status.secrets.clone();
        }
        self.manifest
            .capability_bill
            .required_secrets
            .iter()
            .map(|req| SecretReadinessDto {
                credential_id: req.credential_id.clone(),
                env: req.env.clone(),
                kind: req.kind.clone(),
                present: false,
            })
            .collect()
    }

    pub fn missing_secret_count(&self) -> usize {
        self.effective_secrets()
            .iter()
            .filter(|s| !s.present)
            .count()
    }

    pub fn summary_line(&self) -> String {
        if let Some(desc) = self
            .manifest
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return desc.to_string();
        }
        if let Some(syn) = self
            .manifest
            .facets
            .manuals
            .first()
            .and_then(|m| m.synopsis.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return syn.to_string();
        }
        let labels = self.facet_display_labels();
        if labels.is_empty() {
            self.manifest.revision.clone()
        } else {
            labels.join(" · ")
        }
    }
}

/// Pre-install Capability Bill preview entry displayed in the Install / Import sheet.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StagePreviewItem {
    pub package_id: String,
    pub description: Option<String>,
    pub facet_tags: Vec<String>,
    pub mount_paths: Vec<String>,
    pub command_paths: Vec<String>,
    pub manual_paths: Vec<String>,
    pub allow_network: bool,
    pub network_domains: Vec<String>,
    pub required_secrets: Vec<SecretRequirementDto>,
    pub risk_flags: Vec<String>,
}

impl StagePreviewItem {
    pub fn has_unpinned_runner(&self) -> bool {
        self.risk_flags.iter().any(|f| f == "unpinned_runner")
    }
}

pub use super::inspector::EffectiveBindingSnapshot;

/// UI state owned by the `Quartermaster` (`/mnt/package`) Desktop Tile.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuartermasterState {
    pub bound_boot: Option<String>,
    pub packages: Vec<InstalledPackageView>,
    pub packages_by_boot: std::collections::BTreeMap<String, Vec<InstalledPackageView>>,
    pub host_packages_in_flight: std::collections::BTreeSet<String>,
    /// Per-Host first-observed binding snapshots (`boot_key -> package_id -> Option<snapshot>`),
    /// where `None` marks a boot-time package whose `binding.json` has not yet been read cleanly.
    /// Retained across Quartermaster Host switches and purged only on disconnect/detach.
    pub effective_at_boot_by_boot: std::collections::BTreeMap<
        String,
        std::collections::BTreeMap<String, Option<EffectiveBindingSnapshot>>,
    >,
    pub loading: bool,
    pub mutating: bool,
    pub error: Option<String>,
    pub filter: FacetFilter,
    pub search_query: String,
    pub selected_id: Option<String>,
    pub selected_manual: Option<String>,
    pub manual_content: Option<String>,
    pub manual_loading: bool,
    pub list_request_seq: u64,
    pub manual_request_seq: u64,
    pub manual_error: Option<String>,
    pub install_open: bool,
    pub install_tab: InstallSourceTab,
    pub install_dir_draft: String,
    pub install_name_draft: String,
    pub mcp_json_draft: String,
    pub mcp_allow_network: bool,
    pub intake_draft_seq: u64,
    pub pending_intake_submit: Option<(InstallSourceTab, u64)>,
    pub stage_preview: Vec<StagePreviewItem>,
    pub stage_error: Option<String>,
    pub secret_target_id: Option<String>,
    pub secret_draft: String,
    pub last_event_seq: u64,
    pub phase2: QuartermasterPhase2State,
}

impl QuartermasterState {
    pub fn filtered_packages(&self) -> Vec<InstalledPackageView> {
        self.packages
            .iter()
            .filter(|p| p.matches_facet(self.filter) && p.matches_query(&self.search_query))
            .cloned()
            .collect()
    }

    pub fn selected_package(&self) -> Option<&InstalledPackageView> {
        let id = self.selected_id.as_deref()?;
        self.packages.iter().find(|p| p.id == id)
    }

    /// Returns the existing non-UI binding grants (`host_grant_ids`, `allowed_mounts`,
    /// `grant_dirs`, `allow_local_unix_sockets`) for `package_id` so `set_binding` never
    /// wipes previously configured host or confined-fileserver grants.
    pub fn preserved_binding_grants(&self, package_id: &str) -> PreservedBindingGrants {
        self.packages
            .iter()
            .find(|p| p.id == package_id)
            .map(|p| PreservedBindingGrants {
                host_grant_ids: p.binding.host_grant_ids.clone(),
                allowed_mounts: p.binding.allowed_mounts.clone(),
                grant_dirs: p.binding.grant_dirs.clone(),
                allow_local_unix_sockets: p.binding.allow_local_unix_sockets,
            })
            .unwrap_or_default()
    }

    /// Returns `Some((first_observed, saved))` when `pkg`'s saved binding or revision differs
    /// from the first-observed snapshot for the currently bound Host boot and requires a Host
    /// restart to take effect. Returns `None` when `pkg`'s binding is unreadable or no baseline
    /// has been observed for `bound_boot`.
    pub fn pending_restart_diff(
        &self,
        pkg: &InstalledPackageView,
    ) -> Option<(Option<EffectiveBindingSnapshot>, EffectiveBindingSnapshot)> {
        if !pkg.binding_known() {
            return None;
        }
        let boot = self.bound_boot.as_deref()?;
        let boot_map = self.effective_at_boot_by_boot.get(boot)?;
        let saved = EffectiveBindingSnapshot::from_pkg(pkg);
        match boot_map.get(&pkg.id) {
            Some(Some(eff)) if eff == &saved => None,
            Some(Some(eff)) => Some((Some(eff.clone()), saved)),
            Some(None) => None,
            None if saved.mode != BindingMode::Catalog => Some((None, saved)),
            None => None,
        }
    }

    pub fn has_pending_restart(&self, pkg: &InstalledPackageView) -> bool {
        self.pending_restart_diff(pkg).is_some()
    }
}

/// Worker intents routed through `worker.rs` to `/mnt/package` over `aP`.
#[derive(Debug)]
pub struct QuartermasterIntent {
    pub key: String,
    pub op: QuartermasterOp,
}

#[derive(Debug)]
pub enum QuartermasterOp {
    Refresh {
        request_seq: u64,
    },
    /// Background read of `/mnt/package/installed/*` for a Host-scoped cache (e.g. Composer
    /// slash manual suggestions) without rebinding or mutating Quartermaster's displayed Host.
    FetchHostPackages,
    ReadManual {
        request_seq: u64,
        package_id: String,
        manual_path: String,
    },
    SetBinding {
        package_id: String,
        mode: BindingMode,
        access: MountAccess,
        allow_network: bool,
        grants: PreservedBindingGrants,
    },
    StageDir {
        dir: PathBuf,
        package_id: Option<String>,
    },
    InstallDir {
        dir: PathBuf,
        package_id: Option<String>,
    },
    StageMcpJson {
        raw_json: String,
        allow_network: bool,
    },
    ImportMcpJson {
        raw_json: String,
        allow_network: bool,
    },
    Uninstall {
        package_id: String,
    },
    Phase2(QuartermasterPhase2Op),
}

/// Worker updates emitted back to the UI thread for `Quartermaster`.
#[derive(Debug)]
pub enum QuartermasterUpdate {
    PackagesLoaded {
        key: String,
        request_seq: u64,
        packages: Vec<InstalledPackageView>,
    },
    HostPackagesLoaded {
        key: String,
        packages: Vec<InstalledPackageView>,
    },
    HostPackagesFailed {
        key: String,
    },
    PackagesError {
        key: String,
        request_seq: u64,
        message: String,
    },
    ManualLoaded {
        key: String,
        request_seq: u64,
        package_id: String,
        manual_path: String,
        content: Result<String, String>,
    },
    StagePreview {
        key: String,
        items: Result<Vec<StagePreviewItem>, String>,
    },
    OpResult {
        key: String,
        ok: bool,
        message: String,
        installed_ids: Vec<String>,
        refresh: bool,
    },
    EventReceived {
        key: String,
        event: PackageEventDoc,
    },
    Phase2(QuartermasterPhase2Update),
}
