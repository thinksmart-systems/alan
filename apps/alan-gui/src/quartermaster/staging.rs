//! Local directory staging snapshots and Capability Bill preview helpers for Quartermaster.

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::ap_client::{canonical_package_id, is_unpinned_runner};
use super::types::{CapabilityBillDto, SecretRequirementDto, StagePreviewItem};

/// Bounded file snapshot entry written to `/mnt/package/ctl` for `stage` / `install` / `upgrade`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageSnapshotEntry {
    pub path: String,
    pub bytes: Vec<u8>,
    #[serde(default)]
    pub executable: bool,
}

/// Immutable source snapshot submitted over `/mnt/package/ctl`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageSnapshot {
    pub source_name: String,
    pub entries: Vec<PackageSnapshotEntry>,
}

const MAX_SNAPSHOT_FILES: usize = 512;
const MAX_SNAPSHOT_TOTAL_BYTES: usize = 8 * 1024 * 1024;
const MAX_SNAPSHOT_SINGLE_BYTES: usize = 2 * 1024 * 1024;

/// Capture a bounded, symlink-free [`PackageSnapshot`] from a local directory for `stage` / `install`.
pub fn snapshot_local_dir(dir: &Path) -> Result<PackageSnapshot> {
    let canonical = std::fs::canonicalize(dir)
        .with_context(|| format!("inspect package directory `{}`", dir.display()))?;
    ensure!(
        canonical.is_dir(),
        "`{}` must be a directory",
        canonical.display()
    );
    let source_name = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("package")
        .to_string();
    let mut entries = Vec::new();
    let mut total_bytes = 0usize;
    collect_dir_entries(&canonical, &canonical, &mut entries, &mut total_bytes)?;
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    ensure!(!entries.is_empty(), "package directory contains no files");
    Ok(PackageSnapshot {
        source_name,
        entries,
    })
}

fn collect_dir_entries(
    root: &Path,
    cur: &Path,
    out: &mut Vec<PackageSnapshotEntry>,
    total_bytes: &mut usize,
) -> Result<()> {
    for entry in std::fs::read_dir(cur).with_context(|| format!("read {}", cur.display()))? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(
            name_str.as_ref(),
            ".git" | "target" | "node_modules" | ".DS_Store"
        ) {
            continue;
        }
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_dir_entries(root, &path, out, total_bytes)?;
        } else if meta.is_file() {
            ensure!(
                out.len() < MAX_SNAPSHOT_FILES,
                "package exceeds {MAX_SNAPSHOT_FILES}-file staging limit"
            );
            let size = meta.len() as usize;
            ensure!(
                size <= MAX_SNAPSHOT_SINGLE_BYTES,
                "file `{}` exceeds {MAX_SNAPSHOT_SINGLE_BYTES}-byte limit",
                path.display()
            );
            *total_bytes = total_bytes.saturating_add(size);
            ensure!(
                *total_bytes <= MAX_SNAPSHOT_TOTAL_BYTES,
                "package exceeds {MAX_SNAPSHOT_TOTAL_BYTES}-byte staging limit"
            );
            let rel = path
                .strip_prefix(root)
                .context("compute relative package path")?
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            let bytes = std::fs::read(&path)?;
            #[cfg(unix)]
            let executable = {
                use std::os::unix::fs::PermissionsExt;
                meta.permissions().mode() & 0o111 != 0
            };
            #[cfg(not(unix))]
            let executable = false;
            out.push(PackageSnapshotEntry {
                path: rel,
                bytes,
                executable,
            });
        }
    }
    Ok(())
}

