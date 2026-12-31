//! alan-llmfs — the LLM file server (ADR-0065 §3).
//!
//! It serves the canonical `/mnt/llm` tree:
//!
//! ```text
//! /mnt/llm/
//!   ctl                       # write: reload | refresh-all-quotas
//!   events                    # FileKind::Stream: selection/fallback/cooldown/quota
//!   drivers/<driver>/{capabilities,status}
//!   accounts/<account>/{info,models,quota,cooldown,ctl,call/<model>/...}
//!   pools/<pool>/{rules,status,affinity,ctl,clone,decide,evaluate,capabilities,meter,g<n>/...}
//! ```
//!
//! A Generation is a clone-via-open directory: a caller opens `clone` under any
//! callable Connection (`accounts/<account>/call/<model>`, `pools/<pool>`, or the
//! deprecated `connections/<name>` alias), writes one neutral request document to
//! `data` (committed on clunk), and reads a typed token stream from `events`.
//! `ctl` aborts and `status` reports progress plus routing provenance.
//!
//! Accounts and pools are duck-typed: both expose the identical callable layout,
//! so a consumer never branches on whether a bound endpoint is one or the other.

#![deny(unsafe_code, clippy::print_stdout, clippy::print_stderr)]

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex as StdMutex};

use alan_ap::{ErrorCode, Fid, OpenMode, Qid, Stream};
use alan_llm::{CalibrationKind, LlmProvider, ProviderModel, ReasoningEffort};

pub(crate) fn lock_unpoisoned<T>(mutex: &StdMutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

mod accounts;
pub use accounts::{sanitized_base_url, validate_base_url};
mod connection;
mod ctl;
pub use ctl::RuntimeCommand;
mod drivers;
mod events;
mod generation;
mod pools;
mod projection;
mod provider_catalog;
mod quota;
pub use quota::{AccountUsageDelta, QuotaChanges};
mod request_wire;
mod resolve;
pub use resolve::{decode_model_id, encode_model_id};
mod subtree;
pub use subtree::SubtreeFs;
mod routing;
mod server;
mod state;
mod tree;

pub use routing::{Candidate, CooldownChanges, CooldownEntry, PoolRules, PoolStrategy};

use connection::Connection;
use generation::{Generation, abort_generation};
use state::Shared;
use tree::{Callable, Node, hash_path, node_identity};

pub(crate) use tree::render_json_doc;

/// Cap on a buffered Generation request document (`OperationKind::Generation`).
pub const MAX_GENERATION_DOC_BYTES: usize = 16 << 20; // 16 MiB
/// Cap on a buffered Decision, Evaluation, or control request document.
const MAX_DOC_BYTES: usize = 1 << 20; // 1 MiB
const RETAIN_TERMINAL_GENERATIONS_PER_CONNECTION: usize = 16;

/// Agent-visible metadata for a callable Connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionProfile {
    pub provider: String,
    pub model: String,
    pub credential_ref: String,
}

impl ConnectionProfile {
    pub fn new(
        provider: impl Into<String>,
        model: impl Into<String>,
        credential_ref: impl Into<String>,
    ) -> Self {
        Self {
            provider: provider.into(),
            model: model.into(),
            credential_ref: credential_ref.into(),
        }
    }
}

/// Per-Connection llmfs enforcement limits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConnectionLimits {
    pub max_generations: Option<u64>,
    /// Independent lifetime allocation budget for finite-choice evaluations.
    pub max_evaluations: Option<u64>,
    /// Independent lifetime allocation budget for typed decisions.
    pub max_decisions: Option<u64>,
}

impl ConnectionLimits {
    pub fn max_generations(max_generations: u64) -> Self {
        Self {
            max_generations: Some(max_generations),
            ..Self::default()
        }
    }

    pub fn max_decisions(max_decisions: u64) -> Self {
        Self {
            max_decisions: Some(max_decisions),
            ..Self::default()
        }
    }
}

