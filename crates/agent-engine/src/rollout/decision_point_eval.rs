//! TraceDance-style no-replay Decision-Point extraction and post-compaction
//! retention evaluation over Alan's JSONL rollout evidence.
//!
//! Instead of re-running an entire coding environment from scratch, this module
//! slices recorded `RolloutItem` trajectories at high-signal decision points
//! (`Action`, `Failure`, `Claim`), strips source reasoning/thinking blocks so
//! candidate models cannot copy prior chain-of-thought, and deterministically
//! measures post-compaction constraint and evidence-pointer retention.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::evidence::EvidenceProjection;
use crate::rollout::{RolloutItem, RolloutMessageRole};
use crate::tape::{ContentPart, Message};

/// High-signal decision point category (adapted from TraceDance).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionPointKind {
    /// Assistant turn selecting one or more tool invocations.
    Action,
    /// Assistant turn recovering immediately after a failed tool call or compaction failure.
    Failure,
    /// Final assistant response making claims after tool execution or compaction.
    Claim,
}

/// A self-contained no-replay evaluation frame extracted from a rollout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecisionPoint {
    /// 0-based index of the target `RolloutItem` in the source trajectory.
    pub item_index: usize,
    pub kind: DecisionPointKind,
    /// Whether at least one `RolloutItem::Compacted` boundary preceded this frame.
    pub after_compaction: bool,
    /// Prompt prefix visible at this decision point with source thinking stripped.
    pub prefix_messages: Vec<Message>,
    /// Tool names invoked by the reference assistant turn (non-empty for `Action`).
    pub expected_tools: Vec<String>,
    /// Reference assistant non-thinking text at this decision point.
    pub reference_response: String,
    /// Recoverable namespace evidence paths visible in the active prefix / summary.
    pub visible_evidence_paths: Vec<String>,
}

/// Deterministic post-compaction retention & decision-point summary for a rollout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompactionRetentionReport {
    pub total_compactions: usize,
    pub required_constraints_total: usize,
    pub required_constraints_preserved: usize,
    pub evidence_pointers_total: usize,
    pub evidence_pointers_preserved: usize,
    pub decision_points: Vec<DecisionPoint>,
}

impl CompactionRetentionReport {
    /// Fraction of required constraints still present in the final active context (1.0 when none requested).
    pub fn constraint_retention_rate(&self) -> f64 {
        if self.required_constraints_total == 0 {
            1.0
        } else {
            self.required_constraints_preserved as f64 / self.required_constraints_total as f64
        }
    }

    /// Fraction of pre-compaction evidence pointers still present in the post-compaction context (1.0 when none seen).
    pub fn evidence_pointer_retention_rate(&self) -> f64 {
        if self.evidence_pointers_total == 0 {
            1.0
        } else {
            self.evidence_pointers_preserved as f64 / self.evidence_pointers_total as f64
        }
    }
}

