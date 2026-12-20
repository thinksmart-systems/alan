//! Prompt-context observation and its durable fingerprint for one Agent Machine.

use sha2::{Digest, Sha256};
use tracing::error;

use super::AgentMachine;
use crate::rollout::{ContextItemRecord, ReferenceContextSnapshotRecord};
use crate::tape::{ContextItem, ContextItemsDelta};

/// Provider-reported prompt token anchor for incremental budget calibration.
///
/// Reused only while the provider, model, system prompt, tools, compaction count,
/// reference-context revision, and tape prefix all match; any change invalidates
/// the anchor and falls back to local CJK-aware estimation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PromptBudgetAnchor {
    provider: String,
    model: String,
    system_prompt_hash: String,
    tools_hash: String,
    response_schema_hash: Option<String>,
    compaction_count: usize,
    context_revision: u64,
    tape_len: usize,
    reported_prompt_tokens: usize,
    request_overhead_tokens: usize,
}

impl AgentMachine {
    /// Record a provider-reported `usage.prompt_tokens` anchor for incremental
    /// prompt budgeting on subsequent turns and mid-turn tool loops.
    #[allow(
        clippy::too_many_arguments,
        reason = "anchor captures the exact prompt prefix identity and provider usage"
    )]
    pub(crate) fn record_prompt_budget_anchor(
        &mut self,
        provider: &str,
        model: &str,
        system_prompt: &str,
        tools: &[crate::llm::ToolDefinition],
        response_schema: Option<&serde_json::Value>,
        tape_len: usize,
        reported_prompt_tokens: usize,
        request_overhead_tokens: usize,
    ) {
        if reported_prompt_tokens == 0 {
            return;
        }
        self.prompt_budget_anchor = Some(PromptBudgetAnchor {
            provider: provider.to_string(),
            model: model.to_string(),
            system_prompt_hash: fingerprint_text(system_prompt),
            tools_hash: fingerprint_tool_definitions(tools),
            response_schema_hash: response_schema.map(fingerprint_json_value),
            compaction_count: self.tape.compaction_count(),
            context_revision: self.tape.context_revision(),
            tape_len,
            reported_prompt_tokens,
            request_overhead_tokens,
        });
    }

    /// Estimate current prompt tokens, calibrated against the latest provider-reported
    /// `usage.prompt_tokens` when provider/model/prefix/context still match.
    pub(crate) fn calibrated_prompt_tokens(
        &self,
        provider: Option<&str>,
        model: Option<&str>,
        system_prompt: Option<&str>,
        tools: Option<&[crate::llm::ToolDefinition]>,
        response_schema: Option<Option<&serde_json::Value>>,
        additional_prompt_tokens: usize,
    ) -> usize {
        if let Some(anchor) = &self.prompt_budget_anchor
            && anchor.compaction_count == self.tape.compaction_count()
            && anchor.context_revision == self.tape.context_revision()
            && self.tape.len() >= anchor.tape_len
            && provider.is_none_or(|p| anchor.provider == p)
            && model.is_none_or(|m| anchor.model == m)
            && system_prompt.is_none_or(|sp| anchor.system_prompt_hash == fingerprint_text(sp))
            && tools.is_none_or(|t| anchor.tools_hash == fingerprint_tool_definitions(t))
            && response_schema
                .is_none_or(|s| anchor.response_schema_hash == s.map(fingerprint_json_value))
        {
            // Cancel the unchanged definitions before saturating. A conservative
            // local estimate may be higher than the measured input.
            return anchor
                .reported_prompt_tokens
                .saturating_add(additional_prompt_tokens)
                .saturating_sub(anchor.request_overhead_tokens)
                .saturating_add(self.tape.estimate_messages_tokens_from(anchor.tape_len));
        }

        self.tape
            .estimated_prompt_tokens()
            .saturating_add(additional_prompt_tokens)
    }

    /// Record turn context snapshot to persistence (enqueue only; background writer performs IO)
    #[allow(
        clippy::too_many_arguments,
        reason = "arguments map directly to the durable turn-context record fields"
    )]
    #[cfg(test)]
    pub fn record_turn_context(
        &self,
        model: &str,
        reasoning_effort: Option<alan_agent_protocol::ReasoningEffort>,
        system_prompt: &str,
        context_items: &[ContextItem],
        tools: &[String],
        memory_enabled: bool,
        active_skills: &[String],
    ) {
        let Some(recorder) = self.recorder.clone() else {
            return;
        };

        let items: Vec<ContextItemRecord> = context_items
            .iter()
            .map(|item| ContextItemRecord {
                id: item.id.clone(),
                kind: item.kind.clone(),
                title: item.title.clone(),
                content: item.content.clone(),
                fingerprint: item.fingerprint.clone(),
            })
            .collect();
        let tools = tools.to_vec();
        let active_skills = active_skills.to_vec();
        if let Err(err) = recorder.record_turn_context_nowait(
            model,
            reasoning_effort,
            system_prompt,
            items,
            tools,
            memory_enabled,
            active_skills,
            None,
        ) {
            error!(error = %err, "Failed to record turn context");
        }
    }

    /// Record turn context snapshot only when the observed prompt context changed.
    /// Returns `true` if a snapshot was recorded, `false` if it was skipped.
    #[allow(
        clippy::too_many_arguments,
        reason = "arguments map directly to the durable turn-context record fields"
    )]
    pub fn record_turn_context_if_changed(
        &mut self,
        model: &str,
        reasoning_effort: Option<alan_agent_protocol::ReasoningEffort>,
        system_prompt: &str,
        context_items: &[ContextItem],
        tools: &[String],
        memory_enabled: bool,
        active_skills: &[String],
        context_delta: &ContextItemsDelta,
    ) -> bool {
        let fingerprint = fingerprint_turn_context_observation(
            model,
            reasoning_effort,
            system_prompt,
            context_items,
            tools,
            memory_enabled,
            active_skills,
        );

        if !context_delta.changed
            && self.last_turn_context_snapshot_fingerprint.as_deref() == Some(fingerprint.as_str())
        {
            return false;
        }

        self.last_turn_context_snapshot_fingerprint = Some(fingerprint);
        let Some(recorder) = self.recorder.clone() else {
            return true;
        };

        let items: Vec<ContextItemRecord> = context_items
            .iter()
            .map(|item| ContextItemRecord {
                id: item.id.clone(),
                kind: item.kind.clone(),
                title: item.title.clone(),
                content: item.content.clone(),
                fingerprint: item.fingerprint.clone(),
            })
            .collect();
        let tools = tools.to_vec();
        let active_skills = active_skills.to_vec();
        let reference_context = Some(ReferenceContextSnapshotRecord {
            revision: self.tape.context_revision(),
            changed: context_delta.changed,
            reordered: context_delta.reordered,
            added: context_delta.added_ids.len(),
            updated: context_delta.updated_ids.len(),
            removed: context_delta.removed_ids.len(),
        });
        if let Err(err) = recorder.record_turn_context_nowait(
            model,
            reasoning_effort,
            system_prompt,
            items,
            tools,
            memory_enabled,
            active_skills,
            reference_context,
        ) {
            error!(error = %err, "Failed to record turn context");
        }
        true
    }
}