struct LlmFid {
    node: Node,
    /// The open mode, once opened. `None` means walked-but-not-opened.
    mode: Option<OpenMode>,
    /// For an opened `events` fid: keep the stream reachable even if the owning
    /// Generation is later removed from the listing.
    events: Option<Stream>,
    /// For a fid that opened a `clone` file: the allocated Generation id.
    clone_gen: Option<String>,
    /// Buffered request document for a `data` fid (commit-on-clunk).
    write_buf: Vec<u8>,
    /// Set when any write on a `data` fid exceeded its document cap.
    write_overflowed: bool,
}

impl LlmFid {
    fn at(node: Node) -> Self {
        Self {
            node,
            mode: None,
            events: None,
            clone_gen: None,
            write_buf: Vec::new(),
            write_overflowed: false,
        }
    }
}

/// Per-view fid and Generation state.
pub(crate) struct State {
    pub(crate) gens: HashMap<String, Arc<Generation>>,
    fids: HashMap<(u64, Fid), LlmFid>,
    projection_versions: StdMutex<HashMap<String, (Vec<u8>, u32)>>,
    next_gen: HashMap<u64, u64>,
    next_view: u64,
    /// Version of directory listings, bumped when a Generation is allocated.
    listing_version: u32,
}

impl State {
    /// The qid for a node, with its server-unique path and current version.
    fn qid(&self, shared: &Shared, node: &Node) -> Qid {
        let (kind, key) = node_identity(node);
        let version = match node {
            Node::Gen(id)
            | Node::GenData(id)
            | Node::GenEvents(id)
            | Node::GenCtl(id)
            | Node::GenStatus(id) => self
                .gens
                .get(id)
                .map(|generation| generation.version())
                .unwrap_or(0),
            Node::AccountInfo(a) => shared
                .account(a)
                .map(|account| account.info_version())
                .unwrap_or(self.listing_version),
            Node::AccountQuota(a) => shared
                .account(a)
                .map(|account| account.quota_version())
                .unwrap_or(self.listing_version),
            Node::AccountModels(a) | Node::Account(a) => shared
                .account(a)
                .map(|account| account.models_version())
                .unwrap_or(self.listing_version),
            Node::AccountCooldown(_)
            | Node::PoolStatus(_)
            | Node::PoolAffinity(_)
            | Node::CallableMeter(Callable::Pool(_)) => {
                let bytes =
                    projection::computed_bytes(self, shared, node, None, 0).unwrap_or_default();
                let mut versions = lock_unpoisoned(&self.projection_versions);
                let entry = versions
                    .entry(key.clone())
                    .or_insert_with(|| (Vec::new(), self.listing_version));
                if entry.0 != bytes {
                    *entry = (bytes, entry.1.wrapping_add(1));
                }
                entry.1
            }
            Node::Pool(_) | Node::PoolRules(_) => self.listing_version,
            Node::CallableMeter(callable) => match callable {
                Callable::Connection(name) => shared
                    .legacy(name)
                    .map(|connection| connection.meter.meter_version())
                    .unwrap_or(self.listing_version),
                Callable::AccountCall { account, model } => shared
                    .account(account)
                    .and_then(|account| account.call(model))
                    .map(|connection| connection.meter.meter_version())
                    .unwrap_or(self.listing_version),
                Callable::Pool(_) => unreachable!(),
            },
            Node::ConnectionModels(name) => shared
                .legacy(name)
                .map(|connection| connection.models_version())
                .unwrap_or(self.listing_version),
            Node::Root
            | Node::DriversDir
            | Node::Driver(_)
            | Node::DriverCapabilities(_)
            | Node::DriverStatus(_)
            | Node::AccountsDir
            | Node::AccountCtl(_)
            | Node::AccountCallDir(_)
            | Node::PoolsDir
            | Node::PoolCtl(_)
            | Node::Events
            | Node::Ctl
            | Node::ConnectionsDir
            | Node::ConnectionProfile(_)
            | Node::ConnectionProvider(_)
            | Node::Callable(_)
            | Node::CallableClone(_)
            | Node::CallableEvaluate(_)
            | Node::CallableDecide(_)
            | Node::CallableCapabilities(_) => self.listing_version,
        };
        Qid {
            kind,
            version,
            path: hash_path(&key),
        }
    }
}

