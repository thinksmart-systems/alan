//! Field-level validation helpers for v2 composable manifests and v1 edge importers.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

use alan_agent_engine::runtime::mcp::{
    canonical_mcp_tool_name, validate_http_endpoint_url, validate_safe_http_headers,
    validate_safe_stdio_env,
};
use alan_agent_engine::runtime::tool_packages::{
    TOOL_ARGUMENTS_ARGV, TOOL_ARGUMENTS_JSON_FIRST_ARG, TOOL_RESULT_STDOUT_JSON,
    default_argv_parameters_schema, validate_canonical_tool_name,
    validate_network_domain as validate_shared_network_domain, validate_packaged_tool_timeout,
    validate_tool_parameters_schema, validate_tool_secret_refs,
};
use alan_agent_engine::tools::ToolCapability;
use alan_llm::routing::ProtocolDriver;
use anyhow::{Context, Result, bail, ensure};

use super::manifest::{
    ManualCollectionSpec, RawLlmDriverManifest, RawManualsManifest, RawServiceTransport,
    RawV1FileserverManifest, RawV1FileserverTransport, RawV1McpManifest, RawV1McpTransport,
    RawV2CommandManifest, RawV2ServiceManifest, ValidatedManualEntry,
};
use super::types::{
    ProviderAuthMode, ProviderPackageExport, ServicePackageExport, ServiceProtocol,
    ServiceTransportSpec, ToolPackageExport, validate_package_id,
};

const MIN_FILESERVER_MESSAGE_BYTES: usize = 1024;
const MAX_FILESERVER_MESSAGE_BYTES: usize = alan_ap::MAX_WIRE_FRAME_BYTES;
const MAX_ARGS_COUNT: usize = 64;

const RESERVED_FILESERVER_IDS: &[&str] = &[
    "agent-runtime",
    "connection",
    "packages",
    "host-mounts",
    "local-entry",
    "mcp",
];
const FIRST_PARTY_PROVIDER_IDS: &[&str] = &[
    "openai_responses",
    "chatgpt",
    "google_gemini_generate_content",
    "openrouter",
];

pub(super) fn validate_manuals_spec(
    raw: RawManualsManifest,
    snapshot_files: &BTreeSet<&str>,
) -> Result<ManualCollectionSpec> {
    if raw.paths.is_empty() && raw.entries.is_empty() {
        return Ok(ManualCollectionSpec::AutoDiscover {
            require_non_empty: true,
        });
    }
    let mut paths = Vec::with_capacity(raw.paths.len());
    let mut seen_paths = BTreeSet::new();
    for raw_path in raw.paths {
        let normalized = normalize_relative_snapshot_path(&raw_path, "manuals path")?;
        let exists_as_file = snapshot_files.contains(normalized.as_str());
        let dir_prefix = format!("{normalized}/");
        let exists_as_dir = snapshot_files
            .iter()
            .any(|file| file.starts_with(&dir_prefix));
        ensure!(
            exists_as_file || exists_as_dir,
            "manuals path `{normalized}` does not exist in package snapshot"
        );
        if seen_paths.insert(normalized.clone()) {
            paths.push(normalized);
        }
    }

    let mut entries = Vec::with_capacity(raw.entries.len());
    let mut seen_ids = BTreeSet::new();
    for entry in raw.entries {
        validate_package_id(&entry.id)
            .with_context(|| format!("invalid manual id `{}`", entry.id))?;
        ensure!(
            seen_ids.insert(entry.id.clone()),
            "duplicate manual entry id `{}`",
            entry.id
        );
        let normalized = normalize_relative_snapshot_path(&entry.path, "manual entry path")?;
        ensure!(
            snapshot_files.contains(normalized.as_str()),
            "manual `{}` path `{normalized}` does not exist in package snapshot",
            entry.id
        );
        let synopsis = normalize_optional_text(entry.synopsis, "manual synopsis", 256)?;
        entries.push(ValidatedManualEntry {
            id: entry.id,
            path: normalized,
            synopsis,
        });
    }

    Ok(ManualCollectionSpec::Explicit { paths, entries })
}

