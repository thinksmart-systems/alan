//! Background `QuotaWorker` driving periodic polls, SWR ctl refreshes,
//! debounced passive quota persistence, local usage ledger flushes,
//! post-turn debounced active refreshes, and exponential `Unavailable` backoff.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use alan_llm::quota::{HttpQuotaProbe, QuotaAvailability, QuotaProbe, QuotaSource};
use alan_llm::routing::ProviderPreset;
use alan_llmfs::RuntimeCommand;
use tokio::sync::{Notify, oneshot};

use super::quota::{is_active_billing_profile, unix_now};
use super::store::{ConnectionStore, CooldownRecord, StoredCooldown};

const QUOTA_REFRESH_INTERVAL: Duration = Duration::from_secs(5 * 60);
const PASSIVE_PERSIST_DEBOUNCE: Duration = Duration::from_secs(15);
const POST_TURN_DEBOUNCE: Duration = Duration::from_secs(20);
const POST_TURN_MIN_INTERVAL_SECS: i64 = 60;
const SECS_PER_DAY: i64 = 86_400;
const MAX_PENDING_REFRESH_JOBS: usize = 64;

type ProbeOutcomes = BTreeMap<String, (QuotaAvailability, Option<QuotaSource>)>;

#[derive(Debug, Clone, PartialEq, Eq)]
enum RefreshJob {
    Reload,
    Probe {
        requested: Option<String>,
        automatic: bool,
        stale_secs: Option<u64>,
        clear_backoff: bool,
        label: &'static str,
    },
}

impl RefreshJob {
    const fn is_explicit(&self) -> bool {
        match self {
            Self::Reload => true,
            Self::Probe { automatic, .. } => !*automatic,
        }
    }

    const fn label(&self) -> &'static str {
        match self {
            Self::Reload => "Connection control command",
            Self::Probe { label, .. } => label,
        }
    }
}

struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct RefreshJobCompletion {
    label: &'static str,
    result: anyhow::Result<ProbeOutcomes>,
}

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
                        self.record_active_capture(&account, now_unix);
                    }
                }
                QuotaAvailability::Unknown => {
                    if source == Some(QuotaSource::ActiveApi) {
                        self.record_active_capture(&account, now_unix);
                    }
                }
            }
        }
    }

    fn record_active_capture(&mut self, account: &str, now_unix: i64) {
        self.last_active_capture_unix
            .insert(account.to_string(), now_unix);
        if let Some(deadline) = self.pending_post_turn.get_mut(account) {
            let min_deadline = tokio::time::Instant::now()
                + Duration::from_secs(u64::try_from(POST_TURN_MIN_INTERVAL_SECS).unwrap_or(60));
            if min_deadline > *deadline {
                *deadline = min_deadline;
            }
        }
    }

    fn last_active_capture_for(&self, account: &str, llmfs: &alan_llmfs::LlmFs) -> Option<i64> {
        let local = self.last_active_capture_unix.get(account).copied();
        let live = llmfs
            .account_quota(account)
            .and_then(|snap| snap.effective_active_captured_at_unix());
        local.into_iter().chain(live).max()
    }

    fn remaining_post_turn_wait_secs(
        &self,
        account: &str,
        llmfs: &alan_llmfs::LlmFs,
        now_unix: i64,
    ) -> u64 {
        let wait = self
            .last_active_capture_for(account, llmfs)
            .map(|ts| {
                ts.saturating_add(POST_TURN_MIN_INTERVAL_SECS)
                    .saturating_sub(now_unix)
                    .max(0)
            })
            .unwrap_or(0);
        u64::try_from(wait).unwrap_or(0)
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
        let min_wait_secs = self.remaining_post_turn_wait_secs(account, llmfs, unix_now());
        let delay = POST_TURN_DEBOUNCE.max(Duration::from_secs(min_wait_secs));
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
        self.start_quota_worker_with_probe(llmfs, HttpQuotaProbe::for_preset);
    }

    pub(super) fn start_quota_worker_with_probe<P, F>(
        self: &Arc<Self>,
        llmfs: Arc<alan_llmfs::LlmFs>,
        make_probe: F,
    ) where
        P: QuotaProbe + Send + 'static,
        F: Fn(ProviderPreset) -> P + Clone + Send + Sync + 'static,
    {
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

            let mut pending_jobs: VecDeque<RefreshJob> = VecDeque::new();
            let mut in_flight: Option<AbortOnDrop<RefreshJobCompletion>> = None;

            loop {
                if in_flight.is_none()
                    && let Some(job) = pending_jobs.pop_front()
                {
                    let Some(svc) = service.upgrade() else {
                        break;
                    };
                    in_flight = Some(spawn_refresh_job(svc, job, &mut state, make_probe.clone()));
                }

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
                    res = poll_in_flight(&mut in_flight), if in_flight.is_some() => {
                        in_flight = None;
                        match res {
                            Ok(RefreshJobCompletion { label, result: Ok(outcomes) }) => {
                                state.apply_outcomes(outcomes, unix_now());
                                let _ = label;
                            }
                            Ok(RefreshJobCompletion { label, result: Err(error) }) => {
                                tracing::warn!(%error, "{label} failed");
                            }
                            Err(error) if !error.is_cancelled() => {
                                tracing::warn!(%error, "Quota worker refresh task panicked");
                            }
                            Err(_) => {}
                        }
                    }
                    _ = sleep_until_opt(post_turn_deadline) => {
                        if let Some((account, _)) = next_post_turn {
                            state.pending_post_turn.remove(&account);
                            let remaining = state.remaining_post_turn_wait_secs(
                                &account,
                                &llmfs,
                                unix_now(),
                            );
                            if remaining > 0 {
                                state.pending_post_turn.insert(
                                    account,
                                    tokio::time::Instant::now() + Duration::from_secs(remaining),
                                );
                            } else {
                                enqueue_refresh_job(
                                    &mut pending_jobs,
                                    RefreshJob::Probe {
                                        requested: Some(account),
                                        automatic: true,
                                        stale_secs: Some(
                                            u64::try_from(POST_TURN_MIN_INTERVAL_SECS)
                                                .unwrap_or(60),
                                        ),
                                        clear_backoff: false,
                                        label: "Post-turn quota refresh",
                                    },
                                );
                            }
                        }
                    }
                    command = commands.recv() => {
                        let Some(command) = command else { break };
                        enqueue_refresh_job(&mut pending_jobs, job_for_command(command));
                    }
                    _ = reloaded.notified() => {
                        enqueue_refresh_job(
                            &mut pending_jobs,
                            RefreshJob::Probe {
                                requested: None,
                                automatic: true,
                                stale_secs: None,
                                clear_backoff: false,
                                label: "Connection reload quota refresh",
                            },
                        );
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
                        enqueue_refresh_job(
                            &mut pending_jobs,
                            RefreshJob::Probe {
                                requested: None,
                                automatic: true,
                                stale_secs: None,
                                clear_backoff: false,
                                label: "Periodic quota refresh",
                            },
                        );
                    }
                }
            }

            // Abort any in-flight network probe immediately on shutdown before final flush.
            drop(in_flight);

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

