//! Rich multi-line quota breakdown for `/quota` Account Detail and `Ctrl+T` Status Panel.

use serde_json::Value;

use super::{
    format_currency_compact, format_currency_labeled, format_currency_window_amount,
    format_freshness, format_relative_reset, format_source_label, format_tokens_compact,
    is_expired_passive_window, progress_bar, quota_summary_at, short_window_id, window_pace,
    window_remaining, window_remaining_pct,
};
use crate::file_backed::model::safe;
use crate::file_backed::routing::{
    RoutingAccount, RoutingSnapshot, UNKNOWN_QUOTA, cooldown_summary,
};

/// Compact quota summary for `/quota` Accounts list rows.
pub(in crate::file_backed) fn account_list_quota_label(
    account: &RoutingAccount,
    now_unix: i64,
) -> String {
    let Some(raw) = account.quota.as_ref() else {
        return UNKNOWN_QUOTA.to_string();
    };
    let body = raw.get("quota").unwrap_or(raw);
    let base = quota_summary_at(body, now_unix);
    let mut parts = Vec::new();
    if let Some(plan) = body
        .get("meta")
        .and_then(|m| m.get("plan"))
        .and_then(Value::as_str)
        .map(safe)
        .filter(|s| !s.is_empty())
    {
        parts.push(plan);
    }
    parts.push(base.clone());
    if let Some(reset) = body
        .get("windows")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .filter(|w| !is_expired_passive_window(w, now_unix))
                .find_map(|w| w.get("resets_at_unix").and_then(Value::as_i64))
        })
    {
        parts.push(format!("resets {}", format_relative_reset(reset, now_unix)));
    }
    if base == UNKNOWN_QUOTA
        && let Some(local) = format_local_usage_compact(body)
    {
        parts.push(local);
    }
    if let Some(cd) = account.cooldown.as_ref() {
        let label = cooldown_summary(cd);
        if label != "cool none" {
            parts.push(label);
        }
    }
    parts.join(" · ")
}

/// Rich multi-line detail breakdown for `/quota` `Page::Account(id)`.
pub(in crate::file_backed) fn account_detail_lines(
    account: &RoutingAccount,
    now_unix: i64,
    is_dumb: bool,
) -> Vec<String> {
    let sep = if is_dumb { " | " } else { " · " };
    let mut lines = Vec::new();
    let body = account
        .quota
        .as_ref()
        .map(|raw| raw.get("quota").unwrap_or(raw));
    let plan = body
        .and_then(|b| b.get("meta"))
        .and_then(|m| m.get("plan"))
        .and_then(Value::as_str)
        .map(safe)
        .filter(|s| !s.is_empty());

    let provider_line = match plan {
        Some(plan) => format!("Provider  {}{sep}plan {plan}", safe(&account.provider)),
        None => format!("Provider  {}", safe(&account.provider)),
    };
    lines.push(provider_line);
    lines.push(format!(
        "Model     {}",
        safe(account.model.as_deref().unwrap_or("unknown"))
    ));

    let Some(body) = body else {
        lines.push(UNKNOWN_QUOTA.to_string());
        lines.push(account.cooldown.as_ref().map_or_else(
            || "Cooldown  unknown".into(),
            |c| format_cooldown_detail(c, now_unix),
        ));
        return lines;
    };

    let source = format_source_label(body.get("source").and_then(Value::as_str));
    let freshness = format_freshness(
        body.get("captured_at_unix").and_then(Value::as_i64),
        now_unix,
    );
    lines.push(format!(
        "Quota     {}{sep}source {source}{sep}updated {freshness}",
        quota_summary_at(body, now_unix)
    ));

    // Balances (multi-currency & scope)
    let breakdowns = body
        .get("balances")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if !breakdowns.is_empty() {
        for entry in breakdowns {
            if let Some(line) = format_balance_breakdown_row(entry, now_unix, sep) {
                lines.push(line);
            }
        }
    } else if let Some(balance) = body.get("balance") {
        let kind = balance
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        match kind {
            "reported" => {
                if let Some(amount) = balance.get("amount").and_then(Value::as_f64) {
                    let currency = balance.get("currency").and_then(Value::as_str);
                    lines.push(format!(
                        "Balance   {}",
                        format_currency_labeled(amount, currency)
                    ));
                }
            }
            "none" => lines.push("Balance   none (subscription)".to_string()),
            _ => lines.push("Balance   unknown".to_string()),
        }
    }

    // Windows with progress bar + pace + relative reset countdown
    for window in body
        .get("windows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|window| !is_expired_passive_window(window, now_unix))
    {
        lines.push(format_window_detail_row(window, now_unix, is_dumb, sep));
    }

    // Upstream reported spend
    if let Some(spend_line) = format_reported_spend_row(body, sep) {
        lines.push(format!("Spend     {spend_line}"));
    }

    // Alan local usage (explicitly labeled local)
    if let Some(local_line) = format_local_usage_row(body, sep) {
        lines.push(format!("Local     {local_line} (Alan local)"));
    }

    // Honest status / detail_code / console URL
    if let Some(meta) = body.get("meta") {
        if meta.get("is_available").and_then(Value::as_bool) == Some(false) {
            lines.push("Status    billing/quota unavailable".to_string());
        }
        if let Some(code) = meta
            .get("detail_code")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            lines.push(format!("Note      {}", detail_code_message(code)));
        }
        if let Some(url) = meta
            .get("console_url")
            .and_then(Value::as_str)
            .filter(|u| u.starts_with("https://"))
        {
            lines.push(format!("Console   {}", safe(url)));
        }
    }

    if account.has_billing_key {
        lines.push("Billing   read-only admin key configured".to_string());
    }

    lines.push(account.cooldown.as_ref().map_or_else(
        || "Cooldown  unknown".into(),
        |c| format_cooldown_detail(c, now_unix),
    ));

    lines
}

