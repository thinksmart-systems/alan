//! Contrastive probe profiles (`INV` vs `DOM`, default `k = 1`), explicit
//! `KEEP_BASE` verdicts, and secret-scrubbed, host-path-free
//! [`ArenaContrastRecord`] rollout evidence helpers.

use serde::{Deserialize, Serialize};

use super::orchestrator::ArenaCandidateOutcome;
use super::specs::{ArenaContenderRequest, ExecutableArenaRequest};
use super::{
    ArenaMode, DEFAULT_MAX_EXECUTABLE_ARENA_CONTENDERS, ExecutableArenaError,
    validate_no_raw_host_path,
};
use crate::evidence::redact_secret_tokens;
use crate::rollout::{RolloutMessageRole, RolloutRecorder};

/// Current schema version for [`ArenaContrastRecord`].
pub const ARENA_CONTRAST_RECORD_VERSION: u8 = 1;
/// Opening delimiter for an [`ArenaContrastRecord`] embedded in Rollout text.
pub const ARENA_CONTRAST_RECORD_BEGIN: &str = "<!-- ALAN_ARENA_CONTRAST_RECORD_V1 -->";
/// Closing delimiter for an [`ArenaContrastRecord`] embedded in Rollout text.
pub const ARENA_CONTRAST_RECORD_END: &str = "<!-- END_ALAN_ARENA_CONTRAST_RECORD_V1 -->";

const MAX_BASELINE_SUMMARY_CHARS: usize = 240;

/// Orthogonal framing axis for contrastive `alan-arena` probing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArenaProbeDimension {
    /// Procedure, tool use, and verification discipline (`INV`).
    Inv,
    /// Domain contract and practitioner knowledge (`DOM`).
    Dom,
}

impl ArenaProbeDimension {
    /// Stable wire string representation (`"inv"` or `"dom"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inv => "inv",
            Self::Dom => "dom",
        }
    }
}

/// Opt-in contrastive probe configuration for `alan-arena`.
///
/// Defaults to `k = 1` (`iterations = 1`) pairing orthogonal `inv` (procedure)
/// and `dom` (domain) contenders against `base_branch_id`, still bounded by
/// `max_contenders <= 4`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArenaProbeProfile {
    /// Number of probe iterations (`1` for the initial `k = 1` scope).
    #[serde(default = "default_probe_iterations")]
    pub iterations: usize,
    /// Ordered orthogonal probe dimensions (defaults to `[Inv, Dom]`).
    #[serde(default = "default_probe_dimensions")]
    pub dimensions: Vec<ArenaProbeDimension>,
    /// Optional compact baseline summary recorded into [`ArenaContrastRecord`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_summary: Option<String>,
}

const fn default_probe_iterations() -> usize {
    1
}

fn default_probe_dimensions() -> Vec<ArenaProbeDimension> {
    vec![ArenaProbeDimension::Inv, ArenaProbeDimension::Dom]
}

impl Default for ArenaProbeProfile {
    fn default() -> Self {
        Self::default_k1()
    }
}

impl ArenaProbeProfile {
    /// Good-enough default `k = 1` contrastive probe (`inv` vs `dom`).
    pub fn default_k1() -> Self {
        Self {
            iterations: 1,
            dimensions: default_probe_dimensions(),
            baseline_summary: None,
        }
    }

    /// Attach a host-path-free baseline summary for rollout contrast evidence.
    pub fn with_baseline_summary(mut self, summary: impl Into<String>) -> Self {
        self.baseline_summary = Some(summary.into());
        self
    }