pub(super) fn validate_command_exports(
    raw_tools: Vec<RawV2CommandManifest>,
    snapshot_files: &BTreeSet<&str>,
) -> Result<Vec<ToolPackageExport>> {
    let mut seen_names = BTreeSet::new();
    let mut exports = Vec::with_capacity(raw_tools.len());
    for raw in raw_tools {
        validate_canonical_tool_name(&raw.name)?;
        ensure!(
            seen_names.insert(raw.name.clone()),
            "duplicate command export name `{}`",
            raw.name
        );
        let description = raw.description.trim().to_string();
        ensure!(
            !description.is_empty() && description.len() <= 1024,
            "command `{}` description must be 1..=1024 characters",
            raw.name
        );
        let entrypoint = normalize_relative_snapshot_path(&raw.entrypoint, "command entrypoint")?;
        ensure!(
            snapshot_files.contains(entrypoint.as_str()),
            "command `{}` entrypoint `{entrypoint}` does not exist in package snapshot",
            raw.name
        );
        ensure!(
            matches!(
                raw.arguments.as_str(),
                TOOL_ARGUMENTS_JSON_FIRST_ARG | TOOL_ARGUMENTS_ARGV
            ) && raw.result == TOOL_RESULT_STDOUT_JSON,
            "command `{}` has unsupported execution hints (expected json_first_arg|argv / stdout_json)",
            raw.name
        );
        let parameters = match raw.parameters {
            Some(value) => parse_parameters_schema(&value)
                .with_context(|| format!("invalid parameters schema for command `{}`", raw.name))?,
            None if raw.arguments == TOOL_ARGUMENTS_ARGV => default_argv_parameters_schema(),
            None => bail!("command `{}` requires `parameters` schema", raw.name),
        };
        validate_tool_parameters_schema(&parameters)?;
        let timeout_secs = validate_packaged_tool_timeout(raw.timeout_secs)?;
        if raw.allow_network
            && !matches!(
                raw.capability,
                ToolCapability::Network | ToolCapability::Unknown
            )
        {
            bail!(
                "command `{}` cannot enable allow_network with `{:?}` capability",
                raw.name,
                raw.capability
            );
        }
        if !raw.allow_network {
            ensure!(
                raw.network_domains.is_empty(),
                "command `{}` declares network_domains while allow_network is false",
                raw.name
            );
        } else {
            ensure!(
                !raw.network_domains.is_empty(),
                "command `{}` sets allow_network = true with an empty network_domains list",
                raw.name
            );
        }
        let network_domains = normalize_network_domains(raw.network_domains, "command", &raw.name)?;
        validate_tool_secret_refs(&raw.required_secrets, raw.required_adc.as_ref())
            .with_context(|| format!("invalid secret reference for command `{}`", raw.name))?;
        exports.push(ToolPackageExport {
            name: raw.name.clone(),
            description,
            entrypoint: format!("source/{entrypoint}"),
            parameters,
            capability: raw.capability,
            capability_is_argument_dependent: raw.capability_is_argument_dependent,
            timeout_secs,
            allow_network: raw.allow_network,
            network_domains,
            required_secrets: raw.required_secrets,
            required_adc: raw.required_adc,
            arguments: raw.arguments,
            manifest_path: format!("tools/{}/manifest.json", raw.name),
        });
    }
    exports.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(exports)
}

pub(super) fn validate_v2_services(
    raw_services: Vec<RawV2ServiceManifest>,
    snapshot_files: &BTreeSet<&str>,
) -> Result<Vec<ServicePackageExport>> {
    let mut seen_ids = BTreeSet::new();
    let mut exports = Vec::with_capacity(raw_services.len());
    for raw in raw_services {
        ensure!(
            seen_ids.insert((raw.protocol, raw.id.clone())),
            "duplicate {} service id `{}`",
            raw.protocol.as_str(),
            raw.id
        );
        validate_tool_secret_refs(&raw.required_secrets, raw.required_adc.as_ref())
            .with_context(|| format!("invalid secret reference for service `{}`", raw.id))?;
        let service = match raw.protocol {
            ServiceProtocol::Ap => validate_ap_service(raw, snapshot_files)?,
            ServiceProtocol::Mcp => validate_mcp_service(raw, snapshot_files)?,
        };
        exports.push(service);
    }
    exports.sort_by(|left, right| (left.protocol, &left.id).cmp(&(right.protocol, &right.id)));
    Ok(exports)
}

