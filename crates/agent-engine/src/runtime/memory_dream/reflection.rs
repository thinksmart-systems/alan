//! Proposal-only cross-rollout behavioral reflection for offline Memory Dreaming.
//!
//! Phase 1 (Read-Only Detection): extracts and aggregates recurring workflow
//! friction across distinct finished rollouts, scrubs secrets, validates safe
//! relative target paths, and persists inert JSON proposals under
//! `<memory_dir>/proposals/reflections/` without ever mutating `SKILL.md`,
//! `USER.md`, or built-in runtime prompts.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::evidence::redact_secret_tokens;
use crate::rollout::RolloutItem;
use crate::rollout::decision_point_eval::{DecisionPointKind, extract_decision_points};

/// Minimum number of distinct finished rollouts required before a recurring
/// behavioral friction pattern emits a reflection proposal.
pub const DEFAULT_REFLECTION_MIN_ROLLOUTS: usize = 2;

/// Store-relative directory where inert reflection proposals are written.
pub const REFLECTION_PROPOSALS_DIR: &str = "proposals/reflections";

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
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("create reflection proposals dir {}", dir.display()))?;

    let mut written = Vec::with_capacity(proposals.len());
    for proposal in proposals {
        let filename = format!("{}.json", proposal.id);
        let dest = dir.join(&filename);
        let tmp = dir.join(format!(".{filename}.{}.tmp", uuid::Uuid::new_v4()));
        let payload = serde_json::to_string_pretty(proposal)
            .with_context(|| format!("serialize reflection proposal {}", proposal.id))?;
        std::fs::write(&tmp, payload)
            .with_context(|| format!("write temp reflection proposal {}", tmp.display()))?;
        std::fs::rename(&tmp, &dest)
            .with_context(|| format!("commit reflection proposal {}", dest.display()))?;
        written.push(dest);
    }
    Ok(written)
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
mod tests {
    use super::*;
    use crate::rollout::{MessageRecord, RolloutMessageRole};
    use crate::tape::{ContentPart, Message, ToolRequest, ToolResponse};
    use serde_json::json;

    #[test]
    fn suppresses_single_rollout_failures_even_when_repeated_in_same_session() {
        let candidates = vec![
            DreamAnalyzedReflection {
                target_kind: ReflectionTargetKind::SkillPatch,
                target_path: "skills/tm/SKILL.md".to_string(),
                pattern_key: "missing-fmt-check".to_string(),
                summary: "Forgot cargo fmt before pushing".to_string(),
                evidence_rollout: "rollout-1".to_string(),
                unified_diff: Some("+Run cargo fmt --check".to_string()),
            },
            DreamAnalyzedReflection {
                target_kind: ReflectionTargetKind::SkillPatch,
                target_path: "skills/tm/SKILL.md".to_string(),
                pattern_key: "missing-fmt-check".to_string(),
                summary: "Forgot cargo fmt again in same rollout".to_string(),
                evidence_rollout: "rollout-1".to_string(),
                unified_diff: None,
            },
        ];

        let proposals =
            aggregate_recurring_reflections(&candidates, DEFAULT_REFLECTION_MIN_ROLLOUTS);
        assert!(proposals.is_empty());
    }

