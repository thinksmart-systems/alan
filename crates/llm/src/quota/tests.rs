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

#[test]
fn timestamp_and_duration_parsers_handle_unix_rfc3339_and_openai_durations() {
    use std::time::Duration;

    use super::{
        format_rfc3339_utc, parse_duration_str, parse_reset_header_at, parse_timestamp_str,
        parse_timestamp_value,
    };

    assert_eq!(parse_timestamp_str("1800000000"), Some(1_800_000_000));
    assert_eq!(parse_timestamp_str("1800000000999"), Some(1_800_000_000));
    assert_eq!(
        parse_timestamp_value(&json!(1_800_000_000_500_i64)),
        Some(1_800_000_000)
    );
    // 2026-04-20T12:34:56Z
    assert_eq!(
        parse_timestamp_str("2026-04-20T12:34:56Z"),
        Some(1_776_688_496)
    );
    assert_eq!(
        parse_timestamp_str("2026-04-20T12:34:56.789Z"),
        Some(1_776_688_496)
    );
    assert_eq!(
        parse_timestamp_str("2026-04-20T20:34:56+08:00"),
        Some(1_776_688_496)
    );
    assert_eq!(
        parse_timestamp_str("2026-04-20T07:34:56-05:00"),
        Some(1_776_688_496)
    );
    assert_eq!(format_rfc3339_utc(1_776_688_496), "2026-04-20T12:34:56Z");
    assert_eq!(
        parse_timestamp_str("2024-02-29T00:00:00Z"),
        Some(1_709_164_800)
    );
    assert_eq!(parse_timestamp_str("2025-02-29T00:00:00Z"), None);
    assert_eq!(parse_timestamp_str("not-a-date"), None);
    assert_eq!(parse_timestamp_str("0"), None);

    assert_eq!(parse_duration_str("12ms"), Some(Duration::from_millis(12)));
    assert_eq!(parse_duration_str("1s"), Some(Duration::from_secs(1)));
    assert_eq!(
        parse_duration_str("500ms"),
        Some(Duration::from_millis(500))
    );
    assert_eq!(parse_duration_str("6m0s"), Some(Duration::from_secs(360)));
    assert_eq!(
        parse_duration_str("1h2m3.5s"),
        Some(Duration::from_millis(3_723_500))
    );
    assert_eq!(
        parse_duration_str("2d3h"),
        Some(Duration::from_secs(2 * 86_400 + 3 * 3_600))
    );
    assert_eq!(parse_duration_str("42"), None);
    assert_eq!(parse_duration_str("-1s"), None);
    assert_eq!(parse_duration_str("10x"), None);

    assert_eq!(parse_reset_header_at("12ms", 1_000), Some(1_001));
    assert_eq!(parse_reset_header_at("1s", 1_000), Some(1_001));
    assert_eq!(parse_reset_header_at("6m0s", 1_000), Some(1_360));
    assert_eq!(parse_reset_header_at("1h2m3.5s", 1_000), Some(4_724));
    assert_eq!(
        parse_reset_header_at("1800000000", 1_000),
        Some(1_800_000_000)
    );
    assert_eq!(
        parse_reset_header_at("2026-04-20T12:34:56Z", 1_000),
        Some(1_776_688_496)
    );
}

