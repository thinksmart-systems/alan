//! `/mnt/llm/pools/<pool>`: routing pools over account/model candidates.
//!
//! A pool is a duck-typed callable Connection: it exposes the same
//! `clone`/`evaluate`/`decide`/`capabilities`/`meter`/`g<n>` layout as
//! `accounts/<account>/call/<model>`. `rules`, `status`, and `affinity` are
//! inspectable JSON; `ctl` accepts `clear-affinity | pin <account> | unpin`.

use crate::connection::Meter;

use crate::render_json_doc;
use crate::routing::{CandidateState, OrderedCandidates, PoolRules};

/// A configured routing pool.
pub(crate) struct Pool {
    pub name: String,
    rules: PoolRules,
    pub(crate) meter: Meter,
}

impl Pool {
    pub(crate) fn new(name: impl Into<String>, rules: PoolRules) -> Self {
        Self {
            name: name.into(),
            rules,
            meter: Meter::default(),
        }
    }

    pub(crate) fn rules(&self) -> PoolRules {
        self.rules.clone()
    }

    /// `pools/<pool>/rules`: strategy, candidates, and fallback policy.
    pub(crate) fn rules_doc(&self) -> String {
        let rules = self.rules();
        let candidates: Vec<serde_json::Value> = rules
            .candidates
            .iter()
            .map(|candidate| {
                let mut obj = serde_json::json!({
                    "account": candidate.account,
                    "model": candidate.model,
                });
                if let Some(effort) = candidate.reasoning_effort {
                    obj["reasoning_effort"] = serde_json::json!(effort);
                }
                obj
            })
            .collect();
        render_json_doc(serde_json::json!({
            "version": 1,
            "pool": self.name,
            "strategy": rules.strategy.as_str(),
            "candidates": candidates,
            "cross_model_fallback": rules.allow_cross_model_fallback,
        }))
    }

    /// `pools/<pool>/status`: live ordering, exclusions, pin, and cooldowns.
    pub(crate) fn status_doc(
        &self,
        states: &[CandidateState],
        ordered: &OrderedCandidates,
        cooldowns: &std::collections::BTreeMap<String, crate::routing::CooldownEntry>,
    ) -> String {
        let candidates: Vec<serde_json::Value> = states
            .iter()
            .map(|state| {
                let exclusion = ordered
                    .excluded
                    .iter()
                    .find(|(candidate, _)| candidate == &state.candidate)
                    .map(|(_, reason)| reason.clone());
                let cooldown = cooldowns.get(&state.candidate.account).map(|entry| {
                    serde_json::json!({
                        "kind": entry.kind.as_str(),
                        "until_unix": entry.until_unix,
                        "remaining_secs": entry.remaining_secs(std::time::Instant::now()),
                        "reason": entry.reason,
                    })
                });
                let mut obj = serde_json::json!({
                    "account": state.candidate.account,
                    "model": state.candidate.model,
                    "enabled": state.enabled,
                    "cooling": state.cooling,
                    "cooldown": cooldown,
                    "remaining": state.remaining,
                    "calibrated": state.calibrated,
                    "eligible": exclusion.is_none(),
                    "exclusion": exclusion,
                });
                if let Some(effort) = state.candidate.reasoning_effort {
                    obj["reasoning_effort"] = serde_json::json!(effort);
                }
                obj
            })
            .collect();
        let order: Vec<serde_json::Value> = ordered
            .eligible
            .iter()
            .map(|candidate| {
                serde_json::json!({
                    "account": candidate.account,
                    "model": candidate.model,
                })
            })
            .collect();
        render_json_doc(serde_json::json!({
            "version": 1,
            "pool": self.name,
            "strategy": self.rules().strategy.as_str(),
            "pin": ordered.pinned,
            "sticky": ordered.sticky,
            "order": order,
            "candidates": candidates,
        }))
    }

    /// `pools/<pool>/affinity`: current sticky affinity and pin.
    pub(crate) fn affinity_doc(&self, sticky: Option<&str>, pinned: Option<&str>) -> String {
        render_json_doc(serde_json::json!({
            "version": 1,
            "pool": self.name,
            "sticky": sticky,
            "pin": pinned,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::{Candidate, PoolStrategy};

    #[test]
    fn rules_doc_reports_strategy_and_candidates() {
        let pool = Pool::new(
            "coding",
            PoolRules::new(
                PoolStrategy::QuotaAware,
                vec![
                    Candidate::new("acc1", "gpt-5.4")
                        .with_reasoning_effort(Some(alan_llm::ReasoningEffort::High)),
                ],
            )
            .with_cross_model_fallback(true),
        );
        let doc: serde_json::Value = serde_json::from_str(&pool.rules_doc()).unwrap();
        assert_eq!(doc["strategy"], "quota_aware");
        assert_eq!(doc["cross_model_fallback"], true);
        assert_eq!(doc["candidates"][0]["account"], "acc1");
        assert_eq!(doc["candidates"][0]["reasoning_effort"], "high");
    }

    #[test]
    fn status_doc_marks_exclusions() {
        let pool = Pool::new(
            "coding",
            PoolRules::new(
                PoolStrategy::Ordered,
                vec![Candidate::new("acc1", "m"), Candidate::new("acc2", "m")],
            ),
        );
        let states = vec![
            CandidateState {
                candidate: Candidate::new("acc1", "m"),
                enabled: true,
                cooling: false,
                remaining: None,
                window_basis: None,
                balance: None,
                calibrated: false,
            },
            CandidateState {
                candidate: Candidate::new("acc2", "m"),
                enabled: false,
                cooling: false,
                remaining: None,
                window_basis: None,
                balance: None,
                calibrated: false,
            },
        ];
        let ordered =
            crate::routing::PoolRouter::order(&states, PoolStrategy::Ordered, None, None, false);
        let doc: serde_json::Value = serde_json::from_str(&pool.status_doc(
            &states,
            &ordered,
            &std::collections::BTreeMap::new(),
        ))
        .unwrap();
        assert_eq!(doc["order"].as_array().unwrap().len(), 1);
        assert_eq!(doc["candidates"][1]["exclusion"], "disabled");
    }
}
