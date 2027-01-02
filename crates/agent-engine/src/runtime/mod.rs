//! Agent Runtime — the execution engine for the AI Turing Machine.
//!
//! Drives the agent loop: receive input → LLM generation → tool execution → state transition.

mod async_workstreams;
mod child_agents;
mod child_run_termination_tool;
mod child_runs;
pub mod compaction;
#[cfg(test)]
mod context_taint_tests;
mod controller;
pub mod cron_streams;
mod delegated_child_run;
mod delegated_skill_evidence;
mod delegated_skill_tool;
mod delegation_capabilities;
mod engine;
pub mod executable_arena;
mod guardian;
mod interaction_tools;
pub use interaction_tools::parse_structured_user_input_request;
mod launch_config;
mod loop_guard;
pub mod mcp;
mod memory_domains;
pub mod memory_dream;
mod memory_flush;
mod memory_promotion;
pub mod memory_proposals;
mod memory_recall;
mod memory_surfaces;
pub mod metrics;
pub mod model_binding;
mod mount_request_tool;
pub mod package_control;
mod package_control_tool;
mod project_startup;
pub mod project_workstreams;
mod prompt_cache;
pub(crate) mod queue_publication;
pub mod service_activation;
mod service_activation_tool;
mod shadow_evaluation;
mod smart_approval;
mod steering_queue;
mod subagent_tool;
mod submission_handlers;
pub(crate) mod system1;
mod task_budget;
#[cfg(test)]
pub(crate) mod test_host_mount;
mod tool_authorization;
mod tool_batch;
mod tool_effect_lifecycle;
mod tool_execution;
pub mod tool_packages;
pub use tool_packages::{EphemeralSecretFile, ToolPackageManifest, ToolSecretRef};
mod tool_policy;
pub(crate) use tool_policy::{
    CONTEXT_TAINT_GATE_POLICY_SOURCE, SandboxConfinement, ToolPolicyDecision,
    evaluate_tool_policy_with_posture,
};
mod tool_policy_hook;
pub use tool_policy_hook::{HookDecision, ToolPolicyHook};
mod tool_presentation;
mod tool_resolution;
mod transition;
pub(crate) use transition::DecisionProvenance;
pub use transition::validate_response_schema;
pub(crate) use transition::{
    NamespaceDecisionConnection, NamespaceOperationCleanup, NamespaceOperationUncertainty,
    read_action_evidence,
};
mod turn_input;
mod turn_memory;
mod turn_support;
mod ui_surfaces;
mod virtual_tool;
mod virtual_tools;
pub mod write_isolation;

