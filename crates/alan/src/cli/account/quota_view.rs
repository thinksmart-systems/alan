//! Enriched quota JSON projection and human-readable formatting for CLI and foreground routing.
//!
//! Never reads or emits secret material, never fabricates zero balances or costs,
//! and renders all reset timestamps as relative countdowns (`in 2h 14m`).

use std::path::Path;

use alan_agent_engine::LlmProvider;
use alan_service_manager::{ConnectionProfile, ProviderPreset, UsageLedgerDoc};
use serde_json::{Map, Value, json};

use super::store::CooldownRecord;
use crate::cli::connection::display_identifier;

const ANTHROPIC_CONSOLE_URL: &str = "https://console.anthropic.com/settings/billing";
const OPENAI_API_ORIGIN: &str = "https://api.openai.com";
const ANTHROPIC_API_ORIGIN: &str = "https://api.anthropic.com";

/// Resolve the canonical [`ProviderPreset`] for a profile, if any.
pub(crate) fn profile_preset(profile: &ConnectionProfile) -> Option<ProviderPreset> {
    if let Some(raw) = profile.settings.get("preset")
        && let Some(preset) = ProviderPreset::from_name(raw)
    {
        return Some(preset);
    }
    match profile.provider {
        LlmProvider::OpenAiResponses | LlmProvider::OpenAiChatCompletions => {
            Some(ProviderPreset::OpenAi)
        }
        LlmProvider::Chatgpt => Some(ProviderPreset::Chatgpt),
        LlmProvider::GoogleGeminiGenerateContent => Some(ProviderPreset::VertexGemini),
        LlmProvider::OpenRouter => Some(ProviderPreset::OpenRouter),
        LlmProvider::TypesafeEvaluation => Some(ProviderPreset::Typesafe),
        LlmProvider::OpenAiChatCompletionsCompatible | LlmProvider::AnthropicMessages => None,
    }
}

/// Resolve the official HTTPS billing/usage console URL for a profile, if known.
pub(crate) fn profile_console_url(profile: &ConnectionProfile) -> Option<&'static str> {
    let preset = profile_preset(profile);
    let base_url = profile
        .settings
        .get("base_url")
        .map(String::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());

    let is_custom_openai_host = preset == Some(ProviderPreset::OpenAi)
        && base_url.is_some_and(|ep| !same_https_origin(ep, OPENAI_API_ORIGIN));

    if !is_custom_openai_host && let Some(preset) = preset {
        return preset.console_url();
    }
    if let Some(ep) = base_url {
        if same_https_origin(ep, ANTHROPIC_API_ORIGIN) {
            return Some(ANTHROPIC_CONSOLE_URL);
        }
        if same_https_origin(ep, "https://api.moonshot.cn") {
            return Some("https://platform.moonshot.cn/console/account");
        }
        if same_https_origin(ep, "https://api.moonshot.ai") {
            return Some("https://platform.moonshot.ai/console/account");
        }
        if same_https_origin(ep, "https://api.siliconflow.cn") {
            return Some("https://cloud.siliconflow.cn/expensebill");
        }
        if same_https_origin(ep, "https://api.siliconflow.com") {
            return Some("https://cloud.siliconflow.com/expensebill");
        }
        return None;
    }
    if profile.provider == LlmProvider::AnthropicMessages && !profile.source.starts_with("pkg:") {
        return Some(ANTHROPIC_CONSOLE_URL);
    }
    None
}

