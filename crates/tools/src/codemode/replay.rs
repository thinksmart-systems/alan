//! Zero-LLM, zero-live-mount, zero-network offline `Example` replay and structural diff runner.
//!
//! Executes baseline and draft async `aP` TypeScript `codemode` revisions inside the
//! identical ephemeral OS-confined native `nshs` TypeScript VM worker over an in-memory
//! read-only [`FixtureNamespace`], emitting deterministic JSON structural diffs.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use alan_agent_engine::tools::{ToolContext, ToolExecutionBinding, ToolExecutionObservations};
use alan_agent_engine::{Config, TrustPosture};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::CodemodeTool;
use super::fixture::{CodemodeExample, ExampleExpectation, ExampleInputGap, FixtureNamespace};
use super::limits::{CodemodeErrorCode, CodemodeLimits};
use super::manifest::{CodemodeEvaluationManifest, sha256_hex};

/// Current schema version for offline replay and diff reports.
pub(crate) const CODEMODE_REPLAY_SCHEMA_VERSION: u32 = 1;

/// Deterministic resource counters captured during one offline fixture replay.
///
/// Wall-clock `elapsed_ms` is intentionally excluded so repeated replay runs produce
/// byte-for-byte identical structural reports.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineReplayStats {
    /// Number of `aP` broker calls executed against `FixtureNamespace`.
    pub ap_calls: usize,
    /// Cumulative bytes read from `FixtureNamespace`.
    pub bytes_read: usize,
    /// Always `0` during offline replay (zero LLM inference).
    pub decisions_used: usize,
}

/// Deterministic outcome of executing one async `aP` TypeScript revision on one [`CodemodeExample`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OfflineReplayOutcome {
    /// Lowercase hex SHA-256 of the executed TypeScript revision.
    pub script_sha256: String,
    /// Whether execution succeeded cleanly.
    pub success: bool,
    /// Canonicalized JSON return value (object keys sorted for deterministic comparison).
    pub value: Value,
    /// Canonicalized preview-only proposals collected via `alan.propose(...)` (never dispatched).
    pub proposals: Vec<Value>,
    /// Bounded `alan.log` / `console.log` lines emitted during replay.
    pub logs: Vec<String>,
    /// True when output exceeded `max_output_bytes`.
    pub truncated: bool,
    /// Stable `CodemodeErrorCode` string on failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    /// Redacted diagnostic message on failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Optional remediation hint paired with `error_code`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
    /// Deterministic broker counters.
    pub stats: OfflineReplayStats,
    /// Compact evaluation manifest captured for this replay run (excluding `elapsed_ms` variance).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest: Option<CodemodeEvaluationManifest>,
}

/// Category of one structural JSON difference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JsonDiffKind {
    Added,
    Removed,
    Changed,
}

/// One deterministic structural difference between two JSON values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonDiffEntry {
    /// Canonical RFC 6901 JSON Pointer path (e.g. `""`, `"/items/0/priority"`).
    pub path: String,
    /// Structural change kind.
    pub kind: JsonDiffKind,
    /// Value in baseline / expected document (`None` when `Added`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<Value>,
    /// Value in draft / actual document (`None` when `Removed`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<Value>,
}

/// Deterministic comparison of one [`OfflineReplayOutcome`] against an attributed [`ExampleExpectation`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExpectationCheck {
    /// True iff status, expected `value`, and expected `proposals` all matched.
    pub matched: bool,
    /// Explicit attribution carried from [`ExampleExpectation::supplied_by`].
    pub supplied_by: String,
    /// Human-readable status mismatch when `success` or `error_code` diverged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_mismatch: Option<String>,
    /// Structural diffs between expected `value` and actual `value` (when `expectation.value` is set).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub value_diffs: Vec<JsonDiffEntry>,
    /// Structural diffs between expected `proposals` and actual `proposals` (when set).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proposal_diffs: Vec<JsonDiffEntry>,
}

/// Offline guarantees attested for every replay and diff report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineGuarantees {
    pub live_mounts: bool,
    pub network: bool,
    pub llm_inference: bool,
    pub live_mcp: bool,
    pub os_confined_worker: bool,
}

