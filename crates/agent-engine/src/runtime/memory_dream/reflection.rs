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
use std::path::{Component, Path, PathBuf};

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
/// and safe relative target-path validation.
pub fn aggregate_recurring_reflections(
    candidates: &[DreamAnalyzedReflection],
    min_distinct_rollouts: usize,
) -> Vec<DreamReflectionProposal> {
    let min_rollouts = min_distinct_rollouts.max(1);
    #[derive(Default)]
    struct Bucket {
        rollouts: BTreeSet<String>,
        summary: String,
        unified_diff: Option<String>,
    }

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

        let entry = buckets
            .entry((candidate.target_kind, target_path, pattern_key))
            .or_default();
        entry.rollouts.insert(rollout_id.to_string());
        if entry.summary.is_empty() {
            entry.summary = summary;
        }
        if entry.unified_diff.is_none()
            && candidate.target_kind != ReflectionTargetKind::SystemDiagnostic
            && let Some(raw_diff) = candidate.unified_diff.as_deref()
        {
            let cleaned = sanitize_bounded_text(raw_diff, MAX_REFLECTION_DIFF_CHARS);
            if !cleaned.is_empty() {
                entry.unified_diff = Some(cleaned);
            }
        }
    }

    let created_at = Utc::now().to_rfc3339();
    let mut proposals = Vec::new();
    for ((target_kind, target_path, pattern_key), bucket) in buckets {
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

    let (target_path, existed) = resolve_confined_writable_target(allowed_root, &rel_target)?;
    let prior_bytes = if existed {
        Some(
            fs::read(&target_path)
                .with_context(|| format!("read existing target {}", target_path.display()))?,
        )
    } else {
        None
    };

    let snapshot_path = if let Some(prior) = &prior_bytes {
        Some(record_reflection_pre_image(
            memory_dir,
            &proposal.id,
            prior,
        )?)
    } else {
        None
    };

    let prior_text = prior_bytes
        .as_deref()
        .map(|b| String::from_utf8_lossy(b).into_owned());
    let updated = render_applied_content(prior_text.as_deref(), &proposal);
    let scrubbed = redact_secret_tokens(&updated);
    write_atomic_synced(&target_path, scrubbed.as_bytes())?;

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
    })
}

/// Atomically revert a previously applied reflection using its recorded pre-image
/// snapshot (or removing the newly created file when none existed before apply).
pub fn revert_applied_reflection(outcome: &AppliedReflectionOutcome) -> Result<()> {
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

fn ensure_real_directory(dir: &Path) -> Result<PathBuf> {
    let meta = fs::symlink_metadata(dir)
        .with_context(|| format!("allowed root directory not found: {}", dir.display()))?;
    ensure!(
        meta.is_dir() && !meta.file_type().is_symlink(),
        "allowed root directory must not be a symlink: {}",
        dir.display()
    );
    fs::canonicalize(dir).with_context(|| format!("canonicalize {}", dir.display()))
}

fn resolve_confined_writable_target(root: &Path, rel_target: &str) -> Result<(PathBuf, bool)> {
    let canonical_root = ensure_real_directory(root)?;
    let mut cursor = root.to_path_buf();
    let parts: Vec<&str> = rel_target.split('/').collect();
    let mut existed = false;

    for (idx, part) in parts.iter().enumerate() {
        cursor.push(part);
        let is_last = idx + 1 == parts.len();
        match fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                ensure!(
                    !meta.file_type().is_symlink(),
                    "refusing symlink in reflection target path `{rel_target}`"
                );
                if is_last {
                    ensure!(
                        meta.is_file(),
                        "reflection target `{rel_target}` exists and is not a regular file"
                    );
                    existed = true;
                } else {
                    ensure!(
                        meta.is_dir(),
                        "reflection parent `{part}` in `{rel_target}` is not a directory"
                    );
                }
                let canonical_cursor = fs::canonicalize(&cursor)?;
                ensure!(
                    canonical_cursor.starts_with(&canonical_root),
                    "reflection target `{rel_target}` escapes allowed root"
                );
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if !is_last {
                    fs::create_dir(&cursor).with_context(|| {
                        format!("create reflection target subdirectory {}", cursor.display())
                    })?;
                    let canonical_cursor = fs::canonicalize(&cursor)?;
                    ensure!(
                        canonical_cursor.starts_with(&canonical_root),
                        "reflection subdirectory escapes allowed root"
                    );
                }
            }
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("inspect reflection target `{rel_target}`"));
            }
        }
    }

    Ok((cursor, existed))
}

