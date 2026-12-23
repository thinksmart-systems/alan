//! Proposal-only cross-rollout behavioral reflection for offline Memory Dreaming.
//!
//! - **Phase 1 (Read-Only Detection)**: extracts and aggregates recurring workflow
//!   friction across distinct finished rollouts, scrubs secrets, validates safe
//!   relative target paths, and persists inert JSON proposals under
//!   `<memory_dir>/proposals/reflections/` without ever mutating `SKILL.md`,
//!   `USER.md`, or built-in runtime prompts.
//! - **Phase 2 (Explicit Apply / Dismiss / Revert)**: loads, inspects, dismisses,
//!   and explicitly applies `UserPreference` (`<memory_dir>/USER.md`) or
//!   `SkillPatch`/`SkillDraft` (`<skills_root>/<rel>/SKILL.md`) proposals with
//!   strict allowed-root confinement, symlink/traversal rejection, and pre-image
//!   snapshots for atomic revert, while strictly refusing `SystemDiagnostic`.
//! - **Phase 3 (Eval-Gated Filtering)**: verifies cited `Failure` decision points
//!   and healthy control frames from `rollout::decision_point_eval` before
//!   promoting proposals to `PendingMorningBrief`, stamping `eval_delta_summary`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail, ensure};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use crate::evidence::redact_secret_tokens;
use crate::rollout::decision_point_eval::{
    DecisionPoint, DecisionPointKind, extract_decision_points,
};
use crate::rollout::{RolloutItem, RolloutRecorder};

pub use super::reflection_scripts::{
    AppliedCompanionScriptOutcome, ProposedSkillScript, ReflectionDimension,
    TransferableExperience, extract_arena_contrast_signals,
    extract_arena_contrast_signals_from_text,
};
use super::reflection_scripts::{
    commit_staged_companion_scripts, materialize_confined_parent_dirs, normalize_pattern_key,
    preflight_companion_scripts, preflight_confined_target, render_applied_content,
    revert_companion_scripts, sanitize_bounded_text, sanitize_companion_scripts_for_aggregation,
    sanitize_experience, validate_reflection_target_path, validate_staged_skill_package,
};

/// Minimum number of distinct finished rollouts required before a recurring
/// behavioral friction pattern emits a reflection proposal.
pub const DEFAULT_REFLECTION_MIN_ROLLOUTS: usize = 2;

/// Store-relative directory where inert reflection proposals are written.
pub const REFLECTION_PROPOSALS_DIR: &str = "proposals/reflections";

/// Maximum reflection proposals surfaced in a single `PendingMorningBrief`.
pub const MAX_BRIEF_REFLECTIONS: usize = 2;

const REFLECTION_REVISIONS_SUBDIR: &str = ".revisions/reflections";
const MAX_REFLECTION_SUMMARY_CHARS: usize = 600;
const MAX_REFLECTION_DIFF_CHARS: usize = 4_000;

/// Layered blast-radius target category for a reflection proposal.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ReflectionTargetKind {
    /// Targeted addendum/fix to an existing `SKILL.md`.
    SkillPatch,
    /// Candidate new `SKILL.md` for a repeated multi-step workflow.
    SkillDraft,
    /// Recurring user collaboration/style preference for `USER.md`.
    UserPreference,
    /// Read-only systemic diagnostic note (never auto-applied).
    SystemDiagnostic,
}

/// One raw behavioral reflection candidate emitted by a read-only Analyze worker
/// or deterministic `decision_point_eval` failure detector.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DreamAnalyzedReflection {
    pub target_kind: ReflectionTargetKind,
    #[serde(default)]
    pub target_path: String,
    #[serde(default)]
    pub pattern_key: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub evidence_rollout: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unified_diff: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimension: Option<ReflectionDimension>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub experience: Option<TransferableExperience>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub companion_scripts: Vec<ProposedSkillScript>,
}

/// Aggregated, secret-scrubbed, proposal-only reflection persisted under
/// `<memory_dir>/proposals/reflections/<id>.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DreamReflectionProposal {
    pub id: String,
    pub target_kind: ReflectionTargetKind,
    pub target_path: String,
    pub pattern_key: String,
    pub summary: String,
    pub evidence_rollouts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unified_diff: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimension: Option<ReflectionDimension>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub experience: Option<TransferableExperience>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub companion_scripts: Vec<ProposedSkillScript>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eval_delta_summary: Option<String>,
    pub created_at: String,
}

