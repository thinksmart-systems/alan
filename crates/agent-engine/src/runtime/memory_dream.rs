//! Offline memory dreaming foundation: deterministic rollout export and durable
//! `.dream-state.json` watermark + morning brief state.
//!
//! Rollout export reads finished `.jsonl` rollouts (skipping live writer-locked
//! files), strips non-factual runtime noise and thinking blocks, scrubs secrets
//! via [`crate::redact_secret_tokens`], and renders a compact labeled transcript
//! preserving `TOOL CALL` and `TOOL RESULT` ground truth.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::redact_secret_tokens;
use crate::rollout::{
    MessageRecord, RolloutItem, RolloutMessageRole, RolloutRecorder, ToolCallRecord,
};

pub mod audit;
#[cfg(test)]
mod dream_regression_tests;
mod engine;
pub mod hygiene;
pub mod reflection;
#[cfg(test)]
mod reflection_cluster_tests;
pub mod reflection_judge;
mod reflection_scripts;
mod sources;
mod unified_diff;
pub(super) use engine::run_deferred_dream_action;
pub use engine::{MEMORY_INDEX_FILENAME, run_memory_dream_with_client, validate_organize_plan};
pub(crate) use engine::{MemoryDreamJob, build_opportunistic_memory_dream_job};
pub use hygiene::{MemoryHygienePolicy, MemoryHygieneReport, run_memory_store_hygiene};
pub use reflection::{
    AppliedCompanionScriptOutcome, AppliedReflectionOutcome, DEFAULT_REFLECTION_MIN_ROLLOUTS,
    DecisionPointEvalDelta, DreamAnalyzedReflection, DreamReflectionProposal,
    MAX_BRIEF_REFLECTIONS, ProposedSkillScript, REFLECTION_PROPOSALS_DIR, ReflectionDimension,
    ReflectionTargetKind, TransferableExperience, aggregate_recurring_reflections,
    apply_reflection_proposal, deterministic_decision_point_evaluator, dismiss_reflection_proposal,
    extract_arena_contrast_signals, extract_arena_contrast_signals_from_text,
    extract_deterministic_failure_signals, filter_proposals_by_decision_point_eval,
    load_reflection_proposal, load_reflection_proposals, load_rollout_items_for_proposals,
    persist_reflection_proposals, revert_applied_reflection,
};
pub use reflection_judge::{
    BlindJudgeVerdict, BlindJudgeWinner, DEFAULT_BLIND_JUDGE_MAX_CONTROL_FRAMES,
    DEFAULT_BLIND_JUDGE_MAX_FAILURE_FRAMES, filter_proposals_with_blind_llm_judge,
    parse_blind_judge_verdict, proposed_is_slot_a,
};

/// Built-in safety budget for one opportunistic or on-demand dreaming pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DreamBudget {
    /// Maximum finished rollouts processed in one pass.
    pub max_rollouts_per_pass: usize,
    /// Maximum aggregate input characters across rollouts and inbox items.
    pub max_total_input_chars: usize,
    /// Maximum total LLM calls (Analyze + Organize) allowed in one pass.
    pub max_llm_calls: usize,
    /// Opt-in single-model blind A/B judge over cited `Failure` and control decision points.
    pub llm_eval_judge: bool,
}

impl Default for DreamBudget {
    fn default() -> Self {
        Self {
            max_rollouts_per_pass: 5,
            max_total_input_chars: 120_000,
            max_llm_calls: 8,
            llm_eval_judge: false,
        }
    }
}

/// Structured output emitted by one read-only Analyze worker.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DreamAnalysisPatch {
    #[serde(default)]
    pub facts: Vec<DreamAnalyzedFact>,
    #[serde(default)]
    pub conflicts: Vec<DreamAnalyzedConflict>,
    #[serde(default)]
    pub inbox_dispositions: Vec<DreamInboxDisposition>,
    #[serde(default)]
    pub reflections: Vec<DreamAnalyzedReflection>,
}

/// One candidate durable fact extracted during Analyze.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DreamAnalyzedFact {
    #[serde(default)]
    pub topic_slug: String,
    #[serde(default)]
    pub statement: String,
    #[serde(default)]
    pub evidence_rollout: String,
    #[serde(default)]
    pub supersedes: Option<String>,
}

