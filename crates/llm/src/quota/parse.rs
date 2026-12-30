//! Pure parsers for vendor quota/usage/billing/cost documents.
//!
//! Parsers are tolerant about field spelling and strict about honesty: a
//! metric that is absent stays `None`; an unrecognized document yields `None`
//! (never an invented zero).

use serde_json::Value;

use super::model::{
    BalanceBreakdown, BalanceInfo, BalanceScope, QuotaSource, QuotaUnit, QuotaWindow, ReportedSpend,
};
use super::time::parse_timestamp_value;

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
const RESET_KEYS: [&str; 8] = [
    "resets_at_unix",
    "reset_at_unix",
    "resetsAt",
    "resetAt",
    "resets_at",
    "reset_at",
    "reset",
    "resets",
];
const UNIT_KEYS: [&str; 3] = ["unit", "kind", "type"];

/// Divisor converting OpenCode Console micro-cents (`10^-8` USD) into USD.
const OPENCODE_MICRO_CENTS_PER_USD: f64 = 100_000_000.0;
const SECS_PER_5H: u64 = 18_000;
const SECS_PER_DAY: u64 = 86_400;
const SECS_PER_WEEK: u64 = 604_800;
const SECS_PER_MONTH: u64 = 2_592_000;

/// Parse OpenCode Go `GET /zen/go/v1/usage` into reported windows.
///
/// Supports both the live nested object shape
/// (`{ "usage": { "rolling": { "percent", "resetsAt" }, "weekly": ..., "monthly": ... } }`)
/// and the legacy array-based window shape for backward compatibility.
pub fn parse_opencode_go_usage(value: &Value) -> Option<Vec<QuotaWindow>> {
    if let Some(windows) = parse_opencode_go_nested(value) {
        return Some(windows);
    }
    let mut windows = parse_windows(value)?;
    for window in &mut windows {
        window.source = Some(QuotaSource::ActiveApi);
    }
    Some(windows)
}

fn parse_opencode_go_nested(value: &Value) -> Option<Vec<QuotaWindow>> {
    let candidates = [
        value.get("data").and_then(|data| data.get("usage")),
        value.get("usage"),
        value.get("data"),
        Some(value),
    ];

    for container in candidates.into_iter().flatten() {
        let Some(object) = container.as_object() else {
            continue;
        };
        let specs = [
            ("rolling", "Rolling 5h", SECS_PER_5H),
            ("weekly", "Weekly", SECS_PER_WEEK),
            ("monthly", "Monthly", SECS_PER_MONTH),
        ];
        let mut windows = Vec::new();
        for (key, label, window_secs) in specs {
            let Some(entry) = object.get(key) else {
                continue;
            };
            if !entry.is_object() {
                continue;
            }
            let Some(percent) = number_at(entry, &["percent", "used_percent", "usedPercent"])
            else {
                continue;
            };
            let mut window = QuotaWindow::new(key);
            window.label = Some(label.to_string());
            window.unit = QuotaUnit::Percent;
            window.limit = Some(100.0);
            window.used = Some(percent);
            window.remaining = Some((100.0 - percent).clamp(0.0, 100.0));
            window.window_secs = Some(window_secs);
            window.resets_at_unix = timestamp_at(entry, &RESET_KEYS);
            window.source = Some(QuotaSource::ActiveApi);
            windows.push(window);
        }
        if !windows.is_empty() {
            return Some(windows);
        }
    }
    None
}

/// Parsed OpenCode Console `/console/api/billing/status` payload.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenCodeBillingStatus {
    /// Primary USD balance, or `BalanceInfo::Unknown` if only a limit was present.
    pub balance: BalanceInfo,
    /// Account-scoped USD balance breakdown.
    pub breakdown: BalanceBreakdown,
    /// Optional non-secret plan name reported by the console.
    pub plan: Option<String>,
}