pub use async_workstreams::{
    AsyncWorkstreamInfo, AsyncWorkstreamRegistry, AsyncWorkstreamStatus, DispatchObservation,
};
pub use child_runs::{
    ChildRunRecord, ChildRunRegistryError, ChildRunStatus, ChildRunTerminationMode,
    ChildRunTerminationRequest,
};
pub use controller::{
    AgentMachineDurabilityState, RuntimeController, RuntimeHandle, RuntimeStartupMetadata,
};
pub use cron_streams::{
    CronStreamExecutionSpec, CronStreamFinalizeOutcome, CronStreamPrepareResult,
    check_per_run_budget, finalize_stateful_cron_stream_run, maybe_compact_rollout_checkpoint,
    prepare_stateful_cron_stream_run,
};
pub use engine::spawn_with_namespace_environment;
pub use executable_arena::{
    ArenaBakeoffResult, ArenaCandidateOutcome, ArenaContenderRequest, ArenaContenderWorkspace,
    ArenaExitFlushRegistry, ArenaExitFlushReport, ArenaMode, ArenaScoreEntry, ArenaSpawnFn,
    ArenaSubagentOutput, ArenaVerifierRequest, ArenaVerifierScorecard, ArenaWinnerFlushOutcome,
    ArenaWinnerFlushRequest, ArenaWorkspaceBackingKind, ArenaWorkspaceCreateRequest,
    ArenaWorkspaceInspection, ArenaWorkspacePort, BranchFsApClient, BranchRecordView,
    DEFAULT_ARENA_CONTENDER_MOUNT_TARGET, DEFAULT_MAX_EXECUTABLE_ARENA_CONTENDERS,
    ExecutableArenaCoordinator, ExecutableArenaError, ExecutableArenaRequest,
    ensure_active_executable_arena_sandbox, ensure_executable_arena_sandbox,
};
pub use launch_config::{AgentConfig, AgentProcessConfig, effective_core_config_for_runtime};
pub use memory_domains::{
    DomainRecallScope, MemoryDomain, list_existing_memory_domains, resolve_domain_store_dir,
    validate_domain_slug,
};
pub use memory_dream::{
    AppliedCompanionScriptOutcome, AppliedReflectionOutcome, BlindJudgeVerdict, BlindJudgeWinner,
    DEFAULT_BLIND_JUDGE_MAX_CONTROL_FRAMES, DEFAULT_BLIND_JUDGE_MAX_FAILURE_FRAMES,
    DEFAULT_DREAM_BRIEF_TIME, DEFAULT_QUIET_HOURS_THRESHOLD, DEFAULT_QUIET_ROLLOUT_THRESHOLD,
    DEFAULT_REFLECTION_MIN_ROLLOUTS, DREAM_STATE_FILENAME, DecisionPointEvalDelta,
    DreamAnalysisPatch, DreamAnalyzedConflict, DreamAnalyzedFact, DreamAnalyzedReflection,
    DreamBriefConflict, DreamBudget, DreamInboxDisposition, DreamOrganizeFile, DreamOrganizePlan,
    DreamReflectionProposal, DreamRunOutcome, DreamState, ExportedRollout, MAX_BRIEF_REFLECTIONS,
    MEMORY_INDEX_FILENAME, MemoryHygienePolicy, MemoryHygieneReport, PendingMorningBrief,
    ProposedSkillScript, REFLECTION_PROPOSALS_DIR, ReflectionDimension, ReflectionTargetKind,
    TransferableExperience, aggregate_recurring_reflections, apply_reflection_proposal,
    consume_morning_brief_for_local_now, deterministic_decision_point_evaluator,
    discover_unconsolidated_rollouts, dismiss_morning_brief_for_local_today,
    dismiss_reflection_proposal, dream_state_path, evaluate_morning_brief_for_local_now,
    export_finished_rollout, extract_arena_contrast_signals,
    extract_arena_contrast_signals_from_text, extract_deterministic_failure_signals,
    filter_proposals_by_decision_point_eval, filter_proposals_with_blind_llm_judge,
    load_dream_state, load_reflection_proposal, load_reflection_proposals,
    load_rollout_items_for_proposals, parse_blind_judge_verdict, persist_reflection_proposals,
    proposed_is_slot_a, revert_applied_reflection, run_memory_dream_with_client,
    run_memory_store_hygiene, save_dream_state_atomic, validate_brief_time, validate_organize_plan,
};
pub use memory_proposals::{
    CommittedMemoryProposal, MEMORY_PROPOSALS_JSON_FILE, MEMORY_PROPOSALS_MARKDOWN_FILE,
    MemoryProposal, MemoryProposalCommitOutcome, MemoryProposalKind, apply_memory_proposals,
    commit_memory_proposals_over_ap, extract_memory_proposals, render_proposals_markdown,
};
pub use memory_recall::{
    MemorySearchHit, build_turn_recall_bundle_for_domains, search_memory_domains,
    search_memory_store,
};
pub use memory_surfaces::project_summary::{
    ProjectContinuitySummary, ProjectContinuitySummaryView, ProjectSummaryDeleteOutcome,
    ProjectSummaryEdit, ProjectSummaryOrigin, ProjectSummaryRevisionSnapshot,
    delete_project_summary, derive_project_key, edit_project_summary, inspect_project_summary,
    rollback_project_summary,
};
pub use project_startup::{
    ProjectStartupContext, ProjectWorkstreamStoreRef, format_project_ledger_and_inbox_summary,
    render_project_startup_context,
};
pub use project_workstreams::{
    CronStreamPolicy, INBOX_DIGEST_VERSION, InboxDigestEntry, InboxDigestStatus,
    MAX_INBOX_SUMMARY_CHARS, PROJECT_BINDING_VERSION, PROJECT_LEDGER_VERSION, ProjectBinding,
    ProjectLedger, StreamLeaseAcquireResult, StreamLeaseGuard, StreamLeaseHolderKind,
    StreamLeaseMetadata, StreamLeaseObservation, WORKSTREAM_RECORD_VERSION, WorkstreamCounts,
    WorkstreamPersistence, WorkstreamRecord, WorkstreamState, WorkstreamWriteMode,
    archive_workstream, archive_workstream_with_lease, bind_project_dir, binding_path,
    complete_workstream, idle_workstream, inbox_dir, inbox_entry_path, ledger_path,
    list_inbox_digests, list_project_bindings, list_unread_inbox_digests, load_inbox_digest,
    load_project_binding, load_project_ledger, load_workstream_record,
    mark_all_inbox_digests_digested, mark_inbox_digest_digested, pause_workstream_error,
    project_dir, resolve_bound_project, resume_workstream, scrub_inbox_summary, stream_path,
    streams_dir, unbind_project_by_key, unbind_project_dir, upsert_workstream,
    validate_project_key, workstream_counts, write_inbox_digest,
};
pub use shadow_evaluation::EvaluationSurface;
pub use transition::{
    NamespaceDecision, NamespaceDecisionFailure, NamespaceDecisionUncertainty, NamespaceEvaluation,
    NamespaceEvaluationFailure, NamespaceEvaluationUncertainty, NamespaceRuntimeEnvironment,
    NamespaceToolActionOutput, NamespaceTurnOutput, NamespaceTurnRuntime,
    NamespaceTurnRuntimeConfig,
};
pub use write_isolation::{
    IsolatedSourceMode, IsolatedWorkspaceAllocation, IsolatedWorkspaceBacking,
    IsolatedWorkspaceRequest, OpaqueResourcePath, SharedWriteGuard, SharedWriteQueueRegistry,
    WorkspaceIsolationPort, WorkspaceMergeHandoff, WorkspaceSyncConflict, WorkspaceSyncStatus,
};

