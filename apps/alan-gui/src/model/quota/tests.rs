use serde_json::json;

use super::*;

const NOW: i64 = 1_767_080_000;

#[test]
fn openrouter_full_credits_and_key_scope_only_are_truthful() {
    let full = json!({
        "id": "openrouter-main",
        "provider": "openrouter",
        "preset": "openrouter",
        "has_billing_key": false,
        "supports_billing_key": false,
        "quota": {
            "preset": "openrouter",
            "captured_at_unix": NOW - 120,
            "availability": "reported",
            "source": "active_api",
            "balance": { "kind": "reported", "amount": 42.5, "currency": "USD" },
            "balances": [
                { "scope": "account", "currency": "USD", "remaining": 42.5, "limit": 100.0, "used": 57.5 },
                { "scope": "api_key", "currency": "USD", "remaining": 15.0, "limit": 20.0, "used": 5.0, "reset_period": "monthly" }
            ],
            "windows": [],
            "reported_spend": { "currency": "USD", "daily": 1.2, "weekly": 8.4, "monthly": 24.1, "total": 57.5 },
            "meta": { "console_url": "https://openrouter.ai/settings/credits" }
        }
    });
    let card = QuotaCardModel::from_account_json(&full, NOW);
    assert_eq!(card.brief.as_deref(), Some("$42.50 left · $1.20 today"));
    assert_eq!(card.freshness.as_deref(), Some("Updated 2m ago"));
    assert_eq!(card.balances.len(), 2);
    assert_eq!(card.balances[0].label, "Account balance");
    assert_eq!(card.balances[0].primary_value, "$42.50 left");
    assert_eq!(card.balances[1].label, "API key limit");
    assert_eq!(card.balances[1].primary_value, "$15.00 / $20.00");
    assert!(
        card.balances[1]
            .detail
            .as_deref()
            .is_some_and(|d| d.contains("Resets monthly"))
    );
    assert_eq!(card.reported_spend.len(), 4);
    assert_eq!(
        card.console_url.as_deref(),
        Some("https://openrouter.ai/settings/credits")
    );
    assert!(!card.supports_billing_key);
    assert_eq!(card.tone, QuotaTone::Neutral);

    let key_only = json!({
        "id": "openrouter-key",
        "provider": "openrouter",
        "quota": {
            "preset": "openrouter",
            "captured_at_unix": NOW - 30,
            "availability": "reported",
            "source": "active_api",
            "balance": { "kind": "unknown" },
            "balances": [
                { "scope": "api_key", "currency": "USD", "remaining": 18.4, "limit": 20.0, "used": 1.6 }
            ],
            "windows": [],
            "reported_spend": { "currency": "USD", "daily": 1.6 },
            "meta": {
                "console_url": "https://openrouter.ai/settings/credits",
                "detail_code": "key_scope_only"
            }
        }
    });
    let key_card = QuotaCardModel::from_account_json(&key_only, NOW);
    assert_eq!(
        key_card.brief.as_deref(),
        Some("Key $18.40/$20 · $1.60 today")
    );
    assert_eq!(key_card.balances.len(), 1);
    assert_eq!(key_card.balances[0].label, "API key limit");
    assert!(
        key_card
            .detail_note
            .as_deref()
            .is_some_and(|n| n.contains("management key"))
    );
    assert_eq!(key_card.tone, QuotaTone::Neutral);
}

#[test]
fn deepseek_multi_currency_preserves_all_currencies_and_unavailable_alert() {
    let deepseek = json!({
        "id": "deepseek-main",
        "provider": "openai_chat_completions_compatible",
        "preset": "deepseek",
        "quota": {
            "preset": "deepseek",
            "captured_at_unix": NOW - 45,
            "availability": "reported",
            "source": "active_api",
            "balance": { "kind": "reported", "amount": 110.0, "currency": "CNY" },
            "balances": [
                { "scope": "account", "currency": "CNY", "remaining": 110.0, "granted": 10.0, "topped_up": 100.0 },
                { "scope": "account", "currency": "USD", "remaining": 5.0, "granted": 0.0, "topped_up": 5.0 }
            ],
            "windows": [],
            "meta": { "is_available": true, "console_url": "https://platform.deepseek.com/usage" }
        }
    });
    let card = QuotaCardModel::from_account_json(&deepseek, NOW);
    assert_eq!(card.brief.as_deref(), Some("¥110.00 CNY · $5.00 USD"));
    assert_eq!(card.balances.len(), 2);
    assert_eq!(card.balances[0].label, "CNY balance");
    assert_eq!(
        card.balances[0].detail.as_deref(),
        Some("Granted ¥10.00 CNY · Topped up ¥100.00 CNY")
    );
    assert_eq!(card.balances[1].label, "USD balance");
    assert_eq!(card.balances[1].primary_value, "$5.00 USD left");
    assert_eq!(card.tone, QuotaTone::Neutral);

    let depleted = json!({
        "id": "deepseek-main",
        "provider": "openai_chat_completions_compatible",
        "preset": "deepseek",
        "quota": {
            "preset": "deepseek",
            "captured_at_unix": NOW - 10,
            "availability": "reported",
            "source": "active_api",
            "balance": { "kind": "reported", "amount": 0.0, "currency": "CNY" },
            "balances": [{ "scope": "account", "currency": "CNY", "remaining": 0.0 }],
            "windows": [],
            "meta": { "is_available": false }
        }
    });
    let depleted_card = QuotaCardModel::from_account_json(&depleted, NOW);
    assert_eq!(depleted_card.tone, QuotaTone::Alert);
    assert!(
        depleted_card
            .detail_note
            .as_deref()
            .is_some_and(|n| n.contains("unavailable"))
    );
}

