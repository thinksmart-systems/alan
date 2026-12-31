use super::store::{CooldownRecord, RoutingStore};
use super::*;
use alan_service_manager::{AffinityDoc, ConnectionProfile, PoolAffinityDoc, PoolCandidate};
use std::collections::BTreeMap;

fn profile(provider: alan_agent_engine::LlmProvider) -> ConnectionProfile {
    let now = chrono::Utc::now();
    ConnectionProfile {
        provider,
        label: None,
        credential_id: None,
        created_at: now,
        updated_at: now,
        source: "managed".to_string(),
        settings: std::collections::BTreeMap::new(),
    }
}

fn fixture() -> (tempfile::TempDir, RoutingStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = RoutingStore::at(dir.path().join("connections"));
    std::fs::create_dir_all(store.accounts_dir()).unwrap();
    std::fs::create_dir_all(store.pools_dir()).unwrap();
    (dir, store)
}

#[test]
fn roles_document_round_trips_and_rejects_unknown_roles() {
    let (_dir, store) = fixture();
    std::fs::write(store.root.join("roles.toml"), "version = 1\n").unwrap();
    store
        .set_role(
            "system1",
            Some(RoleTarget {
                target: "pools/coding".into(),
                reasoning_effort: None,
            }),
        )
        .unwrap();
    store
        .set_role(
            "default",
            Some(RoleTarget {
                target: "pools/other".into(),
                reasoning_effort: None,
            }),
        )
        .unwrap();
    store.set_role("default", None).unwrap();
    let loaded = store.read_roles().unwrap();
    assert_eq!(loaded.system1.unwrap().target, "pools/coding");
    assert!(loaded.default.is_none());
    assert!(store.set_role("unknown", None).is_err());
}

#[test]
fn affinity_document_persists_pin_and_sticky() {
    let (_dir, store) = fixture();
    let mut affinity = AffinityDoc {
        version: 1,
        ..Default::default()
    };
    affinity.pools.insert(
        "coding".into(),
        PoolAffinityDoc {
            pin: Some("acc1".into()),
            sticky: Some("acc2".into()),
            updated_by: Some("alan pool pin".into()),
        },
    );
    store.edit_affinity(|stored| *stored = affinity).unwrap();
    let text = std::fs::read_to_string(store.affinity_path()).unwrap();
    assert!(text.contains("\"pin\": \"acc1\""));
    assert!(text.contains("\"pools\""));
    let loaded = store.read_affinity();
    assert_eq!(loaded.pools["coding"].pin.as_deref(), Some("acc1"));
    assert_eq!(loaded.pools["coding"].sticky.as_deref(), Some("acc2"));
}

#[test]
fn role_target_requires_existing_account_or_pool_shape() {
    let (_dir, store) = fixture();
    std::fs::write(
        store.accounts_dir().join("acc1.toml"),
        toml::to_string_pretty(&store::AccountDoc {
            version: 1,
            id: "acc1".into(),
            profile: profile(alan_agent_engine::LlmProvider::OpenAiResponses),
            credential: None,
        })
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        store.pools_dir().join("coding.toml"),
        toml::to_string_pretty(&PoolFile {
            version: 1,
            id: "coding".into(),
            strategy: "ordered".into(),
            candidates: vec![PoolCandidate {
                account: "acc1".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            }],
            cross_model_fallback: false,
        })
        .unwrap(),
    )
    .unwrap();

    assert!(validate_role_target(&store, "accounts/acc1/call/gpt-5.4").is_ok());
    let raw = "accounts/acc1/call/vendor/model%2F";
    let canonical = validate_role_target(&store, raw).unwrap();
    assert_eq!(canonical, "accounts/acc1/call/vendor%2Fmodel%252F");
    assert_eq!(validate_role_target(&store, &canonical).unwrap(), canonical);
    assert!(validate_role_target(&store, "pools/coding").is_ok());
    assert!(validate_role_target(&store, "accounts/missing/call/gpt-5.4").is_err());
    assert!(validate_role_target(&store, "pools/missing").is_err());
    assert!(validate_role_target(&store, "accounts/acc1").is_err());
    assert!(validate_role_target(&store, "pools/coding/extra").is_err());
    assert!(validate_role_target(&store, "profiles/acc1").is_err());
}