/// Result returned after explicitly applying a `DreamReflectionProposal`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppliedReflectionOutcome {
    pub proposal_id: String,
    pub target_kind: ReflectionTargetKind,
    pub target_path: PathBuf,
    pub relative_target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_path: Option<PathBuf>,
    pub created_new_file: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub companion_scripts: Vec<AppliedCompanionScriptOutcome>,
}

/// Offline decision-point comparison between baseline and a proposed reflection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecisionPointEvalDelta {
    /// Whether the baseline passed this decision point.
    pub baseline_passed: bool,
    /// Whether the proposed skill or user preference passed this decision point.
    pub proposed_passed: bool,
}

/// Aggregate raw reflection candidates across rollouts, enforcing the
/// cross-rollout recurrence gate (`min_distinct_rollouts`), secret redaction,
/// safe relative target-path validation, and conservative canonical-token
/// clustering fallback when `pattern_key`s drift across distinct rollouts.
pub fn aggregate_recurring_reflections(
    candidates: &[DreamAnalyzedReflection],
    min_distinct_rollouts: usize,
) -> Vec<DreamReflectionProposal> {
    #[derive(Default)]
    struct Bucket {
        rollouts: BTreeSet<String>,
        summary: String,
        unified_diff: Option<String>,
        dimension: Option<ReflectionDimension>,
        experience: Option<TransferableExperience>,
        companion_scripts: Vec<ProposedSkillScript>,
    }

    let min_rollouts = min_distinct_rollouts.max(1);
    let mut buckets: BTreeMap<(ReflectionTargetKind, String, String), Bucket> = BTreeMap::new();

    for candidate in candidates {
        let rollout_id = candidate.evidence_rollout.trim();
        let pattern_key = normalize_pattern_key(&candidate.pattern_key);
        let summary = sanitize_bounded_text(&candidate.summary, MAX_REFLECTION_SUMMARY_CHARS);
        if rollout_id.is_empty() || pattern_key.is_empty() || summary.is_empty() {
            continue;
        }
        let Some(target_path) =
            validate_reflection_target_path(candidate.target_kind, &candidate.target_path)
        else {
            continue;
        };

        let sanitized_scripts = sanitize_companion_scripts_for_aggregation(
            candidate.target_kind,
            &target_path,
            &candidate.companion_scripts,
        );
        if candidate_references_dropped_script(
            candidate.unified_diff.as_deref(),
            &candidate.companion_scripts,
            &sanitized_scripts,
        ) {
            continue;
        }
        let entry = buckets
            .entry((candidate.target_kind, target_path, pattern_key))
            .or_default();
        entry.rollouts.insert(rollout_id.to_string());
        if entry.summary.is_empty() {
            entry.summary = summary;
        }
        entry.dimension = entry.dimension.or(candidate.dimension);
        if entry.experience.is_none() {
            entry.experience = candidate.experience.as_ref().and_then(sanitize_experience);
        }
        if entry.unified_diff.is_none()
            && candidate.target_kind != ReflectionTargetKind::SystemDiagnostic
        {
            entry.unified_diff = candidate
                .unified_diff
                .as_deref()
                .map(|d| sanitize_bounded_text(d, MAX_REFLECTION_DIFF_CHARS))
                .filter(|d| !d.is_empty());
        }
        for s in sanitized_scripts {
            if !entry
                .companion_scripts
                .iter()
                .any(|e| e.relative_path == s.relative_path)
            {
                entry.companion_scripts.push(s);
            }
        }
    }

    let mut ordered: Vec<_> = buckets.into_iter().collect();
    ordered.sort_by(|((ak, ap, akey), ab), ((bk, bp, bkey), bb)| {
        (
            std::cmp::Reverse(ab.rollouts.len()),
            ak,
            ap,
            akey.len(),
            akey,
        )
            .cmp(&(
                std::cmp::Reverse(bb.rollouts.len()),
                bk,
                bp,
                bkey.len(),
                bkey,
            ))
    });
    type BucketKey = (ReflectionTargetKind, String, String);
    let mut clusters: Vec<(BucketKey, Bucket, BTreeSet<String>)> =
        Vec::with_capacity(ordered.len());
    for ((target_kind, target_path, pattern_key), bucket) in ordered {
        let mut tokens = extract_substantive_tokens(&pattern_key);
        tokens.extend(extract_substantive_tokens(&bucket.summary));
        if let Some(exp) = &bucket.experience {
            tokens.extend(extract_substantive_tokens(&exp.cue));
        }
        let best_idx = clusters
            .iter()
            .enumerate()
            .filter(|(_, ((ck, cp, _), cb, _))| {
                *ck == target_kind && *cp == target_path && cb.dimension == bucket.dimension
            })
            .filter_map(|(idx, (_, _, seed))| {
                let shared = seed.intersection(&tokens).count();
                let union = seed.union(&tokens).count().max(1);
                let jaccard = shared as f64 / union as f64;
                ((shared >= 3 && jaccard >= 0.30) || (shared >= 2 && jaccard >= 0.50))
                    .then_some((idx, jaccard))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(idx, _)| idx);
        if let Some(idx) = best_idx {
            let target = &mut clusters[idx].1;
            target.rollouts.extend(bucket.rollouts);
            if target.summary.is_empty() {
                target.summary = bucket.summary;
            }
            target.dimension = target.dimension.or(bucket.dimension);
            target.experience = target.experience.take().or(bucket.experience);
            target.unified_diff = target.unified_diff.take().or(bucket.unified_diff);
            for s in bucket.companion_scripts {
                if !target
                    .companion_scripts
                    .iter()
                    .any(|e| e.relative_path == s.relative_path)
                {
                    target.companion_scripts.push(s);
                }
            }
        } else {
            clusters.push(((target_kind, target_path, pattern_key), bucket, tokens));
        }
    }

    let created_at = Utc::now().to_rfc3339();
    let mut proposals = Vec::new();
    for ((target_kind, target_path, pattern_key), bucket, _) in clusters {
        if bucket.rollouts.len() < min_rollouts {
            continue;
        }
        let id = deterministic_proposal_id(target_kind, &target_path, &pattern_key);
        proposals.push(DreamReflectionProposal {
            id,
            target_kind,
            target_path,
            pattern_key,
            summary: bucket.summary,
            evidence_rollouts: bucket.rollouts.into_iter().collect(),
            unified_diff: bucket.unified_diff,
            dimension: bucket.dimension,
            experience: bucket.experience,
            companion_scripts: bucket.companion_scripts,
            eval_delta_summary: None,
            created_at: created_at.clone(),
        });
    }
    sort_proposals_by_evidence(&mut proposals);
    proposals
}

/// Deterministically extract `DecisionPointKind::Failure` friction signals from
/// a recorded rollout without any LLM call, feeding directly into
/// `aggregate_recurring_reflections`.
pub fn extract_deterministic_failure_signals(
    rollout_id: &str,
    items: &[RolloutItem],
) -> Vec<DreamAnalyzedReflection> {
    let rollout_id = rollout_id.trim();
    if rollout_id.is_empty() {
        return Vec::new();
    }
    let points = extract_decision_points(items);
    let mut seen_patterns = BTreeSet::new();
    let mut signals = Vec::new();

    for point in points {
        if point.kind != DecisionPointKind::Failure {
            continue;
        }
        let tool_tag = point
            .expected_tools
            .first()
            .map(|t| normalize_pattern_key(t))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "recovery".to_string());
        let pattern_key = format!("failure-{tool_tag}");
        if !seen_patterns.insert(pattern_key.clone()) {
            continue;
        }
        let summary = if point.reference_response.trim().is_empty() {
            format!(
                "Repeated failure recovery decision point involving `{tool_tag}` at rollout item {}.",
                point.item_index
            )
        } else {
            format!(
                "Failure recovery around `{tool_tag}`: {}",
                sanitize_bounded_text(&point.reference_response, 240)
            )
        };
        signals.push(DreamAnalyzedReflection {
            target_kind: ReflectionTargetKind::SystemDiagnostic,
            target_path: "system/diagnostic".to_string(),
            pattern_key,
            summary,
            evidence_rollout: rollout_id.to_string(),
            unified_diff: None,
            dimension: Some(ReflectionDimension::Inv),
            experience: None,
            companion_scripts: Vec::new(),
        });
    }
    signals
}

