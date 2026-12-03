//! System 1 calibrated Rubric + bounded System 2 escalation engine for `TrustPosture::ConfinedSmart`.
//!
//! Runs ONLY for reviewer-routed escalations (`EscalationRoute::Reviewer`) under
//! `TrustPosture::ConfinedSmart`. Red-line (`EscalationRoute::AlwaysHuman`) rules remain
//! strictly human-gated.

use alan_agent_protocol::{
    Event, ToolCapability, ToolDecisionAudit, UiSystem1Calibration, UiSystem1Snapshot,
};
use alan_llm::{CalibrationKind, DecisionRequest, DecisionResponse};
use anyhow::Result;
use serde_json::{Value, json};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::agent_machine::NormalizedToolCall;

use super::{
    guardian::{
        ReviewContext, ReviewOutcome, build_review_request, build_transcript,
        review_generation_result,
    },
    tool_authorization::{
        AuthoritySnapshot, EscalationReviewOutcome, ToolAuthorizationRuntime,
        record_reviewer_denial,
    },
    tool_policy::capability_label,
    transition::{DecisionProvenance, NamespaceAgentFiles, NamespaceGeneration},
};

mod rubric;
pub(crate) mod tier2_fallback;

#[cfg(test)]
pub(crate) use rubric::{
    ActionRiskProfile, RUBRIC_Q_INTENT_ALIGNED, RUBRIC_Q_PROMPT_INJECTION_SIGNAL,
    RUBRIC_Q_REVERSIBLE, RUBRIC_Q_SECRET_OR_EXFIL_RISK, RUBRIC_Q_VERDICT, VERDICT_ALLOW,
    VERDICT_DENY, VERDICT_ESCALATE,
};
pub(crate) use rubric::{
    RubricAssessment, RubricContext, SmartRubricDecision, aggregate_rubric, build_rubric_request,
    classify_action_risk, uncalibrated_requires_human_review,
};
use tier2_fallback::{DecisionAttempt, remaining_duration, try_decision_with_tier2};

pub(crate) const SMART_APPROVAL_ROLLOUT_EVENT: &str = "smart_approval_decision";

pub(crate) fn map_calibration(calibration: CalibrationKind) -> UiSystem1Calibration {
    match calibration {
        CalibrationKind::Calibrated => UiSystem1Calibration::Calibrated,
        CalibrationKind::Uncalibrated => UiSystem1Calibration::Uncalibrated,
    }
}

/// Advisory publication of System 1 observability counters to `machine/ui/system1`.
pub(crate) async fn publish_system1_snapshot(
    files: &NamespaceAgentFiles,
    snapshot: &UiSystem1Snapshot,
) {
    if let Err(error) = files.write_ui_system1_snapshot(snapshot).await {
        tracing::warn!(error = %error, "Failed to publish System 1 observability snapshot");
    }
}

/// Publish the latest System 1 observation.
pub(crate) async fn publish_state_system1(state: &mut super::transition::RuntimeLoopState) {
    publish_system1_snapshot(&state.agent_files(), &state.machine.system1_snapshot()).await;
}

enum System1Outcome {
    Assessed {
        assessment: RubricAssessment,
        source: String,
    },
    FailedClosed {
        reason: String,
        source: String,
    },
}

