//! `/mnt/llm/accounts/<account>`: configured provider accounts (ADR-0065 §3).
//!
//! An account groups the callable Connections for one credential across models.
//! `info` carries only an opaque `credential_ref`; secret bytes never enter this
//! tree. `quota` and `cooldown` are honest projections: absent upstream data is
//! `unknown`, never an invented zero.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use alan_llm::quota::AccountQuotaSnapshot;
use alan_llm::routing::{ProtocolDriver, ProviderPreset};

use crate::generation::Connection;
use crate::render_json_doc;
use crate::routing::CooldownTable;

/// One configured account and its per-model callable Connections.
pub(crate) struct Account {
    pub name: String,
    pub preset: Option<ProviderPreset>,
    pub driver: Option<ProtocolDriver>,
    pub base_url: Option<String>,
    pub credential_ref: Option<String>,
    enabled: AtomicBool,
    quota: StdMutex<Option<AccountQuotaSnapshot>>,
    calls: StdMutex<BTreeMap<String, Arc<Connection>>>,
    models_version: AtomicU32,
    info_version: AtomicU32,
}

impl Account {
    pub(crate) fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            preset: None,
            driver: None,
            base_url: None,
            credential_ref: None,
            enabled: AtomicBool::new(true),
            quota: StdMutex::new(None),
            calls: StdMutex::new(BTreeMap::new()),
            models_version: AtomicU32::new(0),
            info_version: AtomicU32::new(0),
        }
    }

    pub(crate) fn with_metadata(
        mut self,
        preset: Option<ProviderPreset>,
        driver: Option<ProtocolDriver>,
        base_url: Option<String>,
        credential_ref: Option<String>,
    ) -> Self {
        self.preset = preset;
        self.driver = driver;
        self.base_url = base_url;
        self.credential_ref = credential_ref;
        self
    }

    /// Register (or replace) the callable Connection for `model`.
    pub(crate) fn insert_call(&self, model: impl Into<String>, connection: Arc<Connection>) {
        let model = model.into();
        let mut calls = self.calls.lock().expect("account calls poisoned");
        calls.insert(model, connection);
        self.models_version.fetch_add(1, Ordering::Relaxed);
        self.info_version.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn call(&self, model: &str) -> Option<Arc<Connection>> {
        self.calls
            .lock()
            .expect("account calls poisoned")
            .get(model)
            .cloned()
    }

    pub(crate) fn models(&self) -> Vec<String> {
        self.calls
            .lock()
            .expect("account calls poisoned")
            .keys()
            .cloned()
            .collect()
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub(crate) fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
        self.info_version.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn set_quota(&self, snapshot: Option<AccountQuotaSnapshot>) {
        *self.quota.lock().expect("account quota poisoned") = snapshot;
        self.info_version.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn quota(&self) -> Option<AccountQuotaSnapshot> {
        self.quota.lock().expect("account quota poisoned").clone()
    }

    pub(crate) fn models_version(&self) -> u32 {
        self.models_version.load(Ordering::Relaxed)
    }

    pub(crate) fn info_version(&self) -> u32 {
        self.info_version.load(Ordering::Relaxed)
    }

    /// `accounts/<account>/info`: non-secret metadata only.
    pub(crate) fn info_doc(&self) -> String {
        render_json_doc(serde_json::json!({
            "version": 1,
            "account": self.name,
            "preset": self.preset.map(ProviderPreset::as_str),
            "driver": self.driver.map(ProtocolDriver::as_str),
            "base_url": self.base_url,
            "enabled": self.enabled(),
            // Opaque reference only; the Host resolves the actual secret.
            "credential_ref": self.credential_ref,
            "models": self.models(),
        }))
    }

    /// `accounts/<account>/models`: the account's model catalog.
    pub(crate) fn models_doc(&self) -> String {
        let models: Vec<serde_json::Value> = self
            .calls
            .lock()
            .expect("account calls poisoned")
            .iter()
            .map(|(model, connection)| {
                let live = connection.live_models();
                serde_json::json!({
                    "slug": model,
                    "provider": connection.provider_name,
                    "generation": connection.generation_supported,
                    "decisions": connection.decisions_supported,
                    "calibration": connection.decision_calibration,
                    "live": live.is_some(),
                })
            })
            .collect();
        render_json_doc(serde_json::json!({
            "version": 1,
            "account": self.name,
            "models": models,
        }))
    }

    /// `accounts/<account>/quota`: honest snapshot, `unknown` when unavailable.
    pub(crate) fn quota_doc(&self) -> String {
        let snapshot = self.quota();
        let body = match snapshot {
            Some(snapshot) => snapshot.to_json(),
            None => serde_json::json!({
                "preset": self.preset.map(ProviderPreset::as_str),
                "captured_at_unix": null,
                "availability": "unknown",
                "windows": [],
                "balance": {"kind": "unknown"},
            }),
        };
        render_json_doc(serde_json::json!({
            "version": 1,
            "account": self.name,
            "quota": body,
        }))
    }

    /// `accounts/<account>/cooldown`: active cooldown state.
    pub(crate) fn cooldown_doc(&self, cooldowns: &CooldownTable) -> String {
        let entry = cooldowns.active(&self.name);
        let body = match entry {
            Some(entry) => serde_json::json!({
                "active": true,
                "kind": entry.kind.as_str(),
                "until_unix": entry.until_unix,
                "remaining_secs": entry.remaining_secs(std::time::Instant::now()),
                "reason": entry.reason,
            }),
            None => serde_json::json!({ "active": false }),
        };
        render_json_doc(serde_json::json!({
            "version": 1,
            "account": self.name,
            "cooldown": body,
        }))
    }
}