// Re-export the memory-promotion job for internal runtime modules.
pub(crate) use memory_promotion::TurnMemoryPromotionJob;

/// Configuration for the agent runtime
#[derive(Clone)]
pub struct RuntimeConfig {
    /// Maximum number of tool loops per turn (0 = unlimited)
    pub max_tool_loops: usize,
    /// Maximum consecutive repeats of the same tool call
    pub tool_repeat_limit: usize,
    /// LLM request timeout in seconds
    pub llm_request_timeout_secs: u64,
    /// Temperature for generation
    pub temperature: f32,
    /// Max tokens for generation
    pub max_tokens: u32,
    /// Whether to enable prompt snapshots for debugging
    pub prompt_snapshot_enabled: bool,
    /// Maximum characters for prompt snapshots
    pub prompt_snapshot_max_chars: usize,
    /// Context compaction trigger threshold (number of messages)
    pub compaction_trigger_messages: usize,
    /// Number of recent messages to keep after compaction
    pub compaction_keep_last: usize,
    /// Prompt context window budget used for compaction heuristics.
    pub context_window_tokens: u32,
    /// Utilization ratio at which automatic compaction should first attempt a silent flush.
    pub compaction_soft_trigger_ratio: f32,
    /// Utilization ratio at which automatic compaction becomes mandatory.
    pub compaction_hard_trigger_ratio: f32,
    /// Opt-in experimental mode: preserve active system prompt & tools prefix during compaction.
    pub compaction_preserve_kv_cache_prefix: bool,
    /// Governance configuration for policy loading/profile selection.
    pub governance: alan_agent_protocol::GovernanceConfig,
    /// Loaded policy engine for this runtime/machine.
    pub policy_engine: crate::policy::PolicyEngine,
    /// Explicit invocation-only trust posture (never loaded from Config or rollouts).
    pub trust_posture: crate::policy::TrustPosture,
    /// Optional dedicated Connection profile for Guardian escalation reviews.
    pub guardian_profile: Option<String>,
    /// Optional dedicated Connection profile for Smart Approval (`--smart`) System 1 evaluation.
    pub smart_evaluator_profile: Option<String>,
    /// Guardian escalation budget, custom policy path, and fallback limits.
    pub guardian: crate::config::GuardianConfig,
    /// Request-control intent carried by runtime/machine launch.
    pub request_control_intent: crate::RequestControlIntent,
    /// Streaming strategy (`auto`/`on`/`off`).
    pub streaming_mode: crate::config::StreamingMode,
    /// Recovery strategy when streaming is interrupted after visible output.
    pub partial_stream_recovery_mode: crate::config::PartialStreamRecoveryMode,
    /// Whether machine durability is required for startup.
    pub durability_required: bool,
    /// Durable service backing inherited by child Agent Processes.
    pub store_bindings: Option<crate::AgentRuntimeStoreBindings>,
    /// Memory Service backing available to the owner for proposal commits.
    pub memory_store_backing: Option<std::path::PathBuf>,
    /// Delegated Memory handles allow recall without automatic writes to the parent's store.
    pub memory_store_read_only: bool,
    /// Owner goal service directory (`System Store/services/goals`) for read-only `goal_ref` projection.
    pub goals_dir: Option<std::path::PathBuf>,
    /// Whether to expose the full Root `spawn_subagent` contract. Restricted
    /// Worker launches require a separate Host-issued coordinator lease.
    pub ad_hoc_subagent_spawn_enabled: bool,
    /// Prompt composition mode (`Append` default or `Replace` custom prompt).
    pub system_prompt_mode: crate::SystemPromptMode,
    /// Optional default JSON Schema constraining assistant output.
    pub response_schema: Option<serde_json::Value>,
    /// Optional host-supplied synchronous Tool policy hook.
    pub tool_policy_hook: Option<std::sync::Arc<dyn ToolPolicyHook>>,
    /// Optional explicitly-bound project startup context for Root Agent.
    pub project_startup_context: Option<ProjectStartupContext>,
    /// When true, bypass Project Ledger prompt injection and workstream ledger persistence.
    pub ephemeral_context: bool,
}