/// Atomically persist reflection proposals as inert JSON files under
/// `<memory_dir>/proposals/reflections/<id>.json`.
pub fn persist_reflection_proposals(
    memory_dir: &Path,
    proposals: &[DreamReflectionProposal],
) -> Result<Vec<PathBuf>> {
    if proposals.is_empty() {
        return Ok(Vec::new());
    }
    let dir = memory_dir.join(REFLECTION_PROPOSALS_DIR);
    fs::create_dir_all(&dir)
        .with_context(|| format!("create reflection proposals dir {}", dir.display()))?;

    let mut written = Vec::with_capacity(proposals.len());
    for proposal in proposals {
        validate_proposal_id(&proposal.id)?;
        let filename = format!("{}.json", proposal.id);
        let dest = dir.join(&filename);
        let payload = serde_json::to_vec_pretty(proposal)
            .with_context(|| format!("serialize reflection proposal {}", proposal.id))?;
        write_atomic_synced(&dest, &payload)?;
        written.push(dest);
    }
    Ok(written)
}

/// Load all persisted reflection proposals from `<memory_dir>/proposals/reflections/`,
/// sorted by descending evidence rollout count then proposal ID.
pub fn load_reflection_proposals(memory_dir: &Path) -> Result<Vec<DreamReflectionProposal>> {
    let dir = memory_dir.join(REFLECTION_PROPOSALS_DIR);
    let meta = match fs::symlink_metadata(&dir) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(err)
                .with_context(|| format!("inspect reflection proposals dir {}", dir.display()));
        }
    };
    ensure!(
        meta.is_dir() && !meta.file_type().is_symlink(),
        "reflection proposals dir must be a real non-symlink directory: {}",
        dir.display()
    );

    let mut proposals = Vec::new();
    for entry in fs::read_dir(&dir)
        .with_context(|| format!("read reflection proposals dir {}", dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        let entry_meta = fs::symlink_metadata(&path)
            .with_context(|| format!("inspect reflection proposal {}", path.display()))?;
        if entry_meta.file_type().is_symlink() || !entry_meta.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.starts_with('.') || !name.ends_with(".json") {
            continue;
        }
        let raw = fs::read_to_string(&path)
            .with_context(|| format!("read reflection proposal {}", path.display()))?;
        let proposal: DreamReflectionProposal = serde_json::from_str(&raw)
            .with_context(|| format!("parse reflection proposal {}", path.display()))?;
        proposals.push(proposal);
    }
    sort_proposals_by_evidence(&mut proposals);
    Ok(proposals)
}