/// Build an enriched quota snapshot JSON object for `account_id`, overlaying fresh
/// `local_usage` from `usage_ledger` and non-secret `meta` (`plan`, `console_url`,
/// `detail_code`) even before the first upstream probe has run.
pub(crate) fn enrich_account_quota_json(
    account_id: &str,
    profile: &ConnectionProfile,
    persisted_quota: Option<&Value>,
    usage_ledger: &UsageLedgerDoc,
    managed_auth: Option<&Path>,
    now_unix: i64,
) -> Value {
    let preset = profile_preset(profile);
    let console_url = profile_console_url(profile);
    let is_zen_public = is_opencode_zen_public_free(profile, preset);
    let inferred_plan = inferred_non_secret_plan(profile, preset, managed_auth, is_zen_public);
    let default_detail = default_detail_code(profile, preset, is_zen_public);

    let mut obj = match persisted_quota.and_then(Value::as_object) {
        Some(existing) => existing.clone(),
        None => {
            let mut base = Map::new();
            if let Some(preset) = preset {
                base.insert("preset".into(), Value::String(preset.as_str().into()));
            }
            base.insert("captured_at_unix".into(), Value::Null);
            base.insert("availability".into(), Value::String("unknown".into()));
            base.insert("windows".into(), Value::Array(Vec::new()));
            base.insert(
                "balance".into(),
                if is_zen_public {
                    json!({"kind": "none"})
                } else {
                    json!({"kind": "unknown"})
                },
            );
            base
        }
    };

    match local_usage_to_json_via_ledger(usage_ledger, account_id, now_unix) {
        Some(local_usage) => {
            obj.insert("local_usage".into(), local_usage);
        }
        None => {
            obj.remove("local_usage");
        }
    }

    let availability = obj
        .get("availability")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let source = obj.get("source").and_then(Value::as_str);
    let has_live_or_passive =
        availability == "reported" || matches!(source, Some("active_api" | "passive_headers"));

    let mut meta = obj
        .get("meta")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if !meta.contains_key("plan")
        && let Some(plan) = inferred_plan
    {
        meta.insert("plan".into(), Value::String(plan));
    }
    if !meta.contains_key("console_url")
        && let Some(url) = console_url
    {
        meta.insert("console_url".into(), Value::String(url.to_string()));
    }
    if !meta.contains_key("detail_code")
        && !has_live_or_passive
        && let Some(code) = default_detail
    {
        meta.insert("detail_code".into(), Value::String(code.to_string()));
    }
    if !meta.is_empty() {
        obj.insert("meta".into(), Value::Object(meta));
    }

    Value::Object(obj)
}

fn is_opencode_zen_public_free(
    profile: &ConnectionProfile,
    preset: Option<ProviderPreset>,
) -> bool {
    preset == Some(ProviderPreset::OpenCodeZen)
        && profile.credential_id.is_none()
        && profile
            .settings
            .get("auth_mode")
            .is_some_and(|mode| mode.eq_ignore_ascii_case("none"))
}

fn inferred_non_secret_plan(
    profile: &ConnectionProfile,
    preset: Option<ProviderPreset>,
    managed_auth: Option<&Path>,
    is_zen_public: bool,
) -> Option<String> {
    if is_zen_public {
        return Some("free".to_string());
    }
    if preset == Some(ProviderPreset::Chatgpt) {
        return read_chatgpt_plan_type(managed_auth, profile.credential_id.as_deref());
    }
    None
}

fn default_detail_code(
    profile: &ConnectionProfile,
    preset: Option<ProviderPreset>,
    is_zen_public: bool,
) -> Option<&'static str> {
    if is_zen_public {
        return Some("public_free_tier");
    }
    if profile.billing_credential_id().is_some() && profile.supports_billing_credential() {
        return None;
    }
    let base_url = profile
        .settings
        .get("base_url")
        .map(String::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());

    if matches!(
        preset,
        Some(
            ProviderPreset::OpenRouter
                | ProviderPreset::OpenCodeGo
                | ProviderPreset::OpenCodeZen
                | ProviderPreset::DeepSeek
                | ProviderPreset::CommandCode
        )
    ) {
        return None;
    }
    if let Some(ep) = base_url
        && is_well_known_custom_quota_origin(ep)
    {
        return None;
    }

    let is_custom_openai_host = preset == Some(ProviderPreset::OpenAi)
        && base_url.is_some_and(|ep| !same_https_origin(ep, OPENAI_API_ORIGIN));
    let is_official_anthropic = profile.provider == LlmProvider::AnthropicMessages
        && base_url.is_none_or(|ep| same_https_origin(ep, ANTHROPIC_API_ORIGIN))
        && !profile.source.starts_with("pkg:");
    let supports_passive = (matches!(
        preset,
        Some(
            ProviderPreset::OpenAi
                | ProviderPreset::Chatgpt
                | ProviderPreset::VertexGemini
                | ProviderPreset::Typesafe
        )
    ) || is_official_anthropic)
        && !is_custom_openai_host;

    if supports_passive {
        Some("passive_headers_only")
    } else {
        Some("no_provider_api")
    }
}

