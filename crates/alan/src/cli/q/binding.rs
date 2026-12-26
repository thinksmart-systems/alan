//! Unified Quartermaster binding formatting, text/JSON rendering, and inspection views.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use alan_service_manager::{
    FileserverGrantDir, FileserverMountAccess, PackageKind, PackageManifestDoc, PackageProvenance,
    PackageRecord, PackageService, PackageState, PackageStatusDoc, RequiredSecretKind,
    RootBindingMode, RootPackageBinding, ServiceProtocol, ServiceTransportSpec,
    validate_fileserver_grant_dir,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use crate::cli::encode_cli_json;

pub(super) fn parse_grant_dir_arg(raw: &str) -> Result<FileserverGrantDir> {
    let trimmed = raw.trim();
    ensure!(!trimmed.is_empty(), "`--grant-dir` path must not be empty");
    let (raw_path, access) = if let Some(path) = trimmed
        .strip_suffix(":ro")
        .or_else(|| trimmed.strip_suffix(":read-only"))
        .or_else(|| trimmed.strip_suffix(":read_only"))
    {
        (path, FileserverMountAccess::ReadOnly)
    } else if let Some(path) = trimmed
        .strip_suffix(":rw")
        .or_else(|| trimmed.strip_suffix(":read-write"))
        .or_else(|| trimmed.strip_suffix(":read_write"))
    {
        (path, FileserverMountAccess::ReadWrite)
    } else {
        (trimmed, FileserverMountAccess::ReadOnly)
    };
    let expanded = expand_leading_tilde(raw_path.trim())?;
    let canonical = validate_fileserver_grant_dir(&expanded)
        .with_context(|| format!("invalid `--grant-dir` `{raw}`"))?;
    Ok(FileserverGrantDir {
        path: canonical,
        access,
    })
}

fn expand_leading_tilde(raw: &str) -> Result<PathBuf> {
    ensure!(!raw.is_empty(), "`--grant-dir` path must not be empty");
    if raw == "~" {
        return dirs::home_dir().context("cannot expand `~` without home directory");
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        let home = dirs::home_dir().context("cannot expand `~/` without home directory")?;
        return Ok(home.join(rest));
    }
    Ok(PathBuf::from(raw))
}

