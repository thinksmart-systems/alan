//! Core composable Package Service data model types (ADR-0074).

use std::collections::{BTreeMap, BTreeSet};

use alan_agent_engine::runtime::tool_packages::{TOOL_ARGUMENTS_JSON_FIRST_ARG, ToolSecretRef};
use alan_agent_engine::skills::SkillTypedDependency;
use alan_agent_engine::tools::ToolCapability;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use super::diff::{requested_access_for_facets, unrestricted_network_targets_for_facets};
use super::wire_docs::{PackageCapabilityBill, RequiredSecretBill, RequiredSecretKind};

/// Materializer schema tag written on pre-existing manifestless skill packages.
pub(crate) const LEGACY_SKILL_MATERIALIZER_VERSION: &str = "alan-skill-v1";
/// Materializer schema tag written on pre-ADR-0074 five-kind Quartermaster packages.
pub(crate) const LEGACY_PACKAGE_MATERIALIZER_VERSION: &str = "alan-package-v2";
/// Materializer schema tag written on unified composable Quartermaster packages (ADR-0074).
pub(crate) const MATERIALIZER_VERSION: &str = "alan-package-v3";

/// Read-only Host secret-readiness probe for `/mnt/package/installed/<pkg>/status`.
///
/// Implementations MUST check presence only and NEVER return or log raw secret bytes
/// or Host Store filesystem paths.
pub trait CredentialProbe: std::fmt::Debug + Send + Sync {
    /// Returns `true` when `credential_id` is currently populated in Host Store.
    fn has_credential(&self, credential_id: &str) -> bool;
}

/// Package ownership classification between product-preinstalled and operator-installed packages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageKind {
    /// Embedded product-owned package managed exclusively by Alan bootstrap/updates.
    Preinstalled,
    /// Operator-installed package managed via Quartermaster `/bin/q` or `alan q`.
    Installed,
}

impl PackageKind {
    /// Stable lowercase wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Preinstalled => "preinstalled",
            Self::Installed => "installed",
        }
    }
}

/// Installation lifecycle state of one catalog entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageState {
    /// Active installed package available for resolution and new leases.
    Installed,
    /// Marked for removal once existing immutable reference leases drop to zero.
    Retiring,
}

impl PackageState {
    /// Stable lowercase wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Installed => "installed",
            Self::Retiring => "retiring",
        }
    }
}

/// Non-dismissible supply-chain or execution risk markers recorded during materialization.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageRiskFlag {
    /// Package invokes an unpinned external runner (`npx`, `uvx`, `bunx`, `pnpx`, `pip`).
    UnpinnedRunner,
}

impl PackageRiskFlag {
    /// Stable lowercase wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnpinnedRunner => "unpinned_runner",
        }
    }
}

/// Exported manual / Skill descriptor inside an installed package revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageExport {
    /// Canonical manual / Skill identifier.
    pub skill_id: String,
    /// Content-relative directory root containing the manual (`skills/<id>`).
    pub root: String,
    /// Entry filename inside the manual root (defaults to `SKILL.md`).
    #[serde(default = "default_manual_entry_file")]
    pub entry_file: String,
    /// Concise 1-line synopsis projected into `/mnt/catalog` (never full manual body).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synopsis: Option<String>,
    /// Typed availability dependencies declared or inferred for the manual/Skill.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<SkillTypedDependency>,
}

fn default_manual_entry_file() -> String {
    "SKILL.md".to_string()
}