fn fingerprint_turn_context_observation(
    model: &str,
    reasoning_effort: Option<alan_agent_protocol::ReasoningEffort>,
    system_prompt: &str,
    context_items: &[ContextItem],
    tools: &[String],
    memory_enabled: bool,
    active_skills: &[String],
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(model.as_bytes());
    hasher.update(b"\n");
    hasher.update(
        reasoning_effort
            .map(alan_agent_protocol::ReasoningEffort::as_str)
            .unwrap_or("unset")
            .as_bytes(),
    );
    hasher.update(b"\n");
    hasher.update(system_prompt.as_bytes());
    hasher.update(b"\n");
    hasher.update(if memory_enabled { b"1" } else { b"0" });
    hasher.update(b"\n");

    for item in context_items {
        hasher.update(item.id.as_bytes());
        hasher.update(b"\n");
        hasher.update(item.fingerprint.as_bytes());
        hasher.update(b"\n");
    }
    hasher.update(b"--tools--\n");
    for tool in tools {
        hasher.update(tool.as_bytes());
        hasher.update(b"\n");
    }
    hasher.update(b"--skills--\n");
    for skill in active_skills {
        hasher.update(skill.as_bytes());
        hasher.update(b"\n");
    }

    format!("sha256:{}", hex::encode(hasher.finalize()))
}

fn fingerprint_text(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    format!("sha256:{}", hex::encode(hasher.finalize()))
}

fn fingerprint_json_value(value: &serde_json::Value) -> String {
    fingerprint_text(&value.to_string())
}

