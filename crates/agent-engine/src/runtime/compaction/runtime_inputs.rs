use std::path::PathBuf;

use alan_agent_protocol::{
    AppliedCompactionOutcome, CompactionMode, CompactionOutcome, CompactionReason,
    CompactionRequestMetadata, CompactionResult, CompactionSkipReason, CompactionTrigger,
    FailedCompactionOutcome, SkippedCompactionOutcome,
};

use crate::agent_machine::AgentMachine;

use super::super::transition::{NamespaceAgentFiles, NamespaceGeneration};

/// Active turn's system prompt and tool declarations passed to compaction when
/// opt-in KV-cache prefix reuse is enabled.
#[derive(Debug, Clone)]
pub(crate) struct CompactionPrefixReuse {
    pub(crate) session_key: String,
    pub(crate) system_prompt: String,
    pub(crate) tools: Vec<crate::llm::ToolDefinition>,
}

#[derive(Debug, Clone)]
pub(crate) struct CompactionRequest {
    mode: CompactionMode,
    trigger: CompactionTrigger,
    reason: CompactionReason,
    focus: Option<String>,
    additional_prompt_tokens: usize,
    calibrated_prompt_tokens: Option<usize>,
    prefix_reuse: Option<CompactionPrefixReuse>,
}

impl CompactionRequest {
    pub(crate) fn manual(focus: Option<String>) -> Self {
        Self {
            mode: CompactionMode::Manual,
            trigger: CompactionTrigger::Manual,
            reason: CompactionReason::ExplicitRequest,
            focus: normalize_compaction_focus(focus),
            additional_prompt_tokens: 0,
            calibrated_prompt_tokens: None,
            prefix_reuse: None,
        }
    }

    pub(crate) fn automatic_pre_turn() -> Self {
        Self {
            mode: CompactionMode::AutoPreTurn,
            trigger: CompactionTrigger::Auto,
            reason: CompactionReason::WindowPressure,
            focus: None,
            additional_prompt_tokens: 0,
            calibrated_prompt_tokens: None,
            prefix_reuse: None,
        }
    }

    pub(crate) fn automatic_mid_turn() -> Self {
        Self {
            mode: CompactionMode::AutoMidTurn,
            trigger: CompactionTrigger::Auto,
            reason: CompactionReason::ContinuationPressure,
            focus: None,
            additional_prompt_tokens: 0,
            calibrated_prompt_tokens: None,
            prefix_reuse: None,
        }
    }

    pub(crate) fn with_additional_prompt_tokens(mut self, additional_prompt_tokens: usize) -> Self {
        self.additional_prompt_tokens = additional_prompt_tokens;
        self
    }

    pub(crate) fn with_calibrated_prompt_tokens(mut self, calibrated_prompt_tokens: usize) -> Self {
        self.calibrated_prompt_tokens = Some(calibrated_prompt_tokens);
        self
    }

    pub(crate) fn with_prefix_reuse(
        mut self,
        session_key: String,
        system_prompt: String,
        tools: Vec<crate::llm::ToolDefinition>,
    ) -> Self {
        self.prefix_reuse = Some(CompactionPrefixReuse {
            session_key,
            system_prompt,
            tools,
        });
        self
    }

    pub(crate) fn mode(&self) -> CompactionMode {
        self.mode
    }

    pub(crate) fn trigger(&self) -> CompactionTrigger {
        self.trigger
    }

    pub(crate) fn reason(&self) -> CompactionReason {
        self.reason
    }

    pub(crate) fn focus(&self) -> Option<&str> {
        self.focus.as_deref()
    }

    pub(crate) fn additional_prompt_tokens(&self) -> usize {
        self.additional_prompt_tokens
    }

    pub(crate) fn calibrated_prompt_tokens(&self) -> Option<usize> {
        self.calibrated_prompt_tokens
    }

    pub(crate) fn prefix_reuse(&self) -> Option<&CompactionPrefixReuse> {
        self.prefix_reuse.as_ref()
    }

    pub(crate) fn metadata(&self) -> CompactionRequestMetadata {
        CompactionRequestMetadata {
            mode: self.mode,
            trigger: self.trigger,
            reason: self.reason,
            focus: self.focus.clone(),
        }
    }
}

