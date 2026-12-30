//! Pool ordering and pre-output stream failover.

use std::sync::Arc;

use alan_ap::ErrorCode;
use alan_llm::ProviderFailureKind;
use alan_llm::quota::{AccountQuotaSnapshot, QuotaUnit};

use super::candidates::{Attempts, record_candidate_cooldown, resolve_candidates};
use super::stream::{StartOutcome, parse_request, spawn_drain, start_stream};
use super::{GenStatus, Generation, Target, fail_generation};
use crate::pools::Pool;
use crate::routing::{CandidateState, OrderedCandidates, PoolRouter};
use crate::state::Shared;

/// Order a pool's candidates while keeping the configured primary model first.
pub(crate) fn order_pool(
    pool: &Pool,
    shared: &Shared,
    prefer_calibrated: bool,
) -> (Vec<CandidateState>, OrderedCandidates) {
    let rules = pool.rules();
    let (mut states, quotas): (Vec<_>, Vec<_>) = rules
        .candidates
        .iter()
        .map(|candidate| {
            let account = shared.account(&candidate.account);
            let callable = account
                .as_ref()
                .and_then(|account| account.call(&candidate.model));
            let calibrated = callable.as_ref().is_some_and(|connection| {
                connection.decision_calibration == Some(alan_llm::CalibrationKind::Calibrated)
            });
            (
                CandidateState {
                    candidate: candidate.clone(),
                    enabled: callable.is_some()
                        && account.as_ref().is_some_and(|account| account.enabled()),
                    cooling: shared.cooldowns.is_cooling(&candidate.account),
                    remaining: None,
                    window_basis: None,
                    balance: None,
                    calibrated,
                },
                account.and_then(|account| account.quota()),
            )
        })
        .unzip();
    rank_quotas(&mut states, quotas);
    let mut ordered = PoolRouter::order(
        &states,
        rules.strategy,
        shared.affinity.pin_of(&pool.name).as_deref(),
        shared.affinity.sticky(&pool.name).as_deref(),
        prefer_calibrated,
    );
    if !rules.allow_cross_model_fallback {
        ordered.eligible.retain(|candidate| {
            let primary = Some(candidate.model.as_str()) == rules.primary_model();
            if !primary {
                ordered
                    .excluded
                    .push((candidate.clone(), "cross_model_disabled".into()));
            }
            primary
        });
    }
    ordered
        .eligible
        .sort_by_key(|candidate| Some(candidate.model.as_str()) != rules.primary_model());
    (states, ordered)
}

fn rank_quotas(states: &mut [CandidateState], quotas: Vec<Option<AccountQuotaSnapshot>>) {
    let mut basis_counts = std::collections::BTreeMap::new();
    let mut metrics = Vec::with_capacity(states.len());
    for (state, quota) in states.iter_mut().zip(quotas) {
        let mut windows = std::collections::BTreeMap::new();
        if let Some(quota) = quota {
            state.balance = quota
                .balance
                .currency()
                .zip(quota.balance.amount())
                .filter(|(_, amount)| amount.is_finite())
                .map(|(currency, amount)| (currency.to_ascii_uppercase(), amount))
                .or_else(|| {
                    quota.balances.iter().find_map(|breakdown| {
                        let remaining = breakdown.remaining.filter(|amount| amount.is_finite())?;
                        let currency = breakdown.currency.trim();
                        (!currency.is_empty()).then(|| (currency.to_ascii_uppercase(), remaining))
                    })
                });
            for window in quota.windows {
                if matches!(window.unit, QuotaUnit::Unspecified) {
                    continue;
                }
                if let Some(remaining) = window
                    .remaining_or_derived()
                    .filter(|amount| amount.is_finite())
                {
                    let basis = (quota.preset.as_str(), window.unit.as_str(), window.id);
                    windows.insert(basis, remaining);
                }
            }
        }
        if state.enabled && !state.cooling {
            for basis in windows.keys() {
                *basis_counts
                    .entry((state.candidate.model.clone(), basis.clone()))
                    .or_insert(0) += 1;
            }
        }
        metrics.push(windows);
    }
    for (state, windows) in states.iter_mut().zip(metrics) {
        // Prefer the window shared by the most candidates for this model.
        if let Some((basis, amount)) = windows.into_iter().max_by_key(|(basis, _)| {
            basis_counts
                .get(&(state.candidate.model.clone(), basis.clone()))
                .copied()
                .unwrap_or(0)
        }) {
            state.window_basis = Some(basis);
            state.remaining = Some(amount);
        }
    }
}