fn validate_ap_service(
    raw: RawV2ServiceManifest,
    snapshot_files: &BTreeSet<&str>,
) -> Result<ServicePackageExport> {
    validate_canonical_identifier(&raw.id, "fileserver service")?;
    ensure!(
        !RESERVED_FILESERVER_IDS.contains(&raw.id.as_str())
            && !crate::runtime::embed_mounts::RESERVED_MNT_ROOTS.contains(&raw.id.as_str()),
        "fileserver service id `{}` collides with a reserved system service",
        raw.id
    );
    let description = normalize_optional_text(raw.description, "service description", 512)?;
    let timeout_secs = validate_packaged_tool_timeout(raw.timeout_secs)?;
    ensure!(
        (MIN_FILESERVER_MESSAGE_BYTES..=MAX_FILESERVER_MESSAGE_BYTES)
            .contains(&raw.max_message_bytes),
        "service `{}` max_message_bytes must be between {MIN_FILESERVER_MESSAGE_BYTES} and {MAX_FILESERVER_MESSAGE_BYTES}",
        raw.id
    );
    let allow_network = raw.allow_network
        || matches!(
            raw.transport,
            RawServiceTransport::Stdio {
                allow_network: true,
                ..
            }
        );
    if !allow_network {
        ensure!(
            raw.network_domains.is_empty(),
            "service `{}` declares network_domains while allow_network is false",
            raw.id
        );
    }
    let network_domains = normalize_network_domains(raw.network_domains, "service", &raw.id)?;

    let declared_entrypoint = raw
        .entrypoint
        .as_deref()
        .map(|path| normalize_relative_snapshot_path(path, "service entrypoint"))
        .transpose()?;

    let (rel_entrypoint, transport) = match raw.transport {
        RawServiceTransport::Stdio {
            command, args, env, ..
        } => {
            let rel_cmd = command
                .as_deref()
                .map(|path| normalize_relative_snapshot_path(path, "service stdio command"))
                .transpose()?;
            let effective = match (declared_entrypoint, rel_cmd) {
                (Some(ep), Some(cmd)) => {
                    ensure!(
                        ep == cmd,
                        "service `{}` entrypoint `{ep}` does not match stdio transport command `{cmd}`",
                        raw.id
                    );
                    ep
                }
                (Some(ep), None) => ep,
                (None, Some(cmd)) => cmd,
                (None, None) => {
                    bail!(
                        "service `{}` must declare `entrypoint` or stdio `transport.command`",
                        raw.id
                    );
                }
            };
            validate_stdio_args_and_env(&raw.id, "service", &args, &env)?;
            let source_path = format!("source/{effective}");
            (
                effective,
                ServiceTransportSpec::Stdio {
                    command: source_path,
                    args,
                    env,
                },
            )
        }
        RawServiceTransport::UnixSocket { socket_name } => {
            let effective = declared_entrypoint.with_context(|| {
                format!(
                    "service `{}` with unix_socket transport must declare `entrypoint`",
                    raw.id
                )
            })?;
            let socket_name = validate_socket_name(&socket_name, &raw.id)?;
            (effective, ServiceTransportSpec::UnixSocket { socket_name })
        }
        RawServiceTransport::StreamableHttp { .. } => {
            bail!(
                "service `{}` with `protocol = \"ap\"` cannot use `streamable_http` transport",
                raw.id
            );
        }
    };

    ensure!(
        snapshot_files.contains(rel_entrypoint.as_str()),
        "service `{}` entrypoint `{rel_entrypoint}` does not exist in package snapshot",
        raw.id
    );

    Ok(ServicePackageExport {
        id: raw.id.clone(),
        protocol: ServiceProtocol::Ap,
        description,
        entrypoint: Some(format!("source/{rel_entrypoint}")),
        transport,
        capability: raw.capability.unwrap_or(ToolCapability::Unknown),
        allow_network,
        network_domains,
        required_secrets: raw.required_secrets,
        required_adc: raw.required_adc,
        timeout_secs,
        max_message_bytes: raw.max_message_bytes,
        descriptor_path: format!("fileservers/{}/server.json", raw.id),
    })
}