fn fingerprint_tool_definitions(tools: &[crate::llm::ToolDefinition]) -> String {
    let mut hasher = Sha256::new();
    for tool in tools {
        hasher.update(tool.name.as_bytes());
        hasher.update(b"\n");
        hasher.update(tool.description.as_bytes());
        hasher.update(b"\n");
        hasher.update(tool.parameters.to_string().as_bytes());
        hasher.update(b"\n---\n");
    }
    format!("sha256:{}", hex::encode(hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::ToolDefinition;
    use crate::tape::Message;
    use serde_json::json;

    #[test]
    fn calibrated_prompt_tokens_uses_provider_anchor_plus_incremental_delta() {
        let mut machine = AgentMachine::new();
        machine.push_tape_message(Message::user("Turn 1 question"));
        machine.push_tape_message(Message::assistant("Turn 1 answer"));
        let tools =
            vec![ToolDefinition::new("read_file", "Read a file").with_parameters(json!({}))];
        let prefix_len = machine.tape_len();

        // Provider reports 10,500 prompt tokens (including system prompt, tools, and 500 overhead).
        let schema = json!({"type": "object", "properties": {"ok": {"type": "boolean"}}});
        machine.record_prompt_budget_anchor(
            "openai",
            "gpt-5",
            "You are Alan.",
            &tools,
            Some(&schema),
            prefix_len,
            10_500,
            500,
        );

        // Append a new message and estimate with a fresh 200-token per-request overhead.
        machine.push_tape_message(Message::user("Turn 2 中文追问"));
        let expected_delta = machine.tape.estimate_messages_tokens_from(prefix_len);
        assert!(expected_delta > 0);

        let calibrated = machine.calibrated_prompt_tokens(
            Some("openai"),
            Some("gpt-5"),
            Some("You are Alan."),
            Some(&tools),
            Some(Some(&schema)),
            200,
        );
        assert_eq!(calibrated, 10_000 + expected_delta + 200);
    }

    #[test]
    fn calibrated_prompt_tokens_invalidates_on_config_or_compaction_change() {
        let mut machine = AgentMachine::new();
        machine.push_tape_message(Message::user("Turn 1"));
        let tools =
            vec![ToolDefinition::new("read_file", "Read a file").with_parameters(json!({}))];
        let different_tools =
            vec![ToolDefinition::new("write_file", "Write a file").with_parameters(json!({}))];
        let schema = json!({"type": "object"});
        let different_schema = json!({"type": "array"});

        machine.record_prompt_budget_anchor(
            "openai",
            "gpt-5",
            "System A",
            &tools,
            Some(&schema),
            machine.tape_len(),
            20_000,
            0,
        );

        let local_fallback = machine.estimated_prompt_tokens() + 50;
        assert!(local_fallback < 20_000);

        // Mismatched provider, model, system prompt, tools, or response schema fall back.
        assert_eq!(
            machine.calibrated_prompt_tokens(
                Some("anthropic"),
                Some("gpt-5"),
                None,
                None,
                None,
                50
            ),
            local_fallback
        );
        assert_eq!(
            machine.calibrated_prompt_tokens(
                Some("openai"),
                Some("gpt-5-mini"),
                None,
                None,
                None,
                50
            ),
            local_fallback
        );
        assert_eq!(
            machine.calibrated_prompt_tokens(
                Some("openai"),
                Some("gpt-5"),
                Some("System B"),
                Some(&tools),
                Some(Some(&schema)),
                50
            ),
            local_fallback
        );
        assert_eq!(
            machine.calibrated_prompt_tokens(
                Some("openai"),
                Some("gpt-5"),
                Some("System A"),
                Some(&different_tools),
                Some(Some(&schema)),
                50
            ),
            local_fallback
        );
        assert_eq!(
            machine.calibrated_prompt_tokens(
                Some("openai"),
                Some("gpt-5"),
                Some("System A"),
                Some(&tools),
                Some(None),
                50
            ),
            local_fallback
        );
        assert_eq!(
            machine.calibrated_prompt_tokens(
                Some("openai"),
                Some("gpt-5"),
                Some("System A"),
                Some(&tools),
                Some(Some(&different_schema)),
                50
            ),
            local_fallback
        );

        // Compaction clears the anchor so stale pre-compaction usage is never reused.
        machine.compact_tape("Summary".to_string(), 1);
        let post_compaction_fallback = machine.estimated_prompt_tokens() + 50;
        assert_eq!(
            machine.calibrated_prompt_tokens(Some("openai"), Some("gpt-5"), None, None, None, 50),
            post_compaction_fallback
        );
    }

    #[test]
    fn record_prompt_budget_anchor_ignores_zero_usage() {
        let mut machine = AgentMachine::new();
        machine.push_tape_message(Message::user("Hello"));
        machine.record_prompt_budget_anchor("openai", "gpt-5", "sys", &[], None, 1, 0, 0);
        assert_eq!(
            machine.calibrated_prompt_tokens(Some("openai"), Some("gpt-5"), None, None, None, 10),
            machine.estimated_prompt_tokens() + 10
        );
    }
}