/// Stream a pool request, retrying only before the first output record.
pub(super) async fn stream_pool(
    pool: Arc<Pool>,
    buf: Vec<u8>,
    generation: Arc<Generation>,
) -> Result<(), ErrorCode> {
    let target = Target::Pool(pool);
    let shared = generation.shared();
    let (candidates, initial_fallback) =
        resolve_candidates(&target, shared, None, generation.kind());
    let mut attempts = Attempts::with_initial_fallback(initial_fallback);
    let mut claimed = false;
    let mut last_failure_reason: Option<&'static str> = None;
    for resolved in candidates {
        if !resolved.is_live(&generation) {
            continue;
        }
        let Ok(mut request) = parse_request(&buf, resolved.connection.capabilities) else {
            if claimed {
                fail_generation(&generation, GenStatus::Rejected, "rejected").await;
            } else {
                generation.reject().await;
            }
            return Err(ErrorCode::BadRequest);
        };
        if request.reasoning.effort.is_none() {
            request.reasoning.effort = resolved
                .candidate
                .reasoning_effort
                .or(generation.role_default_reasoning_effort);
        }

        if !claimed && !generation.claim(GenStatus::Running) {
            return Err(ErrorCode::BadRequest);
        }
        claimed = true;
        match start_stream(&resolved.connection, request, &generation, true, || {
            if generation.is_terminal() || !resolved.is_live(&generation) {
                return false;
            }
            attempts.start(&generation, &resolved);
            true
        })
        .await
        {
            StartOutcome::Started { rx, first } => {
                let _guard = generation.finalize.lock().await;
                if !generation.is_terminal() {
                    let fallback = attempts.fallback_for(&resolved.candidate);
                    resolved.select(&generation, None, None, fallback);
                    spawn_drain(rx, first.map(|chunk| *chunk), generation.clone());
                }
                return Ok(());
            }
            StartOutcome::Aborted => return Ok(()),
            StartOutcome::Skipped => continue,
            StartOutcome::Failed(reason) => {
                if let Some(kind) = ProviderFailureKind::from_safe_failure_reason(reason)
                    && kind.is_retryable_pre_stream()
                {
                    attempts.record_failure(&resolved, kind);
                    record_candidate_cooldown(&generation, &resolved, kind, reason);
                    last_failure_reason = Some(reason);
                    continue;
                }
                fail_generation(&generation, GenStatus::Error, reason).await;
                return Err(ErrorCode::Io);
            }
        }
    }

    if !attempts.started() {
        if claimed {
            fail_generation(&generation, GenStatus::Rejected, "rejected").await;
        } else {
            generation.reject().await;
        }
        return Err(ErrorCode::NoAccess);
    }
    fail_generation(
        &generation,
        GenStatus::Error,
        last_failure_reason.unwrap_or("stream_error:unavailable"),
    )
    .await;
    Err(ErrorCode::Io)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::{Candidate, PoolRules, PoolStrategy};
    use alan_llm::MockLlmProvider;
    use alan_llm::routing::{ProtocolDriver, ProviderPreset};

    #[test]
    fn role_snapshot_preserves_account_metadata_and_captures_only_pool_callables() {
        let fs = crate::LlmFs::new();
        fs.register_account(
            "account",
            Some(ProviderPreset::OpenRouter),
            Some(ProtocolDriver::OpenAiChat),
            Some("https://example.test/v1".into()),
            Some("credential-ref".into()),
            vec![
                ("selected".into(), Box::new(MockLlmProvider::new())),
                ("unrelated".into(), Box::new(MockLlmProvider::new())),
            ],
        );
        fs.register_pool(
            "coding",
            PoolRules::new(
                PoolStrategy::QuotaAware,
                vec![Candidate::new("account", "selected")],
            ),
        );
        let snapshot = fs.generation_role_snapshot("pools/coding");
        let live = fs.shared.account("account").unwrap();
        let captured = snapshot.shared.account("account").unwrap();
        assert_eq!(captured.preset, live.preset);
        assert_eq!(captured.driver, live.driver);
        assert_eq!(captured.base_url, live.base_url);
        assert_eq!(captured.credential_ref, live.credential_ref);
        assert_eq!(captured.enabled(), live.enabled());
        assert_eq!(captured.models(), ["selected"]);
        assert!(Arc::ptr_eq(
            &captured.call("selected").unwrap(),
            &live.call("selected").unwrap(),
        ));
        fs.add_account_model("account", "added-later", Box::new(MockLlmProvider::new()));
        assert_eq!(captured.models(), ["selected"]);
        assert!(Arc::ptr_eq(
            &fs.shared.cooldowns,
            &snapshot.shared.cooldowns
        ));
        assert!(Arc::ptr_eq(&fs.shared.affinity, &snapshot.shared.affinity));
    }

    #[test]
    fn unavailable_primary_cannot_be_replaced_by_a_post_sort_primary() {
        let fs = crate::LlmFs::new();
        fs.register_account(
            "secondary",
            None,
            None,
            None,
            None,
            vec![(
                "secondary".into(),
                Box::new(alan_llm::MockLlmProvider::new()),
            )],
        );
        let pool = Pool::new(
            "p",
            PoolRules::new(
                PoolStrategy::QuotaAware,
                vec![
                    Candidate::new("missing", "primary"),
                    Candidate::new("secondary", "secondary"),
                ],
            ),
        );
        let (_, ordered) = order_pool(&pool, &fs.shared, false);
        assert!(ordered.is_empty());
        assert_eq!(ordered.excluded[1].1, "cross_model_disabled");
    }

    #[tokio::test]
    async fn stream_pool_applies_selected_candidate_reasoning_effort() {
        let mock_primary = MockLlmProvider::new();
        let mock_fallback = MockLlmProvider::new();
        let fs = crate::LlmFs::new();
        fs.register_account(
            "primary",
            None,
            None,
            None,
            None,
            vec![("m1".into(), Box::new(mock_primary.clone()))],
        );
        fs.register_account(
            "fallback",
            None,
            None,
            None,
            None,
            vec![("m2".into(), Box::new(mock_fallback.clone()))],
        );
        fs.register_pool(
            "s1",
            PoolRules::new(
                PoolStrategy::Ordered,
                vec![
                    Candidate::new("primary", "m1")
                        .with_reasoning_effort(Some(alan_llm::ReasoningEffort::High)),
                    Candidate::new("fallback", "m2")
                        .with_reasoning_effort(Some(alan_llm::ReasoningEffort::Low)),
                ],
            )
            .with_cross_model_fallback(true),
        );
        // Simulate failover to the secondary candidate with a different effort.
        fs.record_cooldown(
            "primary",
            ProviderFailureKind::RateLimited,
            std::time::Duration::from_secs(60),
            "429",
        );
        let pool = fs.shared.pool("s1").unwrap();
        let mut generation = Generation::new(
            Target::Pool(pool.clone()),
            "pools/s1".into(),
            "s1".into(),
            fs.shared.clone(),
            0,
            crate::connection::OperationKind::Generation,
        );
        generation.role_default_reasoning_effort = Some(alan_llm::ReasoningEffort::Medium);
        let generation = Arc::new(generation);
        let req = serde_json::json!({
            "version": 2,
            "messages": [{"role": "user", "content": "hi"}],
        });
        stream_pool(pool, serde_json::to_vec(&req).unwrap(), generation.clone())
            .await
            .unwrap();
        let recorded = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let reqs = mock_fallback.recorded_requests();
                if !reqs.is_empty() {
                    return reqs;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            recorded[0].reasoning.effort,
            Some(alan_llm::ReasoningEffort::Low)
        );
        assert!(mock_primary.recorded_requests().is_empty());
        let doc: serde_json::Value =
            serde_json::from_str(&super::super::generation_status_doc("g0", &generation)).unwrap();
        assert_eq!(doc["provenance"]["actual_account"], "fallback");
        assert_eq!(doc["provenance"]["actual_model"], "m2");
        assert_eq!(doc["provenance"]["requested_pool"], "s1");
        assert_eq!(doc["provenance"]["fallback_from_account"], "primary");
        assert_eq!(doc["provenance"]["fallback_from_model"], "m1");
        assert_eq!(doc["provenance"]["fallback_reason"], "cooldown");
    }

    struct RateLimitedProvider;

    #[async_trait::async_trait]
    impl alan_llm::LlmProvider for RateLimitedProvider {
        async fn generate(
            &mut self,
            _: alan_llm::GenerationRequest,
        ) -> anyhow::Result<alan_llm::GenerationResponse> {
            Err(anyhow::Error::new(alan_llm::ProviderFailure::from_http(
                429, None, "",
            )))
        }

        async fn chat(&mut self, _: Option<&str>, _: &str) -> anyhow::Result<String> {
            Err(anyhow::Error::new(alan_llm::ProviderFailure::from_http(
                429, None, "",
            )))
        }

        async fn generate_stream(
            &mut self,
            _: alan_llm::GenerationRequest,
        ) -> anyhow::Result<tokio::sync::mpsc::Receiver<alan_llm::StreamChunk>> {
            Err(anyhow::Error::new(alan_llm::ProviderFailure::from_http(
                429, None, "",
            )))
        }

        fn provider_name(&self) -> &'static str {
            "rate-limited-test"
        }
    }

    #[tokio::test]
    async fn stream_pool_records_live_pre_stream_fallback_provenance() {
        let failing = RateLimitedProvider;
        let backup = MockLlmProvider::new();
        let fs = crate::LlmFs::new();
        fs.register_account(
            "primary",
            None,
            None,
            None,
            None,
            vec![("m1".into(), Box::new(failing))],
        );
        fs.register_account(
            "backup",
            None,
            None,
            None,
            None,
            vec![("m2".into(), Box::new(backup.clone()))],
        );
        fs.register_pool(
            "failover",
            PoolRules::new(
                PoolStrategy::Ordered,
                vec![
                    Candidate::new("primary", "m1"),
                    Candidate::new("backup", "m2"),
                ],
            )
            .with_cross_model_fallback(true),
        );
        let pool = fs.shared.pool("failover").unwrap();
        let generation = Arc::new(Generation::new(
            Target::Pool(pool.clone()),
            "pools/failover".into(),
            "failover".into(),
            fs.shared.clone(),
            0,
            crate::connection::OperationKind::Generation,
        ));
        let req =
            serde_json::json!({"version": 2, "messages": [{"role": "user", "content": "hi"}]});
        stream_pool(pool, serde_json::to_vec(&req).unwrap(), generation.clone())
            .await
            .unwrap();
        let doc: serde_json::Value =
            serde_json::from_str(&super::super::generation_status_doc("g0", &generation)).unwrap();
        assert_eq!(doc["provenance"]["actual_account"], "backup");
        assert_eq!(doc["provenance"]["actual_model"], "m2");
        assert_eq!(doc["provenance"]["requested_pool"], "failover");
        assert_eq!(doc["provenance"]["fallback_from_account"], "primary");
        assert_eq!(doc["provenance"]["fallback_from_model"], "m1");
        assert_eq!(doc["provenance"]["fallback_reason"], "rate_limited");
    }

    #[test]
    fn fallback_exclusion_captured_at_resolution_survives_cooldown_expiry() {
        let fs = crate::LlmFs::new();
        fs.register_account(
            "primary",
            None,
            None,
            None,
            None,
            vec![("m1".into(), Box::new(MockLlmProvider::new()))],
        );
        fs.register_account(
            "backup",
            None,
            None,
            None,
            None,
            vec![("m2".into(), Box::new(MockLlmProvider::new()))],
        );
        fs.register_pool(
            "s1",
            PoolRules::new(
                PoolStrategy::Ordered,
                vec![
                    Candidate::new("primary", "m1"),
                    Candidate::new("backup", "m2"),
                ],
            )
            .with_cross_model_fallback(true),
        );
        fs.shared.cooldowns.record(
            "primary",
            alan_llm::ProviderFailureKind::RateLimited,
            std::time::Duration::from_secs(60),
            "429",
        );
        let pool = fs.shared.pool("s1").unwrap();
        let (candidates, initial_fallback) = resolve_candidates(
            &Target::Pool(pool),
            &fs.shared,
            None,
            crate::connection::OperationKind::Generation,
        );
        assert_eq!(candidates.len(), 1);
        // Simulate cooldown expiring while the backup candidate is in flight.
        fs.shared.cooldowns.clear("primary");
        let attempts = Attempts::with_initial_fallback(initial_fallback);
        let fb = attempts
            .fallback_for(&candidates[0].candidate)
            .expect("captured cooldown exclusion must survive cooldown expiry");
        assert_eq!(fb.from_account, "primary");
        assert_eq!(fb.from_model, "m1");
        assert_eq!(fb.reason, "cooldown");
    }

    #[tokio::test]
    async fn stream_pool_preserves_last_candidate_rate_limit_reason_when_all_candidates_429() {
        let fs = crate::LlmFs::new();
        fs.register_account(
            "primary",
            None,
            None,
            None,
            None,
            vec![("m1".into(), Box::new(RateLimitedProvider))],
        );
        fs.register_account(
            "backup",
            None,
            None,
            None,
            None,
            vec![("m2".into(), Box::new(RateLimitedProvider))],
        );
        fs.register_pool(
            "all429",
            PoolRules::new(
                PoolStrategy::Ordered,
                vec![
                    Candidate::new("primary", "m1"),
                    Candidate::new("backup", "m2"),
                ],
            )
            .with_cross_model_fallback(true),
        );
        let pool = fs.shared.pool("all429").unwrap();
        let generation = Arc::new(Generation::new(
            Target::Pool(pool.clone()),
            "pools/all429".into(),
            "all429".into(),
            fs.shared.clone(),
            0,
            crate::connection::OperationKind::Generation,
        ));
        let req =
            serde_json::json!({"version": 2, "messages": [{"role": "user", "content": "hi"}]});
        let err = stream_pool(pool, serde_json::to_vec(&req).unwrap(), generation.clone())
            .await
            .unwrap_err();
        assert_eq!(err, ErrorCode::Io);
        let doc: serde_json::Value =
            serde_json::from_str(&super::super::generation_status_doc("g0", &generation)).unwrap();
        assert_eq!(doc["status"], "error");
        let events_raw = generation.events.read(0, 65_536).await;
        let event_line = String::from_utf8(events_raw).unwrap();
        let event: serde_json::Value = serde_json::from_str(event_line.trim()).unwrap();
        assert_eq!(event["error"], "stream_error:rate_limit");
    }
}
