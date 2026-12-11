//! Bounded runtime quota/cooldown projection (ADR-0065 §6, Slice 4.2).
//!
//! `QuotaRefresher` persists sanitized quota snapshots and cooldown records
//! under `<connections-dir>/runtime/` and projects them into the live
//! `/mnt/llm/accounts/<account>` tree. Secret bytes never enter either surface:
//! only `AccountQuotaSnapshot::to_json()` (already redacted) and failure-kind
//! names are written.
//!
//! Startup and reload restore persisted quotas and active cooldowns into `LlmFs`.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use alan_llm::ProviderFailureKind;
use alan_llm::quota::{
    AccountQuotaSnapshot, BalanceInfo, HttpQuotaProbe, QuotaAvailability, QuotaProbe, QuotaUnit,
    QuotaWindow,
};
use alan_llm::routing::{PresetQuotaStrategy, ProviderPreset};
use alan_llmfs::RuntimeCommand;
use anyhow::{Context, Result, ensure};
use tokio::sync::{Notify, oneshot};

use crate::connection::store::{
    ConnectionStore, CooldownClears, CooldownRecord, CooldownRecords, StoredCooldown,
};
use crate::{ConnectionStoreBindings, ConnectionsFile, CredentialKind, ResolvedConnectionProfile};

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
            store.record_quota(account, snapshot.to_json())?;
        }
        Ok(projected)
    }

    /// Persist a batch of active cooldowns (sanitized) without projecting.
    #[cfg(test)]
    pub(crate) fn persist_cooldowns(&self, records: &CooldownRecords) -> anyhow::Result<()> {
        persist_records(self.store.as_ref(), records)
    }

    /// Restore persisted quota snapshots and count the live accounts updated.
    pub(crate) fn restore_quotas(&self) -> usize {
        let mut restored = 0;
        for (account, value) in self.persisted_quotas() {
            if let Some(snapshot) = quota_snapshot_from_json(&value)
                && self.llmfs.set_account_quota(&account, Some(snapshot))
            {
                restored += 1;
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
}

fn quota_snapshot_from_json(value: &serde_json::Value) -> Option<AccountQuotaSnapshot> {
    let preset = ProviderPreset::from_name(value["preset"].as_str()?)?;
    let captured_at_unix = value["captured_at_unix"].as_i64()?;
    let availability = match value["availability"].as_str()? {
        "reported" => QuotaAvailability::Reported,
        "unknown" => QuotaAvailability::Unknown,
        "unavailable" => QuotaAvailability::Unavailable,
        _ => return None,
    };
    let windows = value["windows"]
        .as_array()?
        .iter()
        .map(|window| {
            Some(QuotaWindow {
                id: window["id"].as_str()?.into(),
                unit: QuotaUnit::from_name(window["unit"].as_str()?),
                limit: window["limit"].as_f64(),
                used: window["used"].as_f64(),
                remaining: window["remaining"].as_f64(),
                resets_at_unix: window["resets_at_unix"].as_i64(),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let balance = &value["balance"];
    let balance = match balance["kind"].as_str()? {
        "none" => BalanceInfo::None,
        "unknown" => BalanceInfo::Unknown,
        "reported" => BalanceInfo::Reported {
            amount: balance["amount"].as_f64()?,
            currency: balance["currency"].as_str().map(str::to_owned),
        },
        _ => return None,
    };
    Some(AccountQuotaSnapshot {
        preset,
        captured_at_unix,
        windows,
        balance,
        availability,
    })
}

fn persist_records(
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

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "quota_tests.rs"]
mod tests;

const QUOTA_REFRESH_INTERVAL: Duration = Duration::from_secs(5 * 60);

pub(super) struct QuotaWorker {
    stop: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
    refresh: Arc<Notify>,
}

impl Drop for QuotaWorker {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl crate::connection::ConnectionService {
    pub(super) fn start_quota_worker(self: &Arc<Self>, llmfs: Arc<alan_llmfs::LlmFs>) {
        let mut commands = llmfs.attach_runtime_commands(32);
        let mut changes = llmfs.cooldown_changes();
        let (stop, stopped) = oneshot::channel();
        let service = Arc::downgrade(self);
        let store = self.store.clone();
        let refresh = Arc::new(Notify::new());
        let reloaded = refresh.clone();
        let task = tokio::spawn(async move {
            let controls = async {
                let mut interval = tokio::time::interval(QUOTA_REFRESH_INTERVAL);
                interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    let command = tokio::select! {
                        command = commands.recv() => {
                            let Some(command) = command else { break };
                            Some(command)
                        }
                        _ = interval.tick() => None,
                        _ = reloaded.notified() => None,
                    };
                    let Some(service) = service.upgrade() else {
                        break;
                    };
                    let result = match command {
                        Some(RuntimeCommand::Reload) => service.reload_connections().await,
                        Some(RuntimeCommand::RefreshQuota(account)) => {
                            service
                                .refresh_quotas(Some(&account), false, HttpQuotaProbe::for_preset)
                                .await
                        }
                        Some(RuntimeCommand::RefreshAllQuotas) => {
                            service
                                .refresh_quotas(None, false, HttpQuotaProbe::for_preset)
                                .await
                        }
                        None => {
                            service
                                .refresh_quotas(None, true, HttpQuotaProbe::for_preset)
                                .await
                        }
                    };
                    if let Err(error) = result {
                        tracing::warn!(%error, "Connection control command failed");
                    }
                }
            };
            let mut pending = alan_llmfs::CooldownChanges::default();
            flush_cooldowns(store.as_ref(), &llmfs, &mut pending);
            let persist = async {
                while changes.changed().await.is_ok() {
                    flush_cooldowns(store.as_ref(), &llmfs, &mut pending);
                }
            };
            tokio::select! {
                biased;
                _ = stopped => {}
                _ = controls => {}
                _ = persist => {}
            }
            flush_cooldowns(store.as_ref(), &llmfs, &mut pending);
        });
        *self.quota_worker.lock().unwrap_or_else(|e| e.into_inner()) = Some(QuotaWorker {
            stop: Some(stop),
            task,
            refresh,
        });
    }

    pub(super) fn schedule_quota_refresh(&self) {
        if let Some(worker) = self
            .quota_worker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            worker.refresh.notify_one();
        }
    }

    pub(crate) async fn shutdown_quota_worker(&self) -> anyhow::Result<()> {
        let worker = self
            .quota_worker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(mut worker) = worker {
            if let Some(stop) = worker.stop.take() {
                let _ = stop.send(());
            }
            (&mut worker.task).await?;
        }
        Ok(())
    }

    async fn refresh_quotas<P: QuotaProbe>(
        &self,
        requested: Option<&str>,
        automatic: bool,
        make_probe: impl Fn(ProviderPreset) -> P,
    ) -> Result<()> {
        let connections = self.metadata();
        let packages = self.package_service();
        let (factory, live) = {
            let callables = self.callables.lock().await;
            let Some(registry) = callables.as_ref() else {
                return Ok(());
            };
            (
                registry.factory.clone(),
                registry.published_profiles.clone(),
            )
        };
        let managed_auth = factory.managed_auth_path();
        for (account, profile) in &live {
            if requested.is_some_and(|id| id != account)
                || connections.profiles.get(account) != Some(profile)
            {
                continue;
            }
            let hydrated = super::provider_packages::hydrate_connections_with_package_defaults(
                packages.as_deref(),
                &connections,
                account,
            );
            if let Some(snapshot) = probe_account_quota(
                &hydrated,
                account,
                automatic,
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
                &make_probe,
            )
            .await?
                && self.metadata().profiles.get(account) == Some(profile)
            {
                self.record_account_quota(account, snapshot).await?;
            }
        }
        Ok(())
    }
}

/// Refresh durable quota snapshots without a running Alan instance.
///
/// Pass a Host secret resolver keyed by opaque credential ID. It is called only
/// for a supported usage endpoint whose origin matches the account's endpoint.
/// With no account filter, all configured accounts with a known preset are refreshed.
pub async fn probe_and_persist_account_quotas(
    bindings: &ConnectionStoreBindings,
    account: Option<&str>,
    resolve_secret: impl Fn(&str) -> Result<Option<String>> + Send + Sync,
) -> Result<()> {
    probe_and_persist_account_quotas_with_managed_auth(bindings, account, None, resolve_secret)
        .await
}

/// Refresh durable quota snapshots with an optional Host-managed OpenCode OAuth store.
/// Credentials are resolved only for accounts whose endpoint matches the usage origin.
pub async fn probe_and_persist_account_quotas_with_managed_auth(
    bindings: &ConnectionStoreBindings,
    account: Option<&str>,
    managed_auth: Option<&Path>,
    resolve_secret: impl Fn(&str) -> Result<Option<String>> + Send + Sync,
) -> Result<()> {
    probe_and_persist_quotas(
        bindings,
        account,
        managed_auth,
        resolve_secret,
        HttpQuotaProbe::for_preset,
    )
    .await
}

async fn probe_and_persist_quotas<P: QuotaProbe>(
    bindings: &ConnectionStoreBindings,
    account: Option<&str>,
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
    let mut records = BTreeMap::new();
    for id in connections.profiles.keys() {
        if account.is_some_and(|account| account != id) {
            continue;
        }
        if let Some(snapshot) = probe_account_quota(
            &connections,
            id,
            false,
            async |preset| {
                let resolved = connections.resolve_profile(Some(id))?;
                resolve_account_quota_credential(&resolved, preset, managed_auth, &resolve_secret)
                    .await
            },
            &make_probe,
        )
        .await?
        {
            records.insert(id.clone(), snapshot.to_json());
        }
    }
    bindings.reconcile_quotas(records)
}

async fn resolve_account_quota_credential(
    resolved: &ResolvedConnectionProfile,
    preset: ProviderPreset,
    managed_auth: Option<&Path>,
    resolve_secret: impl FnOnce(&str) -> Result<Option<String>>,
) -> Result<Option<String>> {
    let Some(id) = resolved.credential_id.as_deref() else {
        return Ok(None);
    };
    match resolved.credential_kind {
        CredentialKind::SecretString => resolve_secret(id),
        CredentialKind::ManagedOauth
            if matches!(
                preset,
                ProviderPreset::OpenCodeGo | ProviderPreset::OpenCodeZen
            ) && let Some(path) = managed_auth =>
        {
            match alan_llm::resolve_opencode_oauth_access_token(Some(path.to_path_buf()), id).await
            {
                Ok(credential) => Ok(credential),
                Err(error) => {
                    tracing::debug!(preset = preset.as_str(), %error, "OpenCode quota credential unavailable");
                    Ok(None)
                }
            }
        }
        _ => Ok(None),
    }
}

async fn probe_account_quota<P: QuotaProbe>(
    connections: &ConnectionsFile,
    account: &str,
    automatic: bool,
    resolve_credential: impl AsyncFnOnce(ProviderPreset) -> Result<Option<String>>,
    make_probe: impl FnOnce(ProviderPreset) -> P,
) -> Result<Option<AccountQuotaSnapshot>> {
    let profile = connections
        .profiles
        .get(account)
        .context("unknown quota account")?;
    let settings = &profile.settings;
    let Some(preset) = super::project::account_preset(profile.provider, settings) else {
        return Ok(None);
    };
    let strategy = preset.quota_strategy();
    // Only the preset's canonical usage origin can receive its account credential.
    let endpoint = settings
        .get("base_url")
        .map(String::as_str)
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            let endpoint =
                preset.base_url(super::project::driver_for_provider(profile.provider))?;
            let default = ConnectionsFile::profile_descriptor(profile.provider)
                .default_settings
                .iter()
                .find_map(|&(key, value)| (key == "base_url").then_some(value));
            // An implicit preset endpoint must agree with the adapter's configured default.
            (!profile.source.starts_with("pkg:")
                && default.is_none_or(|default| same_quota_origin(default, endpoint)))
            .then_some(endpoint)
        });
    if let (Some(endpoint), Some(usage)) = (endpoint, strategy.usage_url())
        && same_quota_origin(endpoint, usage)
    {
        match resolve_credential(preset).await {
            Ok(Some(credential)) if !credential.trim().is_empty() => {
                return Ok(Some(make_probe(preset).probe(Some(&credential)).await));
            }
            Err(_) => {
                // Host secret resolvers can return arbitrary error text.
                tracing::debug!(
                    account,
                    preset = preset.as_str(),
                    "Quota credential resolution failed"
                );
            }
            Ok(_) => {}
        }
    }
    Ok((!automatic).then(|| match strategy {
        PresetQuotaStrategy::Active { .. } => AccountQuotaSnapshot::unavailable(preset),
        _ => AccountQuotaSnapshot::unknown(preset),
    }))
}

fn same_quota_origin(endpoint: &str, usage: &str) -> bool {
    alan_llmfs::validate_base_url(endpoint).is_ok()
        && matches!(
            (reqwest::Url::parse(endpoint), reqwest::Url::parse(usage)),
            (Ok(endpoint), Ok(usage)) if endpoint.origin() == usage.origin()
        )
}

fn flush_cooldowns(
    store: Option<&ConnectionStore>,
    llmfs: &alan_llmfs::LlmFs,
    pending: &mut alan_llmfs::CooldownChanges,
) {
    let fresh = llmfs.take_cooldown_changes();
    pending.recorded.extend(fresh.recorded);
    pending.cleared.extend(fresh.cleared);
    if let Some(store) = store {
        let records = pending
            .recorded
            .iter()
            .map(|(account, entry)| {
                (
                    account.clone(),
                    StoredCooldown {
                        record: CooldownRecord {
                            kind: entry.kind.as_str().into(),
                            until_unix: entry.until_unix,
                            reason: entry.reason.clone(),
                        },
                        recorded_at: Some(entry.recorded_at),
                    },
                )
            })
            .collect();
        if let Err(error) = store.reconcile_cooldowns(&records, &pending.cleared) {
            tracing::warn!(%error, "persist Connection cooldowns");
            return;
        }
    }
    *pending = alan_llmfs::CooldownChanges::default();
}
