//! Pool execution: candidate resolution, pre-stream failover, and explicit
//! cross-model fallback (ADR-0065 §7).
//!
//! Failover is transparent only *before* stream bytes commit. A retryable
//! pre-stream failure records a cooldown, emits events, and tries the next
//! eligible candidate. Mid-stream, `BadRequest`, `MalformedDecisionResponse`,
//! `Cancelled`, and `TimedOut` fail closed with zero retry.

use std::sync::Arc;

use alan_ap::ErrorCode;
use alan_llm::ProviderFailureKind;

use super::stream::{StartOutcome, parse_request, spawn_drain, start_stream};
use super::{GenStatus, Generation, Provenance, fail_generation};
use crate::connection::Connection;
use crate::events::{EventKind, EventRecord};
use crate::pools::Pool;
use crate::routing::{Candidate, CandidateState, OrderedCandidates, PoolRouter};
use crate::state::Shared;

/// Build live candidate state for a pool from shared account/cooldown state.
pub(crate) fn candidate_states(pool: &Pool, shared: &Shared) -> Vec<CandidateState> {
    pool.rules()
        .candidates
        .into_iter()
        .map(|candidate| {
            let account = shared.account(&candidate.account);
            let enabled = account.as_ref().is_some_and(|account| account.enabled());
            let cooling = shared.cooldowns.is_cooling(&candidate.account);
            let remaining = account.as_ref().and_then(|account| {
                account.quota().and_then(|snapshot| {
                    snapshot
                        .windows
                        .iter()
                        .filter_map(|window| window.remaining_or_derived())
                        .reduce(f64::min)
                })
            });
            let calibrated = account
                .as_ref()
                .and_then(|account| account.call(&candidate.model))
                .is_some_and(|connection| {
                    connection.decision_calibration == Some(alan_llm::CalibrationKind::Calibrated)
                });
            CandidateState {
                candidate,
                enabled,
                cooling,
                remaining,
                calibrated,
            }
        })
        .collect()
}

/// Order a pool's candidates for the current operation.
pub(crate) fn order_pool(
    pool: &Pool,
    shared: &Shared,
    prefer_calibrated: bool,
) -> (Vec<CandidateState>, OrderedCandidates) {
    let states = candidate_states(pool, shared);
    let rules = pool.rules();
    let ordered = PoolRouter::order(
        &states,
        rules.strategy,
        shared.affinity.pin_of(&pool.name).as_deref(),
        shared.affinity.sticky(&pool.name).as_deref(),
        prefer_calibrated,
    );
    (states, ordered)
}

/// Resolve the callable Connection for a candidate.
fn resolve(shared: &Shared, candidate: &Candidate) -> Option<Arc<Connection>> {
    shared.account(&candidate.account)?.call(&candidate.model)
}

/// Stream a pool request with pre-stream failover.
pub(super) async fn stream_pool(
    pool: Arc<Pool>,
    buf: Vec<u8>,
    generation: Arc<Generation>,
) -> Result<(), ErrorCode> {
    let shared = generation.shared().clone();
    let prefer_calibrated = generation.kind() == crate::connection::OperationKind::Decision;
    let (_, ordered) = order_pool(&pool, &shared, prefer_calibrated);
    if ordered.is_empty() {
        generation.reject().await;
        return Err(ErrorCode::NoAccess);
    }
    if !generation.claim(GenStatus::Running) {
        return Err(ErrorCode::BadRequest);
    }

    let primary_model = ordered.eligible.first().map(|c| c.model.clone());
    let mut tried_cross_model = false;
    let mut index = 0;
    while index < ordered.eligible.len() {
        let candidate = ordered.eligible[index].clone();
        index += 1;

        // Cross-model fallback only when explicitly configured.
        let cross_model = primary_model.as_deref() != Some(candidate.model.as_str());
        if cross_model {
            let rules = pool.rules();
            if !rules.allow_cross_model_fallback {
                continue;
            }
            if !tried_cross_model {
                tried_cross_model = true;
                shared.events.emit(
                    EventRecord::new(EventKind::Fallback)
                        .pool(pool.name.clone())
                        .account(candidate.account.clone())
                        .model(candidate.model.clone())
                        .reason("cross_model_fallback"),
                );
            }
        }

        let Some(connection) = resolve(&shared, &candidate) else {
            continue;
        };
        let request = match parse_request(&buf, connection.capabilities) {
            Ok(request) => request,
            Err(()) => {
                // A malformed request is not retryable: fail closed.
                generation.reject().await;
                return Err(ErrorCode::BadRequest);
            }
        };

        match start_stream(&connection, request, &generation).await {
            StartOutcome::Started(rx) => {
                if generation.status() == GenStatus::Aborted {
                    return Ok(());
                }
                shared.events.emit(
                    EventRecord::new(EventKind::Selection)
                        .pool(pool.name.clone())
                        .account(candidate.account.clone())
                        .provider(connection.provider_name.clone())
                        .model(candidate.model.clone()),
                );
                shared.affinity.set_sticky(&pool.name, &candidate.account);
                generation.set_provenance(Provenance {
                    actual_account: candidate.account.clone(),
                    actual_provider: connection.provider_name.clone(),
                    actual_model: candidate.model.clone(),
                    calibration: connection.decision_calibration,
                });
                spawn_drain(rx, generation);
                return Ok(());
            }
            StartOutcome::Aborted => return Ok(()),
            StartOutcome::Failed(error) => {
                let reason = alan_llm::safe_failure_reason(&error);
                let kind = ProviderFailureKind::from_safe_failure_reason(reason);
                match kind {
                    Some(kind) if kind.is_retryable_pre_stream() => {
                        crate::generation::candidates::record_candidate_cooldown(
                            &shared,
                            Some(&pool.name),
                            &candidate,
                            kind,
                            reason,
                        );
                        continue;
                    }
                    _ => {
                        // Fail-closed: no retry, no fallback.
                        fail_generation(&generation, GenStatus::Error, reason).await;
                        return Err(ErrorCode::Io);
                    }
                }
            }
        }
    }

    // Every candidate failed pre-stream: fail closed with no fallback left.
    fail_generation(&generation, GenStatus::Error, "stream_error:unavailable").await;
    Err(ErrorCode::Io)
}