fn validate_mcp_service(
    raw: RawV2ServiceManifest,
    snapshot_files: &BTreeSet<&str>,
) -> Result<ServicePackageExport> {
    validate_package_id(&raw.id).with_context(|| format!("invalid MCP server id `{}`", raw.id))?;
    let _ = canonical_mcp_tool_name(&raw.id, "probe")?;
    let timeout_secs = validate_packaged_tool_timeout(raw.timeout_secs)?;
    let description = normalize_optional_text(raw.description, "mcp description", 512)?;

    let declared_entrypoint = raw
        .entrypoint
        .as_deref()
        .map(|path| normalize_relative_snapshot_path(path, "mcp entrypoint"))
        .transpose()?;

    let (entrypoint, transport, capability, allow_network) = match raw.transport {
        RawServiceTransport::Stdio {
            command,
            args,
            env,
            allow_network: transport_net,
        } => {
            let rel_cmd = command
                .as_deref()
                .map(|path| normalize_relative_snapshot_path(path, "mcp stdio command"))
                .transpose()?;
            let effective = match (declared_entrypoint, rel_cmd) {
                (Some(ep), Some(cmd)) => {
                    ensure!(
                        ep == cmd,
                        "mcp service `{}` entrypoint `{ep}` does not match stdio command `{cmd}`",
                        raw.id
                    );
                    ep
                }
                (Some(ep), None) => ep,
                (None, Some(cmd)) => cmd,
                (None, None) => bail!(
                    "mcp service `{}` stdio transport must declare `command` or `entrypoint`",
                    raw.id
                ),
            };
            ensure!(
                snapshot_files.contains(effective.as_str()),
                "mcp server `{}` stdio command `{effective}` does not exist in package snapshot",
                raw.id
            );
            validate_stdio_args_and_env(&raw.id, "mcp server", &args, &env)?;
            let allow_network = raw.allow_network || transport_net;
            let capability = raw.capability.unwrap_or(ToolCapability::Unknown);
            if allow_network
                && !matches!(
                    capability,
                    ToolCapability::Network | ToolCapability::Unknown
                )
            {
                bail!(
                    "mcp server `{}` cannot allow network access with `{capability:?}` capability",
                    raw.id
                );
            }
            let source_path = format!("source/{effective}");
            (
                Some(source_path.clone()),
                ServiceTransportSpec::Stdio {
                    command: source_path,
                    args,
                    env,
                },
                capability,
                allow_network,
            )
        }
        RawServiceTransport::StreamableHttp { url, headers } => {
            ensure!(
                declared_entrypoint.is_none(),
                "streamable_http MCP server `{}` cannot declare an executable entrypoint",
                raw.id
            );
            let _ = validate_http_endpoint_url(&url, "MCP server")?;
            validate_safe_http_headers(&headers, "MCP server")?;
            let capability = raw.capability.unwrap_or(ToolCapability::Network);
            ensure!(
                matches!(
                    capability,
                    ToolCapability::Network | ToolCapability::Unknown
                ),
                "streamable_http MCP server `{}` must declare `network` or `unknown` capability",
                raw.id
            );
            (
                None,
                ServiceTransportSpec::StreamableHttp { url, headers },
                capability,
                true,
            )
        }
        RawServiceTransport::UnixSocket { .. } => {
            bail!(
                "mcp server `{}` cannot use `unix_socket` transport (expected `stdio` or `streamable_http`)",
                raw.id
            );
        }
    };

    if !allow_network {
        ensure!(
            raw.network_domains.is_empty(),
            "mcp server `{}` declares network_domains while allow_network is false",
            raw.id
        );
    }
    let network_domains = normalize_network_domains(raw.network_domains, "mcp server", &raw.id)?;

    Ok(ServicePackageExport {
        id: raw.id.clone(),
        protocol: ServiceProtocol::Mcp,
        description,
        entrypoint,
        transport,
        capability,
        allow_network,
        network_domains,
        required_secrets: raw.required_secrets,
        required_adc: raw.required_adc,
        timeout_secs,
        max_message_bytes: MAX_FILESERVER_MESSAGE_BYTES,
        descriptor_path: format!("mcp/{}/server.json", raw.id),
    })
}