/// The LLM file server.
pub struct LlmFs {
    state: Arc<StdMutex<State>>,
    shared: Arc<Shared>,
    allowed_connections: Option<Arc<HashSet<String>>>,
    default_reasoning_effort: Option<ReasoningEffort>,
    view_id: u64,
}

impl Default for LlmFs {
    fn default() -> Self {
        Self::new()
    }
}

impl LlmFs {
    pub fn new() -> Self {
        Self {
            state: Arc::new(StdMutex::new(State {
                gens: HashMap::new(),
                fids: HashMap::new(),
                projection_versions: StdMutex::new(HashMap::new()),
                next_gen: HashMap::new(),
                next_view: 1,
                listing_version: 0,
            })),
            shared: Arc::new(Shared::new()),
            allowed_connections: None,
            default_reasoning_effort: None,
            view_id: 0,
        }
    }

    /// Set the default reasoning effort applied to requests on this mount when
    /// neither the request nor a pool candidate specifies one.
    pub fn with_default_reasoning_effort(mut self, effort: Option<ReasoningEffort>) -> Self {
        self.default_reasoning_effort = effort;
        self
    }

    /// Create a capability-narrowed view exposing only one callable Connection.
    pub fn connection_view(&self, name: impl Into<String>) -> Self {
        let name = name.into();
        let allowed_connections = if self.connection_visible(&name) {
            HashSet::from([name])
        } else {
            HashSet::new()
        };
        let mut view = self.operation_view();
        view.allowed_connections = Some(Arc::new(allowed_connections));
        view
    }

    /// Share the routing registry with a separate mount's operation namespace.
    pub fn operation_view(&self) -> Self {
        let view_id = {
            let mut state = lock_unpoisoned(&self.state);
            let view_id = state.next_view;
            state.next_view = state
                .next_view
                .checked_add(1)
                .unwrap_or_else(|| panic!("LLM file-server view identifier space exhausted"));
            view_id
        };
        Self {
            state: self.state.clone(),
            shared: self.shared.clone(),
            allowed_connections: self.allowed_connections.clone(),
            default_reasoning_effort: self.default_reasoning_effort,
            view_id,
        }
    }

    /// Capture one Connection for a Process lifetime, with private Generation and
    /// fid state. Registry replacement cannot change or abort this binding.
    pub fn connection_snapshot(&self, name: impl Into<String>) -> Self {
        let name = name.into();
        let mut snapshot = Self::new();
        let account = (self.shared.account(&name).is_some()
            || self.shared.is_snapshot_account(&name))
        .then(|| name.clone());
        snapshot.shared = Arc::new(self.shared.connection_usage_snapshot(account));
        if self.connection_visible(&name)
            && let Some(connection) = self.shared.legacy(&name)
        {
            snapshot.shared.insert_legacy(name.clone(), connection);
        }
        snapshot.connection_view(name)
    }

    /// Build an isolated single-connection snapshot backed by an explicit
    /// model-specific provider while preserving live account identity and
    /// shared quota/usage synchronization with `self`.
    pub fn connection_snapshot_with_provider(
        &self,
        name: impl Into<String>,
        profile: ConnectionProfile,
        provider: Box<dyn LlmProvider>,
        models: Option<Vec<ProviderModel>>,
    ) -> Self {
        let name = name.into();
        let account = (self.shared.account(&name).is_some()
            || self.shared.is_snapshot_account(&name))
        .then(|| name.clone());
        let mut snapshot = Self::new();
        snapshot.shared = Arc::new(self.shared.connection_usage_snapshot(account));
        snapshot.register_connection_profile(&name, profile, provider);
        if let Some(models) = models {
            snapshot.set_connection_models(&name, models);
        }
        snapshot.connection_view(name)
    }