impl std::fmt::Debug for RuntimeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeConfig")
            .field("max_tool_loops", &self.max_tool_loops)
            .field("tool_repeat_limit", &self.tool_repeat_limit)
            .field("context_window_tokens", &self.context_window_tokens)
            .field("trust_posture", &self.trust_posture)
            .field("system_prompt_mode", &self.system_prompt_mode)
            .field("has_response_schema", &self.response_schema.is_some())
            .field("has_tool_policy_hook", &self.tool_policy_hook.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            max_tool_loops: 0, // Unlimited by default
            tool_repeat_limit: 0,
            llm_request_timeout_secs: crate::config::DEFAULT_LLM_REQUEST_TIMEOUT_SECS as u64,
            temperature: 0.3,
            max_tokens: crate::config::DEFAULT_MAX_TOKENS,
            prompt_snapshot_enabled: false,
            prompt_snapshot_max_chars: 8000,
            compaction_trigger_messages: 60,
            compaction_keep_last: 20,
            context_window_tokens: crate::config::Config::default()
                .effective_context_window_tokens(),
            compaction_soft_trigger_ratio: crate::config::Config::default()
                .effective_compaction_soft_trigger_ratio(),
            compaction_hard_trigger_ratio: crate::config::Config::default()
                .effective_compaction_hard_trigger_ratio(),
            compaction_preserve_kv_cache_prefix: false,
            governance: alan_agent_protocol::GovernanceConfig::default(),
            policy_engine: crate::policy::PolicyEngine::autonomous(),
            trust_posture: crate::policy::TrustPosture::Governed,
            guardian_profile: None,
            smart_evaluator_profile: None,
            guardian: crate::config::GuardianConfig::default(),
            request_control_intent: crate::RequestControlIntent::default(),
            streaming_mode: crate::config::StreamingMode::Auto,
            partial_stream_recovery_mode: crate::config::PartialStreamRecoveryMode::ContinueOnce,
            durability_required: false,
            store_bindings: None,
            memory_store_backing: None,
            memory_store_read_only: false,
            goals_dir: None,
            ad_hoc_subagent_spawn_enabled: true,
            system_prompt_mode: crate::SystemPromptMode::Append,
            response_schema: None,
            tool_policy_hook: None,
            project_startup_context: None,
            ephemeral_context: false,
        }
    }
}