/// Exported packaged Tool / CLI command projected into `/bin/<name>` when active.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolPackageExport {
    /// Canonical Tool command name (`1..=64` `[a-z0-9][a-z0-9_-]*`).
    pub name: String,
    /// Command description surfaced in `/mnt/catalog` and `ToolPackageManifest`.
    pub description: String,
    /// Relative path inside materialized `content/` to the immutable executable file.
    pub entrypoint: String,
    /// JSON Schema Draft 7 parameters object.
    pub parameters: serde_json::Value,
    /// Explicit governance capability (defaults to [`ToolCapability::Unknown`]).
    pub capability: ToolCapability,
    /// Whether capability classification depends on runtime tool arguments.
    #[serde(default)]
    pub capability_is_argument_dependent: bool,
    /// Per-invocation execution timeout in seconds (`1..=300`).
    pub timeout_secs: usize,
    /// Whether outbound network is declared inside the OS sandbox.
    #[serde(default)]
    pub allow_network: bool,
    /// Declared outbound network domain allowlist (`allow_network = true` requires non-empty).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub network_domains: Vec<String>,
    /// Named Host Store secrets projected into the confined subprocess environment.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_secrets: Vec<ToolSecretRef>,
    /// Optional Host Store ADC JSON credential projected as an ephemeral `0600` file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_adc: Option<ToolSecretRef>,
    /// Argument passing convention (`"json_first_arg"` or `"argv"`).
    #[serde(default = "default_tool_arguments_hint")]
    pub arguments: String,
    /// Relative path inside materialized `content/` to the JSON `ToolPackageManifest`.
    pub manifest_path: String,
}

fn default_tool_arguments_hint() -> String {
    TOOL_ARGUMENTS_JSON_FIRST_ARG.to_string()
}

/// Wire protocol spoken by a package-exported service.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceProtocol {
    /// Native Alan `aP` FileServer published at `/srv/<id>` and mounted at `/mnt/<id>`.
    Ap,
    /// Model Context Protocol server bridged exclusively via `mcp2fs` at `/mnt/mcp/<id>`.
    Mcp,
}

impl ServiceProtocol {
    /// Stable lowercase wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ap => "ap",
            Self::Mcp => "mcp",
        }
    }
}

/// Transport definition for one unified service export (`ap` or `mcp`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ServiceTransportSpec {
    /// Confined subprocess over stdin/stdout (used by both `ap` and `mcp` services).
    Stdio {
        /// Content-relative executable path inside `content/`.
        command: String,
        /// Fixed argument list passed to the server binary.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<String>,
        /// Non-secret static environment variables injected after env sanitization.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        env: BTreeMap<String, String>,
    },
    /// Confined `aP` subprocess over a Unix domain socket.
    UnixSocket {
        /// Socket filename created inside the confined runtime socket directory.
        socket_name: String,
    },
    /// Streamable HTTP endpoint speaking MCP JSON-RPC 2.0 via POST + JSON/SSE.
    StreamableHttp {
        /// HTTP or HTTPS server URL (without embedded userinfo credentials).
        url: String,
        /// Non-secret static request headers.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        headers: BTreeMap<String, String>,
    },
}

/// Exported confined service (`protocol = "ap" | "mcp"`) inside an installed package revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServicePackageExport {
    /// Canonical service identifier (`1..=64`).
    pub id: String,
    /// Wire protocol (`ap` or `mcp`).
    pub protocol: ServiceProtocol,
    /// Optional service description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Content-relative executable path inside `content/` (present for `stdio` and `unix_socket`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entrypoint: Option<String>,
    /// Wire transport specification.
    pub transport: ServiceTransportSpec,
    /// Conservative governance capability (used by `mcp` services).
    #[serde(default = "default_unknown_capability")]
    pub capability: ToolCapability,
    /// Whether outbound network is expected inside OS confinement when granted.
    #[serde(default)]
    pub allow_network: bool,
    /// Declared outbound network domain allowlist.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub network_domains: Vec<String>,
    /// Named Host Store secrets required by this service.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_secrets: Vec<ToolSecretRef>,
    /// Optional Host Store ADC JSON credential required by this service.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_adc: Option<ToolSecretRef>,
    /// Per-RPC / startup timeout bound in seconds (`1..=300`).
    pub timeout_secs: usize,
    /// Maximum `aP` wire frame size in bytes (for `ap` services).
    #[serde(default = "default_max_message_bytes")]
    pub max_message_bytes: usize,
    /// Content-relative normalized JSON descriptor path.
    pub descriptor_path: String,
}

fn default_unknown_capability() -> ToolCapability {
    ToolCapability::Unknown
}

fn default_max_message_bytes() -> usize {
    alan_ap::MAX_WIRE_FRAME_BYTES
}

