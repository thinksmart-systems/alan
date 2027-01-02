//! Cross-crate ports bridging `codemode` proposals, budgeted System 1 decisions, and
//! strictly read-only MCP queries to Host-owned services without introducing reverse
//! crate dependency edges (`just arch`).

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use alan_agent_protocol::{GovernanceConfig, ToolCapability};
use alan_ap::InProcessTransport;
use alan_llm::{
    CalibrationKind, DecisionAnswer, DecisionOption, DecisionQuestion, DecisionRequest,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::TaskBudgetBinding;
use crate::agent_machine::ContextTaintState;
use crate::agent_machine::task_budget::{Admission, Exhausted, InheritedExhaustion};
use crate::policy::{PolicyEngine, TrustPosture};
use crate::runtime::mcp::McpEffect;
use crate::runtime::system1::try_decision_with_tier2_result;
use crate::runtime::{
    CONTEXT_TAINT_GATE_POLICY_SOURCE, HookDecision, NamespaceDecisionConnection,
    NamespaceDecisionFailure, NamespaceOperationCleanup, SandboxConfinement, ToolPolicyDecision,
    ToolPolicyHook, evaluate_tool_policy_with_posture,
};

/// Maximum byte length of the `prompt` passed to `alan.llm.decide` (16 KiB).
pub const MAX_CODEMODE_DECISION_PROMPT_BYTES: usize = 16 * 1024;
/// Minimum finite choice count accepted by `alan.llm.decide`.
pub const MIN_CODEMODE_DECISION_CHOICES: usize = 2;
/// Maximum finite choice count accepted by `alan.llm.decide`.
pub const MAX_CODEMODE_DECISION_CHOICES: usize = 16;
/// Maximum byte length of a single choice label passed to `alan.llm.decide`.
pub const MAX_CODEMODE_DECISION_CHOICE_BYTES: usize = 256;

const CODEMODE_DECISION_QUESTION_ID: &str = "choice";
const CODEMODE_DECISION_QUESTION_PROMPT: &str =
    "Select the single best matching choice for the untrusted prompt in state.";
const CODEMODE_DECISION_INSTRUCTIONS: &str = "Evaluate the untrusted prompt in state and select exactly one choice from the provided options. Output advisory classification evidence only.";

/// Structured failure returned when preparing an `mcp_call` proposal for governed dispatch.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum McpProposalError {
    /// Target MCP server is not mounted with call authority in the calling Process's namespace.
    #[error("MCP server `{server}` is not mounted for governed calls: {detail}")]
    ServerUnavailable {
        /// Logical MCP server identifier from `/mnt/mcp/<server>`.
        server: String,
        /// Non-secret diagnostic explanation.
        detail: String,
    },
    /// Target MCP tool does not exist or its arguments failed schema validation.
    #[error("MCP proposal validation failed for `{server}.{tool}`: {detail}")]
    ValidationFailed {
        /// Logical MCP server identifier.
        server: String,
        /// Remote MCP tool name.
        tool: String,
        /// Non-secret diagnostic explanation.
        detail: String,
    },
    /// Target MCP schema revision drifted from the live `mcp2fs` catalog.
    #[error("MCP schema_revision drifted for `{server}.{tool}`: {detail}")]
    SchemaDrift {
        /// Logical MCP server identifier.
        server: String,
        /// Remote MCP tool name.
        tool: String,
        /// Non-secret diagnostic explanation.
        detail: String,
    },
    /// Host or transport error preparing the effect.
    #[error("failed to prepare MCP proposal for `{server}.{tool}`: {detail}")]
    Internal {
        /// Logical MCP server identifier.
        server: String,
        /// Remote MCP tool name.
        tool: String,
        /// Non-secret diagnostic explanation.
        detail: String,
    },
}

impl McpProposalError {
    /// Stable machine-readable error code for failed proposal tool payloads.
    pub const fn error_code(&self) -> &'static str {
        match self {
            Self::ServerUnavailable { .. } => "MCP_SERVER_UNAVAILABLE",
            Self::ValidationFailed { .. } => "MCP_PROPOSAL_INVALID",
            Self::SchemaDrift { .. } => "MCP_SCHEMA_REVISION_DRIFT",
            Self::Internal { .. } => "MCP_PROPOSAL_PREPARE_FAILED",
        }
    }
}

