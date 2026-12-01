//! Read-only provider routing projection: active account/pool, quota/cooldown, and failover provenance.
//!
//! Reads only `/mnt/llm` and the Process-owned `machine/ui` projections. Never reads secrets.

use serde_json::Value;

/// Concise routing state for the status bar, `/model`, and Ctrl+T panel.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct RoutingSnapshot {
    pub account: Option<String>,
    pub model: Option<String>,
    pub pool: Option<String>,
    pub quota: Option<String>,
    pub cooldown: Option<String>,
    pub pin: Option<String>,
    pub cooling: usize,
    pub actual_account: Option<String>,
    pub actual_model: Option<String>,
}

impl RoutingSnapshot {
    /// One-line suffix for the status bar (`pool coding · q 5h 42% · cool 30s`).
    pub(super) fn bar_suffix(&self) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(pool) = self.pool.as_deref().filter(|value| !value.is_empty()) {
            parts.push(format!("pool {pool}"));
        }
        if let Some(quota) = self.quota.as_deref().filter(|value| !value.is_empty()) {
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
        Some(format!("actual {account} / {model}"))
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
    } else {
        if let Some(quota) = read_json(shell, &format!("/mnt/llm/accounts/{account}/quota")).await {
            snapshot.quota = Some(quota_summary(&quota));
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
    }
    Some(snapshot)
}

async fn read_json(shell: &alan_shell::Shell, path: &str) -> Option<Value> {
    let text = super::action_detail_io::reference::document_with_budget(shell, path, 65536)
        .await
        .ok()?;
    serde_json::from_str(&text).ok()
}

/// Render `accounts/<account>/quota` honestly (never invent a zero).
pub(super) fn quota_summary(value: &Value) -> String {
    let body = value.get("quota").unwrap_or(value);
    let availability = body
        .get("availability")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    if let Some(windows) = body.get("windows").and_then(Value::as_array) {
        for window in windows {
            let id = window.get("id").and_then(Value::as_str).unwrap_or("?");
            let unit = window
                .get("unit")
                .and_then(Value::as_str)
                .unwrap_or("unspecified");
            if let Some(remaining) = window.get("remaining").and_then(Value::as_f64) {
                return match unit {
                    "percent" => format!("q {id} {remaining:.0}%"),
                    "tokens" => format!("q {id} {remaining:.0}t"),
                    "requests" => format!("q {id} {remaining:.0}r"),
                    "currency" => format!("q {id} {remaining:.2}"),
                    _ => format!("q {id} {remaining:.0}"),
                };
            }
        }
    }
    format!("q {availability}")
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