#[test]
fn cooldown_records_round_trip_and_select_known_ids() {
    let (_dir, store) = fixture();
    let mut records = store::CooldownRecords::new();
    records.insert(
        "acc1".into(),
        CooldownRecord {
            kind: "rate_limited".into(),
            until_unix: 1_900_000_000,
            reason: "429".into(),
        },
    );
    store.write_cooldowns(&records).unwrap();
    let loaded = store.read_cooldowns();
    assert_eq!(loaded["acc1"].kind, "rate_limited");
    assert_eq!(
        selected_ids(None, loaded.keys().cloned().collect()),
        vec!["acc1"]
    );
    assert_eq!(selected_ids(Some("acc2".into()), Vec::new()), vec!["acc2"]);
}

#[test]
fn malformed_account_documents_are_skipped_not_fatal() {
    let (_dir, store) = fixture();
    std::fs::write(store.accounts_dir().join("broken.toml"), "not toml").unwrap();
    std::fs::write(
        store.accounts_dir().join("acc1.toml"),
        toml::to_string_pretty(&store::AccountDoc {
            version: 1,
            id: "acc1".into(),
            profile: profile(alan_agent_engine::LlmProvider::OpenRouter),
            credential: None,
        })
        .unwrap(),
    )
    .unwrap();
    let accounts = store.read_accounts().unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].id, "acc1");
}

#[test]
fn quota_fields_keep_unknown_values_and_format_small_reported_balances() {
    let unknown = serde_json::json!({
        "availability": "unknown",
        "windows": [],
        "balance": {"kind": "unknown"}
    });
    assert_eq!(quota_list_fields(None), "quota=unknown");
    assert_eq!(
        quota_list_fields(Some(&unknown)),
        "quota=unknown | balance=unknown"
    );
    let reported = serde_json::json!({
        "availability": "reported",
        "windows": [
            {"id": "weekly", "unit": "percent", "limit": 100, "used": 20},
            {"id": "monthly", "unit": "tokens"}
        ],
        "balance": {"kind": "reported", "amount": 0.004, "currency": "USD"}
    });
    assert_eq!(quota_balance(&reported).as_deref(), Some("$0.004 USD"));
    assert_eq!(
        quota_list_fields(Some(&reported)),
        "quota=reported | balance=$0.004 USD | windows=weekly 80 percent, monthly unknown tokens"
    );
}

#[test]
fn removing_opencode_account_removes_only_its_unshared_managed_grant() {
    use alan_auth::{AuthStorage, StoredOpencodeAuth};
    use alan_service_manager::{ConnectionCredential, ConnectionsFile, default_credential_backend};

    let dir = tempfile::tempdir().unwrap();
    let store = RoutingStore::at(dir.path().join("connections"));
    let provider = LlmProvider::OpenAiChatCompletionsCompatible;
    let kind = CredentialKind::ManagedOauth;
    let grant = StoredOpencodeAuth {
        access_token: "access-test".into(),
        refresh_token: "refresh-test".into(),
        expires_at: None,
        client_id: "opencode-cli".into(),
        console_url: "https://opencode.ai/console".into(),
        org_id: None,
        email: None,
        last_refresh_at: None,
    };
    let host = alan_os_host::HostStorePaths::from_root(dir.path().join("host").as_path()).unwrap();
    let auth = AuthStorage::new(host.managed_auth.clone()).unwrap();
    let mut metadata = ConnectionsFile::default();
    for (id, slot) in [
        ("go-main", "go-grant"),
        ("go-shared", "go-grant"),
        ("go-other", "other-grant"),
    ] {
        let mut account = profile(provider);
        account.credential_id = Some(slot.into());
        account.settings = BTreeMap::from([
            ("preset".into(), "opencode_go".into()),
            ("base_url".into(), "https://opencode.ai/zen/go/v1".into()),
            ("model".into(), "kimi-k3".into()),
        ]);
        metadata.profiles.insert(id.into(), account);
        metadata.credentials.insert(
            slot.into(),
            ConnectionCredential {
                kind,
                provider_family: provider,
                label: "OpenCode OAuth".into(),
                backend: default_credential_backend(kind).into(),
            },
        );
        auth.upsert_opencode_auth(slot, grant.clone()).unwrap();
    }
    alan_service_manager::ConnectionService::open(&store.bindings).unwrap();
    metadata
        .save_to_path(&store.bindings.metadata_path)
        .unwrap();

    assert!(!remove_account(&store, &host, "go-main").unwrap());
    assert_eq!(auth.opencode_auth("go-grant").unwrap(), Some(grant.clone()));
    assert!(remove_account(&store, &host, "go-shared").unwrap());
    assert_eq!(auth.opencode_auth("go-grant").unwrap(), None);
    assert_eq!(auth.opencode_auth("other-grant").unwrap(), Some(grant));
}

