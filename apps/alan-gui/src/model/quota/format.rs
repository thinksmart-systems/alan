//! Pure formatting, pace calculation, URL validation, and multi-metric quota
//! brief rendering helpers.

use serde_json::Value;

use super::super::telemetry::human_reason;
use super::{PaceStatus, QuotaTone};

/// Strictly validates an external billing console URL to `https://` with a
/// non-empty host and no whitespace, control characters, or userinfo (`@`).
pub fn validate_https_console_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let rest = trimmed.strip_prefix("https://")?;
    if rest.is_empty() || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let host = if let Some(v6) = authority.strip_prefix('[') {
        v6.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    if host.is_empty() || (!host.contains('.') && host != "localhost") {
        return None;
    }
    Some(trimmed.to_string())
}

/// VibeUsage-style burn-rate pace status comparing consumed fraction against
/// elapsed fraction of a rolling or periodic window.
pub fn compute_window_pace(
    used_fraction: f64,
    window_secs: u64,
    resets_at_unix: i64,
    now_unix: i64,
) -> Option<PaceStatus> {
    if !used_fraction.is_finite() || window_secs == 0 || resets_at_unix <= now_unix {
        return None;
    }
    let used = used_fraction.clamp(0.0, 1.0);
    if used >= 0.95 {
        return Some(PaceStatus::Critical);
    }
    let remaining_secs =
        (resets_at_unix - now_unix).clamp(0, i64::try_from(window_secs).ok()?) as f64;
    let total_secs = window_secs as f64;
    let elapsed_fraction = ((total_secs - remaining_secs) / total_secs).clamp(0.0, 1.0);

    if used <= 0.01 {
        return Some(PaceStatus::Normal);
    }
    if elapsed_fraction < 0.05 {
        return Some(if used >= 0.25 {
            PaceStatus::Critical
        } else if used >= 0.12 {
            PaceStatus::Fast
        } else {
            PaceStatus::Normal
        });
    }
    let pace_ratio = used / elapsed_fraction;
    if pace_ratio >= 1.5 || (used >= 0.90 && pace_ratio >= 1.1) {
        Some(PaceStatus::Critical)
    } else if pace_ratio >= 1.15 {
        Some(PaceStatus::Fast)
    } else {
        Some(PaceStatus::Normal)
    }
}

/// Human relative reset countdown (`"2h 14m"`, `"4d 3h"`, `"42m"`, `"30s"`),
/// returning `None` when the window has already reset.
pub fn format_relative_reset(resets_at_unix: i64, now_unix: i64, compact: bool) -> Option<String> {
    if resets_at_unix <= now_unix {
        return None;
    }
    let secs = (resets_at_unix - now_unix) as u64;
    let sep = if compact { "" } else { " " };
    let text = if secs >= 86_400 {
        let days = secs / 86_400;
        let hours = (secs % 86_400) / 3_600;
        if hours > 0 {
            format!("{days}d{sep}{hours}h")
        } else {
            format!("{days}d")
        }
    } else if secs >= 3_600 {
        let hours = secs / 3_600;
        let mins = (secs % 3_600) / 60;
        if mins > 0 {
            format!("{hours}h{sep}{mins}m")
        } else {
            format!("{hours}h")
        }
    } else if secs >= 60 {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
    };
    Some(text)
}

/// Staleness caption (`"Updated just now"`, `"Updated 2m ago"`, `"Updated 3h ago"`).
pub fn format_freshness(captured_at_unix: i64, now_unix: i64) -> Option<String> {
    let short = format_short_freshness(captured_at_unix, now_unix)?;
    Some(format!("Updated {short}"))
}

