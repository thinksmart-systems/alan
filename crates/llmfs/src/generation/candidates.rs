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
    ) {
        let candidate = &self.candidate;
        let connection = &self.connection;
        let actual_model = model.unwrap_or(&candidate.model);
        if let Target::Pool(pool) = operation.target() {
            let shared = operation.shared();
            let _ = connection.try_reserve(operation.kind());
            operation.set_serving(connection.clone());
            shared.select_pool(pool, candidate, connection, actual_model);
        }
        operation.set_provenance(Provenance {
            actual_account: candidate.account.clone(),
            actual_provider: connection.provider_name.clone(),
            actual_model: actual_model.to_string(),
            calibration: calibration.or(connection.decision_calibration),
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

#[derive(Default)]
pub(super) struct Attempts(Option<Candidate>);

impl Attempts {
    pub(super) fn started(&self) -> bool {
        self.0.is_some()
    }

    pub(super) fn start(&mut self, operation: &Generation, resolved: &ResolvedCandidate) {
        let candidate = &resolved.candidate;
        if matches!(operation.target(), Target::Pool(_)) {
            *crate::lock_unpoisoned(&operation.attempt_account) = Some(candidate.account.clone());
        }
        if let Some(previous) = self.0.replace(candidate.clone())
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