/// Parse OpenCode Console `GET /console/api/billing/status` micro-cent fields into USD.
pub fn parse_opencode_console_billing(value: &Value) -> Option<OpenCodeBillingStatus> {
    let data = value.get("data").unwrap_or(value);
    let billing = data.get("billing").unwrap_or(data);
    if !billing.is_object() {
        return None;
    }

    let balance_usd = number_at(billing, &["balanceMicroCents", "balance_micro_cents"])
        .map(|micro| micro / OPENCODE_MICRO_CENTS_PER_USD);
    let available_usd = number_at(billing, &["availableMicroCents", "available_micro_cents"])
        .map(|micro| micro / OPENCODE_MICRO_CENTS_PER_USD);
    let credit_limit_usd = number_at(
        billing,
        &["creditLimitMicroCents", "credit_limit_micro_cents"],
    )
    .map(|micro| micro / OPENCODE_MICRO_CENTS_PER_USD);
    let used_usd = number_at(
        billing,
        &[
            "usedMicroCents",
            "used_micro_cents",
            "spendMicroCents",
            "spend_micro_cents",
        ],
    )
    .map(|micro| micro / OPENCODE_MICRO_CENTS_PER_USD);

    if balance_usd.is_none() && available_usd.is_none() && credit_limit_usd.is_none() {
        return None;
    }

    let remaining = available_usd
        .or(balance_usd)
        .or(match (credit_limit_usd, used_usd) {
            (Some(limit), Some(used)) => Some(limit - used),
            _ => None,
        });
    let balance = match remaining {
        Some(amount) => BalanceInfo::reported(amount, "USD"),
        None => BalanceInfo::Unknown,
    };

    let mut breakdown = BalanceBreakdown::new(BalanceScope::Account, "USD");
    breakdown.remaining = remaining;
    breakdown.limit = credit_limit_usd;
    breakdown.used = used_usd;

    let plan = string_at(billing, &["plan", "tier"]).or_else(|| string_at(data, &["plan", "tier"]));

    Some(OpenCodeBillingStatus {
        balance,
        breakdown,
        plan,
    })
}

/// Parse OpenRouter `GET /api/v1/credits` into a remaining balance.
pub fn parse_openrouter_credits(value: &Value) -> Option<BalanceInfo> {
    parse_openrouter_credits_detail(value).map(|(balance, _)| balance)
}

/// Parse OpenRouter `GET /api/v1/credits` into both [`BalanceInfo`] and an
/// account-scoped USD [`BalanceBreakdown`].
pub fn parse_openrouter_credits_detail(value: &Value) -> Option<(BalanceInfo, BalanceBreakdown)> {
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

    let mut breakdown = BalanceBreakdown::new(BalanceScope::Account, "USD");
    breakdown.remaining = Some(remaining);
    breakdown.limit = total;
    breakdown.used = used;

    Some((BalanceInfo::reported(remaining, "USD"), breakdown))
}

/// Parsed OpenRouter `GET /api/v1/key` payload.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OpenRouterKeyInfo {
    /// API-key-scoped credit limit breakdown, when a key limit or remaining cap is set.
    pub key_balance: Option<BalanceBreakdown>,
    /// Key-reported USD spend totals (`daily`, `weekly`, `monthly`, `total`).
    pub reported_spend: Option<ReportedSpend>,
    /// Key-scoped quota windows (for example `free_model_daily_requests`).
    pub windows: Vec<QuotaWindow>,
    /// Plan tier derived from `is_free_tier` (`"free"` vs `"paid"`).
    pub plan: Option<String>,
}