impl Default for OfflineGuarantees {
    fn default() -> Self {
        Self {
            live_mounts: false,
            network: false,
            llm_inference: false,
            live_mcp: false,
            os_confined_worker: true,
        }
    }
}

/// Single-revision replay result for one frozen [`CodemodeExample`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExampleReplayResult {
    /// Optional human-readable fixture name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub example_name: Option<String>,
    /// Canonical replay working directory.
    pub cwd: String,
    /// Number of frozen read-only files exposed through `FixtureNamespace`.
    pub input_count: usize,
    /// Explicit capture gaps carried by the fixture.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gaps: Vec<ExampleInputGap>,
    /// Replay execution outcome.
    pub outcome: OfflineReplayOutcome,
    /// Result of checking `outcome` against `example.expectation`.
    pub expectation_check: ExpectationCheck,
}

/// Summary counters across a single-revision replay report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodemodeReplaySummary {
    pub total_examples: usize,
    pub passed_expectations: usize,
    pub failed_expectations: usize,
    pub type_errors: usize,
    pub execution_failures: usize,
}

/// Complete offline replay report for one async `aP` TypeScript revision across examples.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CodemodeReplayReport {
    pub schema_version: u32,
    pub script_sha256: String,
    pub offline_guarantees: OfflineGuarantees,
    pub all_expectations_matched: bool,
    pub summary: CodemodeReplaySummary,
    pub examples: Vec<ExampleReplayResult>,
}

/// Side-by-side baseline vs. draft comparison on one frozen [`CodemodeExample`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExampleDiffResult {
    /// Optional human-readable fixture name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub example_name: Option<String>,
    /// Canonical replay working directory.
    pub cwd: String,
    /// Number of frozen files exposed via `FixtureNamespace`.
    pub input_count: usize,
    /// Explicit capture gaps recorded on the fixture.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gaps: Vec<ExampleInputGap>,
    /// True when status, value, proposals, logs, or diagnostics differ between baseline and draft.
    pub changed: bool,
    /// True when `baseline.success != draft.success` or `baseline.error_code != draft.error_code`.
    pub status_changed: bool,
    /// True when `baseline.logs != draft.logs`.
    pub logs_changed: bool,
    /// Structural JSON diffs comparing `baseline.value` -> `draft.value`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub value_diffs: Vec<JsonDiffEntry>,
    /// Structural JSON diffs comparing `baseline.proposals` -> `draft.proposals`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proposal_diffs: Vec<JsonDiffEntry>,
    /// Baseline execution outcome.
    pub baseline: OfflineReplayOutcome,
    /// Draft execution outcome.
    pub draft: OfflineReplayOutcome,
    /// Baseline check against the fixture's attributed expectation.
    pub baseline_expectation: ExpectationCheck,
    /// Draft check against the fixture's attributed expectation.
    pub draft_expectation: ExpectationCheck,
}

/// Aggregate summary counters for a baseline vs. draft [`CodemodeDiffReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodemodeDiffSummary {
    pub total_examples: usize,
    pub changed_examples: usize,
    pub baseline_passed_expectations: usize,
    pub draft_passed_expectations: usize,
    pub draft_type_errors: usize,
    pub draft_failures: usize,
}

/// Complete deterministic offline diff report comparing baseline and draft revisions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CodemodeDiffReport {
    pub schema_version: u32,
    pub baseline_sha256: String,
    pub draft_sha256: String,
    pub offline_guarantees: OfflineGuarantees,
    pub summary: CodemodeDiffSummary,
    pub examples: Vec<ExampleDiffResult>,
}