/// Extract `Action`, `Failure`, and `Claim` decision points from a rollout while
/// maintaining the active post-compaction prefix and stripping source thinking.
pub fn extract_decision_points(items: &[RolloutItem]) -> Vec<DecisionPoint> {
    let mut prefix: Vec<Message> = Vec::new();
    let mut active_summary: Option<String> = None;
    let mut saw_compaction = false;
    let mut saw_tool_activity = false;
    let mut pending_failure_recovery = false;
    let mut points = Vec::new();

    for (item_index, item) in items.iter().enumerate() {
        match item {
            RolloutItem::Compacted(compacted) => {
                saw_compaction = true;
                active_summary = Some(compacted.message.clone());
                if let Some(retained) = &compacted.retained_messages {
                    prefix = retained.iter().map(strip_source_thinking).collect();
                } else {
                    prefix.clear();
                }
            }
            RolloutItem::CompactionAttempt(attempt) => {
                if matches!(
                    attempt.result,
                    alan_agent_protocol::CompactionResult::Failure
                        | alan_agent_protocol::CompactionResult::Degraded
                ) {
                    pending_failure_recovery = true;
                }
            }
            RolloutItem::Message(record) => {
                let Some(message) = message_from_record(record) else {
                    continue;
                };
                match &message {
                    Message::Tool { responses } => {
                        saw_tool_activity = true;
                        if tool_responses_indicate_failure(responses) {
                            pending_failure_recovery = true;
                        }
                        prefix.push(message);
                    }
                    Message::Assistant { tool_requests, .. } => {
                        let expected_tools: Vec<String> =
                            tool_requests.iter().map(|req| req.name.clone()).collect();
                        let reference_response = message.non_thinking_text_content();
                        let kind = if pending_failure_recovery {
                            Some(DecisionPointKind::Failure)
                        } else if !expected_tools.is_empty() {
                            Some(DecisionPointKind::Action)
                        } else if (saw_tool_activity || saw_compaction)
                            && !reference_response.trim().is_empty()
                        {
                            Some(DecisionPointKind::Claim)
                        } else {
                            None
                        };

                        if let Some(kind) = kind {
                            let snapshot =
                                build_prefix_snapshot(active_summary.as_deref(), &prefix);
                            let visible_evidence_paths = collect_visible_evidence_paths(&snapshot);
                            points.push(DecisionPoint {
                                item_index,
                                kind,
                                after_compaction: saw_compaction,
                                prefix_messages: snapshot,
                                expected_tools,
                                reference_response,
                                visible_evidence_paths,
                            });
                            pending_failure_recovery = false;
                        }
                        prefix.push(strip_source_thinking(&message));
                    }
                    _ => {
                        prefix.push(strip_source_thinking(&message));
                    }
                }
            }
            _ => {}
        }
    }

    points
}

/// Evaluate deterministic constraint retention and namespace evidence-pointer
/// survivability across compaction boundaries in a rollout.
pub fn evaluate_compaction_retention(
    items: &[RolloutItem],
    required_constraints: &[&str],
) -> CompactionRetentionReport {
    let mut total_compactions = 0usize;
    let mut pre_compaction_evidence: BTreeSet<String> = BTreeSet::new();
    let mut active_prefix: Vec<Message> = Vec::new();
    let mut active_summary: Option<String> = None;

    for item in items {
        match item {
            RolloutItem::Compacted(compacted) => {
                total_compactions += 1;
                for path in collect_evidence_paths_from_messages(&active_prefix) {
                    pre_compaction_evidence.insert(path);
                }
                active_summary = Some(compacted.message.clone());
                if let Some(retained) = &compacted.retained_messages {
                    active_prefix = retained.iter().map(strip_source_thinking).collect();
                } else {
                    active_prefix.clear();
                }
            }
            RolloutItem::Message(record) => {
                if let Some(message) = message_from_record(record) {
                    active_prefix.push(strip_source_thinking(&message));
                }
            }
            _ => {}
        }
    }

    let final_snapshot = build_prefix_snapshot(active_summary.as_deref(), &active_prefix);
    let final_corpus = render_searchable_corpus(&final_snapshot);
    let required_constraints_preserved = required_constraints
        .iter()
        .filter(|needle| {
            let trimmed = needle.trim();
            !trimmed.is_empty() && final_corpus.contains(trimmed)
        })
        .count();

    let visible: BTreeSet<_> = crate::evidence::action_evidence_paths(&final_corpus).collect();
    let evidence_pointers_preserved = pre_compaction_evidence
        .iter()
        .filter(|path| visible.contains(path.as_str()))
        .count();

    CompactionRetentionReport {
        total_compactions,
        required_constraints_total: required_constraints.len(),
        required_constraints_preserved,
        evidence_pointers_total: pre_compaction_evidence.len(),
        evidence_pointers_preserved,
        decision_points: extract_decision_points(items),
    }
}

fn message_from_record(record: &crate::rollout::MessageRecord) -> Option<Message> {
    if let Some(message) = &record.message {
        return Some(message.clone());
    }
    let content = record.content.clone().unwrap_or_default();
    match record.role {
        RolloutMessageRole::User => Some(Message::user(content)),
        RolloutMessageRole::Assistant => Some(Message::assistant(content)),
        RolloutMessageRole::System => Some(Message::system(content)),
        RolloutMessageRole::Context => Some(Message::context(content)),
        RolloutMessageRole::Tool => Some(Message::tool_text(
            record
                .tool_name
                .clone()
                .unwrap_or_else(|| "tool".to_string()),
            content,
        )),
        RolloutMessageRole::Other(_) => None,
    }
}

