//! Shared candidate admission, attempt checks, and routing evidence.

use std::sync::Arc;

use alan_ap::ErrorCode;
use alan_llm::{CalibrationKind, ProviderFailureKind};

use super::pool_exec::order_pool;
use super::{Generation, OperationKind, Provenance, Target};
use crate::connection::Connection;
use crate::events::{EventKind, EventRecord};
use crate::routing::{Candidate, default_cooldown};
use crate::state::Shared;

/// One resolved candidate and its captured callable.
pub(crate) struct ResolvedCandidate {
    pub candidate: Candidate,
    pub connection: Arc<Connection>,
}

impl ResolvedCandidate {
    pub(super) fn is_live(&self, operation: &Generation) -> bool {
        let shared = operation.shared();
        if let Target::Pool(pool) = operation.target() {
            if !shared
                .pool(&pool.name)
                .is_some_and(|live| Arc::ptr_eq(&live, pool))
            {
                return false;
            }
        } else if operation.account.is_none() {
            return true;
        }
        let candidate = &self.candidate;
        shared.account(&candidate.account).is_some_and(|account| {
            account.enabled()
                && !shared.cooldowns.is_cooling(&candidate.account)
                && account
                    .call(&candidate.model)
                    .is_some_and(|live| Arc::ptr_eq(&live, &self.connection))
        })
    }

    pub(super) fn select(
        &self,
        operation: &Generation,
        model: Option<&str>,
        calibration: Option<CalibrationKind>,
        fallback: Option<FallbackEvidence>,
    ) {
        let candidate = &self.candidate;
        let connection = &self.connection;
        let actual_model = model.unwrap_or(&candidate.model);
        let requested_pool = if let Target::Pool(pool) = operation.target() {
            let shared = operation.shared();
            let _ = connection.try_reserve(operation.kind());
            operation.set_serving(connection.clone());
            shared.select_pool(pool, candidate, connection, actual_model);
            Some(pool.name.clone())
        } else {
            None
        };
        let (fallback_from_account, fallback_from_model, fallback_reason) = match fallback {
            Some(fb) => (Some(fb.from_account), Some(fb.from_model), Some(fb.reason)),
            None => (None, None, None),
        };
        operation.set_provenance(Provenance {
            actual_account: candidate.account.clone(),
            actual_provider: connection.provider_name.clone(),
            actual_model: actual_model.to_string(),
            calibration: calibration.or(connection.decision_calibration),
            requested_pool,
            fallback_from_account,
            fallback_from_model,
            fallback_reason,
        });
    }
}

pub(crate) fn resolve_candidates(
    target: &Target,
    shared: &Shared,
    account: Option<&str>,
    kind: OperationKind,
) -> (Vec<ResolvedCandidate>, Option<FallbackEvidence>) {
    match target {
        Target::Connection(connection) => (
            vec![ResolvedCandidate {
                candidate: Candidate::new(
                    account.unwrap_or_default(),
                    connection.model.clone().unwrap_or_default(),
                ),
                connection: connection.clone(),
            }],
            None,
        ),
        Target::Pool(pool) => pool_candidates_with_fallback(pool, shared, kind).unwrap_or_default(),
    }
}

pub(crate) fn pool_candidates(
    pool: &crate::pools::Pool,
    shared: &Shared,
    kind: OperationKind,
) -> Result<Vec<ResolvedCandidate>, ErrorCode> {
    pool_candidates_with_fallback(pool, shared, kind).map(|(candidates, _)| candidates)
}