/// Execute one async `aP` TypeScript script offline against a frozen [`CodemodeExample`]
/// using the confined native `nshs` worker over [`FixtureNamespace`].
///
/// Guarantees: zero live mounts, zero network, zero live MCP, zero LLM inference.
pub(super) async fn replay_example(
    tool: &CodemodeTool,
    script: &str,
    example: &CodemodeExample,
    cancel: CancellationToken,
) -> Result<ExampleReplayResult> {
    example.validate()?;
    let fixture = FixtureNamespace::from_inputs(&example.inputs)?;
    let observations = Arc::new(Mutex::new(ToolExecutionObservations::default()));
    let binding = ToolExecutionBinding::awaiting_host_projection(
        PathBuf::from(&example.cwd),
        PathBuf::from("<fixture>/scratch"),
    );
    // Zero live mounts (no adapter), zero secrets, zero decision port (no LLM),
    // zero MCP port (no live MCP), mandatory OS confinement (Governed posture).
    let ctx = ToolContext::from_binding(binding, Arc::new(Config::default()))
        .with_namespace(0, fixture.transport())
        .with_observations(observations)
        .with_trust_posture(TrustPosture::Governed);

    let envelope = tool
        .execute_with_cancel(json!({ "code": script }), &ctx, cancel)
        .await?;
    let outcome = build_replay_outcome(script, envelope, ctx.codemode_evaluation_manifest());
    let expectation_check = check_expectation(&outcome, &example.expectation);

    Ok(ExampleReplayResult {
        example_name: example.name.clone(),
        cwd: example.cwd.clone(),
        input_count: fixture.file_count(),
        gaps: example.gaps.clone(),
        outcome,
        expectation_check,
    })
}

/// Replay one async `aP` TypeScript revision across one or more frozen [`CodemodeExample`]s.
pub(super) async fn replay_examples(
    tool: &CodemodeTool,
    script: &str,
    examples: &[CodemodeExample],
    cancel: CancellationToken,
) -> Result<CodemodeReplayReport> {
    anyhow::ensure!(
        !examples.is_empty(),
        "offline replay requires at least one example fixture"
    );
    let mut results = Vec::with_capacity(examples.len());
    for example in examples {
        results.push(replay_example(tool, script, example, cancel.child_token()).await?);
    }
    let passed_expectations = results
        .iter()
        .filter(|r| r.expectation_check.matched)
        .count();
    let type_errors = results
        .iter()
        .filter(|r| r.outcome.error_code.as_deref() == Some(CodemodeErrorCode::TypeError.as_str()))
        .count();
    let execution_failures = results.iter().filter(|r| !r.outcome.success).count();
    let summary = CodemodeReplaySummary {
        total_examples: results.len(),
        passed_expectations,
        failed_expectations: results.len().saturating_sub(passed_expectations),
        type_errors,
        execution_failures,
    };
    Ok(CodemodeReplayReport {
        schema_version: CODEMODE_REPLAY_SCHEMA_VERSION,
        script_sha256: sha256_hex(script.as_bytes()),
        offline_guarantees: OfflineGuarantees::default(),
        all_expectations_matched: summary.failed_expectations == 0,
        summary,
        examples: results,
    })
}

/// Compare baseline and draft async `aP` TypeScript revisions offline across frozen examples.
pub(super) async fn diff_revisions(
    tool: &CodemodeTool,
    baseline_script: &str,
    draft_script: &str,
    examples: &[CodemodeExample],
    cancel: CancellationToken,
) -> Result<CodemodeDiffReport> {
    anyhow::ensure!(
        !examples.is_empty(),
        "offline diff requires at least one example fixture"
    );
    let mut compared = Vec::with_capacity(examples.len());
    for example in examples {
        let base_run = replay_example(tool, baseline_script, example, cancel.child_token()).await?;
        let draft_run = replay_example(tool, draft_script, example, cancel.child_token()).await?;
        let value_diffs = diff_json_values(&base_run.outcome.value, &draft_run.outcome.value);
        let proposal_diffs = diff_json_values(
            &Value::Array(base_run.outcome.proposals.clone()),
            &Value::Array(draft_run.outcome.proposals.clone()),
        );
        let status_changed = base_run.outcome.success != draft_run.outcome.success
            || base_run.outcome.error_code != draft_run.outcome.error_code;
        let logs_changed = base_run.outcome.logs != draft_run.outcome.logs;
        let changed = status_changed
            || !value_diffs.is_empty()
            || !proposal_diffs.is_empty()
            || logs_changed
            || base_run.outcome.message != draft_run.outcome.message;
        compared.push(ExampleDiffResult {
            example_name: example.name.clone(),
            cwd: example.cwd.clone(),
            input_count: base_run.input_count,
            gaps: example.gaps.clone(),
            changed,
            status_changed,
            logs_changed,
            value_diffs,
            proposal_diffs,
            baseline: base_run.outcome,
            draft: draft_run.outcome,
            baseline_expectation: base_run.expectation_check,
            draft_expectation: draft_run.expectation_check,
        });
    }

    let changed_examples = compared.iter().filter(|e| e.changed).count();
    let baseline_passed_expectations = compared
        .iter()
        .filter(|e| e.baseline_expectation.matched)
        .count();
    let draft_passed_expectations = compared
        .iter()
        .filter(|e| e.draft_expectation.matched)
        .count();
    let draft_type_errors = compared
        .iter()
        .filter(|e| e.draft.error_code.as_deref() == Some(CodemodeErrorCode::TypeError.as_str()))
        .count();
    let draft_failures = compared.iter().filter(|e| !e.draft.success).count();

    Ok(CodemodeDiffReport {
        schema_version: CODEMODE_REPLAY_SCHEMA_VERSION,
        baseline_sha256: sha256_hex(baseline_script.as_bytes()),
        draft_sha256: sha256_hex(draft_script.as_bytes()),
        offline_guarantees: OfflineGuarantees::default(),
        summary: CodemodeDiffSummary {
            total_examples: compared.len(),
            changed_examples,
            baseline_passed_expectations,
            draft_passed_expectations,
            draft_type_errors,
            draft_failures,
        },
        examples: compared,
    })
}

