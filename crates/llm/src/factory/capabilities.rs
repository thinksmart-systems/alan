//! Capability matrices for legacy `ProviderType` identities.
//!
//! Split out of `factory.rs` to keep each module well below the 1000-line cap.
//! Driver/preset capability metadata will be projected from here until Slice 3
//! exposes `/mnt/llm/drivers/<driver>/capabilities`.

use super::ProviderType;
use crate::{CompatibilityTier, InstructionRole, ProviderCapabilities};

impl ProviderType {
    /// Whether this provider type ships a dedicated native calibrated Decisions endpoint.
    pub fn supports_native_decisions(self) -> bool {
        matches!(
            self,
            ProviderType::Magpie
                | ProviderType::GoogleGeminiGenerateContent
                | ProviderType::OpenAiResponses
                | ProviderType::OpenRouter
                | ProviderType::TypesafeEvaluation
        )
    }

    /// Default decision calibration advertised by this provider type before any
    /// opt-in `decision_fallback` override on [`super::ProviderConfig`].
    pub fn default_decision_calibration(self) -> Option<crate::CalibrationKind> {
        self.supports_native_decisions()
            .then_some(crate::CalibrationKind::Calibrated)
    }

    pub fn capabilities(self) -> ProviderCapabilities {
        match self {
            ProviderType::Magpie => ProviderCapabilities {
                supports_streaming_text: true,
                supports_streaming_tool_calls: true,
                supports_provider_response_id: true,
                supports_provider_response_status: false,
                supports_reasoning_text: true,
                supports_reasoning_signature: false,
                supports_reasoning_effort_control: true,
                supports_redacted_thinking: false,
                supports_multimodal_input: true,
                supports_document_input: false,
                supports_cached_token_usage: true,
                supports_server_managed_continuation: false,
                supports_background_execution: false,
                supports_retrieve_cancel: false,
                supports_provider_compaction: false,
                instruction_role: InstructionRole::System,
                compatibility_tier: CompatibilityTier::TierBFullFidelityStateless,
            },
            ProviderType::GoogleGeminiGenerateContent => ProviderCapabilities {
                supports_streaming_text: true,
                supports_streaming_tool_calls: true,
                supports_provider_response_id: true,
                supports_provider_response_status: false,
                supports_reasoning_text: true,
                supports_reasoning_signature: true,
                supports_reasoning_effort_control: true,
                supports_redacted_thinking: false,
                supports_multimodal_input: true,
                supports_document_input: true,
                supports_cached_token_usage: true,
                supports_server_managed_continuation: false,
                supports_background_execution: false,
                supports_retrieve_cancel: false,
                supports_provider_compaction: false,
                instruction_role: InstructionRole::System,
                compatibility_tier: CompatibilityTier::TierBFullFidelityStateless,
            },
            ProviderType::ChatgptResponses => ProviderCapabilities {
                supports_streaming_text: true,
                supports_streaming_tool_calls: true,
                supports_provider_response_id: true,
                supports_provider_response_status: true,
                supports_reasoning_text: true,
                supports_reasoning_signature: true,
                supports_reasoning_effort_control: true,
                supports_redacted_thinking: false,
                supports_multimodal_input: false,
                supports_document_input: false,
                supports_cached_token_usage: true,
                supports_server_managed_continuation: false,
                supports_background_execution: false,
                supports_retrieve_cancel: false,
                supports_provider_compaction: false,
                instruction_role: InstructionRole::ResponsesInstructions,
                compatibility_tier: CompatibilityTier::TierCBestEffortCompatible,
            },
            ProviderType::OpenAiResponses => ProviderCapabilities {
                supports_streaming_text: true,
                supports_streaming_tool_calls: true,
                supports_provider_response_id: true,
                supports_provider_response_status: true,
                supports_reasoning_text: true,
                supports_reasoning_signature: true,
                supports_reasoning_effort_control: true,
                supports_redacted_thinking: false,
                supports_multimodal_input: true,
                supports_document_input: true,
                supports_cached_token_usage: true,
                supports_server_managed_continuation: true,
                supports_background_execution: true,
                supports_retrieve_cancel: true,
                supports_provider_compaction: true,
                instruction_role: InstructionRole::ResponsesInstructions,
                compatibility_tier: CompatibilityTier::TierAFullFidelityStateful,
            },
            ProviderType::OpenAiChatCompletions => ProviderCapabilities {
                supports_streaming_text: true,
                supports_streaming_tool_calls: true,
                supports_provider_response_id: true,
                supports_provider_response_status: false,
                supports_reasoning_text: true,
                supports_reasoning_signature: false,
                supports_reasoning_effort_control: true,
                supports_redacted_thinking: false,
                supports_multimodal_input: true,
                supports_document_input: true,
                supports_cached_token_usage: true,
                supports_server_managed_continuation: false,
                supports_background_execution: false,
                supports_retrieve_cancel: false,
                supports_provider_compaction: false,
                instruction_role: InstructionRole::Developer,
                compatibility_tier: CompatibilityTier::TierBFullFidelityStateless,
            },
            ProviderType::OpenAiChatCompletionsCompatible => ProviderCapabilities {
                supports_streaming_text: true,
                supports_streaming_tool_calls: true,
                supports_provider_response_id: false,
                supports_provider_response_status: false,
                supports_reasoning_text: false,
                supports_reasoning_signature: false,
                supports_reasoning_effort_control: true,
                supports_redacted_thinking: false,
                supports_multimodal_input: false,
                supports_document_input: false,
                supports_cached_token_usage: false,
                supports_server_managed_continuation: false,
                supports_background_execution: false,
                supports_retrieve_cancel: false,
                supports_provider_compaction: false,
                instruction_role: InstructionRole::System,
                compatibility_tier: CompatibilityTier::TierCBestEffortCompatible,
            },
            ProviderType::OpenRouter => ProviderCapabilities {
                supports_streaming_text: true,
                supports_streaming_tool_calls: true,
                supports_provider_response_id: true,
                supports_provider_response_status: false,
                supports_reasoning_text: true,
                supports_reasoning_signature: true,
                supports_reasoning_effort_control: true,
                supports_redacted_thinking: false,
                supports_multimodal_input: true,
                supports_document_input: false,
                supports_cached_token_usage: true,
                supports_server_managed_continuation: false,
                supports_background_execution: false,
                supports_retrieve_cancel: false,
                supports_provider_compaction: false,
                instruction_role: InstructionRole::System,
                compatibility_tier: CompatibilityTier::TierCBestEffortCompatible,
            },
            ProviderType::TypesafeEvaluation => ProviderCapabilities {
                supports_streaming_text: false,
                supports_streaming_tool_calls: false,
                supports_provider_response_id: false,
                supports_provider_response_status: false,
                supports_reasoning_text: false,
                supports_reasoning_signature: false,
                supports_reasoning_effort_control: false,
                supports_redacted_thinking: false,
                supports_multimodal_input: false,
                supports_document_input: false,
                supports_cached_token_usage: false,
                supports_server_managed_continuation: false,
                supports_background_execution: false,
                supports_retrieve_cancel: false,
                supports_provider_compaction: false,
                instruction_role: InstructionRole::System,
                compatibility_tier: CompatibilityTier::TierCBestEffortCompatible,
            },
            ProviderType::AnthropicMessages => ProviderCapabilities {
                supports_streaming_text: true,
                supports_streaming_tool_calls: true,
                supports_provider_response_id: true,
                supports_provider_response_status: false,
                supports_reasoning_text: true,
                supports_reasoning_signature: true,
                supports_reasoning_effort_control: true,
                supports_redacted_thinking: true,
                supports_multimodal_input: true,
                supports_document_input: true,
                supports_cached_token_usage: true,
                supports_server_managed_continuation: false,
                supports_background_execution: false,
                supports_retrieve_cancel: false,
                supports_provider_compaction: false,
                instruction_role: InstructionRole::AnthropicSystem,
                compatibility_tier: CompatibilityTier::TierBFullFidelityStateless,
            },
        }
    }
}