pub(super) fn validate_mcp_service_exports(
    raw_mcps: Vec<RawV1McpManifest>,
    snapshot_files: &BTreeSet<&str>,
) -> Result<Vec<ServicePackageExport>> {
    let converted = raw_mcps
        .into_iter()
        .map(|raw| {
            let (allow_network, transport) = match raw.transport {
                RawV1McpTransport::Stdio {
                    command,
                    args,
                    env,
                    allow_network,
                } => (
                    allow_network,
                    RawServiceTransport::Stdio {
                        command: Some(command),
                        args,
                        env,
                        allow_network,
                    },
                ),
                RawV1McpTransport::StreamableHttp { url, headers } => {
                    (true, RawServiceTransport::StreamableHttp { url, headers })
                }
            };
            RawV2ServiceManifest {
                id: raw.id,
                protocol: ServiceProtocol::Mcp,
                description: raw.description,
                entrypoint: None,
                transport,
                capability: raw.capability,
                allow_network,
                network_domains: Vec::new(),
                required_secrets: Vec::new(),
                required_adc: None,
                timeout_secs: raw.timeout_secs,
                max_message_bytes: MAX_FILESERVER_MESSAGE_BYTES,
            }
        })
        .collect();
    validate_v2_services(converted, snapshot_files)
}

pub(super) fn validate_fileserver_service_export(
    raw: RawV1FileserverManifest,
    snapshot_files: &BTreeSet<&str>,
) -> Result<ServicePackageExport> {
    let transport = match raw.transport {
        RawV1FileserverTransport::Stdio { command, args, env } => RawServiceTransport::Stdio {
            command,
            args,
            env,
            allow_network: raw.allow_network,
        },
        RawV1FileserverTransport::UnixSocket { socket_name } => {
            RawServiceTransport::UnixSocket { socket_name }
        }
    };
    let converted = RawV2ServiceManifest {
        id: raw.id,
        protocol: ServiceProtocol::Ap,
        description: raw.description,
        entrypoint: raw.entrypoint,
        transport,
        capability: None,
        allow_network: raw.allow_network,
        network_domains: raw.network_domains,
        required_secrets: Vec::new(),
        required_adc: None,
        timeout_secs: raw.timeout_secs,
        max_message_bytes: raw.max_message_bytes,
    };
    validate_ap_service(converted, snapshot_files)
}

