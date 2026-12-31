//! Single-flight SWR and live upstream quota refresh + stdin-only billing key
//! actions on [`Store`].

use std::time::{Duration, Instant};

use nsh_core::prelude::*;
use serde_json::Value;

use crate::cli_bridge::{
    RoutingOverview, clear_billing_key_sync, refresh_quotas_sync, set_billing_key_sync,
};
use crate::state::{Store, spawn_detached};

const SWR_MIN_RETRIGGER_INTERVAL: Duration = Duration::from_secs(15);

/// Reactive state tracking live and background quota refresh operations.
#[derive(Clone, Copy)]
pub(crate) struct QuotaRefreshSignals {
    /// True while a user-initiated live upstream probe is running.
    pub refreshing: Signal<bool>,
    /// Specific account currently being live-probed, or `None` when refreshing all.
    pub refreshing_account: Signal<Option<String>>,
    /// True while a non-blocking background SWR refresh is in flight.
    pub swr_in_flight: Signal<bool>,
    /// Timestamp of the last background SWR dispatch to avoid rapid re-trigger loops.
    pub last_swr_at: Stored<Option<Instant>>,
}

impl QuotaRefreshSignals {
    pub(crate) fn new() -> Self {
        Self {
            refreshing: signal(false),
            refreshing_account: signal(None),
            swr_in_flight: signal(false),
            last_swr_at: stored(None),
        }
    }

    pub(crate) fn is_refreshing_account(&self, account_id: &str) -> bool {
        if !self.refreshing.get() {
            return false;
        }
        self.refreshing_account
            .with(|target| target.is_none() || target.as_deref() == Some(account_id))
    }
}

/// Returns `true` when cached routing data is missing or at least one
/// configured account has an unprobed or stale quota snapshot.
pub(crate) fn routing_needs_swr_refresh(
    overview: Option<&RoutingOverview>,
    stale_secs: u64,
    now_unix: i64,
) -> bool {
    let Some(r) = overview else {
        return true;
    };
    if r.accounts.is_empty() {
        return false;
    }
    let ttl = i64::try_from(stale_secs).unwrap_or(i64::MAX);
    r.accounts.iter().any(|account| {
        let Some(quota) = account.get("quota") else {
            return true;
        };
        let source = quota.get("source").and_then(Value::as_str);
        let is_active_billing = account["has_billing_key"].as_bool().unwrap_or(false)
            || matches!(
                account["preset"]
                    .as_str()
                    .or_else(|| account["provider"].as_str()),
                Some("openrouter" | "opencode_go" | "opencode_zen" | "deepseek" | "commandcode")
            );
        if source == Some("passive_headers") && is_active_billing {
            return true;
        }
        let reference_ts = if source == Some("active_api") {
            quota
                .get("active_captured_at_unix")
                .and_then(Value::as_i64)
                .filter(|&ts| ts > 0)
                .or_else(|| {
                    quota
                        .get("captured_at_unix")
                        .and_then(Value::as_i64)
                        .filter(|&ts| ts > 0)
                })
        } else {
            quota
                .get("captured_at_unix")
                .and_then(Value::as_i64)
                .filter(|&ts| ts > 0)
        };
        match reference_ts {
            None => true,
            Some(ts) => {
                let age = now_unix.saturating_sub(ts);
                age < 0 || age >= ttl
            }
        }
    })
}