#[test]
fn opencode_go_multi_window_reset_countdown_and_pace_calculation() {
    let opencode = json!({
        "id": "opencode_go-main",
        "provider": "openai_chat_completions_compatible",
        "preset": "opencode_go",
        "quota": {
            "preset": "opencode_go",
            "captured_at_unix": NOW - 15,
            "availability": "reported",
            "source": "active_api",
            "balance": { "kind": "unknown" },
            "windows": [
                {
                    "id": "5h",
                    "label": "5-hour rolling",
                    "unit": "percent",
                    "limit": 100.0,
                    "used": 35.0,
                    "remaining": 65.0,
                    "window_secs": 18000,
                    "resets_at_unix": NOW + 8040,
                    "source": "active_api"
                },
                {
                    "id": "7d",
                    "label": "Weekly",
                    "unit": "percent",
                    "limit": 100.0,
                    "used": 18.0,
                    "remaining": 82.0,
                    "window_secs": 604800,
                    "resets_at_unix": NOW + 345600,
                    "source": "active_api"
                },
                {
                    "id": "30d",
                    "label": "Monthly",
                    "unit": "percent",
                    "limit": 100.0,
                    "used": 12.0,
                    "remaining": 88.0,
                    "window_secs": 2592000,
                    "resets_at_unix": NOW + 1728000,
                    "source": "active_api"
                }
            ]
        }
    });
    let card = QuotaCardModel::from_account_json(&opencode, NOW);
    assert_eq!(
        card.brief.as_deref(),
        Some("5h 65% left (2h14m) · 7d 82% left")
    );
    assert_eq!(card.windows.len(), 3);
    assert_eq!(card.windows[0].label, "5-hour rolling");
    assert_eq!(
        card.windows[0].reset_text.as_deref(),
        Some("Resets in 2h 14m")
    );
    assert_eq!(card.windows[0].pace, Some(PaceStatus::Normal));
    assert_eq!(card.windows[1].reset_text.as_deref(), Some("Resets in 4d"));
    assert_eq!(card.tone, QuotaTone::Neutral);

    // At 50% elapsed of a 5h window:
    assert_eq!(
        compute_window_pace(0.40, 18_000, NOW + 9_000, NOW),
        Some(PaceStatus::Normal)
    );
    assert_eq!(
        compute_window_pace(0.65, 18_000, NOW + 9_000, NOW),
        Some(PaceStatus::Fast)
    );
    assert_eq!(
        compute_window_pace(0.80, 18_000, NOW + 9_000, NOW),
        Some(PaceStatus::Critical)
    );
    assert_eq!(compute_window_pace(0.50, 18_000, NOW - 10, NOW), None);
}

#[test]
fn commandcode_currency_windows_and_expired_passive_windows() {
    let cc = json!({
        "id": "commandcode-main",
        "provider": "openai_chat_completions_compatible",
        "preset": "commandcode",
        "quota": {
            "preset": "commandcode",
            "captured_at_unix": NOW - 20,
            "availability": "reported",
            "source": "active_api",
            "balance": { "kind": "reported", "amount": 25.0, "currency": "USD" },
            "balances": [
                { "scope": "account", "currency": "USD", "remaining": 25.0, "granted": 5.0, "topped_up": 20.0 }
            ],
            "windows": [
                {
                    "id": "5h",
                    "label": "5-hour window",
                    "unit": "currency",
                    "limit": 10.0,
                    "used": 4.0,
                    "remaining": 6.0,
                    "window_secs": 18000,
                    "resets_at_unix": NOW + 3600,
                    "source": "active_api"
                },
                {
                    "id": "requests",
                    "unit": "requests",
                    "limit": 100.0,
                    "remaining": 10.0,
                    "resets_at_unix": NOW - 5,
                    "source": "passive_headers"
                }
            ]
        }
    });
    let card = QuotaCardModel::from_account_json(&cc, NOW);
    assert_eq!(
        card.brief.as_deref(),
        Some("$25.00 left · 5h $6.00 left (1h)")
    );
    // Expired passive window is pruned; only active currency window remains.
    assert_eq!(card.windows.len(), 1);
    assert_eq!(card.windows[0].remaining_label, "$6.00 left");
    assert_eq!(
        card.windows[0].used_label.as_deref(),
        Some("$4.00 / $10.00")
    );
}

