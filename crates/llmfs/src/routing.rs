//! Pool routing: cooldowns, sticky affinity, and candidate ordering (ADR-0065 §7).
//!
//! This module is deliberately free of file-tree and provider concerns so the
//! ordering rules can be unit-tested directly. `PoolRouter` only orders
//! *eligible* candidates; the caller decides what to do with an empty list.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use alan_llm::ProviderFailureKind;

/// Wall-clock capture time in Unix seconds.
pub(crate) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// How a pool orders its eligible candidates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoolStrategy {
    /// Deterministic list order, skipping disabled/cooled-down accounts.
    Ordered,
    /// Healthy candidates with known available quota first, then least pressure.
    QuotaAware,
    /// Calibrated decision candidates before uncalibrated ones.
    CalibratedFirst,
}

impl PoolStrategy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ordered => "ordered",
            Self::QuotaAware => "quota_aware",
            Self::CalibratedFirst => "calibrated_first",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "ordered" => Some(Self::Ordered),
            "quota_aware" | "quota-aware" => Some(Self::QuotaAware),
            "calibrated_first" | "calibrated-first" => Some(Self::CalibratedFirst),
            _ => None,
        }
    }
}

/// One `(account, model)` candidate in a pool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub account: String,
    pub model: String,
    pub reasoning_effort: Option<alan_llm::ReasoningEffort>,
}

impl Candidate {
    pub fn new(account: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            account: account.into(),
            model: model.into(),
            reasoning_effort: None,
        }
    }

    pub fn with_reasoning_effort(mut self, effort: Option<alan_llm::ReasoningEffort>) -> Self {
        self.reasoning_effort = effort;
        self
    }
}

/// Declarative pool configuration served at `pools/<pool>/rules`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolRules {
    pub strategy: PoolStrategy,
    pub candidates: Vec<Candidate>,
    /// Cross-model fallback is only attempted when explicitly enabled here.
    pub allow_cross_model_fallback: bool,
}

impl PoolRules {
    pub fn new(strategy: PoolStrategy, candidates: Vec<Candidate>) -> Self {
        Self {
            strategy,
            candidates,
            allow_cross_model_fallback: false,
        }
    }

    pub fn with_cross_model_fallback(mut self, allow: bool) -> Self {
        self.allow_cross_model_fallback = allow;
        self
    }

    /// The model shared by the leading same-model candidate group, if any.
    pub fn primary_model(&self) -> Option<&str> {
        self.candidates
            .first()
            .map(|candidate| candidate.model.as_str())
    }
}

/// A recorded cooldown for one account.
#[derive(Debug, Clone)]
pub struct CooldownEntry {
    pub kind: ProviderFailureKind,
    pub(crate) until: Instant,
    pub until_unix: i64,
    pub reason: String,
    /// Time of the local routing decision, used to order an explicit clear.
    pub recorded_at: SystemTime,
}

impl CooldownEntry {
    pub(crate) fn remaining_secs(&self, now: Instant) -> u64 {
        self.until.saturating_duration_since(now).as_secs()
    }
}

/// Default cooldown duration for a retryable pre-stream failure.
pub(crate) fn default_cooldown(kind: ProviderFailureKind) -> Duration {
    match kind {
        ProviderFailureKind::RateLimited => Duration::from_secs(60),
        ProviderFailureKind::UpstreamUnavailable => Duration::from_secs(30),
        ProviderFailureKind::CreditExhausted
        | ProviderFailureKind::QuotaWindowExhausted
        | ProviderFailureKind::AuthFailed => Duration::from_secs(3600),
        _ => Duration::from_secs(60),
    }
}

/// Active cooldowns keyed by account name.
#[derive(Default)]
pub(crate) struct CooldownTable {
    state: Mutex<CooldownState>,
    pub(crate) changes: tokio::sync::watch::Sender<()>,
}

#[derive(Default)]
struct CooldownState {
    entries: HashMap<String, CooldownEntry>,
    pending: CooldownChanges,
}

/// Local mutations awaiting persistence by the Connection Service.
#[derive(Default)]
pub struct CooldownChanges {
    /// Locally recorded cooldowns.
    pub recorded: BTreeMap<String, CooldownEntry>,
    /// The most recent explicit clear for each affected account.
    pub cleared: BTreeMap<String, SystemTime>,
}

