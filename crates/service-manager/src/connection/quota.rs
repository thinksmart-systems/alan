//! Bounded runtime quota/cooldown projection (ADR-0065 §6, Slice 4.2).
//!
//! `QuotaRefresher` persists sanitized quota snapshots and cooldown records
//! under `<connections-dir>/runtime/` and projects them into the live
//! `/mnt/llm/accounts/<account>` tree. Secret bytes never enter either surface:
//! only `AccountQuotaSnapshot::to_json()` (already redacted) and failure-kind
//! names are written.
//!
//! Quotas are persisted for inspection; cooldowns are also *restored* into
//! `LlmFs` on boot so a restart keeps routing away from still-cooling accounts.

use std::sync::Arc;
use std::time::Duration;

use alan_llm::ProviderFailureKind;
use alan_llm::quota::AccountQuotaSnapshot;

use crate::connection::store::{ConnectionStore, CooldownRecord};

/// Persists runtime quota/cooldown state and projects it into `LlmFs`.
pub(crate) struct QuotaRefresher {
    store: Option<ConnectionStore>,
    llmfs: Arc<alan_llmfs::LlmFs>,
}

impl QuotaRefresher {
    pub(crate) fn new(store: Option<ConnectionStore>, llmfs: Arc<alan_llmfs::LlmFs>) -> Self {
        Self { store, llmfs }
    }

    /// Record a fresh quota snapshot: persist it and project into `/mnt/llm`.
    ///
    /// Returns `true` when the account is live in `LlmFs` and the projection
    /// applied. Persistence failures are surfaced to the caller.
    pub(crate) fn record_quota(
        &self,
        account: &str,
        snapshot: AccountQuotaSnapshot,
    ) -> anyhow::Result<bool> {
        let projected = self
            .llmfs
            .set_account_quota(account, Some(snapshot.clone()));
        if let Some(store) = self.store.as_ref() {
            let mut records = store.read_quotas();
            records.insert(account.to_string(), snapshot.to_json());
            store.write_quotas(&records)?;
        }
        Ok(projected)
    }

    /// Persist a batch of active cooldowns (sanitized) without projecting.
    pub(crate) fn persist_cooldowns(
        &self,
        records: &std::collections::BTreeMap<String, CooldownRecord>,
    ) -> anyhow::Result<()> {
        match self.store.as_ref() {
            Some(store) => store.write_cooldowns(records),
            None => Ok(()),
        }
    }

    /// Restore persisted cooldowns into `LlmFs` so restarts honor them.
    ///
    /// Only still-active cooldowns (future `until_unix`) are reapplied; expired
    /// records are dropped. Returns the number of cooldowns restored.
    pub(crate) fn restore_cooldowns(&self) -> usize {
        let Some(store) = self.store.as_ref() else {
            return 0;
        };
        let now = unix_now();
        let mut restored = 0;
        for (account, record) in store.read_cooldowns() {
            let remaining = record.until_unix.saturating_sub(now);
            if remaining <= 0 {
                continue;
            }
            let Some(kind) = parse_failure_kind(&record.kind) else {
                continue;
            };
            self.llmfs.record_cooldown(
                &account,
                kind,
                Duration::from_secs(remaining as u64),
                record.reason,
            );
            restored += 1;
        }
        restored
    }

    /// Persisted quota records (sanitized JSON) for inspection/tests.
    pub(crate) fn persisted_quotas(&self) -> std::collections::BTreeMap<String, serde_json::Value> {
        self.store
            .as_ref()
            .map(ConnectionStore::read_quotas)
            .unwrap_or_default()
    }

    /// Restore persisted cooldown state and return the refreshed quota records.
    pub(crate) fn restore(&self) -> usize {
        self.restore_cooldowns()
    }
}

impl crate::connection::ConnectionService {
    /// Restore runtime cooldown state from `<connections>/runtime/` and project it
    /// into the live `/mnt/llm` tree. Returns the number of active cooldowns
    /// restored (0 when this service has no durable store or registry).
    pub async fn restore_runtime_cooldowns(&self) -> usize {
        let callables = self.callables.lock().await;
        let Some(registry) = callables.as_ref() else {
            return 0;
        };
        QuotaRefresher::new(self.store.clone(), registry.llmfs.clone()).restore()
    }

    /// Record a fresh account quota snapshot: persist it under `runtime/quotas.json`
    /// and project it into `/mnt/llm/accounts/<account>/quota`.
    pub async fn record_account_quota(
        &self,
        account: &str,
        snapshot: AccountQuotaSnapshot,
    ) -> anyhow::Result<bool> {
        let callables = self.callables.lock().await;
        let Some(registry) = callables.as_ref() else {
            anyhow::bail!("callable registry is not attached");
        };
        QuotaRefresher::new(self.store.clone(), registry.llmfs.clone())
            .record_quota(account, snapshot)
    }

    /// Persist the current active cooldowns so a restart can restore them.
    pub async fn persist_runtime_cooldowns(
        &self,
        records: &std::collections::BTreeMap<String, CooldownRecord>,
    ) -> anyhow::Result<()> {
        let callables = self.callables.lock().await;
        let llmfs = callables
            .as_ref()
            .map(|registry| registry.llmfs.clone())
            .unwrap_or_else(|| Arc::new(alan_llmfs::LlmFs::new()));
        drop(callables);
        QuotaRefresher::new(self.store.clone(), llmfs).persist_cooldowns(records)
    }

    /// Persisted quota records (sanitized JSON) for inspection.
    pub fn runtime_quotas(&self) -> std::collections::BTreeMap<String, serde_json::Value> {
        QuotaRefresher::new(self.store.clone(), Arc::new(alan_llmfs::LlmFs::new()))
            .persisted_quotas()
    }
}

/// Map a stable failure-kind id back to its typed variant.
fn parse_failure_kind(id: &str) -> Option<ProviderFailureKind> {
    ProviderFailureKind::ALL
        .into_iter()
        .find(|kind| kind.as_str() == id)
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "quota_tests.rs"]
mod tests;
