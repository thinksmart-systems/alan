//! Provider routing control contract and read-only Process routing projection.
//!
//! Reads only `/mnt/llm` and the Process-owned `machine/ui` projections. Never reads secrets.

use std::{collections::BTreeMap, future::Future, pin::Pin, sync::Arc};

use serde_json::Value;

#[cfg(test)]
pub(super) use super::quota_view::quota_summary;
pub(super) use super::quota_view::{
    QuotaTone, quota_summary_at, quota_tone_at, select_pool_candidate,
};

/// A configured Connection account and its public runtime telemetry.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoutingAccount {
    /// Connection account ID.
    pub id: String,
    /// Provider preset.
    pub provider: String,
    /// Configured model, if available.
    pub model: Option<String>,
    /// Active + cached model slugs known for this account.
    pub models: Vec<String>,
    /// Whether this account provides calibrated native decisions (e.g. TypeSafe Jev).
    pub calibrated: bool,
    /// Whether an optional read-only Admin billing key is configured for this account.
    pub has_billing_key: bool,
    /// Public JSON from the account's quota file.
    pub quota: Option<Value>,
    /// Public JSON from the account's cooldown file.
    pub cooldown: Option<Value>,
}

impl RoutingAccount {
    pub(super) fn quota_label(&self) -> String {
        super::quota_view::account_list_quota_label(self, super::quota_view::unix_now())
    }
}

/// A model in the ordered candidate list of a routing pool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutingCandidate {
    /// Connection account ID.
    pub account: String,
    /// Raw provider model ID, including its provider prefix if any.
    pub model: String,
}

/// Pool rules and recorded affinity.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoutingPool {
    /// Pool ID.
    pub id: String,
    /// Routing strategy.
    pub strategy: String,
    /// Ordered candidates.
    pub candidates: Vec<RoutingCandidate>,
    /// Explicit account pin.
    pub pin: Option<String>,
    /// Sticky account from recorded affinity.
    pub sticky: Option<String>,
    /// Whether the pool may use an alternative model.
    pub cross_model_fallback: bool,
}

/// A named Connection role.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RoutingRole {
    /// Ordinary generation.
    Default,
    /// Fast evaluation.
    System1,
    /// Deep evaluation.
    System2,
}

impl RoutingRole {
    pub(super) const ALL: [Self; 3] = [Self::Default, Self::System1, Self::System2];

    /// Name in the alan9 namespace.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::System1 => "system1",
            Self::System2 => "system2",
        }
    }
}

/// Secret-free Connection Service snapshot for the routing modal.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoutingOverview {
    /// Configured accounts and their telemetry.
    pub accounts: Vec<RoutingAccount>,
    /// Configured pools and their affinity.
    pub pools: Vec<RoutingPool>,
    /// Configured role targets as llmfs-relative paths. Absent roles are withheld.
    pub roles: BTreeMap<RoutingRole, String>,
}

impl RoutingOverview {
    pub(super) fn pool_in_use(&self, id: &str) -> bool {
        self.roles
            .values()
            .any(|target| target.strip_prefix("pools/") == Some(id))
    }
}

/// Request to the Host's Connection Service adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoutingControl {
    /// Read the current overview.
    Overview,
    /// Refresh a single account, or all accounts when absent.
    RefreshQuotas {
        /// Account to refresh.
        account: Option<String>,
    },
    /// Refresh only accounts missing a snapshot or older than `stale_secs` (SWR).
    RefreshStaleQuotas {
        /// Optional account to refresh, or all stale accounts when absent.
        account: Option<String>,
        /// Freshness window in seconds (`120` for UI SWR).
        stale_secs: u64,
    },
    /// Bind a role to a callable target, or withhold it when absent.
    SetRole {
        /// Role to change.
        role: RoutingRole,
        /// llmfs-relative callable path. The Host validates and normalizes it.
        target: Option<String>,
    },
    /// Pin or unpin a pool's account while keeping sticky affinity.
    SetPoolPin {
        /// Pool to change.
        pool: String,
        /// Candidate account to pin.
        account: Option<String>,
    },
    /// Clear sticky affinity and the explicit pin.
    ClearPoolAffinity {
        /// Pool to change.
        pool: String,
    },
    /// Create a pool.
    CreatePool {
        /// New pool ID. The Host rejects an existing ID.
        id: String,
        /// Pool strategy (`ordered`, `quota_aware`, or `calibrated_first`).
        strategy: String,
        /// Candidates in priority order.
        candidates: Vec<RoutingCandidate>,
        /// Whether the pool may fall back across models.
        cross_model_fallback: bool,
        /// Optional role to bind to `pools/<id>` on creation.
        bind_role: Option<RoutingRole>,
    },
    /// Update an existing pool's strategy, candidates, and cross-model fallback policy.
    UpdatePool {
        /// Pool ID.
        id: String,
        /// Pool strategy (`ordered`, `quota_aware`, or `calibrated_first`).
        strategy: String,
        /// Candidates in priority order.
        candidates: Vec<RoutingCandidate>,
        /// Whether the pool may fall back across models.
        cross_model_fallback: bool,
    },
    /// Remove an unused pool. The Host revalidates that it is unreferenced before removal.
    RemovePool {
        /// Pool to remove.
        pool: String,
    },
}