#[test]
fn account_credential_state_reports_none_for_no_auth_endpoints() {
    use alan_agent_engine::LlmProvider;
    let mut local = profile(LlmProvider::OpenAiChatCompletionsCompatible);
    local
        .settings
        .insert("base_url".into(), "http://127.0.0.1:11434/v1".into());
    assert_eq!(credential_state(&local), "none");

    let mut remote = profile(LlmProvider::OpenAiChatCompletionsCompatible);
    remote
        .settings
        .insert("base_url".into(), "https://api.example.com/v1".into());
    assert_eq!(credential_state(&remote), "unset");

    remote.credential_id = Some("remote".into());
    assert_eq!(credential_state(&remote), "configured");

    let mut vertex = profile(LlmProvider::GoogleGeminiGenerateContent);
    assert_eq!(
        crate::cli::custom_endpoint::credential_state_with_adc(&vertex, true),
        "configured"
    );
    assert_eq!(
        crate::cli::custom_endpoint::credential_state_with_adc(&vertex, false),
        "unset"
    );
    vertex
        .settings
        .insert("base_url".into(), "https://proxy.example.com/v1".into());
    assert_eq!(
        crate::cli::custom_endpoint::credential_state_with_adc(&vertex, true),
        "unset"
    );
}

#[test]
fn quota_relative_reset_and_freshness_never_emit_raw_unix_timestamps() {
    let now = 1_767_080_000;
    assert_eq!(quota_view::format_relative_reset(now - 5, now), "now");
    assert_eq!(quota_view::format_relative_reset(now + 45, now), "in 45s");
    assert_eq!(
        quota_view::format_relative_reset(now + 2 * 60 + 15, now),
        "in 2m 15s"
    );
    assert_eq!(
        quota_view::format_relative_reset(now + 12 * 60 + 30, now),
        "in 12m"
    );
    assert_eq!(
        quota_view::format_relative_reset(now + 2 * 3_600 + 14 * 60, now),
        "in 2h 14m"
    );
    assert_eq!(
        quota_view::format_relative_reset(now + 4 * 86_400 + 3 * 3_600, now),
        "in 4d 3h"
    );

    assert_eq!(quota_view::format_freshness(None, now), "not probed");
    assert_eq!(quota_view::format_freshness(Some(0), now), "not probed");
    assert_eq!(quota_view::format_freshness(Some(now - 2), now), "just now");
    assert_eq!(quota_view::format_freshness(Some(now - 42), now), "42s ago");
    assert_eq!(quota_view::format_freshness(Some(now - 125), now), "2m ago");
    assert_eq!(
        quota_view::format_freshness(Some(now - 7_200), now),
        "2h ago"
    );
    assert_eq!(
        quota_view::format_freshness(Some(now - 172_800), now),
        "2d ago"
    );
}

