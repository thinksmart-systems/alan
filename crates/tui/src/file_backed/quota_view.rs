//! Quota parsing, semantic tone/pace analysis, progress bars, and rich formatting for the TUI.
//!
//! Pure formatting over sanitized JSON from `/mnt/llm/accounts/<id>/quota` and
//! Connection Service projections. Never reads secrets, never fabricates zeros,
//! and never displays raw Unix epoch timestamps.

use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use super::model::safe;
use super::routing::{RoutingOverview, UNKNOWN_QUOTA};

#[path = "quota_detail.rs"]
mod detail;

pub(super) use detail::{account_detail_lines, account_list_quota_label, status_panel_quota_rows};

/// Semantic health tone for quota display in the status bar and `/quota`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum QuotaTone {
    #[default]
    Neutral,
    Warn,
    Critical,
}

/// Burn-pace status for a quota window with known `window_secs` and `resets_at_unix`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WindowPace {
    Normal,
    Fast,
    Critical,
}

impl WindowPace {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Fast => "fast",
            Self::Critical => "critical",
        }
    }
}

/// Current wall-clock Unix timestamp in seconds.
pub(super) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Pick the active candidate account from `/mnt/llm/pools/<pool>/status`.
///
/// Priority: non-cooling `pin` -> non-cooling `sticky` -> first non-cooling
/// candidate in `order` -> first enabled non-cooling entry in `candidates` ->
/// `last_generation_account` -> fallback (`pin` -> `sticky` -> first listed).
pub(super) fn select_pool_candidate(
    status: &Value,
    last_generation_account: Option<&str>,
) -> Option<String> {
    let is_cooling = |account: &str| {
        status
            .get("candidates")
            .and_then(Value::as_array)
            .is_some_and(|candidates| {
                candidates.iter().any(|entry| {
                    entry.get("account").and_then(Value::as_str) == Some(account)
                        && (entry.get("cooling").and_then(Value::as_bool) == Some(true)
                            || entry.get("enabled").and_then(Value::as_bool) == Some(false))
                })
            })
    };

    let pin = status
        .get("pin")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let sticky = status
        .get("sticky")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(pin) = pin
        && !is_cooling(pin)
    {
        return Some(pin.to_string());
    }
    if let Some(sticky) = sticky
        && !is_cooling(sticky)
    {
        return Some(sticky.to_string());
    }
    if let Some(order) = status.get("order").and_then(Value::as_array) {
        for entry in order {
            if let Some(account) = entry
                .get("account")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                && !is_cooling(account)
            {
                return Some(account.to_string());
            }
        }
    }
    if let Some(candidates) = status.get("candidates").and_then(Value::as_array) {
        for entry in candidates {
            let enabled = entry
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let cooling = entry
                .get("cooling")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if enabled
                && !cooling
                && let Some(account) = entry
                    .get("account")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                return Some(account.to_string());
            }
        }
    }
    if let Some(last) = last_generation_account
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(last.to_string());
    }
    if let Some(pin) = pin {
        return Some(pin.to_string());
    }
    if let Some(sticky) = sticky {
        return Some(sticky.to_string());
    }
    status
        .get("order")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .or_else(|| {
            status
                .get("candidates")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
        })
        .and_then(|entry| entry.get("account"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

/// Format a reset timestamp as a human-readable relative countdown (`in 2h 14m`).
pub(super) fn format_relative_reset(resets_at_unix: i64, now_unix: i64) -> String {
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
pub(super) fn format_freshness(captured_at_unix: Option<i64>, now_unix: i64) -> String {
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

pub(super) fn format_source_label(source: Option<&str>) -> &'static str {
    match source {
        Some("active_api") => "live",
        Some("passive_headers") => "headers",
        Some("unsupported") => "no-api",
        _ => "unprobed",
    }
}

fn format_currency_compact(amount: f64, currency: Option<&str>) -> String {
    let num = format_currency_window_amount(amount);
    match currency.map(|c| safe(c).trim().to_string()) {
        Some(ref c) if c == "USD" => format!("${num}"),
        Some(ref c) if c == "CNY" => format!("¥{num}"),
        Some(ref c) if !c.is_empty() => format!("{num} {c}"),
        _ => num,
    }
}

fn format_currency_labeled(amount: f64, currency: Option<&str>) -> String {
    let num = format_currency_window_amount(amount);
    match currency.map(|c| safe(c).trim().to_string()) {
        Some(ref c) if c == "USD" => format!("${num} USD"),
        Some(ref c) if c == "CNY" => format!("¥{num} CNY"),
        Some(ref c) if !c.is_empty() => format!("{num} {c}"),
        _ => num,
    }
}

pub(super) fn format_currency_window_amount(amount: f64) -> String {
    let normalized = if amount == 0.0 { 0.0 } else { amount };
    if normalized != 0.0 && normalized.abs() < 0.01 {
        format!("{normalized:.4}")
    } else {
        format!("{normalized:.2}")
    }
}

fn format_tokens_compact(tokens: u64) -> String {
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

fn window_remaining(window: &Value) -> Option<f64> {
    let metric = |field: &str| {
        window
            .get(field)
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
    };
    metric("remaining").or_else(|| Some((metric("limit")? - metric("used")?).max(0.0)))
}

/// Remaining percentage `0.0..=100.0` for a window, when derivable from upstream data.
pub(super) fn window_remaining_pct(window: &Value) -> Option<f64> {
    let unit = window.get("unit").and_then(Value::as_str);
    let remaining = window_remaining(window);
    if unit == Some("percent") {
        let pct = remaining.or_else(|| {
            window
                .get("used")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
                .map(|used| 100.0 - used)
        })?;
        return Some(pct.clamp(0.0, 100.0));
    }
    let limit = window
        .get("limit")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)?;
    let remaining = remaining?;
    Some(((remaining / limit) * 100.0).clamp(0.0, 100.0))
}

/// Compute burn pace for a quota window when remaining % and duration are available.
pub(super) fn window_pace(window: &Value, now_unix: i64) -> Option<WindowPace> {
    let remaining_pct = window_remaining_pct(window)?;
    if remaining_pct < 10.0 {
        return Some(WindowPace::Critical);
    }
    if let (Some(window_secs), Some(resets_at)) = (
        window
            .get("window_secs")
            .and_then(Value::as_u64)
            .filter(|&secs| secs > 0),
        window.get("resets_at_unix").and_then(Value::as_i64),
    ) && resets_at > now_unix
    {
        let used_fraction = (1.0 - remaining_pct / 100.0).clamp(0.0, 1.0);
        let remaining_secs = (resets_at - now_unix).clamp(0, window_secs as i64) as f64;
        let elapsed_fraction = (1.0 - remaining_secs / window_secs as f64).clamp(0.0, 1.0);
        if elapsed_fraction >= 0.05
            && used_fraction >= 0.50
            && used_fraction > elapsed_fraction + 0.35
        {
            return Some(WindowPace::Critical);
        }
        if used_fraction >= 0.20 && used_fraction > elapsed_fraction + 0.20 {
            return Some(WindowPace::Fast);
        }
    }
    if remaining_pct < 25.0 {
        return Some(WindowPace::Fast);
    }
    Some(WindowPace::Normal)
}

fn window_remaining_for_display(window: &Value) -> Option<f64> {
    window_remaining(window).or_else(|| {
        (window.get("unit").and_then(Value::as_str) == Some("percent"))
            .then(|| window_remaining_pct(window))
            .flatten()
    })
}

fn is_passive_window(body: &Value, window: &Value) -> bool {
    match window.get("source").and_then(Value::as_str) {
        Some("passive_headers") => true,
        Some(_) => false,
        None => body.get("source").and_then(Value::as_str) == Some("passive_headers"),
    }
}

/// Whether non-expired active quota windows still have remaining capacity.
///
/// Prevents an empty `$0.00` optional pay-as-you-go fallback wallet (such as
/// OpenCode Go) from triggering a false critical alarm or crowding out healthy
/// subscription windows.
fn has_active_window_capacity(body: &Value, now_unix: i64) -> bool {
    body.get("windows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|window| {
            if is_passive_window(body, window)
                || window.get("id").and_then(Value::as_str) == Some("free_model_daily_requests")
            {
                return false;
            }
            if window
                .get("resets_at_unix")
                .and_then(Value::as_i64)
                .is_some_and(|resets| resets <= now_unix)
            {
                return false;
            }
            window_remaining_for_display(window).is_some_and(|remaining| remaining > 0.0)
        })
}

fn is_expired_passive_window(window: &Value, now_unix: i64) -> bool {
    window.get("source").and_then(Value::as_str) == Some("passive_headers")
        && window
            .get("resets_at_unix")
            .and_then(Value::as_i64)
            .is_some_and(|resets| resets <= now_unix)
}

/// Compute semantic tone for a quota snapshot (warning `<25%` or fast pace; critical `<10%` or unavailable).
pub(super) fn quota_tone_at(value: &Value, now_unix: i64) -> QuotaTone {
    let body = value.get("quota").unwrap_or(value);
    if let Some(meta) = body.get("meta") {
        if meta.get("is_available").and_then(Value::as_bool) == Some(false) {
            return QuotaTone::Critical;
        }
        if let Some(code) = meta.get("detail_code").and_then(Value::as_str)
            && matches!(
                code,
                "subscription_sharing_usage_limit_exceeded"
                    | "subscription_sharing_workplace_individual_usage_limit_exceeded"
                    | "quota_exhausted"
                    | "insufficient_credits"
                    | "rejected"
            )
        {
            return QuotaTone::Critical;
        }
    }
    if let Some(balance) = body.get("balance")
        && balance.get("kind").and_then(Value::as_str) == Some("reported")
        && balance
            .get("amount")
            .and_then(Value::as_f64)
            .is_some_and(|amount| amount <= 0.0)
        && !has_active_window_capacity(body, now_unix)
    {
        return QuotaTone::Critical;
    }

    let mut warn = false;
    for window in body
        .get("windows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if is_expired_passive_window(window, now_unix) {
            continue;
        }
        if let Some(pct) = window_remaining_pct(window) {
            if pct < 10.0 {
                return QuotaTone::Critical;
            }
            if pct < 25.0 {
                warn = true;
            }
        }
        match window_pace(window, now_unix) {
            Some(WindowPace::Critical) => return QuotaTone::Critical,
            Some(WindowPace::Fast) => warn = true,
            _ => {}
        }
    }

    if warn {
        QuotaTone::Warn
    } else {
        QuotaTone::Neutral
    }
}

/// Compact progress bar (`[██████░░░░]` or ASCII `[######----]` on dumb TTYs).
pub(super) fn progress_bar(remaining_pct: f64, width: usize, is_dumb: bool) -> String {
    let clamped = remaining_pct.clamp(0.0, 100.0);
    let filled = (((clamped / 100.0) * width as f64).round() as usize).min(width);
    let empty = width.saturating_sub(filled);
    if is_dumb {
        format!("[{}{}]", "#".repeat(filled), "-".repeat(empty))
    } else {
        format!("[{}{}]", "█".repeat(filled), "░".repeat(empty))
    }
}

fn short_duration_id(window_secs: u64) -> Option<String> {
    match window_secs {
        0 => None,
        18_000 => Some("5h".to_string()),
        86_400 => Some("1d".to_string()),
        604_800 => Some("7d".to_string()),
        2_592_000 => Some("30d".to_string()),
        secs if secs >= 86_400 && secs.is_multiple_of(86_400) => {
            Some(format!("{}d", secs / 86_400))
        }
        secs if secs >= 3_600 && secs.is_multiple_of(3_600) => Some(format!("{}h", secs / 3_600)),
        _ => None,
    }
}

/// Compact display id for Phase 1 active/passive window IDs (status bar & status panel).
fn short_window_id(window: &Value) -> String {
    let raw = window.get("id").and_then(Value::as_str).unwrap_or("?");
    let window_secs = window.get("window_secs").and_then(Value::as_u64);
    match raw {
        "rolling" => window_secs
            .and_then(short_duration_id)
            .unwrap_or_else(|| "rolling".to_string()),
        "codex_primary" => window_secs
            .and_then(short_duration_id)
            .unwrap_or_else(|| "primary".to_string()),
        "codex_secondary" => window_secs
            .and_then(short_duration_id)
            .unwrap_or_else(|| "secondary".to_string()),
        "anthropic_5h" => "5h".to_string(),
        "anthropic_7d" | "weekly" => "7d".to_string(),
        "monthly" => "30d".to_string(),
        "anthropic_requests" | "requests" => "req".to_string(),
        "anthropic_tokens" | "tokens" => "tok".to_string(),
        "anthropic_input_tokens" => "in-tok".to_string(),
        "anthropic_output_tokens" => "out-tok".to_string(),
        "free_model_daily_requests" => "free/day".to_string(),
        other => safe(other),
    }
}

/// Render compact upstream quota string (`quota $12.34`, `quota 5h 42%`, `quota unknown`).
#[cfg(test)]
pub(super) fn quota_summary(value: &Value) -> String {
    quota_summary_at(value, unix_now())
}

/// Render compact upstream quota string anchored at `now_unix`, filtering expired passive windows.
pub(super) fn quota_summary_at(value: &Value, now_unix: i64) -> String {
    let body = value.get("quota").unwrap_or(value);
    let mut parts = Vec::new();
    let suppress_zero_fallback_balance = body
        .get("meta")
        .and_then(|meta| meta.get("is_available"))
        .and_then(Value::as_bool)
        != Some(false)
        && has_active_window_capacity(body, now_unix);
    if let Some(balance) = body.get("balance")
        && balance.get("kind").and_then(Value::as_str) == Some("reported")
        && let Some(amount) = balance.get("amount").and_then(Value::as_f64)
    {
        if amount > 0.0 || !suppress_zero_fallback_balance {
            let currency = balance
                .get("currency")
                .and_then(Value::as_str)
                .unwrap_or("");
            parts.push(match safe(currency).trim() {
                "USD" => format!("${amount:.2}"),
                "CNY" => format!("¥{amount:.2}"),
                "" => format!("{amount:.2}"),
                currency => format!("{amount:.2} {currency}"),
            });
        }
    } else if let Some(entry) = body
        .get("balances")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|item| item.get("remaining").and_then(Value::as_f64).is_some())
        })
        && let Some(amount) = entry.get("remaining").and_then(Value::as_f64)
        && (amount > 0.0 || !suppress_zero_fallback_balance)
    {
        let currency = entry.get("currency").and_then(Value::as_str);
        let scope = entry.get("scope").and_then(Value::as_str);
        let formatted = format_currency_compact(amount, currency);
        if scope == Some("api_key") {
            parts.push(format!("key {formatted}"));
        } else {
            parts.push(formatted);
        }
    }

    for window in body
        .get("windows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if is_expired_passive_window(window, now_unix) {
            continue;
        }
        if let Some(remaining) = window_remaining_for_display(window) {
            let id = short_window_id(window);
            let amount = match window.get("unit").and_then(Value::as_str) {
                Some("percent") => format!("{remaining:.0}%"),
                Some("tokens") => format!("{remaining:.0}t"),
                Some("requests") => format!("{remaining:.0}r"),
                Some("currency") => format_currency_window_amount(remaining),
                _ => format!("{remaining:.0}"),
            };
            parts.push(format!("{id} {amount}"));
        }
    }

    if parts.is_empty()
        && let Some(spend) = body.get("reported_spend")
    {
        let currency = spend.get("currency").and_then(Value::as_str);
        if let Some(daily) = spend.get("daily").and_then(Value::as_f64) {
            parts.push(format!(
                "spend {}/d",
                format_currency_compact(daily, currency)
            ));
        } else if let Some(monthly) = spend.get("monthly").and_then(Value::as_f64) {
            parts.push(format!(
                "spend {}/mo",
                format_currency_compact(monthly, currency)
            ));
        } else if let Some(total) = spend.get("total").and_then(Value::as_f64) {
            parts.push(format!(
                "spend {}",
                format_currency_compact(total, currency)
            ));
        }
    }

    if parts.is_empty() {
        match body.get("availability").and_then(Value::as_str) {
            Some("unavailable") => "quota unavailable".into(),
            Some("none") => "quota none".into(),
            Some("reported") => "quota remaining unknown".into(),
            _ => UNKNOWN_QUOTA.into(),
        }
    } else {
        format!("quota {}", parts.join(" / "))
    }
}