/// Short freshness label (`"just now"`, `"42s ago"`, `"2m ago"`, `"3h ago"`).
pub fn format_short_freshness(captured_at_unix: i64, now_unix: i64) -> Option<String> {
    if captured_at_unix <= 0 {
        return None;
    }
    let delta = now_unix.saturating_sub(captured_at_unix);
    Some(match delta {
        0..=9 => "just now".to_string(),
        10..=59 => format!("{delta}s ago"),
        60..=3_599 => format!("{}m ago", delta / 60),
        3_600..=86_399 => format!("{}h ago", delta / 3_600),
        _ => format!("{}d ago", delta / 86_400),
    })
}

/// Compact token formatting suited for quota briefs (`85k`, `124k`, `1.2M`, `950`).
pub fn format_compact_tokens(tokens: u64) -> String {
    match tokens {
        0..=999 => tokens.to_string(),
        1_000..=99_999 => {
            let tenths = (tokens * 10 + 500) / 1_000;
            if tenths.is_multiple_of(10) {
                format!("{}k", tenths / 10)
            } else {
                format!("{}.{}k", tenths / 10, tenths % 10)
            }
        }
        100_000..=999_999 => format!("{}k", (tokens + 500) / 1_000),
        _ => {
            let tenths = (tokens * 10 + 500_000) / 1_000_000;
            if tenths.is_multiple_of(10) {
                format!("{}M", tenths / 10)
            } else {
                format!("{}.{}M", tenths / 10, tenths % 10)
            }
        }
    }
}