#[test]
fn opencode_go_nested_usage_and_console_billing_parse_live_shapes() {
    use super::{BalanceScope, QuotaSource, parse_opencode_console_billing};

    let nested = json!({
        "usage": {
            "rolling": {
                "status": "ok",
                "percent": 27.5,
                "resetsAt": "2026-04-20T18:00:00Z"
            },
            "weekly": {
                "status": "ok",
                "percent": 120.0,
                "resetsAt": 1_800_000_000
            },
            "monthly": {
                "status": "ok",
                "percent": 10,
                "resetsAt": "2026-05-01T00:00:00Z"
            }
        }
    });
    let windows = parse_opencode_go_usage(&nested).expect("nested usage");
    assert_eq!(windows.len(), 3);
    assert_eq!(windows[0].id, "rolling");
    assert_eq!(windows[0].label.as_deref(), Some("Rolling 5h"));
    assert_eq!(windows[0].unit, QuotaUnit::Percent);
    assert_eq!(windows[0].limit, Some(100.0));
    assert_eq!(windows[0].used, Some(27.5));
    assert_eq!(windows[0].remaining, Some(72.5));
    assert_eq!(windows[0].window_secs, Some(18_000));
    assert_eq!(windows[0].source, Some(QuotaSource::ActiveApi));
    assert!(windows[0].resets_at_unix.is_some());

    assert_eq!(windows[1].id, "weekly");
    assert_eq!(windows[1].window_secs, Some(604_800));
    assert_eq!(windows[1].used, Some(120.0));
    assert_eq!(windows[1].remaining, Some(0.0));

    assert_eq!(windows[2].id, "monthly");
    assert_eq!(windows[2].window_secs, Some(2_592_000));
    assert_eq!(windows[2].remaining, Some(90.0));

    let billing = parse_opencode_console_billing(&json!({
        "balanceMicroCents": "1500000000",
        "availableMicroCents": 1_250_000_000_i64,
        "creditLimitMicroCents": 5_000_000_000_i64,
        "plan": "zen-pro"
    }))
    .expect("console billing");
    assert_eq!(billing.balance, BalanceInfo::reported(12.5, "USD"));
    assert_eq!(billing.breakdown.scope, BalanceScope::Account);
    assert_eq!(billing.breakdown.remaining, Some(12.5));
    assert_eq!(billing.breakdown.limit, Some(50.0));
    assert_eq!(billing.plan.as_deref(), Some("zen-pro"));

    let zero_billing = parse_opencode_console_billing(&json!({
        "balanceMicroCents": 0
    }))
    .expect("explicit zero billing");
    assert_eq!(zero_billing.balance, BalanceInfo::reported(0.0, "USD"));
    assert_eq!(parse_opencode_console_billing(&json!({"ok": true})), None);
}