fn normalize_compaction_focus(focus: Option<String>) -> Option<String> {
    focus.and_then(|focus| {
        let trimmed = focus.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct CompactionSettings {
    pub(super) max_output_tokens: i32,
    pub(super) supports_no_thinking: bool,
    pub(super) trigger_messages: usize,
    pub(super) keep_last: usize,
    pub(super) context_window_tokens: u32,
    pub(super) soft_trigger_ratio: f32,
    pub(super) hard_trigger_ratio: f32,
}

impl CompactionSettings {
    pub(crate) fn with_generation_limits(
        mut self,
        limit: u32,
        provider: &str,
        model: &str,
    ) -> Self {
        self.max_output_tokens = limit.min(super::COMPACTION_MAX_TOKENS as u32) as i32;
        self.supports_no_thinking = provider == "openai_chat_completions_compatible"
            && matches!(
                model,
                "deepseek/deepseek-v4.1-flash" | "deepseek-v4.1-flash"
            );
        self
    }

    pub(super) fn bound_request(
        &self,
        req: &mut alan_llm::GenerationRequest,
        input: usize,
        truncations: usize,
        prefix: bool,
    ) -> bool {
        let mut output = self.max_output_tokens;
        if self.context_window_tokens != 0 {
            output = (output as usize)
                .min((self.context_window_tokens as usize).saturating_sub(input))
                as i32;
        }
        if output == 0 {
            return false;
        }
        req.max_tokens = Some(output);
        if self.supports_no_thinking && (output <= 1024 || truncations > 0) {
            req.reasoning.effort = Some(alan_llm::ReasoningEffort::None);
        }
        if (truncations > 0 || output < self.max_output_tokens)
            && let Some(last) = req.messages.last_mut()
        {
            let directive = Self::directive(output, truncations);
            last.content = if prefix {
                format!("{}\n{directive}", crate::prompts::COMPACT_PROMPT.trim())
            } else {
                directive
            };
        }
        true
    }

    pub(super) fn directive(limit: i32, truncations: usize) -> String {
        // Leave room for formatting, tokenizer variance and provider reasoning.
        let target = (limit.min(2048) / (2 << truncations)).max(1);
        format!(
            "Summarize the conversation above. Output only a checkpoint within {target} tokens. Use fragments, not a turn-by-turn list. No tool calls."
        )
    }

    pub(crate) fn new(
        trigger_messages: usize,
        keep_last: usize,
        context_window_tokens: u32,
        soft_trigger_ratio: f32,
        hard_trigger_ratio: f32,
    ) -> Self {
        Self {
            max_output_tokens: super::COMPACTION_MAX_TOKENS,
            supports_no_thinking: false,
            trigger_messages,
            keep_last,
            context_window_tokens,
            soft_trigger_ratio,
            hard_trigger_ratio,
        }
    }
}

pub(crate) struct CompactionMemory {
    pub(super) enabled: bool,
    pub(super) store_dir: Option<PathBuf>,
    pub(super) process_path: String,
}

impl CompactionMemory {
    pub(crate) fn new(enabled: bool, store_dir: Option<PathBuf>, process_path: String) -> Self {
        Self {
            enabled,
            store_dir,
            process_path,
        }
    }
}

pub(crate) struct CompactionRuntime<'a> {
    pub(super) machine: &'a mut AgentMachine,
    pub(super) generation: NamespaceGeneration,
    pub(super) agent_files: NamespaceAgentFiles,
    pub(super) settings: CompactionSettings,
    pub(super) memory: CompactionMemory,
}

impl<'a> CompactionRuntime<'a> {
    pub(crate) fn new(
        machine: &'a mut AgentMachine,
        generation: NamespaceGeneration,
        agent_files: NamespaceAgentFiles,
        settings: CompactionSettings,
        memory: CompactionMemory,
    ) -> Self {
        Self {
            machine,
            generation,
            agent_files,
            settings,
            memory,
        }
    }
}

pub(super) fn compaction_warning_message(
    result: CompactionResult,
    error: &str,
    retry_count: u32,
    failure_streak: u32,
) -> String {
    let mut message = match result {
        CompactionResult::Degraded => format!(
            "Context compaction degraded after {retry_count} retry attempt(s): {error}. Used deterministic fallback summary."
        ),
        CompactionResult::Failure => format!(
            "Context compaction failed after {retry_count} retry attempt(s): {error}. Preserving existing context."
        ),
        _ => format!("Context compaction result {result:?}: {error}"),
    };

    if failure_streak >= 2 {
        message.push_str(
            " Repeated compaction degradation/failure detected; consider starting a new machine.",
        );
    }

    message
}

pub(super) fn compaction_success_result(retry_count: usize) -> CompactionResult {
    if retry_count > 0 {
        CompactionResult::Retry
    } else {
        CompactionResult::Success
    }
}

pub(super) fn skipped_outcome(
    request: &CompactionRequest,
    input_prompt_tokens: usize,
    reason: CompactionSkipReason,
) -> CompactionOutcome {
    CompactionOutcome::Skipped(SkippedCompactionOutcome {
        request: request.metadata(),
        input_prompt_tokens,
        reason,
    })
}

pub(super) fn applied_outcome(
    request: &CompactionRequest,
    input_prompt_tokens: usize,
    output_prompt_tokens: usize,
    retry_count: u32,
    result: CompactionResult,
) -> CompactionOutcome {
    CompactionOutcome::Applied(AppliedCompactionOutcome {
        request: request.metadata(),
        input_prompt_tokens,
        output_prompt_tokens,
        retry_count,
        result,
    })
}

pub(super) fn failed_outcome(
    request: &CompactionRequest,
    input_prompt_tokens: usize,
    retry_count: u32,
) -> CompactionOutcome {
    CompactionOutcome::Failed(FailedCompactionOutcome {
        request: request.metadata(),
        input_prompt_tokens,
        retry_count,
        result: CompactionResult::Failure,
    })
}