impl CooldownTable {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Record (or extend) a cooldown for `account`.
    pub(crate) fn record(
        &self,
        account: &str,
        kind: ProviderFailureKind,
        duration: Duration,
        reason: impl Into<String>,
    ) -> CooldownEntry {
        self.insert(account, kind, duration, reason.into(), true)
    }

    pub(crate) fn restore(
        &self,
        account: &str,
        kind: ProviderFailureKind,
        duration: Duration,
        reason: String,
    ) {
        self.insert(account, kind, duration, reason, false);
    }

    fn insert(
        &self,
        account: &str,
        kind: ProviderFailureKind,
        duration: Duration,
        reason: String,
        persist: bool,
    ) -> CooldownEntry {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = CooldownEntry {
            kind,
            until: Instant::now() + duration,
            until_unix: unix_now()
                .saturating_add(i64::try_from(duration.as_secs()).unwrap_or(i64::MAX)),
            reason,
            recorded_at: SystemTime::now(),
        };
        if let Some(current) = state.entries.get(account)
            && current.until >= entry.until
        {
            return current.clone();
        }
        state.entries.insert(account.to_string(), entry.clone());
        if persist {
            state
                .pending
                .recorded
                .insert(account.to_string(), entry.clone());
            self.changes.send_replace(());
        }
        entry
    }

    /// The active cooldown for `account`, pruning an expired entry.
    pub(crate) fn active(&self, account: &str) -> Option<CooldownEntry> {
        let now = Instant::now();
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match state.entries.get(account) {
            Some(entry) if entry.until > now => Some(entry.clone()),
            Some(_) => {
                state.entries.remove(account);
                self.changes.send_replace(());
                None
            }
            None => None,
        }
    }

    pub(crate) fn is_cooling(&self, account: &str) -> bool {
        self.active(account).is_some()
    }

    /// Forget the local cooldown when the account leaves this registry.
    pub(crate) fn clear(&self, account: &str) -> bool {
        let mut state = crate::lock_unpoisoned(&self.state);
        state.pending.recorded.remove(account);
        state.entries.remove(account).is_some()
    }

    /// Capture the explicit clear even when the live table has no entry for the account.
    pub(crate) fn clear_explicitly(&self, account: &str) {
        let mut state = crate::lock_unpoisoned(&self.state);
        state.entries.remove(account);
        state.pending.recorded.remove(account);
        state
            .pending
            .cleared
            .insert(account.to_string(), SystemTime::now());
        self.changes.send_replace(());
    }

    pub(crate) fn take_changes(&self) -> CooldownChanges {
        std::mem::take(&mut crate::lock_unpoisoned(&self.state).pending)
    }

    /// Snapshot of active cooldowns, sorted by account.
    pub(crate) fn snapshot(&self) -> BTreeMap<String, CooldownEntry> {
        let now = Instant::now();
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let before = state.entries.len();
        state.entries.retain(|_, entry| entry.until > now);
        if state.entries.len() != before {
            self.changes.send_replace(());
        }
        state
            .entries
            .iter()
            .map(|(account, entry)| (account.clone(), entry.clone()))
            .collect()
    }
}

/// Sticky session affinity and explicit pins, keyed by pool name.
#[derive(Default)]
pub(crate) struct AffinityTable {
    sticky: Mutex<HashMap<String, String>>,
    pins: Mutex<HashMap<String, String>>,
}

impl AffinityTable {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn sticky(&self, pool: &str) -> Option<String> {
        self.sticky
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(pool)
            .cloned()
    }

    pub(crate) fn set_sticky(&self, pool: &str, account: &str) {
        self.sticky
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(pool.to_string(), account.to_string());
    }

    pub(crate) fn pin_of(&self, pool: &str) -> Option<String> {
        self.pins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(pool)
            .cloned()
    }

    pub(crate) fn pin(&self, pool: &str, account: &str) {
        self.pins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(pool.to_string(), account.to_string());
    }

    /// Remove a pin; returns the previously pinned account, if any.
    pub(crate) fn unpin(&self, pool: &str) -> Option<String> {
        self.pins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(pool)
    }

    pub(crate) fn clear_account(&self, account: &str) {
        crate::lock_unpoisoned(&self.sticky).retain(|_, value| value != account);
        crate::lock_unpoisoned(&self.pins).retain(|_, value| value != account);
    }