/// Parse OpenRouter `GET /api/v1/key` into key balance, spend, plan, and free-model window.
pub fn parse_openrouter_key(value: &Value) -> Option<OpenRouterKeyInfo> {
    let data = value.get("data").unwrap_or(value);
    if !data.is_object() {
        return None;
    }

    let limit = number_at(data, &["limit"]);
    let limit_remaining = number_at(data, &["limit_remaining"]);
    let limit_reset = string_at(data, &["limit_reset"]);
    let usage = number_at(data, &["usage"]);
    let usage_daily = number_at(data, &["usage_daily"]);
    let usage_weekly = number_at(data, &["usage_weekly"]);
    let usage_monthly = number_at(data, &["usage_monthly"]);
    let plan = data
        .get("is_free_tier")
        .and_then(Value::as_bool)
        .map(|is_free| if is_free { "free" } else { "paid" }.to_string());

    let key_balance = if limit.is_some() || limit_remaining.is_some() {
        let remaining = limit_remaining.or_else(|| {
            if limit_reset.is_none() {
                Some(limit? - usage?)
            } else {
                None
            }
        });
        let mut breakdown = BalanceBreakdown::new(BalanceScope::ApiKey, "USD");
        breakdown.remaining = remaining;
        breakdown.limit = limit;
        breakdown.used = usage;
        breakdown.reset_period = limit_reset;
        Some(breakdown)
    } else {
        None
    };

    let reported_spend = if usage_daily.is_some()
        || usage_weekly.is_some()
        || usage_monthly.is_some()
        || usage.is_some()
    {
        Some(ReportedSpend {
            currency: "USD".to_string(),
            daily: usage_daily,
            weekly: usage_weekly,
            monthly: usage_monthly,
            total: usage,
        })
    } else {
        None
    };

    let mut windows = Vec::new();
    if let Some(free_requests) = data.get("free_model_daily_requests") {
        let mut window = QuotaWindow::new("free_model_daily_requests");
        window.label = Some("Free models daily".to_string());
        window.unit = QuotaUnit::Requests;
        window.window_secs = Some(SECS_PER_DAY);
        window.source = Some(QuotaSource::ActiveApi);
        if free_requests.is_object() {
            window.limit = number_at(free_requests, &LIMIT_KEYS);
            window.used = number_at(free_requests, &USED_KEYS);
            window.remaining = number_at(free_requests, &REMAINING_KEYS);
            window.resets_at_unix = timestamp_at(free_requests, &RESET_KEYS);
        } else if let Some(count) = value_as_finite_f64(free_requests) {
            window.limit = Some(count);
            window.remaining = number_at(data, &["free_model_daily_requests_remaining"]);
            window.used = number_at(data, &["free_model_daily_requests_used"]);
        }
        if window.has_metric() {
            windows.push(window);
        }
    }

    if key_balance.is_none() && reported_spend.is_none() && windows.is_empty() && plan.is_none() {
        return None;
    }

    Some(OpenRouterKeyInfo {
        key_balance,
        reported_spend,
        windows,
        plan,
    })
}

/// Parsed DeepSeek `GET /user/balance` document.
#[derive(Debug, Clone, PartialEq)]
pub struct DeepSeekBalanceDetail {
    /// Primary balance (first non-zero entry, falling back to first entry).
    pub balance: BalanceInfo,
    /// All per-currency balance entries from `balance_infos`.
    pub balances: Vec<BalanceBreakdown>,
    /// Upstream `is_available` flag, when present.
    pub is_available: Option<bool>,
}

/// Parse DeepSeek `GET /user/balance` into all per-currency breakdowns and primary balance.
pub fn parse_deepseek_balance_detail(value: &Value) -> Option<DeepSeekBalanceDetail> {
    let infos = value.get("balance_infos").and_then(Value::as_array)?;
    let mut balances = Vec::new();
    let mut entries: Vec<(f64, Option<String>)> = Vec::new();

    for entry in infos {
        let Some(total) = number_at(entry, &["total_balance", "totalBalance", "balance"]) else {
            continue;
        };
        let currency = string_at(entry, &["currency"]);
        let granted = number_at(entry, &["granted_balance", "grantedBalance"]);
        let topped_up = number_at(entry, &["topped_up_balance", "toppedUpBalance"]);

        let mut breakdown =
            BalanceBreakdown::new(BalanceScope::Account, currency.clone().unwrap_or_default());
        breakdown.remaining = Some(total);
        breakdown.granted = granted;
        breakdown.topped_up = topped_up;
        balances.push(breakdown);
        entries.push((total, currency));
    }

    let (primary_amount, primary_currency) = entries
        .iter()
        .find(|(amount, _)| *amount > 0.0)
        .or_else(|| entries.first())?
        .clone();

    let balance = BalanceInfo::Reported {
        amount: primary_amount,
        currency: primary_currency,
    };
    let is_available = value.get("is_available").and_then(Value::as_bool);

    Some(DeepSeekBalanceDetail {
        balance,
        balances,
        is_available,
    })
}

/// Parse DeepSeek `GET /user/balance` into a reported primary balance.
pub fn parse_deepseek_balance(value: &Value) -> Option<BalanceInfo> {
    parse_deepseek_balance_detail(value).map(|detail| detail.balance)
}