/// Pure static preview of an `mcp.json` snippet showing normalized packages, facets,
/// and `unpinned_runner` warnings before staging or committing over `/mnt/package/ctl`.
pub fn preview_mcp_json_local(raw_json: &str) -> Result<Vec<StagePreviewItem>> {
    let root: Value = serde_json::from_str(raw_json.trim()).context("parse mcp.json")?;
    let servers = root
        .get("mcpServers")
        .and_then(Value::as_object)
        .ok_or_else(|| anyhow::anyhow!("mcp.json must contain a top-level `mcpServers` object"))?;
    ensure!(
        !servers.is_empty(),
        "`mcpServers` contains no server entries"
    );
    let mut seen = BTreeSet::new();
    let mut items = Vec::with_capacity(servers.len());
    for (raw_name, spec) in servers {
        let id = canonical_package_id(raw_name)?;
        ensure!(
            seen.insert(id.clone()),
            "duplicate canonical MCP server id `{id}` from `{raw_name}`"
        );
        let obj = spec
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("MCP server `{raw_name}` must be a JSON object"))?;
        let mut risk_flags = Vec::new();
        let mut allow_network = false;
        let mut network_domains = Vec::new();
        if let Some(url) = obj.get("url").and_then(Value::as_str) {
            ensure!(!url.trim().is_empty(), "`{raw_name}` url cannot be empty");
            allow_network = true;
            if let Some(host) = extract_url_host(url) {
                network_domains.push(host);
            }
        } else if let Some(command) = obj.get("command").and_then(Value::as_str) {
            ensure!(
                !command.trim().is_empty(),
                "`{raw_name}` command cannot be empty"
            );
            ensure!(
                !command.contains('\0'),
                "`{raw_name}` command contains NUL bytes"
            );
            if is_unpinned_runner(command) {
                risk_flags.push("unpinned_runner".to_string());
                allow_network = true;
            }
        } else {
            bail!("MCP server `{raw_name}` must specify either `command` or `url`");
        }
        let mut required_secrets = Vec::new();
        if let Some(env_obj) = obj.get("env").and_then(Value::as_object) {
            for key in env_obj.keys() {
                let upper = key.to_ascii_uppercase();
                if ["KEY", "TOKEN", "SECRET", "PASSWORD", "CREDENTIAL", "AUTH"]
                    .iter()
                    .any(|kw| upper.contains(kw))
                {
                    let cred_id =
                        canonical_package_id(&format!("{id}-{key}")).unwrap_or_else(|_| id.clone());
                    required_secrets.push(SecretRequirementDto {
                        credential_id: cred_id,
                        env: key.clone(),
                        kind: "secret".to_string(),
                    });
                }
            }
        }
        items.push(StagePreviewItem {
            package_id: id.clone(),
            description: Some(format!("MCP server imported from {raw_name} (via mcp2fs)")),
            facet_tags: vec!["mcp_bridge".to_string()],
            mount_paths: vec![format!("/mnt/mcp/{id}")],
            command_paths: Vec::new(),
            manual_paths: Vec::new(),
            allow_network,
            network_domains,
            required_secrets,
            risk_flags,
        });
    }
    Ok(items)
}

fn extract_url_host(url: &str) -> Option<String> {
    let after_scheme = url
        .trim()
        .strip_prefix("https://")
        .or_else(|| url.trim().strip_prefix("http://"))?;
    let authority = after_scheme.split('/').next()?;
    let host_port = authority.rsplit('@').next()?;
    let host = host_port.split(':').next()?.trim();
    (!host.is_empty()).then(|| host.to_string())
}