#[test]
fn chatgpt_option_a_plan_passive_headers_local_usage_and_limit_error() {
    let with_headers = json!({
        "id": "chatgpt-main",
        "provider": "chatgpt",
        "preset": "chatgpt",
        "quota": {
            "preset": "chatgpt",
            "captured_at_unix": NOW - 5,
            "availability": "reported",
            "source": "passive_headers",
            "balance": { "kind": "unknown" },
            "windows": [
                { "id": "5h", "unit": "percent", "limit": 100.0, "used": 20.0, "remaining": 80.0, "source": "passive_headers" }
            ],
            "meta": {
                "plan": "plus",
                "console_url": "https://chatgpt.com/codex/settings/usage"
            }
        }
    });
    let c1 = QuotaCardModel::from_account_json(&with_headers, NOW);
    assert_eq!(c1.brief.as_deref(), Some("Plus · 5h 80% left"));
    assert_eq!(c1.plan.as_deref(), Some("Plus"));
    assert!(!c1.supports_billing_key);
    assert!(c1.balances.is_empty());

    let local_only = json!({
        "id": "chatgpt-main",
        "provider": "chatgpt",
        "preset": "chatgpt",
        "quota": {
            "preset": "chatgpt",
            "captured_at_unix": null,
            "availability": "unknown",
            "source": "unsupported",
            "balance": { "kind": "unknown" },
            "windows": [],
            "meta": {
                "plan": "plus",
                "detail_code": "passive_headers_only",
                "console_url": "https://chatgpt.com/codex/settings/usage"
            },
            "local_usage": {
                "updated_at_unix": NOW - 60,
                "today": { "requests": 9, "input_tokens": 100000, "output_tokens": 24000, "cached_tokens": 12000 },
                "last_7d": { "requests": 40, "input_tokens": 450000, "output_tokens": 80000, "cached_tokens": 50000 },
                "last_30d": { "requests": 120, "input_tokens": 1200000, "output_tokens": 200000, "cached_tokens": 100000 }
            }
        }
    });
    let c2 = QuotaCardModel::from_account_json(&local_only, NOW);
    assert_eq!(c2.brief.as_deref(), Some("Plus · 124k tok today (local)"));
    assert!(
        c2.freshness.is_none(),
        "unprobed snapshot must not show bogus age"
    );
    assert!(c2.is_stale);
    assert_eq!(c2.local_usage.len(), 3);
    assert!(c2.balances.is_empty());

    let limit_hit = json!({
        "id": "chatgpt-main",
        "provider": "chatgpt",
        "quota": {
            "preset": "chatgpt",
            "captured_at_unix": NOW - 20,
            "availability": "unknown",
            "source": "passive_headers",
            "balance": { "kind": "unknown" },
            "windows": [],
            "meta": {
                "plan": "plus",
                "is_available": false,
                "detail_code": "subscription_sharing_usage_limit_exceeded"
            }
        }
    });
    let c3 = QuotaCardModel::from_account_json(&limit_hit, NOW);
    assert_eq!(c3.tone, QuotaTone::Alert);
    assert_eq!(
        c3.detail_note.as_deref(),
        Some("ChatGPT subscription usage limit reached.")
    );
    assert_eq!(c3.brief.as_deref(), Some("Plus · Limit reached"));

    let workplace_limit = json!({
        "id": "chatgpt-main",
        "provider": "chatgpt",
        "quota": {
            "preset": "chatgpt",
            "captured_at_unix": NOW - 20,
            "availability": "unknown",
            "source": "passive_headers",
            "balance": { "kind": "unknown" },
            "windows": [],
            "meta": {
                "plan": "team",
                "is_available": false,
                "detail_code": "subscription_sharing_workplace_individual_usage_limit_exceeded"
            }
        }
    });
    let c4 = QuotaCardModel::from_account_json(&workplace_limit, NOW);
    assert_eq!(c4.tone, QuotaTone::Alert);
    assert_eq!(
        c4.detail_note.as_deref(),
        Some("ChatGPT workplace subscription usage limit reached.")
    );
    assert_eq!(c4.brief.as_deref(), Some("Team · Limit reached"));
}