impl From<&crate::config::Config> for RuntimeConfig {
    fn from(config: &crate::config::Config) -> Self {
        Self {
            max_tool_loops: config.max_tool_loops.unwrap_or(0),
            tool_repeat_limit: config.tool_repeat_limit,
            llm_request_timeout_secs: config.llm_request_timeout_secs as u64,
            temperature: 0.3,
            max_tokens: config.effective_max_tokens(),
            prompt_snapshot_enabled: config.prompt_snapshot_enabled,
            prompt_snapshot_max_chars: config.prompt_snapshot_max_chars,
            compaction_trigger_messages: 60,
            compaction_keep_last: 20,
            context_window_tokens: config.effective_context_window_tokens(),
            compaction_soft_trigger_ratio: config.effective_compaction_soft_trigger_ratio(),
            compaction_hard_trigger_ratio: config.effective_compaction_hard_trigger_ratio(),
            compaction_preserve_kv_cache_prefix: config.compaction_preserve_kv_cache_prefix,
            governance: alan_agent_protocol::GovernanceConfig::default(),
            policy_engine: crate::policy::PolicyEngine::autonomous(),
            trust_posture: crate::policy::TrustPosture::Governed,
            guardian_profile: config.guardian_profile.clone(),
            smart_evaluator_profile: config.smart_evaluator_profile.clone(),
            guardian: config.guardian.clone(),
            request_control_intent: crate::RequestControlIntent::from_config(config),
            streaming_mode: config.streaming_mode,
            partial_stream_recovery_mode: config.partial_stream_recovery_mode,
            durability_required: config.durability.required,
            store_bindings: None,
            memory_store_backing: None,
            memory_store_read_only: false,
            goals_dir: None,
            ad_hoc_subagent_spawn_enabled: true,
            system_prompt_mode: crate::SystemPromptMode::Append,
            response_schema: None,
            tool_policy_hook: None,
            project_startup_context: None,
            ephemeral_context: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_runtime_config_default() {
        let config = RuntimeConfig::default();
        assert_eq!(config.max_tool_loops, 0); // Unlimited
        assert_eq!(config.tool_repeat_limit, 0);
        assert_eq!(
            config.llm_request_timeout_secs,
            crate::config::DEFAULT_LLM_REQUEST_TIMEOUT_SECS as u64
        );
        assert_eq!(config.temperature, 0.3);
        assert_eq!(config.max_tokens, 65_536);
        assert!(!config.prompt_snapshot_enabled);
        assert_eq!(config.prompt_snapshot_max_chars, 8000);
        assert_eq!(config.compaction_trigger_messages, 60);
        assert_eq!(config.compaction_keep_last, 20);
        assert_eq!(config.context_window_tokens, 1_050_000);
        assert!((config.compaction_soft_trigger_ratio - 0.72).abs() < f32::EPSILON);
        assert!((config.compaction_hard_trigger_ratio - 0.8).abs() < f32::EPSILON);
        assert_eq!(config.streaming_mode, crate::config::StreamingMode::Auto);
        assert_eq!(
            config.partial_stream_recovery_mode,
            crate::config::PartialStreamRecoveryMode::ContinueOnce
        );
        assert!(!config.durability_required);
    }

    #[test]
    fn test_runtime_config_clone() {
        let config = RuntimeConfig::default();
        let cloned = config.clone();
        assert_eq!(config.max_tool_loops, cloned.max_tool_loops);
        assert_eq!(config.tool_repeat_limit, cloned.tool_repeat_limit);
    }

    #[test]
    fn test_runtime_config_debug() {
        let config = RuntimeConfig::default();
        let debug_str = format!("{:?}", config);
        assert!(debug_str.contains("RuntimeConfig"));
        assert!(debug_str.contains("max_tool_loops"));
    }

    #[test]
    fn test_runtime_config_from_core_config() {
        let core_config = crate::config::Config::default();
        let runtime_config = RuntimeConfig::from(&core_config);

        assert_eq!(
            runtime_config.tool_repeat_limit,
            core_config.tool_repeat_limit
        );
        assert_eq!(
            runtime_config.llm_request_timeout_secs,
            core_config.llm_request_timeout_secs as u64
        );
        assert_eq!(
            runtime_config.prompt_snapshot_enabled,
            core_config.prompt_snapshot_enabled
        );
        assert_eq!(
            runtime_config.prompt_snapshot_max_chars,
            core_config.prompt_snapshot_max_chars
        );
        assert_eq!(
            runtime_config.context_window_tokens,
            core_config.effective_context_window_tokens()
        );
        assert_eq!(
            runtime_config.compaction_soft_trigger_ratio,
            core_config.effective_compaction_soft_trigger_ratio()
        );
        assert_eq!(
            runtime_config.compaction_hard_trigger_ratio,
            core_config.effective_compaction_hard_trigger_ratio()
        );
        assert_eq!(
            runtime_config.durability_required,
            core_config.durability.required
        );
        assert_eq!(runtime_config.max_tokens, crate::config::DEFAULT_MAX_TOKENS);
    }

    #[test]
    fn runtime_config_wires_optional_max_tokens_override_from_config() {
        let dir = tempfile::tempdir().expect("tempdir");
        let valid_path = dir.path().join("agent.toml");
        std::fs::write(&valid_path, "max_tokens = 8192\n").expect("write valid config");
        let loaded = crate::config::Config::from_file(&valid_path).expect("parse valid config");
        assert_eq!(loaded.max_tokens, Some(8_192));
        assert_eq!(loaded.effective_max_tokens(), 8_192);
        let runtime_config = RuntimeConfig::from(&loaded);
        assert_eq!(runtime_config.max_tokens, 8_192);

        let invalid_path = dir.path().join("invalid.toml");
        for bad in ["max_tokens = 0\n", "max_tokens = -256\n"] {
            std::fs::write(&invalid_path, bad).expect("write invalid config");
            let err = crate::config::Config::from_file(&invalid_path).unwrap_err();
            assert!(
                err.to_string().contains("invalid max_tokens"),
                "unexpected error for `{bad}`: {err}"
            );
        }

        let mut direct = crate::config::Config {
            max_tokens: Some(0),
            ..Default::default()
        };
        assert_eq!(
            direct.effective_max_tokens(),
            crate::config::DEFAULT_MAX_TOKENS
        );
        direct.max_tokens = Some(-10);
        assert_eq!(
            direct.effective_max_tokens(),
            crate::config::DEFAULT_MAX_TOKENS
        );
    }
}
