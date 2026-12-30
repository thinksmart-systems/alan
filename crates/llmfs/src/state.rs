//! Shared routing state: accounts, pools, cooldowns, affinity, and events.
//!
//! `Shared` is the long-lived, `Arc`-cloned half of the file server. A
//! `Generation` captures an `Arc<Shared>` so it can resolve pool candidates and
//! record cooldowns/events after the file-server state lock is released.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex as StdMutex};

use crate::accounts::Account;
use crate::connection::Connection;
use crate::events::{EventKind, EventLog, EventRecord};
use crate::pools::Pool;
use crate::quota::QuotaSync;
use crate::routing::{AffinityTable, Candidate, CooldownTable};

/// Long-lived routing state shared by the tree and every Generation.
pub(crate) struct Shared {
    accounts: StdMutex<BTreeMap<String, Arc<Account>>>,
    pools: StdMutex<BTreeMap<String, Arc<Pool>>>,
    /// Deprecated `connections/<name>` callables, kept until Slice 4.
    legacy: StdMutex<BTreeMap<String, Arc<Connection>>>,
    /// Optional account identity preserved on single-connection snapshots so
    /// settled usage still routes back to the live account's ledger.
    snapshot_account: Option<String>,
    pub(crate) cooldowns: Arc<CooldownTable>,
    pub(crate) affinity: Arc<AffinityTable>,
    pub(crate) events: Arc<EventLog>,
    pub(crate) quota_sync: Arc<QuotaSync>,
    pub(crate) commands: StdMutex<Option<tokio::sync::mpsc::Sender<crate::RuntimeCommand>>>,
}

impl Shared {
    pub(crate) fn new() -> Self {
        Self {
            accounts: StdMutex::new(BTreeMap::new()),
            pools: StdMutex::new(BTreeMap::new()),
            legacy: StdMutex::new(BTreeMap::new()),
            snapshot_account: None,
            cooldowns: Arc::new(CooldownTable::new()),
            affinity: Arc::new(AffinityTable::new()),
            events: Arc::new(EventLog::new()),
            quota_sync: Arc::new(QuotaSync::new()),
            commands: StdMutex::new(None),
        }
    }

    pub(crate) fn routing_snapshot(&self) -> Self {
        Self {
            cooldowns: self.cooldowns.clone(),
            affinity: self.affinity.clone(),
            events: self.events.clone(),
            quota_sync: self.quota_sync.clone(),
            ..Self::new()
        }
    }

    pub(crate) fn connection_usage_snapshot(&self, account: Option<String>) -> Self {
        Self {
            snapshot_account: account,
            quota_sync: self.quota_sync.clone(),
            ..Self::new()
        }
    }

    pub(crate) fn is_snapshot_account(&self, name: &str) -> bool {
        self.snapshot_account.as_deref() == Some(name)
    }

    pub(crate) fn legacy(&self, name: &str) -> Option<Arc<Connection>> {
        self.legacy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(name)
            .cloned()
    }

    pub(crate) fn insert_legacy(&self, name: impl Into<String>, connection: Arc<Connection>) {
        self.legacy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(name.into(), connection);
    }

    pub(crate) fn remove_legacy(&self, name: &str) -> bool {
        self.legacy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(name)
            .is_some()
    }

    pub(crate) fn legacy_names(&self) -> Vec<String> {
        self.legacy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .keys()
            .cloned()
            .collect()
    }

    pub(crate) fn account(&self, name: &str) -> Option<Arc<Account>> {
        self.accounts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(name)
            .cloned()
    }

    pub(crate) fn pool(&self, name: &str) -> Option<Arc<Pool>> {
        self.pools
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(name)
            .cloned()
    }

    pub(crate) fn insert_account(&self, account: Arc<Account>) {
        self.accounts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(account.name.clone(), account);
    }

    pub(crate) fn insert_pool(&self, pool: Arc<Pool>) {
        self.pools
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(pool.name.clone(), pool);
    }

    pub(crate) fn remove_account(&self, name: &str) -> bool {
        let mut accounts = crate::lock_unpoisoned(&self.accounts);
        let removed = accounts.remove(name).is_some();
        if removed {
            self.cooldowns.clear(name);
            self.affinity.clear_account(name);
        }
        removed
    }

    pub(crate) fn remove_pool(&self, name: &str) -> bool {
        let mut pools = crate::lock_unpoisoned(&self.pools);
        let removed = pools.remove(name).is_some();
        if removed {
            self.affinity.clear(name);
        }
        removed
    }

    pub(crate) fn select_pool(
        &self,
        pool: &Arc<Pool>,
        candidate: &Candidate,
        connection: &Arc<Connection>,
        model: &str,
    ) {
        let pools = crate::lock_unpoisoned(&self.pools);
        let accounts = crate::lock_unpoisoned(&self.accounts);
        if pools
            .get(&pool.name)
            .is_some_and(|live| Arc::ptr_eq(live, pool))
            && accounts
                .get(&candidate.account)
                .and_then(|account| account.call(&candidate.model))
                .is_some_and(|live| Arc::ptr_eq(&live, connection))
        {
            self.affinity.set_sticky(&pool.name, &candidate.account);
            self.events.emit(
                EventRecord::new(EventKind::Selection)
                    .pool(&pool.name)
                    .account(&candidate.account)
                    .provider(&connection.provider_name)
                    .model(model),
            );
        }
    }

    pub(crate) fn record_candidate_cooldown(
        &self,
        candidate: &Candidate,
        connection: &Arc<Connection>,
        kind: alan_llm::ProviderFailureKind,
        duration: std::time::Duration,
        reason: &str,
    ) -> bool {
        let accounts = crate::lock_unpoisoned(&self.accounts);
        let live = accounts
            .get(&candidate.account)
            .and_then(|account| account.call(&candidate.model));
        if live.is_some_and(|live| Arc::ptr_eq(&live, connection)) {
            self.cooldowns
                .record(&candidate.account, kind, duration, reason);
            return true;
        }
        false
    }

    pub(crate) fn account_names(&self) -> Vec<String> {
        self.accounts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .keys()
            .cloned()
            .collect()
    }

    pub(crate) fn pool_names(&self) -> Vec<String> {
        self.pools
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .keys()
            .cloned()
            .collect()
    }
}