    /// Whether the exact account/model callable is available for generation.
    pub fn supports_account_generation(&self, account: &str, model: &str) -> bool {
        self.shared
            .account(account)
            .filter(|account| account.enabled())
            .and_then(|account| account.call(model))
            .is_some_and(|connection| connection.generation_supported)
    }

    /// Capture the callable clients and pool rules behind a role. Quotas,
    /// cooldowns, and affinity remain shared with the live registry.
    pub fn generation_role_snapshot(&self, target: &str) -> Self {
        let mut snapshot = Self::new();
        snapshot.shared = Arc::new(self.shared.routing_snapshot());
        let candidates = if let Some(pool) = target
            .strip_prefix("pools/")
            .and_then(|name| self.shared.pool(name))
        {
            let candidates = pool.rules().candidates;
            snapshot.shared.insert_pool(pool);
            candidates
        } else if let Some((account, model)) = target
            .strip_prefix("accounts/")
            .and_then(|path| path.split_once("/call/"))
        {
            vec![Candidate::new(account, decode_model_id(model))]
        } else {
            Vec::new()
        };
        for candidate in candidates {
            let Some(account) = self
                .shared
                .account(&candidate.account)
                .filter(|account| account.enabled())
            else {
                continue;
            };
            let Some(connection) = account.call(&candidate.model) else {
                continue;
            };
            let captured = snapshot
                .shared
                .account(&candidate.account)
                .unwrap_or_else(|| {
                    let captured = Arc::new(account.snapshot_for_role());
                    snapshot.shared.insert_account(captured.clone());
                    captured
                });
            captured.insert_call(candidate.model, connection);
        }
        snapshot
    }

    /// Whether a visible captured callable supports the finite-choice operation.
    pub fn supports_choice_evaluation(&self, name: &str) -> bool {
        self.connection_visible(name)
            && self
                .shared
                .legacy(name)
                .is_some_and(|connection| connection.choice_evaluation)
    }

    /// Whether a visible captured callable supports first-class typed Decisions.
    pub fn supports_decisions(&self, name: &str) -> bool {
        self.connection_visible(name)
            && self
                .shared
                .legacy(name)
                .is_some_and(|connection| connection.decisions_supported)
    }

    /// Baseline decision calibration advertised by a visible captured callable.
    pub fn decision_calibration(&self, name: &str) -> Option<CalibrationKind> {
        if !self.connection_visible(name) {
            return None;
        }
        self.shared
            .legacy(name)
            .and_then(|connection| connection.decision_calibration)
    }

    fn connection_visible(&self, name: &str) -> bool {
        self.allowed_connections
            .as_ref()
            .is_none_or(|allowed| allowed.contains(name))
    }

    /// Register a callable connection backed by an `alan-llm` provider.
    pub fn register_connection(&self, name: &str, provider: Box<dyn LlmProvider>) {
        let provider_name = provider.provider_name().to_string();
        self.register_connection_inner(
            name,
            provider_name,
            None,
            None,
            ConnectionLimits::default(),
            provider,
        );
    }

    /// Register a callable connection with explicit profile metadata.
    pub fn register_connection_profile(
        &self,
        name: &str,
        profile: ConnectionProfile,
        provider: Box<dyn LlmProvider>,
    ) {
        self.register_connection_inner(
            name,
            profile.provider,
            Some(profile.model),
            Some(profile.credential_ref),
            ConnectionLimits::default(),
            provider,
        );
    }

    pub fn register_connection_profile_with_limits(
        &self,
        name: &str,
        profile: ConnectionProfile,
        limits: ConnectionLimits,
        provider: Box<dyn LlmProvider>,
    ) {
        self.register_connection_inner(
            name,
            profile.provider,
            Some(profile.model),
            Some(profile.credential_ref),
            limits,
            provider,
        );
    }