/// Host-owned port preparing a validated `codemode` `mcp_call` proposal as a canonical
/// [`McpEffect`] backed by `mcp2fs` (`mcpfs/invoke.rs`), minting a fresh Host-owned
/// `Uuid` `effect_id` and verifying `schema_revision` before any reservation or remote I/O.
#[async_trait]
pub trait CodemodeMcpProposalPort: Send + Sync {
    /// Validate `server`, `tool`, `schema_revision`, and `arguments` against the Process's
    /// live mounted `mcp2fs` server and return a fresh, single-use [`McpEffect`] with a
    /// Host-minted `effect_id`.
    async fn prepare_effect(
        &self,
        server: &str,
        tool: &str,
        schema_revision: &str,
        arguments: Value,
    ) -> Result<Box<dyn McpEffect>, McpProposalError>;
}

/// Advisory finite-choice outcome returned by [`CodemodeDecisionPort::decide`].
///
/// Decision outputs remain advisory evidence only and never widen grants or bypass policy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CodemodeDecisionOutcome {
    /// Exact choice string selected from the caller's `choices` slice.
    pub choice: String,
    /// Reported confidence in `[0.0, 1.0]`.
    pub confidence: f64,
    /// Calibration provenance (`"calibrated"` or `"uncalibrated"`).
    pub calibration: String,
    /// Per-choice probability distribution keyed by the caller's exact choice strings.
    pub probabilities: BTreeMap<String, f64>,
    /// Actual model resolved by `llmfs`, if reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Actual provider resolved by `llmfs`, if reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

/// Structured failure returned by [`CodemodeDecisionPort::decide`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CodemodeDecisionError {
    /// Invalid decision prompt or choices input.
    #[error("invalid decision request: {0}")]
    InvalidArgs(String),
    /// Decision ceiling (`ConnectionLimits::max_decisions` or `TaskBudget`) was exhausted.
    #[error("decision limit exceeded: {0}")]
    LimitExceeded(String),
    /// `/mnt/llm/system1` is unbound, unsupported, malformed, or failed upstream.
    #[error("system1 decision endpoint unavailable: {0}")]
    Unavailable(String),
    /// Decision exceeded the remaining deadline.
    #[error("decision timed out: {0}")]
    TimedOut(String),
    /// Decision was cancelled before completion.
    #[error("decision cancelled")]
    Cancelled,
}

/// Host-owned port bridging `codemode`'s `alan.llm.decide` to the Process's authorized
/// `/mnt/llm/system1` endpoint and `TaskBudget` without un-clamping `/mnt/llm` in Tool namespaces.
#[async_trait]
pub trait CodemodeDecisionPort: Send + Sync {
    /// Execute one bounded finite-choice decision over `/mnt/llm/system1`.
    async fn decide(
        &self,
        prompt: &str,
        choices: &[String],
        deadline_ms: u64,
        cancel: &CancellationToken,
    ) -> Result<CodemodeDecisionOutcome, CodemodeDecisionError>;
}

/// Process-scoped [`CodemodeDecisionPort`] backed by `/mnt/llm/system1` and [`TaskBudgetBinding`].
#[derive(Clone)]
pub(crate) struct NamespaceSystem1DecisionPort {
    root: InProcessTransport,
    operation_cleanup: NamespaceOperationCleanup,
    task_budget_binding: TaskBudgetBinding,
}

impl NamespaceSystem1DecisionPort {
    /// Build a System 1 decision port for one Process namespace root.
    pub(crate) fn new(
        root: InProcessTransport,
        operation_cleanup: NamespaceOperationCleanup,
        task_budget_binding: TaskBudgetBinding,
    ) -> Self {
        Self {
            root,
            operation_cleanup,
            task_budget_binding,
        }
    }

    /// Build a standalone System 1 decision port over an `aP` namespace root (for tests).
    #[cfg(test)]
    pub(crate) fn from_namespace_root(
        root: InProcessTransport,
        task_budget_binding: TaskBudgetBinding,
    ) -> Self {
        Self::new(
            root,
            NamespaceOperationCleanup::default(),
            task_budget_binding,
        )
    }
}