#[test]
fn openai_anthropic_vertex_typesafe_unsupported_states_and_https_url_validation() {
    let openai = json!({
        "id": "openai-main",
        "provider": "openai_responses",
        "preset": "openai",
        "supports_billing_key": true,
        "has_billing_key": false,
        "console_url": "https://platform.openai.com/usage",
        "quota": {
            "preset": "openai",
            "captured_at_unix": NOW - 90,
            "availability": "unknown",
            "source": "unsupported",
            "balance": { "kind": "unknown" },
            "windows": [],
            "meta": { "detail_code": "passive_headers_only" },
            "local_usage": {
                "updated_at_unix": NOW - 10,
                "today": { "requests": 5, "input_tokens": 70000, "output_tokens": 15000, "cached_tokens": 0, "known_cost_usd": 0.42 },
                "last_7d": { "requests": 5, "input_tokens": 70000, "output_tokens": 15000, "cached_tokens": 0, "known_cost_usd": 0.42 },
                "last_30d": { "requests": 5, "input_tokens": 70000, "output_tokens": 15000, "cached_tokens": 0, "known_cost_usd": 0.42 }
            }
        }
    });
    let oc = QuotaCardModel::from_account_json(&openai, NOW);
    assert_eq!(
        oc.brief.as_deref(),
        Some("No balance API · 85k tok today (local)")
    );
    assert!(oc.balances.is_empty(), "must never fabricate zero balance");
    assert!(oc.supports_billing_key);
    assert!(!oc.has_billing_key);
    assert_eq!(
        oc.console_url.as_deref(),
        Some("https://platform.openai.com/usage")
    );
    assert_eq!(oc.local_usage[0].cost.as_deref(), Some("$0.42"));

    let anthropic = json!({
        "id": "anthropic-main",
        "provider": "anthropic_messages",
        "supports_billing_key": true,
        "has_billing_key": true,
        "quota": {
            "preset": "openai",
            "captured_at_unix": NOW - 30,
            "availability": "reported",
            "source": "active_api",
            "balance": { "kind": "unknown" },
            "windows": [],
            "reported_spend": { "currency": "USD", "daily": 3.5, "monthly": 41.2 },
            "meta": { "console_url": "https://console.anthropic.com/settings/billing" }
        }
    });
    let ac = QuotaCardModel::from_account_json(&anthropic, NOW);
    assert!(ac.supports_billing_key && ac.has_billing_key);
    assert_eq!(ac.brief.as_deref(), Some("$3.50 today"));
    assert_eq!(ac.reported_spend.len(), 2);

    for (id, provider, preset) in [
        (
            "vertex-main",
            "google_gemini_generate_content",
            "vertex_gemini",
        ),
        ("typesafe-main", "typesafe_evaluation", "typesafe"),
    ] {
        let acc = json!({
            "id": id,
            "provider": provider,
            "preset": preset,
            "quota": {
                "preset": preset,
                "captured_at_unix": NOW - 50,
                "availability": "unknown",
                "source": "unsupported",
                "balance": { "kind": "unknown" },
                "windows": [],
                "meta": { "detail_code": "no_provider_api" }
            }
        });
        let model = QuotaCardModel::from_account_json(&acc, NOW);
        assert!(!model.supports_billing_key);
        assert!(model.balances.is_empty());
        assert_eq!(model.brief.as_deref(), Some("No balance API"));
    }

    assert_eq!(
        validate_https_console_url("https://openrouter.ai/settings/credits").as_deref(),
        Some("https://openrouter.ai/settings/credits")
    );
    assert!(validate_https_console_url("http://openrouter.ai/settings/credits").is_none());
    assert!(validate_https_console_url("javascript:alert(1)").is_none());
    assert!(validate_https_console_url("file:///etc/passwd").is_none());
    assert!(validate_https_console_url("https://user@evil.example/path").is_none());
    assert!(validate_https_console_url("https://evil.example/a b").is_none());
}

