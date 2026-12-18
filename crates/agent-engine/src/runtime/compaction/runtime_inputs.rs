use std::path::PathBuf;

use alan_agent_protocol::{
    CompactionMode, CompactionReason, CompactionRequestMetadata, CompactionTrigger,
};

use crate::agent_machine::AgentMachine;

use super::super::transition::{NamespaceAgentFiles, NamespaceGeneration};

#[derive(Debug, Clone)]
pub(crate) struct CompactionRequest {
    mode: CompactionMode,
    trigger: CompactionTrigger,
    reason: CompactionReason,
    focus: Option<String>,
    additional_prompt_tokens: usize,
    calibrated_prompt_tokens: Option<usize>,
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
    pub(super) trigger_messages: usize,
    pub(super) keep_last: usize,
    pub(super) context_window_tokens: u32,
    pub(super) soft_trigger_ratio: f32,
    pub(super) hard_trigger_ratio: f32,
}

impl CompactionSettings {
    pub(crate) fn new(
        trigger_messages: usize,
        keep_last: usize,
        context_window_tokens: u32,
        soft_trigger_ratio: f32,
        hard_trigger_ratio: f32,
    ) -> Self {
        Self {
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