fn is_well_known_custom_quota_origin(base_url: &str) -> bool {
    const ORIGINS: [&str; 4] = [
        "https://api.moonshot.cn",
        "https://api.moonshot.ai",
        "https://api.siliconflow.cn",
        "https://api.siliconflow.com",
    ];
    ORIGINS
        .iter()
        .any(|origin| same_https_origin(base_url, origin))
}

fn same_https_origin(endpoint: &str, canonical: &str) -> bool {
    matches!(
        (reqwest::Url::parse(endpoint), reqwest::Url::parse(canonical)),
        (Ok(ep), Ok(can)) if ep.scheme() == "https" && ep.origin() == can.origin()
    )
}

/// Read strictly non-secret ChatGPT `plan_type` metadata from Host managed `auth.json`.
fn read_chatgpt_plan_type(
    managed_auth: Option<&Path>,
    credential_id: Option<&str>,
) -> Option<String> {
    let path = managed_auth?;
    let raw = std::fs::read_to_string(path).ok()?;
    let doc: Value = serde_json::from_str(&raw).ok()?;
    let cred_id = credential_id
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .unwrap_or("chatgpt");
    let plan = doc
        .get("chatgpt_accounts")
        .and_then(|accounts| accounts.get(cred_id))
        .and_then(|entry| entry.get("plan_type"))
        .and_then(Value::as_str)
        .or_else(|| {
            (cred_id == "chatgpt")
                .then(|| {
                    doc.get("chatgpt")
                        .and_then(|entry| entry.get("plan_type"))
                        .and_then(Value::as_str)
                })
                .flatten()
        })?;
    sanitize_non_secret_plan(plan)
}

fn sanitize_non_secret_plan(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 48
        || trimmed.contains('.')
        || !trimmed
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | ' '))
    {
        return None;
    }
    Some(trimmed.to_string())
}

// Re-derive JSON directly from `UsageLedgerDoc::summary_for_account` without naming
// `alan_llm` directly in `crates/alan` (preserving the workspace dependency DAG).
fn local_usage_to_json_via_ledger(
    ledger: &UsageLedgerDoc,
    account_id: &str,
    now_unix: i64,
) -> Option<Value> {
    let summary = ledger.summary_for_account(account_id, now_unix)?;
    Some(json!({
        "today": totals_to_json(
            summary.today.requests,
            summary.today.input_tokens,
            summary.today.output_tokens,
            summary.today.cached_tokens,
            summary.today.known_cost_usd,
        ),
        "last_7d": totals_to_json(
            summary.last_7d.requests,
            summary.last_7d.input_tokens,
            summary.last_7d.output_tokens,
            summary.last_7d.cached_tokens,
            summary.last_7d.known_cost_usd,
        ),
        "last_30d": totals_to_json(
            summary.last_30d.requests,
            summary.last_30d.input_tokens,
            summary.last_30d.output_tokens,
            summary.last_30d.cached_tokens,
            summary.last_30d.known_cost_usd,
        ),
        "updated_at_unix": summary.updated_at_unix,
    }))
}

fn totals_to_json(
    requests: u64,
    input_tokens: u64,
    output_tokens: u64,
    cached_tokens: u64,
    known_cost_usd: Option<f64>,
) -> Value {
    let mut obj = Map::new();
    obj.insert("requests".into(), json!(requests));
    obj.insert("input_tokens".into(), json!(input_tokens));
    obj.insert("output_tokens".into(), json!(output_tokens));
    obj.insert("cached_tokens".into(), json!(cached_tokens));
    if let Some(cost) = known_cost_usd.filter(|value| value.is_finite()) {
        obj.insert("known_cost_usd".into(), json!(cost));
    }
    Value::Object(obj)
}

// ---------------------------------------------------------------------------
// Human-readable formatting
// ---------------------------------------------------------------------------

