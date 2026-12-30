//! Background `QuotaWorker` driving periodic polls, SWR ctl refreshes,
//! debounced passive quota persistence, local usage ledger flushes,
//! post-turn debounced active refreshes, and exponential `Unavailable` backoff.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use alan_llm::quota::{HttpQuotaProbe, QuotaAvailability, QuotaSource};
use alan_llmfs::RuntimeCommand;
use tokio::sync::{Notify, oneshot};

use super::quota::{is_active_billing_profile, unix_now};
use super::store::{ConnectionStore, CooldownRecord, StoredCooldown};

const QUOTA_REFRESH_INTERVAL: Duration = Duration::from_secs(5 * 60);
const PASSIVE_PERSIST_DEBOUNCE: Duration = Duration::from_secs(15);
const POST_TURN_DEBOUNCE: Duration = Duration::from_secs(20);
const POST_TURN_MIN_INTERVAL_SECS: i64 = 60;
const SECS_PER_DAY: i64 = 86_400;

/// Per-account exponential backoff state when automatic probes degrade to `Unavailable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ProbeBackoff {
    pub consecutive_failures: u32,
    pub next_allowed_unix: i64,
}

impl ProbeBackoff {
    /// Compute the next backoff duration (`5m -> 15m -> 30m` cap).
    pub(crate) const fn duration_for_failures(consecutive_failures: u32) -> Duration {
        match consecutive_failures {
            0 | 1 => Duration::from_secs(5 * 60),
            2 => Duration::from_secs(15 * 60),
            _ => Duration::from_secs(30 * 60),
        }
    }

    pub(crate) fn record_failure(previous: Option<Self>, now_unix: i64) -> Self {
        let consecutive_failures = previous
            .map_or(0, |entry| entry.consecutive_failures)
            .saturating_add(1);
        let delay_secs = i64::try_from(Self::duration_for_failures(consecutive_failures).as_secs())
            .unwrap_or(1800);
        Self {
            consecutive_failures,
            next_allowed_unix: now_unix.saturating_add(delay_secs),
        }
    }

    pub(crate) fn is_active_at(self, now_unix: i64) -> bool {
        now_unix < self.next_allowed_unix
    }
}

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

#[derive(Default)]
struct WorkerState {
    pending_cooldowns: alan_llmfs::CooldownChanges,
    /// Immutable `(batch_id, deltas)` queue so retries after post-rename
    /// durability errors (`sync_all`) are strictly idempotent and never drop
    /// subsequently arrived deltas.
    pending_usage_batches: VecDeque<(String, Vec<alan_llmfs::AccountUsageDelta>)>,
    pending_passive: BTreeMap<String, bool>,
    passive_flush_deadline: Option<tokio::time::Instant>,
    pending_post_turn: BTreeMap<String, tokio::time::Instant>,
    backoff: BTreeMap<String, ProbeBackoff>,
    last_active_capture_unix: BTreeMap<String, i64>,
    last_usage_utc_day: Option<i64>,
}

impl WorkerState {
    fn active_backoff_accounts(&self, now_unix: i64) -> BTreeSet<String> {
        self.backoff
            .iter()
            .filter(|(_, entry)| entry.is_active_at(now_unix))
            .map(|(account, _)| account.clone())
            .collect()
    }

    fn clear_backoff(&mut self, account: Option<&str>) {
        match account {
            Some(id) => {
                self.backoff.remove(id);
            }
            None => self.backoff.clear(),
        }
    }

    fn apply_outcomes(
        &mut self,
        outcomes: BTreeMap<String, (QuotaAvailability, Option<QuotaSource>)>,
        now_unix: i64,
    ) {
        for (account, (availability, source)) in outcomes {
            match availability {
                QuotaAvailability::Unavailable => {
                    let next =
                        ProbeBackoff::record_failure(self.backoff.get(&account).copied(), now_unix);
                    self.backoff.insert(account, next);
                }
                QuotaAvailability::Reported => {
                    self.backoff.remove(&account);
                    if source == Some(QuotaSource::ActiveApi) {
                        self.last_active_capture_unix.insert(account, now_unix);
                    }
                }
                QuotaAvailability::Unknown => {
                    if source == Some(QuotaSource::ActiveApi) {
                        self.last_active_capture_unix.insert(account, now_unix);
                    }
                }
            }
        }
    }

    fn next_post_turn_deadline(&self) -> Option<(String, tokio::time::Instant)> {
        self.pending_post_turn
            .iter()
            .min_by_key(|(_, deadline)| **deadline)
            .map(|(account, deadline)| (account.clone(), *deadline))
    }

