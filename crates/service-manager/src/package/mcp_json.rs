//! Pure edge importer normalizing Claude/Cursor `mcp.json` (`{"mcpServers": {...}}`)
//! into unified v2 Quartermaster packages (`[[services]]` with `protocol = "mcp"`).

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

use super::risk::apply_pin_to_runner_args;
use super::types::{PackageSnapshot, PackageSnapshotEntry, validate_package_id};

/// Canonicalizes an arbitrary `mcpServers` key into a valid Quartermaster package/service ID.
pub fn canonical_mcp_id(raw: &str) -> Result<String> {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !out.is_empty() && !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    ensure!(
        !out.is_empty() && out.len() <= 64,
        "cannot derive canonical package id from `{raw}`"
    );
    validate_package_id(&out)?;
    Ok(out)
}

#[derive(Debug, Clone)]
pub(super) struct ParsedMcpJsonEntry {
    pub(super) server_id: String,
    pub(super) raw_name: String,
    pub(super) transport: ParsedMcpJsonTransport,
}

#[derive(Debug, Clone)]
pub(super) enum ParsedMcpJsonTransport {
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    },
    StreamableHttp {
        url: String,
        headers: BTreeMap<String, String>,
    },
}

/// Parses a raw `mcp.json` document into validated normalized server entries.
pub(super) fn parse_mcp_json_entries(raw_json: &str) -> Result<Vec<ParsedMcpJsonEntry>> {
    let root: Value = serde_json::from_str(raw_json.trim()).context("parse mcp.json")?;
    let servers = root
        .get("mcpServers")
        .and_then(Value::as_object)
        .context("mcp.json must contain a top-level `mcpServers` object")?;
    ensure!(
        !servers.is_empty(),
        "`mcpServers` contains no server entries"
    );

    let mut seen_ids = BTreeSet::new();
    let mut entries = Vec::with_capacity(servers.len());
    for (raw_name, spec) in servers {
        let server_id = canonical_mcp_id(raw_name)?;
        ensure!(
            seen_ids.insert(server_id.clone()),
            "duplicate canonical MCP server id `{server_id}` from `{raw_name}`"
        );
        let obj = spec
            .as_object()
            .with_context(|| format!("MCP server `{raw_name}` must be a JSON object"))?;

        let transport = if let Some(url) = obj.get("url").and_then(Value::as_str) {
            ensure!(!url.trim().is_empty(), "`{raw_name}` url cannot be empty");
            let headers = string_map(obj.get("headers"), "headers", raw_name)?;
            ParsedMcpJsonTransport::StreamableHttp {
                url: url.trim().to_string(),
                headers,
            }
        } else if let Some(command) = obj.get("command").and_then(Value::as_str) {
            let trimmed = command.trim();
            ensure!(!trimmed.is_empty(), "`{raw_name}` command cannot be empty");
            ensure!(
                !trimmed.contains('\0'),
                "`{raw_name}` command contains NUL bytes"
            );
            let args = match obj.get("args") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(arr)) => arr
                    .iter()
                    .map(|val| {
                        val.as_str()
                            .map(str::to_string)
                            .with_context(|| format!("`{raw_name}` args entries must be strings"))
                    })
                    .collect::<Result<Vec<_>>>()?,
                Some(_) => bail!("`{raw_name}` args must be an array of strings"),
            };
            let env = string_map(obj.get("env"), "env", raw_name)?;
            ParsedMcpJsonTransport::Stdio {
                command: trimmed.to_string(),
                args,
                env,
            }
        } else {
            bail!("MCP server `{raw_name}` must specify either `command` or `url`");
        };

        entries.push(ParsedMcpJsonEntry {
            server_id,
            raw_name: raw_name.clone(),
            transport,
        });
    }
    entries.sort_by(|left, right| left.server_id.cmp(&right.server_id));
    Ok(entries)
}

/// Converts a raw `mcp.json` document into one or more canonical v2 [`PackageSnapshot`]s.
///
/// - When `combined_package_id` is `Some(id)`, bundles all `mcpServers` into a single package.
/// - When `combined_package_id` is `None`, emits one package per server key using its canonical ID.
pub fn snapshots_from_mcp_json(
    raw_json: &str,
    allow_stdio_network: bool,
    combined_package_id: Option<&str>,
) -> Result<Vec<(String, PackageSnapshot)>> {
    snapshots_from_mcp_json_with_pins(
        raw_json,
        allow_stdio_network,
        combined_package_id,
        &BTreeMap::new(),
    )
}

