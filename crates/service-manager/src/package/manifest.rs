//! Composable v2 Quartermaster manifest parsing (`alan-package.toml` / `package.toml`)
//! plus deterministic edge importers for legacy v1 manifests and `mcp.json` snapshots.

use std::collections::{BTreeMap, BTreeSet};

use alan_agent_engine::runtime::tool_packages::ToolSecretRef;
use alan_agent_engine::tools::ToolCapability;
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;

use super::manifest_validators::{
    normalize_optional_text, validate_command_exports, validate_fileserver_service_export,
    validate_llm_driver_exports, validate_manuals_spec, validate_mcp_service_exports,
    validate_v2_services,
};
use super::mcp_json::{ParsedMcpJsonTransport, parse_mcp_json_entries};
use super::types::{
    PackageSnapshot, ProviderAuthMode, ProviderPackageExport, ServicePackageExport,
    ServiceProtocol, ToolPackageExport,
};

const PRIMARY_MANIFEST_FILE: &str = "alan-package.toml";
const LEGACY_MANIFEST_FILE: &str = "package.toml";
const MCP_JSON_FILE: &str = "mcp.json";
const DEFAULT_TIMEOUT_SECS: usize = 30;
const MAX_FILESERVER_MESSAGE_BYTES: usize = alan_ap::MAX_WIRE_FRAME_BYTES;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum LegacyV1Kind {
    Skill,
    Mcp,
    Tool,
    Provider,
    Fileserver,
}

#[derive(Debug, Deserialize)]
struct SchemaProbe {
    #[serde(default = "default_legacy_schema_version")]
    schema_version: u16,
}