/// One unresolved contradiction identified during Analyze.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DreamAnalyzedConflict {
    #[serde(default)]
    pub target_path: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub existing_claim: String,
    #[serde(default)]
    pub observed_claim: String,
    #[serde(default)]
    pub evidence_rollout: String,
}

/// Disposition for one staged `inbox/` candidate.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DreamInboxDisposition {
    #[serde(default)]
    pub inbox_path: String,
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub reason: String,
}

/// Structured output emitted by the single-writer Organize pass.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DreamOrganizePlan {
    #[serde(default)]
    pub files: Vec<DreamOrganizeFile>,
    #[serde(default)]
    pub highlights: Vec<String>,
    #[serde(default)]
    pub conflicts: Vec<DreamBriefConflict>,
}

/// One validated file update produced by Organize.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DreamOrganizeFile {
    pub path: String,
    pub content: String,
}

/// Outcome of one offline dreaming run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DreamRunOutcome {
    pub rollouts_processed: usize,
    pub inbox_processed: usize,
    pub files_committed: Vec<String>,
    pub revision_ids: Vec<String>,
    pub reflections_proposed: usize,
    pub budget_halted: bool,
    pub skipped_no_work: bool,
}

/// Store-local hidden state file tracking dreaming watermarks and morning brief delivery.
pub const DREAM_STATE_FILENAME: &str = ".dream-state.json";

/// Default local morning brief time (`HH:MM`, 24-hour clock) in the user's local timezone.
pub const DEFAULT_DREAM_BRIEF_TIME: &str = "09:00";

/// Default minimum number of unconsolidated finished rollouts to trigger opportunistic dreaming.
pub const DEFAULT_QUIET_ROLLOUT_THRESHOLD: usize = 3;

/// Default elapsed hours since last dream before triggering with any new rollout or inbox item.
pub const DEFAULT_QUIET_HOURS_THRESHOLD: i64 = 24;

/// Rolling lookback window (in days) for discovering unconsolidated rollouts.
pub(super) const DREAM_DEFAULT_LOOKBACK_DAYS: i64 = 14;

const DREAM_STATE_SCHEMA_VERSION: u32 = 1;
const MAX_TOOL_PAYLOAD_CHARS: usize = 4_000;
const MAX_BRIEF_HIGHLIGHTS: usize = 5;

/// One rendered finished rollout ready for read-only dreaming analysis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedRollout {
    /// Stable rollout identifier from `AgentMachineMeta` (or filename fallback).
    pub rollout_id: String,
    /// AgentFS process path that produced the rollout, if recorded.
    pub process_path: Option<String>,
    /// RFC 3339 start timestamp from `AgentMachineMeta`, if recorded.
    pub started_at: Option<String>,
    /// Source rollout file path.
    pub path: PathBuf,
    /// Secret-scrubbed, noise-stripped labeled transcript text.
    pub rendered_text: String,
    /// Number of `ToolCall` records included in `rendered_text`.
    pub tool_call_count: usize,
}

/// One unresolved conflict surfaced in the daily morning alignment brief.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DreamBriefConflict {
    /// Short human-readable summary of the disagreement.
    pub summary: String,
    /// Relative memory path where the `CONFLICT:` marker is recorded.
    pub target_path: String,
}

/// Pending highlights accumulated since the previous morning alignment brief.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingMorningBrief {
    /// Concise plain-language bullets of substantive memory updates/corrections.
    #[serde(default)]
    pub highlights: Vec<String>,
    /// Unresolved conflicts needing optional user confirmation.
    #[serde(default)]
    pub conflicts: Vec<DreamBriefConflict>,
    /// Top eval-verified behavioral reflection proposals (capped at 2).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reflections: Vec<DreamReflectionProposal>,
    /// Number of rollouts consolidated into this pending brief.
    #[serde(default)]
    pub rollouts_consolidated: usize,
    /// RFC 3339 UTC timestamp of the most recent update.
    pub updated_at: String,
}

impl PendingMorningBrief {
    /// Returns `true` when there is at least one highlight, conflict, or reflection worth surfacing.
    pub fn has_substantive_content(&self) -> bool {
        !self.highlights.is_empty() || !self.conflicts.is_empty() || !self.reflections.is_empty()
    }
}