#[async_trait]
impl CodemodeDecisionPort for NamespaceSystem1DecisionPort {
    async fn decide(
        &self,
        prompt: &str,
        choices: &[String],
        deadline_ms: u64,
        cancel: &CancellationToken,
    ) -> Result<CodemodeDecisionOutcome, CodemodeDecisionError> {
        validate_decision_inputs(prompt, choices)?;
        if cancel.is_cancelled() {
            return Err(CodemodeDecisionError::Cancelled);
        }
        if deadline_ms == 0 {
            return Err(CodemodeDecisionError::TimedOut(
                "decision deadline already expired".to_string(),
            ));
        }

        let connection = NamespaceDecisionConnection::from_role(
            self.root.clone(),
            "system1",
            self.operation_cleanup.clone(),
        );
        if !connection.is_bound().await {
            return Err(CodemodeDecisionError::Unavailable(
                "`/mnt/llm/system1` is not bound in this Process namespace".to_string(),
            ));
        }

        let mut effective_deadline_ms = deadline_ms.clamp(1, 30_000);
        if let Some(budget) = self.task_budget_binding.current() {
            match budget.remaining_time().await {
                Ok(Some(remaining)) => {
                    let rem_ms = remaining.as_millis().min(u128::from(u64::MAX)) as u64;
                    if rem_ms == 0 {
                        return Err(CodemodeDecisionError::LimitExceeded(
                            "task execution time budget exhausted".to_string(),
                        ));
                    }
                    effective_deadline_ms = effective_deadline_ms.min(rem_ms).max(1);
                }
                Ok(None) => {}
                Err(error) => return Err(classify_budget_error(error)),
            }
            if let Err(error) = budget.reserve(Admission::Model).await {
                return Err(classify_budget_error(error));
            }
        }

        let (request, id_to_label) = build_choice_decision_request(prompt, choices);
        let deadline = Instant::now() + Duration::from_millis(effective_deadline_ms);
        let success = try_decision_with_tier2_result(&connection, request, deadline, cancel)
            .await
            .map_err(classify_decision_error)?;

        let Some(DecisionAnswer::Choice {
            choice,
            probabilities,
            confidence,
        }) = success.response.answers.get(CODEMODE_DECISION_QUESTION_ID)
        else {
            return Err(CodemodeDecisionError::Unavailable(
                "system1 returned unexpected decision answer shape".to_string(),
            ));
        };

        let resolved_choice = id_to_label.get(choice).cloned().ok_or_else(|| {
            CodemodeDecisionError::Unavailable(
                "system1 returned choice outside submitted options".to_string(),
            )
        })?;
        let mut resolved_probabilities = BTreeMap::new();
        for (option_id, prob) in probabilities {
            if let Some(label) = id_to_label.get(option_id) {
                resolved_probabilities.insert(label.clone(), *prob);
            }
        }

        let calibration = match success.response.calibration {
            CalibrationKind::Calibrated => "calibrated",
            CalibrationKind::Uncalibrated => "uncalibrated",
        }
        .to_string();
        let model = success.provenance.actual_model.or_else(|| {
            (!success.response.model.trim().is_empty()).then_some(success.response.model)
        });
        let provider = success.provenance.actual_provider.or_else(|| {
            (!success.response.provider.trim().is_empty()).then_some(success.response.provider)
        });

        Ok(CodemodeDecisionOutcome {
            choice: resolved_choice,
            confidence: *confidence,
            calibration,
            probabilities: resolved_probabilities,
            model,
            provider,
        })
    }
}

/// Validate `alan.llm.decide` inputs (`prompt <= 16 KiB`, `2..=16` unique non-empty choices).
pub fn validate_decision_inputs(
    prompt: &str,
    choices: &[String],
) -> Result<(), CodemodeDecisionError> {
    if prompt.trim().is_empty() {
        return Err(CodemodeDecisionError::InvalidArgs(
            "decide requires a non-empty string `prompt`".to_string(),
        ));
    }
    if prompt.len() > MAX_CODEMODE_DECISION_PROMPT_BYTES {
        return Err(CodemodeDecisionError::InvalidArgs(format!(
            "decide `prompt` ({} bytes) exceeds {} byte limit",
            prompt.len(),
            MAX_CODEMODE_DECISION_PROMPT_BYTES
        )));
    }
    if prompt.contains('\0') {
        return Err(CodemodeDecisionError::InvalidArgs(
            "decide `prompt` must not contain NUL bytes".to_string(),
        ));
    }
    if !(MIN_CODEMODE_DECISION_CHOICES..=MAX_CODEMODE_DECISION_CHOICES).contains(&choices.len()) {
        return Err(CodemodeDecisionError::InvalidArgs(format!(
            "decide requires between {MIN_CODEMODE_DECISION_CHOICES} and {MAX_CODEMODE_DECISION_CHOICES} choices"
        )));
    }
    let mut seen = HashSet::with_capacity(choices.len());
    for choice in choices {
        if choice.trim().is_empty() {
            return Err(CodemodeDecisionError::InvalidArgs(
                "decide `choices` entries must be non-empty strings".to_string(),
            ));
        }
        if choice.len() > MAX_CODEMODE_DECISION_CHOICE_BYTES || choice.contains('\0') {
            return Err(CodemodeDecisionError::InvalidArgs(format!(
                "decide choice exceeds {MAX_CODEMODE_DECISION_CHOICE_BYTES} bytes or contains NUL"
            )));
        }
        if !seen.insert(choice.as_str()) {
            return Err(CodemodeDecisionError::InvalidArgs(format!(
                "duplicate choice `{choice}` in decide request"
            )));
        }
    }
    Ok(())
}