/// Load one persisted reflection proposal by `id` from `<memory_dir>/proposals/reflections/<id>.json`.
pub fn load_reflection_proposal(
    memory_dir: &Path,
    id: &str,
) -> Result<Option<DreamReflectionProposal>> {
    let Some(path) = existing_proposal_file(memory_dir, id)? else {
        return Ok(None);
    };
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("read reflection proposal {}", path.display()))?;
    let proposal: DreamReflectionProposal = serde_json::from_str(&raw)
        .with_context(|| format!("parse reflection proposal {}", path.display()))?;
    Ok(Some(proposal))
}

/// Dismiss and remove a persisted reflection proposal by `id` without applying it.
///
/// Returns `Ok(true)` if the proposal existed and was removed, or `Ok(false)` if absent.
pub fn dismiss_reflection_proposal(memory_dir: &Path, id: &str) -> Result<bool> {
    let Some(path) = existing_proposal_file(memory_dir, id)? else {
        return Ok(false);
    };
    fs::remove_file(&path)
        .with_context(|| format!("remove reflection proposal {}", path.display()))?;
    Ok(true)
}

/// Explicitly apply a persisted `DreamReflectionProposal` to its strictly confined target:
/// - `SystemDiagnostic`: strictly refused (read-only diagnostic note).
/// - `UserPreference`: confined strictly to `<memory_dir>/USER.md`.
/// - `SkillPatch` / `SkillDraft`: confined strictly to `<skills_root>/<rel>/SKILL.md`.
///
/// Rejects symlinks and path traversal, records a pre-image snapshot under
/// `<memory_dir>/.revisions/reflections/` for atomic revert, writes the updated
/// secret-scrubbed file atomically, and removes the consumed proposal file.
pub fn apply_reflection_proposal(
    memory_dir: &Path,
    skills_root: Option<&Path>,
    id: &str,
) -> Result<AppliedReflectionOutcome> {
    let proposal_path = existing_proposal_file(memory_dir, id)?
        .ok_or_else(|| anyhow!("reflection proposal `{id}` not found"))?;
    let raw = fs::read_to_string(&proposal_path)
        .with_context(|| format!("read reflection proposal {}", proposal_path.display()))?;
    let proposal: DreamReflectionProposal = serde_json::from_str(&raw)
        .with_context(|| format!("parse reflection proposal {}", proposal_path.display()))?;

    if proposal.target_kind == ReflectionTargetKind::SystemDiagnostic {
        bail!(
            "cannot apply `system_diagnostic` reflection `{}`: diagnostic notes are read-only",
            proposal.id
        );
    }

    let rel_target = validate_reflection_target_path(proposal.target_kind, &proposal.target_path)
        .ok_or_else(|| {
        anyhow!(
            "refusing unsafe reflection target path `{}` for {:?}",
            proposal.target_path,
            proposal.target_kind
        )
    })?;

    let allowed_root = match proposal.target_kind {
        ReflectionTargetKind::UserPreference => memory_dir,
        ReflectionTargetKind::SkillPatch | ReflectionTargetKind::SkillDraft => skills_root
            .ok_or_else(|| {
                anyhow!(
                    "applying `{}` ({:?}) requires an explicit `--skills-dir` path",
                    proposal.id,
                    proposal.target_kind
                )
            })?,
        ReflectionTargetKind::SystemDiagnostic => unreachable!("handled above"),
    };

    let is_skill_target = matches!(
        proposal.target_kind,
        ReflectionTargetKind::SkillPatch | ReflectionTargetKind::SkillDraft
    );
    ensure!(
        is_skill_target || proposal.companion_scripts.is_empty(),
        "companion scripts are only permitted for `skill_patch` or `skill_draft` proposals"
    );

    let (target_path, existed) = preflight_confined_target(allowed_root, &rel_target)?;
    let prior_bytes = if existed {
        Some(
            fs::read(&target_path)
                .with_context(|| format!("read existing target {}", target_path.display()))?,
        )
    } else {
        None
    };

    let (staged_scripts, staged_script_subpaths) = if is_skill_target {
        preflight_companion_scripts(allowed_root, &rel_target, &proposal.companion_scripts)?
    } else {
        (Vec::new(), BTreeSet::new())
    };

    let prior_text = prior_bytes
        .as_deref()
        .map(|b| String::from_utf8_lossy(b).into_owned());
    let updated = render_applied_content(prior_text.as_deref(), &proposal);
    let scrubbed = redact_secret_tokens(&updated);

    if is_skill_target {
        validate_staged_skill_package(
            &scrubbed,
            allowed_root,
            &rel_target,
            &staged_script_subpaths,
        )?;
    }

    materialize_confined_parent_dirs(allowed_root, &rel_target)?;
    let snapshot_path = if let Some(prior) = &prior_bytes {
        Some(record_reflection_pre_image(
            memory_dir,
            &proposal.id,
            prior,
        )?)
    } else {
        None
    };

    write_atomic_synced(&target_path, scrubbed.as_bytes())?;

    let applied_scripts = match commit_staged_companion_scripts(
        memory_dir,
        allowed_root,
        &proposal.id,
        staged_scripts,
    ) {
        Ok(scripts) => scripts,
        Err(err) => {
            if let Some(snap_path) = &snapshot_path
                && let Ok(prior) = fs::read(snap_path)
            {
                let _ = write_atomic_synced(&target_path, &prior);
            } else if !existed {
                let _ = fs::remove_file(&target_path);
            }
            return Err(err);
        }
    };

    fs::remove_file(&proposal_path).with_context(|| {
        format!(
            "remove consumed reflection proposal {}",
            proposal_path.display()
        )
    })?;

    Ok(AppliedReflectionOutcome {
        proposal_id: proposal.id,
        target_kind: proposal.target_kind,
        target_path,
        relative_target: rel_target,
        snapshot_path,
        created_new_file: !existed,
        companion_scripts: applied_scripts,
    })
}

