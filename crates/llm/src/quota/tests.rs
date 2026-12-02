use reqwest::header::{HeaderMap, HeaderValue};
use serde_json::json;

use super::{
    AccountQuotaSnapshot, BalanceInfo, HttpQuotaProbe, PassiveQuotaTracker, QuotaAvailability,
    QuotaProbe, QuotaUnit, QuotaWindow, RateLimitHeaders, parse_commandcode_usage,
    parse_deepseek_balance, parse_opencode_go_usage, parse_openrouter_credits,
};
use crate::routing::ProviderPreset;

#[test]
fn opencode_go_usage_parses_reported_windows() {
    let document = json!({
        "windows": [
            {
                "id": "weekly",
                "unit": "tokens",
                "limit": 1_000_000,
                "used": 250_000,
                "remaining": 750_000,
                "resets_at_unix": 1_800_000_000
            },
            {
                "label": "5h",
                "unit": "requests",
                "limit": 500,
                "used": 100
            }
        ]
    });
    let windows = parse_opencode_go_usage(&document).expect("recognized document");
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0].id, "weekly");
    assert_eq!(windows[0].unit, QuotaUnit::Tokens);
    assert_eq!(windows[0].remaining, Some(750_000.0));
    assert_eq!(windows[0].resets_at_unix, Some(1_800_000_000));
    assert_eq!(windows[1].id, "5h");
    assert_eq!(windows[1].unit, QuotaUnit::Requests);
    assert_eq!(windows[1].remaining_or_derived(), Some(400.0));
}

#[test]
fn unrecognized_or_metricless_usage_stays_none() {
    assert_eq!(parse_opencode_go_usage(&json!({})), None);
    assert_eq!(parse_opencode_go_usage(&json!({"windows": []})), None);
    assert_eq!(
        parse_opencode_go_usage(&json!({"windows": [{"id": "weekly"}]})),
        None
    );
    assert_eq!(parse_opencode_go_usage(&json!("not-json")), None);
}

#[test]
fn openrouter_credits_map_to_remaining_balance() {
    assert_eq!(
        parse_openrouter_credits(&json!({
            "data": {"total_credits": 100.0, "total_usage": 25.25}
        })),
        Some(BalanceInfo::reported(74.75, "USD"))
    );
    assert_eq!(
        parse_openrouter_credits(&json!({"total_credits": 10.0})),
        None
    );
    assert_eq!(parse_openrouter_credits(&json!({"data": {}})), None);
}

#[test]
fn deepseek_balance_parses_first_balance_info() {
    assert_eq!(
        parse_deepseek_balance(&json!({
            "is_available": true,
            "balance_infos": [{
                "currency": "CNY",
                "total_balance": "110.00",
                "granted_balance": "10.00",
                "topped_up_balance": "100.00"
            }]
        })),
        Some(BalanceInfo::reported(110.0, "CNY"))
    );
    assert_eq!(parse_deepseek_balance(&json!({"balance_infos": []})), None);
    assert_eq!(
        parse_deepseek_balance(&json!({"is_available": false})),
        None
    );
}

#[test]
fn commandcode_best_effort_parses_credits_and_degrades_to_unknown() {
    let usage = parse_commandcode_usage(&json!({
        "usage": {
            "credits": 42.5,
            "currency": "USD",
            "windows": [{"id": "monthly", "unit": "credits", "remaining": 42.5}]
        }
    }));
    assert_eq!(usage.balance, BalanceInfo::reported(42.5, "USD"));
    assert_eq!(usage.windows.len(), 1);

    let degraded = parse_commandcode_usage(&json!({"unexpected": "shape"}));
    assert_eq!(degraded.balance, BalanceInfo::Unknown);
    assert!(degraded.windows.is_empty());
}

#[test]
fn commandcode_billing_credits_and_window_limits_use_vendor_fields() {
    assert_eq!(
        HttpQuotaProbe::for_preset(ProviderPreset::CommandCode).usage_url(),
        Some("https://api.commandcode.ai/alpha/billing/credits"),
    );
    let usage = parse_commandcode_usage(&json!({
        "credits": {"monthlyCredits": 10, "purchasedCredits": 0.5, "freeCredits": "2.25"},
        "windowLimits": {
            "fiveHour": {"used": 4, "cap": 5, "resetAt": 1_800_000_000},
            "weekly": {"used": 8, "cap": 20, "resetAt": 1_800_123_456_789_i64}
        }
    }));
    assert_eq!(usage.balance, BalanceInfo::reported(12.75, "USD"));
    let [five_hour, weekly] = usage.windows.as_slice() else {
        panic!("expected both billing windows");
    };
    assert_eq!(five_hour.id, "5h");
    assert_eq!(five_hour.used, Some(4.0));
    assert_eq!(five_hour.limit, Some(5.0));
    assert_eq!(five_hour.resets_at_unix, Some(1_800_000_000));
    assert_eq!(weekly.id, "7d");
    assert_eq!(weekly.used, Some(8.0));
    assert_eq!(weekly.limit, Some(20.0));
    assert_eq!(weekly.resets_at_unix, Some(1_800_123_456));
}

#[test]
fn balance_absence_never_becomes_zero() {
    assert_eq!(BalanceInfo::Unknown.amount(), None);
    assert_eq!(BalanceInfo::None.amount(), None);
    assert!(!BalanceInfo::Unknown.is_reported());
    assert_eq!(BalanceInfo::default(), BalanceInfo::Unknown);
}