/// Format a reset instant as a human-readable relative countdown (never raw Unix epoch).
pub(crate) fn format_relative_reset(resets_at_unix: i64, now_unix: i64) -> String {
    let diff = resets_at_unix.saturating_sub(now_unix);
    if diff <= 0 {
        return "now".to_string();
    }
    if diff < 60 {
        return format!("in {diff}s");
    }
    if diff < 3_600 {
        let mins = diff / 60;
        let secs = diff % 60;
        if mins < 5 && secs > 0 {
            return format!("in {mins}m {secs}s");
        }
        return format!("in {mins}m");
    }
    if diff < 86_400 {
        let hours = diff / 3_600;
        let mins = (diff % 3_600) / 60;
        if mins > 0 {
            return format!("in {hours}h {mins}m");
        }
        return format!("in {hours}h");
    }
    let days = diff / 86_400;
    let hours = (diff % 86_400) / 3_600;
    if hours > 0 {
        format!("in {days}d {hours}h")
    } else {
        format!("in {days}d")
    }
}

/// Format snapshot freshness relative to `now_unix`.
pub(crate) fn format_freshness(captured_at_unix: Option<i64>, now_unix: i64) -> String {
    let Some(captured) = captured_at_unix.filter(|&ts| ts > 0) else {
        return "not probed".to_string();
    };
    let age = now_unix.saturating_sub(captured);
    if age < 5 {
        return "just now".to_string();
    }
    if age < 60 {
        return format!("{age}s ago");
    }
    if age < 3_600 {
        return format!("{}m ago", age / 60);
    }
    if age < 86_400 {
        return format!("{}h ago", age / 3_600);
    }
    format!("{}d ago", age / 86_400)
}

/// Short human-readable data source badge.
pub(crate) fn format_source_label(source: Option<&str>) -> &'static str {
    match source {
        Some("active_api") => "live",
        Some("passive_headers") => "headers",
        Some("unsupported") => "no-api",
        _ => "unprobed",
    }
}

pub(crate) fn format_currency_amount(amount: f64, currency: Option<&str>) -> String {
    let formatted = format_window_number(amount, Some("currency"));
    match currency.map(str::trim).filter(|c| !c.is_empty()) {
        Some("USD") => format!("${formatted} USD"),
        Some("CNY") => format!("¥{formatted} CNY"),
        Some(other) => format!("{formatted} {other}"),
        None => formatted,
    }
}

pub(crate) fn format_tokens_compact(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{:.1}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 100_000 {
        format!("{}k", tokens / 1_000)
    } else if tokens >= 1_000 {
        format!("{:.1}k", tokens as f64 / 1_000.0)
    } else {
        tokens.to_string()
    }
}

pub(super) fn quota_availability(snapshot: Option<&Value>) -> &str {
    snapshot
        .and_then(|value| value.get("availability"))
        .and_then(Value::as_str)
        .unwrap_or("unknown")
}

fn is_expired_passive_window(window: &Value, now_unix: i64) -> bool {
    window.get("source").and_then(Value::as_str) == Some("passive_headers")
        && window
            .get("resets_at_unix")
            .and_then(Value::as_i64)
            .is_some_and(|resets| resets <= now_unix)
}

