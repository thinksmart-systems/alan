//! Passive quota merge, local usage delta buffering, and change notifications.
//!
//! Keeps `/mnt/llm/accounts/<account>/quota` live and non-destructively merged
//! between active probes, passive response headers, and settled local usage
//! deltas while waking `QuotaWorker` without polling.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex as StdMutex;

use alan_llm::TokenUsage;
use alan_llm::quota::{
    AccountQuotaMeta, AccountQuotaSnapshot, LocalUsageSummary, PassiveQuotaSignal, QuotaSource,
    unix_timestamp,
};
use alan_llm::routing::{ProviderPreset, console_url_for};

use crate::LlmFs;
use crate::events::{EventKind, EventRecord};

/// Settled local usage delta recorded for one completed operation.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountUsageDelta {
    /// Registered account identifier that served the operation.
    pub account: String,
    /// Wall-clock settlement timestamp in Unix seconds.
    pub observed_at_unix: i64,
    /// Settled request count (typically 1 per completed operation).
    pub requests: u64,
    /// Settled prompt/input tokens.
    pub input_tokens: u64,
    /// Settled completion/output tokens.
    pub output_tokens: u64,
    /// Settled cached prompt tokens.
    pub cached_tokens: u64,
    /// Provider-reported turn cost in USD, when present.
    pub known_cost_usd: Option<f64>,
}

/// Pending passive quota, usage ledger, and post-turn changes drained by `QuotaWorker`.
#[derive(Debug, Default, PartialEq)]
pub struct QuotaChanges {
    /// Accounts whose live snapshot received passive updates since the last drain.
    /// Value is `true` when an immediate flush is required (402/429/exhaustion/detail_code).
    pub passive_dirty: BTreeMap<String, bool>,
    /// Settled local usage deltas awaiting persistence in `runtime/usage_ledger.json`.
    pub usage_deltas: Vec<AccountUsageDelta>,
    /// Accounts that completed an operation (used for post-turn debounced active refresh).
    pub turn_completed: BTreeSet<String>,
}

impl QuotaChanges {
    /// Whether no pending quota, usage, or post-turn updates are queued.
    pub fn is_empty(&self) -> bool {
        self.passive_dirty.is_empty()
            && self.usage_deltas.is_empty()
            && self.turn_completed.is_empty()
    }
}

/// Shared notification and pending-change queue owned by [`crate::state::Shared`].
#[derive(Default)]
pub(crate) struct QuotaSync {
    pending: StdMutex<QuotaChanges>,
    pub(crate) changes: tokio::sync::watch::Sender<()>,
}

impl QuotaSync {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn mark_passive_dirty(&self, account: &str, urgent: bool) {
        {
            let mut pending = crate::lock_unpoisoned(&self.pending);
            pending
                .passive_dirty
                .entry(account.to_string())
                .and_modify(|existing| *existing |= urgent)
                .or_insert(urgent);
        }
        self.changes.send_replace(());
    }

    pub(crate) fn record_usage(&self, account: &str, usage: &TokenUsage) {
        let delta = AccountUsageDelta {
            account: account.to_string(),
            observed_at_unix: unix_timestamp(),
            requests: 1,
            input_tokens: u64::try_from(usage.prompt_tokens.max(0)).unwrap_or(0),
            output_tokens: u64::try_from(usage.completion_tokens.max(0)).unwrap_or(0),
            cached_tokens: u64::try_from(usage.cached_prompt_tokens.unwrap_or(0).max(0))
                .unwrap_or(0),
            known_cost_usd: usage
                .cost_usd
                .filter(|cost| cost.is_finite() && *cost >= 0.0),
        };
        {
            let mut pending = crate::lock_unpoisoned(&self.pending);
            pending.usage_deltas.push(delta);
            pending.turn_completed.insert(account.to_string());
        }
        self.changes.send_replace(());
    }

    pub(crate) fn mark_turn_completed(&self, account: &str) {
        {
            let mut pending = crate::lock_unpoisoned(&self.pending);
            pending.turn_completed.insert(account.to_string());
        }
        self.changes.send_replace(());
    }

    pub(crate) fn take_changes(&self) -> QuotaChanges {
        std::mem::take(&mut *crate::lock_unpoisoned(&self.pending))
    }
}

impl LlmFs {
    /// Read the current live quota snapshot for an account, if present.
    pub fn account_quota(&self, account: &str) -> Option<AccountQuotaSnapshot> {
        self.shared.account(account)?.quota()
    }