fn pool_candidates_with_fallback(
    pool: &crate::pools::Pool,
    shared: &Shared,
    kind: OperationKind,
) -> Result<(Vec<ResolvedCandidate>, Option<FallbackEvidence>), ErrorCode> {
    let (_, ordered) = order_pool(pool, shared, kind == OperationKind::Decision);
    if ordered.is_empty() {
        return Err(ErrorCode::NoAccess);
    }
    let primary_exclusion = pool.rules().candidates.first().and_then(|primary| {
        if shared
            .affinity
            .pin_of(&pool.name)
            .is_some_and(|pin| pin != primary.account)
        {
            return None;
        }
        ordered
            .excluded
            .iter()
            .find(|(c, reason)| c == primary && matches!(reason.as_str(), "cooldown" | "disabled"))
            .map(|(_, reason)| FallbackEvidence {
                from_account: primary.account.clone(),
                from_model: primary.model.clone(),
                reason: reason.clone(),
            })
    });
    let candidates: Vec<_> = ordered
        .eligible
        .into_iter()
        .filter_map(|candidate| {
            let connection = shared.account(&candidate.account)?.call(&candidate.model)?;
            connection.supports(kind).then_some(ResolvedCandidate {
                candidate,
                connection,
            })
        })
        .collect();
    if candidates.is_empty() {
        return Err(ErrorCode::Unsupported);
    }
    Ok((candidates, primary_exclusion))
}

#[derive(Clone, Debug)]
pub(crate) struct FallbackEvidence {
    pub from_account: String,
    pub from_model: String,
    pub reason: String,
}

#[derive(Default)]
pub(super) struct Attempts {
    current: Option<Candidate>,
    initial_fallback: Option<FallbackEvidence>,
    first_failure: Option<FallbackEvidence>,
}

impl Attempts {
    pub(super) fn with_initial_fallback(initial_fallback: Option<FallbackEvidence>) -> Self {
        Self {
            current: None,
            initial_fallback,
            first_failure: None,
        }
    }

    pub(super) fn started(&self) -> bool {
        self.current.is_some()
    }

    pub(super) fn record_failure(
        &mut self,
        resolved: &ResolvedCandidate,
        kind: ProviderFailureKind,
    ) {
        self.first_failure.get_or_insert_with(|| FallbackEvidence {
            from_account: resolved.candidate.account.clone(),
            from_model: resolved.candidate.model.clone(),
            reason: kind.as_str().to_string(),
        });
    }

    /// Honest fallback provenance: recorded from either a live pre-stream failure
    /// or the primary candidate exclusion captured at candidate-resolution time.
    pub(super) fn fallback_for(&self, served: &Candidate) -> Option<FallbackEvidence> {
        let different = |fb: &&FallbackEvidence| {
            fb.from_account != served.account || fb.from_model != served.model
        };
        self.first_failure
            .as_ref()
            .filter(different)
            .or_else(|| self.initial_fallback.as_ref().filter(different))
            .cloned()
    }

    pub(super) fn start(&mut self, operation: &Generation, resolved: &ResolvedCandidate) {
        let candidate = &resolved.candidate;
        if matches!(operation.target(), Target::Pool(_)) {
            *crate::lock_unpoisoned(&operation.attempt_account) = Some(candidate.account.clone());
        }
        if let Some(previous) = self.current.replace(candidate.clone())
            && previous != *candidate
            && let Some(pool) = operation.pool_name()
        {
            let reason = if previous.model == candidate.model {
                "candidate_failover"
            } else {
                "cross_model_fallback"
            };
            operation.shared().events.emit(
                EventRecord::new(EventKind::Fallback)
                    .pool(pool)
                    .account(&candidate.account)
                    .model(&candidate.model)
                    .reason(reason),
            );
        }
    }
}

pub(super) fn record_candidate_cooldown(
    operation: &Generation,
    resolved: &ResolvedCandidate,
    kind: ProviderFailureKind,
    reason: &str,
) {
    let shared = operation.shared();
    let candidate = &resolved.candidate;
    if !shared.record_candidate_cooldown(
        candidate,
        &resolved.connection,
        kind,
        default_cooldown(kind),
        reason,
    ) {
        return;
    }
    let mut event = EventRecord::new(EventKind::Cooldown)
        .account(&candidate.account)
        .model(&candidate.model)
        .reason(kind.as_str());
    if let Some(pool) = operation.pool_name() {
        event = event.pool(pool);
    }
    shared.events.emit(event);
}