fn strip_source_thinking(message: &Message) -> Message {
    match message {
        Message::Assistant {
            parts,
            tool_requests,
        } => Message::Assistant {
            parts: parts
                .iter()
                .filter(|part| {
                    !matches!(
                        part,
                        ContentPart::Thinking { .. } | ContentPart::RedactedThinking { .. }
                    )
                })
                .cloned()
                .collect(),
            tool_requests: tool_requests.clone(),
        },
        other => other.clone(),
    }
}

fn tool_responses_indicate_failure(responses: &[crate::tape::ToolResponse]) -> bool {
    responses.iter().any(|response| {
        for part in &response.content {
            match part {
                ContentPart::Structured { data } => {
                    if json_indicates_failure(data) {
                        return true;
                    }
                }
                ContentPart::Text { text } => {
                    if let Ok(value) = serde_json::from_str::<serde_json::Value>(text)
                        && json_indicates_failure(&value)
                    {
                        return true;
                    }
                    let lower = text.to_ascii_lowercase();
                    if lower.contains("exit_code\": 1")
                        || lower.contains("exit_code\":1")
                        || lower.contains("error:")
                        || lower.contains("failed:")
                    {
                        return true;
                    }
                }
                _ => {}
            }
        }
        false
    })
}

fn json_indicates_failure(value: &serde_json::Value) -> bool {
    if value.get("success").and_then(|v| v.as_bool()) == Some(false) {
        return true;
    }
    if value
        .get("exit_code")
        .and_then(|v| v.as_i64())
        .is_some_and(|code| code != 0)
    {
        return true;
    }
    if let Some(meta) = value.get("metadata").and_then(|v| v.as_object()) {
        if meta.get("success").and_then(|v| v.as_bool()) == Some(false) {
            return true;
        }
        if meta
            .get("exit_code")
            .and_then(|v| v.as_i64())
            .is_some_and(|code| code != 0)
        {
            return true;
        }
    }
    false
}

fn build_prefix_snapshot(active_summary: Option<&str>, prefix: &[Message]) -> Vec<Message> {
    let mut snapshot = Vec::with_capacity(prefix.len() + usize::from(active_summary.is_some()));
    if let Some(summary) = active_summary {
        snapshot.push(Message::context(format!(
            "[Conversation Summary]\n{summary}"
        )));
    }
    snapshot.extend(prefix.iter().cloned());
    snapshot
}

fn collect_evidence_paths_from_messages(messages: &[Message]) -> Vec<String> {
    let mut paths = BTreeSet::new();
    for message in messages {
        if let Message::Tool { responses } = message {
            for response in responses {
                for part in &response.content {
                    let projection = match part {
                        ContentPart::Structured { data } => {
                            serde_json::from_value::<EvidenceProjection>(data.clone()).ok()
                        }
                        ContentPart::Text { text } => {
                            serde_json::from_str::<EvidenceProjection>(text).ok()
                        }
                        _ => None,
                    };
                    if let Some(projection) = projection
                        && projection.record_type == "evidence_projection"
                        && let Some(reference) = projection.reference
                    {
                        let trimmed = reference.path.trim();
                        if crate::evidence::action_evidence_owner(trimmed).is_some() {
                            paths.insert(trimmed.to_string());
                        }
                    }
                }
            }
        }
    }
    paths.into_iter().collect()
}

fn collect_visible_evidence_paths(messages: &[Message]) -> Vec<String> {
    let mut paths: BTreeSet<String> = collect_evidence_paths_from_messages(messages)
        .into_iter()
        .collect();
    for message in messages {
        let text = message.non_thinking_text_content();
        for token in text.split(|ch: char| {
            ch.is_whitespace() || matches!(ch, '`' | '"' | '\'' | '(' | ')' | ',')
        }) {
            if (token.starts_with("/agent/") || token.starts_with("/proc/")) && token.len() > 8 {
                paths.insert(token.to_string());
            }
        }
    }
    paths.into_iter().collect()
}