    /// Validate probe bounds against `max_contenders` and Host-path hygiene.
    pub fn validate(&self, max_contenders: usize) -> Result<(), ExecutableArenaError> {
        if self.iterations != 1 {
            return Err(ExecutableArenaError::InvalidConfiguration(format!(
                "contrastive probe iterations must be 1 (k = 1 initial scope), got {}",
                self.iterations
            )));
        }
        if self.dimensions.len() < 2 {
            return Err(ExecutableArenaError::InvalidConfiguration(
                "contrastive probe requires at least 2 dimensions (e.g. inv and dom)".to_string(),
            ));
        }
        let cap = max_contenders.min(DEFAULT_MAX_EXECUTABLE_ARENA_CONTENDERS);
        if self.dimensions.len() > cap {
            return Err(ExecutableArenaError::InvalidConfiguration(format!(
                "contrastive probe dimension count {} exceeds max_contenders {cap}",
                self.dimensions.len()
            )));
        }
        if let Some(summary) = self.baseline_summary.as_deref() {
            validate_no_raw_host_path(summary)?;
        }
        Ok(())
    }

    /// Materialize default bounded contenders when `ExecutableArenaRequest::contenders` is empty.
    pub fn build_default_contenders(
        &self,
        base_branch_id: &str,
        problem_statement: &str,
        acceptance_criteria: &str,
    ) -> Vec<ArenaContenderRequest> {
        let mut counts = [0usize; 2];
        self.dimensions
            .iter()
            .map(|&dimension| {
                let slot = match dimension {
                    ArenaProbeDimension::Inv => 0,
                    ArenaProbeDimension::Dom => 1,
                };
                counts[slot] += 1;
                let suffix = if counts[slot] == 1 {
                    dimension.as_str().to_string()
                } else {
                    format!("{}-{}", dimension.as_str(), counts[slot])
                };
                let framing = match dimension {
                    ArenaProbeDimension::Inv => {
                        "INV (Procedure / Tool Use / Verification) contender: focus on execution \
                         discipline, deterministic verification checks, minimal scoped edits, and \
                         avoiding mechanical workflow errors relative to the base branch."
                    }
                    ArenaProbeDimension::Dom => {
                        "DOM (Domain Contract / Practitioner Knowledge) contender: focus on \
                         domain invariants, edge-case semantics, interface contracts, and \
                         architectural correctness relative to the base branch."
                    }
                };
                ArenaContenderRequest {
                    candidate_id: format!("probe-{suffix}"),
                    role: format!("arena-contender-{suffix}"),
                    model: None,
                    task: format!(
                        "{framing}\nBase branch: `{base_branch_id}`.\n\
                         Target problem: {problem_statement}\n\
                         Verify against acceptance criteria: {acceptance_criteria}"
                    ),
                    timeout_secs: None,
                    dimension: Some(dimension),
                }
            })
            .collect()
    }
}

/// Explicit adjudication verdict returned by the independent `read_only` Verifier.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArenaVerdictKind {
    /// Adopt a single winning contender candidate.
    #[default]
    SelectCandidate,
    /// Reject all contenders and keep the recorded base branch unchanged (`KEEP_BASE`).
    KeepBase,
    /// Synthesize guidance across contenders without blind single-candidate promotion.
    ComposeGuidance,
}

impl ArenaVerdictKind {
    /// Stable wire string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SelectCandidate => "select_candidate",
            Self::KeepBase => "keep_base",
            Self::ComposeGuidance => "compose_guidance",
        }
    }
}

/// Per-contender behavioral summary stored inside [`ArenaContrastRecord`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArenaContrastContender {
    pub candidate_id: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimension: Option<ArenaProbeDimension>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verifier_summary: Option<String>,
    pub selected: bool,
    pub discarded: bool,
}

/// Secret-scrubbed, host-path-free behavioral contrast summary emitted by
/// `executable_arena` into standard Rollout evidence for read-only Dream ingestion.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArenaContrastRecord {
    pub version: u8,
    pub mode: ArenaMode,
    pub base_branch_id: String,
    pub baseline_summary: String,
    pub verdict: ArenaVerdictKind,
    pub kept_base: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_candidate_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verifier_rationale: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workstream: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollout_ref: Option<String>,
    pub contenders: Vec<ArenaContrastContender>,
}

