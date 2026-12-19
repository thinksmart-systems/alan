//! `alan memory gc` — deterministic, zero-LLM TTL hygiene for Memory Store transient files.

use std::path::Path;

use alan_agent_engine::{
    MemoryHygienePolicy, MemoryHygieneReport, list_existing_memory_domains,
    resolve_domain_store_dir, run_memory_store_hygiene,
};
use anyhow::Result;
use chrono::Utc;
use clap::Args;
use serde::{Deserialize, Serialize};

use super::{ensure_domain_dir_is_real, parse_single_domain};

/// Arguments for `alan memory gc`.
#[derive(Debug, Args)]
pub struct MemoryGcArgs {
    /// Target Memory Domain (`default`, `personal`, `continuity`, `app:<id>`, `project:<slug>`, or `all`).
    #[arg(long, value_name = "DOMAIN")]
    pub domain: Option<String>,
    /// Preview reclaimable files and bytes without deleting anything.
    #[arg(long, default_value_t = false)]
    pub dry_run: bool,
    /// Emit structured JSON instead of plain text.
    #[arg(long, default_value_t = false)]
    pub json: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DomainGcEntry {
    domain: String,
    #[serde(flatten)]
    report: MemoryHygieneReport,
}

pub(super) fn run_gc(stores_root: &Path, args: MemoryGcArgs) -> Result<String> {
    let domains = match args.domain.as_deref().map(str::trim) {
        Some(raw) if raw.eq_ignore_ascii_case("all") => list_existing_memory_domains(stores_root)?,
        other => vec![parse_single_domain(other)?],
    };

    let now = Utc::now();
    let policy = MemoryHygienePolicy::default();
    let mut entries = Vec::with_capacity(domains.len());

    for domain in domains {
        let domain_dir = resolve_domain_store_dir(stores_root, &domain)?;
        if domain_dir.exists() {
            ensure_domain_dir_is_real(&domain_dir)?;
        }
        let report = run_memory_store_hygiene(&domain_dir, policy, now, args.dry_run)?;
        entries.push(DomainGcEntry {
            domain: domain.label(),
            report,
        });
    }

    if args.json {
        return Ok(format!("{}\n", serde_json::to_string_pretty(&entries)?));
    }

    let verb = if args.dry_run {
        "would reclaim"
    } else {
        "reclaimed"
    };
    let mut out = String::new();
    for entry in &entries {
        let r = &entry.report;
        out.push_str(&format!(
            "memory gc [{}]: {verb} {} file(s) ({} B) [working={} inbox={} episodic={} daily={} project_summaries={} empty_dirs={}]\n",
            entry.domain,
            r.total_files_removed(),
            r.bytes_reclaimed,
            r.working_removed,
            r.inbox_removed,
            r.episodic_removed,
            r.daily_removed,
            r.project_summaries_removed,
            r.empty_dirs_removed,
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn cli_gc_dry_run_and_live_reclaim_stale_working_files() {
        let tmp = TempDir::new().unwrap();
        let stores_root = tmp.path();
        let default_dir = stores_root.join("default");
        fs::create_dir_all(default_dir.join("working")).unwrap();

        let stale = default_dir.join("working/process-old.md");
        fs::write(&stale, "old scratchpad").unwrap();
        let old_time = std::time::SystemTime::now() - std::time::Duration::from_secs(5 * 86_400);
        fs::File::options()
            .write(true)
            .open(&stale)
            .unwrap()
            .set_modified(old_time)
            .unwrap();

        let dry = run_gc(
            stores_root,
            MemoryGcArgs {
                domain: None,
                dry_run: true,
                json: false,
            },
        )
        .unwrap();
        assert!(dry.contains("would reclaim 1 file(s)"));
        assert!(stale.exists());

        let live = run_gc(
            stores_root,
            MemoryGcArgs {
                domain: Some("all".to_string()),
                dry_run: false,
                json: true,
            },
        )
        .unwrap();
        let parsed: Vec<DomainGcEntry> = serde_json::from_str(&live).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].report.working_removed, 1);
        assert!(!stale.exists());
    }
}