/// Atomically revert a previously applied reflection using its recorded pre-image
/// snapshot (or removing the newly created file when none existed before apply).
pub fn revert_applied_reflection(outcome: &AppliedReflectionOutcome) -> Result<()> {
    revert_companion_scripts(&outcome.companion_scripts)?;

    if let Ok(meta) = fs::symlink_metadata(&outcome.target_path) {
        ensure!(
            !meta.file_type().is_symlink(),
            "refusing to revert through symlink at {}",
            outcome.target_path.display()
        );
    }

    if let Some(snap_path) = &outcome.snapshot_path {
        let snap_meta = fs::symlink_metadata(snap_path)
            .with_context(|| format!("inspect reflection snapshot {}", snap_path.display()))?;
        ensure!(
            !snap_meta.file_type().is_symlink() && snap_meta.is_file(),
            "reflection snapshot must be a regular non-symlink file: {}",
            snap_path.display()
        );
        let prior_bytes = fs::read(snap_path)
            .with_context(|| format!("read reflection snapshot {}", snap_path.display()))?;
        write_atomic_synced(&outcome.target_path, &prior_bytes)?;
        return Ok(());
    }

    if outcome.created_new_file {
        if outcome.target_path.exists() {
            fs::remove_file(&outcome.target_path).with_context(|| {
                format!(
                    "remove newly created reflection target {}",
                    outcome.target_path.display()
                )
            })?;
        }
        return Ok(());
    }

    bail!(
        "cannot revert reflection `{}`: no pre-image snapshot recorded",
        outcome.proposal_id
    )
}

