//! LLM provider adapters for alan.
//!
//! This crate provides a unified, trait-based interface for different LLM providers
//! with support for both sync and streaming generation.
//!
//! Pure protocol drivers (`openai_responses`, `openai_chat`,
//! `anthropic_messages`, `gemini_generate_content`, `decisions_native`) are
//! separated from first-party [`routing::ProviderPreset`]s (`openai`,
//! `chatgpt`, `vertex_gemini`, `openrouter`, `typesafe`, `commandcode`,
//! `opencode_go`, `opencode_zen`, `deepseek`). Quartermaster (`q`) packages
//! remain the extension path for external protocols.
//!
//! # Architecture
//!
//! ```text
//! ┌─────────────────────────────────────────┐
//! │         LlmProvider (trait)             │
//! │  - generate()    - chat()               │
//! │  - generate_stream() - provider_name()  │
//! └─────────────┬───────────────────────────┘
//!               │ implements
//!     ┌─────────┼─────────┬─────────┐
//!     ▼         ▼         ▼         ▼
//! ┌──────────────┐ ┌──────────────┐ ┌──────────────────┐ ┌──────────────┐
//! │Google Gemini │ │OpenAI        │ │Anthropic         │ │OpenRouter    │
//! │GenerateContent│ │Responses/Chat│ │Messages          │ │(OpenAI Chat  │
//! │Client        │ │Clients       │ │Client            │ │Completions)  │
//! └──────────────┘ └──────────────┘ └──────────────────┘ └──────────────┘
//! ```
//!
//! # Example
//!
//! ```rust,ignore
//! use alan_llm::{LlmProvider, GenerationRequest};
//!
//! async fn example(provider: &mut dyn LlmProvider) {
//!     let request = GenerationRequest::new()
//!         .with_system_prompt("You are helpful")
//!         .with_user_message("Hello!");
//!     
//!     let response = provider.generate(request).await.unwrap();
//!     println!("{}", response.content);
//! }
//! ```

#![deny(unsafe_code)]

pub use alan_agent_protocol::{ReasoningControls, ReasoningEffort};

#[cfg(feature = "provider-anthropic-adapter")]
pub mod anthropic_messages;
#[cfg(feature = "provider-openai")]
pub mod chatgpt_responses;
pub mod factory;
mod failure;
mod failure_kind;
pub mod gemini_catalog;
#[cfg(feature = "provider-vertex")]
pub mod google_gemini_generate_content;
mod message;
#[cfg(any(test, feature = "mock"))]
pub mod mock;
mod model;
#[cfg(feature = "provider-openai")]
pub mod openai_chat_completions;
#[cfg(feature = "provider-openai")]
pub mod openai_responses;
#[cfg(feature = "provider-openrouter")]
pub mod openrouter;
/// Lightweight OpenRouter configuration defaults when the OpenRouter client is disabled.
#[cfg(not(feature = "provider-openrouter"))]
pub mod openrouter {
    pub use crate::provider_meta::OPENROUTER_BASE_URL;
}
pub use failure::{
    ChatgptSubscriptionLimitError, ChatgptSubscriptionLimitKind, safe_failure_reason,
    safe_finish_reason,
};
pub use failure_kind::{ProviderFailure, ProviderFailureKind, parse_retry_after_secs};
// Used by every HTTP provider client; unused only in provider-less builds.
#[cfg_attr(not(feature = "provider-openai"), allow(dead_code))]
mod custom_headers;
mod provider;
mod provider_meta;
pub mod quota;
pub mod routing;
#[cfg(feature = "provider-openai")]
pub mod session_affinity;
mod sse;

#[cfg(feature = "provider-anthropic-adapter")]
pub use anthropic_messages::AnthropicMessagesClient;
#[cfg(feature = "provider-openai")]
pub use chatgpt_responses::ChatgptResponsesClient;
#[cfg(feature = "provider-vertex")]
pub use google_gemini_generate_content::{
    GoogleGeminiGenerateContentClient, VertexAuth, VertexClientConfig,
};
pub use message::{Message, MessageContentPart, MessageRole};
#[cfg(any(test, feature = "mock"))]
pub use mock::MockLlmProvider;
pub use model::{
    CompatibilityTier, GenerationRequest, GenerationResponse, InstructionRole,
    ProviderCapabilities, StreamChunk, TokenUsage, ToolCall, ToolCallDelta, ToolDefinition,
};
#[cfg(feature = "provider-openai")]
pub use openai_chat_completions::OpenAiChatCompletionsClient;
#[cfg(feature = "provider-openai")]
pub use openai_responses::{OpenAiResponsesClient, OpenAiResponsesTransport};
#[cfg(feature = "provider-openrouter")]
pub use openrouter::OpenRouterClient;
pub use provider::{LlmProvider, ProviderModel, SharedLlmProvider};
pub use provider_meta::{
    ReasoningEffortMap, elective_text_token_discount, supports_non_reasoning_checkpoint,
};
pub use sse::SseEventParser;

#[cfg(test)]
mod safe_failure_tests;

#[cfg(test)]
mod tests;

mod decision;
pub use decision::{
    CalibrationKind, DecisionAnswer, DecisionLevel, DecisionOption, DecisionQuestion,
    DecisionRequest, DecisionResponse, MAX_DECISION_ID_BYTES, MAX_DECISION_MODEL_OVERRIDE_BYTES,
    MAX_DECISION_OPTIONS, MAX_DECISION_QUESTIONS, MAX_DECISION_REQUEST_BYTES,
    MalformedDecisionResponse,
};

mod decision_fallback;
pub use decision_fallback::{
    FallbackDecisionEvaluator, SafeMalformedDecisionDetail, build_fallback_generation_request,
    decide_via_generation, decode_fallback_generation_response,
};

mod evaluation;
pub use evaluation::{
    CHOICE_EVALUATION_NONE_OPTION_ID, CHOICE_EVALUATION_QUESTION_ID, ChoiceEvaluationRequest,
    ChoiceEvaluationResponse, EvaluationCandidate, EvaluationSelection,
    MalformedEvaluationResponse,
};

mod typesafe_evaluation;
pub use typesafe_evaluation::TypesafeEvaluationClient;

/// Resolve a Host-managed OpenCode bearer token and optional organization ID,
/// returning `None` for a missing grant.
pub async fn resolve_opencode_oauth_auth_parts(
    storage_path: Option<std::path::PathBuf>,
    credential_id: &str,
) -> anyhow::Result<Option<(String, Option<String>)>> {
    use alan_auth::opencode::{OpenCodeAuthConfig, OpenCodeAuthError, OpenCodeAuthManager};

    let manager = OpenCodeAuthManager::with_credential_id(
        OpenCodeAuthConfig::with_storage_path(storage_path),
        credential_id,
    )?;
    match manager.auth_header_parts().await {
        Ok(parts) => Ok(Some(parts)),
        Err(error)
            if matches!(
                error.downcast_ref::<OpenCodeAuthError>(),
                Some(OpenCodeAuthError::NotLoggedIn)
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// Resolve a Host-managed OpenCode bearer token, returning `None` for a missing grant.
pub async fn resolve_opencode_oauth_access_token(
    storage_path: Option<std::path::PathBuf>,
    credential_id: &str,
) -> anyhow::Result<Option<String>> {
    Ok(
        resolve_opencode_oauth_auth_parts(storage_path, credential_id)
            .await?
            .map(|(token, _)| token),
    )
}