    /// Publish another name for an existing callable Connection.
    pub fn register_connection_alias(&self, alias: &str, target: &str) -> Result<(), ErrorCode> {
        let connection = self.shared.legacy(target).ok_or(ErrorCode::NotFound)?;
        self.shared.insert_legacy(alias, connection);
        lock_unpoisoned(&self.state).listing_version += 1;
        Ok(())
    }

    /// Publish or update the live model catalog served at `connections/<name>/models`.
    pub fn set_connection_models(&self, name: &str, models: Vec<ProviderModel>) -> bool {
        let Some(connection) = self.shared.legacy(name) else {
            return false;
        };
        connection.set_live_models(Some(models));
        true
    }

    /// Clear a Connection's live model catalog override.
    pub fn clear_connection_models(&self, name: &str) -> bool {
        let Some(connection) = self.shared.legacy(name) else {
            return false;
        };
        connection.set_live_models(None);
        true
    }

    /// Read the live published model catalog for a visible Connection, if any.
    pub fn connection_models(&self, name: &str) -> Option<Vec<ProviderModel>> {
        if !self.connection_visible(name) {
            return None;
        }
        self.shared.legacy(name).and_then(|c| c.live_models())
    }

    pub async fn unregister_connection(&self, name: &str) {
        if !self.shared.remove_legacy(name) {
            return;
        }
        let key = Callable::Connection(name.to_string()).key();
        let active = {
            let mut state = lock_unpoisoned(&self.state);
            let mut terminal = Vec::new();
            let mut active = Vec::new();
            for (id, generation) in &state.gens {
                if generation.connection_name() != key {
                    continue;
                }
                if generation.is_terminal() {
                    terminal.push(id.clone());
                } else {
                    active.push((id.clone(), generation.clone()));
                }
            }
            for id in terminal {
                state.gens.remove(&id);
            }
            state.listing_version += 1;
            active
        };
        for (_, generation) in &active {
            let _ = abort_generation(generation).await;
        }
        if !active.is_empty() {
            let mut state = lock_unpoisoned(&self.state);
            for (id, _) in active {
                state.gens.remove(&id);
            }
            state.listing_version += 1;
        }
    }

    fn register_connection_inner(
        &self,
        name: &str,
        provider_name: String,
        model: Option<String>,
        credential_ref: Option<String>,
        limits: ConnectionLimits,
        provider: Box<dyn LlmProvider>,
    ) {
        let capabilities = provider_catalog::provider_capabilities_for_name(&provider_name);
        self.shared.insert_legacy(
            name,
            Arc::new(Connection::new(
                provider_name,
                model,
                credential_ref,
                capabilities,
                limits,
                provider,
            )),
        );
        lock_unpoisoned(&self.state).listing_version += 1;
    }

    /// Register (or replace) an account and its per-model callable Connections.
    ///
    /// `calls` maps a model id to a ready provider. The account appears at
    /// `accounts/<account>` with `info`, `models`, `quota`, `cooldown`, `ctl`,
    /// and `call/<model>`.
    pub fn register_account(
        &self,
        account: &str,
        preset: Option<alan_llm::routing::ProviderPreset>,
        driver: Option<alan_llm::routing::ProtocolDriver>,
        base_url: Option<String>,
        credential_ref: Option<String>,
        calls: Vec<(String, Box<dyn LlmProvider>)>,
    ) {
        let entry =
            accounts::Account::new(account).with_metadata(preset, driver, base_url, credential_ref);
        for (model, provider) in calls {
            let provider_name = provider.provider_name().to_string();
            let capabilities = provider_catalog::provider_capabilities_for_name(&provider_name);
            entry.insert_call(
                model.clone(),
                Arc::new(Connection::new(
                    provider_name,
                    Some(model),
                    entry.credential_ref.clone(),
                    capabilities,
                    ConnectionLimits::default(),
                    provider,
                )),
            );
        }
        let mut state = lock_unpoisoned(&self.state);
        if self.shared.remove_account(account) {
            retire_operations(&mut state, |generation| generation.uses_account(account));
        }
        self.shared.insert_account(Arc::new(entry));
        state.listing_version += 1;
    }