fn record_reflection_pre_image(
    memory_dir: &Path,
    proposal_id: &str,
    prior_bytes: &[u8],
) -> Result<PathBuf> {
    let rev_root = memory_dir.join(".revisions");
    if let Ok(meta) = fs::symlink_metadata(&rev_root) {
        ensure!(
            meta.is_dir() && !meta.file_type().is_symlink(),
            ".revisions must be a real non-symlink directory"
        );
    }
    let snap_dir = memory_dir.join(REFLECTION_REVISIONS_SUBDIR);
    if let Ok(meta) = fs::symlink_metadata(&snap_dir) {
        ensure!(
            meta.is_dir() && !meta.file_type().is_symlink(),
            "{REFLECTION_REVISIONS_SUBDIR} must be a real non-symlink directory"
        );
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

fn render_applied_content(prior: Option<&str>, proposal: &DreamReflectionProposal) -> String {
    let addition = extract_diff_addition(proposal);
    let mut base = prior.unwrap_or_default().to_string();
    if !base.is_empty() && !base.ends_with('\n') {
        base.push('\n');
    }
    if base.is_empty() {
        let heading = match proposal.target_kind {
            ReflectionTargetKind::UserPreference => "# User Preferences\n\n".to_string(),
            ReflectionTargetKind::SkillPatch | ReflectionTargetKind::SkillDraft => {
                format!("# {}\n\n", proposal.pattern_key)
            }
            ReflectionTargetKind::SystemDiagnostic => String::new(),
        };
        format!("{heading}{addition}\n")
    } else {
        format!("{base}\n{addition}\n")
    }
}

fn extract_diff_addition(proposal: &DreamReflectionProposal) -> String {
    if let Some(diff) = proposal.unified_diff.as_deref() {
        let added: Vec<&str> = diff
            .lines()
            .filter_map(|line| {
                if line.starts_with("+++ ") || line.starts_with("--- ") || line.starts_with("@@ ") {
                    None
                } else {
                    line.strip_prefix('+')
                }
            })
            .collect();
        if !added.is_empty() {
            return added.join("\n").trim().to_string();
        }
        let trimmed = diff.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    format!("- {}", proposal.summary.trim())
}

fn write_atomic_synced(target: &Path, bytes: &[u8]) -> Result<()> {
    let parent = target
        .parent()
        .ok_or_else(|| anyhow!("missing parent directory for {}", target.display()))?;
    let mut temp = NamedTempFile::new_in(parent)
        .with_context(|| format!("create temp file in {}", parent.display()))?;
    temp.write_all(bytes)
        .with_context(|| format!("write temp file for {}", target.display()))?;
    temp.as_file()
        .sync_all()
        .with_context(|| format!("sync temp file for {}", target.display()))?;
    temp.persist(target)
        .map_err(|err| err.error)
        .with_context(|| format!("persist {}", target.display()))?;
    Ok(())
}

fn validate_reflection_target_path(kind: ReflectionTargetKind, raw_path: &str) -> Option<String> {
    let trimmed = raw_path.trim().replace('\\', "/");
    if kind == ReflectionTargetKind::SystemDiagnostic {
        return Some(if trimmed.is_empty() {
            "system/diagnostic".to_string()
        } else {
            sanitize_bounded_text(&trimmed, 160)
        });
    }
    if trimmed.is_empty() || trimmed.starts_with('/') {
        return None;
    }
    let path = Path::new(&trimmed);
    let mut normalized = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                let s = part.to_str()?;
                if s.is_empty() {
                    return None;
                }
                normalized.push(s);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if normalized.is_empty() {
        return None;
    }
    let clean = normalized.join("/");
    match kind {
        ReflectionTargetKind::UserPreference => (clean == "USER.md").then_some(clean),
        ReflectionTargetKind::SkillPatch | ReflectionTargetKind::SkillDraft => {
            (clean.ends_with("SKILL.md") && !clean.starts_with('.')).then_some(clean)
        }
        ReflectionTargetKind::SystemDiagnostic => Some(clean),
    }
}

fn normalize_pattern_key(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 64 {
            break;
        }
    }
    out.trim_matches('-').to_string()
}

fn sanitize_bounded_text(raw: &str, max_chars: usize) -> String {
    let scrubbed = redact_secret_tokens(raw.trim());
    if scrubbed.chars().count() <= max_chars {
        scrubbed
    } else {
        scrubbed.chars().take(max_chars).collect()
    }
}

fn deterministic_proposal_id(
    kind: ReflectionTargetKind,
    target_path: &str,
    pattern_key: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("{kind:?}\n{target_path}\n{pattern_key}").as_bytes());
    let hex_digest = hex::encode(hasher.finalize());
    format!("refl-{}", &hex_digest[..12])
}

#[cfg(test)]
#[path = "reflection_tests.rs"]
mod tests;