#[test]
fn openrouter_key_deepseek_multicurrency_commandcode_and_custom_parsers_work() {
    use super::{
        BalanceScope, QuotaSource, parse_anthropic_cost_report_at, parse_deepseek_balance_detail,
        parse_moonshot_balance, parse_openai_org_costs_at, parse_openrouter_credits_detail,
        parse_openrouter_key, parse_siliconflow_user_info,
    };

    let (bal, breakdown) = parse_openrouter_credits_detail(&json!({
        "data": {"total_credits": 100.0, "total_usage": 25.25}
    }))
    .expect("openrouter credits detail");
    assert_eq!(bal, BalanceInfo::reported(74.75, "USD"));
    assert_eq!(breakdown.scope, BalanceScope::Account);
    assert_eq!(breakdown.limit, Some(100.0));
    assert_eq!(breakdown.used, Some(25.25));
    assert_eq!(breakdown.remaining, Some(74.75));

    let key_info = parse_openrouter_key(&json!({
        "data": {
            "limit": 50.0,
            "limit_remaining": 37.5,
            "limit_reset": "monthly",
            "usage": 12.5,
            "usage_daily": 1.25,
            "usage_weekly": 6.5,
            "usage_monthly": 12.5,
            "is_free_tier": false,
            "free_model_daily_requests": {"limit": 50, "used": 10, "remaining": 40}
        }
    }))
    .expect("openrouter key");
    let key_bal = key_info.key_balance.expect("key balance");
    assert_eq!(key_bal.scope, BalanceScope::ApiKey);
    assert_eq!(key_bal.remaining, Some(37.5));
    assert_eq!(key_bal.reset_period.as_deref(), Some("monthly"));
    let spend = key_info.reported_spend.expect("reported spend");
    assert_eq!(spend.daily, Some(1.25));
    assert_eq!(spend.weekly, Some(6.5));
    assert_eq!(spend.monthly, Some(12.5));
    assert_eq!(spend.total, Some(12.5));
    assert_eq!(key_info.plan.as_deref(), Some("paid"));
    assert_eq!(key_info.windows.len(), 1);
    assert_eq!(key_info.windows[0].unit, QuotaUnit::Requests);
    assert_eq!(key_info.windows[0].remaining, Some(40.0));

    let deepseek = parse_deepseek_balance_detail(&json!({
        "is_available": true,
        "balance_infos": [
            {"currency": "USD", "total_balance": "0.00", "granted_balance": "0.00", "topped_up_balance": "0.00"},
            {"currency": "CNY", "total_balance": "42.50", "granted_balance": "2.50", "topped_up_balance": "40.00"}
        ]
    }))
    .expect("deepseek detail");
    assert_eq!(deepseek.balance, BalanceInfo::reported(42.5, "CNY"));
    assert_eq!(deepseek.balances.len(), 2);
    assert_eq!(deepseek.balances[1].granted, Some(2.5));
    assert_eq!(deepseek.balances[1].topped_up, Some(40.0));
    assert_eq!(deepseek.is_available, Some(true));

    let cc = parse_commandcode_usage(&json!({
        "credits": {"monthlyCredits": 10, "purchasedCredits": 5, "freeCredits": 2.5},
        "windowLimits": {
            "exceeded": true,
            "fiveHour": {"used": 5, "cap": 5, "resetAt": "2026-04-20T18:00:00Z"},
            "weekly": {"used": 12, "cap": 20, "resetAt": 1_800_000_000_000_i64}
        }
    }));
    assert_eq!(cc.is_available, Some(false));
    assert_eq!(cc.windows[0].unit, QuotaUnit::Currency);
    assert_eq!(cc.windows[0].window_secs, Some(18_000));
    assert_eq!(cc.windows[0].source, Some(QuotaSource::ActiveApi));
    assert_eq!(cc.windows[1].unit, QuotaUnit::Currency);
    assert_eq!(cc.windows[1].window_secs, Some(604_800));
    assert_eq!(cc.balances.len(), 1);
    assert_eq!(cc.balances[0].granted, Some(2.5));
    assert_eq!(cc.balances[0].topped_up, Some(5.0));
    assert_eq!(cc.balances[0].remaining, Some(17.5));

    let (moon_bal, moon_bd) = parse_moonshot_balance(&json!({
        "data": {"available_balance": 49.5, "voucher_balance": 10.0, "cash_balance": 39.5}
    }))
    .expect("moonshot");
    assert_eq!(moon_bal, BalanceInfo::reported(49.5, "CNY"));
    assert_eq!(moon_bd.granted, Some(10.0));
    assert_eq!(moon_bd.topped_up, Some(39.5));

    let (sf_bal, sf_bd) = parse_siliconflow_user_info(&json!({
        "data": {"balance": "12.50", "chargeBalance": "100.00", "totalBalance": "112.50"}
    }))
    .expect("siliconflow");
    assert_eq!(sf_bal, BalanceInfo::reported(112.5, "CNY"));
    assert_eq!(sf_bd.granted, Some(12.5));
    assert_eq!(sf_bd.topped_up, Some(100.0));

    let now = 1_776_729_600_i64; // 2026-04-21T00:00:00Z
    let openai_costs = parse_openai_org_costs_at(
        &json!({
            "data": [
                {"start_time": now - 86_400, "end_time": now, "results": [{"amount": {"value": 1.5, "currency": "usd"}}]},
                {"start_time": now - 3 * 86_400, "end_time": now - 2 * 86_400, "results": [{"amount": {"value": 4.0, "currency": "usd"}}]},
                {"start_time": now - 15 * 86_400, "end_time": now - 14 * 86_400, "results": [{"amount": {"value": 10.0, "currency": "usd"}}]}
            ]
        }),
        now,
    )
    .expect("openai org costs");
    assert_eq!(openai_costs.currency, "USD");
    assert_eq!(openai_costs.daily, Some(1.5));
    assert_eq!(openai_costs.weekly, Some(5.5));
    assert_eq!(openai_costs.monthly, Some(15.5));
    assert_eq!(openai_costs.total, Some(15.5));

    let anthropic_costs = parse_anthropic_cost_report_at(
        &json!({
            "data": [
                {"starting_at": "2026-04-20T00:00:00Z", "ending_at": "2026-04-21T00:00:00Z", "results": [{"currency": "USD", "amount": "250.00"}]},
                {"starting_at": "2026-04-16T00:00:00Z", "ending_at": "2026-04-17T00:00:00Z", "results": [{"currency": "USD", "amount": "500.00"}]}
            ]
        }),
        now,
    )
    .expect("anthropic cost report");
    assert_eq!(anthropic_costs.currency, "USD");
    assert_eq!(anthropic_costs.daily, Some(2.5));
    assert_eq!(anthropic_costs.weekly, Some(7.5));
    assert_eq!(anthropic_costs.monthly, Some(7.5));
}

