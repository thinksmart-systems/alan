//! CLI subcommands for inspecting, applying, and dismissing behavioral
//! reflection proposals (`alan memory reflect list|show|apply|dismiss`).

use std::path::{Path, PathBuf};

use alan_agent_engine::{
    AppliedReflectionOutcome, DreamReflectionProposal, apply_reflection_proposal,
    dismiss_reflection_proposal, load_reflection_proposal, load_reflection_proposals,
    resolve_domain_store_dir,
};
use anyhow::{Context, Result};
use clap::{Args, Subcommand};
use serde::{Deserialize, Serialize};

use super::parse_single_domain;
use super::revisions::ensure_domain_dir_is_real;

/// Top-level arguments for `alan memory reflect`.
#[derive(Debug, Args)]
pub struct MemoryReflectArgs {
    /// Reflection proposal subcommand to run.
    #[command(subcommand)]
    pub action: MemoryReflectAction,
}

/// Supported `alan memory reflect` subcommands.
#[derive(Debug, Subcommand)]
pub enum MemoryReflectAction {
    /// List pending reflection proposals in a Memory Domain.
    List {
        /// Target Memory Domain (defaults to `default`).
        #[arg(long, value_name = "DOMAIN")]
        domain: Option<String>,
        /// Emit structured JSON instead of plain text.
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Show details, cited rollouts, eval delta, and proposed diff for one reflection proposal.
    Show {
        /// Reflection proposal identifier (e.g. `refl-0123456789ab`).
        #[arg(value_name = "ID")]
        id: String,
        /// Target Memory Domain (defaults to `default`).
        #[arg(long, value_name = "DOMAIN")]
        domain: Option<String>,
        /// Emit structured JSON instead of plain text.
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Explicitly apply a `user_preference`, `skill_patch`, or `skill_draft` proposal.
    Apply {
        /// Reflection proposal identifier (e.g. `refl-0123456789ab`).
        #[arg(value_name = "ID")]
        id: String,
        /// Explicit skills root directory for `skill_patch` / `skill_draft` targets.
        #[arg(long, value_name = "PATH")]
        skills_dir: Option<PathBuf>,
        /// Target Memory Domain (defaults to `default`).
        #[arg(long, value_name = "DOMAIN")]
        domain: Option<String>,
        /// Emit structured JSON instead of plain text.
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Dismiss and remove a pending reflection proposal without applying it.
    Dismiss {
        /// Reflection proposal identifier (e.g. `refl-0123456789ab`).
        #[arg(value_name = "ID")]
        id: String,
        /// Target Memory Domain (defaults to `default`).
        #[arg(long, value_name = "DOMAIN")]
        domain: Option<String>,
        /// Emit structured JSON instead of plain text.
        #[arg(long, default_value_t = false)]
        json: bool,
    },
}

/// Structured view returned by `alan memory reflect list --json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryReflectListReport {
    pub domain: String,
    pub proposals: Vec<DreamReflectionProposal>,
}

/// Structured view returned by `alan memory reflect show --json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryReflectShowReport {
    pub domain: String,
    pub proposal: DreamReflectionProposal,
}

/// Structured view returned by `alan memory reflect apply --json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryReflectApplyReport {
    pub domain: String,
    pub outcome: AppliedReflectionOutcome,
}

/// Structured view returned by `alan memory reflect dismiss --json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryReflectDismissReport {
    pub domain: String,
    pub proposal_id: String,
    pub dismissed: bool,
}

/// Dispatch `alan memory reflect <list|show|apply|dismiss>` against `stores_root`.
pub(super) fn run_reflect(stores_root: &Path, args: MemoryReflectArgs) -> Result<String> {
    match args.action {
        MemoryReflectAction::List { domain, json } => {
            run_reflect_list(stores_root, domain.as_deref(), json)
        }
        MemoryReflectAction::Show { id, domain, json } => {
            run_reflect_show(stores_root, domain.as_deref(), &id, json)
        }
        MemoryReflectAction::Apply {
            id,
            skills_dir,
            domain,
            json,
        } => run_reflect_apply(
            stores_root,
            domain.as_deref(),
            &id,
            skills_dir.as_deref(),
            json,
        ),
        MemoryReflectAction::Dismiss { id, domain, json } => {
            run_reflect_dismiss(stores_root, domain.as_deref(), &id, json)
        }
    }
}

fn run_reflect_list(stores_root: &Path, domain_arg: Option<&str>, json: bool) -> Result<String> {
    let domain = parse_single_domain(domain_arg)?;
    let domain_dir = resolve_domain_store_dir(stores_root, &domain)?;
    let proposals = if domain_dir.exists() {
        ensure_domain_dir_is_real(&domain_dir)?;
        load_reflection_proposals(&domain_dir)?
    } else {
        Vec::new()
    };

    let report = MemoryReflectListReport {
        domain: domain.label(),
        proposals,
    };
    if json {
        return Ok(format!("{}\n", serde_json::to_string_pretty(&report)?));
    }
    if report.proposals.is_empty() {
        return Ok(format!(
            "No pending reflection proposals in domain `{}`.\n",
            report.domain
        ));
    }
    let mut out = String::new();
    for proposal in &report.proposals {
        let dim_note = proposal
            .dimension
            .map(|d| format!(" [{d}]"))
            .unwrap_or_default();
        let scripts_note = if proposal.companion_scripts.is_empty() {
            String::new()
        } else {
            format!(" (+{} script(s))", proposal.companion_scripts.len())
        };
        let eval_note = proposal
            .eval_delta_summary
            .as_deref()
            .map(|s| format!(" [{s}]"))
            .unwrap_or_default();
        out.push_str(&format!(
            "[{}] {} ({:?} -> {}, {} rollouts){}{}{}: {}\n",
            report.domain,
            proposal.id,
            proposal.target_kind,
            proposal.target_path,
            proposal.evidence_rollouts.len(),
            dim_note,
            scripts_note,
            eval_note,
            proposal.summary
        ));
    }
    Ok(out)
}

