//! Generation lifecycle: allocation, commit, streaming, and terminal states.
//!
//! A Generation targets either a single callable Connection
//! (`accounts/<account>/call/<model>` or the deprecated `connections/<name>`) or
//! a routing pool (`pools/<pool>`). Pool targets resolve candidates and run
//! pre-stream failover; both share the same `events`/`status`/`ctl` lifecycle.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use alan_ap::{ErrorCode, Stream};
use alan_llm::{CalibrationKind, ReasoningEffort, TokenUsage};
use tokio::sync::{Mutex as AsyncMutex, Notify};

pub(crate) mod candidates;
mod decisions;
mod evaluation;
pub(crate) mod pool_exec;
mod stream;
mod wire;

pub(crate) use crate::connection::OperationKind;
pub(crate) use wire::{WireStreamEventV1, WireTokenUsage, event_line};

pub(crate) use crate::connection::Connection;
use crate::pools::Pool;
use crate::render_json_doc;
use crate::state::Shared;

/// What a Generation dispatches to.
#[derive(Clone)]
pub(crate) enum Target {
    /// A single callable Connection.
    Connection(Arc<Connection>),
    /// A routing pool that resolves candidates at commit time.
    Pool(Arc<Pool>),
}

/// Exact routing provenance stamped once a candidate is chosen.
#[derive(Debug, Clone)]
pub(crate) struct Provenance {
    pub actual_account: String,
    pub actual_provider: String,
    pub actual_model: String,
    pub calibration: Option<CalibrationKind>,
    pub requested_pool: Option<String>,
    pub fallback_from_account: Option<String>,
    pub fallback_from_model: Option<String>,
    pub fallback_reason: Option<String>,
}

/// A Generation's lifecycle status.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum GenStatus {
    Open,
    Running,
    Done,
    Error,
    Rejected,
    Aborted,
}

impl GenStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            GenStatus::Open => "open",
            GenStatus::Running => "running",
            GenStatus::Done => "done",
            GenStatus::Error => "error",
            GenStatus::Rejected => "rejected",
            GenStatus::Aborted => "aborted",
        }
    }
    pub(crate) fn is_terminal(self) -> bool {
        matches!(
            self,
            GenStatus::Done | GenStatus::Error | GenStatus::Rejected | GenStatus::Aborted
        )
    }
}

/// One Generation's projected surfaces and lifecycle.
pub(crate) struct Generation {
    /// The captured target, so a later registration cannot reroute this request.
    target: Target,
    /// The callable key, for directory membership under its callable directory.
    connection_name: String,
    /// Human-readable callable name used in `status` documents.
    display_name: String,
    /// Shared routing state for pool resolution, cooldowns, and events.
    shared: Arc<Shared>,
    sequence: u64,
    pub(crate) view_id: u64,
    runtime: Option<tokio::runtime::Handle>,
    pub(crate) account: Option<String>,
    pub(crate) role_default_reasoning_effort: Option<ReasoningEffort>,
    serving: StdMutex<Option<Arc<Connection>>>,
    attempt_account: StdMutex<Option<String>>,
    kind: OperationKind,
    events: Stream,
    status: StdMutex<GenStatus>,
    token_usage: StdMutex<Option<TokenUsage>>,
    provenance: StdMutex<Option<Provenance>>,
    /// qid version, bumped on every status change.
    version: AtomicU32,
    /// Signals the drain task to stop promptly on abort.
    abort: Arc<Notify>,
    /// Serializes every `events` append and terminal transition.
    finalize: AsyncMutex<()>,
}

impl Generation {
    pub(crate) fn new(
        target: Target,
        connection_name: String,
        display_name: String,
        shared: Arc<Shared>,
        sequence: u64,
        kind: OperationKind,
    ) -> Self {
        Self {
            target,
            connection_name,
            display_name,
            shared,
            sequence,
            view_id: 0,
            runtime: tokio::runtime::Handle::try_current().ok(),
            account: None,
            role_default_reasoning_effort: None,
            serving: StdMutex::new(None),
            attempt_account: StdMutex::new(None),
            kind,
            events: Stream::new(),
            status: StdMutex::new(GenStatus::Open),
            token_usage: StdMutex::new(None),
            provenance: StdMutex::new(None),
            version: AtomicU32::new(0),
            abort: Arc::new(Notify::new()),
            finalize: AsyncMutex::new(()),
        }
    }

    pub(crate) fn status(&self) -> GenStatus {
        *crate::lock_unpoisoned(&self.status)
    }