/// Rich multi-metric one-line quota brief preserving balances, multi-currency,
/// secondary windows with relative reset, spend, and honest fallbacks.
pub fn format_quota_brief(quota: &Value, now_unix: i64) -> Option<String> {
    let body = unwrap_quota_body(quota)?;
    let meta = body.get("meta");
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
    let availability = body
        .get("availability")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let source = body.get("source").and_then(Value::as_str);

    let mut parts = Vec::new();
    let mut has_upstream_metric = false;
    let active_windows_have_capacity = has_active_window_capacity(body, now_unix);

    let balance_items = body
        .get("balances")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let account_balances: Vec<&Value> = balance_items
        .iter()
        .filter(|b| b.get("scope").and_then(Value::as_str) == Some("account"))
        .filter(|b| opt_f64(b, "remaining").is_some())
        .collect();
    let mut distinct_currencies: Vec<&str> = Vec::new();
    for b in &account_balances {
        let cur = b.get("currency").and_then(Value::as_str).unwrap_or("");
        if !distinct_currencies.contains(&cur) {
            distinct_currencies.push(cur);
        }
    }

    if distinct_currencies.len() > 1 {
        let any_positive = account_balances
            .iter()
            .any(|b| opt_f64(b, "remaining").is_some_and(|r| r > 0.0));
        if any_positive || !active_windows_have_capacity {
            for b in &account_balances {
                if let Some(rem) = opt_f64(b, "remaining") {
                    let cur = b.get("currency").and_then(Value::as_str).unwrap_or("");
                    parts.push(format_money(rem, cur, true));
                    has_upstream_metric = true;
                }
            }
        }
    } else if let Some(bal) = body.get("balance")
        && bal.get("kind").and_then(Value::as_str) == Some("reported")
        && let Some(amount) = opt_f64(bal, "amount")
    {
        if amount > 0.0 || !active_windows_have_capacity {
            let cur = bal.get("currency").and_then(Value::as_str).unwrap_or("");
            parts.push(format!("{} left", format_money(amount, cur, false)));
            has_upstream_metric = true;
        }
    } else if let Some(first_acc) = account_balances.first()
        && let Some(rem) = opt_f64(first_acc, "remaining")
    {
        if rem > 0.0 || !active_windows_have_capacity {
            let cur = first_acc
                .get("currency")
                .and_then(Value::as_str)
                .unwrap_or("");
            parts.push(format!("{} left", format_money(rem, cur, false)));
            has_upstream_metric = true;
        }
    } else if let Some(key_bal) = balance_items
        .iter()
        .find(|b| b.get("scope").and_then(Value::as_str) == Some("api_key"))
        && let Some(text) = format_key_balance_brief(key_bal)
    {
        parts.push(text);
        has_upstream_metric = true;
    }

    if let Some(plan_label) = plan.as_ref()
        && !has_upstream_metric
    {
        parts.insert(0, plan_label.clone());
    }

    let mut candidate_windows: Vec<(usize, u8, f64, Option<i64>, String)> = Vec::new();
    for (idx, w) in body
        .get("windows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        let is_passive = w.get("source").and_then(Value::as_str) == Some("passive_headers");
        let resets_at = w.get("resets_at_unix").and_then(Value::as_i64);
        if is_passive && resets_at.is_some_and(|ts| ts <= now_unix) {
            continue;
        }
        let Some(text) = format_window_brief(w) else {
            continue;
        };
        let remaining_frac = window_remaining_fraction(w);
        let severity = if remaining_frac.is_some_and(|f| f <= 0.05)
            || opt_f64(w, "remaining").is_some_and(|r| r <= 0.0)
        {
            2u8
        } else if remaining_frac.is_some_and(|f| f <= 0.25) {
            1u8
        } else {
            0u8
        };
        candidate_windows.push((
            idx,
            severity,
            remaining_frac.unwrap_or(f64::INFINITY),
            resets_at,
            text,
        ));
    }
    if candidate_windows.len() > 2 {
        candidate_windows.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| {
                    if a.1 > 0 {
                        a.2.total_cmp(&b.2)
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .then_with(|| a.0.cmp(&b.0))
        });
        candidate_windows.truncate(2);
    }
    let mut showed_reset = false;
    for (_, _, _, resets_at, mut text) in candidate_windows {
        if !showed_reset
            && let Some(ts) = resets_at
            && let Some(rel) = format_relative_reset(ts, now_unix, true)
        {
            text.push_str(&format!(" ({rel})"));
            showed_reset = true;
        }
        parts.push(text);
        has_upstream_metric = true;
    }

    if let Some(spend) = body.get("reported_spend")
        && let Some(spend_text) = format_spend_brief(spend)
    {
        parts.push(spend_text);
        has_upstream_metric = true;
    }

    if !has_upstream_metric {
        if let Some(code) = detail_code
            && is_limit_error_code(code)
        {
            parts.push("Limit reached".to_string());
        } else if is_available == Some(false) || availability == "unavailable" {
            parts.push("Quota unavailable".to_string());
        } else if plan.is_none()
            && (source == Some("unsupported")
                || matches!(
                    detail_code,
                    Some("no_provider_api" | "passive_headers_only")
                ))
        {
            parts.push("No balance API".to_string());
        }
        if let Some(local) = body.get("local_usage").and_then(format_local_usage_brief) {
            parts.push(local);
        }
    }

    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// Human explanation for a bounded `meta.detail_code`, if recognized.
pub fn detail_code_explanation(
    code: &str,
    supports_billing_key: bool,
    has_billing_key: bool,
) -> Option<(String, QuotaTone)> {
    match code.trim() {
        "key_scope_only" => Some((
            "API key scope only — account-wide credits require an OpenRouter management key."
                .into(),
            QuotaTone::Neutral,
        )),
        "no_provider_api" => Some((
            "This provider does not expose a balance or quota API. Alan tracks local usage below."
                .into(),
            QuotaTone::Neutral,
        )),
        "passive_headers_only" => {
            let msg = if supports_billing_key && !has_billing_key {
                "No balance API. Live rate-limit headers appear after requests, or add a read-only Billing Admin key below for upstream spend."
            } else {
                "No balance API. Live rate-limit headers appear after requests, alongside Alan local usage below."
            };
            Some((msg.into(), QuotaTone::Neutral))
        }
        "public_free_tier" => Some((
            "Using public free tier — no paid credit balance.".into(),
            QuotaTone::Neutral,
        )),
        "billing_scope_unavailable" => Some((
            "Billing balance endpoint is not authorized for this credential scope.".into(),
            QuotaTone::Neutral,
        )),
        "subscription_sharing_usage_limit_exceeded" => Some((
            "ChatGPT subscription usage limit reached.".into(),
            QuotaTone::Alert,
        )),
        "subscription_sharing_workplace_individual_usage_limit_exceeded" => Some((
            "ChatGPT workplace subscription usage limit reached.".into(),
            QuotaTone::Alert,
        )),
        "rate_limited" => Some(("Upstream rate limit reached.".into(), QuotaTone::Alert)),
        "credit_exhausted" => Some((
            "Upstream credit balance exhausted.".into(),
            QuotaTone::Alert,
        )),
        "quota_window_exhausted" => {
            Some(("Upstream quota window exhausted.".into(), QuotaTone::Alert))
        }
        "" => None,
        other => Some((human_reason(other), QuotaTone::Warn)),
    }
}

pub(super) fn unwrap_quota_body(quota: &Value) -> Option<&Value> {
    if quota.is_null() {
        return None;
    }
    let body = quota.get("quota").unwrap_or(quota);
    body.is_object().then_some(body)
}

pub(super) fn opt_f64(value: &Value, key: &str) -> Option<f64> {
    value
        .get(key)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
}

pub(super) fn source_display_label(source: &str) -> Option<&'static str> {
    match source {
        "active_api" => Some("Provider API"),
        "passive_headers" => Some("Response headers"),
        "unsupported" => Some("No balance API"),
        _ => None,
    }
}

