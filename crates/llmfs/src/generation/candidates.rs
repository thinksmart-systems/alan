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
) -> Vec<ResolvedCandidate> {
    match target {
        Target::Connection(connection) => vec![ResolvedCandidate {
            candidate: Candidate::new(
                account.unwrap_or_default(),
                connection.model.clone().unwrap_or_default(),
            ),
            connection: connection.clone(),
        }],
        Target::Pool(pool) => pool_candidates(pool, shared, kind).unwrap_or_default(),
    }
}

pub(crate) fn pool_candidates(
    pool: &crate::pools::Pool,
    shared: &Shared,
    kind: OperationKind,
) -> Result<Vec<ResolvedCandidate>, ErrorCode> {
    let (_, ordered) = order_pool(pool, shared, kind == OperationKind::Decision);
    if ordered.is_empty() {
        return Err(ErrorCode::NoAccess);
    }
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
    Ok(candidates)
}

#[derive(Clone, Debug)]
pub(super) struct FallbackEvidence {
    pub from_account: String,
    pub from_model: String,
    pub reason: String,
}

#[derive(Default)]
pub(super) struct Attempts {
    current: Option<Candidate>,
    first_failure: Option<FallbackEvidence>,
}

impl Attempts {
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

    /// Honest fallback provenance: only recorded when an earlier candidate failed
    /// pre-stream or the pool's primary candidate was excluded (cooling/disabled).
    pub(super) fn fallback_for(
        &self,
        operation: &Generation,
        served: &Candidate,
    ) -> Option<FallbackEvidence> {
        if let Some(fb) = &self.first_failure
            && (fb.from_account != served.account || fb.from_model != served.model)
        {
            return Some(fb.clone());
        }
        let Target::Pool(pool) = operation.target() else {
            return None;
        };
        let rules = pool.rules();
        let primary = rules.candidates.first()?;
        if primary == served {
            return None;
        }
        let shared = operation.shared();
        if shared
            .affinity
            .pin_of(&pool.name)
            .is_some_and(|pin| pin != primary.account)
        {
            return None;
        }
        let reason = if shared.cooldowns.is_cooling(&primary.account) {
            "cooldown"
        } else if shared
            .account(&primary.account)
            .is_none_or(|account| !account.enabled() || account.call(&primary.model).is_none())
        {
            "disabled"
        } else {
            return None;
        };
        Some(FallbackEvidence {
            from_account: primary.account.clone(),
            from_model: primary.model.clone(),
            reason: reason.to_string(),
        })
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