impl ServicePackageExport {
    /// Returns the canonical namespace mount path (`/mnt/<id>` for `ap`, `/mnt/mcp/<id>` for `mcp`).
    pub fn mount_path(&self) -> String {
        match self.protocol {
            ServiceProtocol::Ap => format!("/mnt/{}", self.id),
            ServiceProtocol::Mcp => format!("/mnt/mcp/{}", self.id),
        }
    }

    /// Converts an `ap` service into a [`FileserverPackageExport`] for `FileserverManager`.
    pub fn as_fileserver_export(&self) -> Option<FileserverPackageExport> {
        if self.protocol != ServiceProtocol::Ap {
            return None;
        }
        let entrypoint = self.entrypoint.clone()?;
        let transport = match &self.transport {
            ServiceTransportSpec::Stdio { command, args, env } => FileserverTransportSpec::Stdio {
                command: command.clone(),
                args: args.clone(),
                env: env.clone(),
            },
            ServiceTransportSpec::UnixSocket { socket_name } => {
                FileserverTransportSpec::UnixSocket {
                    socket_name: socket_name.clone(),
                }
            }
            ServiceTransportSpec::StreamableHttp { .. } => return None,
        };
        Some(FileserverPackageExport {
            service_id: self.id.clone(),
            description: self.description.clone(),
            entrypoint,
            transport,
            allow_network: self.allow_network,
            network_domains: self.network_domains.clone(),
            required_secrets: self.required_secrets.clone(),
            required_adc: self.required_adc.clone(),
            timeout_secs: self.timeout_secs,
            max_message_bytes: self.max_message_bytes,
            descriptor_path: self.descriptor_path.clone(),
        })
    }

    /// Converts an `mcp` service into an [`McpPackageExport`] for `mcpfs`.
    pub fn as_mcp_export(&self) -> Option<McpPackageExport> {
        if self.protocol != ServiceProtocol::Mcp {
            return None;
        }
        let transport = match &self.transport {
            ServiceTransportSpec::Stdio { command, args, env } => McpTransportSpec::Stdio {
                command: command.clone(),
                args: args.clone(),
                env: env.clone(),
                allow_network: self.allow_network,
            },
            ServiceTransportSpec::StreamableHttp { url, headers } => {
                McpTransportSpec::StreamableHttp {
                    url: url.clone(),
                    headers: headers.clone(),
                }
            }
            ServiceTransportSpec::UnixSocket { .. } => return None,
        };
        Some(McpPackageExport {
            server_id: self.id.clone(),
            description: self.description.clone(),
            transport,
            capability: self.capability,
            network_domains: self.network_domains.clone(),
            required_secrets: self.required_secrets.clone(),
            required_adc: self.required_adc.clone(),
            timeout_secs: self.timeout_secs,
            descriptor_path: self.descriptor_path.clone(),
        })
    }

    /// Constructs a unified `ap` [`ServicePackageExport`] from a legacy [`FileserverPackageExport`].
    pub fn from_fileserver(fs: FileserverPackageExport) -> Self {
        let transport = match fs.transport {
            FileserverTransportSpec::Stdio { command, args, env } => {
                ServiceTransportSpec::Stdio { command, args, env }
            }
            FileserverTransportSpec::UnixSocket { socket_name } => {
                ServiceTransportSpec::UnixSocket { socket_name }
            }
        };
        Self {
            id: fs.service_id,
            protocol: ServiceProtocol::Ap,
            description: fs.description,
            entrypoint: Some(fs.entrypoint),
            transport,
            capability: ToolCapability::Unknown,
            allow_network: fs.allow_network,
            network_domains: fs.network_domains,
            required_secrets: fs.required_secrets,
            required_adc: fs.required_adc,
            timeout_secs: fs.timeout_secs,
            max_message_bytes: fs.max_message_bytes,
            descriptor_path: fs.descriptor_path,
        }
    }