fn default_legacy_schema_version() -> u16 {
    1
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawV2Manifest {
    schema_version: u16,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    manuals: Option<RawManualsManifest>,
    #[serde(default)]
    commands: Vec<RawV2CommandManifest>,
    #[serde(default)]
    services: Vec<RawV2ServiceManifest>,
    #[serde(default)]
    llm_drivers: Vec<RawLlmDriverManifest>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawManualsManifest {
    #[serde(default)]
    pub(super) paths: Vec<String>,
    #[serde(default)]
    pub(super) entries: Vec<RawManualEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawManualEntry {
    pub(super) id: String,
    pub(super) path: String,
    #[serde(default)]
    pub(super) synopsis: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawV2CommandManifest {
    pub(super) name: String,
    pub(super) description: String,
    pub(super) entrypoint: String,
    #[serde(default)]
    pub(super) parameters: Option<toml::Value>,
    #[serde(default = "default_unknown_capability")]
    pub(super) capability: ToolCapability,
    #[serde(default)]
    pub(super) capability_is_argument_dependent: bool,
    #[serde(default = "default_timeout_secs")]
    pub(super) timeout_secs: usize,
    #[serde(default)]
    pub(super) allow_network: bool,
    #[serde(default)]
    pub(super) network_domains: Vec<String>,
    #[serde(default)]
    pub(super) required_secrets: Vec<ToolSecretRef>,
    #[serde(default)]
    pub(super) required_adc: Option<ToolSecretRef>,
    #[serde(default = "default_v2_arguments_hint")]
    pub(super) arguments: String,
    #[serde(default = "default_result_hint")]
    pub(super) result: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawV2ServiceManifest {
    pub(super) id: String,
    pub(super) protocol: ServiceProtocol,
    #[serde(default)]
    pub(super) description: Option<String>,
    #[serde(default)]
    pub(super) entrypoint: Option<String>,
    pub(super) transport: RawServiceTransport,
    #[serde(default)]
    pub(super) capability: Option<ToolCapability>,
    #[serde(default)]
    pub(super) allow_network: bool,
    #[serde(default)]
    pub(super) network_domains: Vec<String>,
    #[serde(default)]
    pub(super) required_secrets: Vec<ToolSecretRef>,
    #[serde(default)]
    pub(super) required_adc: Option<ToolSecretRef>,
    #[serde(default = "default_timeout_secs")]
    pub(super) timeout_secs: usize,
    #[serde(default = "default_max_message_bytes")]
    pub(super) max_message_bytes: usize,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum RawServiceTransport {
    Stdio {
        #[serde(default)]
        command: Option<String>,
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

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawLlmDriverManifest {
    #[serde(alias = "id")]
    pub(super) provider_id: String,
    pub(super) protocol: String,
    pub(super) display_name: String,
    pub(super) default_base_url: String,
    #[serde(default)]
    pub(super) default_model: Option<String>,
    #[serde(default)]
    pub(super) models: Vec<String>,
    #[serde(default)]
    pub(super) auth_mode: Option<ProviderAuthMode>,
    #[serde(default)]
    pub(super) api_key_header: Option<String>,
    #[serde(default)]
    pub(super) default_headers: BTreeMap<String, String>,
    #[serde(default)]
    pub(super) adapter_descriptor: Option<String>,
}

// Legacy v1 manifest types (edge importer only).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawV1Manifest {
    #[serde(default = "default_legacy_schema_version")]
    schema_version: u16,
    kind: LegacyV1Kind,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    tool: Option<RawV1ToolManifest>,
    #[serde(default)]
    tools: Vec<RawV1ToolManifest>,
    #[serde(default)]
    mcp: Option<RawV1McpManifest>,
    #[serde(default)]
    mcps: Vec<RawV1McpManifest>,
    #[serde(default)]
    provider: Option<RawLlmDriverManifest>,
    #[serde(default)]
    fileserver: Option<RawV1FileserverManifest>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawV1ToolManifest {
    name: String,
    description: String,
    entrypoint: String,
    #[serde(default)]
    parameters: Option<toml::Value>,
    #[serde(default = "default_unknown_capability")]
    capability: ToolCapability,
    #[serde(default)]
    capability_is_argument_dependent: bool,
    #[serde(default = "default_timeout_secs")]
    timeout_secs: usize,
    #[serde(default)]
    allow_network: bool,
    #[serde(default)]
    network_domains: Vec<String>,
    #[serde(default)]
    required_secrets: Vec<ToolSecretRef>,
    #[serde(default)]
    required_adc: Option<ToolSecretRef>,
    #[serde(default = "default_v1_arguments_hint")]
    arguments: String,
    #[serde(default = "default_result_hint")]
    result: String,
}

impl From<RawV1ToolManifest> for RawV2CommandManifest {
    fn from(v1: RawV1ToolManifest) -> Self {
        Self {
            name: v1.name,
            description: v1.description,
            entrypoint: v1.entrypoint,
            parameters: v1.parameters,
            capability: v1.capability,
            capability_is_argument_dependent: v1.capability_is_argument_dependent,
            timeout_secs: v1.timeout_secs,
            allow_network: v1.allow_network,
            network_domains: v1.network_domains,
            required_secrets: v1.required_secrets,
            required_adc: v1.required_adc,
            arguments: v1.arguments,
            result: v1.result,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawV1McpManifest {
    pub(super) id: String,
    #[serde(default)]
    pub(super) description: Option<String>,
    pub(super) transport: RawV1McpTransport,
    #[serde(default)]
    pub(super) capability: Option<ToolCapability>,
    #[serde(default = "default_timeout_secs")]
    pub(super) timeout_secs: usize,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum RawV1McpTransport {
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
        #[serde(default)]
        allow_network: bool,
    },
    StreamableHttp {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawV1FileserverManifest {
    pub(super) id: String,
    #[serde(default)]
    pub(super) description: Option<String>,
    #[serde(default)]
    pub(super) entrypoint: Option<String>,
    pub(super) transport: RawV1FileserverTransport,
    #[serde(default)]
    pub(super) allow_network: bool,
    #[serde(default)]
    pub(super) network_domains: Vec<String>,
    #[serde(default = "default_timeout_secs")]
    pub(super) timeout_secs: usize,
    #[serde(default = "default_max_message_bytes")]
    pub(super) max_message_bytes: usize,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum RawV1FileserverTransport {
    Stdio {
        #[serde(default)]
        command: Option<String>,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
    },
    UnixSocket {
        socket_name: String,
    },
}

fn default_unknown_capability() -> ToolCapability {
    ToolCapability::Unknown
}

fn default_timeout_secs() -> usize {
    DEFAULT_TIMEOUT_SECS
}

fn default_v1_arguments_hint() -> String {
    "json_first_arg".to_string()
}

fn default_v2_arguments_hint() -> String {
    "argv".to_string()
}

fn default_result_hint() -> String {
    "stdout_json".to_string()
}

fn default_max_message_bytes() -> usize {
    MAX_FILESERVER_MESSAGE_BYTES
}

/// How manuals should be collected during materialization.
#[derive(Debug, Clone)]
pub(super) enum ManualCollectionSpec {
    /// No manuals declared for this package.
    None,
    /// Legacy v1 non-skill package: optional Companion Skills under `skills/`.
    CompanionSkillsDir,
    /// Bare portable `SKILL.md` / `skills/*/SKILL.md` / `commands/*.md` auto-discovery.
    AutoDiscover { require_non_empty: bool },
    /// Explicit v2 `[manuals]` paths and/or named entries.
    Explicit {
        paths: Vec<String>,
        entries: Vec<ValidatedManualEntry>,
    },
}

#[derive(Debug, Clone)]
pub(super) struct ValidatedManualEntry {
    pub(super) id: String,
    pub(super) path: String,
    pub(super) synopsis: Option<String>,
}

/// Generated wrapper scripts produced by edge `mcp.json` import for external stdio commands.
#[derive(Debug, Clone)]
pub(super) struct GeneratedLauncherFile {
    pub(super) service_id: String,
    pub(super) bytes: Vec<u8>,
}

/// Normalized manifest produced by v2 parser, v1 edge importer, or `mcp.json` edge importer.
#[derive(Debug, Clone)]
pub(super) struct ParsedPackageManifest {
    pub(super) version: Option<String>,
    pub(super) description: Option<String>,
    pub(super) source_kind: String,
    pub(super) manuals: ManualCollectionSpec,
    pub(super) commands: Vec<ToolPackageExport>,
    pub(super) services: Vec<ServicePackageExport>,
    pub(super) llm_drivers: Vec<ProviderPackageExport>,
    pub(super) generated_launchers: Vec<GeneratedLauncherFile>,
}

/// Parses an optional root `alan-package.toml`, `package.toml`, or `mcp.json` inside `snapshot`.
///
/// Returns `Ok(None)` for bare manifestless `SKILL.md` / `commands/*.md` trees.
pub(super) fn parse_package_manifest(
    snapshot: &PackageSnapshot,
) -> Result<Option<ParsedPackageManifest>> {
    let primary = snapshot
        .entries
        .iter()
        .find(|entry| entry.path == PRIMARY_MANIFEST_FILE);
    let legacy = snapshot
        .entries
        .iter()
        .find(|entry| entry.path == LEGACY_MANIFEST_FILE);

    let manifest_entry = match (primary, legacy) {
        (Some(_), Some(_)) => {
            bail!(
                "package snapshot must not contain both `{PRIMARY_MANIFEST_FILE}` and `{LEGACY_MANIFEST_FILE}`"
            );
        }
        (Some(entry), None) | (None, Some(entry)) => Some(entry),
        (None, None) => None,
    };

    let Some(manifest_entry) = manifest_entry else {
        if let Some(mcp_json) = snapshot.entries.iter().find(|e| e.path == MCP_JSON_FILE) {
            return parse_mcp_json_snapshot_manifest(&mcp_json.bytes).map(Some);
        }
        return Ok(None);
    };

    let raw_text = std::str::from_utf8(&manifest_entry.bytes)
        .with_context(|| format!("`{}` is not valid UTF-8", manifest_entry.path))?;
    let probe: SchemaProbe = toml::from_str(raw_text)
        .with_context(|| format!("invalid package manifest `{}`", manifest_entry.path))?;

    let snapshot_files: BTreeSet<&str> = snapshot
        .entries
        .iter()
        .map(|entry| entry.path.as_str())
        .collect();

    match probe.schema_version {
        2 => parse_v2_manifest(raw_text, &manifest_entry.path, &snapshot_files).map(Some),
        1 => parse_v1_manifest(raw_text, &manifest_entry.path, snapshot, &snapshot_files).map(Some),
        other => bail!("unsupported package manifest schema_version {other} (expected 1 or 2)"),
    }
}

fn parse_v2_manifest(
    raw_text: &str,
    path: &str,
    snapshot_files: &BTreeSet<&str>,
) -> Result<ParsedPackageManifest> {
    let raw: RawV2Manifest = toml::from_str(raw_text)
        .with_context(|| format!("invalid v2 package manifest `{path}`"))?;
    ensure!(
        raw.schema_version == 2,
        "expected v2 package manifest schema_version 2"
    );
    let version = normalize_optional_text(raw.version, "manifest version", 64)?;
    let description = normalize_optional_text(raw.description, "manifest description", 1024)?;

    let manuals = match raw.manuals {
        None => ManualCollectionSpec::None,
        Some(raw_manuals) => validate_manuals_spec(raw_manuals, snapshot_files)?,
    };
    let commands = validate_command_exports(raw.commands, snapshot_files)?;
    let services = validate_v2_services(raw.services, snapshot_files)?;
    let llm_drivers = validate_llm_driver_exports(raw.llm_drivers, snapshot_files, false)?;

    ensure!(
        !matches!(manuals, ManualCollectionSpec::None)
            || !commands.is_empty()
            || !services.is_empty()
            || !llm_drivers.is_empty(),
        "v2 package manifest `{path}` must declare at least one facet (`[manuals]`, `[[commands]]`, `[[services]]`, or `[[llm_drivers]]`)"
    );

    Ok(ParsedPackageManifest {
        version,
        description,
        source_kind: "local".to_string(),
        manuals,
        commands,
        services,
        llm_drivers,
        generated_launchers: Vec::new(),
    })
}

fn parse_v1_manifest(
    raw_text: &str,
    path: &str,
    snapshot: &PackageSnapshot,
    snapshot_files: &BTreeSet<&str>,
) -> Result<ParsedPackageManifest> {
    let raw: RawV1Manifest =
        toml::from_str(raw_text).with_context(|| format!("invalid package manifest `{path}`"))?;
    ensure!(
        raw.schema_version == 1,
        "unsupported package manifest schema_version {} (expected 1 or 2)",
        raw.schema_version
    );
    let version = normalize_optional_text(raw.version, "manifest version", 64)?;
    let description = normalize_optional_text(raw.description, "manifest description", 1024)?;

    match raw.kind {
        LegacyV1Kind::Skill => {
            ensure!(
                raw.tool.is_none()
                    && raw.tools.is_empty()
                    && raw.mcp.is_none()
                    && raw.mcps.is_empty()
                    && raw.provider.is_none()
                    && raw.fileserver.is_none(),
                "skill manifest cannot declare tool, mcp, provider, or fileserver exports"
            );
            Ok(ParsedPackageManifest {
                version,
                description,
                source_kind: "local".to_string(),
                manuals: ManualCollectionSpec::AutoDiscover {
                    require_non_empty: true,
                },
                commands: Vec::new(),
                services: Vec::new(),
                llm_drivers: Vec::new(),
                generated_launchers: Vec::new(),
            })
        }
        LegacyV1Kind::Tool => {
            ensure!(
                raw.mcp.is_none()
                    && raw.mcps.is_empty()
                    && raw.provider.is_none()
                    && raw.fileserver.is_none(),
                "tool manifest cannot declare mcp, provider, or fileserver exports (use schema_version = 2 for composable packages)"
            );
            ensure_no_skill_exports_in_v1_non_skill(snapshot)?;
            let raw_tools = collect_single_or_many(raw.tool, raw.tools, "tool")?
                .into_iter()
                .map(RawV2CommandManifest::from)
                .collect();
            let commands = validate_command_exports(raw_tools, snapshot_files)?;
            Ok(ParsedPackageManifest {
                version,
                description,
                source_kind: "local".to_string(),
                manuals: ManualCollectionSpec::CompanionSkillsDir,
                commands,
                services: Vec::new(),
                llm_drivers: Vec::new(),
                generated_launchers: Vec::new(),
            })
        }
        LegacyV1Kind::Mcp => {
            ensure!(
                raw.tool.is_none()
                    && raw.tools.is_empty()
                    && raw.provider.is_none()
                    && raw.fileserver.is_none(),
                "mcp manifest cannot declare tool, provider, or fileserver exports (use schema_version = 2 for composable packages)"
            );
            ensure_no_skill_exports_in_v1_non_skill(snapshot)?;
            let raw_mcps = collect_single_or_many(raw.mcp, raw.mcps, "mcp")?;
            let services = validate_mcp_service_exports(raw_mcps, snapshot_files)?;
            Ok(ParsedPackageManifest {
                version,
                description,
                source_kind: "local".to_string(),
                manuals: ManualCollectionSpec::CompanionSkillsDir,
                commands: Vec::new(),
                services,
                llm_drivers: Vec::new(),
                generated_launchers: Vec::new(),
            })
        }
        LegacyV1Kind::Provider => {
            ensure!(
                raw.tool.is_none()
                    && raw.tools.is_empty()
                    && raw.mcp.is_none()
                    && raw.mcps.is_empty()
                    && raw.fileserver.is_none(),
                "provider manifest cannot declare tool, mcp, or fileserver exports (use schema_version = 2 for composable packages)"
            );
            ensure_no_skill_exports_in_v1_non_skill(snapshot)?;
            let raw_provider = raw
                .provider
                .context("provider manifest must declare a `[provider]` section")?;
            let llm_drivers =
                validate_llm_driver_exports(vec![raw_provider], snapshot_files, true)?;
            Ok(ParsedPackageManifest {
                version,
                description,
                source_kind: "local".to_string(),
                manuals: ManualCollectionSpec::CompanionSkillsDir,
                commands: Vec::new(),
                services: Vec::new(),
                llm_drivers,
                generated_launchers: Vec::new(),
            })
        }
        LegacyV1Kind::Fileserver => {
            ensure!(
                raw.tool.is_none()
                    && raw.tools.is_empty()
                    && raw.mcp.is_none()
                    && raw.mcps.is_empty()
                    && raw.provider.is_none(),
                "fileserver manifest cannot declare tool, mcp, or provider exports (use schema_version = 2 for composable packages)"
            );
            ensure_no_skill_exports_in_v1_non_skill(snapshot)?;
            let raw_fs = raw
                .fileserver
                .context("fileserver manifest must declare a `[fileserver]` section")?;
            let service = validate_fileserver_service_export(raw_fs, snapshot_files)?;
            Ok(ParsedPackageManifest {
                version,
                description,
                source_kind: "local".to_string(),
                manuals: ManualCollectionSpec::CompanionSkillsDir,
                commands: Vec::new(),
                services: vec![service],
                llm_drivers: Vec::new(),
                generated_launchers: Vec::new(),
            })
        }
    }
}

fn parse_mcp_json_snapshot_manifest(bytes: &[u8]) -> Result<ParsedPackageManifest> {
    let raw_text = std::str::from_utf8(bytes).context("`mcp.json` is not valid UTF-8")?;
    let parsed_entries = parse_mcp_json_entries(raw_text)?;
    let mut raw_mcps = Vec::with_capacity(parsed_entries.len());
    let mut generated_launchers = Vec::new();
    let mut synthetic_files = BTreeSet::new();
    let mut launcher_paths = Vec::new();

    for entry in &parsed_entries {
        match &entry.transport {
            ParsedMcpJsonTransport::Stdio { command, args, env } => {
                let rel_cmd = format!("bin/{}-run.sh", entry.server_id);
                generated_launchers.push(GeneratedLauncherFile {
                    service_id: entry.server_id.clone(),
                    bytes: super::mcp_json::posix_exec_wrapper(command),
                });
                launcher_paths.push(rel_cmd.clone());
                raw_mcps.push(RawV1McpManifest {
                    id: entry.server_id.clone(),
                    description: Some(format!("MCP server imported from {}", entry.raw_name)),
                    transport: RawV1McpTransport::Stdio {
                        command: rel_cmd,
                        args: args.clone(),
                        env: env.clone(),
                        allow_network: false,
                    },
                    capability: None,
                    timeout_secs: DEFAULT_TIMEOUT_SECS,
                });
            }
            ParsedMcpJsonTransport::StreamableHttp { url, headers } => {
                raw_mcps.push(RawV1McpManifest {
                    id: entry.server_id.clone(),
                    description: Some(format!("MCP server imported from {}", entry.raw_name)),
                    transport: RawV1McpTransport::StreamableHttp {
                        url: url.clone(),
                        headers: headers.clone(),
                    },
                    capability: None,
                    timeout_secs: DEFAULT_TIMEOUT_SECS,
                });
            }
        }
    }
    for path in &launcher_paths {
        synthetic_files.insert(path.as_str());
    }
    let services = validate_mcp_service_exports(raw_mcps, &synthetic_files)?;
    let description = if services.len() == 1 {
        services[0].description.clone()
    } else {
        Some(format!(
            "MCP servers imported from mcp.json ({})",
            services.len()
        ))
    };
    Ok(ParsedPackageManifest {
        version: None,
        description,
        source_kind: "mcp_json".to_string(),
        manuals: ManualCollectionSpec::None,
        commands: Vec::new(),
        services,
        llm_drivers: Vec::new(),
        generated_launchers,
    })
}

fn collect_single_or_many<T>(single: Option<T>, many: Vec<T>, section: &str) -> Result<Vec<T>> {
    match (single, many.is_empty()) {
        (Some(_), false) => {
            bail!("manifest cannot declare both `[{section}]` and `[[{section}s]]`")
        }
        (Some(item), true) => Ok(vec![item]),
        (None, false) => Ok(many),
        (None, true) => bail!("manifest kind `{section}` must declare at least one export"),
    }
}

fn ensure_no_skill_exports_in_v1_non_skill(snapshot: &PackageSnapshot) -> Result<()> {
    let has_outside_skill = snapshot.entries.iter().any(|entry| {
        if entry.path == "SKILL.md" || entry.path == "skills/SKILL.md" {
            return true;
        }
        entry.path.ends_with("/SKILL.md") && !entry.path.starts_with("skills/")
    });
    ensure!(
        !has_outside_skill,
        "v1 non-skill package cannot declare SKILL.md outside `skills/` (use schema_version = 2 with `[manuals]` to compose manuals with runtime facets)"
    );
    Ok(())
}