/// Best-effort Command Code usage/credits parse.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CommandCodeUsage {
    /// Windows that could be recognized, if any.
    pub windows: Vec<QuotaWindow>,
    /// Credit balance, or an honest absence marker.
    pub balance: BalanceInfo,
    /// Structured balance breakdown when credit components are reported.
    pub balances: Vec<BalanceBreakdown>,
    /// Upstream availability derived from `windowLimits.exceeded` (`!exceeded`).
    pub is_available: Option<bool>,
}

/// Parse a best-effort Command Code usage/credits document.
///
/// Unknown shapes degrade to empty windows and `BalanceInfo::Unknown` so
/// routing falls back to passive HTTP status/cooldown tracking.
pub fn parse_commandcode_usage(value: &Value) -> CommandCodeUsage {
    let data = value.get("data").unwrap_or(value);
    let usage = data.get("usage").unwrap_or(data);
    let window_limits = usage.get("windowLimits");
    let is_available = window_limits.and_then(|limits| {
        limits
            .get("exceeded")
            .and_then(Value::as_bool)
            .map(|exceeded| !exceeded)
    });
    let windows = window_limits
        .map(parse_commandcode_windows)
        .filter(|windows| !windows.is_empty())
        .or_else(|| {
            parse_windows(value).map(|mut windows| {
                for window in &mut windows {
                    window.source = Some(QuotaSource::ActiveApi);
                }
                windows
            })
        })
        .unwrap_or_default();

    let mut balance = BalanceInfo::Unknown;
    let mut balances = Vec::new();

    let amount_keys = [
        "credits",
        "credit_balance",
        "creditBalance",
        "balance",
        "remaining_credits",
        "remainingCredits",
    ];
    if let Some(amount) = number_at(usage, &amount_keys) {
        let currency = string_at(usage, &["currency"]);
        balance = BalanceInfo::Reported {
            amount,
            currency: currency.clone(),
        };
        let mut breakdown =
            BalanceBreakdown::new(BalanceScope::Account, currency.unwrap_or_default());
        breakdown.remaining = Some(amount);
        balances.push(breakdown);
    } else if let Some(credits) = usage.get("credits") {
        let monthly = number_at(credits, &["monthlyCredits"]);
        let purchased = number_at(credits, &["purchasedCredits"]);
        let free = number_at(credits, &["freeCredits"]);
        let total = [monthly, purchased, free]
            .into_iter()
            .flatten()
            .reduce(|acc, amount| acc + amount)
            .filter(|amount| amount.is_finite());
        if let Some(amount) = total {
            balance = BalanceInfo::reported(amount, "USD");
            let mut breakdown = BalanceBreakdown::new(BalanceScope::Account, "USD");
            breakdown.remaining = Some(amount);
            breakdown.granted = free;
            breakdown.topped_up = purchased;
            balances.push(breakdown);
        } else if let Some(amount) = number_at(credits, &["remaining", "left"]) {
            let currency = string_at(credits, &["currency"]);
            balance = BalanceInfo::Reported {
                amount,
                currency: currency.clone(),
            };
            let mut breakdown =
                BalanceBreakdown::new(BalanceScope::Account, currency.unwrap_or_default());
            breakdown.remaining = Some(amount);
            balances.push(breakdown);
        }
    }

    CommandCodeUsage {
        windows,
        balance,
        balances,
        is_available,
    }
}

fn parse_commandcode_windows(limits: &Value) -> Vec<QuotaWindow> {
    [
        ("fiveHour", "5h", "5h window", SECS_PER_5H),
        ("weekly", "7d", "Weekly window", SECS_PER_WEEK),
    ]
    .into_iter()
    .filter_map(|(key, id, label, window_secs)| {
        let entry = limits.get(key)?;
        let mut window = QuotaWindow::new(id);
        window.unit = QuotaUnit::Currency;
        window.label = Some(label.to_string());
        window.window_secs = Some(window_secs);
        window.source = Some(QuotaSource::ActiveApi);
        window.used = number_at(entry, &["used"]);
        window.limit = number_at(entry, &["cap", "limit"]);
        window.remaining = number_at(entry, &["remaining"]);
        window.resets_at_unix = timestamp_at(entry, &RESET_KEYS);
        window.has_metric().then_some(window)
    })
    .collect()
}

/// Parse Moonshot `GET /v1/users/me/balance` (`data.{available_balance,cash_balance,voucher_balance}`).
pub fn parse_moonshot_balance(value: &Value) -> Option<(BalanceInfo, BalanceBreakdown)> {
    parse_moonshot_balance_with_currency(value, "CNY")
}