pub(super) fn validate_llm_driver_exports(
    raw_drivers: Vec<RawLlmDriverManifest>,
    snapshot_files: &BTreeSet<&str>,
    legacy_v1_compat: bool,
) -> Result<Vec<ProviderPackageExport>> {
    let mut seen_ids = BTreeSet::new();
    let mut exports = Vec::with_capacity(raw_drivers.len());
    for raw in raw_drivers {
        validate_canonical_identifier(&raw.provider_id, "llm_driver")?;
        ensure!(
            seen_ids.insert(raw.provider_id.clone()),
            "duplicate llm_driver provider_id `{}`",
            raw.provider_id
        );
        ensure!(
            !FIRST_PARTY_PROVIDER_IDS.contains(&raw.provider_id.as_str()),
            "provider package id `{}` conflicts with a built-in first-party provider",
            raw.provider_id
        );
        let protocol =
            resolve_validated_protocol_driver(&raw.provider_id, &raw.protocol, legacy_v1_compat)?;
        let display_name = raw.display_name.trim().to_string();
        ensure!(
            !display_name.is_empty() && display_name.len() <= 128,
            "provider `{}` display_name must be 1..=128 characters",
            raw.provider_id
        );
        let _ = validate_http_endpoint_url(&raw.default_base_url, "provider base")?;
        validate_safe_http_headers(&raw.default_headers, "provider")?;

        if let Some(adapter_rel) = raw.adapter_descriptor.as_deref() {
            let normalized = normalize_relative_snapshot_path(adapter_rel, "adapter descriptor")?;
            ensure!(
                snapshot_files.contains(normalized.as_str()),
                "provider `{}` adapter_descriptor `{normalized}` does not exist in package snapshot",
                raw.provider_id
            );
        }

        let mut models = Vec::with_capacity(raw.models.len());
        let mut seen_models = BTreeSet::new();
        for model in raw.models {
            let trimmed = model.trim().to_string();
            ensure!(
                !trimmed.is_empty() && trimmed.len() <= 128,
                "provider `{}` model name must be 1..=128 characters",
                raw.provider_id
            );
            if seen_models.insert(trimmed.clone()) {
                models.push(trimmed);
            }
        }
        let default_model =
            normalize_optional_text(raw.default_model, "provider default_model", 128)?
                .or_else(|| models.first().cloned());

        let api_key_header = normalize_optional_text(raw.api_key_header, "api_key_header", 64)?;
        if let Some(header) = api_key_header.as_deref() {
            ensure!(
                !header.contains(['\r', '\n', ':'])
                    && header
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
                "invalid provider api_key_header name `{header}`"
            );
        }

        let auth_mode = raw.auth_mode.unwrap_or_else(|| {
            if api_key_header.is_some() {
                ProviderAuthMode::HeaderApiKey
            } else {
                ProviderAuthMode::BearerApiKey
            }
        });
        match auth_mode {
            ProviderAuthMode::HeaderApiKey => {
                ensure!(
                    api_key_header.is_some(),
                    "provider `{}` with `header_api_key` auth_mode must set `api_key_header`",
                    raw.provider_id
                );
            }
            ProviderAuthMode::BearerApiKey | ProviderAuthMode::None => {
                ensure!(
                    api_key_header.is_none(),
                    "provider `{}` cannot combine `api_key_header` with `{auth_mode:?}` auth_mode",
                    raw.provider_id
                );
            }
        }

        let descriptor_path = if legacy_v1_compat {
            "provider/adapter.json".to_string()
        } else {
            format!("providers/{}/adapter.json", raw.provider_id)
        };
        exports.push(ProviderPackageExport {
            provider_id: raw.provider_id,
            protocol,
            display_name,
            default_base_url: raw.default_base_url,
            default_model,
            models,
            auth_mode,
            api_key_header,
            default_headers: raw.default_headers,
            descriptor_path,
        });
    }
    exports.sort_by(|left, right| left.provider_id.cmp(&right.provider_id));
    Ok(exports)
}

