//! Quartermaster projection modes and JSON rendering for `alan q list` / `inspect`.
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use alan_service_manager::{
    FileserverGrantDir, PackageExportKind, PackageKind, PackageRecord, PackageService,
    PackageState, validate_fileserver_grant_dir,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use super::{FileserverMountAccess, RootBindingMode, RootPackageBinding};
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

pub(super) fn comma_skill_ids(record: &PackageRecord) -> String {
    record
        .exports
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
    if record.export_kind == PackageExportKind::Skill {
        return;
    }
    let hint = if record
        .fileserver_export
        .as_ref()
        .is_some_and(|fs| fs.allow_network)
    {
        format!("alan q enable {package_id} --access read-write --allow-network")
    } else if record.export_kind == PackageExportKind::Tool
        && record.tool_exports.iter().any(|tool| tool.allow_network)
    {
        format!("alan q enable {package_id} --allow-network")
    } else {
        format!("alan q enable {package_id}")
    };
    let _ = writeln!(note, "runtime: inactive (enable with `{hint}`)");
}

pub(super) fn format_root_binding_label(binding: Option<&RootPackageBinding>) -> String {
    match binding {
        None => "catalog".to_string(),
        Some(b) if b.mode == RootBindingMode::Mcp2fsCalls => "mcp2fs(calls)".into(),
        Some(b) if b.mode == RootBindingMode::Mcp2fs => "mcp2fs".into(),
        Some(b) if b.mode == RootBindingMode::SkillsOnly => "skills".to_string(),
        Some(b) => match b.fileserver.as_ref() {
            Some(fs) => {
                let access = match fs.access {
                    FileserverMountAccess::ReadOnly => "ro",
                    FileserverMountAccess::ReadWrite => "rw",
                };
                if fs.allow_network {
                    format!("active({access},net)")
                } else {
                    format!("active({access})")
                }
            }
            None => "active".to_string(),
        },
    }
}

fn package_ownership_str(kind: PackageKind) -> &'static str {
    match kind {
        PackageKind::Preinstalled => "preinstalled",
        PackageKind::Installed => "installed",
    }
}

fn package_state_str(state: PackageState) -> &'static str {
    match state {
        PackageState::Installed => "installed",
        PackageState::Retiring => "retiring",
    }
}

fn package_summary(record: &PackageRecord) -> String {
    if let Some(desc) = record
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return desc.to_string();
    }
    let mut parts = Vec::new();
    if !record.exports.is_empty() {
        let key = if record.export_kind == PackageExportKind::Skill {
            "skills"
        } else {
            "companion_skills"
        };
        let ids: Vec<&str> = record.exports.iter().map(|e| e.skill_id.as_str()).collect();
        parts.push(format!("{key}={}", ids.join(",")));
    }
    if !record.mcp_exports.is_empty() {
        let ids: Vec<&str> = record
            .mcp_exports
            .iter()
            .map(|m| m.server_id.as_str())
            .collect();
        parts.push(format!("mcps={}", ids.join(",")));
    }
    if !record.tool_exports.is_empty() {
        let ids: Vec<&str> = record
            .tool_exports
            .iter()
            .map(|t| t.name.as_str())
            .collect();
        parts.push(format!("tools={}", ids.join(",")));
    }
    if let Some(fs) = &record.fileserver_export {
        parts.push(format!("fileserver={}", fs.service_id));
    }
    parts.join(" ")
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
            let root_binding = match record.kind {
                PackageKind::Preinstalled => "preinstalled".to_string(),
                PackageKind::Installed => format_root_binding_label(bindings.get(&record.id)),
            };
            let mut skills: Vec<String> =
                record.exports.iter().map(|e| e.skill_id.clone()).collect();
            if skills.is_empty() && record.export_kind == PackageExportKind::Skill {
                skills.push(record.id.clone());
            }
            json!({
                "id": record.id,
                "revision": record.revision,
                "ownership": package_ownership_str(record.kind),
                "state": package_state_str(record.state),
                "export_kind": record.export_kind.as_str(),
                "reference_count": record.reference_count,
                "skills": skills,
                "mcps": record.mcp_exports.iter().map(|m| m.server_id.as_str()).collect::<Vec<_>>(),
                "tools": record.tool_exports.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
                "provider": record.provider_export.as_ref().map(|p| p.provider_id.as_str()),
                "fileserver": record.fileserver_export.as_ref().map(|f| f.service_id.as_str()),
                "summary": package_summary(record),
                "root_binding": root_binding,
            })
        })
        .collect();
    Ok(format!("{}\n", encode_cli_json(&entries)?))
}