#[test]
fn enrich_account_quota_overlays_local_usage_chatgpt_plan_and_console_before_first_probe() {
    let dir = tempfile::tempdir().unwrap();
    let auth_path = dir.path().join("auth.json");
    std::fs::write(
        &auth_path,
        serde_json::json!({
            "version": 2,
            "chatgpt_accounts": {
                "chatgpt-main": {
                    "access_token": "SECRET_TOKEN_NEVER_EXPOSED",
                    "plan_type": "plus",
                    "email": "hidden@example.com"
                }
            }
        })
        .to_string(),
    )
    .unwrap();

    let now = 1_781_524_800;
    let mut ledger = alan_service_manager::UsageLedgerDoc::default();
    ledger.record_entry_at("chatgpt-main", now - 60, 3, 12_000, 3_000, 1_000, None, now);

    let mut chatgpt = profile(LlmProvider::Chatgpt);
    chatgpt.credential_id = Some("chatgpt-main".into());

    let enriched = quota_view::enrich_account_quota_json(
        "chatgpt-main",
        &chatgpt,
        None,
        &ledger,
        Some(&auth_path),
        now,
    );
    assert!(enriched["captured_at_unix"].is_null());
    assert_eq!(enriched["availability"], "unknown");
    assert_eq!(enriched["meta"]["plan"], "plus");
    assert_eq!(
        enriched["meta"]["console_url"],
        "https://chatgpt.com/settings/usage"
    );
    assert_eq!(enriched["meta"]["detail_code"], "passive_headers_only");
    assert_eq!(enriched["local_usage"]["today"]["requests"], 3);
    assert!(
        enriched["local_usage"]["today"]
            .get("known_cost_usd")
            .is_none()
    );

    // When all ledger buckets have aged out (> 30 days), stale cached local_usage is cleared.
    let stale_cached = serde_json::json!({
        "preset": "chatgpt",
        "captured_at_unix": now - 60,
        "availability": "unknown",
        "windows": [],
        "balance": {"kind": "unknown"},
        "local_usage": {
            "today": {"requests": 9, "input_tokens": 900, "output_tokens": 90, "cached_tokens": 0},
            "last_7d": {"requests": 9, "input_tokens": 900, "output_tokens": 90, "cached_tokens": 0},
            "last_30d": {"requests": 9, "input_tokens": 900, "output_tokens": 90, "cached_tokens": 0},
            "updated_at_unix": now - 31 * 86_400
        }
    });
    let cleared = quota_view::enrich_account_quota_json(
        "chatgpt-main",
        &chatgpt,
        Some(&stale_cached),
        &ledger,
        Some(&auth_path),
        now + 35 * 86_400,
    );
    assert!(
        cleared.get("local_usage").is_none(),
        "expired ledger buckets must clear stale cached local_usage"
    );

    let serialized = enriched.to_string();
    assert!(!serialized.contains("SECRET_TOKEN_NEVER_EXPOSED"));
    assert!(!serialized.contains("hidden@example.com"));

    // Custom proxy on OpenAI profile withholds official OpenAI console URL.
    let mut proxy_openai = profile(LlmProvider::OpenAiResponses);
    proxy_openai
        .settings
        .insert("base_url".into(), "https://proxy.example.com/v1".into());
    assert_eq!(quota_view::profile_console_url(&proxy_openai), None);

    // Moonshot & SiliconFlow custom hosts resolve official billing console URLs strictly over HTTPS origin.
    let mut moonshot = profile(LlmProvider::OpenAiChatCompletionsCompatible);
    moonshot
        .settings
        .insert("base_url".into(), "https://api.moonshot.ai/v1".into());
    assert_eq!(
        quota_view::profile_console_url(&moonshot),
        Some("https://platform.moonshot.ai/console/account")
    );
    for bad_url in [
        "http://api.moonshot.ai/v1",
        "https://api.moonshot.ai:8443/v1",
        "http://api.anthropic.com/v1",
        "https://api.anthropic.com:8443/v1",
        "https://api.siliconflow.cn.evil.test/v1",
    ] {
        let mut bad = profile(LlmProvider::OpenAiChatCompletionsCompatible);
        bad.settings.insert("base_url".into(), bad_url.into());
        assert_eq!(
            quota_view::profile_console_url(&bad),
            None,
            "non-canonical origin must not map to official console URL: {bad_url}"
        );
    }
}

#[test]
fn cli_filters_expired_passive_windows_and_explains_workplace_chatgpt_limit() {
    let now = 1_781_524_800;
    let snap = serde_json::json!({
        "availability": "reported",
        "source": "passive_headers",
        "balance": {"kind": "unknown"},
        "windows": [
            {"id": "requests", "unit": "requests", "remaining": 0.0, "resets_at_unix": now - 30, "source": "passive_headers"},
            {"id": "5h", "unit": "percent", "remaining": 80.0, "resets_at_unix": now - 30, "source": "active_api"}
        ],
        "meta": {"detail_code": "subscription_sharing_workplace_individual_usage_limit_exceeded"}
    });
    let list = quota_view::quota_list_fields_at(Some(&snap), now);
    assert!(!list.contains("requests 0"), "{list}");
    assert!(list.contains("5h 80 percent"), "{list}");

    let detail =
        quota_view::format_quota_detail_lines("chatgpt-work", None, Some(&snap), None, now)
            .join("\n");
    assert!(!detail.contains("window requests"), "{detail}");
    assert!(detail.contains("window 5h"), "{detail}");
    assert!(
        detail.contains("ChatGPT subscription usage limit reached"),
        "{detail}"
    );
}