/// Durable per-Memory-Store dreaming watermark and daily morning brief state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DreamState {
    /// Format version for forward-compatible migrations.
    pub schema_version: u32,
    /// RFC 3339 UTC timestamp of the last atomically committed dream pass.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_dream_at: Option<String>,
    /// Rollout IDs already consolidated into memory (retained across the lookback window).
    #[serde(default)]
    pub processed_rollout_ids: Vec<String>,
    /// RFC 3339 UTC timestamp when each processed rollout ID was recorded, for window-based pruning.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub processed_rollout_recorded_at: BTreeMap<String, String>,
    /// Revision IDs recorded by the most recent dream commit (for rollback).
    #[serde(default)]
    pub last_commit_revisions: Vec<String>,
    /// Local calendar date (`YYYY-MM-DD`) on which a morning brief was last shown or suppressed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_brief_local_date: Option<String>,
    /// Accumulated brief payload waiting for the next local morning window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_brief: Option<PendingMorningBrief>,
    /// Secret-scrubbed summary of the most recent failed dreaming attempt (cleared on commit).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_dream_error: Option<String>,
    /// RFC 3339 UTC timestamp of `last_dream_error`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_dream_error_at: Option<String>,
}

impl Default for DreamState {
    fn default() -> Self {
        Self {
            schema_version: DREAM_STATE_SCHEMA_VERSION,
            last_dream_at: None,
            processed_rollout_ids: Vec::new(),
            processed_rollout_recorded_at: BTreeMap::new(),
            last_commit_revisions: Vec::new(),
            last_brief_local_date: None,
            pending_brief: None,
            last_dream_error: None,
            last_dream_error_at: None,
        }
    }
}

impl DreamState {
    /// Returns `true` when unconsolidated rollouts or pending inbox items cross the quiet threshold.
    pub fn should_trigger_dream(
        &self,
        unconsolidated_rollouts: usize,
        pending_inbox_count: usize,
        now: DateTime<Utc>,
    ) -> bool {
        if unconsolidated_rollouts >= DEFAULT_QUIET_ROLLOUT_THRESHOLD {
            return true;
        }
        if unconsolidated_rollouts == 0 && pending_inbox_count == 0 {
            return false;
        }
        match self
            .last_dream_at
            .as_deref()
            .and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
            .map(|dt| dt.with_timezone(&Utc))
        {
            Some(last) => {
                now.signed_duration_since(last) >= Duration::hours(DEFAULT_QUIET_HOURS_THRESHOLD)
            }
            None => false,
        }
    }

    /// Record a successfully committed dream pass, advancing the watermark and merging brief data.
    pub fn record_committed_dream(
        &mut self,
        now: DateTime<Utc>,
        rollout_ids: &[String],
        commit_revisions: Vec<String>,
        new_highlights: Vec<String>,
        new_conflicts: Vec<DreamBriefConflict>,
    ) {
        let now_rfc3339 = now.to_rfc3339();
        self.last_dream_at = Some(now_rfc3339.clone());
        self.last_dream_error = None;
        self.last_dream_error_at = None;
        for id in rollout_ids {
            if !id.is_empty() {
                if !self.processed_rollout_ids.contains(id) {
                    self.processed_rollout_ids.push(id.clone());
                }
                self.processed_rollout_recorded_at
                    .insert(id.clone(), now_rfc3339.clone());
            }
        }
        // Prune only IDs whose recorded timestamp has aged safely past the discovery lookback window.
        let prune_cutoff = now - Duration::days(DREAM_DEFAULT_LOOKBACK_DAYS + 1);
        self.processed_rollout_recorded_at.retain(|_, recorded| {
            DateTime::parse_from_rfc3339(recorded)
                .map(|dt| dt.with_timezone(&Utc) >= prune_cutoff)
                .unwrap_or(true)
        });
        let retained_times = &self.processed_rollout_recorded_at;
        self.processed_rollout_ids
            .retain(|id| retained_times.is_empty() || retained_times.contains_key(id));
        self.last_commit_revisions = commit_revisions;

        if !new_highlights.is_empty() || !new_conflicts.is_empty() {
            let mut brief = self.pending_brief.take().unwrap_or_default();
            for item in new_highlights {
                let scrubbed = redact_secret_tokens(item.trim());
                if !scrubbed.is_empty()
                    && !brief.highlights.contains(&scrubbed)
                    && brief.highlights.len() < MAX_BRIEF_HIGHLIGHTS
                {
                    brief.highlights.push(scrubbed);
                }
            }
            for conflict in new_conflicts {
                let scrubbed = DreamBriefConflict {
                    summary: redact_secret_tokens(conflict.summary.trim()),
                    target_path: conflict.target_path.trim().to_string(),
                };
                if !scrubbed.summary.is_empty() && !brief.conflicts.contains(&scrubbed) {
                    brief.conflicts.push(scrubbed);
                }
            }
            brief.rollouts_consolidated = brief
                .rollouts_consolidated
                .saturating_add(rollout_ids.len());
            brief.updated_at = now.to_rfc3339();
            if brief.has_substantive_content() {
                self.pending_brief = Some(brief);
            }
        }
    }