/// Parse Moonshot balance using an explicit default currency when the payload omits `"currency"`.
pub fn parse_moonshot_balance_with_currency(
    value: &Value,
    default_currency: &str,
) -> Option<(BalanceInfo, BalanceBreakdown)> {
    let data = value.get("data").unwrap_or(value);
    if !data.is_object() {
        return None;
    }
    let available = number_at(data, &["available_balance", "availableBalance"]);
    let cash = number_at(data, &["cash_balance", "cashBalance"]);
    let voucher = number_at(data, &["voucher_balance", "voucherBalance"]);
    let remaining = available.or(match (cash, voucher) {
        (Some(c), Some(v)) => Some(c + v),
        (Some(c), None) => Some(c),
        (None, Some(v)) => Some(v),
        (None, None) => None,
    })?;
    let currency = string_at(data, &["currency"]).unwrap_or_else(|| default_currency.to_string());

    let mut breakdown = BalanceBreakdown::new(BalanceScope::Account, currency.clone());
    breakdown.remaining = Some(remaining);
    breakdown.granted = voucher;
    breakdown.topped_up = cash;

    Some((BalanceInfo::reported(remaining, currency), breakdown))
}

/// Parse SiliconFlow `GET /v1/user/info` (`data.{balance,chargeBalance,totalBalance}`).
pub fn parse_siliconflow_user_info(value: &Value) -> Option<(BalanceInfo, BalanceBreakdown)> {
    parse_siliconflow_user_info_with_currency(value, "CNY")
}

/// Parse SiliconFlow user info using an explicit default currency when the payload omits `"currency"`.
pub fn parse_siliconflow_user_info_with_currency(
    value: &Value,
    default_currency: &str,
) -> Option<(BalanceInfo, BalanceBreakdown)> {
    let data = value.get("data").unwrap_or(value);
    if !data.is_object() {
        return None;
    }
    let gift = number_at(data, &["balance"]);
    let charge = number_at(data, &["chargeBalance", "charge_balance"]);
    let total = number_at(data, &["totalBalance", "total_balance"]);
    let remaining = total.or(match (gift, charge) {
        (Some(g), Some(c)) => Some(g + c),
        (Some(g), None) => Some(g),
        (None, Some(c)) => Some(c),
        (None, None) => None,
    })?;
    let currency = string_at(data, &["currency"]).unwrap_or_else(|| default_currency.to_string());

    let mut breakdown = BalanceBreakdown::new(BalanceScope::Account, currency.clone());
    breakdown.remaining = Some(remaining);
    breakdown.granted = gift;
    breakdown.topped_up = charge;

    Some((BalanceInfo::reported(remaining, currency), breakdown))
}

/// Parse OpenAI `GET /v1/organization/costs` buckets into USD [`ReportedSpend`],
/// anchored to the latest bucket end time.
pub fn parse_openai_org_costs(value: &Value) -> Option<ReportedSpend> {
    parse_cost_buckets(value, None, CostBucketFlavor::OpenAiDollars)
}

/// Parse OpenAI `GET /v1/organization/costs` buckets anchored to an explicit `now_unix`.
pub fn parse_openai_org_costs_at(value: &Value, now_unix: i64) -> Option<ReportedSpend> {
    parse_cost_buckets(value, Some(now_unix), CostBucketFlavor::OpenAiDollars)
}

/// Parse Anthropic `GET /v1/organizations/cost_report` buckets (cents -> USD)
/// into [`ReportedSpend`], anchored to the latest bucket end time.
pub fn parse_anthropic_cost_report(value: &Value) -> Option<ReportedSpend> {
    parse_cost_buckets(value, None, CostBucketFlavor::AnthropicCents)
}

/// Parse Anthropic `GET /v1/organizations/cost_report` buckets anchored to an explicit `now_unix`.
pub fn parse_anthropic_cost_report_at(value: &Value, now_unix: i64) -> Option<ReportedSpend> {
    parse_cost_buckets(value, Some(now_unix), CostBucketFlavor::AnthropicCents)
}