fn resolve_validated_protocol_driver(
    provider_id: &str,
    raw_protocol: &str,
    legacy_v1_compat: bool,
) -> Result<String> {
    let trimmed = raw_protocol.trim();
    if let Some(driver) = ProtocolDriver::from_name(trimmed) {
        return Ok(driver.as_str().to_string());
    }
    if legacy_v1_compat && trimmed.eq_ignore_ascii_case("openai_chat_completions_compatible") {
        return Ok(ProtocolDriver::OpenAiChat.as_str().to_string());
    }
    let supported = ProtocolDriver::ALL
        .iter()
        .map(|d| d.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    bail!(
        "llm_driver `{provider_id}` requests unsupported wire protocol `{trimmed}` (supported built-in ProtocolDrivers: {supported}); ship custom inference or decision backends as an `ap` `[[services]]` FileServer instead"
    )
}

fn validate_stdio_args_and_env(
    id: &str,
    kind_label: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
) -> Result<()> {
    ensure!(
        args.len() <= MAX_ARGS_COUNT,
        "{kind_label} `{id}` has too many stdio args (max {MAX_ARGS_COUNT})"
    );
    ensure!(
        args.iter().all(|arg| !arg.contains('\0')),
        "{kind_label} `{id}` args contain null bytes"
    );
    validate_safe_stdio_env(env)
}

fn validate_socket_name(raw: &str, service_id: &str) -> Result<String> {
    let trimmed = raw.trim();
    ensure!(
        !trimmed.is_empty() && trimmed.len() <= 64,
        "fileserver `{service_id}` socket_name must be 1..=64 characters"
    );
    ensure!(
        trimmed != "."
            && trimmed != ".."
            && !trimmed.contains(['/', '\\', '\0'])
            && trimmed
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_alphanumeric())
            && trimmed
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')),
        "fileserver `{service_id}` socket_name `{trimmed}` must be a single safe filename"
    );
    Ok(trimmed.to_string())
}

fn normalize_network_domains(
    raw_domains: Vec<String>,
    kind_label: &str,
    id: &str,
) -> Result<Vec<String>> {
    let mut unique_domains = BTreeSet::new();
    for domain in raw_domains {
        let normalized = validate_shared_network_domain(&domain).map_err(|_| {
            anyhow::anyhow!("{kind_label} `{id}` declares invalid network domain `{domain}`")
        })?;
        unique_domains.insert(normalized);
    }
    Ok(unique_domains.into_iter().collect())
}

fn validate_canonical_identifier(id: &str, label: &str) -> Result<()> {
    ensure!(
        !id.is_empty() && id.len() <= 64,
        "{label} id `{id}` must be 1..=64 characters"
    );
    let mut bytes = id.bytes();
    let Some(first) = bytes.next() else {
        bail!("{label} id must not be empty");
    };
    ensure!(
        first.is_ascii_lowercase() || first.is_ascii_digit(),
        "{label} id `{id}` must start with ASCII lowercase letter or digit"
    );
    ensure!(
        bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-')),
        "{label} id `{id}` contains unsupported characters"
    );
    Ok(())
}

fn parse_parameters_schema(value: &toml::Value) -> Result<serde_json::Value> {
    match value {
        toml::Value::String(raw) => serde_json::from_str::<serde_json::Value>(raw)
            .context("parameters JSON string is not valid JSON"),
        toml::Value::Table(_) => {
            serde_json::to_value(value).context("failed converting parameters table to JSON")
        }
        _ => bail!("command `parameters` must be a TOML table or JSON schema string"),
    }
}

pub(super) fn normalize_relative_snapshot_path(raw: &str, label: &str) -> Result<String> {
    let trimmed = raw.trim();
    ensure!(!trimmed.is_empty(), "{label} must not be empty");
    let path = Path::new(trimmed);
    ensure!(!path.is_absolute(), "{label} `{trimmed}` must be relative");
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(seg) => {
                let text = seg
                    .to_str()
                    .with_context(|| format!("{label} path is not UTF-8"))?;
                parts.push(text.to_string());
            }
            Component::CurDir => {}
            _ => bail!("{label} `{trimmed}` contains invalid path traversal"),
        }
    }
    ensure!(!parts.is_empty(), "{label} must name a file or directory");
    Ok(parts.join("/"))
}

pub(super) fn normalize_optional_text(
    value: Option<String>,
    label: &str,
    max_len: usize,
) -> Result<Option<String>> {
    let Some(value) = value else {
        return Ok(None);
    };
    let trimmed = value.trim().to_string();
    ensure!(!trimmed.is_empty(), "{label} must not be blank");
    ensure!(
        trimmed.len() <= max_len,
        "{label} exceeds maximum length ({max_len} chars)"
    );
    Ok(Some(trimmed))
}