#[test]
fn maps_real_crates_llm_window_ids_and_enforces_exact_billing_origin() {
    // ChatGPT codex_primary / codex_secondary with window_secs
    let codex = json!({
        "preset": "chatgpt",
        "captured_at_unix": NOW - 5,
        "availability": "reported",
        "source": "passive_headers",
        "balance": { "kind": "unknown" },
        "windows": [
            {
                "id": "codex_primary",
                "unit": "percent",
                "limit": 100.0,
                "used": 35.0,
                "remaining": 65.0,
                "window_secs": 18000,
                "resets_at_unix": NOW + 8040,
                "source": "passive_headers"
            },
            {
                "id": "codex_secondary",
                "unit": "percent",
                "limit": 100.0,
                "used": 20.0,
                "remaining": 80.0,
                "window_secs": 604800,
                "resets_at_unix": NOW + 172800,
                "source": "passive_headers"
            }
        ],
        "meta": { "plan": "plus" }
    });
    assert_eq!(
        format_quota_brief(&codex, NOW).as_deref(),
        Some("Plus · 5h 65% left (2h14m) · 7d 80% left")
    );

    // Codex without window_secs falls back to primary/secondary
    let codex_no_secs = json!({
        "windows": [
            { "id": "codex_primary", "unit": "percent", "remaining": 70.0, "source": "passive_headers" },
            { "id": "codex_secondary", "unit": "percent", "remaining": 90.0, "source": "passive_headers" }
        ]
    });
    assert_eq!(
        format_quota_brief(&codex_no_secs, NOW).as_deref(),
        Some("primary 70% left · secondary 90% left")
    );

    // Anthropic unified + count passive headers
    let anthropic_unified = json!({
        "windows": [
            { "id": "anthropic_5h", "unit": "percent", "remaining": 58.0, "source": "passive_headers" },
            { "id": "anthropic_7d", "unit": "percent", "remaining": 84.0, "source": "passive_headers" }
        ]
    });
    assert_eq!(
        format_quota_brief(&anthropic_unified, NOW).as_deref(),
        Some("5h 58% left · 7d 84% left")
    );

    let anthropic_counts = json!({
        "windows": [
            { "id": "anthropic_requests", "unit": "requests", "remaining": 45.0, "source": "passive_headers" },
            { "id": "anthropic_tokens", "unit": "tokens", "limit": 100000.0, "remaining": 75000.0, "source": "passive_headers" }
        ]
    });
    assert_eq!(
        format_quota_brief(&anthropic_counts, NOW).as_deref(),
        Some("req 45 left · tok 75% left")
    );

    let anthropic_io = json!({
        "windows": [
            { "id": "anthropic_input_tokens", "unit": "tokens", "limit": 100000.0, "remaining": 80000.0, "source": "passive_headers" },
            { "id": "anthropic_output_tokens", "unit": "tokens", "limit": 50000.0, "remaining": 25000.0, "source": "passive_headers" }
        ]
    });
    assert_eq!(
        format_quota_brief(&anthropic_io, NOW).as_deref(),
        Some("in-tok 80% left · out-tok 50% left")
    );

    // OpenRouter free_model_daily_requests
    let openrouter_free = json!({
        "windows": [
            { "id": "free_model_daily_requests", "unit": "requests", "limit": 50.0, "remaining": 45.0, "source": "active_api" }
        ]
    });
    assert_eq!(
        format_quota_brief(&openrouter_free, NOW).as_deref(),
        Some("free/day 45 left")
    );

    // Exact-origin check rejects spoofed hosts, custom ports, and userinfo
    for (provider, base_url, expected) in [
        ("openai_responses", "https://api.openai.com/v1", true),
        ("openai_responses", "https://api.openai.com", true),
        (
            "openai_responses",
            "https://api.openai.com.evil.test/v1",
            false,
        ),
        ("openai_responses", "https://api.openai.com:8443/v1", false),
        ("openai_responses", "https://user@api.openai.com/v1", false),
        ("openai_responses", "http://api.openai.com/v1", false),
        ("anthropic_messages", "https://api.anthropic.com/v1", true),
        (
            "anthropic_messages",
            "https://api.anthropic.com.evil.test/v1",
            false,
        ),
        (
            "anthropic_messages",
            "https://api.anthropic.com:8443/v1",
            false,
        ),
        // Cross-provider mismatch is rejected too
        ("openai_responses", "https://api.anthropic.com/v1", false),
        ("anthropic_messages", "https://api.openai.com/v1", false),
    ] {
        let acc = json!({
            "id": "test-acct",
            "provider": provider,
            "base_url": base_url,
            "quota": { "availability": "unknown", "balance": { "kind": "unknown" }, "windows": [] }
        });
        let card = QuotaCardModel::from_account_json(&acc, NOW);
        assert_eq!(
            card.supports_billing_key, expected,
            "provider={provider} base_url={base_url}"
        );
    }
}