    pub(crate) fn is_terminal(&self) -> bool {
        self.status().is_terminal()
    }

    pub(crate) fn token_usage(&self) -> Option<TokenUsage> {
        *crate::lock_unpoisoned(&self.token_usage)
    }

    pub(crate) fn provenance(&self) -> Option<Provenance> {
        crate::lock_unpoisoned(&self.provenance).clone()
    }

    pub(crate) fn uses_account(&self, account: &str) -> bool {
        self.account.as_deref() == Some(account)
            || crate::lock_unpoisoned(&self.attempt_account).as_deref() == Some(account)
    }

    pub(crate) fn set_serving(&self, connection: Arc<Connection>) {
        *crate::lock_unpoisoned(&self.serving) = Some(connection);
    }

    pub(crate) fn set_provenance(&self, provenance: Provenance) {
        self.version.fetch_add(1, Ordering::Relaxed);
        *crate::lock_unpoisoned(&self.provenance) = Some(provenance);
    }

    pub(crate) fn connection_name(&self) -> String {
        self.connection_name.clone()
    }

    /// Human-readable callable name for `status` documents.
    pub(crate) fn display_name(&self) -> String {
        self.display_name.clone()
    }

    pub(crate) fn sequence(&self) -> u64 {
        self.sequence
    }

    pub(crate) fn kind(&self) -> OperationKind {
        self.kind
    }

    pub(crate) fn id(&self) -> String {
        format!("g{}", self.sequence)
    }

    pub(crate) fn schedule_abort(self: &Arc<Self>) {
        if !self.is_terminal()
            && let Some(runtime) = &self.runtime
        {
            let generation = self.clone();
            runtime.spawn(async move {
                let _ = abort_generation(&generation).await;
            });
        }
    }

    pub(crate) fn version(&self) -> u32 {
        self.version.load(Ordering::Relaxed)
    }

    pub(crate) fn events(&self) -> Stream {
        self.events.clone()
    }

    pub(crate) fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    pub(crate) fn target(&self) -> &Target {
        &self.target
    }

    /// The pool name when this Generation targets a pool.
    pub(crate) fn pool_name(&self) -> Option<String> {
        match &self.target {
            Target::Pool(pool) => Some(pool.name.clone()),
            Target::Connection(_) => None,
        }
    }

    pub(crate) fn record_usage(&self, usage: TokenUsage) {
        let previous_total = {
            let mut token_usage = crate::lock_unpoisoned(&self.token_usage);
            let previous_total = token_usage
                .map(|usage| usage.total_tokens.max(0) as u64)
                .unwrap_or(0);
            *token_usage = Some(usage);
            previous_total
        };
        let next_total = usage.total_tokens.max(0) as u64;
        let delta = next_total.saturating_sub(previous_total);
        match &self.target {
            Target::Connection(connection) => connection.meter.record_token_delta(delta),
            Target::Pool(pool) => {
                pool.meter.record_token_delta(delta);
                if let Some(connection) = crate::lock_unpoisoned(&self.serving).as_ref() {
                    connection.meter.record_token_delta(delta);
                }
            }
        }
        self.version.fetch_add(1, Ordering::Relaxed);
    }

    /// Move to a terminal (or running) status unless already terminal.
    pub(crate) fn advance(&self, to: GenStatus) -> bool {
        let mut s = crate::lock_unpoisoned(&self.status);
        if s.is_terminal() {
            return false;
        }
        *s = to;
        self.version.fetch_add(1, Ordering::Relaxed);
        drop(s);
        if to.is_terminal() {
            self.report_settled_usage(to);
        }
        true
    }

    fn report_settled_usage(&self, status: GenStatus) {
        if status == GenStatus::Rejected {
            return;
        }
        let account = self
            .provenance()
            .map(|provenance| provenance.actual_account)
            .or_else(|| self.account.clone());
        let Some(account) = account.filter(|name| !name.is_empty()) else {
            return;
        };
        if self.shared.account(&account).is_none() && !self.shared.is_snapshot_account(&account) {
            return;
        }
        if let Some(usage) = self.token_usage() {
            self.shared.quota_sync.record_usage(&account, &usage);
        } else if status == GenStatus::Done {
            self.shared.quota_sync.mark_turn_completed(&account);
        }
    }

