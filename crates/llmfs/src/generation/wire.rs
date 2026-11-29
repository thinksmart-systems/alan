//! Versioned wire records for a Generation's `events` stream.
//!
//! One JSON object per line. Records carry only bounded, non-secret provider
//! fields; raw provider bodies never reach this projection.

use alan_llm::{StreamChunk, TokenUsage, ToolCallDelta};
use serde::Serialize;

#[derive(Serialize)]
pub(crate) struct WireStreamEventV1 {
    version: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    done: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rejected: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    aborted: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking_signature: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    redacted_thinking: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    finish_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_response_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_response_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sequence_number: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    usage: Option<WireTokenUsage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call: Option<WireToolCallDelta>,
}

#[derive(Serialize)]
pub(crate) struct WireTokenUsage {
    prompt_tokens: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    cached_prompt_tokens: Option<i32>,
    completion_tokens: i32,
    total_tokens: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_tokens: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_creation_tokens: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cost_usd: Option<f64>,
}

#[derive(Serialize)]
struct WireToolCallDelta {
    index: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    arguments_delta: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    arguments: Option<String>,
}

impl From<TokenUsage> for WireTokenUsage {
    fn from(value: TokenUsage) -> Self {
        Self {
            prompt_tokens: value.prompt_tokens,
            cached_prompt_tokens: value.cached_prompt_tokens,
            completion_tokens: value.completion_tokens,
            total_tokens: value.total_tokens,
            reasoning_tokens: value.reasoning_tokens,
            cache_creation_tokens: value.cache_creation_tokens,
            cost_usd: value.cost_usd,
        }
    }
}

impl From<&ToolCallDelta> for WireToolCallDelta {
    fn from(value: &ToolCallDelta) -> Self {
        Self {
            index: value.index,
            id: value.id.clone(),
            name: value.name.clone(),
            arguments_delta: value.arguments_delta.clone(),
            arguments: value.arguments.clone(),
        }
    }
}

impl WireStreamEventV1 {
    pub(super) fn empty() -> Self {
        Self {
            version: 1,
            done: None,
            error: None,
            rejected: None,
            aborted: None,
            text: None,
            thinking: None,
            thinking_signature: None,
            redacted_thinking: None,
            finish_reason: None,
            provider_response_id: None,
            provider_response_status: None,
            sequence_number: None,
            usage: None,
            tool_call: None,
        }
    }

    pub(super) fn done() -> Self {
        Self {
            done: Some(true),
            ..Self::empty()
        }
    }

    pub(super) fn error(message: impl Into<String>) -> Self {
        Self {
            error: Some(message.into()),
            ..Self::empty()
        }
    }

    pub(super) fn rejected() -> Self {
        Self {
            rejected: Some(true),
            ..Self::empty()
        }
    }

    pub(super) fn aborted() -> Self {
        Self {
            aborted: Some(true),
            ..Self::empty()
        }
    }

    fn has_payload(&self) -> bool {
        self.done.is_some()
            || self.error.is_some()
            || self.rejected.is_some()
            || self.aborted.is_some()
            || self.text.is_some()
            || self.thinking.is_some()
            || self.thinking_signature.is_some()
            || self.redacted_thinking.is_some()
            || self.finish_reason.is_some()
            || self.provider_response_id.is_some()
            || self.provider_response_status.is_some()
            || self.sequence_number.is_some()
            || self.usage.is_some()
            || self.tool_call.is_some()
    }
}

pub(crate) fn event_line(event: WireStreamEventV1) -> Vec<u8> {
    let mut line = serde_json::to_string(&event)
        .expect("serialize llmfs stream event")
        .into_bytes();
    line.push(b'\n');
    line
}

/// Build one `events` record from the meaningful fields of a stream chunk, so a
/// non-text chunk (thinking, usage, finish metadata, tool-call delta) is not
/// dropped. Returns `None` for a chunk with nothing to record.
pub(crate) fn chunk_record(chunk: &StreamChunk) -> Option<String> {
    let event = WireStreamEventV1 {
        done: None,
        error: None,
        rejected: None,
        aborted: None,
        text: chunk.text.clone(),
        thinking: chunk.thinking.clone(),
        thinking_signature: chunk.thinking_signature.clone(),
        redacted_thinking: chunk.redacted_thinking.clone(),
        finish_reason: chunk.finish_reason.clone(),
        provider_response_id: chunk.provider_response_id.clone(),
        provider_response_status: chunk.provider_response_status.clone(),
        sequence_number: chunk.sequence_number,
        usage: chunk.usage.map(Into::into),
        tool_call: chunk.tool_call_delta.as_ref().map(Into::into),
        ..WireStreamEventV1::empty()
    };
    if !event.has_payload() {
        None
    } else {
        Some(serde_json::to_string(&event).expect("serialize llmfs stream event"))
    }
}