#[test]
fn merge_live_and_cached_preserves_fresher_active_balance_while_retaining_newer_passive_windows() {
    // Live Host snapshot has an older active balance ($50) whose captured_at_unix was
    // advanced by fresh passive headers (NOW - 2).
    let live = json!({
        "preset": "openrouter",
        "source": "active_api",
        "availability": "reported",
        "captured_at_unix": NOW - 2,
        "active_captured_at_unix": NOW - 300,
        "balance": { "kind": "reported", "amount": 50.0, "currency": "USD" },
        "balances": [
            { "scope": "account", "currency": "USD", "remaining": 50.0, "limit": 100.0, "used": 50.0 }
        ],
        "windows": [
            {
                "id": "requests",
                "unit": "requests",
                "limit": 500.0,
                "remaining": 480.0,
                "resets_at_unix": NOW + 60,
                "source": "passive_headers"
            }
        ]
    });
    // Cached CLI refresh captured a newer active balance ($41.20) at NOW - 10 without
    // the later passive header observation.
    let cached = json!({
        "preset": "openrouter",
        "source": "active_api",
        "availability": "reported",
        "captured_at_unix": NOW - 10,
        "active_captured_at_unix": NOW - 10,
        "balance": { "kind": "reported", "amount": 41.20, "currency": "USD" },
        "balances": [
            { "scope": "account", "currency": "USD", "remaining": 41.20, "limit": 100.0, "used": 58.80 }
        ],
        "windows": []
    });

    let merged = merge_live_and_cached_quota(&live, &cached, NOW);
    let card = QuotaCardModel::from_parts(
        "openrouter-main".into(),
        &merged,
        &Value::Null,
        None,
        false,
        false,
        NOW,
    );
    assert_eq!(card.balances[0].primary_value, "$41.20 left");
    assert_eq!(card.short_freshness.as_deref(), Some("10s ago"));
    assert!(
        card.windows.iter().any(|w| w.id == "requests"),
        "newer live passive window must survive active-timestamp merge: {:?}",
        card.windows
    );

    // A newer failed CLI probe (`availability = "unavailable"`, no `source`) must supersede
    // an older successful live active snapshot rather than silently keeping the stale balance.
    let newer_failure = json!({
        "preset": "openrouter",
        "availability": "unavailable",
        "captured_at_unix": NOW - 5,
        "balance": { "kind": "unknown" },
        "windows": []
    });
    let merged_fail = merge_live_and_cached_quota(&live, &newer_failure, NOW);
    let fail_card = QuotaCardModel::from_parts(
        "openrouter-main".into(),
        &merged_fail,
        &Value::Null,
        None,
        false,
        false,
        NOW,
    );
    assert_eq!(fail_card.availability, "unavailable");
    assert!(fail_card.balances.is_empty());
    assert_eq!(fail_card.tone, QuotaTone::Alert);

    // After a newer active CLI refresh (is_available = true), a later passive refusal
    // recorded on the live Host snapshot must survive the merge so Inspector surfaces
    // the refusal rather than keeping stale `is_available = true`.
    let live_with_refusal = json!({
        "preset": "openrouter",
        "source": "active_api",
        "availability": "reported",
        "captured_at_unix": NOW - 2,
        "active_captured_at_unix": NOW - 300,
        "refusal_captured_at_unix": NOW - 2,
        "balance": { "kind": "reported", "amount": 50.0, "currency": "USD" },
        "windows": [],
        "meta": {
            "is_available": false,
            "detail_code": "rate_limited"
        }
    });
    let cached_available = json!({
        "preset": "openrouter",
        "source": "active_api",
        "availability": "reported",
        "captured_at_unix": NOW - 10,
        "active_captured_at_unix": NOW - 10,
        "balance": { "kind": "reported", "amount": 41.20, "currency": "USD" },
        "balances": [
            { "scope": "account", "currency": "USD", "remaining": 41.20, "limit": 100.0, "used": 58.80 }
        ],
        "windows": [],
        "meta": {
            "is_available": true,
            "detail_code": "key_scope_only"
        }
    });
    let merged_refusal = merge_live_and_cached_quota(&live_with_refusal, &cached_available, NOW);
    let refusal_card = QuotaCardModel::from_parts(
        "openrouter-main".into(),
        &merged_refusal,
        &Value::Null,
        None,
        false,
        false,
        NOW,
    );
    assert_eq!(refusal_card.balances[0].primary_value, "$41.20 left");
    assert_eq!(refusal_card.tone, QuotaTone::Alert);
    assert_eq!(
        refusal_card.detail_note.as_deref(),
        Some("Upstream rate limit reached.")
    );
    assert_eq!(merged_refusal["refusal_captured_at_unix"], json!(NOW - 2));

    // Passive 402 refusal (is_available = false without detail_code) must also surface
    // over a cached neutral capability note such as `key_scope_only`.
    let live_402 = json!({
        "preset": "openrouter",
        "source": "active_api",
        "availability": "reported",
        "captured_at_unix": NOW - 2,
        "active_captured_at_unix": NOW - 300,
        "refusal_captured_at_unix": NOW - 2,
        "balance": { "kind": "reported", "amount": 50.0, "currency": "USD" },
        "windows": [],
        "meta": {
            "is_available": false,
            "detail_code": "key_scope_only"
        }
    });
    let merged_402 = merge_live_and_cached_quota(&live_402, &cached_available, NOW);
    let card_402 = QuotaCardModel::from_parts(
        "openrouter-main".into(),
        &merged_402,
        &Value::Null,
        None,
        false,
        false,
        NOW,
    );
    assert_eq!(card_402.tone, QuotaTone::Alert);
    assert_eq!(
        card_402.detail_note.as_deref(),
        Some("Account balance unavailable for requests.")
    );

    // An older refusal (refusal_captured_at_unix = NOW - 30) whose Host snapshot later
    // received healthy passive rate-limit headers (captured_at_unix = NOW - 2) must NOT
    // resurrect over a newer recovered CLI refresh (active_captured_at_unix = NOW - 10),
    // while still merging the fresher passive headers.
    let older_refusal_later_headers = json!({
        "preset": "openrouter",
        "source": "active_api",
        "availability": "reported",
        "captured_at_unix": NOW - 2,
        "active_captured_at_unix": NOW - 300,
        "refusal_captured_at_unix": NOW - 30,
        "balance": { "kind": "reported", "amount": 0.0, "currency": "USD" },
        "windows": [
            {
                "id": "requests",
                "unit": "requests",
                "limit": 500.0,
                "remaining": 495.0,
                "resets_at_unix": NOW + 60,
                "source": "passive_headers"
            }
        ],
        "meta": {
            "is_available": false,
            "detail_code": "credit_exhausted"
        }
    });
    let merged_recovered =
        merge_live_and_cached_quota(&older_refusal_later_headers, &cached_available, NOW);
    let recovered_card = QuotaCardModel::from_parts(
        "openrouter-main".into(),
        &merged_recovered,
        &Value::Null,
        None,
        false,
        false,
        NOW,
    );
    assert_eq!(recovered_card.tone, QuotaTone::Neutral);
    assert_eq!(merged_recovered["meta"]["is_available"], Value::Bool(true));
    assert_eq!(merged_recovered["meta"]["detail_code"], "key_scope_only");
    assert!(
        recovered_card.windows.iter().any(|w| w.id == "requests"),
        "fresher passive headers must still merge when stale refusal is ignored"
    );
}