    /// Clear sticky affinity (and any pin) for a pool.
    pub(crate) fn clear(&self, pool: &str) {
        self.sticky
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(pool);
        self.pins
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(pool);
    }
}

/// Live per-candidate state fed to the router.
#[derive(Debug, Clone)]
pub struct CandidateState {
    pub candidate: Candidate,
    pub enabled: bool,
    pub cooling: bool,
    /// Remaining quota/balance when the upstream reported one.
    pub remaining: Option<f64>,
    pub(crate) window_basis: Option<(&'static str, &'static str, String)>,
    pub(crate) balance: Option<(String, f64)>,
    /// Whether the candidate advertises calibrated decisions.
    pub calibrated: bool,
}

/// Result of ordering a pool's candidates.
#[derive(Debug, Clone, Default)]
pub(crate) struct OrderedCandidates {
    pub eligible: Vec<Candidate>,
    /// Excluded candidates with a human-readable reason.
    pub excluded: Vec<(Candidate, String)>,
    pub pinned: Option<String>,
    pub sticky: Option<String>,
}

impl OrderedCandidates {
    pub(crate) fn is_empty(&self) -> bool {
        self.eligible.is_empty()
    }
}

/// Orders eligible candidates per strategy, honouring pins and sticky affinity.
pub(crate) struct PoolRouter;

impl PoolRouter {
    /// Order `states` for `strategy`.
    ///
    /// `prefer_calibrated` enables the `calibrated_first` ordering (only
    /// meaningful for decision operations).
    pub(crate) fn order(
        states: &[CandidateState],
        strategy: PoolStrategy,
        pinned: Option<&str>,
        sticky: Option<&str>,
        prefer_calibrated: bool,
    ) -> OrderedCandidates {
        let mut eligible: Vec<(usize, CandidateState)> = Vec::new();
        let mut excluded: Vec<(Candidate, String)> = Vec::new();
        for (index, state) in states.iter().enumerate() {
            if !state.enabled {
                excluded.push((state.candidate.clone(), "disabled".to_string()));
            } else if state.cooling {
                excluded.push((state.candidate.clone(), "cooldown".to_string()));
            } else {
                eligible.push((index, state.clone()));
            }
        }

        // Strategy ordering is stable on the original index.
        match strategy {
            PoolStrategy::Ordered => {}
            PoolStrategy::QuotaAware => {
                eligible
                    .sort_by_key(|(_, state)| state.remaining.is_none() && state.balance.is_none());
                // Keep slots for incompatible metrics. Within a matching basis,
                // a comparable window wins first, with monetary balance as its tie-break.
                rank_metric(&mut eligible, |state| {
                    let (currency, amount) = state.balance.as_ref()?;
                    Some(((state.candidate.model.clone(), currency.clone()), *amount))
                });
                rank_metric(&mut eligible, |state| {
                    Some((
                        (state.candidate.model.clone(), state.window_basis.clone()),
                        state.remaining?,
                    ))
                });
            }
            PoolStrategy::CalibratedFirst => {
                if prefer_calibrated {
                    eligible.sort_by(|(a_idx, a), (b_idx, b)| {
                        b.calibrated
                            .cmp(&a.calibrated)
                            .then_with(|| a_idx.cmp(b_idx))
                    });
                }
            }
        }

        // A pin wins over sticky affinity; both only reorder eligible entries.
        if let Some(pinned) = pinned
            && let Some(position) = eligible
                .iter()
                .position(|(_, state)| state.candidate.account == pinned)
        {
            let entry = eligible.remove(position);
            eligible.insert(0, entry);
        } else if let Some(sticky) = sticky
            && let Some(position) = eligible
                .iter()
                .position(|(_, state)| state.candidate.account == sticky)
        {
            let entry = eligible.remove(position);
            eligible.insert(0, entry);
        }

        OrderedCandidates {
            eligible: eligible
                .into_iter()
                .map(|(_, state)| state.candidate)
                .collect(),
            excluded,
            pinned: pinned.map(str::to_string),
            sticky: sticky.map(str::to_string),
        }
    }
}

