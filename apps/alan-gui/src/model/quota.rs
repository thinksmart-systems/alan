//! Pure, UI-agnostic quota & usage presentation model for Settings › Accounts,
//! Account Detail, and Inspector › Usage.
//!
//! Honest-by-construction invariants:
//! - Missing or unknown upstream balances never render as `$0.00`.
//! - Local Alan usage (`local_usage`) is always explicitly labeled as Alan local
//!   and never populates upstream balances or quota windows.
//! - External billing console URLs are strictly validated to `https://`.

mod format;
#[cfg(test)]
mod tests;

pub use format::{
    compute_window_pace, detail_code_explanation, format_compact_tokens, format_freshness,
    format_quota_brief, format_relative_reset, format_short_freshness, validate_https_console_url,
};

use format::{
    format_money, has_active_window_capacity, human_window_label, opt_f64, source_display_label,
    title_case_plan, unwrap_quota_body, window_remaining,
};
use serde_json::Value;

use super::telemetry::{compact_cost, format_cooldown_brief};

/// Default stale-while-revalidate TTL (seconds) for GUI account quota views.
pub const QUOTA_SWR_STALE_SECS: u64 = 120;

/// Visual emphasis tone for quota summaries, bars, and notices.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum QuotaTone {
    #[default]
    Neutral,
    Warn,
    Alert,
}

/// VibeUsage-style burn-rate pace status comparing used fraction against
/// elapsed fraction of a rolling/periodic quota window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaceStatus {
    Normal,
    Fast,
    Critical,
}

impl PaceStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Normal => "On pace",
            Self::Fast => "Fast pace",
            Self::Critical => "Critical pace",
        }
    }

    pub const fn tone(self) -> QuotaTone {
        match self {
            Self::Normal => QuotaTone::Neutral,
            Self::Fast => QuotaTone::Warn,
            Self::Critical => QuotaTone::Alert,
        }
    }
}

/// One monetary balance or credit breakdown row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BalanceRow {
    pub label: String,
    pub primary_value: String,
    pub detail: Option<String>,
    pub tone: QuotaTone,
}

/// One quota window row with bar ratios, pace indicator, and relative reset.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowRow {
    pub id: String,
    pub label: String,
    pub remaining_label: String,
    pub used_label: Option<String>,
    pub remaining_pct: Option<f32>,
    pub used_pct: Option<f32>,
    pub reset_text: Option<String>,
    pub pace: Option<PaceStatus>,
    pub source_badge: Option<&'static str>,
    pub tone: QuotaTone,
}

/// One upstream-reported spend metric (`Today`, `7 days`, `30 days`, `Total`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpendRow {
    pub label: &'static str,
    pub value: String,
}

/// One Alan-local usage ledger period (`Today`, `7d`, `30d`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalUsageRow {
    pub label: &'static str,
    pub tokens: String,
    pub requests: u64,
    pub cost: Option<String>,
    pub summary: String,
}

/// Full structured presentation model for one account's Quota & Usage surface.
#[derive(Clone, Debug, PartialEq)]
pub struct QuotaCardModel {
    pub account_id: String,
    pub plan: Option<String>,
    pub availability: String,
    pub source_label: Option<&'static str>,
    pub freshness: Option<String>,
    pub short_freshness: Option<String>,
    pub is_stale: bool,
    pub brief: Option<String>,
    pub balances: Vec<BalanceRow>,
    pub windows: Vec<WindowRow>,
    pub reported_spend: Vec<SpendRow>,
    pub local_usage: Vec<LocalUsageRow>,
    pub local_usage_updated: Option<String>,
    pub cooldown_text: Option<String>,
    pub detail_note: Option<String>,
    pub detail_tone: QuotaTone,
    pub console_url: Option<String>,
    pub supports_billing_key: bool,
    pub has_billing_key: bool,
    pub tone: QuotaTone,
}

