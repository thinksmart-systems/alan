//! Bounded runtime quota/cooldown projection, probing, and SWR coordination (ADR-0065 §6).
//!
//! `QuotaRefresher` persists sanitized quota snapshots and cooldown records
//! under `<connections-dir>/runtime/` and projects them into the live
//! `/mnt/llm/accounts/<account>` tree. Secret bytes never enter either surface:
//! only `AccountQuotaSnapshot::to_json()` (already redacted), local usage
//! rollups, and failure-kind names are written.
//!
//! Startup and reload restore persisted quotas, local usage summaries, and
//! active cooldowns into `LlmFs`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use std::time::{Duration, SystemTime};

use alan_llm::ProviderFailureKind;
use alan_llm::quota::{
    AccountQuotaSnapshot, HttpQuotaProbe, QuotaAvailability, QuotaProbe, QuotaSource,
};
use alan_llm::routing::ProviderPreset;
use anyhow::{Result, ensure};
use tokio::sync::watch;

pub(crate) use super::quota_probe::same_quota_origin;
#[cfg(test)]
use super::quota_probe::sanitize_non_secret_plan;
pub(super) use super::quota_probe::{
    is_active_billing_profile, is_snapshot_fresh, merge_with_persisted_snapshot,
    probe_account_quota_with_client, resolve_account_quota_credential,
};
use crate::ConnectionStoreBindings;
use crate::connection::store::{
    ConnectionStore, CooldownClears, CooldownRecord, CooldownRecords, StoredCooldown,
};

type SingleFlightMap = HashMap<(PathBuf, String), watch::Receiver<bool>>;

/// In-process single-flight guard keyed by `(store_root, account_id)`.
static SINGLE_FLIGHT: LazyLock<StdMutex<SingleFlightMap>> = LazyLock::new(StdMutex::default);

pub(super) enum FlightPermit {
    Leader(FlightGuard),
    Follower(watch::Receiver<bool>),
}

pub(super) struct FlightGuard {
    key: (PathBuf, String),
    tx: watch::Sender<bool>,
}

impl Drop for FlightGuard {
    fn drop(&mut self) {
        let mut map = SINGLE_FLIGHT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.remove(&self.key);
        drop(map);
        let _ = self.tx.send(true);
    }
}

pub(super) fn acquire_single_flight(store_root: &Path, account: &str) -> FlightPermit {
    let key = (store_root.to_path_buf(), account.to_string());
    let mut map = SINGLE_FLIGHT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(rx) = map.get(&key) {
        return FlightPermit::Follower(rx.clone());
    }
    let (tx, rx) = watch::channel(false);
    map.insert(key.clone(), rx);
    FlightPermit::Leader(FlightGuard { key, tx })
}

pub(super) async fn wait_flight(mut rx: watch::Receiver<bool>) {
    let _ = rx.wait_for(|done| *done).await;
}

/// Persists runtime quota/cooldown state and projects it into `LlmFs`.
pub(crate) struct QuotaRefresher {
    store: Option<ConnectionStore>,
    llmfs: Arc<alan_llmfs::LlmFs>,
}

impl QuotaRefresher {
    pub(crate) fn new(store: Option<ConnectionStore>, llmfs: Arc<alan_llmfs::LlmFs>) -> Self {
        Self { store, llmfs }
    }

    /// Record a fresh active quota snapshot: merge non-destructively into `/mnt/llm`
    /// (preserving fresh passive windows and `local_usage`) and persist to `runtime/quotas.json`.
    pub(crate) fn record_quota(
        &self,
        account: &str,
        mut snapshot: AccountQuotaSnapshot,
    ) -> anyhow::Result<bool> {
        if snapshot.local_usage.is_none()
            && let Some(store) = self.store.as_ref()
            && let Ok(Some(summary)) = store.usage_summary_for_account(account)
        {
            snapshot.local_usage = Some(summary);
        }
        let projected = self.llmfs.merge_active_quota(account, snapshot.clone());
        let to_persist = self.llmfs.account_quota(account).unwrap_or(snapshot);
        if let Some(store) = self.store.as_ref() {
            store.record_quota(account, to_persist.to_json())?;
        }
        Ok(projected)
    }