#[test]
fn snapshot_availability_distinguishes_reported_from_unknown() {
    let empty = AccountQuotaSnapshot::unknown(ProviderPreset::DeepSeek);
    assert_eq!(empty.availability, QuotaAvailability::Unknown);
    assert_eq!(empty.balance, BalanceInfo::Unknown);
    assert!(empty.windows.is_empty());
    assert_eq!(empty.to_json()["balance"]["kind"], "unknown");

    let unavailable = AccountQuotaSnapshot::unavailable(ProviderPreset::DeepSeek);
    assert_eq!(unavailable.availability, QuotaAvailability::Unavailable);

    let mut window = QuotaWindow::new("weekly");
    window.remaining = Some(0.0);
    let reported = AccountQuotaSnapshot::reported(
        ProviderPreset::OpenRouter,
        vec![window],
        BalanceInfo::reported(3.5, "USD"),
    );
    assert_eq!(reported.availability, QuotaAvailability::Reported);
    assert!(reported.is_reported());
    let json = reported.to_json();
    assert_eq!(json["preset"], "openrouter");
    assert_eq!(json["balance"]["kind"], "reported");
    assert_eq!(json["balance"]["amount"], 3.5);
    assert_eq!(json["windows"][0]["remaining"], 0.0);
}

#[test]
fn passive_headers_produce_honest_windows() {
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-ratelimit-limit-requests",
        HeaderValue::from_static("100"),
    );
    headers.insert(
        "x-ratelimit-remaining-requests",
        HeaderValue::from_static("40"),
    );
    headers.insert(
        "x-ratelimit-reset-requests",
        HeaderValue::from_static("1800000000"),
    );
    headers.insert("x-ratelimit-limit-tokens", HeaderValue::from_static("2000"));
    headers.insert(
        "x-ratelimit-remaining-tokens",
        HeaderValue::from_static("1500"),
    );

    let parsed = RateLimitHeaders::from_headers(&headers);
    assert_eq!(parsed.limit_requests, Some(100));
    assert_eq!(parsed.remaining_requests, Some(40));
    let windows = parsed.windows();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0].id, "requests");
    assert_eq!(windows[0].remaining_or_derived(), Some(40.0));
    assert_eq!(windows[1].id, "tokens");
    assert_eq!(windows[1].unit, QuotaUnit::Tokens);
    assert!(!parsed.is_empty());
}

#[test]
fn passive_tracker_records_failure_cooldown_only_from_explicit_hints() {
    let mut tracker = PassiveQuotaTracker::new(ProviderPreset::OpenCodeZen);
    let mut headers = HeaderMap::new();
    headers.insert("retry-after", HeaderValue::from_static("30"));

    tracker.observe_at(429, &headers, 1_000);
    let observation = tracker.observation().expect("observed");
    assert_eq!(observation.status, 429);
    assert_eq!(
        observation.failure_kind,
        Some(crate::ProviderFailureKind::RateLimited)
    );
    assert_eq!(tracker.cooldown_until_unix(), Some(1_030));
    assert!(tracker.in_cooldown_at(1_029));
    assert!(!tracker.in_cooldown_at(1_030));

    let mut no_hint = HeaderMap::new();
    no_hint.insert(
        "x-ratelimit-remaining-requests",
        HeaderValue::from_static("9"),
    );
    tracker.observe_at(429, &no_hint, 2_000);
    assert_eq!(tracker.cooldown_until_unix(), None);
    assert!(!tracker.in_cooldown_at(2_000));
    assert_eq!(tracker.snapshot().windows.len(), 1);
    assert_eq!(tracker.snapshot().balance, BalanceInfo::Unknown);
}

#[test]
fn passive_preset_probe_reports_unknown_without_a_request() {
    let probe = HttpQuotaProbe::for_preset(ProviderPreset::OpenAi);
    assert_eq!(probe.usage_url(), None);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let snapshot = runtime.block_on(probe.probe(Some("secret")));
    assert_eq!(snapshot.availability, QuotaAvailability::Unknown);
    assert_eq!(snapshot.balance, BalanceInfo::Unknown);
    assert!(snapshot.windows.is_empty());
}

#[test]
fn quota_window_without_metrics_is_not_reported() {
    let window = QuotaWindow::new("weekly");
    assert!(!window.has_metric());
    assert_eq!(window.remaining_or_derived(), None);
    let snapshot = AccountQuotaSnapshot::reported(
        ProviderPreset::OpenCodeGo,
        vec![window],
        BalanceInfo::Unknown,
    );
    assert_eq!(snapshot.availability, QuotaAvailability::Unknown);
}

#[test]
fn reported_amounts_preserve_unknown_currency_and_explicit_zero() {
    for balance in [
        parse_deepseek_balance(&json!({"balance_infos":[{"total_balance":3}]})).unwrap(),
        parse_commandcode_usage(&json!({"credits":3})).balance,
        parse_commandcode_usage(&json!({"credits":{"remaining":3}})).balance,
    ] {
        assert_eq!(balance.amount(), Some(3.0));
        assert_eq!(balance.currency(), None);
    }
    assert_eq!(
        parse_openrouter_credits(&json!({"data":{"total_credits":100,"remaining":0}})),
        Some(BalanceInfo::reported(0.0, "USD"))
    );
}
