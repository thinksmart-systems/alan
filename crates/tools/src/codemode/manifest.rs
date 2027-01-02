//! Compact, redacted Action Evaluation Manifest for `codemode` executions.
//!
//! Captures the minimal durable metadata needed to trace any `codemode` Action back
//! to its exact TypeScript source hash, observed canonical `aP` input paths and bounded
//! metadata/revisions, taint provenance summary, proposal digests, and resource stats—
//! without ever duplicating raw file payloads or leaking secrets or Host backing paths.

use std::collections::BTreeMap;
use std::sync::Mutex;

use alan_agent_engine::tools::ToolContext;
use alan_agent_engine::{TaintSourceKind, classify_untrusted_mount_path, redact_secret_tokens};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::broker::BrokerStats;
use super::limits::CodemodeErrorCode;

/// Current schema version for [`CodemodeEvaluationManifest`].
pub(crate) const CODEMODE_MANIFEST_SCHEMA_VERSION: u32 = 1;

/// Hard upper bound on `observed_inputs` entries persisted in one Action manifest.
pub(crate) const MAX_MANIFEST_OBSERVED_INPUTS: usize = 128;

/// Hard upper bound on `taint_provenance` entries persisted in one Action manifest.
pub(crate) const MAX_MANIFEST_TAINT_PROVENANCE: usize = 32;

/// Execution mode recorded on a [`CodemodeEvaluationManifest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodemodeExecutionMode {
    /// Async TypeScript running against the Process `aP` namespace.
    AsyncAp,
    /// Pure synchronous TypeScript project file evaluated without namespace access.
    PureFile,
}

/// Bounded metadata for one canonical `aP` path actually opened by the Host broker.
///
/// Raw file bytes are never stored here; regular files carry only `stat_length` and
/// an optional content digest (`sha256:...`) or `qid:v<version>` revision marker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedInputManifest {
    /// Canonical `aP` namespace path (never a raw Host OS backing path).
    pub path: String,
    /// Node classification (`"file"`, `"directory"`, `"mcp_tool"`, etc.).
    pub kind: String,
    /// Observed byte length reported by `Stat` (for regular files).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stat_length: Option<u64>,
    /// Optional content digest (`sha256:<hex>`) for full reads or `qid:v<version>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision_or_digest: Option<String>,
}

/// Compact taint provenance entry recorded in an evaluation manifest.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ManifestTaintProvenance {
    /// Canonical taint source kind (e.g. `github_mount`, `third_party_mcp`).
    pub kind: String,
    /// Canonical untrusted namespace path or MCP tool name.
    pub source: String,
}

/// Compact content-addressed summary of one validated `alan.propose` action.
///
/// Keeps proposal payload bodies (which may contain sensitive file content) out of
/// the manifest while preserving exact index, kind, target, and canonical SHA-256 digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposalDigestSummary {
    /// Zero-based index of the proposal within the script's accepted batch.
    pub index: usize,
    /// Proposal kind (`edit_file`, `write_file`, or `mcp_call`).
    pub kind: String,
    /// Canonical target path (`edit_file`/`write_file`) or `mcp://<server>/<tool>`.
    pub target: String,
    /// Lowercase hex SHA-256 digest of the canonical validated proposal JSON.
    pub sha256: String,
}

/// Execution resource statistics recorded in a [`CodemodeEvaluationManifest`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodemodeManifestStats {
    /// Wall-clock duration in milliseconds.
    pub elapsed_ms: u64,
    /// Number of `aP` / read-only MCP broker calls executed.
    pub ap_calls: usize,
    /// Cumulative bytes read through the Host broker.
    pub bytes_read: usize,
    /// Number of `alan.llm.decide` System 1 evaluations completed.
    pub decisions_used: usize,
    /// Number of validated `alan.propose` actions emitted on clean completion.
    pub proposals_emitted: usize,
}

/// Compact, redacted Action Evaluation Manifest persisted alongside durable `codemode` evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodemodeEvaluationManifest {
    /// Manifest schema version (`1`).
    pub schema_version: u32,
    /// Execution path (`async_ap` or `pure_file`).
    pub mode: CodemodeExecutionMode,
    /// Lowercase hex SHA-256 digest of the exact TypeScript source bytes executed.
    pub script_sha256: String,
    /// Optional normalized canonical `aP` source reference (e.g. pure `file` path).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_ref: Option<String>,
    /// Initial canonical `aP` working directory for this invocation.
    pub cwd: String,
    /// Whether the script completed cleanly without error.
    pub success: bool,
    /// Machine-readable `CodemodeErrorCode` when `success` is `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    /// Bounded, deterministically sorted list of canonical `aP` inputs opened by the broker.
    #[serde(default)]
    pub observed_inputs: Vec<ObservedInputManifest>,
    /// True when more than 128 distinct inputs were observed and the list was capped.
    #[serde(default, skip_serializing_if = "is_false")]
    pub observed_inputs_truncated: bool,
    /// Whether this invocation observed any untrusted mount or third-party MCP source.
    pub tainted: bool,
    /// Compact deduplicated taint provenance list derived from `ToolExecutionObservations`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub taint_provenance: Vec<ManifestTaintProvenance>,
    /// Digests of validated proposals emitted on clean completion (empty on abort/failure).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proposal_digests: Vec<ProposalDigestSummary>,
    /// Resource and call statistics for this invocation.
    pub stats: CodemodeManifestStats,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Lowercase 64-character hex SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[derive(Default)]