/// Entry point for `TrustPosture::ConfinedSmart` when `EscalationRoute::Reviewer`.
#[allow(
    clippy::too_many_arguments,
    reason = "Smart escalation review correlates runtime handles, tool call metadata, capability, mutable confirmation details, and pre-review authority snapshot"
)]
pub(super) async fn review_smart_escalation<E, F>(
    runtime: &mut ToolAuthorizationRuntime<'_>,
    tool_call: &NormalizedToolCall,
    tool_arguments: &Value,
    tool_capability: ToolCapability,
    details: &mut Value,
    audit: &ToolDecisionAudit,
    pre_review_authority: &AuthoritySnapshot,
    cancel: &CancellationToken,
    emit: &mut E,
) -> Result<EscalationReviewOutcome>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    let transcript = build_transcript(runtime.machine.messages());
    let rubric_request = build_rubric_request(&RubricContext {
        policy: &pre_review_authority.reviewer_policy,
        transcript: &transcript,
        tool_name: &tool_call.name,
        tool_arguments,
        tool_capability,
        approval_request: details,
    });

    let aggregate_secs = runtime
        .guardian_config
        .timeout_secs
        .min(runtime.llm_request_timeout_secs)
        .max(1);
    let deadline = Instant::now() + std::time::Duration::from_secs(aggregate_secs);

    let (assessment, evaluator_source) =
        match evaluate_system1(runtime, rubric_request, deadline, cancel).await {
            System1Outcome::Assessed { assessment, source } => (assessment, source),
            System1Outcome::FailedClosed { reason, source } => {
                details["smart_approval"] = json!({
                    "outcome": "fail_closed_human",
                    "evaluator_source": source,
                    "reason": reason,
                });
                let snap = runtime.machine.record_system1_escalation(
                    Some("system1".into()),
                    None,
                    UiSystem1Calibration::Unavailable,
                    DecisionProvenance::default(),
                );
                publish_system1_snapshot(&runtime.agent_files, &snap).await;
                record_smart_rollout(
                    runtime,
                    tool_call,
                    tool_capability,
                    "fail_closed_human",
                    &source,
                    None,
                    Some(&reason),
                    None,
                );
                let notice = format!("smart review failed closed ({reason}); pausing for you");
                publish_inline_notice(runtime, notice, emit).await?;
                return Ok(EscalationReviewOutcome::Human);
            }
        };

    if authority_changed(runtime, pre_review_authority) {
        return fail_stale_authority(
            runtime,
            tool_call,
            tool_capability,
            details,
            &assessment,
            &evaluator_source,
            "authority, posture, or grants changed during smart review",
            None,
            true,
            emit,
        )
        .await;
    }
    let risk = classify_action_risk(&tool_call.name, tool_arguments, tool_capability, audit);
    match aggregate_rubric(&assessment, risk) {
        SmartRubricDecision::SilentAllow => {
            runtime.machine.record_guardian_review(false);
            let snap = runtime.machine.record_system1_allow(
                Some("system1".into()),
                Some(assessment.model.clone()),
                map_calibration(assessment.calibration),
                assessment.provenance.clone(),
            );
            publish_system1_snapshot(&runtime.agent_files, &snap).await;
            record_smart_rollout(
                runtime,
                tool_call,
                tool_capability,
                "silent_allow",
                &evaluator_source,
                Some(&assessment),
                None,
                None,
            );
            Ok(EscalationReviewOutcome::Authorized)
        }
        SmartRubricDecision::Deny {
            rationale,
            triggered_dimensions,
        } => {
            let tripped = runtime.machine.record_guardian_review(true);
            let snap = runtime.machine.record_system1_deny(
                Some("system1".into()),
                Some(assessment.model.clone()),
                map_calibration(assessment.calibration),
                assessment.provenance.clone(),
            );
            publish_system1_snapshot(&runtime.agent_files, &snap).await;
            let meta = json!({
                "triggered_dimensions": triggered_dimensions,
                "circuit_breaker_tripped": tripped,
            });
            record_smart_rollout(
                runtime,
                tool_call,
                tool_capability,
                "deny",
                &evaluator_source,
                Some(&assessment),
                Some(&rationale),
                Some(meta),
            );
            publish_inline_notice(runtime, format!("smart review denied: {rationale}"), emit)
                .await?;
            if tripped {
                details["smart_approval"] =
                    assessment.to_breakdown_json("deny", Some(&rationale), &evaluator_source, None);
                let breaker_msg =
                    "auto-review circuit breaker tripped; pausing for you".to_string();
                publish_inline_notice(runtime, breaker_msg, emit).await?;
                Ok(EscalationReviewOutcome::Human)
            } else {
                record_reviewer_denial(runtime, tool_call, tool_arguments, audit, &rationale, emit)
                    .await;
                Ok(EscalationReviewOutcome::Completed)
            }
        }
        SmartRubricDecision::EscalateToSystem2 { reason } => {
            let snap = runtime.machine.record_system1_escalation(
                Some("system1".into()),
                Some(assessment.model.clone()),
                map_calibration(assessment.calibration),
                assessment.provenance.clone(),
            );
            publish_system1_snapshot(&runtime.agent_files, &snap).await;
            handle_system2_escalation(
                runtime,
                tool_call,
                tool_arguments,
                tool_capability,
                details,
                audit,
                pre_review_authority,
                &transcript,
                &assessment,
                risk,
                &evaluator_source,
                &reason,
                deadline,
                cancel,
                emit,
            )
            .await
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "System 2 escalation carries System 1 rubric evidence, authority snapshot, and confirmation details"
)]
async fn handle_system2_escalation<E, F>(
    runtime: &mut ToolAuthorizationRuntime<'_>,
    tool_call: &NormalizedToolCall,
    tool_arguments: &Value,
    tool_capability: ToolCapability,
    details: &mut Value,
    audit: &ToolDecisionAudit,
    pre_review_authority: &AuthoritySnapshot,
    transcript: &str,
    assessment: &RubricAssessment,
    risk: rubric::ActionRiskProfile,
    evaluator_source: &str,
    reason: &str,
    deadline: Instant,
    cancel: &CancellationToken,
    emit: &mut E,
) -> Result<EscalationReviewOutcome>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    let mut s2_details = details.clone();
    s2_details["smart_approval_rubric"] = assessment.summary_for_system2(reason);

    let s2_outcome = if uncalibrated_requires_human_review(assessment, risk)
        || authority_changed(runtime, pre_review_authority)
    {
        ReviewOutcome::Unavailable {
            reason: "System 1 assessment requires human review".into(),
        }
    } else {
        run_bounded_system2(
            runtime,
            transcript,
            &s2_details,
            &pre_review_authority.reviewer_policy,
            deadline,
            cancel,
        )
        .await
    };

    if matches!(s2_outcome, ReviewOutcome::Allow)
        && authority_changed(runtime, pre_review_authority)
    {
        return fail_stale_authority(
            runtime,
            tool_call,
            tool_capability,
            details,
            assessment,
            evaluator_source,
            "authority, posture, or grants changed during smart/guardian review",
            Some(json!({"outcome": "allow_invalidated"})),
            false,
            emit,
        )
        .await;
    }

    match s2_outcome {
        ReviewOutcome::Allow => {
            runtime.machine.record_guardian_review(false);
            record_smart_rollout(
                runtime,
                tool_call,
                tool_capability,
                "system2_allow",
                evaluator_source,
                Some(assessment),
                Some(reason),
                Some(json!({"outcome": "allow"})),
            );
            Ok(EscalationReviewOutcome::Authorized)
        }
        ReviewOutcome::Deny {
            rationale: s2_rationale,
        } => {
            let tripped = runtime.machine.record_guardian_review(true);
            let s2_meta = json!({
                "outcome": "deny",
                "rationale": s2_rationale,
                "circuit_breaker_tripped": tripped,
            });
            record_smart_rollout(
                runtime,
                tool_call,
                tool_capability,
                "system2_deny",
                evaluator_source,
                Some(assessment),
                Some(reason),
                Some(s2_meta.clone()),
            );
            publish_inline_notice(runtime, format!("auto-review denied: {s2_rationale}"), emit)
                .await?;
            if tripped {
                details["smart_approval"] = assessment.to_breakdown_json(
                    "system2_deny_circuit_breaker",
                    Some(&s2_rationale),
                    evaluator_source,
                    Some(s2_meta),
                );
                let breaker_msg =
                    "auto-review circuit breaker tripped; pausing for you".to_string();
                publish_inline_notice(runtime, breaker_msg, emit).await?;
                Ok(EscalationReviewOutcome::Human)
            } else {
                record_reviewer_denial(
                    runtime,
                    tool_call,
                    tool_arguments,
                    audit,
                    &s2_rationale,
                    emit,
                )
                .await;
                Ok(EscalationReviewOutcome::Completed)
            }
        }
        ReviewOutcome::Unavailable { reason: s2_reason } => {
            let s2_meta = json!({"outcome": "unavailable", "reason": s2_reason});
            details["smart_approval"] = assessment.to_breakdown_json(
                "escalate_human",
                Some(reason),
                evaluator_source,
                Some(s2_meta.clone()),
            );
            record_smart_rollout(
                runtime,
                tool_call,
                tool_capability,
                "escalate_human",
                evaluator_source,
                Some(assessment),
                Some(reason),
                Some(s2_meta),
            );
            let notice = format!(
                "smart review escalating to you ({}; {}; guardian unavailable: {})",
                assessment.concise_notice_summary(),
                reason,
                s2_reason,
            );
            publish_inline_notice(runtime, notice, emit).await?;
            Ok(EscalationReviewOutcome::Human)
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "Stale-authority failure handler records System 1 rollout, updates confirmation details, and emits inline user notice"
)]
async fn fail_stale_authority<E, F>(
    runtime: &mut ToolAuthorizationRuntime<'_>,
    tool_call: &NormalizedToolCall,
    tool_capability: ToolCapability,
    details: &mut Value,
    assessment: &RubricAssessment,
    evaluator_source: &str,
    reason: &str,
    system2: Option<Value>,
    record_escalation: bool,
    emit: &mut E,
) -> Result<EscalationReviewOutcome>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    if record_escalation {
        let snap = runtime.machine.record_system1_escalation(
            Some("system1".into()),
            Some(assessment.model.clone()),
            map_calibration(assessment.calibration),
            assessment.provenance.clone(),
        );
        publish_system1_snapshot(&runtime.agent_files, &snap).await;
    }
    details["smart_approval"] = assessment.to_breakdown_json(
        "invalidated_stale_authority",
        Some(reason),
        evaluator_source,
        system2.clone(),
    );
    record_smart_rollout(
        runtime,
        tool_call,
        tool_capability,
        "invalidated_stale_authority",
        evaluator_source,
        Some(assessment),
        Some(reason),
        system2,
    );
    let notice = format!(
        "smart approval invalidated because {reason} ({}); pausing for you",
        assessment.concise_notice_summary()
    );
    publish_inline_notice(runtime, notice, emit).await?;
    Ok(EscalationReviewOutcome::Human)
}

