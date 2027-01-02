//! Protocol definitions for the alan agent.
//!
//! This crate defines the `Op` input alphabet, transition-local `Event` records,
//! and AgentFS file schemas shared by the Agent Execution Engine and hosts.

#![deny(unsafe_code)]

mod action_presentation;
mod adaptive;
mod compaction;
mod content;
pub mod continuity;
mod event;
mod host_auth;
mod memory;
mod new_agent;
mod op;
mod owner_work;
mod process;
mod reasoning;
mod spawn;
pub mod stream_schema;
mod ui_surface;
mod user_input;

pub use action_presentation::ActionReadOnlyContext;
pub use adaptive::{
    AdaptiveForm, AdaptivePresentationHint, ConfirmationYieldPayload, CustomYieldPayload,
    StructuredInputKind, StructuredInputOption, StructuredInputQuestion,
    StructuredInputYieldPayload,
};
pub use compaction::{
    AppliedCompactionOutcome, CompactionAttemptSnapshot, CompactionMode, CompactionOutcome,
    CompactionPressureLevel, CompactionReason, CompactionRequestMetadata, CompactionResult,
    CompactionSkipReason, CompactionTrigger, FailedCompactionOutcome, SkippedCompactionOutcome,
};
pub use content::{ContentPart, parts_to_text};
pub use event::{DiffHunk, DiffLine, Event, ToolDecisionAudit, ToolResultPresentation, YieldKind};
pub use host_auth::{
    AuthErrorCode, AuthErrorResponse, AuthEvent, AuthEventEnvelope, AuthLoginMethod,
    AuthPendingLoginSummary, AuthProviderId, AuthStatusKind, AuthStatusSnapshot,
};
pub use memory::{
    MemoryFlushAttemptSnapshot, MemoryFlushResult, MemoryFlushSkipReason, MemorySearchHit,
    memory_recall_query,
};
pub use op::{
    ConfinedTrustPosture, GovernanceConfig, GovernanceProfile, InputMode, Op, PlanItem,
    PlanItemStatus, Submission, ToolCapability, TurnContext,
};
pub use process::{
    AGENT_DEFINITION_DESCRIPTOR, AGENT_EXECUTABLE_RESULT_VERSION, AgentExecutablePause,
    AgentExecutableRequest, AgentExecutableResult, AgentExecutableStatus, MEMORY_STORE_DESCRIPTOR,
    ProcessExecSpec, ProcessNamespaceAccess, ProcessNamespaceManifest, ProcessNamespaceMount,
};
pub use reasoning::{ReasoningControls, ReasoningEffort};
pub use spawn::{
    AGENT_DEFINITION_DESCRIPTOR_NAME, CommandIsolation, DelegatedCapabilityDecision,
    DelegatedCapabilityRecovery, DelegatedCapabilityRequirement, DelegatedNamespaceSummary,
    DelegatedSpawnContext, ExecutionIsolation, SpawnGoalRef, SpawnHandle, SpawnHostMount,
    SpawnLaunchInputs, SpawnMountAccess, SpawnRuntimeOverrides, SpawnSpec,
    SpawnSpecValidationError, SpawnTarget, SpawnToolProfileOverride,
};
mod ui_skills;
pub use ui_skills::UiSkillSnapshot;
mod ui_models;
pub use ui_models::{
    UiAdmittedModel, UiGenerationProvenance, UiModelBinding, UiModelCatalog, UiModelChoice,
    UiModelControlSource, UiModelSnapshot, UiPoolChoice, UiProfileModelCatalog,
};
/// Existing single-input failure reason for an undelivered Steer.
pub const STEER_AFTER_TURN: &str =
    "Steering input arrived after the turn completed; submit a new turn";

/// Existing single-input failure reason for an undelivered Steer.
pub const STEER_WITHOUT_TURN: &str =
    "Steer requires active generation-capable work; input excluded without execution.";

pub use ui_surface::{
    HistoryCoverage, UI_SURFACE_VERSION, UiActivitySnapshot, UiActivityState, UiBudgetSnapshot,
    UiEvent, UiInputStatus, UiNoticeKind, UiNoticeSnapshot, UiPlanSnapshot, UiQueueSnapshot,
    UiSystem1Calibration, UiSystem1Snapshot, UiThinkingSnapshot, UiThinkingState, UiUsageSnapshot,
};

pub use new_agent::{NewAgentRequest, PromoteAgentRequest, ResumeWorkRequest, TapePoint};
pub use owner_work::{OwnerCandidate, OwnerSourceRange, OwnerWorkControl, OwnerWorkRequest};
pub use user_input::{
    FROZEN_REFERENCES_HEADER, InputClient, InputIntent, InputOrigin, InputSource, UserInputRecord,
    parse_input_prefix,
};