/// Phase 3 eval gate: verify cited `Failure` decision points and healthy control
/// frames (`Action` / `Claim`) extracted via `extract_decision_points` against
/// baseline vs proposed reflection. Drops regressing or unverified actionable
/// proposals and stamps `eval_delta_summary` on retained proposals.
pub fn filter_proposals_by_decision_point_eval<F>(
    proposals: Vec<DreamReflectionProposal>,
    rollout_items_by_id: &BTreeMap<String, Vec<RolloutItem>>,
    mut evaluator: F,
) -> Vec<DreamReflectionProposal>
where
    F: FnMut(&DreamReflectionProposal, &DecisionPoint) -> DecisionPointEvalDelta,
{
    let mut verified = Vec::new();
    for mut proposal in proposals {
        let mut failure_points = Vec::new();
        let mut control_points = Vec::new();
        for rollout_id in &proposal.evidence_rollouts {
            let Some(items) = rollout_items_by_id.get(rollout_id) else {
                continue;
            };
            for point in extract_decision_points(items) {
                match point.kind {
                    DecisionPointKind::Failure => failure_points.push(point),
                    DecisionPointKind::Action | DecisionPointKind::Claim => {
                        control_points.push(point);
                    }
                }
            }
        }

        if proposal.target_kind == ReflectionTargetKind::SystemDiagnostic {
            if !failure_points.is_empty() {
                proposal.eval_delta_summary = Some(format!(
                    "diagnostic: {} failure frame(s) observed",
                    failure_points.len()
                ));
            }
            verified.push(proposal);
            continue;
        }

        let failure_total = failure_points.len();
        if failure_total == 0 {
            continue;
        }

        let mut failure_addressed = 0usize;
        let mut regressions = 0usize;
        for point in &failure_points {
            let delta = evaluator(&proposal, point);
            if !delta.baseline_passed && delta.proposed_passed {
                failure_addressed += 1;
            } else if delta.baseline_passed && !delta.proposed_passed {
                regressions += 1;
            }
        }
        for point in &control_points {
            let delta = evaluator(&proposal, point);
            if delta.baseline_passed && !delta.proposed_passed {
                regressions += 1;
            }
        }

        if regressions > 0 || failure_addressed == 0 {
            continue;
        }

        proposal.eval_delta_summary = Some(format!(
            "{failure_addressed}/{failure_total} failure frames addressed, {regressions} regressions"
        ));
        verified.push(proposal);
    }
    sort_proposals_by_evidence(&mut verified);
    verified
}

