//! Pure parsers for vendor quota/usage documents.
//!
//! Parsers are tolerant about field spelling and strict about honesty: a
//! metric that is absent stays `None`; an unrecognized document yields `None`
//! (never an invented zero).

use serde_json::Value;

use super::model::{BalanceInfo, QuotaUnit, QuotaWindow};

const WINDOW_ARRAY_KEYS: [&str; 5] = ["windows", "usage", "data", "quotas", "limits"];
const ID_KEYS: [&str; 6] = ["id", "name", "window", "label", "period", "window_id"];
const LIMIT_KEYS: [&str; 6] = [
    "limit",
    "total",
    "quota",
    "max",
    "limit_amount",
    "total_amount",
];
const USED_KEYS: [&str; 5] = ["used", "usage", "consumed", "used_amount", "current"];
const REMAINING_KEYS: [&str; 4] = ["remaining", "left", "remaining_amount", "available"];
const RESET_KEYS: [&str; 5] = [
    "resets_at_unix",
    "reset_at_unix",
    "resets_at",
    "reset_at",
    "reset",
];
const UNIT_KEYS: [&str; 3] = ["unit", "kind", "type"];

/// Parse OpenCode Go `GET /zen/go/v1/usage` into reported windows.
pub fn parse_opencode_go_usage(value: &Value) -> Option<Vec<QuotaWindow>> {
    parse_windows(value)
}

/// Parse OpenRouter `GET /api/v1/credits` into a remaining balance.
pub fn parse_openrouter_credits(value: &Value) -> Option<BalanceInfo> {
    let data = value.get("data").unwrap_or(value);
    let total = number_at(data, &["total_credits", "totalCredits", "credits"]);
    let used = number_at(data, &["total_usage", "totalUsage", "usage"]);
    match (total, used) {
        (Some(total), Some(used)) => Some(BalanceInfo::reported(total - used, "USD")),
        (Some(total), None) => Some(BalanceInfo::reported(total, "USD")),
        _ => None,
    }
}

/// Parse DeepSeek `GET /user/balance` into a reported balance.
pub fn parse_deepseek_balance(value: &Value) -> Option<BalanceInfo> {
    let infos = value.get("balance_infos").and_then(Value::as_array)?;
    let first = infos.first()?;
    let amount = number_at(first, &["total_balance", "totalBalance", "balance"])?;
    // DeepSeek reports `currency`; CNY is its documented primary currency.
    let currency = string_at(first, &["currency"]).unwrap_or_else(|| "CNY".to_string());
    Some(BalanceInfo::reported(amount, currency))
}

/// Best-effort Command Code usage/credits parse.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CommandCodeUsage {
    /// Windows that could be recognized, if any.
    pub windows: Vec<QuotaWindow>,
    /// Credit balance, or an honest absence marker.
    pub balance: BalanceInfo,
}

/// Parse a best-effort commandcode usage/credits document.
///
/// Unknown shapes degrade to empty windows and `BalanceInfo::Unknown` so
/// routing falls back to passive HTTP status/cooldown tracking.
pub fn parse_commandcode_usage(value: &Value) -> CommandCodeUsage {
    let windows = parse_windows(value).unwrap_or_default();
    let data = value.get("data").unwrap_or(value);
    let usage = data.get("usage").unwrap_or(data);
    let mut balance = BalanceInfo::Unknown;

    let amount_keys = [
        "credits",
        "credit_balance",
        "creditBalance",
        "balance",
        "remaining_credits",
        "remainingCredits",
    ];
    if let Some(amount) = number_at(usage, &amount_keys) {
        let currency = string_at(usage, &["currency"]).unwrap_or_else(|| "USD".to_string());
        balance = BalanceInfo::reported(amount, currency);
    } else if let Some(credits) = usage.get("credits").and_then(Value::as_object)
        && let Some(remaining) = number_at(&Value::Object(credits.clone()), &["remaining", "left"])
    {
        let currency = string_at(&Value::Object(credits.clone()), &["currency"])
            .unwrap_or_else(|| "USD".to_string());
        balance = BalanceInfo::reported(remaining, currency);
    }

    CommandCodeUsage { windows, balance }
}

fn parse_windows(value: &Value) -> Option<Vec<QuotaWindow>> {
    let items = window_array(value)?;
    let windows: Vec<QuotaWindow> = items.iter().filter_map(parse_window).collect();
    (!windows.is_empty()).then_some(windows)
}

fn window_array(value: &Value) -> Option<&Vec<Value>> {
    if let Some(array) = value.as_array() {
        return Some(array);
    }
    for key in WINDOW_ARRAY_KEYS {
        let Some(candidate) = value.get(key) else {
            continue;
        };
        if let Some(array) = candidate.as_array() {
            return Some(array);
        }
        if let Some(array) = candidate
            .get("windows")
            .or_else(|| candidate.get("usage"))
            .and_then(Value::as_array)
        {
            return Some(array);
        }
    }
    None
}

fn parse_window(entry: &Value) -> Option<QuotaWindow> {
    let id = string_at(entry, &ID_KEYS)?;
    let mut window = QuotaWindow::new(id);
    window.unit = unit_at(entry);
    window.limit = number_at(entry, &LIMIT_KEYS);
    window.used = number_at(entry, &USED_KEYS);
    window.remaining = number_at(entry, &REMAINING_KEYS);
    window.resets_at_unix = number_at(entry, &RESET_KEYS).and_then(as_unix_seconds);
    window.has_metric().then_some(window)
}

fn unit_at(entry: &Value) -> QuotaUnit {
    if let Some(unit) = string_at(entry, &UNIT_KEYS) {
        let parsed = QuotaUnit::from_name(&unit);
        if parsed != QuotaUnit::Unspecified {
            return parsed;
        }
    }
    let Some(object) = entry.as_object() else {
        return QuotaUnit::Unspecified;
    };
    let keys = object.keys().map(String::as_str);
    for key in keys {
        let lower = key.to_ascii_lowercase();
        if lower.contains("token") {
            return QuotaUnit::Tokens;
        }
        if lower.contains("request") {
            return QuotaUnit::Requests;
        }
        if lower.contains("credit") || lower.contains("usd") {
            return QuotaUnit::Currency;
        }
    }
    QuotaUnit::Unspecified
}

fn as_unix_seconds(value: f64) -> Option<i64> {
    if value.is_finite() && value > 0.0 {
        Some(value.round() as i64)
    } else {
        None
    }
}

fn number_at(value: &Value, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|key| {
        let candidate = value.get(*key)?;
        match candidate {
            Value::Number(number) => number.as_f64(),
            Value::String(text) => text.trim().parse::<f64>().ok(),
            _ => None,
        }
        .filter(|number| number.is_finite())
    })
}

fn string_at(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        value
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(ToString::to_string)
    })
}
