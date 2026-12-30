//! Durable 30-day per-account local usage ledger (`runtime/usage_ledger.json`).
//!
//! Records settled request, token, and known-cost deltas per account per UTC
//! calendar day, prunes entries older than 30 days on every write, and projects
//! [`LocalUsageSummary`] (`today`, `last_7d`, `last_30d`) for both live
//! `/mnt/llm/accounts/<id>/quota` and offline CLI/GUI surfaces.
//!
//! Local counters never fabricate upstream balances, limits, or zero costs.

use std::collections::BTreeMap;

use alan_llm::quota::{AccountQuotaSnapshot, LocalUsageSummary, UsageTotals, unix_timestamp};
use alan_llmfs::AccountUsageDelta;
use anyhow::Result;
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

use super::store::{ConnectionStore, QuotaRecords, read_runtime_json, write_json};
use crate::connection_profile::{ConnectionStoreBindings, lock_metadata};

/// Schema version for `<connections-dir>/runtime/usage_ledger.json`.
pub const USAGE_LEDGER_VERSION: u32 = 1;

/// Rolling UTC calendar-day retention window for persisted daily buckets.
pub const USAGE_LEDGER_RETENTION_DAYS: i64 = 30;

const MAX_APPLIED_BATCH_IDS: usize = 64;

/// Aggregated counters for one account on one UTC calendar date (`YYYY-MM-DD`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageDayBucket {
    /// Settled operation/request count.
    #[serde(default)]
    pub requests: u64,
    /// Settled prompt/input tokens.
    #[serde(default)]
    pub input_tokens: u64,
    /// Settled completion/output tokens.
    #[serde(default)]
    pub output_tokens: u64,
    /// Settled cached prompt tokens.
    #[serde(default)]
    pub cached_tokens: u64,
    /// Sum of provider-reported costs in USD, omitted when no cost was reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_cost_usd: Option<f64>,
}

impl UsageDayBucket {
    fn add(
        &mut self,
        requests: u64,
        input_tokens: u64,
        output_tokens: u64,
        cached_tokens: u64,
        known_cost_usd: Option<f64>,
    ) {
        self.requests = self.requests.saturating_add(requests);
        self.input_tokens = self.input_tokens.saturating_add(input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(output_tokens);
        self.cached_tokens = self.cached_tokens.saturating_add(cached_tokens);
        if let Some(cost) = known_cost_usd.filter(|value| value.is_finite() && *value >= 0.0) {
            self.known_cost_usd = Some(self.known_cost_usd.unwrap_or(0.0) + cost);
        }
    }

    fn accumulate_into(&self, target: &mut UsageTotals) {
        target.requests = target.requests.saturating_add(self.requests);
        target.input_tokens = target.input_tokens.saturating_add(self.input_tokens);
        target.output_tokens = target.output_tokens.saturating_add(self.output_tokens);
        target.cached_tokens = target.cached_tokens.saturating_add(self.cached_tokens);
        if let Some(cost) = self
            .known_cost_usd
            .filter(|value| value.is_finite() && *value >= 0.0)
        {
            target.known_cost_usd = Some(target.known_cost_usd.unwrap_or(0.0) + cost);
        }
    }
}

/// Daily usage rollup map for one account.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AccountUsageLedger {
    /// Daily buckets keyed by UTC date (`YYYY-MM-DD`).
    #[serde(default)]
    pub days: BTreeMap<String, UsageDayBucket>,
    /// Most recent ledger update timestamp in Unix seconds.
    #[serde(default)]
    pub updated_at_unix: i64,
}

/// Persisted `<connections-dir>/runtime/usage_ledger.json` document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageLedgerDoc {
    /// Document schema version (`1`).
    pub version: u32,
    /// Per-account daily rollups keyed by sanitized account id.
    #[serde(default)]
    pub accounts: BTreeMap<String, AccountUsageLedger>,
    /// Bounded ring of recently applied batch IDs so retrying a write after a
    /// post-rename durability error (`sync_all`) is strictly idempotent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub applied_batch_ids: Vec<String>,
}

impl Default for UsageLedgerDoc {
    fn default() -> Self {
        Self {
            version: USAGE_LEDGER_VERSION,
            accounts: BTreeMap::new(),
            applied_batch_ids: Vec::new(),
        }
    }
}