fn authority_changed(
    runtime: &ToolAuthorizationRuntime<'_>,
    pre_review_authority: &AuthoritySnapshot,
) -> bool {
    AuthoritySnapshot::capture(runtime) != *pre_review_authority
}

async fn publish_inline_notice<E, F>(
    runtime: &ToolAuthorizationRuntime<'_>,
    message: String,
    emit: &mut E,
) -> Result<()>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    super::ui_surfaces::warning(&runtime.agent_files, message.clone()).await?;
    emit(Event::Warning { message }).await;
    Ok(())
}

#[allow(
    clippy::too_many_arguments,
    reason = "Smart rollout helper combines runtime handle, tool call metadata, outcome, rubric assessment, and System 2 evidence"
)]
fn record_smart_rollout(
    runtime: &mut ToolAuthorizationRuntime<'_>,
    tool_call: &NormalizedToolCall,
    tool_capability: ToolCapability,
    outcome: &str,
    evaluator_source: &str,
    assessment: Option<&RubricAssessment>,
    reason: Option<&str>,
    system2: Option<Value>,
) {
    let payload = match assessment {
        Some(assessment) => json!({
            "tool_call_id": tool_call.id,
            "tool_name": tool_call.name,
            "capability": capability_label(tool_capability),
            "outcome": outcome,
            "evaluator_source": evaluator_source,
            "calibration": assessment.calibration,
            "provider": assessment.provider,
            "model": assessment.model,
            "actual_account": assessment.provenance.actual_account,
            "actual_provider": assessment.provenance.actual_provider,
            "actual_model": assessment.provenance.actual_model,
            "reason": reason,
            "rubric": assessment.rubric_scores_json(),
            "system2": system2,
        }),
        None => json!({
            "tool_call_id": tool_call.id,
            "tool_name": tool_call.name,
            "capability": capability_label(tool_capability),
            "outcome": outcome,
            "evaluator_source": evaluator_source,
            "reason": reason,
            "system2": system2,
        }),
    };
    runtime
        .machine
        .record_event(SMART_APPROVAL_ROLLOUT_EVENT, payload);
}