pub(super) fn quota_windows_at(snapshot: &Value, now_unix: i64) -> impl Iterator<Item = &Value> {
    snapshot
        .get("windows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(move |window| !is_expired_passive_window(window, now_unix))
}

pub(super) fn remaining_quota(window: &Value) -> String {
    let unit = window.get("unit").and_then(Value::as_str);
    window
        .get("remaining")
        .and_then(Value::as_f64)
        .map(|value| format_window_number(value, unit))
        .or_else(|| {
            let limit = window.get("limit")?.as_f64()?;
            let used = window.get("used")?.as_f64()?;
            Some(format_window_number((limit - used).max(0.0), unit))
        })
        .unwrap_or_else(|| "unknown".to_string())
}

fn format_window_number(value: f64, unit: Option<&str>) -> String {
    let normalized = if value == 0.0 { 0.0 } else { value };
    if unit == Some("currency") {
        if normalized != 0.0 && normalized.abs() < 0.01 {
            return normalized.to_string();
        }
        return format!("{normalized:.2}");
    }
    format_number_clean(normalized)
}

fn format_number_clean(value: f64) -> String {
    if value.fract().abs() < 1e-9 && value.abs() < 1e15 {
        format!("{}", value.round() as i64)
    } else {
        value.to_string()
    }
}

fn is_passive_window(snapshot: &Value, window: &Value) -> bool {
    match window.get("source").and_then(Value::as_str) {
        Some("passive_headers") => true,
        Some(_) => false,
        None => snapshot.get("source").and_then(Value::as_str) == Some("passive_headers"),
    }
}

fn has_active_window_capacity(snapshot: &Value, now_unix: i64) -> bool {
    snapshot
        .get("windows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|window| {
            let expired = window
                .get("resets_at_unix")
                .and_then(Value::as_i64)
                .is_some_and(|resets| resets <= now_unix);
            if is_passive_window(snapshot, window)
                || window.get("id").and_then(Value::as_str) == Some("free_model_daily_requests")
                || expired
            {
                return false;
            }
            let remaining = window
                .get("remaining")
                .and_then(Value::as_f64)
                .or_else(|| {
                    let limit = window.get("limit").and_then(Value::as_f64)?;
                    let used = window.get("used").and_then(Value::as_f64)?;
                    Some((limit - used).max(0.0))
                })
                .or_else(|| {
                    (window.get("unit").and_then(Value::as_str) == Some("percent"))
                        .then(|| window.get("used").and_then(Value::as_f64))
                        .flatten()
                        .map(|used| (100.0 - used).max(0.0))
                });
            remaining.is_some_and(|rem| rem.is_finite() && rem > 0.0)
        })
}

fn reported_balance_is_non_positive(snapshot: &Value) -> bool {
    snapshot
        .get("balance")
        .filter(|b| b.get("kind").and_then(Value::as_str) == Some("reported"))
        .and_then(|b| b.get("amount"))
        .and_then(Value::as_f64)
        .is_some_and(|amount| amount <= 0.0)
}

pub(super) fn quota_balance(snapshot: &Value) -> Option<String> {
    let balance = snapshot.get("balance")?;
    let kind = balance.get("kind")?.as_str()?;
    if kind != "reported" {
        return Some(kind.to_string());
    }
    let amount = balance.get("amount")?.as_f64()?;
    let currency = balance.get("currency").and_then(Value::as_str);
    Some(format_currency_amount(amount, currency))
}

fn first_breakdown_balance(snapshot: &Value) -> Option<(String, String)> {
    let entry = snapshot
        .get("balances")
        .and_then(Value::as_array)?
        .iter()
        .find(|item| item.get("remaining").and_then(Value::as_f64).is_some())?;
    let remaining = entry.get("remaining")?.as_f64()?;
    let currency = entry.get("currency").and_then(Value::as_str);
    let scope = entry
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("account")
        .to_string();
    Some((scope, format_currency_amount(remaining, currency)))
}

fn format_spend_compact(snapshot: &Value) -> Option<String> {
    let spend = snapshot.get("reported_spend")?;
    let currency = spend.get("currency").and_then(Value::as_str);
    if let Some(daily) = spend.get("daily").and_then(Value::as_f64) {
        return Some(format!("{}/d", format_currency_amount(daily, currency)));
    }
    if let Some(monthly) = spend.get("monthly").and_then(Value::as_f64) {
        return Some(format!("{}/mo", format_currency_amount(monthly, currency)));
    }
    if let Some(weekly) = spend.get("weekly").and_then(Value::as_f64) {
        return Some(format!("{}/w", format_currency_amount(weekly, currency)));
    }
    spend
        .get("total")
        .and_then(Value::as_f64)
        .map(|total| format!("{} total", format_currency_amount(total, currency)))
}