struct ObservedInputState {
    entries: BTreeMap<String, ObservedInputManifest>,
    truncated: bool,
}

/// Thread-safe bounded ledger collecting canonical `aP` input metadata inside the Host broker.
#[derive(Default)]
pub(super) struct ObservedInputLedger {
    state: Mutex<ObservedInputState>,
}

impl ObservedInputLedger {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Record or refine one canonical `aP` path opened by the broker.
    ///
    /// Upgrades `qid:v...` markers to `sha256:...` when a full file read later observes
    /// the same path, while keeping the entry count bounded at [`MAX_MANIFEST_OBSERVED_INPUTS`].
    pub(super) fn record(
        &self,
        path: impl Into<String>,
        kind: impl Into<String>,
        stat_length: Option<u64>,
        revision_or_digest: Option<String>,
    ) {
        let path = path.into();
        if path.is_empty() {
            return;
        }
        let kind = kind.into();
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(existing) = guard.entries.get_mut(&path) {
            if existing.kind == "unknown" && kind != "unknown" {
                existing.kind = kind;
            }
            if stat_length.is_some() {
                existing.stat_length = stat_length;
            }
            if let Some(rev) = revision_or_digest {
                let replace = existing.revision_or_digest.is_none()
                    || (rev.starts_with("sha256:")
                        && !existing
                            .revision_or_digest
                            .as_deref()
                            .is_some_and(|cur| cur.starts_with("sha256:")));
                if replace {
                    existing.revision_or_digest = Some(rev);
                }
            }
            return;
        }
        if guard.entries.len() >= MAX_MANIFEST_OBSERVED_INPUTS {
            guard.truncated = true;
            return;
        }
        guard.entries.insert(
            path.clone(),
            ObservedInputManifest {
                path,
                kind,
                stat_length,
                revision_or_digest,
            },
        );
    }

    pub(super) fn snapshot(&self) -> (Vec<ObservedInputManifest>, bool) {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (guard.entries.values().cloned().collect(), guard.truncated)
    }
}

/// Build a compact, projected, secret-redacted [`CodemodeEvaluationManifest`] for one run.
#[allow(
    clippy::too_many_arguments,
    reason = "manifest builder directly aggregates script identity, broker ledger, proposals, and stats"
)]
pub(super) fn build_evaluation_manifest(
    ctx: &ToolContext,
    mode: CodemodeExecutionMode,
    script_sha256: String,
    source_ref: Option<String>,
    cwd: String,
    success: bool,
    error_code: Option<CodemodeErrorCode>,
    observed_inputs_ledger: &ObservedInputLedger,
    proposals: &[Value],
    elapsed_ms: u64,
    stats: BrokerStats,
) -> CodemodeEvaluationManifest {
    let (mut observed_inputs, observed_inputs_truncated) = observed_inputs_ledger.snapshot();
    for entry in &mut observed_inputs {
        entry.path = redact_and_project_text(ctx, &entry.path);
    }

    let mut taint_provenance = collect_manifest_taint_provenance(ctx);
    for item in &mut taint_provenance {
        item.source = redact_and_project_text(ctx, &item.source);
    }
    let tainted = !taint_provenance.is_empty();

    let proposal_digests: Vec<ProposalDigestSummary> = proposals
        .iter()
        .enumerate()
        .map(|(index, proposal)| summarize_proposal(ctx, index, proposal))
        .collect();

    CodemodeEvaluationManifest {
        schema_version: CODEMODE_MANIFEST_SCHEMA_VERSION,
        mode,
        script_sha256,
        source_ref: source_ref.map(|src| redact_and_project_text(ctx, &src)),
        cwd: redact_and_project_text(ctx, &cwd),
        success,
        error_code: error_code.map(|code| code.as_str().to_string()),
        observed_inputs,
        observed_inputs_truncated,
        tainted,
        taint_provenance,
        proposal_digests,
        stats: CodemodeManifestStats {
            elapsed_ms,
            ap_calls: stats.ap_calls,
            bytes_read: stats.bytes_read,
            decisions_used: stats.decisions_used,
            proposals_emitted: proposals.len(),
        },
    }
}

