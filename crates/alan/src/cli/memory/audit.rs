//! Explicit, read-only inspection of an existing domain. No implicit project lookup.

use std::fmt::Write;
use std::path::Path;

use alan_agent_engine::MemoryDomain;
use alan_agent_engine::runtime::memory_dream::audit::audit_memory_sources;
use anyhow::{Result, ensure};
use clap::Args;

/// Arguments for `alan memory audit`.
#[derive(Debug, Args)]
pub struct MemoryAuditArgs {
    /// One explicit Memory Domain, for example `project:<key>`.
    #[arg(long, value_name = "DOMAIN")]
    domain: String,
    /// Skip this many findings, ordered by file and then citation position.
    #[arg(long, default_value_t = 0)]
    offset: usize,
    /// Maximum findings to show (1–500). Counts cover the full domain.
    #[arg(long, default_value_t = 100)]
    limit: usize,
    /// Emit compact JSON.
    #[arg(long)]
    json: bool,
}

pub(super) fn run_audit(stores: &Path, rollouts: &Path, args: MemoryAuditArgs) -> Result<String> {
    ensure!(
        (1..=500).contains(&args.limit),
        "expected --limit between 1 and 500"
    );
    let domain = MemoryDomain::parse(&args.domain)?;
    let report = audit_memory_sources(stores, &domain, rollouts, args.offset, args.limit)?;
    if args.json {
        return Ok(format!("{}\n", serde_json::to_string(&report)?));
    }
    if !report.store_exists {
        return Ok(format!("No existing Memory Store for {}.\n", report.domain));
    }
    let mut output = format!(
        "{} — {} findings (read-only)\n",
        report.domain, report.total
    );
    for (label, counts) in [
        ("Citations", &report.citations),
        ("Dream history", &report.dream_history),
    ] {
        writeln!(
            output,
            "{label}   same_store={}  foreign_store={}  unknown={}",
            counts.same_store, counts.foreign_store, counts.unknown
        )?;
    }
    for entry in &report.findings {
        let index = entry
            .source_index
            .map(|n| format!("#{n}"))
            .unwrap_or_default();
        writeln!(
            output,
            "{}{}  {}  {}",
            entry.relative_path, index, entry.classification, entry.reason
        )?;
    }
    let next = args.offset.saturating_add(report.findings.len());
    if next < report.total {
        writeln!(output, "Continue with --offset {next}")?;
    }
    Ok(output)
}
