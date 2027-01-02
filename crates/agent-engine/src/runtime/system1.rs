//! Bounded, no-tools System 1 decision runner on a namespace-bound role.

use alan_llm::{
    DecisionRequest, DecisionResponse, build_fallback_generation_request,
    decode_fallback_generation_response,
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::runtime::transition::{
    DecisionProvenance, NamespaceDecisionConnection, NamespaceDecisionFailure,
};

pub(crate) struct DecisionSuccess {
    pub(crate) response: DecisionResponse,
    pub(crate) provenance: DecisionProvenance,
}

pub(crate) enum DecisionAttempt {
    Success(DecisionSuccess),
    FailClosed(String),
}

pub(crate) fn remaining_duration(deadline: Instant) -> Option<std::time::Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    (!remaining.is_zero()).then_some(remaining)
}

pub(crate) async fn try_decision_with_tier2(
    connection: &NamespaceDecisionConnection,
    request: DecisionRequest,
    deadline: Instant,
    cancel: &CancellationToken,
    label: &str,
) -> DecisionAttempt {
    match try_decision_with_tier2_result(connection, request, deadline, cancel).await {
        Ok(success) => DecisionAttempt::Success(success),
        Err(error) => DecisionAttempt::FailClosed(format!("{label}: {error:#}")),
    }
}

pub(crate) async fn try_decision_with_tier2_result(
    connection: &NamespaceDecisionConnection,
    request: DecisionRequest,
    deadline: Instant,
    cancel: &CancellationToken,
) -> anyhow::Result<DecisionSuccess> {
    let child_cancel = cancel.child_token();
    let attempt = async {
        // A bound generation-only callable can answer the same rubric with structured JSON.
        // A failed native decision is terminal and must not dispatch another evaluation.
        if connection.advertises_generation_only().await {
            if let Err(failure) = connection
                .ensure_generation_fallback_decision_limit_enforceable()
                .await
            {
                return Err(anyhow::anyhow!(
                    "tier-2 structured generation fallback cannot satisfy connection max_decisions ceiling"
                )
                .context(failure));
            }
            let generation = connection.as_unmetered_generation();
            let request_doc = build_fallback_generation_request(&request)?;
            let (result, provenance) = match generation
                .generate_with_provenance(&request_doc, &child_cancel)
                .await
            {
                Ok(pair) => pair,
                Err(error) => {
                    if connection.generation_limit_exhausted().await {
                        return Err(error.context(NamespaceDecisionFailure::LimitExceeded));
                    }
                    return Err(error.context("tier-2 structured rubric unavailable"));
                }
            };
            let response = decode_fallback_generation_response(
                provenance.actual_provider.as_deref().unwrap_or("unknown"),
                provenance.actual_model.as_deref().unwrap_or("system1"),
                &request,
                result,
            )
            .map_err(|error| {
                if let Some(detail) = error.downcast_ref::<alan_llm::SafeMalformedDecisionDetail>()
                {
                    anyhow::anyhow!("malformed structured evaluation: {error} ({detail})")
                } else {
                    error.context("malformed structured evaluation")
                }
            })?;
            return Ok(DecisionSuccess {
                response,
                provenance,
            });
        }
        let deadline_ms = remaining_duration(deadline)
            .map(|remaining| (remaining.as_millis() as u64).clamp(1, 30_000))
            .ok_or(NamespaceDecisionFailure::TimedOut)?;
        let (response, provenance) = connection
            .decide_with_provenance(request, deadline_ms, &child_cancel)
            .await?;
        Ok::<_, anyhow::Error>(DecisionSuccess {
            response,
            provenance,
        })
    };
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(NamespaceDecisionFailure::Cancelled.into()),
        _ = tokio::time::sleep_until(deadline) => Err(NamespaceDecisionFailure::TimedOut.into()),
        result = attempt => result,
    };
    child_cancel.cancel();
    result
}