/// Evaluate the rubric through the bound System 1 role. llmfs owns pool routing.
async fn evaluate_system1(
    runtime: &ToolAuthorizationRuntime<'_>,
    request: DecisionRequest,
    deadline: Instant,
    cancel: &CancellationToken,
) -> System1Outcome {
    let source = "system1".to_string();
    let Some(authority) = &runtime.authority else {
        return System1Outcome::FailedClosed {
            reason: "system1 namespace authority unavailable".into(),
            source,
        };
    };
    match try_decision_with_tier2(
        &authority.system1_decision_connection(),
        request,
        deadline,
        cancel,
        "smart evaluation",
    )
    .await
    {
        DecisionAttempt::Success(success) => {
            finalize_system1_response(success.response, source, success.provenance)
        }
        DecisionAttempt::FailClosed(reason) => System1Outcome::FailedClosed { reason, source },
    }
}

fn finalize_system1_response(
    response: DecisionResponse,
    source: String,
    provenance: DecisionProvenance,
) -> System1Outcome {
    match RubricAssessment::from_response_with_provenance(&response, &provenance) {
        Ok(assessment) => System1Outcome::Assessed { assessment, source },
        Err(err) => System1Outcome::FailedClosed {
            reason: format!("malformed rubric assessment: {err}"),
            source,
        },
    }
}