#[derive(Clone, Copy)]
enum CostBucketFlavor {
    /// OpenAI `/v1/organization/costs`: `results[].amount.value` is already in USD dollars.
    OpenAiDollars,
    /// Anthropic `/v1/organizations/cost_report`: `results[].amount` is a decimal string in cents.
    AnthropicCents,
}

fn parse_cost_buckets(
    value: &Value,
    explicit_now: Option<i64>,
    flavor: CostBucketFlavor,
) -> Option<ReportedSpend> {
    let data = value.get("data").and_then(Value::as_array)?;
    let mut buckets: Vec<(i64, i64, f64)> = Vec::new();
    let mut currency: Option<String> = None;

    for bucket in data {
        let Some(start) = timestamp_at(bucket, &["start_time", "starting_at", "start_time_unix"])
        else {
            continue;
        };
        let end = timestamp_at(bucket, &["end_time", "ending_at", "end_time_unix"])
            .unwrap_or_else(|| start.saturating_add(SECS_PER_DAY as i64));
        let Some(results) = bucket.get("results").and_then(Value::as_array) else {
            continue;
        };

        let mut bucket_usd = 0.0_f64;
        let mut parsed_results = 0usize;
        for result in results {
            match flavor {
                CostBucketFlavor::OpenAiDollars => {
                    if let Some(amount_obj) = result.get("amount") {
                        if let Some(val) = number_at(amount_obj, &["value"]) {
                            bucket_usd += val;
                            parsed_results += 1;
                        }
                        if currency.is_none()
                            && let Some(curr) = string_at(amount_obj, &["currency"])
                        {
                            currency = Some(curr.to_ascii_uppercase());
                        }
                    }
                }
                CostBucketFlavor::AnthropicCents => {
                    if let Some(cents) = number_at(result, &["amount"]) {
                        bucket_usd += cents / 100.0;
                        parsed_results += 1;
                    }
                    if currency.is_none()
                        && let Some(curr) = string_at(result, &["currency"])
                    {
                        currency = Some(curr.to_ascii_uppercase());
                    }
                }
            }
        }
        if parsed_results == results.len() && bucket_usd.is_finite() {
            buckets.push((start, end, bucket_usd));
        }
    }

    if buckets.is_empty() {
        return None;
    }

    let anchor_now = explicit_now.unwrap_or_else(|| {
        buckets
            .iter()
            .map(|(_, end, _)| *end)
            .max()
            .unwrap_or_default()
    });

    let day_cutoff = anchor_now.saturating_sub(SECS_PER_DAY as i64);
    let week_cutoff = anchor_now.saturating_sub(SECS_PER_WEEK as i64);
    let month_cutoff = anchor_now.saturating_sub(SECS_PER_MONTH as i64);

    let mut daily_sum = 0.0_f64;
    let mut daily_seen = false;
    let mut weekly_sum = 0.0_f64;
    let mut weekly_seen = false;
    let mut monthly_sum = 0.0_f64;
    let mut monthly_seen = false;
    let mut total_sum = 0.0_f64;

    for &(start, _, cost) in &buckets {
        total_sum += cost;
        if start <= anchor_now {
            if start >= day_cutoff {
                daily_sum += cost;
                daily_seen = true;
            }
            if start >= week_cutoff {
                weekly_sum += cost;
                weekly_seen = true;
            }
            if start >= month_cutoff {
                monthly_sum += cost;
                monthly_seen = true;
            }
        }
    }
    if !daily_seen {
        for &(start, end, cost) in &buckets {
            if start <= anchor_now && end > day_cutoff && end <= anchor_now {
                daily_sum += cost;
                daily_seen = true;
            }
        }
    }

    Some(ReportedSpend {
        currency: currency.unwrap_or_else(|| "USD".to_string()),
        daily: daily_seen.then_some(daily_sum),
        weekly: weekly_seen.then_some(weekly_sum),
        monthly: monthly_seen.then_some(monthly_sum),
        total: Some(total_sum),
    })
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
    window.resets_at_unix = timestamp_at(entry, &RESET_KEYS);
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

fn timestamp_at(value: &Value, keys: &[&str]) -> Option<i64> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(parse_timestamp_value))
}

fn value_as_finite_f64(candidate: &Value) -> Option<f64> {
    match candidate {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|number| number.is_finite())
}

fn number_at(value: &Value, keys: &[&str]) -> Option<f64> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(value_as_finite_f64))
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