impl Store {
    /// Non-blocking, single-flight stale-while-revalidate quota refresh.
    ///
    /// Leaves cached `store.routing` visible immediately while probing any
    /// missing or stale (`>= stale_secs`) accounts in the background and
    /// reloading `store.routing` when done.
    pub fn refresh_quotas_if_stale(&self, stale_secs: u64) {
        if self.quota_refresh.swr_in_flight.get_untracked()
            || self.quota_refresh.refreshing.get_untracked()
        {
            return;
        }
        let has_cached = self.routing.with_untracked(Option::is_some);
        if has_cached
            && self
                .quota_refresh
                .last_swr_at
                .with(|at| at.is_some_and(|t| t.elapsed() < SWR_MIN_RETRIGGER_INTERVAL))
        {
            return;
        }
        let now_unix = chrono::Utc::now().timestamp();
        let needs_refresh = self
            .routing
            .with_untracked(|r| routing_needs_swr_refresh(r.as_ref(), stale_secs, now_unix));
        if !needs_refresh {
            return;
        }

        self.quota_refresh.swr_in_flight.set(true);
        self.quota_refresh
            .last_swr_at
            .with(|at| *at = Some(Instant::now()));
        let store = *self;
        spawn_detached(async move {
            let res = blocking(move || refresh_quotas_sync(None, Some(stale_secs))).await;
            let _ = store.quota_refresh.swr_in_flight.try_set(false);
            match res {
                Ok(Ok(overview)) => {
                    let _ = store.routing.try_set(Some(overview));
                }
                Ok(Err(err)) => {
                    tracing::debug!(error = %err, "background SWR quota refresh failed");
                }
                Err(err) => {
                    tracing::debug!(error = %err, "background SWR quota refresh task failed");
                }
            }
        });
    }

    /// Runs a real upstream quota probe for all accounts (`None`) or one
    /// account (`Some(id)`), then reloads `store.routing`.
    pub fn force_refresh_quotas(&self, account: Option<String>) {
        if self.quota_refresh.refreshing.get_untracked() {
            return;
        }
        self.quota_refresh.refreshing.set(true);
        self.quota_refresh.refreshing_account.set(account.clone());
        self.quota_refresh.last_swr_at.with(|at| *at = None);
        let store = *self;
        spawn_detached(async move {
            let target = account.clone();
            let res = blocking(move || refresh_quotas_sync(target.as_deref(), None)).await;
            let _ = store.quota_refresh.refreshing.try_set(false);
            let _ = store.quota_refresh.refreshing_account.try_set(None);
            match res {
                Ok(Ok(overview)) => {
                    let _ = store.routing.try_set(Some(overview));
                    let msg = match account {
                        Some(id) => format!("Refreshed quota for {id}."),
                        None => "Account quotas refreshed.".to_string(),
                    };
                    let _ = store.toast.try_set(Some((msg, true)));
                }
                Ok(Err(err)) => {
                    let _ = store.toast.try_set(Some((format!("{err:#}"), false)));
                }
                Err(err) => {
                    let _ = store.toast.try_set(Some((format!("{err}"), false)));
                }
            }
        });
    }

    /// Pipes an optional read-only OpenAI/Anthropic Admin billing key strictly
    /// via child stdin to `alan account set-billing-key <id> --api-key-stdin`
    /// and reloads `store.routing`. Never logs or stores the secret.
    pub fn set_billing_key(&self, account: String, secret: String) {
        if self.cli_busy.get_untracked() {
            return;
        }
        let trimmed = secret.trim().to_string();
        if trimmed.is_empty() || trimmed.contains(['\r', '\n']) {
            self.toast.set(Some((
                "Enter a single-line read-only Admin billing key.".into(),
                false,
            )));
            return;
        }
        self.cli_busy.set(true);
        let store = *self;
        spawn_detached(async move {
            let acct = account.clone();
            let res = blocking(move || set_billing_key_sync(&acct, &trimmed)).await;
            let _ = store.cli_busy.try_set(false);
            match res {
                Ok(Ok(overview)) => {
                    let _ = store.routing.try_set(Some(overview));
                    let _ = store.toast.try_set(Some((
                        format!("Saved read-only billing key for {account}."),
                        true,
                    )));
                }
                Ok(Err(_)) | Err(_) => {
                    let _ = store.toast.try_set(Some((
                        "Couldn’t save billing key. Check the key and official account endpoint."
                            .into(),
                        false,
                    )));
                }
            }
        });
    }

