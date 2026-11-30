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
            if remaining <= 0 || !self.llmfs.has_account(&account) {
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

use alan_llm::quota::{HttpQuotaProbe, QuotaProbe};
use alan_llmfs::RuntimeCommand;
use tokio::sync::oneshot;

pub(super) struct QuotaWorker {
    stop: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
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
        let refresher = QuotaRefresher::new(self.store.clone(), llmfs.clone());
        let task = tokio::spawn(async move {
            let controls = async {
                while let Some(command) = commands.recv().await {
                    let Some(service) = service.upgrade() else {
                        break;
                    };
                    let result = match command {
                        RuntimeCommand::Reload => service.reload_connections().await,
                        RuntimeCommand::RefreshQuota(account) => {
                            service.refresh_quotas(Some(account)).await
                        }
                        RuntimeCommand::RefreshAllQuotas => service.refresh_quotas(None).await,
                    };
                    if let Err(error) = result {
                        tracing::warn!(%error, "Connection control command failed");
                    }
                }
            };
            let persist = async {
                while changes.changed().await.is_ok() {
                    persist_cooldowns(&refresher, &llmfs);
                }
            };
            tokio::select! {
                biased;
                _ = stopped => {}
                _ = controls => {}
                _ = persist => {}
            }
            persist_cooldowns(&refresher, &llmfs);
        });
        *self.quota_worker.lock().unwrap() = Some(QuotaWorker {
            stop: Some(stop),
            task,
        });
    }

    pub(crate) async fn shutdown_quota_worker(&self) -> anyhow::Result<()> {
        let worker = self.quota_worker.lock().unwrap().take();
        if let Some(mut worker) = worker {
            if let Some(stop) = worker.stop.take() {
                let _ = stop.send(());
            }
            (&mut worker.task).await?;
        }
        Ok(())
    }

    async fn refresh_quotas(&self, requested: Option<String>) -> anyhow::Result<()> {
        let connections = self.metadata();
        let packages = self.package_service();
        let (factory, live) = {
            let callables = self.callables.lock().await;
            let registry = callables
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("callable registry is not attached"))?;
            (
                registry.factory.clone(),
                registry.published_profiles.clone(),
            )
        };
        for (account, profile) in &live {
            if requested.as_ref().is_some_and(|id| id != account) {
                continue;
            }
            let hydrated = super::provider_packages::hydrate_connections_with_package_defaults(
                packages.as_deref(),
                &connections,
                account,
            );
            let Some(hydrated_profile) = hydrated.profiles.get(account) else {
                continue;
            };
            let settings = crate::normalize_profile_settings(
                hydrated_profile.provider,
                &hydrated_profile.settings,
            );
            let Some(preset) = super::project::account_preset(profile.provider, &settings) else {
                continue;
            };
            let probe = HttpQuotaProbe::for_preset(preset);
            // A preset label alone cannot authorize sending a credential to the preset's host.
            let credential = if let (Some(endpoint), Some(usage)) =
                (settings.get("base_url"), probe.usage_url())
                && alan_llmfs::validate_base_url(endpoint).is_ok()
                && let (Ok(endpoint), Ok(usage)) =
                    (reqwest::Url::parse(endpoint), reqwest::Url::parse(usage))
                && endpoint.origin() == usage.origin()
            {
                factory.quota_credential(account, &hydrated)?
            } else {
                None
            };
            let snapshot = probe.probe(credential.as_deref()).await;
            if self.metadata().profiles.get(account) == Some(profile) {
                self.record_account_quota(account, snapshot).await?;
            }
        }
        Ok(())
    }
}

fn persist_cooldowns(refresher: &QuotaRefresher, llmfs: &alan_llmfs::LlmFs) {
    let records = llmfs
        .active_cooldowns()
        .into_iter()
        .map(|(account, entry)| {
            (
                account,
                CooldownRecord {
                    kind: entry.kind.as_str().into(),
                    until_unix: entry.until_unix,
                    reason: entry.reason,
                },
            )
        })
        .collect();
    if let Err(error) = refresher.persist_cooldowns(&records) {
        tracing::warn!(%error, "persist Connection cooldowns");
    }
}