#[test]
fn snapshot_merge_passive_merge_active_and_json_round_trip() {
    use super::{
        AccountQuotaMeta, BalanceBreakdown, BalanceScope, LocalUsageSummary, QuotaSource,
        ReportedSpend, UsageTotals,
    };

    let mut active_win = QuotaWindow::new("rolling");
    active_win.label = Some("Rolling 5h".into());
    active_win.unit = QuotaUnit::Percent;
    active_win.limit = Some(100.0);
    active_win.used = Some(20.0);
    active_win.remaining = Some(80.0);
    active_win.window_secs = Some(18_000);
    active_win.source = Some(QuotaSource::ActiveApi);

    let mut snapshot = AccountQuotaSnapshot::reported(
        ProviderPreset::OpenRouter,
        vec![active_win],
        BalanceInfo::reported(50.0, "USD"),
    );
    snapshot.source = Some(QuotaSource::ActiveApi);
    let mut bd = BalanceBreakdown::new(BalanceScope::Account, "USD");
    bd.remaining = Some(50.0);
    bd.limit = Some(100.0);
    snapshot.balances = vec![bd];
    snapshot.reported_spend = Some(ReportedSpend {
        currency: "USD".into(),
        daily: Some(1.0),
        weekly: Some(5.0),
        monthly: Some(20.0),
        total: Some(50.0),
    });
    snapshot.meta = Some(AccountQuotaMeta {
        plan: Some("paid".into()),
        is_available: Some(true),
        console_url: ProviderPreset::OpenRouter.console_url().map(str::to_string),
        detail_code: None,
    });
    snapshot.local_usage = Some(LocalUsageSummary {
        today: UsageTotals {
            requests: 3,
            input_tokens: 1_000,
            output_tokens: 500,
            cached_tokens: 200,
            known_cost_usd: Some(0.02),
        },
        last_7d: UsageTotals::default(),
        last_30d: UsageTotals::default(),
        updated_at_unix: 1_776_700_000,
    });

    // Round-trip v2 JSON losslessly.
    let encoded = snapshot.to_json();
    let decoded = AccountQuotaSnapshot::from_json(&encoded).expect("v2 from_json");
    assert_eq!(decoded, snapshot);

    // Merge passive headers: keeps active balance/spend/windows/local_usage, upserts passive windows by id.
    let mut passive_req = QuotaWindow::new("requests");
    passive_req.unit = QuotaUnit::Requests;
    passive_req.limit = Some(60.0);
    passive_req.remaining = Some(45.0);
    passive_req.resets_at_unix = Some(2_000_000_000);
    passive_req.source = Some(QuotaSource::PassiveHeaders);
    let mut passive_tok = QuotaWindow::new("tokens");
    passive_tok.unit = QuotaUnit::Tokens;
    passive_tok.limit = Some(100_000.0);
    passive_tok.remaining = Some(90_000.0);
    passive_tok.resets_at_unix = Some(2_000_000_000);
    passive_tok.source = Some(QuotaSource::PassiveHeaders);
    let mut passive_expired = QuotaWindow::new("stale_5h");
    passive_expired.unit = QuotaUnit::Percent;
    passive_expired.remaining = Some(50.0);
    passive_expired.resets_at_unix = Some(1_000);
    passive_expired.source = Some(QuotaSource::PassiveHeaders);

    let mut passive_snap = AccountQuotaSnapshot::reported(
        ProviderPreset::OpenRouter,
        vec![passive_req, passive_tok, passive_expired],
        BalanceInfo::Unknown,
    );
    passive_snap.captured_at_unix = 500;
    passive_snap.source = Some(QuotaSource::PassiveHeaders);
    snapshot.merge_passive(&passive_snap);
    assert_eq!(snapshot.windows.len(), 4);
    assert_eq!(snapshot.balance, BalanceInfo::reported(50.0, "USD"));
    assert_eq!(snapshot.source, Some(QuotaSource::ActiveApi));

    // Partial passive update replaces only `requests`, prunes expired `stale_5h`, preserves `tokens`,
    // and flips `meta.is_available` from `Some(true)` to `Some(false)`.
    let mut partial_req = QuotaWindow::new("requests");
    partial_req.unit = QuotaUnit::Requests;
    partial_req.limit = Some(60.0);
    partial_req.remaining = Some(0.0);
    partial_req.resets_at_unix = Some(2_000_000_000);
    partial_req.source = Some(QuotaSource::PassiveHeaders);
    let mut partial_passive = AccountQuotaSnapshot::reported(
        ProviderPreset::OpenRouter,
        vec![partial_req],
        BalanceInfo::Unknown,
    );
    partial_passive.captured_at_unix = 1_500;
    partial_passive.source = Some(QuotaSource::PassiveHeaders);
    partial_passive.meta = Some(AccountQuotaMeta {
        is_available: Some(false),
        detail_code: Some("rate_limited".into()),
        ..AccountQuotaMeta::default()
    });
    snapshot.merge_passive(&partial_passive);
    assert_eq!(snapshot.windows.len(), 3);
    assert!(snapshot.windows.iter().any(|w| w.id == "rolling"));
    assert!(snapshot.windows.iter().any(|w| w.id == "tokens"));
    assert_eq!(
        snapshot
            .windows
            .iter()
            .find(|w| w.id == "requests")
            .and_then(|w| w.remaining),
        Some(0.0)
    );
    assert_eq!(
        snapshot.meta.as_ref().and_then(|m| m.is_available),
        Some(false)
    );

    // Merge fresh active: replaces active balance & windows, drops expired passive windows,
    // and preserves still-fresh passive windows & local_usage.
    let mut expiring_passive = QuotaWindow::new("expiring_soon");
    expiring_passive.unit = QuotaUnit::Requests;
    expiring_passive.remaining = Some(5.0);
    expiring_passive.resets_at_unix = Some(1_700_000_000);
    expiring_passive.source = Some(QuotaSource::PassiveHeaders);
    snapshot.windows.push(expiring_passive);

    let mut fresh_active = AccountQuotaSnapshot::reported(
        ProviderPreset::OpenRouter,
        Vec::new(),
        BalanceInfo::reported(48.0, "USD"),
    );
    fresh_active.captured_at_unix = 1_800_000_000;
    fresh_active.source = Some(QuotaSource::ActiveApi);
    snapshot.merge_active(fresh_active);
    assert_eq!(snapshot.balance, BalanceInfo::reported(48.0, "USD"));
    assert_eq!(snapshot.windows.len(), 2);
    assert!(snapshot.windows.iter().all(|w| w.id != "expiring_soon"));
    assert!(snapshot.windows.iter().any(|w| w.id == "requests"));
    assert!(snapshot.windows.iter().any(|w| w.id == "tokens"));
    assert!(snapshot.local_usage.is_some());
}