    /// Add or replace a discovered model on an existing account while preserving
    /// live routing state when the registered driver already matches.
    pub fn add_account_model(&self, account: &str, model: &str, provider: Box<dyn LlmProvider>) {
        let mut state = lock_unpoisoned(&self.state);
        let Some(account) = self.shared.account(account) else {
            return;
        };
        let provider_name = provider.provider_name().to_string();
        if let Some(existing) = account.call(model)
            && existing.provider_name == provider_name
        {
            return;
        }
        let capabilities = provider_catalog::provider_capabilities_for_name(&provider_name);
        account.insert_call(
            model,
            Arc::new(Connection::new(
                provider_name,
                Some(model.to_string()),
                account.credential_ref.clone(),
                capabilities,
                ConnectionLimits::default(),
                provider,
            )),
        );
        state.listing_version += 1;
    }

    /// Register (or replace) a routing pool.
    pub fn register_pool(&self, name: &str, rules: routing::PoolRules) {
        let mut state = lock_unpoisoned(&self.state);
        if self.shared.remove_pool(name) {
            retire_operations(&mut state, |generation| {
                generation.pool_name().as_deref() == Some(name)
            });
        }
        self.shared
            .insert_pool(Arc::new(pools::Pool::new(name, rules)));
        state.listing_version += 1;
    }

    /// Keep an unchanged pool live when refreshing persisted registrations.
    pub fn refresh_pool(&self, name: &str, rules: routing::PoolRules) {
        if self
            .shared
            .pool(name)
            .is_some_and(|pool| pool.rules() == rules)
        {
            return;
        }
        self.register_pool(name, rules);
    }

    /// Reconcile saved affinity for candidates still present in the pool.
    pub fn restore_pool_affinity(&self, name: &str, pin: Option<&str>, sticky: Option<&str>) {
        let mut state = lock_unpoisoned(&self.state);
        let Some(pool) = self.shared.pool(name) else {
            return;
        };
        let rules = pool.rules();
        let is_candidate =
            |account: &&str| rules.candidates.iter().any(|item| item.account == *account);
        let pin = pin.filter(is_candidate);
        let sticky = sticky.filter(is_candidate);
        if self.shared.affinity.pin_of(name).as_deref() == pin
            && self.shared.affinity.sticky(name).as_deref() == sticky
        {
            return;
        }
        self.shared.affinity.clear(name);
        if let Some(account) = pin {
            self.shared.affinity.pin(name, account);
        }
        if let Some(account) = sticky {
            self.shared.affinity.set_sticky(name, account);
        }
        state.listing_version = state.listing_version.wrapping_add(1);
    }

    /// Remove an account and its callables.
    pub fn unregister_account(&self, account: &str) -> bool {
        let mut state = lock_unpoisoned(&self.state);
        let removed = self.shared.remove_account(account);
        if removed {
            retire_operations(&mut state, |generation| generation.uses_account(account));
            state.listing_version += 1;
        }
        removed
    }

    /// Remove a pool.
    pub fn unregister_pool(&self, pool: &str) -> bool {
        let mut state = lock_unpoisoned(&self.state);
        let removed = self.shared.remove_pool(pool);
        if removed {
            retire_operations(&mut state, |generation| {
                generation.pool_name().as_deref() == Some(pool)
            });
            state.listing_version += 1;
        }
        removed
    }

    /// Whether an account is currently published in this view.
    pub fn has_account(&self, account: &str) -> bool {
        self.connection_visible(account) && self.shared.account(account).is_some()
    }