fn is_limit_error_code(code: &str) -> bool {
    matches!(
        code,
        "subscription_sharing_usage_limit_exceeded"
            | "subscription_sharing_workplace_individual_usage_limit_exceeded"
            | "rate_limited"
            | "credit_exhausted"
            | "quota_window_exhausted"
    )
}

pub(super) fn title_case_plan(raw: &str) -> String {
    let trimmed = raw.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "plus" => "Plus".into(),
        "pro" => "Pro".into(),
        "free" => "Free".into(),
        "team" => "Team".into(),
        "enterprise" => "Enterprise".into(),
        "edu" => "Edu".into(),
        "go" => "Go".into(),
        "paid" => "Paid".into(),
        _ => {
            let mut chars = trimmed.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        }
    }
}

pub(super) fn format_money(amount: f64, currency: &str, force_usd_code: bool) -> String {
    let abs = amount.abs();
    let sign = if amount < 0.0 { "-" } else { "" };
    let num = if abs > 0.0 && abs < 0.01 {
        format!("{abs:.4}")
    } else {
        format!("{abs:.2}")
    };
    match currency.trim().to_ascii_uppercase().as_str() {
        "USD" => {
            if force_usd_code {
                format!("{sign}${num} USD")
            } else {
                format!("{sign}${num}")
            }
        }
        "CNY" | "RMB" => format!("{sign}¥{num} CNY"),
        "EUR" => format!("{sign}€{num} EUR"),
        "GBP" => format!("{sign}£{num} GBP"),
        "" => format!("{sign}{num}"),
        other => format!("{sign}{num} {other}"),
    }
}

fn format_compact_limit_money(amount: f64, currency: &str) -> String {
    let is_whole = (amount - amount.round()).abs() < 1e-6;
    if currency.eq_ignore_ascii_case("USD") && is_whole {
        format!("${:.0}", amount.round())
    } else {
        format_money(amount, currency, false)
    }
}

fn format_key_balance_brief(key_bal: &Value) -> Option<String> {
    let cur = key_bal
        .get("currency")
        .and_then(Value::as_str)
        .unwrap_or("USD");
    match (opt_f64(key_bal, "remaining"), opt_f64(key_bal, "limit")) {
        (Some(rem), Some(lim)) if lim > 0.0 => Some(format!(
            "Key {}/{}",
            format_money(rem, cur, false),
            format_compact_limit_money(lim, cur)
        )),
        (Some(rem), _) => Some(format!("Key {} left", format_money(rem, cur, false))),
        (None, Some(lim)) => Some(format!("Key limit {}", format_money(lim, cur, false))),
        (None, None) => {
            opt_f64(key_bal, "used").map(|u| format!("Key {} used", format_money(u, cur, false)))
        }
    }
}