    /// Constructs a unified `mcp` [`ServicePackageExport`] from a legacy [`McpPackageExport`].
    pub fn from_mcp(mcp: McpPackageExport) -> Self {
        let (entrypoint, transport, allow_network) = match mcp.transport {
            McpTransportSpec::Stdio {
                command,
                args,
                env,
                allow_network,
            } => (
                Some(command.clone()),
                ServiceTransportSpec::Stdio { command, args, env },
                allow_network,
            ),
            McpTransportSpec::StreamableHttp { url, headers } => (
                None,
                ServiceTransportSpec::StreamableHttp { url, headers },
                true,
            ),
        };
        Self {
            id: mcp.server_id,
            protocol: ServiceProtocol::Mcp,
            description: mcp.description,
            entrypoint,
            transport,
            capability: mcp.capability,
            allow_network,
            network_domains: mcp.network_domains,
            required_secrets: mcp.required_secrets,
            required_adc: mcp.required_adc,
            timeout_secs: mcp.timeout_secs,
            max_message_bytes: alan_ap::MAX_WIRE_FRAME_BYTES,
            descriptor_path: mcp.descriptor_path,
        }
    }
}

/// Transport definition for one exported MCP server (projected via `mcp2fs`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum McpTransportSpec {
    /// Confined subprocess speaking newline-delimited JSON-RPC 2.0 over stdio.
    Stdio {
        /// Content-relative executable path inside `content/`.
        command: String,
        /// Fixed argument list passed to the server binary.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<String>,
        /// Non-secret static environment variables injected after env sanitization.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        env: BTreeMap<String, String>,
        /// Whether network access is enabled inside the confined subprocess sandbox.
        #[serde(default)]
        allow_network: bool,
    },
    /// Streamable HTTP endpoint speaking JSON-RPC 2.0 via POST + JSON/SSE.
    StreamableHttp {
        /// HTTP or HTTPS server URL (without embedded userinfo credentials).
        url: String,
        /// Non-secret static request headers.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        headers: BTreeMap<String, String>,
    },
}

/// Exported MCP server descriptor consumed by `mcpfs`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpPackageExport {
    /// Canonical server identifier (`/mnt/mcp/<server_id>`).
    pub server_id: String,
    /// Optional server description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Stdio or Streamable HTTP transport specification.
    pub transport: McpTransportSpec,
    /// Conservative Tool governance capability assigned to calls on this server.
    pub capability: ToolCapability,
    /// Declared outbound domain allowlist enforced by the loopback proxy when networking is enabled.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub network_domains: Vec<String>,
    /// Named Host Store secrets projected into the confined subprocess environment.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_secrets: Vec<ToolSecretRef>,
    /// Optional Host Store ADC JSON credential projected as an ephemeral `0600` file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_adc: Option<ToolSecretRef>,
    /// Per-RPC timeout in seconds (`1..=300`).
    pub timeout_secs: usize,
    /// Content-relative normalized JSON descriptor path.
    pub descriptor_path: String,
}

/// Credential delivery convention supported by an extension LLM driver preset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderAuthMode {
    /// `Authorization: Bearer <secret>` credential from Host `SecretStore`.
    BearerApiKey,
    /// Named HTTP header (such as `x-api-key`) populated from Host `SecretStore`.
    HeaderApiKey,
    /// Unauthenticated local endpoint.
    None,
}

/// Exported LLM wire-protocol driver preset registered by a package `llm_drivers` facet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderPackageExport {
    /// Extension driver/provider identifier (for example `anthropic_messages`).
    pub provider_id: String,
    /// Canonical wire protocol driver supported by `crates/llm` (`ProtocolDriver`).
    pub protocol: String,
    /// Operator-facing driver display label.
    pub display_name: String,
    /// Default HTTPS or localhost HTTP API base URL.
    pub default_base_url: String,
    /// Default model identifier suggested when configuring Connection profiles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// Supported/advertised model identifiers for connection defaults and selection.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    /// Host credential header delivery mode (never stores secret values).
    pub auth_mode: ProviderAuthMode,
    /// Header name when `auth_mode == ProviderAuthMode::HeaderApiKey`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_header: Option<String>,
    /// Non-secret static protocol headers (for example `anthropic-version`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub default_headers: BTreeMap<String, String>,
    /// Content-relative normalized JSON descriptor path.
    pub descriptor_path: String,
}

