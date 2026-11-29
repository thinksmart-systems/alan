//! Shared routing state: accounts, pools, cooldowns, affinity, and events.
//!
//! `Shared` is the long-lived, `Arc`-cloned half of the file server. A
//! `Generation` captures an `Arc<Shared>` so it can resolve pool candidates and
//! record cooldowns/events after the file-server state lock is released.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex as StdMutex};

use crate::accounts::Account;
use crate::connection::Connection;
use crate::events::EventLog;
use crate::pools::Pool;
use crate::routing::{AffinityTable, CooldownTable};

/// Long-lived routing state shared by the tree and every Generation.
pub(crate) struct Shared {
    accounts: StdMutex<BTreeMap<String, Arc<Account>>>,
    pools: StdMutex<BTreeMap<String, Arc<Pool>>>,
    /// Deprecated `connections/<name>` callables, kept until Slice 4.
    legacy: StdMutex<BTreeMap<String, Arc<Connection>>>,
    pub(crate) cooldowns: CooldownTable,
    pub(crate) affinity: AffinityTable,
    pub(crate) events: EventLog,
}

impl Shared {
    pub(crate) fn new() -> Self {
        Self {
            accounts: StdMutex::new(BTreeMap::new()),
            pools: StdMutex::new(BTreeMap::new()),
            legacy: StdMutex::new(BTreeMap::new()),
            cooldowns: CooldownTable::new(),
            affinity: AffinityTable::new(),
            events: EventLog::new(),
        }
    }

    pub(crate) fn legacy(&self, name: &str) -> Option<Arc<Connection>> {
        self.legacy
            .lock()
            .expect("legacy connections poisoned")
            .get(name)
            .cloned()
    }

    pub(crate) fn insert_legacy(&self, name: impl Into<String>, connection: Arc<Connection>) {
        self.legacy
            .lock()
            .expect("legacy connections poisoned")
            .insert(name.into(), connection);
    }

    pub(crate) fn remove_legacy(&self, name: &str) -> bool {
        self.legacy
            .lock()
            .expect("legacy connections poisoned")
            .remove(name)
            .is_some()
    }

    pub(crate) fn legacy_names(&self) -> Vec<String> {
        self.legacy
            .lock()
            .expect("legacy connections poisoned")
            .keys()
            .cloned()
            .collect()
    }

    pub(crate) fn account(&self, name: &str) -> Option<Arc<Account>> {
        self.accounts
            .lock()
            .expect("accounts poisoned")
            .get(name)
            .cloned()
    }

    pub(crate) fn pool(&self, name: &str) -> Option<Arc<Pool>> {
        self.pools
            .lock()
            .expect("pools poisoned")
            .get(name)
            .cloned()
    }

    pub(crate) fn insert_account(&self, account: Arc<Account>) {
        self.accounts
            .lock()
            .expect("accounts poisoned")
            .insert(account.name.clone(), account);
    }

    pub(crate) fn insert_pool(&self, pool: Arc<Pool>) {
        self.pools
            .lock()
            .expect("pools poisoned")
            .insert(pool.name.clone(), pool);
    }

    pub(crate) fn remove_account(&self, name: &str) -> bool {
        self.accounts
            .lock()
            .expect("accounts poisoned")
            .remove(name)
            .is_some()
    }

    pub(crate) fn remove_pool(&self, name: &str) -> bool {
        self.pools
            .lock()
            .expect("pools poisoned")
            .remove(name)
            .is_some()
    }

    pub(crate) fn account_names(&self) -> Vec<String> {
        self.accounts
            .lock()
            .expect("accounts poisoned")
            .keys()
            .cloned()
            .collect()
    }

    pub(crate) fn pool_names(&self) -> Vec<String> {
        self.pools
            .lock()
            .expect("pools poisoned")
            .keys()
            .cloned()
            .collect()
    }
}