fn short_duration_id(window_secs: u64) -> Option<String> {
    if window_secs == 0 {
        return None;
    }
    if window_secs.is_multiple_of(86_400) {
        Some(format!("{}d", window_secs / 86_400))
    } else if window_secs.is_multiple_of(3_600) {
        Some(format!("{}h", window_secs / 3_600))
    } else if window_secs.is_multiple_of(60) {
        Some(format!("{}m", window_secs / 60))
    } else {
        None
    }
}

fn short_window_id(window: &Value) -> String {
    let id = window.get("id").and_then(Value::as_str).unwrap_or("window");
    let window_secs = window.get("window_secs").and_then(Value::as_u64);
    match id.to_ascii_lowercase().as_str() {
        "rolling" => window_secs
            .and_then(short_duration_id)
            .unwrap_or_else(|| "rolling".into()),
        "codex_primary" => window_secs
            .and_then(short_duration_id)
            .unwrap_or_else(|| "primary".into()),
        "codex_secondary" => window_secs
            .and_then(short_duration_id)
            .unwrap_or_else(|| "secondary".into()),
        "five_hour" | "fivehour" | "5h" | "anthropic_5h" => "5h".into(),
        "weekly" | "7d" | "anthropic_7d" => "7d".into(),
        "monthly" | "30d" => "30d".into(),
        "requests" | "anthropic_requests" => "req".into(),
        "tokens" | "anthropic_tokens" => "tok".into(),
        "input_tokens" | "anthropic_input_tokens" => "in-tok".into(),
        "output_tokens" | "anthropic_output_tokens" => "out-tok".into(),
        "free_model_daily_requests" => "free/day".into(),
        _ => id.to_string(),
    }
}

pub(super) fn human_window_label(window: &Value) -> String {
    if let Some(label) = window
        .get("label")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return label.to_string();
    }
    let id = window.get("id").and_then(Value::as_str).unwrap_or("window");
    let window_secs = window.get("window_secs").and_then(Value::as_u64);
    match id.to_ascii_lowercase().as_str() {
        "5h" | "five_hour" | "fivehour" | "rolling" | "anthropic_5h" => "5-hour window".into(),
        "7d" | "weekly" | "anthropic_7d" => "Weekly window".into(),
        "30d" | "monthly" => "Monthly window".into(),
        "codex_primary" => window_secs
            .and_then(short_duration_id)
            .map(|d| format!("Primary ({d})"))
            .unwrap_or_else(|| "Primary window".into()),
        "codex_secondary" => window_secs
            .and_then(short_duration_id)
            .map(|d| format!("Secondary ({d})"))
            .unwrap_or_else(|| "Secondary window".into()),
        "requests" | "anthropic_requests" => "Requests".into(),
        "tokens" | "anthropic_tokens" => "Tokens".into(),
        "input_tokens" | "anthropic_input_tokens" => "Input tokens".into(),
        "output_tokens" | "anthropic_output_tokens" => "Output tokens".into(),
        "free_model_daily_requests" => "Free model daily requests".into(),
        _ => human_reason(id),
    }
}