fn rank_metric<K: Ord>(
    eligible: &mut [(usize, CandidateState)],
    metric: impl Fn(&CandidateState) -> Option<(K, f64)>,
) {
    let mut groups = BTreeMap::<K, Vec<(usize, f64)>>::new();
    for (position, (_, state)) in eligible.iter().enumerate() {
        if let Some((basis, amount)) = metric(state) {
            groups.entry(basis).or_default().push((position, amount));
        }
    }
    for mut group in groups.into_values() {
        let positions: Vec<_> = group.iter().map(|(position, _)| *position).collect();
        group.sort_by(|(_, a), (_, b)| b.total_cmp(a));
        let ranked: Vec<_> = group
            .iter()
            .map(|(position, _)| eligible[*position].clone())
            .collect();
        for (position, entry) in positions.into_iter().zip(ranked) {
            eligible[position] = entry;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(
        account: &str,
        model: &str,
        remaining: Option<f64>,
        calibrated: bool,
    ) -> CandidateState {
        CandidateState {
            candidate: Candidate::new(account, model),
            enabled: true,
            cooling: false,
            remaining,
            window_basis: None,
            balance: None,
            calibrated,
        }
    }

    #[test]
    fn ordered_skips_disabled_and_cooling() {
        let mut cooling = state("b", "m", None, false);
        cooling.cooling = true;
        let mut disabled = state("c", "m", None, false);
        disabled.enabled = false;
        let states = vec![state("a", "m", None, false), cooling, disabled];
        let ordered = PoolRouter::order(&states, PoolStrategy::Ordered, None, None, false);
        assert_eq!(ordered.eligible, vec![Candidate::new("a", "m")]);
        assert_eq!(ordered.excluded.len(), 2);
    }

    #[test]
    fn quota_aware_prefers_known_remaining() {
        let states = vec![
            state("a", "m", None, false),
            state("b", "m", Some(10.0), false),
            state("c", "m", Some(50.0), false),
        ];
        let ordered = PoolRouter::order(&states, PoolStrategy::QuotaAware, None, None, false);
        let accounts: Vec<_> = ordered
            .eligible
            .iter()
            .map(|c| c.account.as_str())
            .collect();
        assert_eq!(accounts, vec!["c", "b", "a"]);
    }

    #[test]
    fn calibrated_first_prefers_calibrated_when_requested() {
        let states = vec![state("a", "m", None, false), state("b", "m", None, true)];
        let ordered = PoolRouter::order(&states, PoolStrategy::CalibratedFirst, None, None, true);
        assert_eq!(ordered.eligible[0].account, "b");
        // Without the preference the original order is preserved.
        let plain = PoolRouter::order(&states, PoolStrategy::CalibratedFirst, None, None, false);
        assert_eq!(plain.eligible[0].account, "a");
    }

    #[test]
    fn pin_beats_sticky_and_sticky_beats_order() {
        let states = vec![
            state("a", "m", None, false),
            state("b", "m", None, false),
            state("c", "m", None, false),
        ];
        let pinned = PoolRouter::order(&states, PoolStrategy::Ordered, Some("c"), Some("b"), false);
        assert_eq!(pinned.eligible[0].account, "c");
        let sticky = PoolRouter::order(&states, PoolStrategy::Ordered, None, Some("b"), false);
        assert_eq!(sticky.eligible[0].account, "b");
    }

    #[test]
    fn cooldown_table_records_and_clears() {
        let table = CooldownTable::new();
        assert!(!table.is_cooling("a"));
        let first = table.record(
            "a",
            ProviderFailureKind::RateLimited,
            Duration::from_secs(60),
            "429",
        );
        let shorter = table.record(
            "a",
            ProviderFailureKind::UpstreamUnavailable,
            Duration::from_secs(30),
            "503",
        );
        assert_eq!(shorter.until, first.until);
        assert_eq!(shorter.kind, first.kind);
        assert!(table.is_cooling("a"));
        assert_eq!(table.snapshot().len(), 1);
        assert!(table.clear("a"));
        assert!(!table.is_cooling("a"));
    }

    #[test]
    fn affinity_table_pins_and_clears() {
        let table = AffinityTable::new();
        table.set_sticky("pool", "a");
        table.pin("pool", "b");
        assert_eq!(table.sticky("pool").as_deref(), Some("a"));
        assert_eq!(table.pin_of("pool").as_deref(), Some("b"));
        assert_eq!(table.unpin("pool").as_deref(), Some("b"));
        table.clear("pool");
        assert_eq!(table.sticky("pool"), None);
    }
}