    /// Record a failed dream diagnostic without advancing watermarks or rollouts.
    pub fn record_dream_error(&mut self, now: DateTime<Utc>, error: &str) {
        let scrubbed: String = redact_secret_tokens(error.trim())
            .chars()
            .take(500)
            .collect();
        self.last_dream_error = Some(scrubbed);
        self.last_dream_error_at = Some(now.to_rfc3339());
    }

    /// Merge up to [`MAX_BRIEF_REFLECTIONS`] top reflection proposals into `pending_brief`.
    pub fn record_pending_reflections(
        &mut self,
        now: DateTime<Utc>,
        reflections: Vec<DreamReflectionProposal>,
    ) {
        if reflections.is_empty() {
            return;
        }
        let mut brief = self.pending_brief.take().unwrap_or_default();
        for proposal in reflections {
            if brief.reflections.len() >= MAX_BRIEF_REFLECTIONS {
                break;
            }
            if !brief.reflections.iter().any(|p| p.id == proposal.id) {
                brief.reflections.push(proposal);
            }
        }
        brief.updated_at = now.to_rfc3339();
        if brief.has_substantive_content() {
            self.pending_brief = Some(brief);
        }
    }

    /// Returns `true` when a daily morning brief should be presented at `(local_date, local_hhmm)`.
    pub fn brief_due_for_local_time(
        &self,
        local_date: &str,
        local_hhmm: &str,
        brief_time: &str,
    ) -> bool {
        let brief_time = brief_time.trim();
        if brief_time.eq_ignore_ascii_case("off") || brief_time.is_empty() {
            return false;
        }
        if self.last_brief_local_date.as_deref() == Some(local_date) {
            return false;
        }
        if local_hhmm < brief_time {
            return false;
        }
        self.pending_brief
            .as_ref()
            .is_some_and(PendingMorningBrief::has_substantive_content)
    }

    /// Mark the daily morning brief as presented or dismissed for `local_date`.
    pub fn mark_brief_presented(&mut self, local_date: impl Into<String>) {
        self.last_brief_local_date = Some(local_date.into());
        self.pending_brief = None;
    }
}

/// Resolve the `.dream-state.json` path inside a Memory Store directory.
pub fn dream_state_path(memory_dir: &Path) -> PathBuf {
    memory_dir.join(DREAM_STATE_FILENAME)
}

/// Validate a configured `memory.brief_time` value (`"HH:MM"` 24-hour clock or `"off"`).
pub fn validate_brief_time(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("off") {
        return Ok("off".to_string());
    }
    let Some((hh, mm)) = trimmed.split_once(':') else {
        anyhow::bail!("invalid memory.brief_time `{raw}`: expected `HH:MM` or `off`");
    };
    if hh.len() != 2 || mm.len() != 2 {
        anyhow::bail!("invalid memory.brief_time `{raw}`: expected `HH:MM` or `off`");
    }
    let hour: u8 = hh
        .parse()
        .map_err(|_| anyhow::anyhow!("invalid hour in memory.brief_time `{raw}`"))?;
    let minute: u8 = mm
        .parse()
        .map_err(|_| anyhow::anyhow!("invalid minute in memory.brief_time `{raw}`"))?;
    if hour > 23 || minute > 59 {
        anyhow::bail!("out-of-range memory.brief_time `{raw}`: expected 00:00..=23:59 or `off`");
    }
    Ok(format!("{hour:02}:{minute:02}"))
}

/// Evaluate whether a daily morning brief is due right now in the user's local timezone.
///
/// Returns `Ok(Some(brief))` only when `brief_time` is enabled, local wall-clock time has
/// reached `brief_time`, today has not yet been briefed, and substantive updates or conflicts
/// exist. Returns `Ok(None)` when Alan should stay silent.
pub fn evaluate_morning_brief_for_local_now(
    memory_dir: &Path,
    brief_time: &str,
) -> Result<Option<PendingMorningBrief>> {
    let normalized = validate_brief_time(brief_time)?;
    let state = load_dream_state(memory_dir)?;
    let local_now = chrono::Local::now();
    let local_date = local_now.format("%Y-%m-%d").to_string();
    let local_hhmm = local_now.format("%H:%M").to_string();
    if !state.brief_due_for_local_time(&local_date, &local_hhmm, &normalized) {
        return Ok(None);
    }
    Ok(state.pending_brief)
}