/// Extra structured `(label, value)` rows for the `Ctrl+T` Status Panel under Connection & Model.
pub(in crate::file_backed) fn status_panel_quota_rows(
    routing: &RoutingSnapshot,
    now_unix: i64,
    is_dumb: bool,
) -> Vec<(String, String)> {
    let sep = if is_dumb { " | " } else { " · " };
    let mut out = Vec::new();
    if let Some(pool) = routing.pool.as_deref()
        && let Some(cand) = routing.active_quota_account.as_deref()
        && Some(cand) != routing.account.as_deref()
    {
        out.push((
            "pool acct".to_string(),
            format!("{} (active candidate for {})", safe(cand), safe(pool)),
        ));
    }
    let Some(raw) = routing.quota_raw.as_ref() else {
        return out;
    };
    let body = raw.get("quota").unwrap_or(raw);

    let mut meta_parts = Vec::new();
    if let Some(plan) = body
        .get("meta")
        .and_then(|m| m.get("plan"))
        .and_then(Value::as_str)
        .map(safe)
        .filter(|s| !s.is_empty())
    {
        meta_parts.push(format!("plan {plan}"));
    }
    if let Some(src) = body.get("source").and_then(Value::as_str) {
        meta_parts.push(format_source_label(Some(src)).to_string());
    }
    if let Some(captured) = body
        .get("captured_at_unix")
        .and_then(Value::as_i64)
        .filter(|&ts| ts > 0)
    {
        meta_parts.push(format!(
            "updated {}",
            format_freshness(Some(captured), now_unix)
        ));
    }
    if !meta_parts.is_empty() {
        out.push(("quota meta".to_string(), meta_parts.join(sep)));
    }

    if let Some(breakdowns) = body.get("balances").and_then(Value::as_array)
        && !breakdowns.is_empty()
    {
        let items: Vec<String> = breakdowns
            .iter()
            .filter_map(|entry| {
                let scope = entry
                    .get("scope")
                    .and_then(Value::as_str)
                    .unwrap_or("account");
                let currency = entry.get("currency").and_then(Value::as_str);
                let remaining = entry.get("remaining").and_then(Value::as_f64)?;
                let mut text = format!("{scope} {}", format_currency_labeled(remaining, currency));
                if let Some(limit) = entry.get("limit").and_then(Value::as_f64) {
                    text.push_str(&format!("/{}", format_currency_compact(limit, currency)));
                }
                Some(text)
            })
            .collect();
        if !items.is_empty() {
            out.push(("balances".to_string(), items.join(sep)));
        }
    }

    if let Some(windows) = body.get("windows").and_then(Value::as_array)
        && !windows.is_empty()
    {
        let items: Vec<String> = windows
            .iter()
            .filter(|window| !is_expired_passive_window(window, now_unix))
            .filter_map(|window| {
                let id = short_window_id(window);
                let rem = window_remaining(window)?;
                let amt = match window.get("unit").and_then(Value::as_str) {
                    Some("percent") => format!("{rem:.0}%"),
                    Some("tokens") => format!("{} tok", format_tokens_compact(rem.max(0.0) as u64)),
                    Some("requests") => format!("{rem:.0} req"),
                    Some("currency") => format!("${}", format_currency_window_amount(rem)),
                    _ => format!("{rem:.0}"),
                };
                let mut item = format!("{id} {amt}");
                if let Some(reset) = window.get("resets_at_unix").and_then(Value::as_i64) {
                    item.push_str(&format!(
                        " (resets {})",
                        format_relative_reset(reset, now_unix)
                    ));
                }
                Some(item)
            })
            .collect();
        if !items.is_empty() {
            out.push(("windows".to_string(), items.join(sep)));
        }
    }

    if let Some(spend_line) = format_reported_spend_row(body, sep) {
        out.push(("spend".to_string(), spend_line));
    }

    if let Some(local_line) = format_local_usage_row(body, sep) {
        out.push(("local usage".to_string(), local_line));
    }

    if let Some(meta) = body.get("meta") {
        if let Some(code) = meta
            .get("detail_code")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            && body.get("availability").and_then(Value::as_str) != Some("reported")
        {
            out.push(("quota note".to_string(), detail_code_message(code)));
        }
        if let Some(url) = meta
            .get("console_url")
            .and_then(Value::as_str)
            .filter(|u| u.starts_with("https://"))
        {
            out.push(("console".to_string(), safe(url)));
        }
    }

    out
}