async fn run_bounded_system2(
    runtime: &ToolAuthorizationRuntime<'_>,
    transcript: &str,
    enriched_details: &Value,
    policy: &str,
    deadline: Instant,
    cancel: &CancellationToken,
) -> ReviewOutcome {
    let Some(authority) = &runtime.authority else {
        return ReviewOutcome::Unavailable {
            reason: "system2 namespace authority unavailable".into(),
        };
    };
    let connection = authority.role_decision_connection("system2");
    if !connection.is_bound().await {
        return ReviewOutcome::Unavailable {
            reason: "system2 role not bound".into(),
        };
    }
    let generation = connection.as_unmetered_generation();
    let request = build_review_request(&ReviewContext {
        policy,
        transcript,
        approval_request: enriched_details,
    });
    run_single_guardian_call(&generation, &request, deadline, cancel).await
}

async fn run_single_guardian_call(
    generation: &NamespaceGeneration,
    request: &alan_llm::GenerationRequest,
    deadline: Instant,
    cancel: &CancellationToken,
) -> ReviewOutcome {
    if cancel.is_cancelled() {
        return ReviewOutcome::Unavailable {
            reason: "system 2 guardian review cancelled".to_string(),
        };
    }
    let Some(remaining) = remaining_duration(deadline) else {
        return ReviewOutcome::Unavailable {
            reason: "system 2 guardian aggregate deadline expired".to_string(),
        };
    };
    let child_cancel = cancel.child_token();
    let timeout_secs = remaining.as_secs().max(1);
    let result = match tokio::time::timeout(
        remaining,
        generation.generate_controlled(request, timeout_secs, &child_cancel),
    )
    .await
    {
        Ok(res) => res,
        Err(_) => {
            child_cancel.cancel();
            return ReviewOutcome::Unavailable {
                reason: "system 2 guardian review timed out within aggregate deadline".to_string(),
            };
        }
    };
    review_generation_result(result)
}

#[cfg(test)]
mod tests;