impl UsageLedgerDoc {
    /// Record one usage delta at `observed_at_unix` and prune buckets older than 30 UTC days.
    #[allow(
        clippy::too_many_arguments,
        reason = "explicit scalar parameters match the sanitized daily ledger fields directly"
    )]
    pub fn record_entry_at(
        &mut self,
        account: &str,
        observed_at_unix: i64,
        requests: u64,
        input_tokens: u64,
        output_tokens: u64,
        cached_tokens: u64,
        known_cost_usd: Option<f64>,
        now_unix: i64,
    ) {
        self.version = USAGE_LEDGER_VERSION;
        let date_key = format_utc_date(observed_at_unix);
        let entry = self.accounts.entry(account.to_string()).or_default();
        entry.days.entry(date_key).or_default().add(
            requests,
            input_tokens,
            output_tokens,
            cached_tokens,
            known_cost_usd,
        );
        entry.updated_at_unix = entry.updated_at_unix.max(observed_at_unix);
        self.prune_at(now_unix.max(observed_at_unix));
    }

    /// Prune all daily buckets strictly outside the trailing 30 UTC calendar days.
    pub fn prune_at(&mut self, now_unix: i64) {
        let today = utc_date(now_unix);
        self.accounts.retain(|_, ledger| {
            ledger.days.retain(|date_str, _| {
                let Some(date) = parse_utc_date(date_str) else {
                    return false;
                };
                let age_days = (today - date).num_days();
                (-1..USAGE_LEDGER_RETENTION_DAYS).contains(&age_days)
            });
            !ledger.days.is_empty()
        });
    }

    /// Compute `today`, `last_7d`, and `last_30d` rollups for `account` anchored at `now_unix`.
    pub fn summary_for_account(&self, account: &str, now_unix: i64) -> Option<LocalUsageSummary> {
        let ledger = self.accounts.get(account)?;
        let today_date = utc_date(now_unix);
        let mut today = UsageTotals::default();
        let mut last_7d = UsageTotals::default();
        let mut last_30d = UsageTotals::default();
        let mut any_in_window = false;

        for (date_str, bucket) in &ledger.days {
            let Some(date) = parse_utc_date(date_str) else {
                continue;
            };
            let age_days = (today_date - date).num_days();
            if !(0..USAGE_LEDGER_RETENTION_DAYS).contains(&age_days) {
                continue;
            }
            any_in_window = true;
            bucket.accumulate_into(&mut last_30d);
            if age_days < 7 {
                bucket.accumulate_into(&mut last_7d);
            }
            if age_days == 0 {
                bucket.accumulate_into(&mut today);
            }
        }

        any_in_window.then_some(LocalUsageSummary {
            today,
            last_7d,
            last_30d,
            updated_at_unix: ledger.updated_at_unix,
        })
    }
}

fn utc_date(unix_secs: i64) -> NaiveDate {
    DateTime::<Utc>::from_timestamp(unix_secs, 0)
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
        .date_naive()
}

fn format_utc_date(unix_secs: i64) -> String {
    utc_date(unix_secs).format("%Y-%m-%d").to_string()
}

fn parse_utc_date(date_str: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(date_str, "%Y-%m-%d").ok()
}

impl ConnectionStore {
    /// Read `<connections-dir>/runtime/usage_ledger.json`, returning empty on absence.
    pub(crate) fn read_usage_ledger(&self) -> Result<UsageLedgerDoc> {
        read_runtime_json(&self.usage_ledger_path())
    }

    /// Compute the local usage summary for one account at the current UTC wall clock.
    pub(crate) fn usage_summary_for_account(
        &self,
        account: &str,
    ) -> Result<Option<LocalUsageSummary>> {
        let ledger = self.read_usage_ledger()?;
        Ok(ledger.summary_for_account(account, unix_timestamp()))
    }