/// Converts a raw `mcp.json` document into one or more canonical v2 [`PackageSnapshot`]s,
/// applying optional stage-time version pins (`package_spec -> exact_version`) to floating
/// external runner arguments while preserving non-dismissible `unpinned_runner` risk flagging.
pub fn snapshots_from_mcp_json_with_pins(
    raw_json: &str,
    allow_stdio_network: bool,
    combined_package_id: Option<&str>,
    pin_versions: &BTreeMap<String, String>,
) -> Result<Vec<(String, PackageSnapshot)>> {
    let mut entries = parse_mcp_json_entries(raw_json)?;
    if !pin_versions.is_empty() {
        for entry in &mut entries {
            if let ParsedMcpJsonTransport::Stdio { command, args, .. } = &mut entry.transport {
                *args = apply_pin_to_runner_args(command, args, pin_versions);
            }
        }
    }
    if let Some(pkg_id) = combined_package_id {
        validate_package_id(pkg_id)?;
        let snapshot = build_v2_snapshot_for_entries(pkg_id, &entries, allow_stdio_network)?;
        return Ok(vec![(pkg_id.to_string(), snapshot)]);
    }

    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let pkg_id = entry.server_id.clone();
        let snapshot = build_v2_snapshot_for_entries(&pkg_id, &[entry], allow_stdio_network)?;
        out.push((pkg_id, snapshot));
    }
    Ok(out)
}

/// Builds a v2 `alan-package.toml` + launcher script snapshot entries for `entries`.
fn build_v2_snapshot_for_entries(
    package_id: &str,
    entries: &[ParsedMcpJsonEntry],
    allow_stdio_network: bool,
) -> Result<PackageSnapshot> {
    let mut toml = String::new();
    toml.push_str("schema_version = 2\n");
    let description = if entries.len() == 1 {
        format!("MCP server imported from {}", entries[0].raw_name)
    } else {
        format!("MCP servers imported from mcp.json ({})", entries.len())
    };
    toml.push_str(&format!("description = {}\n\n", toml_quote(&description)));

    let mut snapshot_entries = Vec::new();
    for entry in entries {
        toml.push_str("[[services]]\n");
        toml.push_str(&format!("id = {}\n", toml_quote(&entry.server_id)));
        toml.push_str("protocol = \"mcp\"\n");
        toml.push_str(&format!(
            "description = {}\n",
            toml_quote(&format!("MCP server imported from {}", entry.raw_name))
        ));
        match &entry.transport {
            ParsedMcpJsonTransport::StreamableHttp { url, headers } => {
                toml.push_str("allow_network = true\n");
                toml.push_str("\n[services.transport]\n");
                toml.push_str("type = \"streamable_http\"\n");
                toml.push_str(&format!("url = {}\n", toml_quote(url)));
                if !headers.is_empty() {
                    toml.push_str("\n[services.transport.headers]\n");
                    for (k, v) in headers {
                        toml.push_str(&format!("{} = {}\n", toml_quote(k), toml_quote(v)));
                    }
                }
                toml.push('\n');
            }
            ParsedMcpJsonTransport::Stdio { command, args, env } => {
                let script_rel = format!("bin/{}-run.sh", entry.server_id);
                if allow_stdio_network {
                    toml.push_str("allow_network = true\n");
                }
                toml.push_str("\n[services.transport]\n");
                toml.push_str("type = \"stdio\"\n");
                toml.push_str(&format!("command = {}\n", toml_quote(&script_rel)));
                let rendered_args = args
                    .iter()
                    .map(|a| toml_quote(a))
                    .collect::<Vec<_>>()
                    .join(", ");
                toml.push_str(&format!("args = [{rendered_args}]\n"));
                if !env.is_empty() {
                    toml.push_str("\n[services.transport.env]\n");
                    for (k, v) in env {
                        toml.push_str(&format!("{} = {}\n", toml_quote(k), toml_quote(v)));
                    }
                }
                toml.push('\n');

                let launcher = format!(
                    "#!/usr/bin/env sh\nexec {} \"$@\"\n",
                    sh_single_quote(command)
                );
                snapshot_entries.push(PackageSnapshotEntry {
                    path: script_rel,
                    bytes: launcher.into_bytes(),
                    executable: true,
                });
            }
        }
    }

    snapshot_entries.push(PackageSnapshotEntry {
        path: "alan-package.toml".to_string(),
        bytes: toml.into_bytes(),
        executable: false,
    });
    PackageSnapshot::from_entries(package_id, snapshot_entries)
}

/// Generates a POSIX launcher wrapper script for an external stdio command inside `mcp.json`.
pub(super) fn posix_exec_wrapper(command: &str) -> Vec<u8> {
    format!(
        "#!/usr/bin/env sh\nexec {} \"$@\"\n",
        sh_single_quote(command)
    )
    .into_bytes()
}

fn string_map(
    value: Option<&Value>,
    field: &str,
    server: &str,
) -> Result<BTreeMap<String, String>> {
    match value {
        None | Some(Value::Null) => Ok(BTreeMap::new()),
        Some(Value::Object(map)) => {
            let mut out = BTreeMap::new();
            for (k, v) in map {
                let val = v
                    .as_str()
                    .with_context(|| format!("`{server}` {field}.{k} must be a string"))?;
                out.insert(k.clone(), val.to_string());
            }
            Ok(out)
        }
        Some(_) => bail!("`{server}` {field} must be a JSON object"),
    }
}

fn toml_quote(raw: &str) -> String {
    serde_json::to_string(raw).unwrap_or_else(|_| "\"\"".to_string())
}

fn sh_single_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "'\"'\"'"))
}
