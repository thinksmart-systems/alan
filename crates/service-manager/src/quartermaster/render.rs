//! Output formatting for Quartermaster `/bin/q`.

use std::collections::BTreeSet;

use crate::{PackageCatalog, PackageCommandResult, ServiceProtocol};

use super::QError;

/// Formats a Package Service mutation result for stdout.
pub(super) fn render_mutation(result: PackageCommandResult) -> Result<Vec<u8>, QError> {
    if !result.success {
        return Err(QError::Operation(format!(
            "{} failed: {}",
            result.action, result.message
        )));
    }
    if result.action == "upgrade_held"
        && let Some(review) = result.staged_review.as_ref()
    {
        return Ok(format!(
            "{} (package={} staged_id={}; run `alan q approve {}` or `alan q reject {}`)\n",
            result.message, review.package_id, review.staged_id, review.staged_id, review.staged_id
        )
        .into_bytes());
    }
    let package = result.package;
    let detail = package
        .as_ref()
        .map(|package| format!(" {} {}", package.id, package.revision))
        .unwrap_or_default();
    Ok(format!("{}{}\n", result.message, detail).into_bytes())
}

/// Formats a Package Service catalog query result for stdout.
pub(super) fn render_catalog(result: PackageCommandResult) -> Result<Vec<u8>, QError> {
    if !result.success {
        return Err(QError::Operation(format!(
            "{} failed: {}",
            result.action, result.message
        )));
    }
    let catalog: PackageCatalog = result
        .catalog
        .ok_or_else(|| QError::Operation("catalog result has no catalog".to_string()))?;
    if catalog.packages.is_empty() {
        return Ok(b"no packages installed\n".to_vec());
    }
    let mut output = String::new();
    for record in catalog.packages.values() {
        let kind = record.kind.as_str();
        let state = record.state.as_str();
        let facets = record.facets.facet_tags().join(",");
        let mut parts = Vec::new();
        if !record.facets.manuals.is_empty() {
            let manuals = record
                .facets
                .manuals
                .iter()
                .map(|export| export.skill_id.as_str())
                .collect::<Vec<_>>()
                .join(",");
            parts.push(format!("manuals={manuals}"));
        }
        if !record.facets.commands.is_empty() {
            let commands = record
                .facets
                .commands
                .iter()
                .map(|export| export.name.as_str())
                .collect::<Vec<_>>()
                .join(",");
            parts.push(format!("commands={commands}"));
        }
        if !record.facets.services.is_empty() {
            let services = record
                .facets
                .services
                .iter()
                .map(|svc| match svc.protocol {
                    ServiceProtocol::Ap => format!("{}(ap)", svc.id),
                    ServiceProtocol::Mcp => format!("{}(mcp)", svc.id),
                })
                .collect::<Vec<_>>()
                .join(",");
            parts.push(format!("services={services}"));
        }
        if !record.facets.llm_drivers.is_empty() {
            let drivers = record
                .facets
                .llm_drivers
                .iter()
                .map(|drv| format!("{}({})", drv.provider_id, drv.protocol))
                .collect::<Vec<_>>()
                .join(",");
            parts.push(format!("llm_drivers={drivers}"));
        }
        let issues = record
            .facets
            .manuals
            .iter()
            .flat_map(|export| export.dependencies.iter())
            .map(|dependency| dependency.identity_key())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>()
            .join(",");
        let facets_label = if facets.is_empty() { "none" } else { &facets };
        output.push_str(&format!(
            "{} {} {} {} facets={} refs={}",
            record.id, record.revision, kind, state, facets_label, record.reference_count
        ));
        if !parts.is_empty() {
            output.push(' ');
            output.push_str(&parts.join(" "));
        }
        if !record.risk_flags.is_empty() {
            let risks = record
                .risk_flags
                .iter()
                .map(|flag| flag.as_str())
                .collect::<Vec<_>>()
                .join(",");
            output.push_str(&format!(" risk={risks}"));
        }
        if !issues.is_empty() {
            output.push_str(&format!(" unavailable={issues}"));
        }
        output.push('\n');
    }
    Ok(output.into_bytes())
}

/// Returns `/bin/q` CLI usage text.
pub(super) fn usage() -> &'static str {
    "usage: q install [--name <package-id>] <namespace-path>\n       q list\n       q upgrade <package-id> <namespace-path>\n       q uninstall <package-id>\n       q sync [[--name <package-id>] <namespace-path>]\n"
}