fn format_balance_breakdown_row(entry: &Value, now_unix: i64, sep: &str) -> Option<String> {
    let scope = safe(
        entry
            .get("scope")
            .and_then(Value::as_str)
            .unwrap_or("account"),
    );
    let currency = entry.get("currency").and_then(Value::as_str);
    let mut parts = Vec::new();
    if let Some(remaining) = entry.get("remaining").and_then(Value::as_f64) {
        parts.push(format_currency_labeled(remaining, currency));
    }
    if let Some(limit) = entry.get("limit").and_then(Value::as_f64) {
        parts.push(format!(
            "limit {}",
            format_currency_compact(limit, currency)
        ));
    }
    if let Some(used) = entry.get("used").and_then(Value::as_f64) {
        parts.push(format!("used {}", format_currency_compact(used, currency)));
    }
    if let Some(granted) = entry.get("granted").and_then(Value::as_f64) {
        parts.push(format!(
            "granted {}",
            format_currency_compact(granted, currency)
        ));
    }
    if let Some(topped_up) = entry.get("topped_up").and_then(Value::as_f64) {
        parts.push(format!(
            "topped up {}",
            format_currency_compact(topped_up, currency)
        ));
    }
    if let Some(period) = entry
        .get("reset_period")
        .and_then(Value::as_str)
        .map(safe)
        .filter(|s| !s.is_empty())
    {
        parts.push(format!("resets {period}"));
    } else if let Some(resets) = entry.get("resets_at_unix").and_then(Value::as_i64) {
        parts.push(format!(
            "resets {}",
            format_relative_reset(resets, now_unix)
        ));
    }
    if parts.is_empty() {
        return None;
    }
    Some(format!("Balance ({scope})  {}", parts.join(sep)))
}

fn format_window_detail_row(window: &Value, now_unix: i64, is_dumb: bool, sep: &str) -> String {
    let id = safe(window.get("id").and_then(Value::as_str).unwrap_or("?"));
    let label = window
        .get("label")
        .and_then(Value::as_str)
        .map(safe)
        .filter(|s| !s.is_empty() && *s != id);
    let unit = window
        .get("unit")
        .and_then(Value::as_str)
        .unwrap_or("unspecified");

    let mut parts = Vec::new();
    if let Some(pct) = window_remaining_pct(window) {
        parts.push(format!("{} {pct:.0}% left", progress_bar(pct, 10, is_dumb)));
        if unit != "percent"
            && let (Some(rem), Some(limit)) = (
                window_remaining(window),
                window.get("limit").and_then(Value::as_f64),
            )
        {
            if unit == "currency" {
                parts.push(format!(
                    "{}/{} {unit}",
                    format_currency_window_amount(rem),
                    format_currency_window_amount(limit),
                ));
            } else {
                parts.push(format!("{rem:.0}/{limit:.0} {unit}"));
            }
        }
    } else if let Some(rem) = window_remaining(window) {
        let amt = match unit {
            "currency" => format!("${} left", format_currency_window_amount(rem)),
            "tokens" => format!("{} tok left", format_tokens_compact(rem.max(0.0) as u64)),
            "requests" => format!("{rem:.0} req left"),
            _ => format!("{rem:.0} {unit} left"),
        };
        parts.push(amt);
    } else {
        parts.push(format!("remaining unknown ({unit})"));
    }

    if let Some(pace) = window_pace(window, now_unix) {
        parts.push(format!("pace {}", pace.label()));
    }
    if let Some(resets) = window.get("resets_at_unix").and_then(Value::as_i64) {
        parts.push(format!(
            "resets {}",
            format_relative_reset(resets, now_unix)
        ));
    }
    if let Some(src) = window.get("source").and_then(Value::as_str) {
        parts.push(format!("[{}]", format_source_label(Some(src))));
    }

    let title = match label {
        Some(label) => format!("{id} ({label})"),
        None => id,
    };
    format!("Window    {title}  {}", parts.join(sep))
}