/// Deterministic offline decision-point evaluator used by dreaming when no
/// external LLM judge is configured. Checks whether the proposal's diff/summary
/// directly addresses the failure frame's tools or recovery text without
/// regressing healthy control frames.
pub fn deterministic_decision_point_evaluator(
    proposal: &DreamReflectionProposal,
    point: &DecisionPoint,
) -> DecisionPointEvalDelta {
    let mut corpus = format!(
        "{}\n{}",
        proposal.pattern_key.to_ascii_lowercase(),
        proposal.summary.to_ascii_lowercase()
    );
    if let Some(diff) = &proposal.unified_diff {
        corpus.push('\n');
        corpus.push_str(&diff.to_ascii_lowercase());
    }
    if let Some(exp) = &proposal.experience {
        corpus.push('\n');
        corpus.push_str(&exp.cue.to_ascii_lowercase());
        corpus.push('\n');
        corpus.push_str(&exp.lesson.to_ascii_lowercase());
        corpus.push('\n');
        corpus.push_str(&exp.evidence.to_ascii_lowercase());
    }
    for script in &proposal.companion_scripts {
        corpus.push('\n');
        corpus.push_str(&script.relative_path.to_ascii_lowercase());
        corpus.push('\n');
        corpus.push_str(&script.content.to_ascii_lowercase());
    }

    match point.kind {
        DecisionPointKind::Failure => {
            let mut needles: BTreeSet<String> = BTreeSet::new();
            for tool in &point.expected_tools {
                let normalized = normalize_pattern_key(tool);
                if normalized.len() >= 2 {
                    needles.insert(normalized);
                }
            }
            for token in point
                .reference_response
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
            {
                let lower = token.to_ascii_lowercase();
                if lower.len() >= 4 {
                    needles.insert(lower);
                }
            }
            let has_substance = !proposal.summary.trim().is_empty()
                || proposal
                    .unified_diff
                    .as_deref()
                    .is_some_and(|d| !d.trim().is_empty());
            let proposed_passed =
                has_substance && (needles.is_empty() || needles.iter().any(|n| corpus.contains(n)));
            DecisionPointEvalDelta {
                baseline_passed: false,
                proposed_passed,
            }
        }
        DecisionPointKind::Action | DecisionPointKind::Claim => DecisionPointEvalDelta {
            baseline_passed: true,
            proposed_passed: !proposal.summary.trim().is_empty(),
        },
    }
}

/// Load `RolloutItem` histories from `rollouts_dir` for all rollout IDs cited
/// by `proposals`, skipping live writer-locked files.
pub async fn load_rollout_items_for_proposals(
    rollouts_dir: &Path,
    proposals: &[DreamReflectionProposal],
) -> BTreeMap<String, Vec<RolloutItem>> {
    let cited: BTreeSet<&str> = proposals
        .iter()
        .flat_map(|p| p.evidence_rollouts.iter().map(String::as_str))
        .collect();
    if cited.is_empty() || !rollouts_dir.is_dir() {
        return BTreeMap::new();
    }

    let Ok(entries) = fs::read_dir(rollouts_dir) else {
        return BTreeMap::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|ext| ext == "jsonl"))
        .collect();
    paths.sort();

    let mut out = BTreeMap::new();
    for path in paths {
        if out.len() >= cited.len() {
            break;
        }
        if super::is_rollout_writer_locked(&path).unwrap_or(true) {
            continue;
        }
        let Ok(items) = RolloutRecorder::load_history(&path).await else {
            continue;
        };
        let rollout_id = items
            .iter()
            .find_map(|item| match item {
                RolloutItem::AgentMachineMeta(meta) if !meta.rollout_id.trim().is_empty() => {
                    Some(meta.rollout_id.trim().to_string())
                }
                _ => None,
            })
            .or_else(|| {
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .map(str::to_string)
            });
        if let Some(id) = rollout_id
            && cited.contains(id.as_str())
        {
            out.insert(id, items);
        }
    }
    out
}