/// Wire transport definition for one exported `aP` file-server service.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum FileserverTransportSpec {
    /// Confined subprocess speaking newline-delimited aP wire frames over stdin/stdout.
    Stdio {
        /// Content-relative executable path inside `content/`.
        command: String,
        /// Fixed argument list passed to the server binary.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<String>,
        /// Non-secret static environment variables injected after env sanitization.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        env: BTreeMap<String, String>,
    },
    /// Confined subprocess speaking newline-delimited aP wire frames over a Unix domain socket.
    UnixSocket {
        /// Socket filename created inside the confined runtime socket directory.
        socket_name: String,
    },
}

/// Exported external `aP` file-server descriptor consumed by `FileserverManager`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileserverPackageExport {
    /// Canonical `/srv/<service_id>` and `/mnt/<service_id>` identifier.
    pub service_id: String,
    /// Optional server description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Content-relative path inside `content/` to the immutable executable.
    pub entrypoint: String,
    /// Wire transport specification (`stdio` or `unix_socket`).
    pub transport: FileserverTransportSpec,
    /// Whether outbound network is expected inside the confined sandbox when explicitly granted.
    #[serde(default)]
    pub allow_network: bool,
    /// Declared outbound network domain expectations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub network_domains: Vec<String>,
    /// Named Host Store secrets projected into the confined subprocess environment.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_secrets: Vec<ToolSecretRef>,
    /// Optional Host Store ADC JSON credential projected as an ephemeral `0600` file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_adc: Option<ToolSecretRef>,
    /// Per-RPC and startup timeout bound in seconds (`1..=300`).
    pub timeout_secs: usize,
    /// Maximum aP wire frame size in bytes.
    pub max_message_bytes: usize,
    /// Content-relative normalized JSON descriptor path.
    pub descriptor_path: String,
}

/// Composable UNIX/Plan 9 namespace facets contributed by one unified Quartermaster package.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageFacets {
    /// Read-only manuals projected under `/man/<pkg>/...` (and `/lib/pkg/<pkg>/skills/...`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub manuals: Vec<PackageExport>,
    /// Confined `/bin/<cmd>` CLI commands.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<ToolPackageExport>,
    /// Confined supervised services (`protocol = "ap"` or `protocol = "mcp"`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub services: Vec<ServicePackageExport>,
    /// Thin wire-protocol LLM driver presets backed by the 5 built-in `ProtocolDriver`s.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub llm_drivers: Vec<ProviderPackageExport>,
}

impl PackageFacets {
    /// Returns `true` when this package declares zero facets.
    pub fn is_empty(&self) -> bool {
        self.manuals.is_empty()
            && self.commands.is_empty()
            && self.services.is_empty()
            && self.llm_drivers.is_empty()
    }

    /// Returns `true` when this package exports at least one manual.
    pub fn has_manuals(&self) -> bool {
        !self.manuals.is_empty()
    }

    /// Returns `true` when this package exports at least one `/bin` command.
    pub fn has_commands(&self) -> bool {
        !self.commands.is_empty()
    }

    /// Returns `true` when this package exports at least one `ap` or `mcp` service.
    pub fn has_services(&self) -> bool {
        !self.services.is_empty()
    }

    /// Returns `true` when this package exports at least one native `aP` FileServer service.
    pub fn has_ap_services(&self) -> bool {
        self.services
            .iter()
            .any(|service| service.protocol == ServiceProtocol::Ap)
    }

    /// Returns `true` when this package exports at least one `mcp2fs`-bridged MCP service.
    pub fn has_mcp_services(&self) -> bool {
        self.services
            .iter()
            .any(|service| service.protocol == ServiceProtocol::Mcp)
    }

    /// Returns `true` when this package exports at least one LLM wire-protocol driver preset.
    pub fn has_llm_drivers(&self) -> bool {
        !self.llm_drivers.is_empty()
    }

    /// Returns `true` when this package declares any executable runtime facet (`commands` or `services`).
    pub fn has_runtime_capabilities(&self) -> bool {
        self.has_commands() || self.has_services()
    }

    /// Iterates over all native `aP` FileServer services exported by this package.
    pub fn ap_services(&self) -> impl Iterator<Item = &ServicePackageExport> {
        self.services
            .iter()
            .filter(|service| service.protocol == ServiceProtocol::Ap)
    }