fn format_reported_spend_row(body: &Value, sep: &str) -> Option<String> {
    let spend = body.get("reported_spend")?;
    let currency = spend.get("currency").and_then(Value::as_str);
    let mut parts = Vec::new();
    for (field, label) in [
        ("daily", "today"),
        ("weekly", "7d"),
        ("monthly", "30d"),
        ("total", "total"),
    ] {
        if let Some(amount) = spend.get(field).and_then(Value::as_f64) {
            parts.push(format!(
                "{label} {}",
                format_currency_compact(amount, currency)
            ));
        }
    }
    (!parts.is_empty()).then(|| parts.join(sep))
}

fn format_local_bucket(bucket: &Value) -> Option<String> {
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

fn format_local_usage_compact(body: &Value) -> Option<String> {
    let local = body.get("local_usage")?;
    if let Some(today) = local.get("today").and_then(format_local_bucket) {
        return Some(format!("local {today} today"));
    }
    if let Some(week) = local.get("last_7d").and_then(format_local_bucket) {
        return Some(format!("local {week} 7d"));
    }
    local
        .get("last_30d")
        .and_then(format_local_bucket)
        .map(|month| format!("local {month} 30d"))
}

fn format_local_usage_row(body: &Value, sep: &str) -> Option<String> {
    let local = body.get("local_usage")?;
    let today = local.get("today").and_then(format_local_bucket);
    let week = local.get("last_7d").and_then(format_local_bucket);
    let month = local.get("last_30d").and_then(format_local_bucket);
    if today.is_none() && week.is_none() && month.is_none() {
        return None;
    }
    let parts = [
        format!("today {}", today.as_deref().unwrap_or("0 req")),
        format!("7d {}", week.as_deref().unwrap_or("0 req")),
        format!("30d {}", month.as_deref().unwrap_or("0 req")),
    ];
    Some(parts.join(sep))
}

fn format_cooldown_detail(cooldown: &Value, now_unix: i64) -> String {
    let summary = cooldown_summary(cooldown);
    let body = cooldown.get("cooldown").unwrap_or(cooldown);
    if body.get("active").and_then(Value::as_bool) != Some(true) {
        return format!("Cooldown  {summary}");
    }
    let mut extras = Vec::new();
    if let Some(kind) = body
        .get("kind")
        .and_then(Value::as_str)
        .map(safe)
        .filter(|s| !s.is_empty())
    {
        extras.push(kind);
    }
    if let Some(until) = body.get("until_unix").and_then(Value::as_i64) {
        extras.push(format!("resets {}", format_relative_reset(until, now_unix)));
    }
    if let Some(reason) = body
        .get("reason")
        .and_then(Value::as_str)
        .map(safe)
        .filter(|s| !s.is_empty())
    {
        extras.push(reason);
    }
    if extras.is_empty() {
        format!("Cooldown  {summary}")
    } else {
        format!("Cooldown  {summary} ({})", extras.join(", "))
    }
}

fn detail_code_message(code: &str) -> String {
    match code {
        "key_scope_only" => "API key scope only (account credits returned 403)".into(),
        "passive_headers_only" => "No balance API; live limits appear from response headers".into(),
        "no_provider_api" => "Provider does not expose a quota or balance API".into(),
        "public_free_tier" => "Free public tier (no balance cap tracked)".into(),
        "subscription_sharing_usage_limit_exceeded"
        | "subscription_sharing_workplace_individual_usage_limit_exceeded" => {
            "ChatGPT subscription usage limit reached".into()
        }
        other => safe(other),
    }
}
