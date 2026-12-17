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

#[derive(Default)]
struct QuotaState {
    snapshot: Option<AccountQuotaSnapshot>,
    version: u32,
}

/// One configured account and its per-model callable Connections.
pub(crate) struct Account {
    pub name: String,
    pub preset: Option<ProviderPreset>,
    pub driver: Option<ProtocolDriver>,
    pub base_url: Option<String>,
    pub credential_ref: Option<String>,
    enabled: AtomicBool,
    quota: Arc<StdMutex<QuotaState>>,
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
            quota: Arc::default(),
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
        self.base_url = base_url.as_deref().and_then(sanitized_base_url);
        self.credential_ref = credential_ref;
        self
    }

    /// Capture account metadata and share quota updates. The role fills its own callable map.
    pub(crate) fn snapshot_for_role(&self) -> Self {
        Self {
            name: self.name.clone(),
            preset: self.preset,
            driver: self.driver,
            base_url: self.base_url.clone(),
            credential_ref: self.credential_ref.clone(),
            enabled: AtomicBool::new(self.enabled()),
            quota: self.quota.clone(),
            calls: StdMutex::new(BTreeMap::new()),
            models_version: AtomicU32::new(0),
            info_version: AtomicU32::new(0),
        }
    }

    /// Register (or replace) the callable Connection for `model`.
    pub(crate) fn insert_call(&self, model: impl Into<String>, connection: Arc<Connection>) {
        let model = model.into();
        let mut calls = self
            .calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        calls.insert(model, connection);
        self.models_version.fetch_add(1, Ordering::Relaxed);
        self.info_version.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn call(&self, model: &str) -> Option<Arc<Connection>> {
        self.calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(model)
            .cloned()
    }

    pub(crate) fn models(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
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
        let mut quota = self
            .quota
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        quota.snapshot = snapshot;
        quota.version = quota.version.wrapping_add(1);
        self.info_version.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn quota(&self) -> Option<AccountQuotaSnapshot> {
        self.quota
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .snapshot
            .clone()
    }

    pub(crate) fn quota_version(&self) -> u32 {
        self.quota
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .version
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
            .unwrap_or_else(|poisoned| poisoned.into_inner())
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

fn secret_query_key(key: &str) -> bool {
    let key: String = key
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|ch| ch.to_ascii_lowercase())
        .collect();
    matches!(
        key.as_str(),
        "key" | "auth" | "authorization" | "bearer" | "signature" | "sig" | "credential" | "code"
    ) || [
        "apikey",
        "accesskey",
        "subscriptionkey",
        "privatekey",
        "token",
        "secret",
        "password",
        "credential",
        "signature",
    ]
    .iter()
    .any(|part| key.contains(part))
}

/// Check that a provider endpoint is an HTTP(S) URL with no embedded credentials.
pub fn validate_base_url(value: &str) -> anyhow::Result<()> {
    let url = parse_base_url(value).ok_or_else(|| anyhow::anyhow!("invalid provider base_url"))?;
    anyhow::ensure!(
        url.username().is_empty()
            && url.password().is_none()
            && !url.query_pairs().any(|(key, _)| secret_query_key(&key)),
        "provider base_url must not contain credentials"
    );
    Ok(())
}

/// Project an existing endpoint without credentials or a fragment.
pub fn sanitized_base_url(value: &str) -> Option<String> {
    let mut url = parse_base_url(value)?;
    url.set_username("").ok()?;
    url.set_password(None).ok()?;
    if url.query_pairs().any(|(key, _)| secret_query_key(&key)) {
        let pairs: Vec<_> = url
            .query_pairs()
            .filter(|(key, _)| !secret_query_key(key))
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
        url.set_query(None);
        if !pairs.is_empty() {
            url.query_pairs_mut().extend_pairs(pairs);
        }
    }
    url.set_fragment(None);
    Some(url.into())
}

fn parse_base_url(value: &str) -> Option<url::Url> {
    let url = url::Url::parse(value).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.has_host()).then_some(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_urls_reject_encoded_secrets_and_sanitize_existing_metadata() {
        let base = "https://private-user:secret@example.test/v1?api%5Fkey=secret&version=2#private";
        assert!(validate_base_url(base).is_err());
        assert_eq!(
            sanitized_base_url(base).as_deref(),
            Some("https://example.test/v1?version=2")
        );
        for url in [
            "https://example.test/v1?X-Amz-Security-Token=secret",
            "https://example.test/v1?access-token=secret",
            "https://user@example.test/v1",
        ] {
            assert!(validate_base_url(url).is_err());
        }
        assert!(validate_base_url("https://example.test/v1?api-version=2").is_ok());
        let account = Account::new("test").with_metadata(None, None, Some(base.into()), None);
        let doc = account.info_doc();
        assert!(!doc.contains("secret") && !doc.contains("private"));
    }
}