#[test]
fn quota_detail_lines_render_multi_currency_windows_spend_local_usage_and_relative_resets() {
    let now = 1_781_524_800;
    let resets = now + 2 * 3_600 + 14 * 60;
    let mut ds = profile(LlmProvider::OpenAiChatCompletionsCompatible);
    ds.settings.insert("preset".into(), "deepseek".into());
    let snap = serde_json::json!({
        "preset": "deepseek",
        "captured_at_unix": now - 120,
        "availability": "reported",
        "source": "active_api",
        "balance": {"kind": "reported", "amount": 110.0, "currency": "CNY"},
        "balances": [
            {"scope": "account", "currency": "CNY", "remaining": 110.0, "granted": 10.0, "topped_up": 100.0},
            {"scope": "account", "currency": "USD", "remaining": 5.0, "granted": 0.0, "topped_up": 5.0}
        ],
        "windows": [
            {"id": "5h", "label": "5-hour rolling", "unit": "percent", "limit": 100.0, "used": 32.0, "remaining": 68.0, "resets_at_unix": resets, "source": "active_api"}
        ],
        "reported_spend": {"currency": "USD", "daily": 1.25, "weekly": 8.40, "monthly": 24.10},
        "meta": {"plan": "pro", "is_available": true, "console_url": "https://platform.deepseek.com/usage"},
        "local_usage": {
            "updated_at_unix": now,
            "today": {"requests": 5, "input_tokens": 10000, "output_tokens": 2000, "cached_tokens": 0, "known_cost_usd": 0.08},
            "last_7d": {"requests": 20, "input_tokens": 40000, "output_tokens": 8000, "cached_tokens": 0},
            "last_30d": {"requests": 80, "input_tokens": 160000, "output_tokens": 32000, "cached_tokens": 0, "known_cost_usd": 0.90}
        }
    });

    let rendered =
        quota_view::format_quota_detail_lines("ds-main", Some(&ds), Some(&snap), None, now)
            .join("\n");
    for expected in [
        "ds-main: quota reported [deepseek · plan=pro] | source=live | updated=2m ago",
        "balance: ¥110.00 CNY",
        "balance (account): remaining=¥110.00 CNY, granted=¥10.00 CNY, topped_up=¥100.00 CNY",
        "balance (account): remaining=$5.00 USD",
        "window 5h (5-hour rolling): remaining=68 used=32 limit=100 unit=percent reset=in 2h 14m source=live",
        "reported_spend: daily=$1.25 USD, weekly=$8.40 USD, monthly=$24.10 USD",
        "local_usage (local): today=5 req / 12.0k tok ($0.08) | 7d=20 req / 48.0k tok | 30d=80 req / 192k tok ($0.90)",
        "console: https://platform.deepseek.com/usage",
    ] {
        assert!(
            rendered.contains(expected),
            "missing `{expected}` in:\n{rendered}"
        );
    }
    assert!(
        !rendered.contains(&resets.to_string()),
        "raw Unix timestamp must never appear in CLI output:\n{rendered}"
    );
}

#[test]
fn cli_formats_currency_windows_to_two_decimals_and_keeps_tiny_precision() {
    let now = 1_781_524_800;
    let resets_7d = now + 12 * 3_600 + 12 * 60;
    let mut cc = profile(LlmProvider::OpenAiChatCompletionsCompatible);
    cc.settings.insert("preset".into(), "commandcode".into());
    let snap = serde_json::json!({
        "preset": "commandcode",
        "captured_at_unix": now - 30,
        "availability": "reported",
        "source": "active_api",
        "balance": {"kind": "reported", "amount": 62.74, "currency": "USD"},
        "balances": [
            {"scope": "account", "currency": "USD", "remaining": 62.74, "granted": 0.0, "topped_up": 0.0}
        ],
        "windows": [
            {"id": "5h", "unit": "currency", "limit": 14.0, "used": 0.0, "remaining": 14.0, "source": "active_api"},
            {"id": "7d", "unit": "currency", "limit": 35.0, "used": 7.2586825542, "remaining": 27.7413174458, "resets_at_unix": resets_7d, "source": "active_api"},
            {"id": "derived", "unit": "currency", "limit": 35.0, "used": 7.2586825542, "source": "active_api"},
            {"id": "micro", "unit": "currency", "limit": 0.01, "used": 0.006, "remaining": 0.004, "source": "active_api"}
        ],
        "meta": {"console_url": "https://commandcode.ai/billing"}
    });

    let detail = quota_view::format_quota_detail_lines(
        "commandcode-main",
        Some(&cc),
        Some(&snap),
        None,
        now,
    )
    .join("\n");
    for expected in [
        "window 5h: remaining=14.00 used=0.00 limit=14.00 unit=currency reset=unknown source=live",
        "window 7d: remaining=27.74 used=7.26 limit=35.00 unit=currency reset=in 12h 12m source=live",
        "window derived: remaining=27.74 used=7.26 limit=35.00 unit=currency reset=unknown source=live",
        "window micro: remaining=0.004 used=0.006 limit=0.01 unit=currency reset=unknown source=live",
    ] {
        assert!(
            detail.contains(expected),
            "missing `{expected}` in:\n{detail}"
        );
    }
    assert!(
        !detail.contains("27.7413174458") && !detail.contains("7.2586825542"),
        "10-decimal currency precision must not leak into CLI output:\n{detail}"
    );

    let list = quota_view::quota_list_fields_at(Some(&snap), now);
    assert!(list.contains("5h 14.00 currency"), "{list}");
    assert!(list.contains("7d 27.74 currency (in 12h 12m)"), "{list}");
    assert!(!list.contains("27.7413174458"), "{list}");
}