    /// Persist a batch of usage deltas idempotently under `batch_id` and the
    /// Connection Store metadata lock, returning updated [`LocalUsageSummary`]
    /// snapshots for all touched accounts.
    ///
    /// If `batch_id` is already recorded in `runtime/usage_ledger.json` (for
    /// example after a post-rename `sync_all()` failure), the additive deltas
    /// are not re-applied so retries never double-count.
    pub(crate) fn record_usage_deltas_idempotent(
        &self,
        batch_id: &str,
        deltas: &[AccountUsageDelta],
    ) -> Result<BTreeMap<String, LocalUsageSummary>> {
        if deltas.is_empty() {
            return Ok(BTreeMap::new());
        }
        for delta in deltas {
            super::validate_id(&delta.account)?;
        }
        let _lock = lock_metadata(self.metadata_path())?;
        let path = self.usage_ledger_path();
        let mut ledger: UsageLedgerDoc = read_runtime_json(&path)?;
        let now = unix_timestamp();
        let mut touched = std::collections::BTreeSet::new();
        for delta in deltas {
            touched.insert(delta.account.clone());
        }
        let already_applied = !batch_id.is_empty()
            && ledger
                .applied_batch_ids
                .iter()
                .any(|existing| existing == batch_id);
        if !already_applied {
            for delta in deltas {
                ledger.record_entry_at(
                    &delta.account,
                    delta.observed_at_unix,
                    delta.requests,
                    delta.input_tokens,
                    delta.output_tokens,
                    delta.cached_tokens,
                    delta.known_cost_usd,
                    now,
                );
            }
            if !batch_id.is_empty() {
                ledger.applied_batch_ids.push(batch_id.to_string());
                if ledger.applied_batch_ids.len() > MAX_APPLIED_BATCH_IDS {
                    let excess = ledger.applied_batch_ids.len() - MAX_APPLIED_BATCH_IDS;
                    ledger.applied_batch_ids.drain(..excess);
                }
            }
            write_json(&path, &ledger)?;
        }

        let mut summaries = BTreeMap::new();
        for account in touched {
            if let Some(summary) = ledger.summary_for_account(&account, now) {
                summaries.insert(account, summary);
            }
        }
        Ok(summaries)
    }

    /// Persist a single usage delta and return the updated summary for `account`.
    #[allow(
        clippy::too_many_arguments,
        reason = "explicit scalar parameters match the sanitized daily ledger fields directly"
    )]
    pub(crate) fn record_usage_entry(
        &self,
        account: &str,
        observed_at_unix: i64,
        requests: u64,
        input_tokens: u64,
        output_tokens: u64,
        cached_tokens: u64,
        known_cost_usd: Option<f64>,
    ) -> Result<LocalUsageSummary> {
        super::validate_id(account)?;
        let _lock = lock_metadata(self.metadata_path())?;
        let path = self.usage_ledger_path();
        let mut ledger: UsageLedgerDoc = read_runtime_json(&path)?;
        let anchor = unix_timestamp().max(observed_at_unix);
        ledger.record_entry_at(
            account,
            observed_at_unix,
            requests,
            input_tokens,
            output_tokens,
            cached_tokens,
            known_cost_usd,
            anchor,
        );
        write_json(&path, &ledger)?;
        Ok(ledger
            .summary_for_account(account, anchor)
            .unwrap_or_else(|| LocalUsageSummary {
                updated_at_unix: observed_at_unix,
                ..LocalUsageSummary::default()
            }))
    }
}

impl ConnectionStoreBindings {
    /// Read the canonical 30-day local usage ledger (`runtime/usage_ledger.json`).
    pub fn read_usage_ledger(&self) -> Result<UsageLedgerDoc> {
        ConnectionStore::root_for(&self.metadata_path)?.read_usage_ledger()
    }

    /// Compute the canonical local usage summary (`today`, `last_7d`, `last_30d`) for one account.
    pub fn usage_summary_for_account(&self, account: &str) -> Result<Option<LocalUsageSummary>> {
        ConnectionStore::root_for(&self.metadata_path)?.usage_summary_for_account(account)
    }