    /// Merge live passive response headers or quota-error signals into an account's
    /// snapshot without clobbering active-API balances, windows, or reported spend.
    ///
    /// Returns `true` when `account` exists in the live registry.
    pub fn merge_passive_quota(&self, account: &str, signal: PassiveQuotaSignal) -> bool {
        let Some(entry) = self.shared.account(account) else {
            return false;
        };
        let preset = entry.preset.unwrap_or(ProviderPreset::OpenAi);
        let driver = entry.driver.unwrap_or_else(|| preset.preferred_driver());
        let console_url = console_url_for(entry.preset, driver, entry.base_url.as_deref());

        let mut passive = signal.to_snapshot(preset);
        if entry.preset.is_none() {
            if let Some(meta) = passive.meta.as_mut() {
                meta.console_url = console_url.map(str::to_string);
            } else if let Some(url) = console_url {
                passive.meta = Some(AccountQuotaMeta {
                    console_url: Some(url.to_string()),
                    ..AccountQuotaMeta::default()
                });
            }
            if passive
                .meta
                .as_ref()
                .is_some_and(AccountQuotaMeta::is_empty)
            {
                passive.meta = None;
            }
        }

        let unified_rejected = [
            signal.headers.anthropic_unified_5h_status.as_deref(),
            signal.headers.anthropic_unified_7d_status.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|status| status.eq_ignore_ascii_case("rejected"));
        let window_exhausted = passive
            .windows
            .iter()
            .any(|window| window.remaining_or_derived().is_some_and(|rem| rem <= 0.0));
        let urgent = matches!(signal.status, 402 | 429)
            || signal.detail_code.is_some()
            || unified_rejected
            || window_exhausted;
        let healthy_2xx = signal.status < 400 && signal.detail_code.is_none() && !unified_rejected;

        let (prev_avail, next_avail) =
            entry.merge_passive(preset, console_url, &passive, healthy_2xx);

        let event_reason = if signal.status == 402 {
            Some("credit_exhausted".to_string())
        } else if let Some(code) = sanitize_detail_code(signal.detail_code.as_deref()) {
            Some(code)
        } else if signal.status == 429 {
            Some("rate_limited".to_string())
        } else if unified_rejected || window_exhausted {
            Some("quota_exhausted".to_string())
        } else if prev_avail != Some(next_avail) {
            Some(format!("passive_{}", next_avail.as_str()))
        } else {
            None
        };
        if let Some(reason) = event_reason {
            self.shared.events.emit(
                EventRecord::new(EventKind::Quota)
                    .account(account)
                    .reason(reason),
            );
        }

        self.shared.quota_sync.mark_passive_dirty(account, urgent);
        true
    }

    /// Merge a fresh active probe snapshot into an account while preserving
    /// still-fresh passive windows and local usage summaries.
    ///
    /// Returns `true` when `account` exists in the live registry.
    pub fn merge_active_quota(&self, account: &str, snapshot: AccountQuotaSnapshot) -> bool {
        let Some(entry) = self.shared.account(account) else {
            return false;
        };
        let (prev_avail, next_avail) = entry.merge_active(snapshot);
        if prev_avail != Some(next_avail) {
            self.shared.events.emit(
                EventRecord::new(EventKind::Quota)
                    .account(account)
                    .reason(next_avail.as_str()),
            );
        }
        true
    }

    /// Registered account names currently mounted under `/mnt/llm/accounts/`.
    pub fn account_names(&self) -> Vec<String> {
        self.shared.account_names()
    }

    /// Refresh an account's projected `local_usage` summary without modifying
    /// upstream balances, windows, or `availability`.
    ///
    /// Returns `true` when `account` exists in the live registry.
    pub fn update_account_local_usage(&self, account: &str, summary: LocalUsageSummary) -> bool {
        let Some(entry) = self.shared.account(account) else {
            return false;
        };
        let _ = entry.set_local_usage(Some(summary));
        true
    }

    /// Set or clear an account's projected `local_usage` summary (used on UTC
    /// calendar rollover and 30-day bucket expiry).
    ///
    /// Returns `true` only when `account` exists and its `local_usage` changed.
    pub fn set_account_local_usage(
        &self,
        account: &str,
        summary: Option<LocalUsageSummary>,
    ) -> bool {
        let Some(entry) = self.shared.account(account) else {
            return false;
        };
        entry.set_local_usage(summary)
    }

    /// Queue settled token/cost usage for `account` so `QuotaWorker` updates
    /// `runtime/usage_ledger.json` and refreshes `/mnt/llm/accounts/<account>/quota`.
    ///
    /// Returns `true` when `account` exists in the live registry.
    pub fn record_account_usage(&self, account: &str, usage: &TokenUsage) -> bool {
        if self.shared.account(account).is_none() && !self.shared.is_snapshot_account(account) {
            return false;
        }
        self.shared.quota_sync.record_usage(account, usage);
        true
    }

    /// Subscribe to coalesced passive quota, local usage, and turn-completion notifications.
    pub fn quota_changes(&self) -> tokio::sync::watch::Receiver<()> {
        self.shared.quota_sync.changes.subscribe()
    }

    /// Drain pending passive quota updates, usage deltas, and completed-turn markers.
    pub fn take_quota_changes(&self) -> QuotaChanges {
        self.shared.quota_sync.take_changes()
    }
}

pub(crate) fn is_placeholder_detail_code(code: &str) -> bool {
    matches!(code, "passive_headers_only" | "no_provider_api")
}

pub(crate) fn is_active_capability_detail_code(code: &str) -> bool {
    matches!(
        code,
        "passive_headers_only"
            | "no_provider_api"
            | "key_scope_only"
            | "public_free_tier"
            | "billing_scope_unavailable"
    )
}

pub(crate) fn is_passive_window_fresh(
    window: &alan_llm::quota::QuotaWindow,
    captured_at_unix: i64,
    now_unix: i64,
) -> bool {
    if window.source != Some(QuotaSource::PassiveHeaders) {
        return true;
    }
    match window.resets_at_unix {
        Some(resets_at) => resets_at > now_unix,
        None => now_unix.saturating_sub(captured_at_unix) <= 300,
    }
}

fn sanitize_detail_code(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
        return None;
    }
    Some(trimmed.to_string())
}