    /// Set an account's quota snapshot (honest `unknown` when `None`).
    pub fn set_account_quota(
        &self,
        account: &str,
        snapshot: Option<alan_llm::quota::AccountQuotaSnapshot>,
    ) -> bool {
        let Some(entry) = self.shared.account(account) else {
            return false;
        };
        entry.set_quota(snapshot);
        true
    }

    /// Attach the Connection Service as the consumer of bounded control work.
    pub fn attach_runtime_commands(
        &self,
        capacity: usize,
    ) -> tokio::sync::mpsc::Receiver<RuntimeCommand> {
        let (tx, rx) = tokio::sync::mpsc::channel(capacity);
        *lock_unpoisoned(&self.shared.commands) = Some(tx);
        rx
    }

    /// Subscribe to coalesced cooldown changes.
    pub fn cooldown_changes(&self) -> tokio::sync::watch::Receiver<()> {
        self.shared.cooldowns.changes.subscribe()
    }

    /// Drain local cooldown records and explicit clears for the Connection Service.
    pub fn take_cooldown_changes(&self) -> CooldownChanges {
        self.shared.cooldowns.take_changes()
    }

    /// Seed routing from durable state without publishing a local cooldown update.
    pub fn restore_cooldown(
        &self,
        account: &str,
        kind: alan_llm::ProviderFailureKind,
        duration: std::time::Duration,
        reason: String,
    ) {
        self.shared
            .cooldowns
            .restore(account, kind, duration, reason);
    }

    /// Capture current cooldown deadlines for the Connection Service.
    pub fn active_cooldowns(&self) -> std::collections::BTreeMap<String, CooldownEntry> {
        self.shared.cooldowns.snapshot()
    }

    /// Record a cooldown for an account (used by callers and tests).
    pub fn record_cooldown(
        &self,
        account: &str,
        kind: alan_llm::ProviderFailureKind,
        duration: std::time::Duration,
        reason: impl Into<String>,
    ) {
        self.shared
            .cooldowns
            .record(account, kind, duration, reason);
    }

    /// Clear any active cooldown for an account and record an explicit clear cutoff.
    pub fn clear_cooldown(&self, account: &str) {
        self.shared.cooldowns.clear_explicitly(account);
    }
}

/// The stat length for a node: for `events` the caller awaits `Stream::len`.
enum Len {
    Now(u64),
    Events(Stream),
}

impl Drop for LlmFs {
    fn drop(&mut self) {
        let mut state = lock_unpoisoned(&self.state);
        state.fids.retain(|(view, _), _| *view != self.view_id);
        state.next_gen.remove(&self.view_id);
        retire_operations(&mut state, |operation| operation.view_id == self.view_id);
    }
}

fn retire_operations(state: &mut State, matches: impl Fn(&Generation) -> bool) {
    state.gens.retain(|_, generation| {
        if !matches(generation) {
            return true;
        }
        generation.schedule_abort();
        false
    });
}

fn operation_key(view_id: u64, id: &str) -> String {
    format!("{view_id}:{id}")
}

fn reap_terminal_generations(state: &mut State, connection: &str, view_id: u64) {
    let mut terminal_generations = state
        .gens
        .iter()
        .filter(|(_, generation)| {
            generation.view_id == view_id
                && generation.connection_name() == connection
                && generation.is_terminal()
        })
        .map(|(id, generation)| (id.clone(), generation.sequence()))
        .collect::<Vec<_>>();
    if terminal_generations.len() <= RETAIN_TERMINAL_GENERATIONS_PER_CONNECTION {
        return;
    }
    terminal_generations.sort_by_key(|(_, sequence)| *sequence);
    let remove_count = terminal_generations.len() - RETAIN_TERMINAL_GENERATIONS_PER_CONNECTION;
    for (id, _) in terminal_generations.into_iter().take(remove_count) {
        state.gens.remove(&id);
        state.listing_version += 1;
    }
}