/// Store-local lock file serializing `.dream-state.json` mutations (dream commits & brief dismissals).
pub(crate) const DREAM_LOCK_FILENAME: &str = ".dream.lock";

/// Acquire the store-local `.dream.lock` file lock.
///
/// When `blocking` is `false`, returns an error immediately if another writer holds the lock.
/// When `blocking` is `true`, waits until the current lock holder releases it.
pub(crate) fn acquire_dream_store_lock(memory_dir: &Path, blocking: bool) -> Result<File> {
    fs::create_dir_all(memory_dir)
        .with_context(|| format!("create memory directory {}", memory_dir.display()))?;
    let lock_path = memory_dir.join(DREAM_LOCK_FILENAME);
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .with_context(|| format!("open dream lock {}", lock_path.display()))?;
    #[cfg(unix)]
    if blocking {
        file.lock()
            .with_context(|| format!("lock {}", lock_path.display()))?;
    } else {
        match file.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => {
                bail!("another dreaming commit is already in progress")
            }
            Err(fs::TryLockError::Error(err)) => {
                return Err(err).with_context(|| format!("lock {}", lock_path.display()));
            }
        }
    }
    Ok(file)
}

/// Evaluate whether a daily morning brief is due right now and atomically consume it under
/// `.dream.lock` so concurrent dream commits or simultaneous startups cannot lose updates or
/// display the same brief twice.
pub fn consume_morning_brief_for_local_now(
    memory_dir: &Path,
    brief_time: &str,
) -> Result<Option<PendingMorningBrief>> {
    let normalized = validate_brief_time(brief_time)?;
    let _dream_lock = acquire_dream_store_lock(memory_dir, true)?;
    let mut state = load_dream_state(memory_dir)?;
    let local_now = chrono::Local::now();
    let local_date = local_now.format("%Y-%m-%d").to_string();
    let local_hhmm = local_now.format("%H:%M").to_string();
    if !state.brief_due_for_local_time(&local_date, &local_hhmm, &normalized) {
        return Ok(None);
    }
    let brief = state.pending_brief.clone();
    state.mark_brief_presented(local_date);
    save_dream_state_atomic(memory_dir, &state)?;
    Ok(brief)
}

/// Mark today's daily morning brief as presented or dismissed in `.dream-state.json`.
///
/// Serializes against concurrent dream commits via the store-local `.dream.lock` so neither
/// committed rollout watermarks nor brief acknowledgments can be clobbered.
/// Returns `Ok(true)` if a pending brief was cleared, or `Ok(false)` if none was pending.
pub fn dismiss_morning_brief_for_local_today(memory_dir: &Path) -> Result<bool> {
    let _dream_lock = acquire_dream_store_lock(memory_dir, true)?;
    let mut state = load_dream_state(memory_dir)?;
    let had_pending = state
        .pending_brief
        .as_ref()
        .is_some_and(PendingMorningBrief::has_substantive_content);
    let local_date = chrono::Local::now().format("%Y-%m-%d").to_string();
    state.mark_brief_presented(local_date);
    save_dream_state_atomic(memory_dir, &state)?;
    Ok(had_pending)
}

/// Load `.dream-state.json` from `memory_dir`, returning [`DreamState::default`] when absent.
pub fn load_dream_state(memory_dir: &Path) -> Result<DreamState> {
    let path = dream_state_path(memory_dir);
    if !path.exists() {
        return Ok(DreamState::default());
    }
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("read dream state {}", path.display()))?;
    let state: DreamState = serde_json::from_str(&raw)
        .with_context(|| format!("parse dream state {}", path.display()))?;
    Ok(state)
}

