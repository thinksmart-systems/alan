//! Candidate resolution shared by generation, decision, and evaluation commits.
//!
//! A single-connection target resolves to exactly one candidate. A pool target
//! resolves to its ordered eligible candidates, honouring the explicit
//! cross-model fallback rule.

use std::sync::Arc;

use alan_llm::ProviderFailureKind;

use super::Target;
use super::pool_exec::order_pool;
use crate::connection::Connection;
use crate::events::{EventKind, EventRecord};
use crate::routing::{Candidate, default_cooldown};

/// One resolved `(candidate, connection)` pair to attempt.
pub(crate) struct ResolvedCandidate {
    pub candidate: Candidate,
    pub connection: Arc<Connection>,
}

/// Resolve the ordered candidates a Generation may dispatch to.
pub(crate) fn resolve_candidates(
    target: &Target,
    shared: &crate::state::Shared,
    connection_name: &str,
    prefer_calibrated: bool,
) -> Vec<ResolvedCandidate> {
    match target {
        Target::Connection(connection) => vec![ResolvedCandidate {
            candidate: Candidate::new(
                connection_name,
                connection.model.clone().unwrap_or_default(),
            ),
            connection: connection.clone(),
        }],
        Target::Pool(pool) => {
            let (_, ordered) = order_pool(pool, shared, prefer_calibrated);
            let rules = pool.rules();
            let primary_model = ordered.eligible.first().map(|c| c.model.clone());
            ordered
                .eligible
                .into_iter()
                .filter(|candidate| {
                    primary_model.as_deref() == Some(candidate.model.as_str())
                        || rules.allow_cross_model_fallback
                })
                .filter_map(|candidate| {
                    let connection = shared.account(&candidate.account)?.call(&candidate.model)?;
                    Some(ResolvedCandidate {
                        candidate,
                        connection,
                    })
                })
                .collect()
        }
    }
}

/// Record a retryable pre-stream cooldown for a candidate and emit events.
pub(crate) fn record_candidate_cooldown(
    shared: &crate::state::Shared,
    pool: Option<&str>,
    candidate: &Candidate,
    kind: ProviderFailureKind,
    reason: &str,
) {
    shared
        .cooldowns
        .record(&candidate.account, kind, default_cooldown(kind), reason);
    let mut cooldown = EventRecord::new(EventKind::Cooldown)
        .account(candidate.account.clone())
        .model(candidate.model.clone())
        .reason(kind.as_str());
    let mut fallback = EventRecord::new(EventKind::Fallback)
        .account(candidate.account.clone())
        .model(candidate.model.clone())
        .reason(kind.as_str());
    if let Some(pool) = pool {
        cooldown = cooldown.pool(pool);
        fallback = fallback.pool(pool);
    }
    shared.events.emit(cooldown);
    shared.events.emit(fallback);
}