    #[test]
    fn aggregates_multi_rollout_reflections_scrubs_secrets_and_rejects_traversal() {
        let candidates = vec![
            DreamAnalyzedReflection {
                target_kind: ReflectionTargetKind::SkillPatch,
                target_path: "skills/tm/SKILL.md".to_string(),
                pattern_key: "Missing Fmt Check".to_string(),
                summary: "Forgot fmt with token sk-1234567890abcdefghijklmnop".to_string(),
                evidence_rollout: "rollout-1".to_string(),
                unified_diff: Some("+Run cargo fmt --check".to_string()),
            },
            DreamAnalyzedReflection {
                target_kind: ReflectionTargetKind::SkillPatch,
                target_path: "skills/tm/SKILL.md".to_string(),
                pattern_key: "missing-fmt-check".to_string(),
                summary: "Second occurrence".to_string(),
                evidence_rollout: "rollout-2".to_string(),
                unified_diff: None,
            },
            // Unsafe path traversal must be rejected even across multiple rollouts.
            DreamAnalyzedReflection {
                target_kind: ReflectionTargetKind::SkillPatch,
                target_path: "../../etc/SKILL.md".to_string(),
                pattern_key: "escape".to_string(),
                summary: "Attempted traversal".to_string(),
                evidence_rollout: "rollout-1".to_string(),
                unified_diff: None,
            },
            DreamAnalyzedReflection {
                target_kind: ReflectionTargetKind::SkillPatch,
                target_path: "../../etc/SKILL.md".to_string(),
                pattern_key: "escape".to_string(),
                summary: "Attempted traversal".to_string(),
                evidence_rollout: "rollout-2".to_string(),
                unified_diff: None,
            },
        ];

        let proposals =
            aggregate_recurring_reflections(&candidates, DEFAULT_REFLECTION_MIN_ROLLOUTS);
        assert_eq!(proposals.len(), 1);
        let proposal = &proposals[0];
        assert_eq!(proposal.target_kind, ReflectionTargetKind::SkillPatch);
        assert_eq!(proposal.target_path, "skills/tm/SKILL.md");
        assert_eq!(proposal.pattern_key, "missing-fmt-check");
        assert_eq!(
            proposal.evidence_rollouts,
            vec!["rollout-1".to_string(), "rollout-2".to_string()]
        );
        assert!(!proposal.summary.contains("sk-1234567890"));
        assert!(proposal.unified_diff.is_some());

        let temp = tempfile::TempDir::new().unwrap();
        let written = persist_reflection_proposals(temp.path(), &proposals).unwrap();
        assert_eq!(written.len(), 1);
        assert!(written[0].exists());
        assert!(!temp.path().join("skills/tm/SKILL.md").exists());
    }

    #[test]
    fn extracts_deterministic_failure_signals_from_rollout_decision_points() {
        let items = vec![
            RolloutItem::Message(MessageRecord {
                role: RolloutMessageRole::Tool,
                content: Some("error: exit_code: 1".to_string()),
                tool_name: Some("bash".to_string()),
                message: Some(Message::Tool {
                    responses: vec![ToolResponse {
                        id: "call_1".to_string(),
                        content: vec![ContentPart::Structured {
                            data: json!({"success": false, "exit_code": 1}),
                        }],
                    }],
                }),
                timestamp: "2026-12-18T00:00:00Z".to_string(),
            }),
            RolloutItem::Message(MessageRecord {
                role: RolloutMessageRole::Assistant,
                content: Some("Retrying with --locked".to_string()),
                tool_name: None,
                message: Some(Message::Assistant {
                    parts: vec![ContentPart::text("Retrying with --locked")],
                    tool_requests: vec![ToolRequest {
                        id: "call_2".to_string(),
                        name: "bash".to_string(),
                        arguments: json!({"command": "cargo test --locked"}),
                    }],
                }),
                timestamp: "2026-12-18T00:00:01Z".to_string(),
            }),
        ];

        let r1 = extract_deterministic_failure_signals("rollout-a", &items);
        let r2 = extract_deterministic_failure_signals("rollout-b", &items);
        let mut combined = r1;
        combined.extend(r2);

        let proposals = aggregate_recurring_reflections(&combined, DEFAULT_REFLECTION_MIN_ROLLOUTS);
        assert_eq!(proposals.len(), 1);
        assert_eq!(
            proposals[0].target_kind,
            ReflectionTargetKind::SystemDiagnostic
        );
        assert_eq!(proposals[0].pattern_key, "failure-bash");
        assert_eq!(
            proposals[0].evidence_rollouts,
            vec!["rollout-a", "rollout-b"]
        );
    }
}