    fn schedule_post_turn(
        &mut self,
        account: &str,
        connections: &crate::ConnectionsFile,
        llmfs: &alan_llmfs::LlmFs,
    ) {
        let Some(profile) = connections.profiles.get(account) else {
            return;
        };
        if !is_active_billing_profile(profile) {
            return;
        }
        let now_unix = unix_now();
        let last_active = self
            .last_active_capture_unix
            .get(account)
            .copied()
            .or_else(|| {
                llmfs
                    .account_quota(account)
                    .filter(|snap| snap.source == Some(QuotaSource::ActiveApi))
                    .map(|snap| snap.captured_at_unix)
            });
        let min_wait_secs = last_active
            .map(|ts| {
                ts.saturating_add(POST_TURN_MIN_INTERVAL_SECS)
                    .saturating_sub(now_unix)
                    .max(0)
            })
            .unwrap_or(0);
        let delay = POST_TURN_DEBOUNCE.max(Duration::from_secs(
            u64::try_from(min_wait_secs).unwrap_or(0),
        ));
        let deadline = tokio::time::Instant::now() + delay;
        // Coalesce rapid turns while honoring the >= 60s gap since last active capture.
        self.pending_post_turn
            .entry(account.to_string())
            .and_modify(|existing| {
                if deadline > *existing {
                    *existing = deadline;
                }
            })
            .or_insert(deadline);
    }
}