#[test]
fn compact_window_selection_and_brief_promote_exhausted_third_window() {
    let opencode = json!({
        "id": "opencode_go-main",
        "provider": "openai_chat_completions_compatible",
        "preset": "opencode_go",
        "quota": {
            "preset": "opencode_go",
            "captured_at_unix": NOW - 15,
            "availability": "reported",
            "source": "active_api",
            "balance": { "kind": "none" },
            "windows": [
                {
                    "id": "rolling",
                    "label": "5h rolling",
                    "unit": "percent",
                    "limit": 100.0,
                    "used": 10.0,
                    "remaining": 90.0,
                    "resets_at_unix": NOW + 3600,
                    "source": "active_api"
                },
                {
                    "id": "weekly",
                    "label": "Weekly",
                    "unit": "percent",
                    "limit": 100.0,
                    "used": 20.0,
                    "remaining": 80.0,
                    "resets_at_unix": NOW + 86400,
                    "source": "active_api"
                },
                {
                    "id": "monthly",
                    "label": "Monthly",
                    "unit": "percent",
                    "limit": 100.0,
                    "used": 100.0,
                    "remaining": 0.0,
                    "resets_at_unix": NOW + 604800,
                    "source": "active_api"
                }
            ]
        }
    });

    let card = QuotaCardModel::from_account_json(&opencode, NOW);
    let compact = select_compact_windows(&card.windows, 2);
    assert_eq!(compact.len(), 2);
    assert_eq!(
        compact[0].id, "monthly",
        "exhausted 3rd window must be promoted first in compact Inspector view"
    );
    assert_eq!(compact[0].tone, QuotaTone::Alert);

    let brief = format_quota_brief(&opencode["quota"], NOW).expect("brief");
    assert!(
        brief.contains("0% left"),
        "exhausted 3rd window must surface in compact account brief: {brief}"
    );
}