    /// Iterates over all `mcp` services exported by this package.
    pub fn mcp_services(&self) -> impl Iterator<Item = &ServicePackageExport> {
        self.services
            .iter()
            .filter(|service| service.protocol == ServiceProtocol::Mcp)
    }

    /// Returns `true` if any command or service declares `allow_network = true`.
    pub fn allows_network(&self) -> bool {
        self.commands.iter().any(|cmd| cmd.allow_network)
            || self.services.iter().any(|svc| svc.allow_network)
    }

    /// Returns the sorted deduplicated list of declared outbound network domains.
    pub fn network_domains(&self) -> Vec<String> {
        let mut domains = BTreeSet::new();
        for cmd in &self.commands {
            domains.extend(cmd.network_domains.iter().cloned());
        }
        for svc in &self.services {
            domains.extend(svc.network_domains.iter().cloned());
        }
        domains.into_iter().collect()
    }

    /// Returns the sorted deduplicated list of required Host Store credentials.
    pub fn required_secrets_bill(&self) -> Vec<RequiredSecretBill> {
        let mut secrets = BTreeSet::new();
        for cmd in &self.commands {
            for secret in &cmd.required_secrets {
                secrets.insert(RequiredSecretBill {
                    credential_id: secret.credential_id.clone(),
                    env: secret.env.clone(),
                    kind: RequiredSecretKind::Secret,
                });
            }
            if let Some(adc) = cmd.required_adc.as_ref() {
                secrets.insert(RequiredSecretBill {
                    credential_id: adc.credential_id.clone(),
                    env: adc.env.clone(),
                    kind: RequiredSecretKind::Adc,
                });
            }
        }
        for svc in &self.services {
            for secret in &svc.required_secrets {
                secrets.insert(RequiredSecretBill {
                    credential_id: secret.credential_id.clone(),
                    env: secret.env.clone(),
                    kind: RequiredSecretKind::Secret,
                });
            }
            if let Some(adc) = svc.required_adc.as_ref() {
                secrets.insert(RequiredSecretBill {
                    credential_id: adc.credential_id.clone(),
                    env: adc.env.clone(),
                    kind: RequiredSecretKind::Adc,
                });
            }
        }
        secrets.into_iter().collect()
    }

    /// Returns the deterministic facet filter tags for CLI and desktop inspection.
    pub fn facet_tags(&self) -> Vec<String> {
        let mut tags = Vec::new();
        if self.has_manuals() {
            tags.push("manuals".to_string());
        }
        if self.has_commands() {
            tags.push("commands".to_string());
        }
        if self.has_ap_services() {
            tags.push("fileserver".to_string());
        }
        if self.has_mcp_services() {
            tags.push("mcp_bridge".to_string());
        }
        if self.has_llm_drivers() {
            tags.push("llm_driver".to_string());
        }
        tags
    }

    /// Builds the deterministic [`PackageCapabilityBill`] for this package.
    pub fn capability_bill(&self, risk_flags: &[PackageRiskFlag]) -> PackageCapabilityBill {
        PackageCapabilityBill {
            facet_tags: self.facet_tags(),
            mount_paths: self
                .services
                .iter()
                .map(ServicePackageExport::mount_path)
                .collect(),
            command_paths: self
                .commands
                .iter()
                .map(|cmd| format!("/bin/{}", cmd.name))
                .collect(),
            manual_paths: self
                .manuals
                .iter()
                .map(|manual| format!("{}/{}", manual.skill_id, manual.entry_file))
                .collect(),
            allow_network: self.allows_network(),
            network_domains: self.network_domains(),
            unrestricted_network_targets: unrestricted_network_targets_for_facets(self),
            required_secrets: self.required_secrets_bill(),
            requested_access: requested_access_for_facets(self).to_string(),
            risk_flags: risk_flags.to_vec(),
        }
    }
}

pub(super) fn default_provenance_source_kind() -> String {
    "local".to_string()
}

