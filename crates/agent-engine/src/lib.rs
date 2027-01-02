//! alan Core — the AI Turing Machine runtime.
//!
//! This crate implements a generic agent runtime modeled as a Turing machine:
//! - **Tape**: `tape::Tape` — manages conversation context
//! - **State**: `AgentMachine` — holds tape, tools, skills, and runtime config
//! - **Transition**: Accepted submissions drive LLM generation and Tool execution
//! - **Persistence**: `RolloutRecorder` — checkpoints every state transition
//!
//! The core is intentionally agnostic of hosting concerns and domain-specific
//! behavior. Live generation, tools, and state flow through the agent namespace.

mod agent_definition;
mod agent_machine;
mod approval;
mod config;
mod evidence;
mod file_tree;
mod llm;
mod models;
mod policy;
mod process_launch;
mod request_controls;
mod retry;
mod rollout;
pub mod tape;

pub mod prompts;
pub mod runtime;
pub mod skills;
pub mod tools;

pub use agent_definition::ResolvedAgentDefinition;
pub use agent_machine::task_budget::{TaskBudgetBinding, TaskBudgetLimits};
pub use agent_machine::{
    ContextTaintState, ROLLBACK_NON_DURABLE_WARNING, TaintProvenance, TaintSourceKind,
    latest_compaction_attempt_from_rollout_items, latest_memory_flush_attempt_from_rollout_items,
};
pub use alan_agent_protocol::continuity::DecisionRef;
pub use alan_agent_protocol::{
    AGENT_DEFINITION_DESCRIPTOR as AGENT_DEFINITION_FD,
    AGENT_DEFINITION_DESCRIPTOR_NAME as AGENT_DEFINITION_DESCRIPTOR, AgentExecutablePause,
    AgentExecutableRequest, AgentExecutableResult, AgentExecutableStatus, ContentPart,
    ExecutionIsolation, HistoryCoverage, InputIntent, InputMode,
    MEMORY_STORE_DESCRIPTOR as MEMORY_STORE_FD, NewAgentRequest, Op, OwnerWorkControl,
    OwnerWorkRequest, PromoteAgentRequest, ResumeWorkRequest, SpawnHandle, SpawnHostMount,
    SpawnMountAccess, SpawnTarget, StructuredInputKind, Submission, UiActivitySnapshot,
    UiActivityState, UiEvent, UiNoticeKind, UiNoticeSnapshot, UiQueueSnapshot, UserInputRecord,
    YieldKind,
};
#[cfg(feature = "mock")]
pub use alan_llm::MockLlmProvider;
pub use alan_llm::SharedLlmProvider;
pub use config::{
    Config, ConfigSourceKind, LlmProvider, LoadedConfig, MemoryConfig, MemoryRoutingMode,
    PartialStreamRecoveryMode, StreamingMode,
};
pub use evidence::redact_secret_tokens;
pub use file_tree::ProcessFileTree;
pub use llm::{
    CompatibilityTier, GenerationRequest, GenerationResponse, InstructionRole, LlmClient,
    ProviderCapabilities, ReusableLlmClient, TokenUsage, ToolCall, ToolDefinition,
};
pub use models::{ModelCatalog, ModelCatalogProvider, ModelInfo};
pub use policy::taint::{
    classify_taint_gated_action, classify_taint_gated_action_with_confinement,
    classify_taint_in_tool_payload, classify_taint_ingestion, classify_untrusted_mount_path,
    collect_call_absolute_paths, collect_tool_payload_paths,
};
pub use policy::{
    GitPushDelegationScope, PolicyAction, PolicyDecision, PolicyEngine, PolicyRule,
    TaintEgressCategory, TaintGatedAction, TrustPosture, TrustPostureError,
};
pub use process_launch::{
    AgentRuntimeStoreBindings, MEMORY_STORE_DESCRIPTOR, MEMORY_STORE_MOUNT, ProcessDescriptor,
    ProcessPackageKind, ProcessPackageReference, ProcessPackageSkillReference,
};
pub use prompts::{PromptLoader, SystemPromptMode};
pub use request_controls::{
    RequestControlDiagnostic, RequestControlIntent, RequestControlResolutionInput,
    RequestControlSource, ResolvedRequestControls, provider_capabilities_for_config,
    resolve_request_controls, resolve_runtime_request_controls, resolve_turn_request_controls,
};
pub use rollout::decision_point_eval::{
    CompactionRetentionReport, DecisionPoint, DecisionPointKind, evaluate_compaction_retention,
    extract_decision_points,
};
pub use rollout::{
    AgentMachineMeta, CheckpointRecord, EffectRecord, EffectStatus, EventRecord, MessageRecord,
    RolloutItem, RolloutMessageRole, RolloutRecorder, ToolCallRecord, process_storage_key,
};
pub use runtime::{
    AgentConfig, AgentProcessConfig, AppliedCompanionScriptOutcome, AppliedReflectionOutcome,
    ArenaBakeoffResult, ArenaCandidateOutcome, ArenaContenderRequest, ArenaContenderWorkspace,
    ArenaExitFlushRegistry, ArenaExitFlushReport, ArenaMode, ArenaScoreEntry, ArenaSpawnFn,
    ArenaSubagentOutput, ArenaVerifierRequest, ArenaVerifierScorecard, ArenaWinnerFlushOutcome,
    ArenaWinnerFlushRequest, ArenaWorkspaceBackingKind, ArenaWorkspaceCreateRequest,
    ArenaWorkspaceInspection, ArenaWorkspacePort, AsyncWorkstreamInfo, AsyncWorkstreamRegistry,
    AsyncWorkstreamStatus, BlindJudgeVerdict, BlindJudgeWinner, BranchFsApClient, BranchRecordView,
    CommittedMemoryProposal, CronStreamExecutionSpec, CronStreamFinalizeOutcome, CronStreamPolicy,
    CronStreamPrepareResult, DEFAULT_ARENA_CONTENDER_MOUNT_TARGET,
    DEFAULT_BLIND_JUDGE_MAX_CONTROL_FRAMES, DEFAULT_BLIND_JUDGE_MAX_FAILURE_FRAMES,
    DEFAULT_DREAM_BRIEF_TIME, DEFAULT_MAX_EXECUTABLE_ARENA_CONTENDERS,
    DEFAULT_QUIET_HOURS_THRESHOLD, DEFAULT_QUIET_ROLLOUT_THRESHOLD,
    DEFAULT_REFLECTION_MIN_ROLLOUTS, DREAM_STATE_FILENAME, DecisionPointEvalDelta,
    DomainRecallScope, DreamAnalysisPatch, DreamAnalyzedConflict, DreamAnalyzedFact,
    DreamAnalyzedReflection, DreamBriefConflict, DreamBudget, DreamInboxDisposition,
    DreamOrganizeFile, DreamOrganizePlan, DreamReflectionProposal, DreamRunOutcome, DreamState,
    ExecutableArenaCoordinator, ExecutableArenaError, ExecutableArenaRequest, ExportedRollout,
    HookDecision, InboxDigestEntry, InboxDigestStatus, IsolatedSourceMode,
    IsolatedWorkspaceAllocation, IsolatedWorkspaceBacking, IsolatedWorkspaceRequest,
    MAX_BRIEF_REFLECTIONS, MEMORY_INDEX_FILENAME, MEMORY_PROPOSALS_JSON_FILE,
    MEMORY_PROPOSALS_MARKDOWN_FILE, MemoryDomain, MemoryHygienePolicy, MemoryHygieneReport,
    MemoryProposal, MemoryProposalCommitOutcome, MemoryProposalKind, MemorySearchHit,
    OpaqueResourcePath, PendingMorningBrief, ProjectBinding, ProjectContinuitySummary,
    ProjectContinuitySummaryView, ProjectLedger, ProjectStartupContext,
    ProjectSummaryDeleteOutcome, ProjectSummaryEdit, ProjectSummaryOrigin,
    ProjectSummaryRevisionSnapshot, ProjectWorkstreamStoreRef, ProposedSkillScript,
    REFLECTION_PROPOSALS_DIR, ReflectionDimension, ReflectionTargetKind, RuntimeController,
    RuntimeHandle, SharedWriteGuard, SharedWriteQueueRegistry, StreamLeaseAcquireResult,
    StreamLeaseGuard, StreamLeaseHolderKind, StreamLeaseMetadata, ToolPolicyHook,
    TransferableExperience, WorkspaceIsolationPort, WorkspaceMergeHandoff, WorkspaceSyncConflict,
    WorkspaceSyncStatus, WorkstreamCounts, WorkstreamPersistence, WorkstreamRecord,
    WorkstreamState, WorkstreamWriteMode, aggregate_recurring_reflections, apply_memory_proposals,
    apply_reflection_proposal, archive_workstream, archive_workstream_with_lease, bind_project_dir,
    binding_path, build_turn_recall_bundle_for_domains, check_per_run_budget,
    commit_memory_proposals_over_ap, complete_workstream, consume_morning_brief_for_local_now,
    delete_project_summary, derive_project_key, deterministic_decision_point_evaluator,
    discover_unconsolidated_rollouts, dismiss_morning_brief_for_local_today,
    dismiss_reflection_proposal, dream_state_path, edit_project_summary,
    ensure_active_executable_arena_sandbox, ensure_executable_arena_sandbox,
    evaluate_morning_brief_for_local_now, export_finished_rollout, extract_arena_contrast_signals,
    extract_arena_contrast_signals_from_text, extract_deterministic_failure_signals,
    extract_memory_proposals, filter_proposals_by_decision_point_eval,
    filter_proposals_with_blind_llm_judge, finalize_stateful_cron_stream_run,
    format_project_ledger_and_inbox_summary, idle_workstream, inbox_dir, inbox_entry_path,
    inspect_project_summary, ledger_path, list_existing_memory_domains, list_inbox_digests,
    list_project_bindings, list_unread_inbox_digests, load_dream_state, load_inbox_digest,
    load_project_binding, load_project_ledger, load_reflection_proposal, load_reflection_proposals,
    load_rollout_items_for_proposals, load_workstream_record, mark_all_inbox_digests_digested,
    mark_inbox_digest_digested, maybe_compact_rollout_checkpoint, parse_blind_judge_verdict,
    pause_workstream_error, persist_reflection_proposals, prepare_stateful_cron_stream_run,
    project_dir, proposed_is_slot_a, render_project_startup_context, render_proposals_markdown,
    resolve_bound_project, resolve_domain_store_dir, resume_workstream, revert_applied_reflection,
    rollback_project_summary, run_memory_dream_with_client, run_memory_store_hygiene,
    save_dream_state_atomic, scrub_inbox_summary, search_memory_domains, search_memory_store,
    spawn_with_namespace_environment, stream_path, streams_dir, unbind_project_by_key,
    unbind_project_dir, upsert_workstream, validate_brief_time, validate_domain_slug,
    validate_organize_plan, validate_project_key, validate_response_schema, workstream_counts,
    write_inbox_digest,
};
pub use tools::ToolRegistry;
