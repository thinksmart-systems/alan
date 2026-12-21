//! Response guardrails for assistant outputs.
//!
//! These checks enforce runtime-level invariants before emitting a response.
//! They are intentionally independent from task/domain skills.

use crate::agent_machine::AgentMachine;
use crate::tape::{ContentPart, Message, ToolResponse};
use serde_json::Value;

const RULE_ID_CAPABILITY_CONTRADICTION: &str = "capability_contradiction";

/// Model draft before output is emitted.
pub(super) struct AssistantDraft<'a> {
    content: &'a str,
    has_tool_calls: bool,
}

impl<'a> AssistantDraft<'a> {
    pub(super) fn new(content: &'a str, has_tool_calls: bool) -> Self {
        Self {
            content,
            has_tool_calls,
        }
    }
}

/// Guardrail evaluation context derived from runtime state.
pub(super) struct ResponseGuardrailContext {
    has_any_tools: bool,
    has_recent_tool_failure: bool,
}

impl ResponseGuardrailContext {
    pub(super) fn from_machine(
        machine: &AgentMachine,
        tool_packages: &[super::ToolPackageManifest],
    ) -> Self {
        let messages =
            active_turn_messages(machine.messages(), machine.active_turn_message_start());
        Self {
            has_any_tools: !tool_packages.is_empty(),
            has_recent_tool_failure: messages.iter().any(|message| {
                matches!(message, Message::Tool { responses } if responses.iter().any(tool_response_has_failure))
            }),
        }
    }
}

pub(super) enum GuardrailDecision {
    Accept,
    Recover {
        rule_id: &'static str,
        reason: String,
        instruction: String,
    },
}

/// Runtime guardrails pipeline.
pub(super) struct ResponseGuardrails {
    max_regenerations: usize,
    regeneration_count: usize,
}

impl Default for ResponseGuardrails {
    fn default() -> Self {
        Self {
            max_regenerations: 1,
            regeneration_count: 0,
        }
    }
}

impl ResponseGuardrails {
    pub(super) fn evaluate(
        &mut self,
        context: &ResponseGuardrailContext,
        draft: &AssistantDraft<'_>,
    ) -> GuardrailDecision {
        if self.regeneration_count >= self.max_regenerations
            || draft.has_tool_calls
            || draft.content.trim().is_empty()
        {
            return GuardrailDecision::Accept;
        }

        let normalized = draft.content.to_lowercase();

        if context.has_any_tools
            && !context.has_recent_tool_failure
            && claims_tools_unavailable(&normalized)
        {
            self.regeneration_count += 1;
            return GuardrailDecision::Recover {
                rule_id: RULE_ID_CAPABILITY_CONTRADICTION,
                reason: "Assistant claimed tools are unavailable despite registered tools."
                    .to_string(),
                instruction: "Correction: tools are available in this machine. Do not claim tools are unavailable. If a tool is needed, call a relevant tool first. If it fails, report the observed failure.".to_string(),
            };
        }

        GuardrailDecision::Accept
    }
}

fn active_turn_messages(messages: &[Message], active_turn_start: Option<usize>) -> &[Message] {
    let turn_start = active_turn_start.unwrap_or(0).min(messages.len());
    &messages[turn_start..]
}

fn tool_response_has_failure(response: &ToolResponse) -> bool {
    response.content.iter().any(content_part_has_failure)
}

fn content_part_has_failure(part: &ContentPart) -> bool {
    match part {
        ContentPart::Structured { data } => structured_payload_has_failure(data),
        ContentPart::Text { text } => {
            let normalized = text.to_lowercase();
            normalized.starts_with("error:")
                || normalized.starts_with("failed:")
                || normalized.starts_with("denied:")
                || normalized.starts_with("blocked:")
        }
        _ => false,
    }
}

fn structured_payload_has_failure(data: &Value) -> bool {
    let Some(object) = data.as_object() else {
        return false;
    };

    object.contains_key("error")
        || object.get("success").and_then(Value::as_bool) == Some(false)
        || object
            .get("status")
            .and_then(Value::as_str)
            .is_some_and(status_indicates_failure)
}

fn status_indicates_failure(status: &str) -> bool {
    let normalized = status.to_lowercase();
    ["fail", "blocked", "denied", "error", "timeout"]
        .iter()
        .any(|pattern| normalized.contains(pattern))
}