/// Fresh overview returned after reading or applying a routing control.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoutingResult {
    /// Current Connection Service projection.
    pub overview: RoutingOverview,
    /// Optional user-facing receipt, including when saved changes take effect.
    pub notice: Option<String>,
}

/// Future returned by the routing handler.
pub type RoutingControlFuture =
    Pin<Box<dyn Future<Output = anyhow::Result<RoutingResult>> + Send + 'static>>;

/// Host-local routing handler supplied to the file-backed TUI.
pub type RoutingControlHandler =
    Arc<dyn Fn(RoutingControl) -> RoutingControlFuture + Send + Sync + 'static>;

pub(super) const UNKNOWN_QUOTA: &str = "quota unknown";

/// Concise routing state for the status bar, `/model`, and Ctrl+T panel.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct RoutingSnapshot {
    pub account: Option<String>,
    pub model: Option<String>,
    pub pool: Option<String>,
    pub active_quota_account: Option<String>,
    pub quota: Option<String>,
    pub quota_tone: QuotaTone,
    pub quota_raw: Option<Value>,
    pub cooldown: Option<String>,
    pub pin: Option<String>,
    pub cooling: usize,
    pub actual_account: Option<String>,
    pub actual_model: Option<String>,
    pub actual_pool: Option<String>,
    pub fallback_from: Option<String>,
    pub fallback_reason: Option<String>,
}

impl RoutingSnapshot {
    /// One-line suffix for the status bar (`pool coding · quota 5h 42% · cool 30s`).
    #[cfg(test)]
    pub(super) fn bar_suffix(&self) -> Option<String> {
        self.suffix(false)
    }

    pub(super) fn bar_pool_segment(&self) -> Option<String> {
        self.pool
            .as_deref()
            .filter(|value| !value.is_empty())
            .map(|pool| format!("pool {pool}"))
    }

    pub(super) fn bar_quota_segment(&self) -> Option<&str> {
        self.quota
            .as_deref()
            .filter(|value| !value.is_empty() && *value != UNKNOWN_QUOTA)
    }

    pub(super) fn bar_cooldown_segment(&self) -> Option<&str> {
        self.cooldown
            .as_deref()
            .filter(|value| !value.is_empty() && *value != "cool none")
    }

    pub(super) fn status_suffix(&self) -> Option<String> {
        self.suffix(true)
    }

    fn suffix(&self, include_unknown_quota: bool) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(pool) = self.pool.as_deref().filter(|value| !value.is_empty()) {
            parts.push(format!("pool {pool}"));
        }
        let quota = self
            .quota
            .as_deref()
            .filter(|value| !value.is_empty())
            .unwrap_or(UNKNOWN_QUOTA);
        if include_unknown_quota || quota != UNKNOWN_QUOTA {
            parts.push(quota.to_string());
        }
        if let Some(cooldown) = self.cooldown.as_deref()
            && cooldown != "cool none"
        {
            parts.push(cooldown.to_string());
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join(" · "))
        }
    }

    /// Actual account and model stamped by the ordinary generation operation.
    pub(super) fn provenance_line(&self) -> Option<String> {
        let account = super::model::safe(self.actual_account.as_deref()?);
        let model = super::model::safe(self.actual_model.as_deref()?);
        let mut line = format!("actual {account} / {model}");
        if let Some(pool) = self.actual_pool.as_deref().filter(|s| !s.is_empty()) {
            line.push_str(&format!(" via pool {}", super::model::safe(pool)));
        }
        if let Some(reason) = self.fallback_reason.as_deref().filter(|s| !s.is_empty()) {
            let reason = super::model::safe(reason);
            if let Some(from) = self.fallback_from.as_deref().filter(|s| !s.is_empty()) {
                line.push_str(&format!(
                    " (fallback from {}: {reason})",
                    super::model::safe(from)
                ));
            } else {
                line.push_str(&format!(" (fallback: {reason})"));
            }
        }
        Some(line)
    }
}