impl ArenaContrastRecord {
    /// Build, secret-scrub, and Host-path-validate a contrast record from a completed bakeoff.
    pub fn from_bakeoff(
        request: &ExecutableArenaRequest,
        verdict: ArenaVerdictKind,
        selected_candidate_id: Option<&str>,
        verifier_rationale: Option<&str>,
        candidates: &[ArenaCandidateOutcome],
    ) -> Result<Self, ExecutableArenaError> {
        let baseline_summary = request
            .probe_profile
            .as_ref()
            .and_then(|profile| profile.baseline_summary.as_deref())
            .map(str::trim)
            .filter(|summary| !summary.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| truncate_summary(&request.problem_statement));

        let contenders = candidates
            .iter()
            .map(|candidate| ArenaContrastContender {
                candidate_id: candidate.candidate_id.clone(),
                role: candidate.role.clone(),
                dimension: candidate.dimension,
                model: candidate.model.clone(),
                diff_summary: candidate.diff_summary.clone(),
                checks_summary: candidate.checks_summary.clone(),
                score: candidate.score,
                verifier_summary: candidate.verifier_summary.clone(),
                selected: candidate.selected,
                discarded: candidate.discarded,
            })
            .collect();

        Self {
            version: ARENA_CONTRAST_RECORD_VERSION,
            mode: request.mode,
            base_branch_id: request.base_branch_id.clone(),
            baseline_summary,
            verdict,
            kept_base: verdict == ArenaVerdictKind::KeepBase,
            selected_candidate_id: selected_candidate_id.map(ToOwned::to_owned),
            verifier_rationale: verifier_rationale.map(ToOwned::to_owned),
            workstream: request.workstream.clone(),
            rollout_ref: request.rollout_ref.clone(),
            contenders,
        }
        .validate_and_scrub()
    }

    /// Scrub secret tokens from all text fields and fail closed if any raw Host path is present.
    pub fn validate_and_scrub(mut self) -> Result<Self, ExecutableArenaError> {
        if self.version != ARENA_CONTRAST_RECORD_VERSION {
            return Err(ExecutableArenaError::InvalidConfiguration(format!(
                "unsupported ArenaContrastRecord version {}",
                self.version
            )));
        }
        if self.contenders.is_empty() {
            return Err(ExecutableArenaError::InvalidConfiguration(
                "ArenaContrastRecord requires at least one contender".to_string(),
            ));
        }

        self.base_branch_id = scrub_and_check(&self.base_branch_id)?;
        self.baseline_summary = scrub_and_check(&self.baseline_summary)?;
        self.selected_candidate_id = scrub_and_check_opt(self.selected_candidate_id)?;
        self.verifier_rationale = scrub_and_check_opt(self.verifier_rationale)?;
        self.workstream = scrub_and_check_opt(self.workstream)?;
        self.rollout_ref = scrub_and_check_opt(self.rollout_ref)?;

        for contender in &mut self.contenders {
            contender.candidate_id = scrub_and_check(&contender.candidate_id)?;
            contender.role = scrub_and_check(&contender.role)?;
            contender.model = scrub_and_check_opt(contender.model.take())?;
            contender.diff_summary = scrub_and_check_opt(contender.diff_summary.take())?;
            contender.checks_summary = scrub_and_check_opt(contender.checks_summary.take())?;
            contender.verifier_summary = scrub_and_check_opt(contender.verifier_summary.take())?;
        }

        Ok(self)
    }

    /// Format this record as a delimited JSON block suitable for standard Rollout evidence.
    pub fn to_rollout_evidence_text(&self) -> Result<String, ExecutableArenaError> {
        let scrubbed = self.clone().validate_and_scrub()?;
        let payload = serde_json::to_string(&scrubbed).map_err(|err| {
            ExecutableArenaError::ExecutionFailed(format!(
                "failed to serialize ArenaContrastRecord: {err}"
            ))
        })?;
        Ok(format!(
            "{ARENA_CONTRAST_RECORD_BEGIN}\n{payload}\n{ARENA_CONTRAST_RECORD_END}"
        ))
    }