fn job_for_command(command: RuntimeCommand) -> RefreshJob {
    match command {
        RuntimeCommand::Reload => RefreshJob::Reload,
        RuntimeCommand::RefreshQuota(account) => RefreshJob::Probe {
            requested: Some(account),
            automatic: false,
            stale_secs: None,
            clear_backoff: true,
            label: "Connection control command",
        },
        RuntimeCommand::RefreshAllQuotas => RefreshJob::Probe {
            requested: None,
            automatic: false,
            stale_secs: None,
            clear_backoff: true,
            label: "Connection control command",
        },
        RuntimeCommand::RefreshStaleQuotas {
            account,
            stale_secs,
        } => RefreshJob::Probe {
            requested: account,
            automatic: false,
            stale_secs: (stale_secs > 0).then_some(stale_secs),
            clear_backoff: stale_secs == 0,
            label: "Connection control command",
        },
    }
}

fn enqueue_refresh_job(queue: &mut VecDeque<RefreshJob>, job: RefreshJob) {
    if queue.iter().any(|existing| existing == &job) {
        return;
    }
    if !job.is_explicit()
        && queue.iter().any(|existing| {
            matches!(
                existing,
                RefreshJob::Probe {
                    requested: None,
                    automatic: true,
                    stale_secs: None,
                    ..
                }
            )
        })
    {
        return;
    }
    if queue.len() >= MAX_PENDING_REFRESH_JOBS {
        if let Some(pos) = queue.iter().rposition(|existing| !existing.is_explicit()) {
            let _ = queue.remove(pos);
        } else {
            return;
        }
    }
    if job.is_explicit() {
        let insert_at = queue
            .iter()
            .position(|existing| !existing.is_explicit())
            .unwrap_or(queue.len());
        queue.insert(insert_at, job);
    } else {
        queue.push_back(job);
    }
}

fn spawn_refresh_job<P, F>(
    service: Arc<crate::connection::ConnectionService>,
    job: RefreshJob,
    state: &mut WorkerState,
    make_probe: F,
) -> AbortOnDrop<RefreshJobCompletion>
where
    P: QuotaProbe + Send + 'static,
    F: Fn(ProviderPreset) -> P + Send + Sync + 'static,
{
    let label = job.label();
    let skip = match &job {
        RefreshJob::Reload => BTreeSet::new(),
        RefreshJob::Probe {
            requested,
            clear_backoff,
            ..
        } => {
            if *clear_backoff {
                state.clear_backoff(requested.as_deref());
                BTreeSet::new()
            } else {
                state.active_backoff_accounts(unix_now())
            }
        }
    };
    let handle = tokio::spawn(async move {
        let result = match job {
            RefreshJob::Reload => service.reload_connections().await.map(|()| BTreeMap::new()),
            RefreshJob::Probe {
                requested,
                automatic,
                stale_secs,
                ..
            } => {
                service
                    .refresh_quotas_with_policy(
                        requested.as_deref(),
                        automatic,
                        stale_secs,
                        &skip,
                        make_probe,
                    )
                    .await
            }
        };
        RefreshJobCompletion { label, result }
    });
    AbortOnDrop(handle)
}

async fn poll_in_flight(
    slot: &mut Option<AbortOnDrop<RefreshJobCompletion>>,
) -> Result<RefreshJobCompletion, tokio::task::JoinError> {
    match slot.as_mut() {
        Some(task) => (&mut task.0).await,
        None => std::future::pending().await,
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