fn summarize_proposal(ctx: &ToolContext, index: usize, proposal: &Value) -> ProposalDigestSummary {
    let kind = proposal
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    let raw_target = match kind.as_str() {
        "edit_file" | "write_file" => proposal
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        "mcp_call" => {
            let server = proposal
                .get("server")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let tool = proposal
                .get("tool")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            format!("mcp://{server}/{tool}")
        }
        _ => String::new(),
    };
    let mut canonical = proposal.clone();
    canonical.sort_all_objects();
    let encoded = serde_json::to_vec(&canonical).unwrap_or_default();
    ProposalDigestSummary {
        index,
        kind,
        target: redact_and_project_text(ctx, &raw_target),
        sha256: sha256_hex(&encoded),
    }
}

fn collect_manifest_taint_provenance(ctx: &ToolContext) -> Vec<ManifestTaintProvenance> {
    let mut unique = Vec::new();
    let mut push = |kind: TaintSourceKind, source: String| {
        let entry = ManifestTaintProvenance {
            kind: kind.as_str().to_string(),
            source,
        };
        if !unique.contains(&entry) && unique.len() < MAX_MANIFEST_TAINT_PROVENANCE {
            unique.push(entry);
        }
    };
    for mcp_call in ctx.observed_mcp_calls() {
        let trimmed = mcp_call.trim();
        if !trimmed.is_empty() {
            push(TaintSourceKind::ThirdPartyMcp, trimmed.to_string());
        }
    }
    for path in ctx.observed_read_paths() {
        if let Some((kind, normalized)) = classify_untrusted_mount_path(&path) {
            push(kind, normalized);
        }
    }
    unique.sort();
    unique
}

fn redact_and_project_text(ctx: &ToolContext, text: &str) -> String {
    let projected = ctx.project_text(text);
    redact_secret_tokens(&projected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alan_agent_engine::Config;
    use alan_agent_engine::tools::{ToolExecutionBinding, ToolExecutionObservations};
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    fn test_ctx() -> ToolContext {
        let binding = ToolExecutionBinding::awaiting_host_projection(
            PathBuf::from("/mnt/project"),
            PathBuf::from("<temp>/scratch"),
        );
        ToolContext::from_binding(binding, Arc::new(Config::default()))
            .with_observations(Arc::new(Mutex::new(ToolExecutionObservations::default())))
    }

    #[test]
    fn ledger_deduplicates_upgrades_qid_to_sha256_and_bounds_entries() {
        let ledger = ObservedInputLedger::new();
        ledger.record(
            "/mnt/project/a.txt",
            "file",
            Some(12),
            Some("qid:v1".to_string()),
        );
        ledger.record(
            "/mnt/project/a.txt",
            "file",
            Some(12),
            Some(format!("sha256:{}", sha256_hex(b"hello world!"))),
        );
        for idx in 0..(MAX_MANIFEST_OBSERVED_INPUTS + 10) {
            ledger.record(
                format!("/mnt/project/f-{idx:03}.txt"),
                "file",
                Some(4),
                None,
            );
        }
        let (items, truncated) = ledger.snapshot();
        assert!(truncated);
        assert_eq!(items.len(), MAX_MANIFEST_OBSERVED_INPUTS);
        let first = &items[0];
        assert_eq!(first.path, "/mnt/project/a.txt");
        assert!(
            first
                .revision_or_digest
                .as_deref()
                .is_some_and(|r| r.starts_with("sha256:"))
        );
    }

    #[test]
    fn manifest_summarizes_proposals_by_digest_without_leaking_payload_bodies() {
        let ctx = test_ctx();
        ctx.record_observed_read_path("/mnt/github/org/repo/issues/42");
        ctx.record_observed_mcp_call("mcp_docs_search");
        let ledger = ObservedInputLedger::new();
        ledger.record(
            "/mnt/project/config.json",
            "file",
            Some(64),
            Some(format!("sha256:{}", sha256_hex(b"secret payload"))),
        );

        let proposals = vec![json!({
            "kind": "write_file",
            "path": "/mnt/project/out.txt",
            "content": "TOP_SECRET_VALUE sk-1234567890abcdef"
        })];
        let manifest = build_evaluation_manifest(
            &ctx,
            CodemodeExecutionMode::AsyncAp,
            sha256_hex(b"return 1;"),
            None,
            "/mnt/project".to_string(),
            true,
            None,
            &ledger,
            &proposals,
            15,
            BrokerStats {
                ap_calls: 2,
                bytes_read: 64,
                decisions_used: 1,
            },
        );
        let serialized = serde_json::to_string(&manifest).expect("serialize manifest");
        assert!(!serialized.contains("TOP_SECRET_VALUE"));
        assert!(!serialized.contains("sk-1234567890abcdef"));
        assert!(manifest.tainted);
        assert_eq!(manifest.taint_provenance.len(), 2);
        assert_eq!(manifest.proposal_digests.len(), 1);
        assert_eq!(manifest.proposal_digests[0].kind, "write_file");
        assert_eq!(manifest.proposal_digests[0].target, "/mnt/project/out.txt");
        assert_eq!(manifest.proposal_digests[0].sha256.len(), 64);
        assert_eq!(manifest.stats.proposals_emitted, 1);
        assert_eq!(manifest.stats.decisions_used, 1);
    }
}