    /// Claim the single initial transition out of `Open`.
    pub(crate) fn claim(&self, to: GenStatus) -> bool {
        let mut s = crate::lock_unpoisoned(&self.status);
        if *s != GenStatus::Open {
            return false;
        }
        *s = to;
        self.version.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// Append a terminal `rejected` record if this Generation still owns `Open`.
    pub(crate) async fn reject(&self) {
        let _guard = self.finalize.lock().await;
        if self.claim(GenStatus::Rejected) {
            self.events
                .append(&event_line(WireStreamEventV1::rejected()))
                .await;
        }
    }
}

pub(crate) async fn fail_oversized_request(generation: Arc<Generation>) -> Result<(), ErrorCode> {
    let _guard = generation.finalize.lock().await;
    match generation.kind {
        OperationKind::Generation => {
            if generation.claim(GenStatus::Error) {
                generation
                    .events
                    .append(&event_line(WireStreamEventV1::error(
                        "stream_error:payload_too_large",
                    )))
                    .await;
            }
        }
        OperationKind::Evaluation | OperationKind::Decision => {
            if generation.claim(GenStatus::Rejected) {
                generation
                    .events
                    .append(&event_line(WireStreamEventV1::rejected()))
                    .await;
            }
        }
    }
    Err(ErrorCode::BadRequest)
}

/// Commit a buffered request document for the Generation's operation kind.
pub(crate) async fn commit_request(
    buf: Vec<u8>,
    generation: Arc<Generation>,
) -> Result<(), ErrorCode> {
    match generation.kind {
        OperationKind::Evaluation => return evaluation::commit(buf, generation).await,
        OperationKind::Decision => return decisions::commit(buf, generation).await,
        OperationKind::Generation => {}
    }
    stream::commit_generation(buf, generation).await
}

pub(crate) async fn fail_generation(generation: &Generation, status: GenStatus, tag: &str) {
    let _guard = generation.finalize.lock().await;
    if generation.advance(status) {
        let event = match tag {
            "rejected" => WireStreamEventV1::rejected(),
            "error" => WireStreamEventV1::error("error"),
            _ => WireStreamEventV1::error(tag),
        };
        generation.events.append(&event_line(event)).await;
    }
}

pub(crate) async fn abort_generation(generation: &Generation) -> Result<(), ErrorCode> {
    {
        let _guard = generation.finalize.lock().await;
        if generation.status().is_terminal() {
            return Err(ErrorCode::BadRequest);
        }
        generation
            .events
            .append(&event_line(WireStreamEventV1::aborted()))
            .await;
        generation.advance(GenStatus::Aborted);
    }
    generation.abort.notify_one();
    Ok(())
}

pub(crate) fn generation_status_doc(id: &str, generation: &Generation) -> String {
    let status = generation.status();
    let usage = generation.token_usage();
    let tokens = usage
        .map(|usage| {
            serde_json::json!({
                "available": true,
                "prompt_tokens": usage.prompt_tokens,
                "cached_prompt_tokens": usage.cached_prompt_tokens,
                "completion_tokens": usage.completion_tokens,
                "total_tokens": usage.total_tokens,
                "reasoning_tokens": usage.reasoning_tokens,
            })
        })
        .unwrap_or_else(|| {
            serde_json::json!({
                "available": false,
                "prompt_tokens": 0,
                "cached_prompt_tokens": null,
                "completion_tokens": 0,
                "total_tokens": 0,
                "reasoning_tokens": null,
            })
        });
    let provenance = generation.provenance();
    let provenance_json = provenance.map(|provenance| {
        let mut obj = serde_json::json!({
            "actual_account": provenance.actual_account,
            "actual_provider": provenance.actual_provider,
            "actual_model": provenance.actual_model,
            "calibration": provenance.calibration,
        });
        if let Some(map) = obj.as_object_mut() {
            for (key, value) in [
                ("requested_pool", provenance.requested_pool),
                ("fallback_from_account", provenance.fallback_from_account),
                ("fallback_from_model", provenance.fallback_from_model),
                ("fallback_reason", provenance.fallback_reason),
            ] {
                if let Some(value) = value {
                    map.insert(key.into(), serde_json::Value::String(value));
                }
            }
        }
        obj
    });
    render_json_doc(serde_json::json!({
        "version": 1,
        "generation": id,
        "operation": generation.kind.as_str(),
        "connection": generation.display_name(),
        "status": status.as_str(),
        "progress": {
            "phase": status.as_str(),
            "terminal": status.is_terminal(),
        },
        "tokens": tokens,
        "provenance": provenance_json,
        "cost": {
            "currency": "USD",
            "amount_microusd": null,
            "metered": false,
        },
    }))
}