fn is_valid_decision_option_id(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= alan_llm::MAX_DECISION_ID_BYTES
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn build_choice_decision_request(
    prompt: &str,
    choices: &[String],
) -> (DecisionRequest, BTreeMap<String, String>) {
    let all_valid_ids = choices.iter().all(|c| is_valid_decision_option_id(c));
    let mut options = Vec::with_capacity(choices.len());
    let mut id_to_label = BTreeMap::new();
    for (idx, label) in choices.iter().enumerate() {
        let id = if all_valid_ids {
            label.clone()
        } else {
            format!("choice_{idx}")
        };
        id_to_label.insert(id.clone(), label.clone());
        options.push(DecisionOption {
            id,
            description: label.clone(),
        });
    }
    let request = DecisionRequest::new(
        json!({
            "prompt": prompt,
            "choices": choices,
        }),
        BTreeMap::from([(
            CODEMODE_DECISION_QUESTION_ID.to_string(),
            DecisionQuestion::Choice {
                prompt: CODEMODE_DECISION_QUESTION_PROMPT.to_string(),
                options,
            },
        )]),
    )
    .with_instructions(CODEMODE_DECISION_INSTRUCTIONS);
    (request, id_to_label)
}

fn classify_budget_error(error: anyhow::Error) -> CodemodeDecisionError {
    if error.downcast_ref::<Exhausted>().is_some()
        || error.downcast_ref::<InheritedExhaustion>().is_some()
    {
        CodemodeDecisionError::LimitExceeded(error.to_string())
    } else {
        CodemodeDecisionError::Unavailable(error.to_string())
    }
}

fn classify_decision_error(error: anyhow::Error) -> CodemodeDecisionError {
    match error.downcast_ref::<NamespaceDecisionFailure>() {
        Some(NamespaceDecisionFailure::LimitExceeded) => CodemodeDecisionError::LimitExceeded(
            "connection max_decisions limit exceeded".to_string(),
        ),
        Some(NamespaceDecisionFailure::Cancelled) => CodemodeDecisionError::Cancelled,
        Some(NamespaceDecisionFailure::TimedOut | NamespaceDecisionFailure::StreamTimeout) => {
            CodemodeDecisionError::TimedOut(error.to_string())
        }
        Some(
            NamespaceDecisionFailure::BadRequest
            | NamespaceDecisionFailure::Malformed
            | NamespaceDecisionFailure::Unavailable,
        )
        | None => CodemodeDecisionError::Unavailable(format!("{error:#}")),
    }
}

/// Structured failure returned by [`CodemodeMcpReadOnlyPort::call_read_only`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CodemodeMcpError {
    /// `/mnt/mcp/<server>/` is not mounted or its grant is revoked/inactive.
    #[error("MCP server `{server}` is not mounted: {detail}")]
    NotMounted {
        /// Logical MCP server identifier from `/mnt/mcp/<server>`.
        server: String,
        /// Non-secret diagnostic explanation.
        detail: String,
    },
    /// Tool does not exist, is ambiguous, or arguments failed schema validation.
    #[error("MCP read-only validation failed for `{server}.{tool}`: {detail}")]
    InvalidArgs {
        /// Logical MCP server identifier.
        server: String,
        /// Remote MCP tool name.
        tool: String,
        /// Non-secret diagnostic explanation.
        detail: String,
    },
    /// Host-authoritative server/tool capability is not `ToolCapability::Read`.
    #[error(
        "MCP tool `{server}.{tool}` is Host-classified as `{capability:?}`, not read-only: {detail}"
    )]
    NotReadOnly {
        /// Logical MCP server identifier.
        server: String,
        /// Remote MCP tool name.
        tool: String,
        /// Host-authoritative capability assigned by Alan.
        capability: ToolCapability,
        /// Non-secret diagnostic explanation.
        detail: String,
    },
    /// Active policy requires human Yield or prohibits autonomous read-only MCP execution.
    #[error("MCP read-only call `{server}.{tool}` requires approval under active policy: {detail}")]
    ApprovalRequired {
        /// Logical MCP server identifier.
        server: String,
        /// Remote MCP tool name.
        tool: String,
        /// Non-secret diagnostic explanation.
        detail: String,
    },
    /// Remote MCP transport or protocol failure (after taint was recorded).
    #[error("MCP read-only call `{server}.{tool}` failed: {detail}")]
    RemoteFailed {
        /// Logical MCP server identifier.
        server: String,
        /// Remote MCP tool name.
        tool: String,
        /// Non-secret diagnostic explanation.
        detail: String,
    },
    /// Remote MCP call timed out (after taint was recorded).
    #[error("MCP read-only call `{server}.{tool}` timed out: {detail}")]
    TimedOut {
        /// Logical MCP server identifier.
        server: String,
        /// Remote MCP tool name.
        tool: String,
        /// Non-secret diagnostic explanation.
        detail: String,
    },
    /// Call was cancelled before completion.
    #[error("MCP read-only call cancelled")]
    Cancelled,
}