/// Durable catalog entry describing one installed or preinstalled Quartermaster package.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PackageRecord {
    /// Unique canonical package identifier (`1..=64` `[a-z0-9]+(?:-[a-z0-9]+)*`).
    pub id: String,
    /// Deterministic SHA-256 content revision digest.
    pub revision: String,
    /// Ownership tier (`Preinstalled` or `Installed`).
    pub kind: PackageKind,
    /// Lifecycle state (`Installed` or `Retiring`).
    pub state: PackageState,
    /// Materializer version used for this revision.
    pub materializer_version: String,
    /// SHA-256 tree digest of the materialized `content/` directory.
    pub materialized_fingerprint: String,
    /// Composable namespace facets (`manuals`, `commands`, `services`, `llm_drivers`).
    pub facets: PackageFacets,
    /// Explicit non-dismissible risk markers detected during materialization.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub risk_flags: Vec<PackageRiskFlag>,
    /// Active lease count held by running Processes.
    pub reference_count: u64,
    /// UTC creation timestamp.
    pub created_at: chrono::DateTime<chrono::Utc>,
    /// UTC last update timestamp.
    pub updated_at: chrono::DateTime<chrono::Utc>,
    /// Optional semantic package version declared in `alan-package.toml` / `package.toml`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_version: Option<String>,
    /// Optional package description declared in `alan-package.toml` / `package.toml`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Origin label (`"local"`, `"preinstalled"`, `"mcp_json"`, `"tap"`).
    #[serde(default = "default_provenance_source_kind")]
    pub source_kind: String,
    /// Source leaf name recorded at install time (never a Host path).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_name: Option<String>,
    /// Signed remote Tap alias when installed from a Tap (Phase 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tap: Option<String>,
    /// Canonical Tap reference (`<pkg>` or `<tap>/<pkg>`) when installed from a Tap (Phase 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_ref: Option<String>,
    /// Verified artifact origin URL when installed from a Tap (Phase 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    /// Pinned Git commit SHA when installed from a Tap (Phase 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// Verified Ed25519 targets signer key ID (Phase 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer_key_id: Option<String>,
    /// Verified Sigstore/build-provenance attestation digest (Phase 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attestation: Option<String>,
    /// UTC timestamp when this revision was locked in `q.lock` (Phase 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked_at: Option<chrono::DateTime<chrono::Utc>>,
}

impl PackageRecord {
    /// Returns `true` if `flag` is recorded on this package revision.
    pub fn has_risk(&self, flag: PackageRiskFlag) -> bool {
        self.risk_flags.contains(&flag)
    }

    /// Produces a compact 1-line synopsis suitable for `/mnt/catalog` and listings.
    pub fn synopsis(&self) -> String {
        let raw = self
            .description
            .as_deref()
            .or_else(|| {
                self.facets
                    .manuals
                    .first()
                    .and_then(|manual| manual.synopsis.as_deref())
            })
            .or_else(|| {
                self.facets
                    .services
                    .first()
                    .and_then(|svc| svc.description.as_deref())
            })
            .or_else(|| {
                self.facets
                    .commands
                    .first()
                    .map(|cmd| cmd.description.as_str())
            })
            .or_else(|| {
                self.facets
                    .llm_drivers
                    .first()
                    .map(|drv| drv.display_name.as_str())
            })
            .unwrap_or(self.id.as_str());
        normalize_single_line_synopsis(raw, 200)
    }
}