    /// Persist a batch of active cooldowns (sanitized) without projecting.
    #[cfg(test)]
    pub(crate) fn persist_cooldowns(&self, records: &CooldownRecords) -> anyhow::Result<()> {
        persist_records(self.store.as_ref(), records)
    }

    /// Restore persisted quota snapshots and local usage summaries into live accounts.
    pub(crate) fn restore_quotas(&self) -> usize {
        let mut restored = 0;
        let ledger = self
            .store
            .as_ref()
            .and_then(|store| store.read_usage_ledger().ok());
        let now = unix_now();
        let mut attached = BTreeSet::new();

        for (account, value) in self.persisted_quotas() {
            if let Some(mut snapshot) = AccountQuotaSnapshot::from_json(&value) {
                if let Some(ledger) = ledger.as_ref() {
                    let summary = ledger.summary_for_account(&account, now);
                    if summary.is_some() {
                        attached.insert(account.clone());
                    }
                    snapshot.local_usage = summary;
                }
                if self.llmfs.set_account_quota(&account, Some(snapshot)) {
                    restored += 1;
                }
            }
        }
        if let Some(ledger) = ledger.as_ref() {
            for account in ledger.accounts.keys() {
                if attached.contains(account) {
                    continue;
                }
                if let Some(summary) = ledger.summary_for_account(account, now) {
                    let _ = self.llmfs.update_account_local_usage(account, summary);
                }
            }
        }
        restored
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
            if remaining <= 0 || !self.llmfs.has_account(&account) {
                continue;
            }
            let Some(kind) = parse_failure_kind(&record.kind) else {
                continue;
            };
            self.llmfs.restore_cooldown(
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
}

impl crate::connection::ConnectionService {
    /// Restore durable quota snapshots into the live account files.
    pub async fn restore_runtime_quotas(&self) -> usize {
        let callables = self.callables.lock().await;
        let Some(registry) = callables.as_ref() else {
            return 0;
        };
        QuotaRefresher::new(self.store.clone(), registry.llmfs.clone()).restore_quotas()
    }

    /// Restore runtime cooldown state from `<connections>/runtime/` and project it
    /// into the live `/mnt/llm` tree. Returns the number of active cooldowns
    /// restored (0 when this service has no durable store or registry).
    pub async fn restore_runtime_cooldowns(&self) -> usize {
        let callables = self.callables.lock().await;
        let Some(registry) = callables.as_ref() else {
            return 0;
        };
        QuotaRefresher::new(self.store.clone(), registry.llmfs.clone()).restore_cooldowns()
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

    /// Merge explicitly recorded cooldowns into the durable store.
    pub async fn persist_runtime_cooldowns(
        &self,
        records: &std::collections::BTreeMap<String, CooldownRecord>,
    ) -> anyhow::Result<()> {
        persist_records(self.store.as_ref(), records)
    }

    /// Persisted quota records (sanitized JSON) for inspection.
    pub fn runtime_quotas(&self) -> std::collections::BTreeMap<String, serde_json::Value> {
        QuotaRefresher::new(self.store.clone(), Arc::new(alan_llmfs::LlmFs::new()))
            .persisted_quotas()
    }

    #[cfg(test)]
    pub(super) async fn refresh_quotas<P: QuotaProbe>(
        &self,
        requested: Option<&str>,
        automatic: bool,
        make_probe: impl Fn(ProviderPreset) -> P,
    ) -> Result<()> {
        let _ = self
            .refresh_quotas_with_policy(requested, automatic, None, &BTreeSet::new(), make_probe)
            .await?;
        Ok(())
    }

    pub(super) async fn refresh_quotas_with_policy<P: QuotaProbe>(
        &self,
        requested: Option<&str>,
        automatic: bool,
        stale_secs: Option<u64>,
        skip_backed_off: &BTreeSet<String>,
        make_probe: impl Fn(ProviderPreset) -> P,
    ) -> Result<BTreeMap<String, (QuotaAvailability, Option<QuotaSource>)>> {
        let connections = self.metadata();
        let packages = self.package_service();
        let (factory, llmfs, live) = {
            let callables = self.callables.lock().await;
            let Some(registry) = callables.as_ref() else {
                return Ok(BTreeMap::new());
            };
            (
                registry.factory.clone(),
                registry.llmfs.clone(),
                registry.published_profiles.clone(),
            )
        };
        let managed_auth = factory.managed_auth_path();
        let store_root = self
            .store
            .as_ref()
            .map(|s| s.root().to_path_buf())
            .unwrap_or_else(|| PathBuf::from("in-memory"));
        let now = unix_now();
        let mut outcomes = BTreeMap::new();

        for (account, profile) in &live {
            if requested.is_some_and(|id| id != account)
                || connections.profiles.get(account) != Some(profile)
            {
                continue;
            }
            if (automatic || stale_secs.is_some_and(|s| s > 0)) && skip_backed_off.contains(account)
            {
                continue;
            }
            if let Some(ttl) = stale_secs
                && ttl > 0
                && is_snapshot_fresh(llmfs.account_quota(account).as_ref(), profile, ttl, now)
            {
                continue;
            }

            let permit = acquire_single_flight(&store_root, account);
            let _guard = match permit {
                FlightPermit::Leader(guard) => guard,
                FlightPermit::Follower(rx) => {
                    wait_flight(rx).await;
                    continue;
                }
            };

            let hydrated = super::provider_packages::hydrate_connections_with_package_defaults(
                packages.as_deref(),
                &connections,
                account,
            );
            if let Some(snapshot) = probe_account_quota_with_client(
                &hydrated,
                account,
                automatic,
                managed_auth.as_deref(),
                async |preset| {
                    let resolved = hydrated.resolve_profile(Some(account))?;
                    resolve_account_quota_credential(
                        &resolved,
                        preset,
                        managed_auth.as_deref(),
                        |_| factory.quota_credential(account, &hydrated),
                    )
                    .await
                },
                |billing_id| factory.billing_credential(billing_id),
                &make_probe,
            )
            .await?
                && self.metadata().profiles.get(account) == Some(profile)
            {
                outcomes.insert(account.clone(), (snapshot.availability, snapshot.source));
                self.record_account_quota(account, snapshot).await?;
            }
        }
        Ok(outcomes)
    }
}

/// Refresh durable quota snapshots without a running Alan instance.
///
/// Pass a Host secret resolver keyed by opaque credential ID. It is called only
/// for a supported usage endpoint whose origin matches the account's endpoint.
/// With no account filter, all configured accounts are refreshed.
pub async fn probe_and_persist_account_quotas(
    bindings: &ConnectionStoreBindings,
    account: Option<&str>,
    resolve_secret: impl Fn(&str) -> Result<Option<String>> + Send + Sync,
) -> Result<()> {
    probe_and_persist_account_quotas_with_managed_auth(bindings, account, None, resolve_secret)
        .await
}

/// Refresh durable quota snapshots with an optional Host-managed OAuth store.
/// Credentials are resolved only for accounts whose endpoint matches the usage origin.
pub async fn probe_and_persist_account_quotas_with_managed_auth(
    bindings: &ConnectionStoreBindings,
    account: Option<&str>,
    managed_auth: Option<&Path>,
    resolve_secret: impl Fn(&str) -> Result<Option<String>> + Send + Sync,
) -> Result<()> {
    probe_and_persist_stale_account_quotas(bindings, account, 0, managed_auth, resolve_secret).await
}

/// Refresh stale durable quota snapshots with in-process single-flight deduplication.
///
/// Skips accounts whose persisted active/metadata snapshot is newer than `stale_secs`.
/// Passing `stale_secs == 0` forces a refresh for all targeted accounts.
pub async fn probe_and_persist_stale_account_quotas(
    bindings: &ConnectionStoreBindings,
    account: Option<&str>,
    stale_secs: u64,
    managed_auth: Option<&Path>,
    resolve_secret: impl Fn(&str) -> Result<Option<String>> + Send + Sync,
) -> Result<()> {
    probe_and_persist_quotas(
        bindings,
        account,
        stale_secs,
        managed_auth,
        resolve_secret,
        HttpQuotaProbe::for_preset,
    )
    .await
}

async fn probe_and_persist_quotas<P: QuotaProbe>(
    bindings: &ConnectionStoreBindings,
    account: Option<&str>,
    stale_secs: u64,
    managed_auth: Option<&Path>,
    resolve_secret: impl Fn(&str) -> Result<Option<String>> + Send + Sync,
    make_probe: impl Fn(ProviderPreset) -> P,
) -> Result<()> {
    let connections = bindings.inspect()?.read_metadata()?.unwrap_or_default();
    if let Some(account) = account {
        ensure!(
            connections.profiles.contains_key(account),
            "unknown account `{account}`"
        );
    }
    let store = ConnectionStore::root_for(&bindings.metadata_path)?;
    let existing_quotas = store.read_quotas();
    let now = unix_now();

    for (id, profile) in &connections.profiles {
        if account.is_some_and(|target| target != id) {
            continue;
        }
        let existing_snapshot = existing_quotas
            .get(id)
            .and_then(AccountQuotaSnapshot::from_json);
        if stale_secs > 0 && is_snapshot_fresh(existing_snapshot.as_ref(), profile, stale_secs, now)
        {
            continue;
        }

        let permit = acquire_single_flight(store.root(), id);
        let _guard = match permit {
            FlightPermit::Leader(guard) => guard,
            FlightPermit::Follower(rx) => {
                wait_flight(rx).await;
                continue;
            }
        };

        // Re-check persisted freshness after acquiring leader slot in case another
        // process or just-finished leader already updated this account.
        let current_snapshot = store
            .read_quotas()
            .get(id)
            .and_then(AccountQuotaSnapshot::from_json);
        if stale_secs > 0
            && is_snapshot_fresh(current_snapshot.as_ref(), profile, stale_secs, unix_now())
        {
            continue;
        }

        if let Some(fresh) = probe_account_quota_with_client(
            &connections,
            id,
            false,
            managed_auth,
            async |preset| {
                let resolved = connections.resolve_profile(Some(id))?;
                resolve_account_quota_credential(&resolved, preset, managed_auth, &resolve_secret)
                    .await
            },
            &resolve_secret,
            &make_probe,
        )
        .await?
        {
            // Re-read persisted quota & usage ledger after the async probe so concurrent
            // live-Host passive headers or local usage flushes are preserved.
            let post_probe_now = unix_now();
            let latest_snapshot = store
                .read_quotas()
                .get(id)
                .and_then(AccountQuotaSnapshot::from_json);
            let mut merged = merge_with_persisted_snapshot(latest_snapshot, fresh, post_probe_now);
            if let Ok(summary) = store.usage_summary_for_account(id) {
                merged.local_usage = summary;
            }
            bindings.reconcile_quotas(BTreeMap::from([(id.clone(), merged.to_json())]))?;
        }
    }
    Ok(())
}

#[cfg(test)]
async fn probe_account_quota<P: QuotaProbe>(
    connections: &crate::ConnectionsFile,
    account: &str,
    automatic: bool,
    resolve_credential: impl AsyncFnOnce(
        Option<ProviderPreset>,
    ) -> Result<Option<alan_llm::quota::QuotaProbeCredential>>,
    make_probe: impl FnOnce(ProviderPreset) -> P,
) -> Result<Option<AccountQuotaSnapshot>> {
    probe_account_quota_with_client(
        connections,
        account,
        automatic,
        None,
        resolve_credential,
        |_| Ok(None),
        make_probe,
    )
    .await
}

pub(super) fn persist_records(
    store: Option<&ConnectionStore>,
    records: &CooldownRecords,
) -> anyhow::Result<()> {
    if let Some(store) = store {
        let recorded_at = Some(SystemTime::now());
        let updates = records
            .iter()
            .map(|(account, record)| {
                (
                    account.clone(),
                    StoredCooldown {
                        record: record.clone(),
                        recorded_at,
                    },
                )
            })
            .collect();
        store.reconcile_cooldowns(&updates, &CooldownClears::new())?;
    }
    Ok(())
}

/// Map a stable failure-kind id back to its typed variant.
fn parse_failure_kind(id: &str) -> Option<ProviderFailureKind> {
    ProviderFailureKind::ALL
        .into_iter()
        .find(|kind| kind.as_str() == id)
}

pub(super) fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "quota_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "quota_phase2_tests.rs"]
mod phase2_tests;