/// Compute a deterministic, key-sorted structural JSON diff between `baseline` and `draft`.
fn diff_json_values(baseline: &Value, draft: &Value) -> Vec<JsonDiffEntry> {
    let mut base_sorted = baseline.clone();
    base_sorted.sort_all_objects();
    let mut draft_sorted = draft.clone();
    draft_sorted.sort_all_objects();
    let mut out = Vec::new();
    diff_recursive("", &base_sorted, &draft_sorted, &mut out);
    out
}

fn diff_recursive(path: &str, baseline: &Value, draft: &Value, out: &mut Vec<JsonDiffEntry>) {
    if baseline == draft {
        return;
    }
    match (baseline, draft) {
        (Value::Object(b_map), Value::Object(d_map)) => {
            let mut keys = BTreeSet::new();
            keys.extend(b_map.keys().map(String::as_str));
            keys.extend(d_map.keys().map(String::as_str));
            for key in keys {
                let child_path = format!("{path}/{}", escape_json_pointer(key));
                match (b_map.get(key), d_map.get(key)) {
                    (Some(b_val), Some(d_val)) => diff_recursive(&child_path, b_val, d_val, out),
                    (Some(b_val), None) => out.push(JsonDiffEntry {
                        path: child_path,
                        kind: JsonDiffKind::Removed,
                        baseline: Some(b_val.clone()),
                        draft: None,
                    }),
                    (None, Some(d_val)) => out.push(JsonDiffEntry {
                        path: child_path,
                        kind: JsonDiffKind::Added,
                        baseline: None,
                        draft: Some(d_val.clone()),
                    }),
                    (None, None) => {}
                }
            }
        }
        (Value::Array(b_arr), Value::Array(d_arr)) => {
            let max_len = b_arr.len().max(d_arr.len());
            for idx in 0..max_len {
                let child_path = format!("{path}/{idx}");
                match (b_arr.get(idx), d_arr.get(idx)) {
                    (Some(b_val), Some(d_val)) => diff_recursive(&child_path, b_val, d_val, out),
                    (Some(b_val), None) => out.push(JsonDiffEntry {
                        path: child_path,
                        kind: JsonDiffKind::Removed,
                        baseline: Some(b_val.clone()),
                        draft: None,
                    }),
                    (None, Some(d_val)) => out.push(JsonDiffEntry {
                        path: child_path,
                        kind: JsonDiffKind::Added,
                        baseline: None,
                        draft: Some(d_val.clone()),
                    }),
                    (None, None) => {}
                }
            }
        }
        _ => out.push(JsonDiffEntry {
            path: path.to_string(),
            kind: JsonDiffKind::Changed,
            baseline: Some(baseline.clone()),
            draft: Some(draft.clone()),
        }),
    }
}