fn claims_tools_unavailable(text: &str) -> bool {
    [
        "don't have access to tools",
        "do not have access to tools",
        "can't use tools",
        "cannot use tools",
        "no tools available",
        "without tools",
        "unable to use tools",
        "无法使用工具",
        "没有可用工具",
    ]
    .iter()
    .any(|pattern| text.contains(pattern))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tape::ToolRequest;

    #[test]
    fn tools_unavailable_claim_triggers_recovery_when_tools_exist() {
        let mut guardrails = ResponseGuardrails::default();
        let context = ResponseGuardrailContext {
            has_any_tools: true,
            has_recent_tool_failure: false,
        };
        let draft = AssistantDraft::new("I don't have access to tools in this environment.", false);

        let decision = guardrails.evaluate(&context, &draft);
        assert!(matches!(
            decision,
            GuardrailDecision::Recover {
                rule_id: RULE_ID_CAPABILITY_CONTRADICTION,
                ..
            }
        ));
    }

    #[test]
    fn no_regeneration_when_claim_not_present() {
        let mut guardrails = ResponseGuardrails::default();
        let context = ResponseGuardrailContext {
            has_any_tools: true,
            has_recent_tool_failure: false,
        };
        let draft = AssistantDraft::new("I'll check this for you.", false);

        let decision = guardrails.evaluate(&context, &draft);
        assert!(matches!(decision, GuardrailDecision::Accept));
    }

    #[test]
    fn no_regeneration_when_tool_call_exists() {
        let mut guardrails = ResponseGuardrails::default();
        let context = ResponseGuardrailContext {
            has_any_tools: true,
            has_recent_tool_failure: false,
        };
        let draft = AssistantDraft::new("I cannot use tools.", true);

        let decision = guardrails.evaluate(&context, &draft);
        assert!(matches!(decision, GuardrailDecision::Accept));
    }

    #[test]
    fn recovery_decision_includes_instruction() {
        let mut guardrails = ResponseGuardrails::default();
        let context = ResponseGuardrailContext {
            has_any_tools: true,
            has_recent_tool_failure: false,
        };
        let draft = AssistantDraft::new("I cannot use tools.", false);

        let decision = guardrails.evaluate(&context, &draft);
        match decision {
            GuardrailDecision::Recover {
                rule_id,
                instruction,
                ..
            } => {
                assert_eq!(rule_id, RULE_ID_CAPABILITY_CONTRADICTION);
                assert!(!instruction.is_empty());
            }
            _ => panic!("Expected recovery decision"),
        }
    }

    #[test]
    fn max_regeneration_limit_is_enforced() {
        let mut guardrails = ResponseGuardrails::default();
        let context = ResponseGuardrailContext {
            has_any_tools: true,
            has_recent_tool_failure: false,
        };
        let draft = AssistantDraft::new("I cannot use tools.", false);

        let first = guardrails.evaluate(&context, &draft);
        let second = guardrails.evaluate(&context, &draft);

        assert!(matches!(first, GuardrailDecision::Recover { .. }));
        assert!(matches!(second, GuardrailDecision::Accept));
    }

    #[test]
    fn tools_unavailable_claim_is_accepted_after_real_tool_failure() {
        let mut guardrails = ResponseGuardrails::default();
        let context = ResponseGuardrailContext {
            has_any_tools: true,
            has_recent_tool_failure: true,
        };
        let draft = AssistantDraft::new(
            "I can't use tools right now because that action failed.",
            false,
        );

        let decision = guardrails.evaluate(&context, &draft);
        assert!(matches!(decision, GuardrailDecision::Accept));
    }

    #[test]
    fn structured_error_object_counts_as_failure() {
        assert!(structured_payload_has_failure(&serde_json::json!({
            "error": {
                "code": "tool_failed",
                "message": "structured failure"
            }
        })));
    }

    #[test]
    fn active_turn_messages_include_mid_turn_steer_context() {
        let messages = vec![
            Message::user("earlier turn"),
            Message::user("current turn"),
            Message::Assistant {
                parts: Vec::new(),
                tool_requests: vec![ToolRequest {
                    id: "call_1".to_string(),
                    name: "network_probe".to_string(),
                    arguments: serde_json::json!({}),
                }],
            },
            Message::tool_structured("call_1", serde_json::json!({"error": "blocked by policy"})),
            Message::user("steer current turn"),
        ];

        assert_eq!(active_turn_messages(&messages, Some(1)), &messages[1..]);
    }

    #[test]
    fn active_turn_messages_ignore_prior_turn_without_completed_assistant_boundary() {
        let messages = vec![
            Message::user("earlier turn"),
            Message::Assistant {
                parts: Vec::new(),
                tool_requests: vec![ToolRequest {
                    id: "call_1".to_string(),
                    name: "network_probe".to_string(),
                    arguments: serde_json::json!({}),
                }],
            },
            Message::tool_structured("call_1", serde_json::json!({"error": "blocked by policy"})),
            Message::user("current turn"),
        ];

        assert_eq!(active_turn_messages(&messages, Some(3)), &messages[3..]);
    }
}