#[test]
fn cli_opencode_go_zero_fallback_wallet_leads_list_with_windows_and_keeps_neutral_detail() {
    let now = 1_781_524_800;
    let mut go = profile(LlmProvider::OpenAiChatCompletionsCompatible);
    go.settings.insert("preset".into(), "opencode_go".into());
    let snap = serde_json::json!({
        "preset": "opencode_go",
        "captured_at_unix": now - 10,
        "availability": "reported",
        "source": "active_api",
        "balance": {"kind": "reported", "amount": 0.0, "currency": "USD"},
        "balances": [
            {"scope": "account", "currency": "USD", "remaining": 0.0}
        ],
        "windows": [
            {"id": "rolling", "label": "Rolling 5h", "unit": "percent", "limit": 100.0, "used": 0.0, "remaining": 100.0, "window_secs": 18000, "resets_at_unix": now + 4 * 3600 + 59 * 60, "source": "active_api"},
            {"id": "weekly", "label": "Weekly", "unit": "percent", "limit": 100.0, "used": 1.0, "remaining": 99.0, "window_secs": 604800, "resets_at_unix": now + 3 * 86400 + 21 * 3600, "source": "active_api"},
            {"id": "monthly", "label": "Monthly", "unit": "percent", "limit": 100.0, "used": 0.0, "remaining": 100.0, "window_secs": 2592000, "resets_at_unix": now + 10 * 86400 + 23 * 3600, "source": "active_api"}
        ],
        "meta": {"console_url": "https://opencode.ai/console"}
    });

    let list = quota_view::quota_list_fields_at(Some(&snap), now);
    let win_idx = list.find("windows=").expect("windows field in CLI list");
    let bal_idx = list
        .find("balance=$0.00 USD")
        .expect("neutral balance field");
    assert!(
        win_idx < bal_idx,
        "healthy active windows should precede $0.00 fallback wallet in CLI list: {list}"
    );

    let detail = quota_view::format_quota_detail_lines(
        "opencode_go-main",
        Some(&go),
        Some(&snap),
        None,
        now,
    )
    .join("\n");
    assert!(detail.contains("balance: $0.00 USD"), "{detail}");
    assert!(
        detail.contains("window rolling (Rolling 5h): remaining=100"),
        "{detail}"
    );
    assert!(
        detail.contains("window weekly (Weekly): remaining=99"),
        "{detail}"
    );
    assert!(
        detail.contains("window monthly (Monthly): remaining=100"),
        "{detail}"
    );

    // Auxiliary OpenRouter `free_model_daily_requests` must NOT push `$0.00` behind windows.
    let openrouter_zero = serde_json::json!({
        "preset": "openrouter",
        "captured_at_unix": now - 10,
        "availability": "reported",
        "source": "active_api",
        "balance": {"kind": "reported", "amount": 0.0, "currency": "USD"},
        "windows": [
            {"id": "free_model_daily_requests", "unit": "requests", "limit": 1000.0, "remaining": 1000.0, "source": "active_api"}
        ]
    });
    let or_list = quota_view::quota_list_fields_at(Some(&openrouter_zero), now);
    let or_bal = or_list.find("balance=$0.00 USD").expect("balance in list");
    let or_win = or_list.find("windows=").expect("windows in list");
    assert!(or_bal < or_win, "{or_list}");
}