fn format_local_usage_bucket(bucket: &Value) -> Option<String> {
    let requests = bucket.get("requests").and_then(Value::as_u64).unwrap_or(0);
    let input = bucket
        .get("input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output = bucket
        .get("output_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let total_tokens = input.saturating_add(output);
    let cost = bucket.get("known_cost_usd").and_then(Value::as_f64);
    if requests == 0 && total_tokens == 0 && cost.is_none() {
        return None;
    }
    let mut text = format!(
        "{requests} req / {} tok",
        format_tokens_compact(total_tokens)
    );
    if let Some(usd) = cost {
        text.push_str(&format!(" (${usd:.2})"));
    }
    Some(text)
}

fn format_local_usage_compact(snapshot: &Value) -> Option<String> {
    let local = snapshot.get("local_usage")?;
    if let Some(today) = local.get("today").and_then(format_local_usage_bucket) {
        return Some(format!("{today} today (local)"));
    }
    if let Some(week) = local.get("last_7d").and_then(format_local_usage_bucket) {
        return Some(format!("{week} 7d (local)"));
    }
    local
        .get("last_30d")
        .and_then(format_local_usage_bucket)
        .map(|month| format!("{month} 30d (local)"))
}

/// Compact one-line quota summary fields for `alan account list`.
#[cfg(test)]
pub(super) fn quota_list_fields(snapshot: Option<&Value>) -> String {
    quota_list_fields_at(snapshot, chrono::Utc::now().timestamp())
}

pub(super) fn quota_list_fields_at(snapshot: Option<&Value>, now_unix: i64) -> String {
    let mut fields = vec![format!("quota={}", quota_availability(snapshot))];
    if let Some(snapshot) = snapshot {
        if let Some(plan) = snapshot
            .get("meta")
            .and_then(|meta| meta.get("plan"))
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty())
        {
            fields.push(format!("plan={plan}"));
        }
        let balance_field = quota_balance(snapshot).map(|balance| {
            if balance == "unknown"
                && let Some((scope, amount)) = first_breakdown_balance(snapshot)
            {
                format!("balance({scope})={amount}")
            } else {
                format!("balance={balance}")
            }
        });
        let windows = quota_windows_at(snapshot, now_unix)
            .map(|window| {
                let id = window.get("id").and_then(Value::as_str).unwrap_or("?");
                let unit = window
                    .get("unit")
                    .and_then(Value::as_str)
                    .unwrap_or("unspecified");
                let mut entry = format!("{id} {} {unit}", remaining_quota(window));
                if let Some(reset) = window.get("resets_at_unix").and_then(Value::as_i64) {
                    entry.push_str(&format!(" ({})", format_relative_reset(reset, now_unix)));
                }
                entry
            })
            .collect::<Vec<_>>();
        let prefer_windows_first = reported_balance_is_non_positive(snapshot)
            && snapshot
                .get("meta")
                .and_then(|meta| meta.get("is_available"))
                .and_then(Value::as_bool)
                != Some(false)
            && has_active_window_capacity(snapshot, now_unix);
        if prefer_windows_first {
            if !windows.is_empty() {
                fields.push(format!("windows={}", windows.join(", ")));
            }
            if let Some(balance_field) = balance_field {
                fields.push(balance_field);
            }
        } else {
            if let Some(balance_field) = balance_field {
                fields.push(balance_field);
            }
            if !windows.is_empty() {
                fields.push(format!("windows={}", windows.join(", ")));
            }
        }
        if let Some(spend) = format_spend_compact(snapshot) {
            fields.push(format!("spend={spend}"));
        }
        if let Some(local) = format_local_usage_compact(snapshot) {
            fields.push(format!("local={local}"));
        }
        if let Some(captured) = snapshot
            .get("captured_at_unix")
            .and_then(Value::as_i64)
            .filter(|&ts| ts > 0)
        {
            fields.push(format!(
                "updated={}",
                format_freshness(Some(captured), now_unix)
            ));
        }
    }
    fields.join(" | ")
}

/// Render a rich, multi-line quota, spend, and local-usage breakdown for one account.
pub(super) fn format_quota_detail_lines(
    account_id: &str,
    profile: Option<&ConnectionProfile>,
    snapshot: Option<&Value>,
    cooldown: Option<&CooldownRecord>,
    now_unix: i64,
) -> Vec<String> {
    let mut lines = Vec::new();
    let Some(value) = snapshot else {
        lines.push(format!(
            "{}: quota unknown (no snapshot recorded)",
            display_identifier(account_id)
        ));
        return lines;
    };

    let availability = quota_availability(snapshot);
    let source = format_source_label(value.get("source").and_then(Value::as_str));
    let freshness = format_freshness(
        value.get("captured_at_unix").and_then(Value::as_i64),
        now_unix,
    );
    let plan = value
        .get("meta")
        .and_then(|meta| meta.get("plan"))
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty());

    let mut header_meta = Vec::new();
    if let Some(profile) = profile {
        let preset_name = profile_preset(profile)
            .map(|p| p.as_str().to_string())
            .unwrap_or_else(|| profile.provider.as_str().to_string());
        if let Some(plan) = plan {
            header_meta.push(format!("{preset_name} · plan={plan}"));
        } else {
            header_meta.push(preset_name);
        }
    } else if let Some(plan) = plan {
        header_meta.push(format!("plan={plan}"));
    }

    let badge = if header_meta.is_empty() {
        String::new()
    } else {
        format!(" [{}]", header_meta.join(" · "))
    };
    lines.push(format!(
        "{}: quota {availability}{badge} | source={source} | updated={freshness}",
        display_identifier(account_id)
    ));

    // Balances (primary + structured breakdowns)
    let balance = quota_balance(value).unwrap_or_else(|| "unknown".to_string());
    lines.push(format!("  balance: {balance}"));
    if let Some(breakdowns) = value.get("balances").and_then(Value::as_array) {
        for entry in breakdowns {
            if let Some(line) = format_balance_breakdown_line(entry, now_unix) {
                lines.push(line);
            }
        }
    }

    // Windows
    for window in quota_windows_at(value, now_unix) {
        let id = window.get("id").and_then(Value::as_str).unwrap_or("?");
        let label = window
            .get("label")
            .and_then(Value::as_str)
            .filter(|l| !l.is_empty() && *l != id);
        let unit = window
            .get("unit")
            .and_then(Value::as_str)
            .unwrap_or("unspecified");
        let remaining = remaining_quota(window);
        let reset = window
            .get("resets_at_unix")
            .and_then(Value::as_i64)
            .map(|ts| format_relative_reset(ts, now_unix))
            .unwrap_or_else(|| "unknown".to_string());
        let name = match label {
            Some(label) => format!("{id} ({label})"),
            None => id.to_string(),
        };
        let mut details = vec![format!("remaining={remaining}")];
        if let Some(used) = window.get("used").and_then(Value::as_f64) {
            details.push(format!("used={}", format_window_number(used, Some(unit))));
        }
        if let Some(limit) = window.get("limit").and_then(Value::as_f64) {
            details.push(format!("limit={}", format_window_number(limit, Some(unit))));
        }
        details.push(format!("unit={unit}"));
        details.push(format!("reset={reset}"));
        if let Some(win_src) = window.get("source").and_then(Value::as_str) {
            details.push(format!("source={}", format_source_label(Some(win_src))));
        }
        lines.push(format!("  window {name}: {}", details.join(" ")));
    }

    // Upstream reported spend
    if let Some(spend) = value.get("reported_spend") {
        let currency = spend.get("currency").and_then(Value::as_str);
        let mut parts = Vec::new();
        for (key, label) in [
            ("daily", "daily"),
            ("weekly", "weekly"),
            ("monthly", "monthly"),
            ("total", "total"),
        ] {
            if let Some(amount) = spend.get(key).and_then(Value::as_f64) {
                parts.push(format!(
                    "{label}={}",
                    format_currency_amount(amount, currency)
                ));
            }
        }
        if !parts.is_empty() {
            lines.push(format!("  reported_spend: {}", parts.join(", ")));
        }
    }

    // Alan local usage ledger (explicitly labeled `local`)
    if let Some(local) = value.get("local_usage") {
        let today = local
            .get("today")
            .and_then(format_local_usage_bucket)
            .unwrap_or_else(|| "0 req".to_string());
        let last_7d = local
            .get("last_7d")
            .and_then(format_local_usage_bucket)
            .unwrap_or_else(|| "0 req".to_string());
        let last_30d = local
            .get("last_30d")
            .and_then(format_local_usage_bucket)
            .unwrap_or_else(|| "0 req".to_string());
        lines.push(format!(
            "  local_usage (local): today={today} | 7d={last_7d} | 30d={last_30d}"
        ));
    }

    // Non-secret metadata notes & console link
    if let Some(meta) = value.get("meta") {
        if meta.get("is_available").and_then(Value::as_bool) == Some(false) {
            lines.push("  billing_status: unavailable".to_string());
        }
        if let Some(code) = meta
            .get("detail_code")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
        {
            lines.push(format!("  note: {}", detail_code_message(code)));
        }
        if let Some(url) = meta
            .get("console_url")
            .and_then(Value::as_str)
            .filter(|u| u.starts_with("https://"))
        {
            lines.push(format!("  console: {url}"));
        }
    }

    // Optional billing key indicator
    if let Some(profile) = profile
        && (profile.supports_billing_credential() || profile.billing_credential_id().is_some())
    {
        let state = if profile.billing_credential_id().is_some() {
            "configured"
        } else {
            "unset (optional)"
        };
        lines.push(format!("  billing_key: {state}"));
    }

    // Active cooldown
    if let Some(record) = cooldown
        && record.until_unix > now_unix
    {
        lines.push(format!(
            "  cooldown: kind={} resets={} reason={}",
            record.kind,
            format_relative_reset(record.until_unix, now_unix),
            record.reason
        ));
    }

    lines
}

