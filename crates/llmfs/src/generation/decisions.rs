//! First-class typed Decision requests (`decision.v1`) over the Connection operation lifecycle.

use std::collections::BTreeMap;
use std::time::Duration;

use alan_llm::{
    CalibrationKind, DecisionLevel, DecisionOption, DecisionQuestion, DecisionRequest,
    DecisionResponse, ReasoningEffort,
};
use serde::Deserialize;

use super::candidates::{Attempts, record_candidate_cooldown, resolve_candidates};
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    version: u16,
    schema: String,
    state: serde_json::Value,
    #[serde(deserialize_with = "deserialize_unique_questions")]
    questions: BTreeMap<String, WireDecisionQuestion>,
    #[serde(default)]
    instructions: Option<String>,
    #[serde(default)]
    model_override: Option<String>,
    #[serde(default)]
    reasoning_effort: Option<ReasoningEffort>,
    deadline_ms: u64,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum WireDecisionQuestion {
    Predicate {
        prompt: String,
    },
    Choice {
        prompt: String,
        options: Vec<WireDecisionOption>,
    },
    Score {
        prompt: String,
        levels: Vec<WireDecisionLevel>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireDecisionOption {
    id: String,
    description: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireDecisionLevel {
    id: String,
    description: String,
    score: f64,
}

fn deserialize_unique_questions<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<String, WireDecisionQuestion>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct MapVisitor;

    impl<'de> serde::de::Visitor<'de> for MapVisitor {
        type Value = BTreeMap<String, WireDecisionQuestion>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a map of unique decision question IDs")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> Result<Self::Value, A::Error> {
            let mut result = BTreeMap::new();
            while let Some((key, value)) = map.next_entry::<String, WireDecisionQuestion>()? {
                if result.insert(key, value).is_some() {
                    return Err(serde::de::Error::custom("duplicate decision question key"));
                }
            }
            Ok(result)
        }
    }

    deserializer.deserialize_map(MapVisitor)
}

impl From<WireDecisionQuestion> for DecisionQuestion {
    fn from(value: WireDecisionQuestion) -> Self {
        match value {
            WireDecisionQuestion::Predicate { prompt } => Self::Predicate { prompt },
            WireDecisionQuestion::Choice { prompt, options } => Self::Choice {
                prompt,
                options: options
                    .into_iter()
                    .map(|opt| DecisionOption {
                        id: opt.id,
                        description: opt.description,
                    })
                    .collect(),
            },
            WireDecisionQuestion::Score { prompt, levels } => Self::Score {
                prompt,
                levels: levels
                    .into_iter()
                    .map(|lvl| DecisionLevel {
                        id: lvl.id,
                        description: lvl.description,
                        score: lvl.score,
                    })
                    .collect(),
            },
        }
    }
}

impl Request {
    fn validate(self) -> Result<(DecisionRequest, Duration), ()> {
        if self.version != 1
            || self.schema != "decision.v1"
            || !(1..=30_000).contains(&self.deadline_ms)
        {
            return Err(());
        }
        let request = DecisionRequest {
            state: self.state,
            questions: self
                .questions
                .into_iter()
                .map(|(id, question)| (id, question.into()))
                .collect(),
            instructions: self.instructions,
            model_override: self.model_override,
            reasoning_effort: self.reasoning_effort,
        };
        request.validate().map_err(|_| ())?;
        Ok((request, Duration::from_millis(self.deadline_ms)))
    }
}

pub(super) async fn commit(buf: Vec<u8>, operation: Arc<Generation>) -> Result<(), ErrorCode> {
    let parsed = if buf.is_empty() || buf.len() > crate::MAX_DOC_BYTES {
        Err(())
    } else {
        serde_json::from_slice::<Request>(&buf)
            .map_err(|_| ())
            .and_then(Request::validate)
    };
    let (request, deadline) = match parsed {
        Ok(request) => request,
        Err(()) => {
            operation.reject().await;
            return Err(ErrorCode::BadRequest);
        }
    };
    if !operation.claim(GenStatus::Running) {
        return Err(ErrorCode::BadRequest);
    }
    let account = operation
        .account
        .clone()
        .unwrap_or_else(|| operation.display_name());
    let (candidates, initial_fallback) = resolve_candidates(
        operation.target(),
        operation.shared(),
        Some(&account),
        operation.kind(),
    );
    let expires = tokio::time::Instant::now() + deadline;
    tokio::spawn(async move {
        let mut attempts = Attempts::with_initial_fallback(initial_fallback);
        for resolved in candidates {
            if !resolved.is_live(&operation) {
                continue;
            }
            let connection = resolved.connection.clone();
            let result = tokio::select! {
                biased;
                _ = operation.abort.notified() => return,
                result = tokio::time::timeout_at(expires, async {
                    let mut provider = connection.provider.lock().await;
                    if operation.is_terminal() || !resolved.is_live(&operation) {
                        return None;
                    }
                    attempts.start(&operation, &resolved);
                    let mut candidate_request = request.clone();
                    if candidate_request.reasoning_effort.is_none() {
                        candidate_request.reasoning_effort = resolved
                            .candidate
                            .reasoning_effort
                            .or(operation.role_default_reasoning_effort);
                    }
                    Some(provider.decide(candidate_request).await)
                }) => result,
            };
            let response = match result {
                Ok(None) => continue,
                Ok(Some(Ok(response))) => response,
                Ok(Some(Err(error))) => {
                    if error.is::<alan_llm::MalformedDecisionResponse>() {
                        fail_generation(
                            &operation,
                            GenStatus::Error,
                            "malformed_decision_response",
                        )
                        .await;
                        return;
                    }
                    let reason = alan_llm::safe_failure_reason(&error);
                    match alan_llm::ProviderFailureKind::from_safe_failure_reason(reason) {
                        Some(kind) if kind.is_retryable_pre_stream() => {
                            attempts.record_failure(&resolved, kind);
                            record_candidate_cooldown(&operation, &resolved, kind, reason);
                            continue;
                        }
                        _ => {
                            fail_generation(&operation, GenStatus::Error, reason).await;
                            return;
                        }
                    }
                }
                Err(_) => {
                    fail_generation(&operation, GenStatus::Error, "decision_timeout").await;
                    return;
                }
            };
            let fallback = attempts.fallback_for(&resolved.candidate);
            publish_result(&operation, &request, response, &resolved, fallback).await;
            return;
        }
        fail_generation(&operation, GenStatus::Error, "stream_error:unavailable").await;
    });
    Ok(())
}

async fn publish_result(
    operation: &Generation,
    request: &DecisionRequest,
    response: DecisionResponse,
    resolved: &super::candidates::ResolvedCandidate,
    fallback: Option<super::candidates::FallbackEvidence>,
) {
    let calibration_forged = resolved.connection.decision_calibration
        == Some(CalibrationKind::Uncalibrated)
        && response.calibration == CalibrationKind::Calibrated;
    if calibration_forged || request.validate_response(&response).is_err() {
        fail_generation(operation, GenStatus::Error, "invalid_decision_answer").await;
        return;
    }
    let _guard = operation.finalize.lock().await;
    if operation.is_terminal() {
        return;
    }
    let model = Some(response.model.as_str())
        .filter(|model| !model.is_empty())
        .or(request.model_override.as_deref())
        .unwrap_or(&resolved.candidate.model);
    resolved.select(operation, Some(model), Some(response.calibration), fallback);
    if let Some(usage) = response.usage {
        operation.record_usage(usage);
    }
    let record = render_json_doc(serde_json::json!({
        "version": 1,
        "done": true,
        "decision": {
            "schema": "decision.v1",
            "calibration": response.calibration,
            "provider": response.provider,
            "model": model,
            "actual_account": resolved.candidate.account,
            "actual_provider": resolved.connection.provider_name,
            "actual_model": model,
            "answers": response.answers,
            "usage": response.usage.map(WireTokenUsage::from),
            "cost_microusd": null,
        },
    }));
    operation.events.append(record.as_bytes()).await;
    operation.advance(GenStatus::Done);
}

#[cfg(test)]
mod tests;
