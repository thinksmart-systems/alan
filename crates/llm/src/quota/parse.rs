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
    let remaining = number_at(
        data,
        &[
            "remaining",
            "remaining_credits",
            "remaining_balance",
            "balance",
        ],
    )
    .or_else(|| Some(total? - used?))?;
    Some(BalanceInfo::reported(remaining, "USD"))
}

/// Parse DeepSeek `GET /user/balance` into a reported balance.
pub fn parse_deepseek_balance(value: &Value) -> Option<BalanceInfo> {
    let infos = value.get("balance_infos").and_then(Value::as_array)?;
    let first = infos.first()?;
    let amount = number_at(first, &["total_balance", "totalBalance", "balance"])?;
    Some(BalanceInfo::Reported {
        amount,
        currency: string_at(first, &["currency"]),
    })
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
    let data = value.get("data").unwrap_or(value);
    let usage = data.get("usage").unwrap_or(data);
    let windows = usage
        .get("windowLimits")
        .map(parse_commandcode_windows)
        .filter(|windows| !windows.is_empty())
        .or_else(|| parse_windows(value))
        .unwrap_or_default();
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
        balance = BalanceInfo::Reported {
            amount,
            currency: string_at(usage, &["currency"]),
        };
    } else if let Some(credits) = usage.get("credits") {
        let amount = ["monthlyCredits", "purchasedCredits", "freeCredits"]
            .into_iter()
            .filter_map(|key| number_at(credits, &[key]))
            .reduce(|total, amount| total + amount)
            .filter(|amount| amount.is_finite());
        if let Some(amount) = amount {
            balance = BalanceInfo::reported(amount, "USD");
        } else if let Some(amount) = number_at(credits, &["remaining", "left"]) {
            balance = BalanceInfo::Reported {
                amount,
                currency: string_at(credits, &["currency"]),
            };
        }
    }

    CommandCodeUsage { windows, balance }
}

fn parse_commandcode_windows(limits: &Value) -> Vec<QuotaWindow> {
    [("fiveHour", "5h"), ("weekly", "7d")]
        .into_iter()
        .filter_map(|(key, id)| {
            let entry = limits.get(key)?;
            let mut window = QuotaWindow::new(id);
            window.used = number_at(entry, &["used"]);
            window.limit = number_at(entry, &["cap"]);
            window.resets_at_unix = number_at(entry, &["resetAt"]).and_then(|time| {
                let seconds = if time >= 100_000_000_000.0 {
                    (time / 1_000.0).floor()
                } else {
                    time
                };
                as_unix_seconds(seconds)
            });
            window.has_metric().then_some(window)
        })
        .collect()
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