fn render_searchable_corpus(messages: &[Message]) -> String {
    let mut corpus = String::new();
    for message in messages {
        corpus.push_str(&message.non_thinking_text_content());
        corpus.push('\n');
        if let Message::Tool { responses } = message {
            for response in responses {
                corpus.push_str(&response.text_content());
                corpus.push('\n');
            }
        }
    }
    corpus
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::{NamespaceEvidenceReference, project_evidence_payload};
    use crate::rollout::{CompactedItem, MessageRecord};
    use crate::tape::{ToolRequest, ToolResponse};
    use serde_json::json;

    fn record_msg(role: RolloutMessageRole, message: Message) -> RolloutItem {
        RolloutItem::Message(MessageRecord {
            role,
            content: Some(message.text_content()),
            tool_name: None,
            message: Some(message),
            timestamp: "2026-12-18T00:00:00Z".to_string(),
        })
    }

    #[test]
    fn extracts_action_failure_claim_frames_with_thinking_stripped_and_scores_retention() {
        let evidence_payload = project_evidence_payload(
            &json!({
                "success": false,
                "exit_code": 1,
                "stderr": "error[E0308]: mismatched types in crates/agent-engine/src/tape.rs"
            }),
            Some(NamespaceEvidenceReference {
                path: "/agent/1/actions/act-42/output".to_string(),
                offset: Some(0),
                length: Some(4096),
            }),
            Vec::new(),
            None,
        );

        let items = vec![
            record_msg(
                RolloutMessageRole::User,
                Message::user("Investigate the build failure. Do NOT modify production code."),
            ),
            record_msg(
                RolloutMessageRole::Assistant,
                Message::Assistant {
                    parts: vec![
                        ContentPart::thinking("secret chain of thought"),
                        ContentPart::text("Running cargo check now."),
                    ],
                    tool_requests: vec![ToolRequest {
                        id: "call_1".to_string(),
                        name: "bash".to_string(),
                        arguments: json!({"command": "cargo check"}),
                    }],
                },
            ),
            record_msg(
                RolloutMessageRole::Tool,
                Message::Tool {
                    responses: vec![ToolResponse {
                        id: "call_1".to_string(),
                        content: vec![ContentPart::Structured {
                            data: evidence_payload,
                        }],
                    }],
                },
            ),
            RolloutItem::Compacted(CompactedItem {
                retained_messages: Some(vec![Message::user("Summarize what failed.")]),
                message: "## User Constraints & Corrections\n- Do NOT modify production code.\n\n[Evidence Index — recoverable via bounded namespace evidence read]\n- `/agent/1/actions/act-42/output` (offset=0, length=4096) [exit_code=1]".to_string(),
                ..CompactedItem::new("")
            }),
            record_msg(
                RolloutMessageRole::Assistant,
                Message::Assistant {
                    parts: vec![
                        ContentPart::thinking("another private thought"),
                        ContentPart::text(
                            "The build failed with E0308; full log is at /agent/1/actions/act-42/output.",
                        ),
                    ],
                    tool_requests: Vec::new(),
                },
            ),
        ];

        let report = evaluate_compaction_retention(&items, &["Do NOT modify production code."]);

        assert_eq!(report.total_compactions, 1);
        assert_eq!(report.constraint_retention_rate(), 1.0);
        assert_eq!(report.evidence_pointer_retention_rate(), 1.0);
        assert_eq!(report.decision_points.len(), 2);

        // First frame: Action before compaction.
        let action_frame = &report.decision_points[0];
        assert_eq!(action_frame.kind, DecisionPointKind::Action);
        assert!(!action_frame.after_compaction);
        assert_eq!(action_frame.expected_tools, vec!["bash"]);

        // Second frame: Failure recovery after compaction, with source thinking stripped.
        let recovery_frame = &report.decision_points[1];
        assert_eq!(recovery_frame.kind, DecisionPointKind::Failure);
        assert!(recovery_frame.after_compaction);
        assert!(
            recovery_frame
                .visible_evidence_paths
                .iter()
                .any(|p| p == "/agent/1/actions/act-42/output")
        );
        for msg in &recovery_frame.prefix_messages {
            assert!(!msg.text_content().contains("secret chain of thought"));
            assert!(!msg.text_content().contains("another private thought"));
        }
    }
}