    /// Removes an account's optional read-only Admin billing key and reloads
    /// `store.routing`.
    pub fn clear_billing_key(&self, account: String) {
        if self.cli_busy.get_untracked() {
            return;
        }
        self.cli_busy.set(true);
        let store = *self;
        spawn_detached(async move {
            let acct = account.clone();
            let res = blocking(move || clear_billing_key_sync(&acct)).await;
            let _ = store.cli_busy.try_set(false);
            match res {
                Ok(Ok(overview)) => {
                    let _ = store.routing.try_set(Some(overview));
                    let _ = store
                        .toast
                        .try_set(Some((format!("Removed billing key for {account}."), true)));
                }
                Ok(Err(err)) => {
                    let _ = store.toast.try_set(Some((format!("{err:#}"), false)));
                }
                Err(err) => {
                    let _ = store.toast.try_set(Some((format!("{err}"), false)));
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: i64 = 1_767_080_000;

    #[test]
    fn swr_staleness_detects_missing_unprobed_and_stale_accounts() {
        assert!(routing_needs_swr_refresh(None, 120, NOW));

        let empty = RoutingOverview {
            accounts: vec![],
            pools: vec![],
            roles: vec![],
        };
        assert!(!routing_needs_swr_refresh(Some(&empty), 120, NOW));

        let fresh = RoutingOverview {
            accounts: vec![json!({
                "id": "openrouter-main",
                "quota": { "captured_at_unix": NOW - 60 }
            })],
            pools: vec![],
            roles: vec![],
        };
        assert!(!routing_needs_swr_refresh(Some(&fresh), 120, NOW));

        let stale = RoutingOverview {
            accounts: vec![json!({
                "id": "openrouter-main",
                "quota": { "captured_at_unix": NOW - 125 }
            })],
            pools: vec![],
            roles: vec![],
        };
        assert!(routing_needs_swr_refresh(Some(&stale), 120, NOW));

        let unprobed = RoutingOverview {
            accounts: vec![json!({
                "id": "chatgpt-main",
                "quota": { "captured_at_unix": null }
            })],
            pools: vec![],
            roles: vec![],
        };
        assert!(routing_needs_swr_refresh(Some(&unprobed), 120, NOW));

        let passive_masked = RoutingOverview {
            accounts: vec![json!({
                "id": "openrouter-main",
                "preset": "openrouter",
                "quota": {
                    "source": "active_api",
                    "captured_at_unix": NOW - 5,
                    "active_captured_at_unix": NOW - 300
                }
            })],
            pools: vec![],
            roles: vec![],
        };
        assert!(routing_needs_swr_refresh(Some(&passive_masked), 120, NOW));
    }

    #[test]
    fn swr_refresh_skips_when_already_fresh_or_in_flight() {
        let (mut harness, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            let now = chrono::Utc::now().timestamp();
            store.routing.set(Some(RoutingOverview {
                accounts: vec![json!({
                    "id": "openrouter-main",
                    "quota": { "captured_at_unix": now - 10 }
                })],
                pools: vec![],
                roles: vec![],
            }));
            store.refresh_quotas_if_stale(120);
            assert!(
                !store.quota_refresh.swr_in_flight.get_untracked(),
                "fresh cached routing must not spawn background SWR probe"
            );

            // Already refreshing manually prevents concurrent SWR.
            store.quota_refresh.refreshing.set(true);
            store.routing.set(None);
            store.refresh_quotas_if_stale(120);
            assert!(!store.quota_refresh.swr_in_flight.get_untracked());
            assert!(store.quota_refresh.is_refreshing_account("openrouter-main"));

            store
                .quota_refresh
                .refreshing_account
                .set(Some("deepseek-main".into()));
            assert!(store.quota_refresh.is_refreshing_account("deepseek-main"));
            assert!(!store.quota_refresh.is_refreshing_account("openrouter-main"));
        });
    }
}