fn escape_json_pointer(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

fn build_replay_outcome(
    script: &str,
    envelope: Value,
    raw_manifest: Option<Value>,
) -> OfflineReplayOutcome {
    let success = envelope
        .get("success")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut value = envelope.get("value").cloned().unwrap_or(Value::Null);
    value.sort_all_objects();
    let mut proposals: Vec<Value> = envelope
        .get("proposals")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for proposal in &mut proposals {
        proposal.sort_all_objects();
    }
    let logs: Vec<String> = envelope
        .get("logs")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let truncated = envelope
        .get("truncated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let error_code = envelope
        .get("error_code")
        .and_then(Value::as_str)
        .map(str::to_string);
    let message = envelope
        .get("message")
        .and_then(Value::as_str)
        .map(str::to_string);
    let remediation = envelope
        .get("remediation")
        .and_then(Value::as_str)
        .map(str::to_string);
    let stats_obj = envelope.get("stats");
    let stats = OfflineReplayStats {
        ap_calls: stats_obj
            .and_then(|s| s.get("ap_calls"))
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0),
        bytes_read: stats_obj
            .and_then(|s| s.get("bytes_read"))
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0),
        decisions_used: stats_obj
            .and_then(|s| s.get("decisions_used"))
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0),
    };
    let manifest = raw_manifest
        .and_then(|val| serde_json::from_value::<CodemodeEvaluationManifest>(val).ok())
        .map(|mut m| {
            // Normalize wall-clock timing to 0 for byte-deterministic offline reports.
            m.stats.elapsed_ms = 0;
            m
        });

    OfflineReplayOutcome {
        script_sha256: sha256_hex(script.as_bytes()),
        success,
        value,
        proposals,
        logs,
        truncated,
        error_code,
        message,
        remediation,
        stats,
        manifest,
    }
}

fn check_expectation(
    outcome: &OfflineReplayOutcome,
    expectation: &ExampleExpectation,
) -> ExpectationCheck {
    let status_mismatch = if outcome.success != expectation.expect_success {
        Some(format!(
            "expected success={}, got success={} (error_code={:?})",
            expectation.expect_success, outcome.success, outcome.error_code
        ))
    } else if !expectation.expect_success && outcome.error_code != expectation.error_code {
        Some(format!(
            "expected error_code={:?}, got {:?}",
            expectation.error_code, outcome.error_code
        ))
    } else {
        None
    };

    let value_diffs = match &expectation.value {
        Some(expected_val) => diff_json_values(expected_val, &outcome.value),
        None => Vec::new(),
    };
    let proposal_diffs = match &expectation.proposals {
        Some(expected_props) => diff_json_values(
            &Value::Array(expected_props.clone()),
            &Value::Array(outcome.proposals.clone()),
        ),
        None => Vec::new(),
    };
    let matched = status_mismatch.is_none() && value_diffs.is_empty() && proposal_diffs.is_empty();

    ExpectationCheck {
        matched,
        supplied_by: expectation.supplied_by.clone(),
        status_mismatch,
        value_diffs,
        proposal_diffs,
    }
}

/// Apply optional narrowing-only timeout/output bounds onto default offline replay limits.
pub fn offline_replay_limits(
    timeout_ms: Option<u64>,
    max_output_bytes: Option<usize>,
) -> CodemodeLimits {
    CodemodeLimits::default().apply_call_overrides(timeout_ms, max_output_bytes, None, Some(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structural_json_diff_is_deterministic_and_escapes_json_pointers() {
        let base = json!({
            "items": [
                { "id": "b", "priority": 2 },
                { "id": "a", "priority": 1 }
            ],
            "a/b~c": "old",
            "removed_key": true
        });
        let draft = json!({
            "items": [
                { "id": "a", "priority": 1 },
                { "id": "b", "priority": 2 },
                { "id": "c", "priority": 3 }
            ],
            "a/b~c": "new",
            "added_key": 42
        });
        let first = diff_json_values(&base, &draft);
        let second = diff_json_values(&base, &draft);
        assert_eq!(first, second);
        assert!(
            first
                .iter()
                .any(|d| d.path == "/a~1b~0c" && d.kind == JsonDiffKind::Changed)
        );
        assert!(
            first
                .iter()
                .any(|d| d.path == "/added_key" && d.kind == JsonDiffKind::Added)
        );
        assert!(
            first
                .iter()
                .any(|d| d.path == "/removed_key" && d.kind == JsonDiffKind::Removed)
        );
        assert!(
            first
                .iter()
                .any(|d| d.path == "/items/2" && d.kind == JsonDiffKind::Added)
        );
    }
}