fn format_balance_breakdown_line(entry: &Value, now_unix: i64) -> Option<String> {
    let scope = entry
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("account");
    let currency = entry.get("currency").and_then(Value::as_str);
    let mut parts = Vec::new();
    if let Some(remaining) = entry.get("remaining").and_then(Value::as_f64) {
        parts.push(format!(
            "remaining={}",
            format_currency_amount(remaining, currency)
        ));
    }
    if let Some(limit) = entry.get("limit").and_then(Value::as_f64) {
        parts.push(format!("limit={}", format_currency_amount(limit, currency)));
    }
    if let Some(used) = entry.get("used").and_then(Value::as_f64) {
        parts.push(format!("used={}", format_currency_amount(used, currency)));
    }
    if let Some(granted) = entry.get("granted").and_then(Value::as_f64) {
        parts.push(format!(
            "granted={}",
            format_currency_amount(granted, currency)
        ));
    }
    if let Some(topped_up) = entry.get("topped_up").and_then(Value::as_f64) {
        parts.push(format!(
            "topped_up={}",
            format_currency_amount(topped_up, currency)
        ));
    }
    if let Some(period) = entry
        .get("reset_period")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty())
    {
        parts.push(format!("resets={period}"));
    } else if let Some(resets) = entry.get("resets_at_unix").and_then(Value::as_i64) {
        parts.push(format!(
            "resets={}",
            format_relative_reset(resets, now_unix)
        ));
    }
    if parts.is_empty() {
        return None;
    }
    Some(format!("  balance ({scope}): {}", parts.join(", ")))
}

fn detail_code_message(code: &str) -> String {
    match code {
        "key_scope_only" => "API key scope only (account credits endpoint returned 403)".into(),
        "passive_headers_only" => {
            "No balance API; live limits populate from response headers".into()
        }
        "no_provider_api" => "Provider does not expose a quota or balance API".into(),
        "public_free_tier" => "Free public tier (no credit cap tracked)".into(),
        "subscription_sharing_usage_limit_exceeded"
        | "subscription_sharing_workplace_individual_usage_limit_exceeded" => {
            "ChatGPT subscription usage limit reached".into()
        }
        other => other.to_string(),
    }
}

pub(super) fn print_quota_summary(
    account_id: &str,
    profile: Option<&ConnectionProfile>,
    snapshot: Option<&Value>,
    cooldown: Option<&CooldownRecord>,
    now_unix: i64,
) {
    for line in format_quota_detail_lines(account_id, profile, snapshot, cooldown, now_unix) {
        println!("{line}");
    }
}