    /// Persist this scrubbed contrast record into a [`RolloutRecorder`] as a system
    /// evidence message so offline `Memory Dream` consolidation can ingest it read-only.
    pub async fn persist_to_rollout(
        &self,
        recorder: &RolloutRecorder,
    ) -> Result<(), ExecutableArenaError> {
        let evidence_text = self.to_rollout_evidence_text()?;
        recorder
            .record_message(
                RolloutMessageRole::System,
                Some(evidence_text.as_str()),
                Some("alan_arena"),
            )
            .await
            .map_err(|err| {
                ExecutableArenaError::ExecutionFailed(format!(
                    "failed to persist ArenaContrastRecord to rollout evidence: {err}"
                ))
            })
    }

    /// Strictly parse a single delimited [`ArenaContrastRecord`] block from rollout text.
    pub fn parse_rollout_evidence_block(text: &str) -> Result<Self, ExecutableArenaError> {
        let start = text.find(ARENA_CONTRAST_RECORD_BEGIN).ok_or_else(|| {
            ExecutableArenaError::InvalidConfiguration(
                "missing ALAN_ARENA_CONTRAST_RECORD_V1 start marker".to_string(),
            )
        })?;
        let after_start = &text[start + ARENA_CONTRAST_RECORD_BEGIN.len()..];
        let end = after_start.find(ARENA_CONTRAST_RECORD_END).ok_or_else(|| {
            ExecutableArenaError::InvalidConfiguration(
                "missing ALAN_ARENA_CONTRAST_RECORD_V1 end marker".to_string(),
            )
        })?;
        let json_body = after_start[..end].trim();
        let record: Self = serde_json::from_str(json_body).map_err(|err| {
            ExecutableArenaError::InvalidConfiguration(format!(
                "invalid ArenaContrastRecord JSON: {err}"
            ))
        })?;
        record.validate_and_scrub()
    }

    /// Deterministically extract all valid, host-path-free contrast records from rollout text.
    ///
    /// Invalid or host-path-violating blocks are ignored so untrusted rollout data never
    /// crashes offline `Memory Dream` ingestion.
    pub fn extract_from_rollout_text(text: &str) -> Vec<Self> {
        let mut records = Vec::new();
        let mut cursor = text;
        while let Some(start) = cursor.find(ARENA_CONTRAST_RECORD_BEGIN) {
            let after_start = &cursor[start + ARENA_CONTRAST_RECORD_BEGIN.len()..];
            let Some(end) = after_start.find(ARENA_CONTRAST_RECORD_END) else {
                break;
            };
            let json_body = after_start[..end].trim();
            if let Ok(record) = serde_json::from_str::<Self>(json_body)
                && let Ok(validated) = record.validate_and_scrub()
            {
                records.push(validated);
            }
            cursor = &after_start[end + ARENA_CONTRAST_RECORD_END.len()..];
        }
        records
    }
}

fn scrub_and_check(value: &str) -> Result<String, ExecutableArenaError> {
    validate_no_raw_host_path(value)?;
    let scrubbed = redact_secret_tokens(value);
    validate_no_raw_host_path(&scrubbed)?;
    Ok(scrubbed)
}

fn scrub_and_check_opt(value: Option<String>) -> Result<Option<String>, ExecutableArenaError> {
    match value {
        Some(text) => Ok(Some(scrub_and_check(&text)?)),
        None => Ok(None),
    }
}

fn truncate_summary(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= MAX_BASELINE_SUMMARY_CHARS {
        return trimmed.to_string();
    }
    let truncated: String = trimmed.chars().take(MAX_BASELINE_SUMMARY_CHARS).collect();
    format!("{truncated}...")
}