#[test]
fn cost_report_rejects_unrecognized_results_and_preserves_explicit_empty_buckets() {
    use super::{parse_anthropic_cost_report_at, parse_openai_org_costs_at};

    let now = 1_800_000_000_i64;
    let openai_unrecognized = json!({
        "data": [{
            "start_time": now - 3_600,
            "end_time": now,
            "results": [{}]
        }]
    });
    assert!(parse_openai_org_costs_at(&openai_unrecognized, now).is_none());

    let anthropic_unrecognized = json!({
        "data": [{
            "starting_at": "2027-01-15T00:00:00Z",
            "ending_at": "2027-01-16T00:00:00Z",
            "results": [{"unexpected": "value"}]
        }]
    });
    assert!(parse_anthropic_cost_report_at(&anthropic_unrecognized, now).is_none());

    let openai_empty = json!({
        "data": [{
            "start_time": now - 3_600,
            "end_time": now,
            "results": []
        }]
    });
    let empty_spend = parse_openai_org_costs_at(&openai_empty, now).expect("empty zero bucket");
    assert_eq!(empty_spend.daily, Some(0.0));
    assert_eq!(empty_spend.total, Some(0.0));
}

#[test]
fn cost_report_midday_utc_buckets_aggregate_daily_honestly() {
    use super::parse_anthropic_cost_report_at;

    // 2026-01-16T12:00:00Z (midday between UTC midnights)
    let midday = super::parse_timestamp_str("2026-01-16T12:00:00Z").expect("midday ts");

    // Case 1: response includes today's UTC-aligned bucket plus yesterday's bucket.
    let with_today = parse_anthropic_cost_report_at(
        &json!({
            "data": [
                {
                    "starting_at": "2026-01-15T00:00:00Z",
                    "ending_at": "2026-01-16T00:00:00Z",
                    "results": [{"currency": "USD", "amount": "300.00"}]
                },
                {
                    "starting_at": "2026-01-16T00:00:00Z",
                    "ending_at": "2026-01-17T00:00:00Z",
                    "results": [{"currency": "USD", "amount": "425.00"}]
                }
            ]
        }),
        midday,
    )
    .expect("with today bucket");
    assert_eq!(with_today.daily, Some(4.25));
    assert_eq!(with_today.weekly, Some(7.25));
    assert_eq!(with_today.total, Some(7.25));

    // Case 2: response contains only completed UTC buckets ending at today's midnight.
    let completed_only = parse_anthropic_cost_report_at(
        &json!({
            "data": [
                {
                    "starting_at": "2026-01-14T00:00:00Z",
                    "ending_at": "2026-01-15T00:00:00Z",
                    "results": [{"currency": "USD", "amount": "200.00"}]
                },
                {
                    "starting_at": "2026-01-15T00:00:00Z",
                    "ending_at": "2026-01-16T00:00:00Z",
                    "results": [{"currency": "USD", "amount": "300.00"}]
                }
            ]
        }),
        midday,
    )
    .expect("completed only buckets");
    assert_eq!(completed_only.daily, Some(3.0));
    assert_eq!(completed_only.weekly, Some(5.0));
    assert_eq!(completed_only.total, Some(5.0));

    // Case 3: stale bucket ended >24h ago must not report daily spend.
    let stale_only = parse_anthropic_cost_report_at(
        &json!({
            "data": [
                {
                    "starting_at": "2026-01-13T00:00:00Z",
                    "ending_at": "2026-01-14T00:00:00Z",
                    "results": [{"currency": "USD", "amount": "150.00"}]
                }
            ]
        }),
        midday,
    )
    .expect("stale bucket");
    assert_eq!(stale_only.daily, None);
    assert_eq!(stale_only.weekly, Some(1.5));
}