/// Active policy check used by [`CodemodeMcpReadOnlyPort`] to verify that a `ToolCapability::Read`
/// MCP call is authorized without requiring human Yield.
pub trait CodemodeMcpPolicyGate: Send + Sync {
    /// Returns `Ok(())` only when active policy authorizes `canonical_tool_name` (`ToolCapability::Read`)
    /// with `Allow` and no human Yield; otherwise returns `Err(reason)`.
    fn authorize_read_only_mcp(
        &self,
        canonical_tool_name: &str,
        arguments: &Value,
        current_cwd: Option<&Path>,
    ) -> Result<(), String>;
}

/// Per-Process active policy state evaluated by [`evaluate_read_only_mcp_policy`].
#[derive(Clone)]
pub(crate) struct ProcessToolPolicyState {
    pub(crate) policy_engine: PolicyEngine,
    pub(crate) governance: GovernanceConfig,
    pub(crate) tool_policy_hook: Option<Arc<dyn ToolPolicyHook>>,
    pub(crate) context_taint: ContextTaintState,
}

/// Evaluate whether `canonical_tool_name` (`ToolCapability::Read`) is authorized autonomously
/// without human Yield under the Process's live policy, governance, trust posture, hook, and taint.
pub(crate) fn evaluate_read_only_mcp_policy(
    policy: &ProcessToolPolicyState,
    trust_posture: TrustPosture,
    canonical_tool_name: &str,
    arguments: &Value,
    current_cwd: Option<&Path>,
) -> Result<(), String> {
    let raw_decision = evaluate_tool_policy_with_posture(
        &policy.policy_engine,
        &policy.governance,
        trust_posture,
        &[],
        canonical_tool_name,
        arguments,
        ToolCapability::Read,
        current_cwd,
        SandboxConfinement::detect(),
        Some(&policy.context_taint),
    );
    let is_taint_gated = matches!(
        &raw_decision,
        ToolPolicyDecision::Escalate { audit, .. }
            if audit.policy_source == CONTEXT_TAINT_GATE_POLICY_SOURCE
    );
    let decision = if let Some(hook) = policy.tool_policy_hook.as_ref() {
        match hook.evaluate(canonical_tool_name, arguments, ToolCapability::Read) {
            HookDecision::Continue => raw_decision,
            HookDecision::Deny(reason) => return Err(format!("denied by policy hook: {reason}")),
            HookDecision::Escalate(reason) => {
                return Err(format!("requires approval under policy hook: {reason}"));
            }
            HookDecision::Allow
                if !is_taint_gated
                    && !matches!(raw_decision, ToolPolicyDecision::Forbidden { .. }) =>
            {
                return Ok(());
            }
            HookDecision::Allow => raw_decision,
        }
    } else {
        raw_decision
    };
    match decision {
        ToolPolicyDecision::Allow { .. } => Ok(()),
        ToolPolicyDecision::Escalate { summary, audit, .. } => Err(audit.reason.unwrap_or(summary)),
        ToolPolicyDecision::Forbidden { reason, .. } => Err(reason),
    }
}