impl QuotaCardModel {
    /// Build from one `alan account list --json` row.
    pub fn from_account_json(account: &Value, now_unix: i64) -> Self {
        let account_id = account["id"].as_str().unwrap_or_default().to_string();
        let provider = account["provider"].as_str().unwrap_or_default();
        let preset = account["preset"].as_str();
        let top_console_url = account["console_url"].as_str();
        let quota = &account["quota"];
        let cooldown = &account["cooldown"];
        let has_billing_key = account["has_billing_key"].as_bool().unwrap_or(false);
        let supports_billing_key = account["supports_billing_key"]
            .as_bool()
            .unwrap_or_else(|| {
                infer_supports_billing_key(provider, preset, quota, top_console_url, account)
            });
        Self::from_parts(
            account_id,
            quota,
            cooldown,
            top_console_url,
            has_billing_key,
            supports_billing_key,
            now_unix,
        )
    }

    /// Build from standalone quota/cooldown JSON (e.g. live `/mnt/llm/accounts/<id>/quota`).
    pub fn from_parts(
        account_id: String,
        quota: &Value,
        cooldown: &Value,
        fallback_console_url: Option<&str>,
        has_billing_key: bool,
        supports_billing_key: bool,
        now_unix: i64,
    ) -> Self {
        let body = unwrap_quota_body(quota);
        let availability = body
            .and_then(|b| b.get("availability"))
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let raw_source = body.and_then(|b| b.get("source")).and_then(Value::as_str);
        let source_label = raw_source.and_then(source_display_label);

        let captured_at = if raw_source == Some("active_api") {
            body.and_then(|b| b.get("active_captured_at_unix"))
                .and_then(Value::as_i64)
                .filter(|&ts| ts > 0)
                .or_else(|| {
                    body.and_then(|b| b.get("captured_at_unix"))
                        .and_then(Value::as_i64)
                        .filter(|&ts| ts > 0)
                })
        } else {
            body.and_then(|b| b.get("captured_at_unix"))
                .and_then(Value::as_i64)
                .filter(|&ts| ts > 0)
        };
        let freshness = captured_at.and_then(|ts| format_freshness(ts, now_unix));
        let short_freshness = captured_at.and_then(|ts| format_short_freshness(ts, now_unix));
        let is_stale = captured_at.is_none_or(|ts| {
            now_unix.saturating_sub(ts) >= i64::try_from(QUOTA_SWR_STALE_SECS).unwrap_or(i64::MAX)
        });

        let meta = body.and_then(|b| b.get("meta"));
        let plan = meta
            .and_then(|m| m.get("plan"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(title_case_plan);
        let is_available = meta
            .and_then(|m| m.get("is_available"))
            .and_then(Value::as_bool);
        let detail_code = meta
            .and_then(|m| m.get("detail_code"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let console_url = meta
            .and_then(|m| m.get("console_url"))
            .and_then(Value::as_str)
            .and_then(validate_https_console_url)
            .or_else(|| fallback_console_url.and_then(validate_https_console_url));

        let suppress_zero_balance_alert =
            body.is_some_and(|b| has_active_window_capacity(b, now_unix));
        let balances = body
            .map(|b| build_balance_rows(b, suppress_zero_balance_alert))
            .unwrap_or_default();
        let windows = body
            .map(|b| build_window_rows(b, now_unix))
            .unwrap_or_default();
        let reported_spend = body.map(build_spend_rows).unwrap_or_default();
        let (local_usage, local_usage_updated) = body
            .map(|b| build_local_usage_rows(b, now_unix))
            .unwrap_or_default();
        let cooldown_text = format_cooldown_brief(cooldown, now_unix);
        let brief = body.and_then(|b| format_quota_brief(b, now_unix));

        let (detail_note, detail_tone) = build_detail_note(
            detail_code,
            is_available,
            availability.as_str(),
            raw_source,
            supports_billing_key,
            has_billing_key,
            !balances.is_empty() || !windows.is_empty() || !reported_spend.is_empty(),
        );

        let mut tone = QuotaTone::Neutral;
        if cooldown_text.is_some()
            || is_available == Some(false)
            || availability == "unavailable"
            || detail_tone == QuotaTone::Alert
        {
            tone = QuotaTone::Alert;
        } else if detail_tone == QuotaTone::Warn {
            tone = QuotaTone::Warn;
        }
        for bal in &balances {
            tone = tone.max(bal.tone);
        }
        for win in &windows {
            tone = tone.max(win.tone);
        }

        Self {
            account_id,
            plan,
            availability,
            source_label,
            freshness,
            short_freshness,
            is_stale,
            brief,
            balances,
            windows,
            reported_spend,
            local_usage,
            local_usage_updated,
            cooldown_text,
            detail_note,
            detail_tone,
            console_url,
            supports_billing_key,
            has_billing_key,
            tone,
        }
    }
}

fn build_balance_rows(body: &Value, suppress_zero_account_alert: bool) -> Vec<BalanceRow> {
    let mut rows = Vec::new();
    let items = body
        .get("balances")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut distinct_account_currencies = Vec::new();
    for item in items {
        if item.get("scope").and_then(Value::as_str) == Some("account") {
            let cur = item.get("currency").and_then(Value::as_str).unwrap_or("");
            if !distinct_account_currencies.contains(&cur) {
                distinct_account_currencies.push(cur);
            }
        }
    }
    let multi_currency = distinct_account_currencies.len() > 1;

    for item in items {
        let scope = item
            .get("scope")
            .and_then(Value::as_str)
            .unwrap_or("account");
        let cur = item.get("currency").and_then(Value::as_str).unwrap_or("");
        let rem = opt_f64(item, "remaining");
        let lim = opt_f64(item, "limit");
        let used = opt_f64(item, "used");
        let granted = opt_f64(item, "granted");
        let topped_up = opt_f64(item, "topped_up");
        if rem.is_none()
            && lim.is_none()
            && used.is_none()
            && granted.is_none()
            && topped_up.is_none()
        {
            continue;
        }
        let label = match scope {
            "api_key" => "API key limit".to_string(),
            _ if multi_currency && !cur.is_empty() => format!("{cur} balance"),
            _ => "Account balance".to_string(),
        };
        let primary_value = match (rem, lim) {
            (Some(r), Some(l)) if scope == "api_key" && l > 0.0 => format!(
                "{} / {}",
                format_money(r, cur, multi_currency),
                format_money(l, cur, multi_currency)
            ),
            (Some(r), _) => format!("{} left", format_money(r, cur, multi_currency)),
            (None, Some(l)) => format!("{} limit", format_money(l, cur, multi_currency)),
            (None, None) => used
                .map(|u| format!("{} used", format_money(u, cur, multi_currency)))
                .unwrap_or_default(),
        };
        let mut details = Vec::new();
        if let Some(u) = used {
            if let Some(l) = lim.filter(|&l| l > 0.0 && scope != "api_key") {
                details.push(format!(
                    "Used {} of {}",
                    format_money(u, cur, multi_currency),
                    format_money(l, cur, multi_currency)
                ));
            } else {
                details.push(format!("Used {}", format_money(u, cur, multi_currency)));
            }
        }
        if let Some(g) = granted {
            details.push(format!("Granted {}", format_money(g, cur, multi_currency)));
        }
        if let Some(t) = topped_up {
            details.push(format!(
                "Topped up {}",
                format_money(t, cur, multi_currency)
            ));
        }
        if let Some(period) = item
            .get("reset_period")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            details.push(format!("Resets {period}"));
        }
        let tone = balance_tone(rem, lim, suppress_zero_account_alert && scope == "account");
        rows.push(BalanceRow {
            label,
            primary_value,
            detail: (!details.is_empty()).then(|| details.join(" · ")),
            tone,
        });
    }

    if rows.is_empty()
        && let Some(bal) = body.get("balance")
        && bal.get("kind").and_then(Value::as_str) == Some("reported")
        && let Some(amount) = opt_f64(bal, "amount")
    {
        let cur = bal.get("currency").and_then(Value::as_str).unwrap_or("");
        rows.push(BalanceRow {
            label: "Account balance".into(),
            primary_value: format!("{} left", format_money(amount, cur, false)),
            detail: None,
            tone: balance_tone(Some(amount), None, suppress_zero_account_alert),
        });
    }

    rows
}

fn balance_tone(
    remaining: Option<f64>,
    limit: Option<f64>,
    suppress_zero_alert: bool,
) -> QuotaTone {
    let Some(rem) = remaining else {
        return QuotaTone::Neutral;
    };
    if rem <= 0.0 {
        return if suppress_zero_alert {
            QuotaTone::Neutral
        } else {
            QuotaTone::Alert
        };
    }
    if let Some(lim) = limit.filter(|&l| l > 0.0) {
        let pct = rem / lim;
        if pct <= 0.05 {
            return QuotaTone::Alert;
        }
        if pct <= 0.20 {
            return QuotaTone::Warn;
        }
    }
    QuotaTone::Neutral
}

fn build_window_rows(body: &Value, now_unix: i64) -> Vec<WindowRow> {
    let raw_windows = body
        .get("windows")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let has_active = raw_windows
        .iter()
        .any(|w| w.get("source").and_then(Value::as_str) == Some("active_api"));
    let has_passive = raw_windows
        .iter()
        .any(|w| w.get("source").and_then(Value::as_str) == Some("passive_headers"));
    let mixed_sources = has_active && has_passive;

    let mut rows = Vec::new();
    for w in raw_windows {
        let source = w.get("source").and_then(Value::as_str);
        let resets_at = w.get("resets_at_unix").and_then(Value::as_i64);
        if source == Some("passive_headers") && resets_at.is_some_and(|ts| ts <= now_unix) {
            continue;
        }
        let unit = w
            .get("unit")
            .and_then(Value::as_str)
            .unwrap_or("unspecified");
        let limit = opt_f64(w, "limit");
        let used = opt_f64(w, "used");
        let remaining = window_remaining(w);
        if limit.is_none() && used.is_none() && remaining.is_none() {
            continue;
        }

        let (remaining_pct_f64, used_pct_f64) = match unit {
            "percent" => {
                let rem_p = remaining
                    .map(|r| (r / 100.0).clamp(0.0, 1.0))
                    .or_else(|| used.map(|u| (1.0 - u / 100.0).clamp(0.0, 1.0)));
                let used_p = used
                    .map(|u| (u / 100.0).clamp(0.0, 1.0))
                    .or_else(|| rem_p.map(|r| (1.0 - r).clamp(0.0, 1.0)));
                (rem_p, used_p)
            }
            _ => match (limit.filter(|&l| l > 0.0), remaining, used) {
                (Some(l), Some(r), _) => {
                    let rem_p = (r / l).clamp(0.0, 1.0);
                    (Some(rem_p), Some((1.0 - rem_p).clamp(0.0, 1.0)))
                }
                (Some(l), None, Some(u)) => {
                    let used_p = (u / l).clamp(0.0, 1.0);
                    (Some((1.0 - used_p).clamp(0.0, 1.0)), Some(used_p))
                }
                _ => (None, None),
            },
        };

        let remaining_label = match (unit, remaining, limit) {
            ("percent", Some(r), _) => format!("{:.0}% left", r.clamp(0.0, 100.0)),
            ("currency", Some(r), _) => format!("{} left", format_money(r, "USD", false)),
            ("currency", None, Some(l)) => format!("{} limit", format_money(l, "USD", false)),
            ("tokens", Some(r), _) => {
                format!("{} tok left", format_compact_tokens(r.max(0.0) as u64))
            }
            ("requests", Some(r), _) => format!("{:.0} req left", r.max(0.0)),
            (_, Some(r), _) => format!("{r:.0} left"),
            (_, None, Some(l)) => format!("{l:.0} limit"),
            _ => "reported".into(),
        };

        let used_label = match (unit, used, limit) {
            ("percent", Some(u), _) => Some(format!("{:.0}% used", u.clamp(0.0, 100.0))),
            ("percent", None, _) => used_pct_f64.map(|u| format!("{:.0}% used", u * 100.0)),
            ("currency", Some(u), Some(l)) => Some(format!(
                "{} / {}",
                format_money(u, "USD", false),
                format_money(l, "USD", false)
            )),
            ("tokens", Some(u), Some(l)) => Some(format!(
                "{} / {}",
                format_compact_tokens(u.max(0.0) as u64),
                format_compact_tokens(l.max(0.0) as u64)
            )),
            ("requests", Some(u), Some(l)) => Some(format!("{:.0} / {:.0}", u.max(0.0), l)),
            _ => None,
        };

        let window_secs = w.get("window_secs").and_then(Value::as_u64);
        let pace = match (used_pct_f64, window_secs, resets_at) {
            (Some(used_frac), Some(secs), Some(reset)) => {
                compute_window_pace(used_frac, secs, reset, now_unix)
            }
            _ => None,
        };
        let reset_text = resets_at
            .and_then(|ts| format_relative_reset(ts, now_unix, false))
            .map(|rel| format!("Resets in {rel}"));

        let mut tone = pace.map_or(QuotaTone::Neutral, PaceStatus::tone);
        if let Some(rem_p) = remaining_pct_f64 {
            if rem_p <= 0.05 {
                tone = QuotaTone::Alert;
            } else if rem_p <= 0.25 {
                tone = tone.max(QuotaTone::Warn);
            }
        } else if remaining.is_some_and(|r| r <= 0.0) {
            tone = QuotaTone::Alert;
        }

        let source_badge = if mixed_sources {
            match source {
                Some("passive_headers") => Some("Live headers"),
                Some("active_api") => Some("API"),
                _ => None,
            }
        } else {
            None
        };

        rows.push(WindowRow {
            id: w
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("window")
                .to_string(),
            label: human_window_label(w),
            remaining_label,
            used_label,
            remaining_pct: remaining_pct_f64.map(|v| v as f32),
            used_pct: used_pct_f64.map(|v| v as f32),
            reset_text,
            pace,
            source_badge,
            tone,
        });
    }
    rows
}

fn build_spend_rows(body: &Value) -> Vec<SpendRow> {
    let Some(spend) = body.get("reported_spend") else {
        return Vec::new();
    };
    let cur = spend
        .get("currency")
        .and_then(Value::as_str)
        .unwrap_or("USD");
    let mut rows = Vec::new();
    for (key, label) in [
        ("daily", "Today"),
        ("weekly", "7 days"),
        ("monthly", "30 days"),
        ("total", "Total"),
    ] {
        if let Some(val) = opt_f64(spend, key) {
            rows.push(SpendRow {
                label,
                value: format_money(val, cur, false),
            });
        }
    }
    rows
}

fn build_local_usage_rows(body: &Value, now_unix: i64) -> (Vec<LocalUsageRow>, Option<String>) {
    let Some(local) = body.get("local_usage") else {
        return (Vec::new(), None);
    };
    let updated = local
        .get("updated_at_unix")
        .and_then(Value::as_i64)
        .and_then(|ts| format_freshness(ts, now_unix));
    let mut rows = Vec::new();
    let mut any_activity = false;
    for (key, label) in [("today", "Today"), ("last_7d", "7d"), ("last_30d", "30d")] {
        let Some(bucket) = local.get(key) else {
            continue;
        };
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
        let cost = opt_f64(bucket, "known_cost_usd")
            .filter(|&c| c > 0.0)
            .map(compact_cost);
        if requests > 0 || total_tokens > 0 || cost.is_some() {
            any_activity = true;
        }
        let tokens = format!("{} tok", format_compact_tokens(total_tokens));
        let mut summary = format!("{tokens} · {requests} req");
        if let Some(c) = &cost {
            summary.push_str(&format!(" · {c}"));
        }
        rows.push(LocalUsageRow {
            label,
            tokens,
            requests,
            cost,
            summary,
        });
    }
    if !any_activity {
        return (Vec::new(), updated);
    }
    (rows, updated)
}

fn build_detail_note(
    detail_code: Option<&str>,
    is_available: Option<bool>,
    availability: &str,
    raw_source: Option<&str>,
    supports_billing_key: bool,
    has_billing_key: bool,
    has_upstream_data: bool,
) -> (Option<String>, QuotaTone) {
    let code_explanation = detail_code
        .and_then(|code| detail_code_explanation(code, supports_billing_key, has_billing_key));
    if let Some((msg, tone)) = &code_explanation
        && *tone != QuotaTone::Neutral
    {
        return (Some(msg.clone()), *tone);
    }
    if is_available == Some(false) {
        return (
            Some("Account balance unavailable for requests.".into()),
            QuotaTone::Alert,
        );
    }
    if let Some((msg, tone)) = code_explanation {
        return (Some(msg), tone);
    }
    if availability == "unavailable" {
        return (
            Some("Last quota probe failed. Refresh to retry.".into()),
            QuotaTone::Alert,
        );
    }
    if !has_upstream_data && raw_source == Some("unsupported") {
        let msg = if supports_billing_key && !has_billing_key {
            "No balance API. Add an optional read-only Billing Admin key below to fetch upstream spend."
        } else {
            "This provider does not expose a balance API. Alan tracks local usage below."
        };
        return (Some(msg.into()), QuotaTone::Neutral);
    }
    (None, QuotaTone::Neutral)
}

fn matches_exact_https_origin(raw: &str, expected_host: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let Some(rest) = trimmed.strip_prefix("https://") else {
        return false;
    };
    let authority = match rest.find('/') {
        Some(idx) => &rest[..idx],
        None => rest,
    };
    if authority.contains(['@', ':', '?', '#']) {
        return false;
    }
    authority.eq_ignore_ascii_case(expected_host)
}

fn effective_active_captured_at(body: &Value) -> Option<i64> {
    body.get("active_captured_at_unix")
        .and_then(Value::as_i64)
        .filter(|&ts| ts > 0)
        .or_else(|| {
            let is_active_outcome = body.get("source").and_then(Value::as_str)
                == Some("active_api")
                || body.get("availability").and_then(Value::as_str) == Some("unavailable");
            is_active_outcome
                .then(|| body.get("captured_at_unix").and_then(Value::as_i64))
                .flatten()
                .filter(|&ts| ts > 0)
        })
}

fn raw_captured_at(body: &Value) -> Option<i64> {
    body.get("captured_at_unix")
        .and_then(Value::as_i64)
        .filter(|&ts| ts > 0)
}

fn is_active_capability_detail_code(code: &str) -> bool {
    matches!(
        code.trim(),
        "key_scope_only"
            | "no_provider_api"
            | "passive_headers_only"
            | "public_free_tier"
            | "billing_scope_unavailable"
    )
}

fn effective_refusal_captured_at(body: &Value) -> Option<i64> {
    body.get("refusal_captured_at_unix")
        .and_then(Value::as_i64)
        .filter(|&ts| ts > 0)
        .or_else(|| {
            // Backward compatibility for pure passive snapshots without an explicit
            // `refusal_captured_at_unix`: when no active probe timestamp exists, any
            // refusal metadata came from the passive observation at `captured_at_unix`.
            if effective_active_captured_at(body).is_some() {
                return None;
            }
            let meta = body.get("meta").and_then(Value::as_object)?;
            let has_refusal = meta.get("is_available") == Some(&Value::Bool(false))
                || meta
                    .get("detail_code")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .is_some_and(|c| !c.is_empty() && !is_active_capability_detail_code(c));
            has_refusal.then(|| raw_captured_at(body)).flatten()
        })
}

/// Merge a live `/mnt/llm` quota snapshot with a cached CLI-refreshed snapshot
/// by comparing active capture timestamps for active fields while retaining
/// newer non-expired passive response-header windows, refusal metadata whose
/// own refusal timestamp supersedes recovery, and fresher local usage.
pub(crate) fn merge_live_and_cached_quota(live: &Value, cached: &Value, now_unix: i64) -> Value {
    let Some(live_body) = unwrap_quota_body(live) else {
        return cached.clone();
    };
    let Some(cached_body) = unwrap_quota_body(cached) else {
        return live.clone();
    };

    let live_active = effective_active_captured_at(live_body);
    let cached_active = effective_active_captured_at(cached_body);
    let live_ts = raw_captured_at(live_body).max(live_active);
    let cached_ts = raw_captured_at(cached_body).max(cached_active);

    let cached_wins_active = match (cached_active, live_active) {
        (Some(c), Some(l)) => c > l || (c == l && cached_ts > live_ts),
        (Some(_), None) => true,
        (None, Some(_)) => false,
        (None, None) => cached_ts > live_ts,
    };

    let (mut merged, other, base_active, base_ts, other_ts, other_active) = if cached_wins_active {
        (
            cached_body.clone(),
            live_body,
            cached_active,
            cached_ts,
            live_ts,
            live_active,
        )
    } else {
        (
            live_body.clone(),
            cached_body,
            live_active,
            live_ts,
            cached_ts,
            cached_active,
        )
    };

    let base_refusal = effective_refusal_captured_at(&merged);
    let other_refusal = effective_refusal_captured_at(other);

    if let Some(base_obj) = merged.as_object_mut() {
        let mut windows = base_obj
            .get("windows")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        windows.retain(|w| {
            w.get("source").and_then(Value::as_str) != Some("passive_headers")
                || w.get("resets_at_unix")
                    .and_then(Value::as_i64)
                    .is_none_or(|ts| ts > now_unix)
        });
        let other_is_newer_passive = other_ts > base_ts
            || (other_ts.is_some() && other_ts == base_ts && other_active < other_ts);
        let mut added_passive_metric = false;
        if let Some(other_windows) = other.get("windows").and_then(Value::as_array) {
            for incoming in other_windows {
                if incoming.get("source").and_then(Value::as_str) != Some("passive_headers") {
                    continue;
                }
                if incoming
                    .get("resets_at_unix")
                    .and_then(Value::as_i64)
                    .is_some_and(|ts| ts <= now_unix)
                {
                    continue;
                }
                let incoming_id = incoming.get("id").and_then(Value::as_str);
                if let Some(existing) = windows.iter_mut().find(|w| {
                    w.get("source").and_then(Value::as_str) == Some("passive_headers")
                        && w.get("id").and_then(Value::as_str) == incoming_id
                }) {
                    if other_is_newer_passive {
                        *existing = incoming.clone();
                        added_passive_metric = true;
                    }
                } else {
                    windows.push(incoming.clone());
                    added_passive_metric = true;
                }
            }
        }
        base_obj.insert("windows".into(), Value::Array(windows));
        if added_passive_metric
            && base_obj.get("availability").and_then(Value::as_str) == Some("unknown")
        {
            base_obj.insert("availability".into(), Value::String("reported".into()));
        }

        if let Some(other_local) = other.get("local_usage") {
            let base_local_ts = base_obj
                .get("local_usage")
                .and_then(|v| v.get("updated_at_unix"))
                .and_then(Value::as_i64);
            let other_local_ts = other_local.get("updated_at_unix").and_then(Value::as_i64);
            if base_local_ts.is_none() || other_local_ts > base_local_ts {
                base_obj.insert("local_usage".into(), other_local.clone());
            }
        }

        let base_is_unsupported =
            base_obj.get("source").and_then(Value::as_str) == Some("unsupported");
        let other_refusal_ts = other_refusal.filter(|&refusal_ts| {
            base_refusal.is_none_or(|b| refusal_ts > b)
                && (base_is_unsupported
                    || (base_active.is_none_or(|active_ts| refusal_ts > active_ts)
                        && (base_active.is_some() || base_ts.is_none_or(|ts| refusal_ts > ts))))
        });

        if let Some(other_meta) = other.get("meta").and_then(Value::as_object) {
            let mut meta = base_obj
                .get("meta")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            for key in ["console_url", "plan"] {
                if !meta.contains_key(key)
                    && let Some(val) = other_meta.get(key)
                {
                    meta.insert(key.into(), val.clone());
                }
            }
            if let Some(refusal_ts) = other_refusal_ts {
                if other_meta.get("is_available") == Some(&Value::Bool(false)) {
                    meta.insert("is_available".into(), Value::Bool(false));
                }
                if let Some(code) = other_meta
                    .get("detail_code")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|c| !c.is_empty() && !is_active_capability_detail_code(c))
                {
                    meta.insert("detail_code".into(), Value::String(code.to_string()));
                }
                base_obj.insert(
                    "refusal_captured_at_unix".into(),
                    serde_json::json!(refusal_ts),
                );
            }
            if !meta.is_empty() {
                base_obj.insert("meta".into(), Value::Object(meta));
            }
        }
    }

    merged
}

/// Select up to `limit` quota windows for compact views, prioritizing exhausted
/// or highest-severity/tightest windows before truncating.
pub(crate) fn select_compact_windows(windows: &[WindowRow], limit: usize) -> Vec<&WindowRow> {
    if windows.len() <= limit {
        return windows.iter().collect();
    }
    let mut ranked: Vec<(usize, &WindowRow)> = windows.iter().enumerate().collect();
    ranked.sort_by(|(idx_a, a), (idx_b, b)| {
        b.tone
            .cmp(&a.tone)
            .then_with(|| {
                if a.tone != QuotaTone::Neutral {
                    let rem_a = a.remaining_pct.unwrap_or(f32::INFINITY);
                    let rem_b = b.remaining_pct.unwrap_or(f32::INFINITY);
                    rem_a.total_cmp(&rem_b)
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .then_with(|| idx_a.cmp(idx_b))
    });
    ranked.into_iter().take(limit).map(|(_, w)| w).collect()
}

fn infer_supports_billing_key(
    provider: &str,
    preset: Option<&str>,
    quota: &Value,
    top_console_url: Option<&str>,
    account: &Value,
) -> bool {
    let body = unwrap_quota_body(quota);
    let effective_preset = preset
        .or_else(|| body.and_then(|b| b.get("preset")).and_then(Value::as_str))
        .unwrap_or("");
    if effective_preset == "chatgpt" || provider == "chatgpt" {
        return false;
    }
    if matches!(
        effective_preset,
        "openrouter"
            | "deepseek"
            | "opencode_go"
            | "opencode_zen"
            | "commandcode"
            | "vertex_gemini"
            | "typesafe"
    ) {
        return false;
    }
    if let Some(base_url) = account.get("base_url").and_then(Value::as_str) {
        return match provider {
            "anthropic_messages" => matches_exact_https_origin(base_url, "api.anthropic.com"),
            "openai_responses"
            | "openai_chat_completions"
            | "openai_chat_completions_compatible" => {
                matches_exact_https_origin(base_url, "api.openai.com")
            }
            _ => false,
        };
    }
    let console = body
        .and_then(|b| b.get("meta"))
        .and_then(|m| m.get("console_url"))
        .and_then(Value::as_str)
        .or(top_console_url)
        .unwrap_or("");
    match provider {
        "anthropic_messages" => {
            console.is_empty()
                || matches_exact_https_origin(console, "console.anthropic.com")
                || matches_exact_https_origin(console, "platform.claude.com")
        }
        "openai_responses" | "openai_chat_completions" => {
            console.is_empty() || matches_exact_https_origin(console, "platform.openai.com")
        }
        _ => false,
    }
}