pub(super) fn render_package_inspection_json(
    record: &PackageRecord,
    binding: Option<&RootPackageBinding>,
) -> Result<String> {
    let root_binding = match record.kind {
        PackageKind::Preinstalled => "preinstalled".to_string(),
        PackageKind::Installed => format_root_binding_label(binding),
    };
    let payload = json!({
        "package": record,
        "root_binding": root_binding,
        "binding": binding,
    });
    Ok(format!("{}\n", encode_cli_json(&payload)?))
}

#[cfg(test)]
mod tests {
    use super::super::{QAction, QArgs};
    use super::*;
    use alan_service_manager::PackageService;
    use clap::Parser;

    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        q: QArgs,
    }

    #[tokio::test]
    async fn file_projection_is_opt_in_and_specific_to_mcp() {
        let args = ["q", "enable", "example", "--mcp2fs"];
        for option in [
            "--skills-only",
            "--allow-network",
            "--access=ro",
            "--grant-dir=/tmp",
            "--allow-local-unix-sockets",
        ] {
            assert!(Cli::try_parse_from(args.into_iter().chain([option])).is_err());
        }
        assert!(Cli::try_parse_from(["q", "enable", "example", "--allow-calls"]).is_err());
        assert!(matches!(
            Cli::try_parse_from(args.into_iter().chain(["--allow-calls"]))
                .unwrap()
                .q
                .action,
            QAction::Enable {
                mcp2fs: true,
                allow_calls: true,
                ..
            }
        ));
        let action = Cli::try_parse_from(args).unwrap().q.action;
        assert!(matches!(action, QAction::Enable { mcp2fs: true, .. }));
        let packages = PackageService::ephemeral().unwrap();
        let src = tempfile::tempdir().unwrap();
        std::fs::write(
            src.path().join("alan-package.toml"),
            r#"kind = "mcp"
description = "Test file projection"
[[mcps]]
id = "demo"
[mcps.transport]
type = "streamable_http"
url = "http://127.0.0.1:1/mcp"
"#,
        )
        .unwrap();
        super::super::run_with_service(
            &packages,
            QArgs {
                action: QAction::Install {
                    name: Some("example".into()),
                    catalog_only: true,
                    path: src.path().into(),
                },
            },
        )
        .await
        .unwrap();
        assert!(packages.root_binding("example").unwrap().is_none());
        super::super::run_with_service(&packages, QArgs { action })
            .await
            .unwrap();
        let binding = packages.root_binding("example").unwrap().unwrap();
        assert_eq!(binding.mode, RootBindingMode::Mcp2fs);
        assert_eq!(format_root_binding_label(Some(&binding)), "mcp2fs");

        let list_json = super::super::run_with_service(
            &packages,
            QArgs {
                action: QAction::List { json: true },
            },
        )
        .await
        .unwrap();
        let parsed: Vec<Value> = serde_json::from_str(&list_json).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0]["id"], "example");
        assert_eq!(parsed[0]["export_kind"], "mcp");
        assert_eq!(parsed[0]["root_binding"], "mcp2fs");
        assert_eq!(parsed[0]["mcps"], json!(["demo"]));

        let inspect_json = super::super::run_with_service(
            &packages,
            QArgs {
                action: QAction::Inspect {
                    package_id: "example".into(),
                    json: true,
                },
            },
        )
        .await
        .unwrap();
        let inspected: Value = serde_json::from_str(&inspect_json).unwrap();
        assert_eq!(inspected["package"]["id"], "example");
        assert_eq!(inspected["root_binding"], "mcp2fs");
    }
}