#[test]
fn merge_passive_clears_reported_availability_when_last_passive_window_expires() {
    use super::QuotaSource;

    let mut expiring = QuotaWindow::new("requests");
    expiring.unit = QuotaUnit::Requests;
    expiring.limit = Some(60.0);
    expiring.remaining = Some(12.0);
    expiring.resets_at_unix = Some(1_000);
    expiring.source = Some(QuotaSource::PassiveHeaders);

    let mut snapshot = AccountQuotaSnapshot::reported(
        ProviderPreset::OpenAi,
        vec![expiring],
        BalanceInfo::Unknown,
    );
    snapshot.captured_at_unix = 900;
    snapshot.source = Some(QuotaSource::PassiveHeaders);
    assert!(snapshot.is_reported());

    let mut later_empty = AccountQuotaSnapshot::unknown(ProviderPreset::OpenAi);
    later_empty.captured_at_unix = 1_500;
    snapshot.merge_passive(&later_empty);

    assert!(snapshot.windows.is_empty());
    assert!(!snapshot.has_reported_data());
    assert_eq!(snapshot.availability, QuotaAvailability::Unknown);
    assert!(!snapshot.is_reported());
    assert_eq!(snapshot.source, None);
}

#[test]
fn passive_headers_parse_openai_durations_codex_and_anthropic_headers() {
    use super::{PassiveQuotaSignal, QuotaSource};

    let mut openai_headers = HeaderMap::new();
    openai_headers.insert("x-ratelimit-limit-requests", HeaderValue::from_static("60"));
    openai_headers.insert(
        "x-ratelimit-remaining-requests",
        HeaderValue::from_static("59"),
    );
    openai_headers.insert(
        "x-ratelimit-reset-requests",
        HeaderValue::from_static("6m0s"),
    );
    openai_headers.insert(
        "x-ratelimit-limit-tokens",
        HeaderValue::from_static("100000"),
    );
    openai_headers.insert(
        "x-ratelimit-remaining-tokens",
        HeaderValue::from_static("95000"),
    );
    openai_headers.insert("x-ratelimit-reset-tokens", HeaderValue::from_static("12ms"));
    let parsed_openai = RateLimitHeaders::from_headers_at(&openai_headers, 1_000);
    assert_eq!(parsed_openai.reset_requests_at_unix, Some(1_360));
    assert_eq!(parsed_openai.reset_tokens_at_unix, Some(1_001));
    assert_eq!(
        parsed_openai.windows()[0].source,
        Some(QuotaSource::PassiveHeaders)
    );

    let mut codex_headers = HeaderMap::new();
    codex_headers.insert(
        "x-codex-primary-used-percent",
        HeaderValue::from_static("35"),
    );
    codex_headers.insert(
        "x-codex-primary-window-minutes",
        HeaderValue::from_static("300"),
    );
    codex_headers.insert(
        "x-codex-primary-reset-at",
        HeaderValue::from_static("1800000000"),
    );
    codex_headers.insert(
        "x-codex-secondary-used-percent",
        HeaderValue::from_static("12.5"),
    );
    codex_headers.insert(
        "x-codex-secondary-window-minutes",
        HeaderValue::from_static("10080"),
    );
    codex_headers.insert(
        "x-codex-credits-balance",
        HeaderValue::from_static("$14.25"),
    );
    codex_headers.insert(
        "x-codex-credits-unlimited",
        HeaderValue::from_static("false"),
    );
    let parsed_codex = RateLimitHeaders::from_headers_at(&codex_headers, 1_000);
    assert_eq!(parsed_codex.codex_credits_balance, Some(14.25));
    assert_eq!(parsed_codex.balance(), BalanceInfo::reported(14.25, "USD"));
    let codex_windows = parsed_codex.windows();
    assert_eq!(codex_windows.len(), 2);
    assert_eq!(codex_windows[0].id, "codex_primary");
    assert_eq!(codex_windows[0].window_secs, Some(18_000));
    assert_eq!(codex_windows[0].remaining, Some(65.0));
    assert_eq!(codex_windows[1].id, "codex_secondary");
    assert_eq!(codex_windows[1].window_secs, Some(604_800));
    assert_eq!(codex_windows[1].remaining, Some(87.5));

    let mut anthropic_headers = HeaderMap::new();
    anthropic_headers.insert(
        "anthropic-ratelimit-requests-limit",
        HeaderValue::from_static("50"),
    );
    anthropic_headers.insert(
        "anthropic-ratelimit-requests-remaining",
        HeaderValue::from_static("48"),
    );
    anthropic_headers.insert(
        "anthropic-ratelimit-requests-reset",
        HeaderValue::from_static("2026-04-20T12:34:56Z"),
    );
    anthropic_headers.insert(
        "anthropic-ratelimit-input-tokens-limit",
        HeaderValue::from_static("40000"),
    );
    anthropic_headers.insert(
        "anthropic-ratelimit-input-tokens-remaining",
        HeaderValue::from_static("32000"),
    );
    anthropic_headers.insert(
        "anthropic-ratelimit-output-tokens-limit",
        HeaderValue::from_static("8000"),
    );
    anthropic_headers.insert(
        "anthropic-ratelimit-output-tokens-remaining",
        HeaderValue::from_static("7500"),
    );
    anthropic_headers.insert(
        "anthropic-ratelimit-unified-5h-utilization",
        HeaderValue::from_static("0.42"),
    );
    anthropic_headers.insert(
        "anthropic-ratelimit-unified-5h-reset",
        HeaderValue::from_static("1800000000"),
    );
    anthropic_headers.insert(
        "anthropic-ratelimit-unified-5h-status",
        HeaderValue::from_static("rejected"),
    );
    anthropic_headers.insert(
        "anthropic-ratelimit-unified-7d-utilization",
        HeaderValue::from_static("0.20"),
    );
    let parsed_anthropic = RateLimitHeaders::from_headers_at(&anthropic_headers, 1_000);
    let windows = parsed_anthropic.windows();
    assert_eq!(windows.len(), 5);
    let unified_5h = windows
        .iter()
        .find(|w| w.id == "anthropic_5h")
        .expect("5h window");
    assert_eq!(unified_5h.unit, QuotaUnit::Percent);
    assert_eq!(unified_5h.used, Some(42.0));
    assert_eq!(unified_5h.remaining, Some(58.0));
    assert_eq!(unified_5h.window_secs, Some(18_000));
    assert_eq!(unified_5h.resets_at_unix, Some(1_800_000_000));

    let signal = PassiveQuotaSignal {
        status: 429,
        headers: parsed_anthropic,
        observed_at_unix: 1_500,
        detail_code: None,
    };
    let snap = signal.to_snapshot(ProviderPreset::OpenAi);
    assert_eq!(snap.availability, QuotaAvailability::Reported);
    assert_eq!(snap.source, Some(QuotaSource::PassiveHeaders));
    assert_eq!(snap.meta.as_ref().and_then(|m| m.is_available), Some(false));

    let empty_signal = PassiveQuotaSignal {
        status: 429,
        headers: RateLimitHeaders::default(),
        observed_at_unix: 1_600,
        detail_code: None,
    };
    let empty_snap = empty_signal.to_snapshot(ProviderPreset::OpenAi);
    assert_eq!(empty_snap.availability, QuotaAvailability::Unknown);
    assert_eq!(empty_snap.source, None);
}

#[test]
fn merge_passive_preserves_active_captured_at_across_json_round_trip() {
    let mut snap = AccountQuotaSnapshot::reported(
        ProviderPreset::OpenRouter,
        Vec::new(),
        BalanceInfo::reported(15.0, "USD"),
    );
    snap.source = Some(super::QuotaSource::ActiveApi);
    snap.captured_at_unix = 1_000;
    let mut passive = AccountQuotaSnapshot::unknown(ProviderPreset::OpenRouter);
    passive.captured_at_unix = 1_500;
    snap.merge_passive(&passive);
    assert_eq!(snap.captured_at_unix, 1_500);
    assert_eq!(snap.effective_active_captured_at_unix(), Some(1_000));
    let decoded = AccountQuotaSnapshot::from_json(&snap.to_json()).unwrap();
    assert_eq!(decoded.effective_active_captured_at_unix(), Some(1_000));
    let mut fresh = AccountQuotaSnapshot::unknown(ProviderPreset::OpenRouter);
    fresh.source = Some(super::QuotaSource::ActiveApi);
    fresh.captured_at_unix = 1_600;
    snap.merge_active(fresh);
    assert_eq!(snap.effective_active_captured_at_unix(), Some(1_600));
}