fn run_reflect_show(
    stores_root: &Path,
    domain_arg: Option<&str>,
    id: &str,
    json: bool,
) -> Result<String> {
    let domain = parse_single_domain(domain_arg)?;
    let domain_dir = resolve_domain_store_dir(stores_root, &domain)?;
    ensure_domain_dir_is_real(&domain_dir)?;
    let proposal = load_reflection_proposal(&domain_dir, id)?.with_context(|| {
        format!(
            "reflection proposal `{id}` not found in domain `{}`",
            domain.label()
        )
    })?;

    let report = MemoryReflectShowReport {
        domain: domain.label(),
        proposal,
    };
    if json {
        return Ok(format!("{}\n", serde_json::to_string_pretty(&report)?));
    }

    let p = &report.proposal;
    let mut out = format!(
        "domain: {}\nid: {}\nkind: {:?}\ntarget: {}\npattern: {}\ncreated_at: {}\nevidence_rollouts: {}\n",
        report.domain,
        p.id,
        p.target_kind,
        p.target_path,
        p.pattern_key,
        p.created_at,
        p.evidence_rollouts.join(", ")
    );
    if let Some(dim) = p.dimension {
        out.push_str(&format!("dimension: {dim}\n"));
    }
    if let Some(exp) = &p.experience {
        if !exp.cue.is_empty() {
            out.push_str(&format!("experience.cue: {}\n", exp.cue));
        }
        if !exp.lesson.is_empty() {
            out.push_str(&format!("experience.lesson: {}\n", exp.lesson));
        }
        if !exp.evidence.is_empty() {
            out.push_str(&format!("experience.evidence: {}\n", exp.evidence));
        }
    }
    if let Some(eval) = &p.eval_delta_summary {
        out.push_str(&format!("eval_delta: {eval}\n"));
    }
    out.push_str(&format!("summary: {}\n", p.summary));
    if let Some(diff) = &p.unified_diff {
        out.push_str("---\n");
        out.push_str(diff);
        if !diff.ends_with('\n') {
            out.push('\n');
        }
    }
    for script in &p.companion_scripts {
        out.push_str(&format!(
            "--- companion script: {} ---\n",
            script.relative_path
        ));
        out.push_str(&format!("+++ {}\n", script.relative_path));
        for line in script.content.lines() {
            out.push('+');
            out.push_str(line);
            out.push('\n');
        }
    }
    Ok(out)
}

fn run_reflect_apply(
    stores_root: &Path,
    domain_arg: Option<&str>,
    id: &str,
    skills_dir: Option<&Path>,
    json: bool,
) -> Result<String> {
    let domain = parse_single_domain(domain_arg)?;
    let domain_dir = resolve_domain_store_dir(stores_root, &domain)?;
    ensure_domain_dir_is_real(&domain_dir)?;
    let outcome = apply_reflection_proposal(&domain_dir, skills_dir, id)?;

    let report = MemoryReflectApplyReport {
        domain: domain.label(),
        outcome,
    };
    if json {
        return Ok(format!("{}\n", serde_json::to_string_pretty(&report)?));
    }

    let snap_note = report
        .outcome
        .snapshot_path
        .as_ref()
        .map(|p| format!(" (snapshot: {})", p.display()))
        .unwrap_or_default();
    let scripts_note = if report.outcome.companion_scripts.is_empty() {
        String::new()
    } else {
        format!(
            " (+{} companion script(s))",
            report.outcome.companion_scripts.len()
        )
    };
    Ok(format!(
        "applied [{}] {} -> {}{}{}\n",
        report.domain,
        report.outcome.proposal_id,
        report.outcome.target_path.display(),
        scripts_note,
        snap_note
    ))
}

fn run_reflect_dismiss(
    stores_root: &Path,
    domain_arg: Option<&str>,
    id: &str,
    json: bool,
) -> Result<String> {
    let domain = parse_single_domain(domain_arg)?;
    let domain_dir = resolve_domain_store_dir(stores_root, &domain)?;
    ensure_domain_dir_is_real(&domain_dir)?;
    let dismissed = dismiss_reflection_proposal(&domain_dir, id)?;

    let report = MemoryReflectDismissReport {
        domain: domain.label(),
        proposal_id: id.to_string(),
        dismissed,
    };
    if json {
        return Ok(format!("{}\n", serde_json::to_string_pretty(&report)?));
    }
    if dismissed {
        Ok(format!(
            "dismissed reflection [{}] {}\n",
            report.domain, report.proposal_id
        ))
    } else {
        Ok(format!(
            "reflection proposal `{}` not found in domain `{}`\n",
            report.proposal_id, report.domain
        ))
    }
}