/// Atomically persist `.dream-state.json` using temp-file write + `sync_all` + rename.
pub fn save_dream_state_atomic(memory_dir: &Path, state: &DreamState) -> Result<()> {
    fs::create_dir_all(memory_dir)
        .with_context(|| format!("create memory directory {}", memory_dir.display()))?;
    let target = dream_state_path(memory_dir);
    let mut bytes = serde_json::to_vec_pretty(state).context("serialize dream state")?;
    bytes.push(b'\n');

    let mut temp = NamedTempFile::new_in(memory_dir)
        .with_context(|| format!("create temp dream state in {}", memory_dir.display()))?;
    temp.write_all(&bytes)
        .with_context(|| format!("write temp dream state for {}", target.display()))?;
    temp.as_file()
        .sync_all()
        .with_context(|| format!("sync temp dream state for {}", target.display()))?;
    temp.persist(&target)
        .map_err(|err| err.error)
        .with_context(|| format!("persist dream state to {}", target.display()))?;
    Ok(())
}

/// Export one finished rollout `.jsonl` file into a compact, secret-scrubbed labeled transcript.
///
/// Returns `Ok(None)` when the rollout is currently writer-locked by an active Agent Process
/// or contains no exportable user/assistant/tool records.
pub async fn export_finished_rollout(path: &Path) -> Result<Option<ExportedRollout>> {
    if is_rollout_writer_locked(path)? {
        return Ok(None);
    }
    let items = RolloutRecorder::load_history(path).await?;
    Ok(render_rollout_items(path, &items))
}