#[test]
fn opencode_go_zero_fallback_wallet_stays_neutral_and_leads_with_windows() {
    let opencode = json!({
        "id": "opencode_go-main",
        "provider": "openai_chat_completions_compatible",
        "preset": "opencode_go",
        "quota": {
            "preset": "opencode_go",
            "captured_at_unix": NOW - 10,
            "availability": "reported",
            "source": "active_api",
            "balance": { "kind": "reported", "amount": 0.0, "currency": "USD" },
            "balances": [{ "scope": "account", "currency": "USD", "remaining": 0.0 }],
            "windows": [
                { "id": "rolling", "label": "Rolling 5h", "unit": "percent", "limit": 100.0, "used": 0.0, "remaining": 100.0, "window_secs": 18000, "resets_at_unix": NOW + 17940, "source": "active_api" },
                { "id": "weekly", "label": "Weekly", "unit": "percent", "limit": 100.0, "used": 1.0, "remaining": 99.0, "window_secs": 604800, "resets_at_unix": NOW + 334800, "source": "active_api" },
                { "id": "monthly", "label": "Monthly", "unit": "percent", "limit": 100.0, "used": 0.0, "remaining": 100.0, "window_secs": 2592000, "resets_at_unix": NOW + 946800, "source": "active_api" }
            ],
            "meta": { "console_url": "https://opencode.ai/console" }
        }
    });
    let card = QuotaCardModel::from_account_json(&opencode, NOW);
    assert_eq!(card.tone, QuotaTone::Neutral);
    assert_eq!(card.balances.len(), 1);
    assert_eq!(card.balances[0].primary_value, "$0.00 left");
    assert_eq!(card.balances[0].tone, QuotaTone::Neutral);
    assert_eq!(
        card.brief.as_deref(),
        Some("5h 100% left (4h59m) · 7d 99% left")
    );
    let compact = select_compact_windows(&card.windows, 2);
    assert_eq!(compact[0].id, "rolling");
    assert_eq!(compact[1].id, "weekly");

    let mut unavailable = opencode;
    unavailable["quota"]["meta"]["is_available"] = json!(false);
    assert_eq!(
        QuotaCardModel::from_account_json(&unavailable, NOW).tone,
        QuotaTone::Alert
    );

    let balance_only = json!({
        "id": "openrouter-empty",
        "provider": "openrouter",
        "preset": "openrouter",
        "quota": {
            "preset": "openrouter",
            "captured_at_unix": NOW - 10,
            "availability": "reported",
            "source": "active_api",
            "balance": { "kind": "reported", "amount": 0.0, "currency": "USD" },
            "balances": [{ "scope": "account", "currency": "USD", "remaining": 0.0 }],
            "windows": [{ "id": "free_model_daily_requests", "unit": "requests", "limit": 1000.0, "remaining": 1000.0, "source": "active_api" }]
        }
    });
    let empty_card = QuotaCardModel::from_account_json(&balance_only, NOW);
    assert_eq!(empty_card.tone, QuotaTone::Alert);
    assert_eq!(empty_card.balances[0].tone, QuotaTone::Alert);
    assert_eq!(
        empty_card.brief.as_deref(),
        Some("$0.00 left · free/day 1000 left")
    );
    let mut no_windows = balance_only;
    no_windows["quota"]["windows"] = json!([]);
    let plain_empty = QuotaCardModel::from_account_json(&no_windows, NOW);
    assert_eq!(plain_empty.tone, QuotaTone::Alert);
    assert_eq!(plain_empty.brief.as_deref(), Some("$0.00 left"));
}

#[test]
fn commandcode_currency_window_rounds_high_precision_floats_to_two_decimals() {
    let cc = json!({
        "id": "commandcode-main",
        "provider": "openai_chat_completions_compatible",
        "preset": "commandcode",
        "quota": {
            "preset": "commandcode",
            "captured_at_unix": NOW - 10,
            "availability": "reported",
            "source": "active_api",
            "balance": { "kind": "reported", "amount": 62.74, "currency": "USD" },
            "windows": [
                { "id": "5h", "label": "5-hour window", "unit": "currency", "limit": 14.0, "used": 0.0, "remaining": 14.0, "window_secs": 18000, "source": "active_api" },
                { "id": "7d", "label": "Weekly window", "unit": "currency", "limit": 35.0, "used": 7.2586825542, "remaining": 27.7413174458, "window_secs": 604800, "resets_at_unix": NOW + 43920, "source": "active_api" }
            ]
        }
    });
    let card = QuotaCardModel::from_account_json(&cc, NOW);
    let brief = card.brief.as_deref().expect("brief");
    assert_eq!(
        brief,
        "$62.74 left · 5h $14.00 left · 7d $27.74 left (12h12m)"
    );
    assert!(!brief.contains("27.7413"));
    assert_eq!(card.windows[1].remaining_label, "$27.74 left");
    assert_eq!(
        card.windows[1].used_label.as_deref(),
        Some("$7.26 / $35.00")
    );
}