/// Owner-pinned routing projection.
#[derive(Clone, Default)]
pub(super) struct RoutingProjection {
    pub owner: String,
    pub snapshot: Option<RoutingSnapshot>,
}

impl RoutingProjection {
    pub(super) fn apply(&mut self, owner: &str, snapshot: Option<RoutingSnapshot>) {
        owner.clone_into(&mut self.owner);
        self.snapshot = snapshot;
    }

    pub(super) fn known(&self) -> Option<&RoutingSnapshot> {
        self.snapshot.as_ref()
    }
}

impl super::FileBackedApp {
    pub(super) fn apply_routing(&mut self, owner: &str, snapshot: Option<RoutingSnapshot>) {
        self.routing.apply(owner, snapshot);
    }
}

/// Read the current routing state for one Agent Process owner.
pub(super) async fn read_routing(
    shell: &alan_shell::Shell,
    owner: &str,
) -> Option<RoutingSnapshot> {
    let model = super::model::read_model(shell, owner).await?;
    read_routing_for_model(shell, &model).await
}

pub(super) async fn read_routing_for_model(
    shell: &alan_shell::Shell,
    model: &alan_agent_protocol::UiModelSnapshot,
) -> Option<RoutingSnapshot> {
    let binding = model.active.as_ref().or(model.selected_next.as_ref())?;
    let account = binding.profile.clone();
    let model_name = binding.model.clone();
    let mut snapshot = RoutingSnapshot {
        account: Some(account.clone()),
        model: Some(model_name),
        ..Default::default()
    };

    let now_unix = super::quota_view::unix_now();
    if binding.provider == "pool" {
        let status = read_json(shell, &format!("/mnt/llm/pools/{account}/status"))
            .await
            .unwrap_or_default();
        snapshot.pool = Some(account.clone());
        snapshot.pin = status
            .get("pin")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        if let Some(candidates) = status.get("candidates").and_then(Value::as_array) {
            snapshot.cooling = candidates
                .iter()
                .filter(|candidate| candidate.get("cooling").and_then(Value::as_bool) == Some(true))
                .count();
        }
        let last_gen_account = model
            .last_generation
            .as_ref()
            .map(|g| g.actual_account.as_str());
        if let Some(candidate) = select_pool_candidate(&status, last_gen_account) {
            snapshot.active_quota_account = Some(candidate.clone());
            if let Some(quota) =
                read_json(shell, &format!("/mnt/llm/accounts/{candidate}/quota")).await
            {
                snapshot.quota = Some(quota_summary_at(&quota, now_unix));
                snapshot.quota_tone = quota_tone_at(&quota, now_unix);
                snapshot.quota_raw = Some(quota);
            }
            if let Some(cooldown) =
                read_json(shell, &format!("/mnt/llm/accounts/{candidate}/cooldown")).await
            {
                snapshot.cooldown = Some(cooldown_summary(&cooldown));
            }
        }
    } else {
        snapshot.active_quota_account = Some(account.clone());
        if let Some(quota) = read_json(shell, &format!("/mnt/llm/accounts/{account}/quota")).await {
            snapshot.quota = Some(quota_summary_at(&quota, now_unix));
            snapshot.quota_tone = quota_tone_at(&quota, now_unix);
            snapshot.quota_raw = Some(quota);
        }
        if let Some(cooldown) =
            read_json(shell, &format!("/mnt/llm/accounts/{account}/cooldown")).await
        {
            snapshot.cooldown = Some(cooldown_summary(&cooldown));
        }
    }

    if let Some(actual) = &model.last_generation {
        snapshot.actual_account = Some(actual.actual_account.clone());
        snapshot.actual_model = Some(actual.actual_model.clone());
        snapshot.actual_pool = actual.requested_pool.clone();
        snapshot.fallback_from = actual.fallback_from_account.clone();
        snapshot.fallback_reason = actual.fallback_reason.clone();
    }
    Some(snapshot)
}

async fn read_json(shell: &alan_shell::Shell, path: &str) -> Option<Value> {
    let text = super::action_detail_io::reference::document_with_budget(shell, path, 65536)
        .await
        .ok()?;
    serde_json::from_str(&text).ok()
}

/// Render `accounts/<account>/cooldown` honestly.
pub(super) fn cooldown_summary(value: &Value) -> String {
    let body = value.get("cooldown").unwrap_or(value);
    if body.get("active").and_then(Value::as_bool) == Some(true) {
        let remaining = body
            .get("remaining_secs")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        format!("cool {remaining}s")
    } else {
        "cool none".to_string()
    }
}

#[cfg(test)]
#[path = "routing_ui_tests.rs"]
mod tests;