/// Whether opening `/quota` should dispatch a background SWR refresh (`stale_secs = 120`).
pub(super) fn needs_swr_refresh(
    overview: &RoutingOverview,
    now_unix: i64,
    stale_secs: u64,
) -> bool {
    let ttl = i64::try_from(stale_secs).unwrap_or(i64::MAX);
    overview.accounts.iter().any(|account| {
        let body = account
            .quota
            .as_ref()
            .map(|raw| raw.get("quota").unwrap_or(raw));
        let has_active_custom_console = body
            .and_then(|b| b.get("meta"))
            .and_then(|m| m.get("console_url"))
            .and_then(Value::as_str)
            .is_some_and(|url| {
                matches!(
                    url,
                    "https://platform.moonshot.cn/console/account"
                        | "https://platform.moonshot.ai/console/account"
                        | "https://cloud.siliconflow.cn/expensebill"
                        | "https://cloud.siliconflow.com/expensebill"
                )
            });
        let has_active_source =
            body.and_then(|b| b.get("source")).and_then(Value::as_str) == Some("active_api");
        let is_active_or_best_effort = matches!(
            account.provider.as_str(),
            "openrouter" | "opencode_go" | "opencode_zen" | "deepseek" | "commandcode"
        ) || account.has_billing_key
            || has_active_custom_console
            || has_active_source;
        if !is_active_or_best_effort {
            return false;
        }
        let Some(body) = body else {
            return true;
        };
        if body
            .get("meta")
            .and_then(|meta| meta.get("detail_code"))
            .and_then(Value::as_str)
            == Some("public_free_tier")
        {
            return false;
        }
        let source = body.get("source").and_then(Value::as_str);
        if source == Some("passive_headers") {
            return true;
        }
        let reference_ts = if source == Some("active_api") {
            body.get("active_captured_at_unix")
                .and_then(Value::as_i64)
                .filter(|&ts| ts > 0)
                .or_else(|| {
                    body.get("captured_at_unix")
                        .and_then(Value::as_i64)
                        .filter(|&ts| ts > 0)
                })
        } else {
            body.get("captured_at_unix")
                .and_then(Value::as_i64)
                .filter(|&ts| ts > 0)
        };
        let Some(captured) = reference_ts else {
            return true;
        };
        let age = now_unix.saturating_sub(captured);
        if age < 0 || age >= ttl {
            return true;
        }
        source.is_none() && body.get("availability").and_then(Value::as_str) != Some("reported")
    })
}