pub(super) fn comma_manual_ids(record: &PackageRecord) -> String {
    record
        .facets
        .manuals
        .iter()
        .map(|export| export.skill_id.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn emit_inactive_runtime_hint(
    note: &mut String,
    package_id: &str,
    record: &PackageRecord,
) {
    use std::fmt::Write;
    if !record.facets.has_runtime_capabilities() {
        return;
    }
    let hint = if record.facets.has_services() && record.facets.allows_network() {
        format!("alan q enable {package_id} --access read-write --allow-network")
    } else if record.facets.allows_network() {
        format!("alan q enable {package_id} --allow-network")
    } else {
        format!("alan q enable {package_id}")
    };
    let _ = writeln!(note, "runtime: inactive (enable with `{hint}`)");
}

pub(super) fn format_root_binding_label(binding: Option<&RootPackageBinding>) -> String {
    match binding {
        None => "catalog".to_string(),
        Some(b) => match b.mode {
            RootBindingMode::Catalog => "catalog".to_string(),
            RootBindingMode::Manuals => "manuals".to_string(),
            RootBindingMode::Active => {
                let access = match b.access {
                    FileserverMountAccess::ReadOnly => "ro",
                    FileserverMountAccess::ReadWrite => "rw",
                };
                if b.allow_network {
                    format!("active({access},net)")
                } else {
                    format!("active({access})")
                }
            }
        },
    }
}

pub(super) fn effective_root_binding_label(
    record: &PackageRecord,
    binding: Option<&RootPackageBinding>,
) -> String {
    if let Some(binding) = binding {
        return format_root_binding_label(Some(binding));
    }
    if record.kind == PackageKind::Preinstalled && !record.facets.has_runtime_capabilities() {
        "preinstalled".to_string()
    } else {
        "catalog".to_string()
    }
}

pub(super) fn render_packages_json(service: &Arc<PackageService>) -> Result<String> {
    let catalog = service.catalog()?;
    let bindings: BTreeMap<String, RootPackageBinding> = service
        .list_root_bindings()?
        .into_iter()
        .map(|b| (b.package_id.clone(), b))
        .collect();
    let entries: Vec<Value> = catalog
        .packages
        .values()
        .map(|record| {
            let binding = bindings.get(&record.id);
            let root_binding = effective_root_binding_label(record, binding);
            let manuals: Vec<&str> = record
                .facets
                .manuals
                .iter()
                .map(|m| m.skill_id.as_str())
                .collect();
            let commands: Vec<&str> = record
                .facets
                .commands
                .iter()
                .map(|c| c.name.as_str())
                .collect();
            let services: Vec<Value> = record
                .facets
                .services
                .iter()
                .map(|s| {
                    json!({
                        "id": s.id,
                        "protocol": s.protocol.as_str(),
                        "mount_path": s.mount_path(),
                    })
                })
                .collect();
            let llm_drivers: Vec<&str> = record
                .facets
                .llm_drivers
                .iter()
                .map(|d| d.provider_id.as_str())
                .collect();
            let risk_flags: Vec<&str> = record.risk_flags.iter().map(|f| f.as_str()).collect();
            json!({
                "id": record.id,
                "revision": record.revision,
                "ownership": record.kind.as_str(),
                "state": record.state.as_str(),
                "facets": record.facets.facet_tags(),
                "reference_count": record.reference_count,
                "manuals": manuals,
                "commands": commands,
                "services": services,
                "llm_drivers": llm_drivers,
                "risk_flags": risk_flags,
                "summary": record.synopsis(),
                "root_binding": root_binding,
                "binding": binding,
            })
        })
        .collect();
    Ok(format!("{}\n", encode_cli_json(&entries)?))
}

pub(super) fn render_package_inspection_json(
    record: &PackageRecord,
    binding: Option<&RootPackageBinding>,
    manifest: &PackageManifestDoc,
    provenance: &PackageProvenance,
    status: &PackageStatusDoc,
) -> Result<String> {
    let root_binding = effective_root_binding_label(record, binding);
    let payload = json!({
        "package": record,
        "manifest": manifest,
        "provenance": provenance,
        "status": status,
        "root_binding": root_binding,
        "binding": binding,
    });
    Ok(format!("{}\n", encode_cli_json(&payload)?))
}

pub(super) fn render_package_inspection(
    record: &PackageRecord,
    binding: Option<&RootPackageBinding>,
    status: &PackageStatusDoc,
) -> String {
    use std::fmt::Write;

    let mut out = String::new();
    let kind = match record.kind {
        PackageKind::Preinstalled => "preinstalled",
        PackageKind::Installed => "installed",
    };
    let state = match record.state {
        PackageState::Installed => "installed",
        PackageState::Retiring => "retiring",
    };
    let facets = record.facets.facet_tags();
    let facets_label = if facets.is_empty() {
        "none".to_string()
    } else {
        facets.join(", ")
    };

    let _ = writeln!(out, "package: {}", record.id);
    let _ = writeln!(out, "revision: {}", record.revision);
    let _ = writeln!(out, "ownership: {kind}");
    let _ = writeln!(out, "state: {state}");
    let _ = writeln!(out, "facets: {facets_label}");
    let root_binding = match binding {
        Some(b) => b.mode.as_str(),
        None if record.kind == PackageKind::Preinstalled
            && !record.facets.has_runtime_capabilities() =>
        {
            "preinstalled"
        }
        None => "catalog",
    };
    let _ = writeln!(out, "root_binding: {root_binding}");
    if let Some(b) = binding.filter(|b| b.mode == RootBindingMode::Active) {
        let _ = writeln!(out, "root_access: {}", b.access.as_str());
        let _ = writeln!(out, "root_allow_network: {}", b.allow_network);
        if b.allow_local_unix_sockets {
            let _ = writeln!(
                out,
                "root_allow_local_unix_sockets: {}",
                b.allow_local_unix_sockets
            );
        }
        if !b.grant_dirs.is_empty() {
            let formatted = b
                .grant_dirs
                .iter()
                .map(|g| format!("{}:{}", g.path.display(), g.access.as_short_str()))
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(out, "root_grant_dirs: {formatted}");
        }
    }
    let _ = writeln!(out, "refs: {}", record.reference_count);
    if let Some(version) = record.manifest_version.as_deref() {
        let _ = writeln!(out, "version: {version}");
    }
    if let Some(tap) = record.tap.as_deref() {
        let _ = writeln!(out, "tap: {tap}");
    }
    if let Some(package_ref) = record.package_ref.as_deref() {
        let _ = writeln!(out, "package_ref: {package_ref}");
    }
    let _ = writeln!(out, "tree_sha256: {}", record.materialized_fingerprint);
    if status.upgrade_held {
        let held_id = status.pending_upgrade_id.as_deref().unwrap_or("unknown");
        let _ = writeln!(out, "upgrade_held: true (pending_upgrade_id={held_id})");
    }
    if let Some(description) = record.description.as_deref() {
        let _ = writeln!(out, "description: {description}");
    }
    if !record.risk_flags.is_empty() {
        let risks = record
            .risk_flags
            .iter()
            .map(|flag| flag.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(out, "risk_flags: {risks}");
    }

    if !record.facets.manuals.is_empty() {
        let _ = writeln!(out, "manuals: {}", comma_manual_ids(record));
    }
    if !record.facets.commands.is_empty() {
        let commands = record
            .facets
            .commands
            .iter()
            .map(|cmd| cmd.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(out, "commands: {commands}");
    }
    for svc in &record.facets.services {
        let _ = writeln!(out, "service_id: {}", svc.id);
        let _ = writeln!(out, "protocol: {}", svc.protocol.as_str());
        if svc.protocol == ServiceProtocol::Ap {
            let _ = writeln!(out, "srv_handle: /srv/{}", svc.id);
        }
        let _ = writeln!(out, "mount_path: {}", svc.mount_path());
        if let Some(entrypoint) = svc.entrypoint.as_deref() {
            let _ = writeln!(out, "entrypoint: {entrypoint}");
        }
        match &svc.transport {
            ServiceTransportSpec::Stdio { command, args, .. } => {
                let _ = writeln!(out, "transport: stdio (command={command}, args={args:?})");
            }
            ServiceTransportSpec::UnixSocket { socket_name } => {
                let _ = writeln!(out, "transport: unix_socket (socket={socket_name})");
            }
            ServiceTransportSpec::StreamableHttp { url, .. } => {
                let _ = writeln!(out, "transport: streamable_http (url={url})");
            }
        }
        let _ = writeln!(out, "allow_network: {}", svc.allow_network);
        if !svc.network_domains.is_empty() {
            let _ = writeln!(out, "network_domains: {}", svc.network_domains.join(", "));
        }
        let _ = writeln!(out, "timeout_secs: {}", svc.timeout_secs);
        if svc.protocol == ServiceProtocol::Ap {
            let _ = writeln!(out, "max_message_bytes: {}", svc.max_message_bytes);
        }
    }
    if !record.facets.llm_drivers.is_empty() {
        let drivers = record
            .facets
            .llm_drivers
            .iter()
            .map(|drv| format!("{} ({})", drv.provider_id, drv.protocol))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(out, "llm_drivers: {drivers}");
    }
    if !status.secrets.is_empty() {
        let secrets = status
            .secrets
            .iter()
            .map(|item| {
                let kind = match item.kind {
                    RequiredSecretKind::Secret => "secret",
                    RequiredSecretKind::Adc => "adc",
                };
                format!(
                    "{} (env={}, kind={kind}, present={})",
                    item.credential_id, item.env, item.present
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(out, "secrets: {secrets}");
    }

    out
}