fn sort_proposals_by_evidence(proposals: &mut [DreamReflectionProposal]) {
    proposals.sort_by(|a, b| {
        b.evidence_rollouts
            .len()
            .cmp(&a.evidence_rollouts.len())
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn validate_proposal_id(id: &str) -> Result<()> {
    let trimmed = id.trim();
    ensure!(
        !trimmed.is_empty()
            && trimmed == id
            && !trimmed.starts_with('.')
            && trimmed
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
        "invalid reflection proposal id `{id}`"
    );
    Ok(())
}

fn existing_proposal_file(memory_dir: &Path, id: &str) -> Result<Option<PathBuf>> {
    validate_proposal_id(id)?;
    let dir = memory_dir.join(REFLECTION_PROPOSALS_DIR);
    match fs::symlink_metadata(&dir) {
        Ok(meta) => {
            ensure!(
                meta.is_dir() && !meta.file_type().is_symlink(),
                "reflection proposals dir must not be a symlink: {}",
                dir.display()
            );
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(err)
                .with_context(|| format!("inspect reflection proposals dir {}", dir.display()));
        }
    }
    let path = dir.join(format!("{id}.json"));
    match fs::symlink_metadata(&path) {
        Ok(meta) => {
            ensure!(
                !meta.file_type().is_symlink() && meta.is_file(),
                "reflection proposal must be a regular non-symlink file: {}",
                path.display()
            );
            Ok(Some(path))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => {
            Err(err).with_context(|| format!("inspect reflection proposal {}", path.display()))
        }
    }
}

pub(super) fn record_reflection_pre_image(
    memory_dir: &Path,
    proposal_id: &str,
    prior_bytes: &[u8],
) -> Result<PathBuf> {
    let snap_dir = memory_dir.join(REFLECTION_REVISIONS_SUBDIR);
    for dir in [memory_dir.join(".revisions"), snap_dir.clone()] {
        if let Ok(meta) = fs::symlink_metadata(&dir) {
            ensure!(
                meta.is_dir() && !meta.file_type().is_symlink(),
                "{} must be a real non-symlink directory",
                dir.display()
            );
        }
    }
    fs::create_dir_all(&snap_dir)
        .with_context(|| format!("create reflection snapshot dir {}", snap_dir.display()))?;
    let snap_path = snap_dir.join(format!(
        "{proposal_id}-{}.snap",
        Utc::now().timestamp_millis()
    ));
    write_atomic_synced(&snap_path, prior_bytes)?;
    Ok(snap_path)
}

pub(super) fn write_atomic_synced(target: &Path, bytes: &[u8]) -> Result<()> {
    let parent = target
        .parent()
        .ok_or_else(|| anyhow!("missing parent for {}", target.display()))?;
    let mut temp = NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(target)
        .map_err(|e| e.error)
        .with_context(|| format!("persist {}", target.display()))?;
    Ok(())
}

fn candidate_references_dropped_script(
    unified_diff: Option<&str>,
    raw_scripts: &[ProposedSkillScript],
    kept_scripts: &[ProposedSkillScript],
) -> bool {
    let (Some(diff), true) = (unified_diff, raw_scripts.len() > kept_scripts.len()) else {
        return false;
    };
    fn sub(s: &ProposedSkillScript) -> Option<&str> {
        s.relative_path.split_once("/scripts/").map(|(_, p)| p)
    }
    let kept: BTreeSet<&str> = kept_scripts.iter().filter_map(sub).collect();
    let dropped: BTreeSet<&str> = raw_scripts
        .iter()
        .filter_map(sub)
        .filter(|p| !kept.contains(p))
        .collect();
    if dropped.is_empty() {
        return false;
    }
    super::reflection_scripts::extract_relative_script_references(diff).map_or(true, |r| {
        r.iter().any(|(p, _)| dropped.contains(p.as_str()))
    })
}

fn extract_substantive_tokens(text: &str) -> BTreeSet<String> {
    const STOPWORDS: &str = "the and for with from that this into onto over under not nor but are was were been being have has had did does doing will would could should may might must can when where while before after during about above below between through without within using used use instead rather only also just very more most some any all each every both few many much other such same than then too out off per via non pre post skill skills rollout rollouts error errors fail failed failure failures issue issues problem fix fixed check checks run running always never ensure avoid add added missing repeated recurring workflow friction arena contrast contender select selected keep base compose probe inv dom diagnostic system recovery decision point tool result file files task step steps";
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .map(str::to_ascii_lowercase)
        .filter(|tok| tok.len() >= 3 && !STOPWORDS.split_ascii_whitespace().any(|w| w == tok))
        .collect()
}

fn deterministic_proposal_id(
    kind: ReflectionTargetKind,
    target_path: &str,
    pattern_key: &str,
) -> String {
    let digest = hex::encode(Sha256::digest(format!(
        "{kind:?}\n{target_path}\n{pattern_key}"
    )));
    format!("refl-{}", &digest[..12])
}

#[cfg(test)]
#[path = "reflection_tests.rs"]
mod tests;