/// Parse a staged package payload returned in `/mnt/package/result[request_id]` (`PackageManifestDoc`
/// or `PackageRecord` shape) into a uniform [`StagePreviewItem`].
pub fn parse_staged_preview_value(val: &Value) -> Option<StagePreviewItem> {
    let package_id = val.get("id").and_then(Value::as_str)?.to_string();
    let description = val
        .get("description")
        .and_then(Value::as_str)
        .map(str::to_string);
    if let Some(bill_val) = val.get("capability_bill")
        && let Ok(bill) = serde_json::from_value::<CapabilityBillDto>(bill_val.clone())
    {
        return Some(StagePreviewItem {
            package_id,
            description,
            facet_tags: bill.facet_tags,
            mount_paths: bill.mount_paths,
            command_paths: bill.command_paths,
            manual_paths: bill.manual_paths,
            allow_network: bill.allow_network,
            network_domains: bill.network_domains,
            required_secrets: bill.required_secrets,
            risk_flags: bill.risk_flags,
        });
    }
    let mut facet_tags = Vec::new();
    let mut mount_paths = Vec::new();
    let mut command_paths = Vec::new();
    let mut manual_paths = Vec::new();
    let mut allow_network = false;
    let mut network_domains = Vec::new();
    let mut required_secrets = Vec::new();
    if let Some(facets) = val.get("facets").and_then(Value::as_object) {
        if let Some(manuals) = facets.get("manuals").and_then(Value::as_array)
            && !manuals.is_empty()
        {
            facet_tags.push("manuals".into());
            for m in manuals {
                if let Some(skill_id) = m.get("skill_id").and_then(Value::as_str) {
                    let entry = m
                        .get("entry_file")
                        .and_then(Value::as_str)
                        .unwrap_or("SKILL.md");
                    manual_paths.push(format!("{skill_id}/{entry}"));
                }
            }
        }
        if let Some(cmds) = facets.get("commands").and_then(Value::as_array)
            && !cmds.is_empty()
        {
            facet_tags.push("commands".into());
            for c in cmds {
                if let Some(name) = c.get("name").and_then(Value::as_str) {
                    command_paths.push(format!("/bin/{name}"));
                }
                if c.get("allow_network").and_then(Value::as_bool) == Some(true) {
                    allow_network = true;
                }
                collect_str_array(c.get("network_domains"), &mut network_domains);
                collect_secret_refs(c.get("required_secrets"), "secret", &mut required_secrets);
                if let Some(adc) = c.get("required_adc") {
                    collect_single_secret_ref(adc, "adc", &mut required_secrets);
                }
            }
        }
        if let Some(svcs) = facets.get("services").and_then(Value::as_array) {
            for s in svcs {
                let proto = s.get("protocol").and_then(Value::as_str).unwrap_or("ap");
                let tag = if proto == "mcp" {
                    "mcp_bridge"
                } else {
                    "fileserver"
                };
                if !facet_tags.iter().any(|t| t == tag) {
                    facet_tags.push(tag.into());
                }
                if let Some(id) = s.get("id").and_then(Value::as_str) {
                    mount_paths.push(if proto == "mcp" {
                        format!("/mnt/mcp/{id}")
                    } else {
                        format!("/mnt/{id}")
                    });
                }
                if s.get("allow_network").and_then(Value::as_bool) == Some(true) {
                    allow_network = true;
                }
                collect_str_array(s.get("network_domains"), &mut network_domains);
                collect_secret_refs(s.get("required_secrets"), "secret", &mut required_secrets);
                if let Some(adc) = s.get("required_adc") {
                    collect_single_secret_ref(adc, "adc", &mut required_secrets);
                }
            }
        }
        if let Some(drivers) = facets.get("llm_drivers").and_then(Value::as_array)
            && !drivers.is_empty()
        {
            facet_tags.push("llm_driver".into());
        }
    }
    let mut risk_flags = Vec::new();
    collect_str_array(val.get("risk_flags"), &mut risk_flags);
    Some(StagePreviewItem {
        package_id,
        description,
        facet_tags,
        mount_paths,
        command_paths,
        manual_paths,
        allow_network,
        network_domains,
        required_secrets,
        risk_flags,
    })
}

fn collect_str_array(val: Option<&Value>, out: &mut Vec<String>) {
    if let Some(arr) = val.and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str()
                && !out.iter().any(|existing| existing == s)
            {
                out.push(s.to_string());
            }
        }
    }
}

fn collect_secret_refs(val: Option<&Value>, kind: &str, out: &mut Vec<SecretRequirementDto>) {
    if let Some(arr) = val.and_then(Value::as_array) {
        for item in arr {
            collect_single_secret_ref(item, kind, out);
        }
    }
}

fn collect_single_secret_ref(val: &Value, kind: &str, out: &mut Vec<SecretRequirementDto>) {
    let Some(obj) = val.as_object() else {
        return;
    };
    let Some(cred_id) = obj.get("credential_id").and_then(Value::as_str) else {
        return;
    };
    if out.iter().any(|s| s.credential_id == cred_id) {
        return;
    }
    let env = obj
        .get("env")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    out.push(SecretRequirementDto {
        credential_id: cred_id.to_string(),
        env,
        kind: kind.to_string(),
    });
}

pub(super) fn resolve_dir_package_id(dir: &Path, explicit: Option<&str>) -> Result<String> {
    if let Some(name) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return canonical_package_id(name);
    }
    let leaf = dir
        .file_name()
        .and_then(|n| n.to_str())
        .context("directory has no UTF-8 name; provide an explicit package name")?;
    canonical_package_id(leaf)
}