/// Discover finished rollouts recorded for the selected Memory Store.
/// Rollouts without an explicit binding remain available to manual history export.
///
/// Skips live writer-locked rollouts, rollouts already listed in `state.processed_rollout_ids`,
/// and rollouts older than `since` (when provided).
pub async fn discover_unconsolidated_rollouts(
    rollouts_dir: &Path,
    memory_dir: &Path,
    state: &DreamState,
    since: Option<DateTime<Utc>>,
    max_rollouts: usize,
) -> Result<Vec<ExportedRollout>> {
    if max_rollouts == 0 || !rollouts_dir.is_dir() {
        return Ok(Vec::new());
    }
    let processed: HashSet<&str> = state
        .processed_rollout_ids
        .iter()
        .map(String::as_str)
        .collect();

    let mut candidate_paths: Vec<(Option<DateTime<Utc>>, PathBuf)> = Vec::new();
    for entry in fs::read_dir(rollouts_dir)
        .with_context(|| format!("read rollouts directory {}", rollouts_dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() || !path.extension().is_some_and(|ext| ext == "jsonl") {
            continue;
        }
        let mtime = entry
            .metadata()
            .ok()
            .and_then(|meta| meta.modified().ok())
            .map(DateTime::<Utc>::from);
        if let (Some(cutoff), Some(modified)) = (since, mtime)
            && modified < cutoff
        {
            continue;
        }
        candidate_paths.push((mtime, path));
    }
    // Scan newest-first so `max_rollouts` stops after reading recent files rather than O(N) old history.
    candidate_paths.sort_by(|(a_mtime, a_path), (b_mtime, b_path)| {
        b_mtime.cmp(a_mtime).then_with(|| b_path.cmp(a_path))
    });

    let store_id = crate::rollout::memory_store_id(memory_dir);
    let mut exported = Vec::new();
    for (_, path) in candidate_paths {
        if exported.len() >= max_rollouts {
            break;
        }
        let Some(items) = sources::load_for_store(&path, &store_id).await? else {
            continue;
        };
        let Some(rollout) = render_rollout_items(&path, &items) else {
            continue;
        };
        if processed.contains(rollout.rollout_id.as_str()) {
            continue;
        }
        if let Some(cutoff) = since
            && let Some(started_at) = rollout
                .started_at
                .as_deref()
                .and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
                .map(|dt| dt.with_timezone(&Utc))
            && started_at < cutoff
        {
            continue;
        }
        exported.push(rollout);
    }

    Ok(exported)
}

pub(super) fn is_rollout_writer_locked(path: &Path) -> Result<bool> {
    #[cfg(unix)]
    {
        let file = File::open(path)
            .with_context(|| format!("open rollout {} for lock probe", path.display()))?;
        match file.try_lock_shared() {
            Ok(()) => Ok(false),
            Err(fs::TryLockError::WouldBlock) => Ok(true),
            Err(fs::TryLockError::Error(err)) => {
                Err(err).with_context(|| format!("probe rollout lock {}", path.display()))
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(false)
    }
}

fn render_rollout_items(path: &Path, items: &[RolloutItem]) -> Option<ExportedRollout> {
    let mut rollout_id = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("unknown-rollout")
        .to_string();
    let mut process_path = None;
    let mut started_at = None;
    let mut model = None;

    let mut blocks = Vec::new();
    let mut tool_call_count = 0usize;

    for item in items {
        match item {
            RolloutItem::AgentMachineMeta(meta) => {
                if !meta.rollout_id.trim().is_empty() {
                    rollout_id = meta.rollout_id.trim().to_string();
                }
                if !meta.process_path.trim().is_empty() {
                    process_path = Some(meta.process_path.trim().to_string());
                }
                if !meta.started_at.trim().is_empty() {
                    started_at = Some(meta.started_at.trim().to_string());
                }
                if !meta.model.trim().is_empty() {
                    model = Some(meta.model.trim().to_string());
                }
            }
            RolloutItem::Message(record) => {
                if let Some(block) = render_message_block(record) {
                    blocks.push(block);
                }
            }
            RolloutItem::ToolCall(record) => {
                tool_call_count += 1;
                blocks.push(render_tool_call_block(record));
            }
            RolloutItem::TapeBaseV1 { .. }
            | RolloutItem::TurnContext(_)
            | RolloutItem::CompactionAttempt(_)
            | RolloutItem::MemoryFlushAttempt(_)
            | RolloutItem::Compacted(_)
            | RolloutItem::Effect(_)
            | RolloutItem::Checkpoint(_)
            | RolloutItem::Event(_) => {}
        }
    }

    if blocks.is_empty() {
        return None;
    }

    let mut header = format!("SESSION {rollout_id}");
    if let Some(proc_path) = &process_path {
        header.push_str(&format!(" process={proc_path}"));
    }
    if let Some(ts) = &started_at {
        header.push_str(&format!(" started_at={ts}"));
    }
    if let Some(model_name) = &model {
        header.push_str(&format!(" model={model_name}"));
    }

    let mut rendered = redact_secret_tokens(&header);
    rendered.push_str("\n\n");
    rendered.push_str(&blocks.join("\n\n"));
    rendered.push('\n');

    Some(ExportedRollout {
        rollout_id,
        process_path,
        started_at,
        path: path.to_path_buf(),
        rendered_text: rendered,
        tool_call_count,
    })
}

fn render_message_block(record: &MessageRecord) -> Option<String> {
    let label = match record.role {
        RolloutMessageRole::User => "USER:".to_string(),
        RolloutMessageRole::Assistant => "AGENT:".to_string(),
        RolloutMessageRole::Tool => {
            let name = record.tool_name.as_deref().unwrap_or("tool");
            format!("TOOL RESULT ({name}):")
        }
        RolloutMessageRole::System
            if record.tool_name.as_deref() == Some("alan_arena")
                || record.content.as_deref().is_some_and(|text| {
                    text.contains(crate::runtime::executable_arena::ARENA_CONTRAST_RECORD_BEGIN)
                }) =>
        {
            "ARENA CONTRAST EVIDENCE:".to_string()
        }
        RolloutMessageRole::System | RolloutMessageRole::Context | RolloutMessageRole::Other(_) => {
            return None;
        }
    };

    let raw_text = if let Some(msg) = &record.message {
        msg.non_thinking_text_content()
    } else {
        record.content.clone().unwrap_or_default()
    };
    let trimmed = raw_text.trim();
    if trimmed.is_empty() {
        return None;
    }

    let scrubbed = redact_secret_tokens(trimmed);
    Some(format!("{label}\n{}", escape_reserved_lines(&scrubbed)))
}

pub(super) async fn collect_rollout_contrast_reflections(
    rollouts: &[ExportedRollout],
) -> Vec<DreamAnalyzedReflection> {
    let mut signals = Vec::new();
    for rollout in rollouts {
        if !rollout
            .rendered_text
            .contains(crate::runtime::executable_arena::ARENA_CONTRAST_RECORD_BEGIN)
        {
            continue;
        }
        let mut seen_keys = std::collections::BTreeSet::new();
        for signal in
            extract_arena_contrast_signals_from_text(&rollout.rollout_id, &rollout.rendered_text)
        {
            if seen_keys.insert(signal.pattern_key.clone()) {
                signals.push(signal);
            }
        }
    }
    signals
}

pub(super) fn render_pending_reflection_keys_section(
    disk_proposals: &[DreamReflectionProposal],
    prior_patches: &[DreamAnalysisPatch],
) -> String {
    use crate::runtime::executable_arena::validate_no_raw_host_path;
    use reflection_scripts::{
        normalize_pattern_key, sanitize_bounded_text, validate_reflection_target_path,
    };

    const MAX_HINTS: usize = 20;
    const MAX_SUMMARY_CHARS: usize = 120;
    const MAX_CONTEXT_CHARS: usize = 3_000;

    let mut lines = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut used_chars = 0usize;

    let mut push_hint = |kind: ReflectionTargetKind,
                         raw_path: &str,
                         raw_key: &str,
                         raw_summary: &str| {
        if lines.len() >= MAX_HINTS {
            return;
        }
        let Some(target_path) = validate_reflection_target_path(kind, raw_path) else {
            return;
        };
        if redact_secret_tokens(&target_path) != target_path
            || redact_secret_tokens(raw_key) != raw_key
            || validate_no_raw_host_path(raw_key).is_err()
        {
            return;
        }
        let pattern_key = normalize_pattern_key(raw_key);
        if pattern_key.is_empty() {
            return;
        }
        let summary =
            sanitize_bounded_text(raw_summary, MAX_SUMMARY_CHARS).replace(['\n', '\r'], " ");
        if validate_no_raw_host_path(&target_path).is_err()
            || validate_no_raw_host_path(&summary).is_err()
            || !seen.insert((kind, target_path.clone(), pattern_key.clone()))
        {
            return;
        }
        let kind_label = match kind {
            ReflectionTargetKind::SkillPatch => "skill_patch",
            ReflectionTargetKind::SkillDraft => "skill_draft",
            ReflectionTargetKind::UserPreference => "user_preference",
            ReflectionTargetKind::SystemDiagnostic => "system_diagnostic",
        };
        let line = if summary.is_empty() {
            format!("- [{kind_label}] target={target_path} pattern_key={pattern_key}")
        } else {
            format!("- [{kind_label}] target={target_path} pattern_key={pattern_key} — {summary}")
        };
        let line_chars = line.chars().count() + 1;
        if used_chars + line_chars <= MAX_CONTEXT_CHARS {
            used_chars += line_chars;
            lines.push(line);
        }
    };

    for p in disk_proposals {
        push_hint(p.target_kind, &p.target_path, &p.pattern_key, &p.summary);
    }
    for patch in prior_patches {
        for r in &patch.reflections {
            push_hint(r.target_kind, &r.target_path, &r.pattern_key, &r.summary);
        }
    }

    if lines.is_empty() {
        String::new()
    } else {
        format!(
            "\n\n<pending_reflection_patterns>\n{}\n</pending_reflection_patterns>",
            lines.join("\n")
        )
    }
}

fn render_tool_call_block(record: &ToolCallRecord) -> String {
    let args_raw = serde_json::to_string(&record.arguments).unwrap_or_default();
    let args = truncate_chars(&redact_secret_tokens(&args_raw), MAX_TOOL_PAYLOAD_CHARS);

    let result_raw = record
        .result_preview
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| serde_json::to_string(&record.result).unwrap_or_default());
    let result = truncate_chars(&redact_secret_tokens(&result_raw), MAX_TOOL_PAYLOAD_CHARS);
    let status = if record.success { "ok" } else { "error" };

    format!(
        "TOOL CALL {}:\n{}\n\nTOOL RESULT ({}) [{}]:\n{}",
        record.name,
        escape_reserved_lines(&args),
        record.name,
        status,
        escape_reserved_lines(&result)
    )
}

fn escape_reserved_lines(text: &str) -> String {
    text.lines()
        .map(|line| {
            if is_reserved_prefix(line) {
                format!(" {line}")
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_reserved_prefix(line: &str) -> bool {
    line.starts_with("SESSION ")
        || line.starts_with("USER:")
        || line.starts_with("AGENT:")
        || line.starts_with("TOOL CALL ")
        || line.starts_with("TOOL RESULT (")
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push_str("...[truncated]");
    out
}

pub(super) fn record_dream_failure_best_effort(memory_dir: &Path, error: &str) {
    if let Ok(_lock) = acquire_dream_store_lock(memory_dir, false)
        && let Ok(mut state) = load_dream_state(memory_dir)
    {
        state.record_dream_error(Utc::now(), error);
        let _ = save_dream_state_atomic(memory_dir, &state);
    }
}

#[cfg(test)]
#[path = "memory_dream_tests.rs"]
mod tests;