impl crate::connection::ConnectionService {
    pub(super) fn start_quota_worker(self: &Arc<Self>, llmfs: Arc<alan_llmfs::LlmFs>) {
        let mut commands = llmfs.attach_runtime_commands(32);
        let mut cooldown_changes = llmfs.cooldown_changes();
        let mut quota_changes = llmfs.quota_changes();
        let (stop, mut stopped) = oneshot::channel();
        let service = Arc::downgrade(self);
        let store = self.store.clone();
        let refresh = Arc::new(Notify::new());
        let reloaded = refresh.clone();

        let task = tokio::spawn(async move {
            let mut state = WorkerState {
                last_usage_utc_day: Some(unix_now().div_euclid(SECS_PER_DAY)),
                ..WorkerState::default()
            };
            let mut interval = tokio::time::interval(QUOTA_REFRESH_INTERVAL);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

            flush_cooldowns(store.as_ref(), &llmfs, &mut state.pending_cooldowns);
            drain_quota_sync(
                store.as_ref(),
                &llmfs,
                service.upgrade().as_deref(),
                &mut state,
                false,
            );

            loop {
                let passive_deadline = state.passive_flush_deadline;
                let next_post_turn = state.next_post_turn_deadline();
                let post_turn_deadline = next_post_turn.as_ref().map(|(_, at)| *at);

                tokio::select! {
                    biased;
                    _ = &mut stopped => break,
                    res = cooldown_changes.changed() => {
                        if res.is_err() {
                            break;
                        }
                        flush_cooldowns(store.as_ref(), &llmfs, &mut state.pending_cooldowns);
                    }
                    res = quota_changes.changed() => {
                        if res.is_err() {
                            break;
                        }
                        drain_quota_sync(
                            store.as_ref(),
                            &llmfs,
                            service.upgrade().as_deref(),
                            &mut state,
                            false,
                        );
                    }
                    _ = sleep_until_opt(passive_deadline) => {
                        state.passive_flush_deadline = None;
                        let usage_retry = flush_usage_deltas(store.as_ref(), &llmfs, &mut state);
                        flush_passive_quotas(store.as_ref(), &llmfs, &mut state.pending_passive);
                        if usage_retry || !state.pending_passive.is_empty() {
                            state.passive_flush_deadline =
                                Some(tokio::time::Instant::now() + PASSIVE_PERSIST_DEBOUNCE);
                        }
                    }
                    _ = sleep_until_opt(post_turn_deadline) => {
                        if let Some((account, _)) = next_post_turn {
                            state.pending_post_turn.remove(&account);
                            let Some(svc) = service.upgrade() else { break };
                            let now = unix_now();
                            let skip = state.active_backoff_accounts(now);
                            if let Ok(outcomes) = svc
                                .refresh_quotas_with_policy(
                                    Some(&account),
                                    true,
                                    None,
                                    &skip,
                                    HttpQuotaProbe::for_preset,
                                )
                                .await
                            {
                                state.apply_outcomes(outcomes, unix_now());
                            }
                        }
                    }
                    command = commands.recv() => {
                        let Some(command) = command else { break };
                        let Some(svc) = service.upgrade() else { break };
                        handle_command(&svc, command, &mut state).await;
                    }
                    _ = reloaded.notified() => {
                        let Some(svc) = service.upgrade() else { break };
                        let now = unix_now();
                        let skip = state.active_backoff_accounts(now);
                        match svc
                            .refresh_quotas_with_policy(
                                None,
                                true,
                                None,
                                &skip,
                                HttpQuotaProbe::for_preset,
                            )
                            .await
                        {
                            Ok(outcomes) => state.apply_outcomes(outcomes, unix_now()),
                            Err(error) => {
                                tracing::warn!(%error, "Connection reload quota refresh failed");
                            }
                        }
                    }
                    _ = interval.tick() => {
                        let now = unix_now();
                        if !state.pending_usage_batches.is_empty() {
                            let _ = flush_usage_deltas(store.as_ref(), &llmfs, &mut state);
                        }
                        reproject_local_usage_rollover(store.as_ref(), &llmfs, &mut state, now);
                        if !state.pending_passive.is_empty() {
                            flush_passive_quotas(store.as_ref(), &llmfs, &mut state.pending_passive);
                        }
                        let Some(svc) = service.upgrade() else { break };
                        let skip = state.active_backoff_accounts(now);
                        match svc
                            .refresh_quotas_with_policy(
                                None,
                                true,
                                None,
                                &skip,
                                HttpQuotaProbe::for_preset,
                            )
                            .await
                        {
                            Ok(outcomes) => state.apply_outcomes(outcomes, unix_now()),
                            Err(error) => {
                                tracing::warn!(%error, "Periodic quota refresh failed");
                            }
                        }
                    }
                }
            }

            // Final flush on shutdown so cooldowns, usage deltas, and passive snapshots survive restarts.
            flush_cooldowns(store.as_ref(), &llmfs, &mut state.pending_cooldowns);
            drain_quota_sync(
                store.as_ref(),
                &llmfs,
                service.upgrade().as_deref(),
                &mut state,
                true,
            );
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
}

async fn handle_command(
    service: &crate::connection::ConnectionService,
    command: RuntimeCommand,
    state: &mut WorkerState,
) {
    let result = match command {
        RuntimeCommand::Reload => service.reload_connections().await.map(|()| BTreeMap::new()),
        RuntimeCommand::RefreshQuota(account) => {
            state.clear_backoff(Some(&account));
            service
                .refresh_quotas_with_policy(
                    Some(&account),
                    false,
                    None,
                    &BTreeSet::new(),
                    HttpQuotaProbe::for_preset,
                )
                .await
        }
        RuntimeCommand::RefreshAllQuotas => {
            state.clear_backoff(None);
            service
                .refresh_quotas_with_policy(
                    None,
                    false,
                    None,
                    &BTreeSet::new(),
                    HttpQuotaProbe::for_preset,
                )
                .await
        }
        RuntimeCommand::RefreshStaleQuotas {
            account,
            stale_secs,
        } => {
            if stale_secs == 0 {
                state.clear_backoff(account.as_deref());
                service
                    .refresh_quotas_with_policy(
                        account.as_deref(),
                        false,
                        None,
                        &BTreeSet::new(),
                        HttpQuotaProbe::for_preset,
                    )
                    .await
            } else {
                let skip = state.active_backoff_accounts(unix_now());
                service
                    .refresh_quotas_with_policy(
                        account.as_deref(),
                        false,
                        Some(stale_secs),
                        &skip,
                        HttpQuotaProbe::for_preset,
                    )
                    .await
            }
        }
    };
    match result {
        Ok(outcomes) => state.apply_outcomes(outcomes, unix_now()),
        Err(error) => tracing::warn!(%error, "Connection control command failed"),
    }
}

async fn sleep_until_opt(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(instant) => tokio::time::sleep_until(instant).await,
        None => std::future::pending().await,
    }
}

fn flush_usage_deltas(
    store: Option<&ConnectionStore>,
    llmfs: &alan_llmfs::LlmFs,
    state: &mut WorkerState,
) -> bool {
    if state.pending_usage_batches.is_empty() {
        return false;
    }
    let Some(store) = store else {
        state.pending_usage_batches.clear();
        return false;
    };
    while let Some((batch_id, deltas)) = state.pending_usage_batches.front() {
        match store.record_usage_deltas_idempotent(batch_id, deltas) {
            Ok(summaries) => {
                state.pending_usage_batches.pop_front();
                for (account, summary) in summaries {
                    let _ = llmfs.update_account_local_usage(&account, summary);
                    state.pending_passive.entry(account).or_insert(false);
                }
            }
            Err(error) => {
                tracing::warn!(%error, "persist local usage ledger deltas");
                return true;
            }
        }
    }
    false
}

fn reproject_local_usage_rollover(
    store: Option<&ConnectionStore>,
    llmfs: &alan_llmfs::LlmFs,
    state: &mut WorkerState,
    now_unix: i64,
) {
    let utc_day = now_unix.div_euclid(SECS_PER_DAY);
    if state.last_usage_utc_day == Some(utc_day) {
        return;
    }
    let Some(store) = store else {
        state.last_usage_utc_day = Some(utc_day);
        return;
    };
    let Ok(ledger) = store.read_usage_ledger() else {
        return;
    };
    for account in llmfs.account_names() {
        let next = ledger.summary_for_account(&account, now_unix);
        if llmfs.set_account_local_usage(&account, next) {
            state.pending_passive.entry(account).or_insert(false);
        }
    }
    if !state.pending_passive.is_empty() {
        flush_passive_quotas(Some(store), llmfs, &mut state.pending_passive);
    }
    state.last_usage_utc_day = Some(utc_day);
}

fn drain_quota_sync(
    store: Option<&ConnectionStore>,
    llmfs: &alan_llmfs::LlmFs,
    service: Option<&crate::connection::ConnectionService>,
    state: &mut WorkerState,
    force_flush_passive: bool,
) {
    let changes = llmfs.take_quota_changes();

    // 1. Enqueue settled usage deltas under an immutable batch_id until
    //    `runtime/usage_ledger.json` persistence succeeds idempotently, then
    //    re-project updated `local_usage` onto `/mnt/llm/accounts/<id>/quota`.
    if !changes.usage_deltas.is_empty() {
        state
            .pending_usage_batches
            .push_back((uuid::Uuid::new_v4().to_string(), changes.usage_deltas));
    }
    let usage_retry_needed = flush_usage_deltas(store, llmfs, state);

    // 2. Schedule post-turn debounced active refresh for eligible billing presets.
    if !changes.turn_completed.is_empty()
        && let Some(service) = service
    {
        let connections = service.metadata();
        for account in changes.turn_completed {
            state.schedule_post_turn(&account, &connections, llmfs);
        }
    }

    // 3. Merge passive dirty accounts; flush urgent updates (402/429/exhaustion)
    //    immediately and debounce normal 2xx header updates (<= 30s).
    let mut urgent_flush = force_flush_passive;
    for (account, urgent) in changes.passive_dirty {
        urgent_flush |= urgent;
        state
            .pending_passive
            .entry(account)
            .and_modify(|existing| *existing |= urgent)
            .or_insert(urgent);
    }

    if state.pending_passive.is_empty() {
        if usage_retry_needed && !force_flush_passive && state.passive_flush_deadline.is_none() {
            state.passive_flush_deadline =
                Some(tokio::time::Instant::now() + PASSIVE_PERSIST_DEBOUNCE);
        }
        return;
    }

    if urgent_flush {
        state.passive_flush_deadline = None;
        flush_passive_quotas(store, llmfs, &mut state.pending_passive);
        if (usage_retry_needed || !state.pending_passive.is_empty()) && !force_flush_passive {
            state.passive_flush_deadline =
                Some(tokio::time::Instant::now() + PASSIVE_PERSIST_DEBOUNCE);
        }
    } else if state.passive_flush_deadline.is_none() {
        state.passive_flush_deadline = Some(tokio::time::Instant::now() + PASSIVE_PERSIST_DEBOUNCE);
    }
}

fn flush_passive_quotas(
    store: Option<&ConnectionStore>,
    llmfs: &alan_llmfs::LlmFs,
    pending: &mut BTreeMap<String, bool>,
) {
    if pending.is_empty() {
        return;
    }
    let Some(store) = store else {
        pending.clear();
        return;
    };
    let mut updates = BTreeMap::new();
    for account in pending.keys() {
        if let Some(snapshot) = llmfs.account_quota(account) {
            updates.insert(account.clone(), snapshot.to_json());
        }
    }
    if !updates.is_empty()
        && let Err(error) = store.reconcile_quotas(updates)
    {
        tracing::warn!(%error, "persist passive quota snapshots");
        return;
    }
    pending.clear();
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

#[cfg(test)]
#[path = "quota_worker_tests.rs"]
mod tests;