/// True when the snapshot has at least one non-expired active subscription
/// window (`source != "passive_headers"`, excluding auxiliary OpenRouter
/// `free_model_daily_requests`) with remaining capacity `> 0.0`, and upstream
/// has not marked `meta.is_available == Some(false)`.
pub(super) fn has_active_window_capacity(body: &Value, now_unix: i64) -> bool {
    if body
        .get("meta")
        .and_then(|m| m.get("is_available"))
        .and_then(Value::as_bool)
        == Some(false)
    {
        return false;
    }
    let snapshot_is_passive = body.get("source").and_then(Value::as_str) == Some("passive_headers");
    body.get("windows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|w| {
            let is_passive = match w.get("source").and_then(Value::as_str) {
                Some("passive_headers") => true,
                Some(_) => false,
                None => snapshot_is_passive,
            };
            !is_passive
                && w.get("id").and_then(Value::as_str) != Some("free_model_daily_requests")
                && w.get("resets_at_unix")
                    .and_then(Value::as_i64)
                    .is_none_or(|ts| ts > now_unix)
                && window_remaining(w)
                    .or_else(|| {
                        (w.get("unit").and_then(Value::as_str) == Some("percent"))
                            .then(|| opt_f64(w, "used").map(|u| (100.0 - u).max(0.0)))
                            .flatten()
                    })
                    .is_some_and(|rem| rem > 0.0)
        })
}

pub(super) fn window_remaining(window: &Value) -> Option<f64> {
    opt_f64(window, "remaining").or_else(|| {
        let limit = opt_f64(window, "limit")?;
        let used = opt_f64(window, "used")?;
        Some((limit - used).max(0.0))
    })
}

fn window_remaining_fraction(window: &Value) -> Option<f64> {
    let rem = window_remaining(window)?;
    let unit = window
        .get("unit")
        .and_then(Value::as_str)
        .unwrap_or("unspecified");
    if unit == "percent" {
        return Some((rem / 100.0).clamp(0.0, 1.0));
    }
    let limit = opt_f64(window, "limit").filter(|&l| l > 0.0)?;
    Some((rem / limit).clamp(0.0, 1.0))
}

fn format_window_brief(window: &Value) -> Option<String> {
    let rem = window_remaining(window)?;
    let id = short_window_id(window);
    let unit = window
        .get("unit")
        .and_then(Value::as_str)
        .unwrap_or("unspecified");
    let metric = match unit {
        "percent" => format!("{:.0}% left", rem.clamp(0.0, 100.0)),
        "currency" => format!("{} left", format_money(rem, "USD", false)),
        "tokens" => {
            if let Some(limit) = opt_f64(window, "limit").filter(|&l| l > 0.0) {
                let pct = ((rem / limit) * 100.0).clamp(0.0, 100.0);
                format!("{pct:.0}% left")
            } else {
                format!("{} left", format_compact_tokens(rem.max(0.0) as u64))
            }
        }
        "requests" => format!("{:.0} left", rem.max(0.0)),
        _ => format!("{rem:.0} left"),
    };
    Some(format!("{id} {metric}"))
}

fn format_spend_brief(spend: &Value) -> Option<String> {
    let cur = spend
        .get("currency")
        .and_then(Value::as_str)
        .unwrap_or("USD");
    if let Some(daily) = opt_f64(spend, "daily") {
        return Some(format!("{} today", format_money(daily, cur, false)));
    }
    if let Some(weekly) = opt_f64(spend, "weekly") {
        return Some(format!("{} 7d", format_money(weekly, cur, false)));
    }
    if let Some(monthly) = opt_f64(spend, "monthly") {
        return Some(format!("{} 30d", format_money(monthly, cur, false)));
    }
    opt_f64(spend, "total").map(|total| format!("{} spent", format_money(total, cur, false)))
}

fn format_local_usage_brief(local: &Value) -> Option<String> {
    for (key, suffix) in [("today", "today"), ("last_7d", "7d"), ("last_30d", "30d")] {
        let Some(bucket) = local.get(key) else {
            continue;
        };
        let input = bucket
            .get("input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let output = bucket
            .get("output_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let requests = bucket.get("requests").and_then(Value::as_u64).unwrap_or(0);
        let tokens = input.saturating_add(output);
        if tokens > 0 {
            return Some(format!(
                "{} tok {suffix} (local)",
                format_compact_tokens(tokens)
            ));
        }
        if requests > 0 {
            return Some(format!("{requests} req {suffix} (local)"));
        }
    }
    None
}