    /// Record one settled usage entry in the canonical 30-day usage ledger.
    #[allow(
        clippy::too_many_arguments,
        reason = "explicit scalar parameters match the sanitized daily ledger fields directly"
    )]
    pub fn record_usage_entry(
        &self,
        account: &str,
        observed_at_unix: i64,
        requests: u64,
        input_tokens: u64,
        output_tokens: u64,
        cached_tokens: u64,
        known_cost_usd: Option<f64>,
    ) -> Result<LocalUsageSummary> {
        ConnectionStore::root_for(&self.metadata_path)?.record_usage_entry(
            account,
            observed_at_unix,
            requests,
            input_tokens,
            output_tokens,
            cached_tokens,
            known_cost_usd,
        )
    }

    /// Read persisted quota snapshots overlaid with the latest `local_usage` from
    /// `runtime/usage_ledger.json`.
    pub fn read_quotas_with_usage(&self) -> Result<QuotaRecords> {
        let store = ConnectionStore::root_for(&self.metadata_path)?;
        let mut quotas = store.read_quotas();
        if let Ok(ledger) = store.read_usage_ledger() {
            let now = unix_timestamp();
            for (account, value) in &mut quotas {
                if let Some(mut snapshot) = AccountQuotaSnapshot::from_json(value) {
                    snapshot.local_usage = ledger.summary_for_account(account, now);
                    *value = snapshot.to_json();
                }
            }
        }
        Ok(quotas)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400;

    #[test]
    fn ledger_aggregates_today_7d_and_30d_and_prunes_older_than_30_days() {
        // 2026-06-15 12:00:00 UTC
        let now = 1_781_524_800;
        let mut ledger = UsageLedgerDoc::default();

        // Day -35 (must be pruned)
        ledger.record_entry_at(
            "openai-main",
            now - 35 * DAY,
            1,
            9_999,
            999,
            0,
            Some(9.0),
            now,
        );
        // Day -30 (outside 30 calendar days: days 0..=29 -> must be pruned)
        ledger.record_entry_at(
            "openai-main",
            now - 30 * DAY,
            1,
            8_888,
            888,
            0,
            Some(8.0),
            now,
        );
        // Day -29 (inside 30d, outside 7d)
        ledger.record_entry_at(
            "openai-main",
            now - 29 * DAY,
            2,
            1_000,
            200,
            50,
            Some(0.5),
            now,
        );
        // Day -6 (inside 7d and 30d, outside today)
        ledger.record_entry_at("openai-main", now - 6 * DAY, 3, 2_000, 300, 100, None, now);
        // Today (two calls, one without cost)
        ledger.record_entry_at("openai-main", now - 60, 1, 500, 100, 25, Some(0.25), now);
        ledger.record_entry_at("openai-main", now, 1, 400, 80, 10, None, now);

        let account = &ledger.accounts["openai-main"];
        assert_eq!(account.days.len(), 3, "expired buckets must be pruned");

        let summary = ledger
            .summary_for_account("openai-main", now)
            .expect("summary present");
        assert_eq!(summary.today.requests, 2);
        assert_eq!(summary.today.input_tokens, 900);
        assert_eq!(summary.today.output_tokens, 180);
        assert_eq!(summary.today.cached_tokens, 35);
        assert_eq!(summary.today.known_cost_usd, Some(0.25));

        assert_eq!(summary.last_7d.requests, 5);
        assert_eq!(summary.last_7d.input_tokens, 2_900);
        assert_eq!(summary.last_7d.output_tokens, 480);
        assert_eq!(summary.last_7d.cached_tokens, 135);
        assert_eq!(summary.last_7d.known_cost_usd, Some(0.25));

        assert_eq!(summary.last_30d.requests, 7);
        assert_eq!(summary.last_30d.input_tokens, 3_900);
        assert_eq!(summary.last_30d.output_tokens, 680);
        assert_eq!(summary.last_30d.cached_tokens, 185);
        assert_eq!(summary.last_30d.known_cost_usd, Some(0.75));
        assert_eq!(summary.updated_at_unix, now);
    }

    #[test]
    fn ledger_never_fabricates_zero_cost_when_cost_is_unknown() {
        let now = 1_781_524_800;
        let mut ledger = UsageLedgerDoc::default();
        ledger.record_entry_at("chatgpt-main", now, 1, 1_000, 500, 200, None, now);

        let summary = ledger.summary_for_account("chatgpt-main", now).unwrap();
        assert_eq!(summary.today.known_cost_usd, None);
        assert_eq!(summary.last_7d.known_cost_usd, None);
        assert_eq!(summary.last_30d.known_cost_usd, None);
    }

    #[test]
    fn store_bindings_persist_and_reload_usage_ledger_atomically() {
        let temp = tempfile::tempdir().unwrap();
        let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
        let now = unix_timestamp();

        let summary = bindings
            .record_usage_entry("acct-a", now, 2, 1200, 300, 100, Some(0.04))
            .unwrap();
        assert_eq!(summary.today.requests, 2);
        assert_eq!(summary.today.known_cost_usd, Some(0.04));

        let loaded = bindings.read_usage_ledger().unwrap();
        assert_eq!(loaded.version, USAGE_LEDGER_VERSION);
        assert!(loaded.accounts.contains_key("acct-a"));

        let fetched = bindings
            .usage_summary_for_account("acct-a")
            .unwrap()
            .unwrap();
        assert_eq!(fetched.today.input_tokens, 1200);
        assert!(
            bindings
                .usage_summary_for_account("unknown")
                .unwrap()
                .is_none()
        );
    }
}