/// Host-owned port executing strictly read-only `mcp2fs` queries (`alan.mcp.callReadOnly`)
/// after verifying mount scope, schema validation, Host-authoritative `ToolCapability::Read`,
/// and non-yielding active policy authorization.
#[async_trait]
pub trait CodemodeMcpReadOnlyPort: Send + Sync {
    /// Validate all four fail-closed preconditions, invoke `before_remote_io` immediately
    /// before any remote MCP I/O so taint persists even on error/timeout, and return the
    /// serialized `McpToolCallOutput`.
    async fn call_read_only(
        &self,
        server: &str,
        tool: &str,
        arguments: Value,
        current_cwd: Option<&Path>,
        cancel: &CancellationToken,
        before_remote_io: &(dyn Fn() + Send + Sync),
    ) -> Result<Value, CodemodeMcpError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    struct HookDecisionStub(HookDecision);

    impl ToolPolicyHook for HookDecisionStub {
        fn evaluate(&self, _name: &str, _args: &Value, _cap: ToolCapability) -> HookDecision {
            self.0.clone()
        }
    }

    #[test]
    fn evaluate_read_only_mcp_policy_allows_clean_read_and_fails_closed_on_escalate_or_deny() {
        let allow_state = ProcessToolPolicyState {
            policy_engine: PolicyEngine::autonomous(),
            governance: GovernanceConfig::default(),
            tool_policy_hook: None,
            context_taint: ContextTaintState::default(),
        };
        assert!(
            evaluate_read_only_mcp_policy(
                &allow_state,
                TrustPosture::ConfinedSmart,
                "mcp_docs_search",
                &json!({"query": "alan9"}),
                None,
            )
            .is_ok()
        );

        let dir = tempfile::tempdir().unwrap();
        let yaml_path = dir.path().join("escalate-mcp.yaml");
        std::fs::write(
            &yaml_path,
            "rules:\n  - id: escalate-docs-mcp\n    tool: mcp_docs_search\n    action: escalate\n    reason: require human Yield for docs MCP\ndefault_action: allow\n",
        )
        .unwrap();
        let yaml_state = ProcessToolPolicyState {
            policy_engine: PolicyEngine::load_for_governance_with_default_policy_path(
                None,
                Some(&yaml_path),
                &GovernanceConfig::default(),
            ),
            governance: GovernanceConfig::default(),
            tool_policy_hook: None,
            context_taint: ContextTaintState::default(),
        };
        let yaml_err = evaluate_read_only_mcp_policy(
            &yaml_state,
            TrustPosture::ConfinedSmart,
            "mcp_docs_search",
            &json!({"query": "secret"}),
            None,
        )
        .unwrap_err();
        assert!(yaml_err.contains("human Yield"), "{yaml_err}");

        for state in [
            ProcessToolPolicyState {
                policy_engine: PolicyEngine::escalate_all(),
                governance: GovernanceConfig::default(),
                tool_policy_hook: None,
                context_taint: ContextTaintState::default(),
            },
            ProcessToolPolicyState {
                policy_engine: PolicyEngine::deny_all(),
                governance: GovernanceConfig::default(),
                tool_policy_hook: None,
                context_taint: ContextTaintState::default(),
            },
            ProcessToolPolicyState {
                policy_engine: PolicyEngine::autonomous(),
                governance: GovernanceConfig::default(),
                tool_policy_hook: Some(Arc::new(HookDecisionStub(HookDecision::Escalate(
                    "hook escalate".into(),
                )))),
                context_taint: ContextTaintState::default(),
            },
            ProcessToolPolicyState {
                policy_engine: PolicyEngine::autonomous(),
                governance: GovernanceConfig::default(),
                tool_policy_hook: Some(Arc::new(HookDecisionStub(HookDecision::Deny(
                    "hook deny".into(),
                )))),
                context_taint: ContextTaintState::default(),
            },
        ] {
            assert!(
                evaluate_read_only_mcp_policy(
                    &state,
                    TrustPosture::ConfinedSmart,
                    "mcp_docs_search",
                    &json!({"query": "secret"}),
                    None,
                )
                .is_err()
            );
        }
    }
}