pub(super) fn normalize_single_line_synopsis(raw: &str, max_chars: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    let truncated: String = collapsed
        .chars()
        .take(max_chars.saturating_sub(1))
        .collect();
    format!("{truncated}…")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPackageRecord {
    id: String,
    revision: String,
    kind: PackageKind,
    state: PackageState,
    materializer_version: String,
    materialized_fingerprint: String,
    #[serde(default)]
    facets: Option<PackageFacets>,
    #[serde(default)]
    risk_flags: Vec<PackageRiskFlag>,
    reference_count: u64,
    created_at: chrono::DateTime<chrono::Utc>,
    updated_at: chrono::DateTime<chrono::Utc>,
    #[serde(default)]
    manifest_version: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    source_kind: Option<String>,
    #[serde(default)]
    source_name: Option<String>,
    #[serde(default)]
    tap: Option<String>,
    #[serde(default)]
    package_ref: Option<String>,
    #[serde(default)]
    source_url: Option<String>,
    #[serde(default)]
    commit: Option<String>,
    #[serde(default)]
    signer_key_id: Option<String>,
    #[serde(default)]
    attestation: Option<String>,
    #[serde(default)]
    locked_at: Option<chrono::DateTime<chrono::Utc>>,
    // Legacy v1/v2 on-disk catalog fields migrated deterministically on load.
    #[serde(default)]
    export_kind: Option<String>,
    #[serde(default)]
    exports: Vec<PackageExport>,
    #[serde(default)]
    tool_exports: Vec<ToolPackageExport>,
    #[serde(default)]
    mcp_exports: Vec<McpPackageExport>,
    #[serde(default)]
    provider_export: Option<ProviderPackageExport>,
    #[serde(default)]
    fileserver_export: Option<FileserverPackageExport>,
}

impl<'de> Deserialize<'de> for PackageRecord {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = RawPackageRecord::deserialize(deserializer)?;
        let facets = if let Some(facets) = raw.facets {
            facets
        } else {
            let _ = raw.export_kind;
            let mut services = Vec::new();
            if let Some(fs) = raw.fileserver_export {
                services.push(ServicePackageExport::from_fileserver(fs));
            }
            for mcp in raw.mcp_exports {
                services.push(ServicePackageExport::from_mcp(mcp));
            }
            services.sort_by(|left, right| left.id.cmp(&right.id));
            let llm_drivers = raw.provider_export.into_iter().collect();
            PackageFacets {
                manuals: raw.exports,
                commands: raw.tool_exports,
                services,
                llm_drivers,
            }
        };
        let source_kind = raw.source_kind.unwrap_or_else(|| match raw.kind {
            PackageKind::Preinstalled => "preinstalled".to_string(),
            PackageKind::Installed => "local".to_string(),
        });
        Ok(Self {
            id: raw.id,
            revision: raw.revision,
            kind: raw.kind,
            state: raw.state,
            materializer_version: raw.materializer_version,
            materialized_fingerprint: raw.materialized_fingerprint,
            facets,
            risk_flags: raw.risk_flags,
            reference_count: raw.reference_count,
            created_at: raw.created_at,
            updated_at: raw.updated_at,
            manifest_version: raw.manifest_version,
            description: raw.description,
            source_kind,
            source_name: raw.source_name,
            tap: raw.tap,
            package_ref: raw.package_ref,
            source_url: raw.source_url,
            commit: raw.commit,
            signer_key_id: raw.signer_key_id,
            attestation: raw.attestation,
            locked_at: raw.locked_at,
        })
    }
}

/// Complete serialized Package Service catalog (`catalog.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageCatalog {
    /// Monotonically incremented catalog mutation counter.
    pub generation: u64,
    /// Map of package ID -> durable record.
    pub packages: BTreeMap<String, PackageRecord>,
}

/// Single file captured in a bounded namespace or preinstalled package snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageSnapshotEntry {
    /// Normalized slash-separated relative file path.
    pub path: String,
    /// Exact raw bytes of the file.
    pub bytes: Vec<u8>,
    /// Whether the source file had Unix executable permissions.
    #[serde(default)]
    pub executable: bool,
}

/// Immutable source snapshot submitted to Package Service `Install`, `Stage`, `Upgrade`, or `Sync`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageSnapshot {
    /// Source leaf used only for portable root manual identity derivation.
    pub source_name: String,
    /// Regular files captured within bounded size and count limits.
    pub entries: Vec<PackageSnapshotEntry>,
}

/// Validates a canonical Quartermaster package identifier (`1..=64` `[a-z0-9]+(?:-[a-z0-9]+)*`).
pub fn validate_package_id(value: &str) -> Result<()> {
    ensure!(!value.is_empty() && value.len() <= 64, "invalid package id");
    ensure!(
        value.split('-').all(|part| !part.is_empty()
            && part
                .chars()
                .all(|character| character.is_ascii_lowercase() || character.is_ascii_digit())),
        "invalid package id `{value}`"
    );
    Ok(())
}
