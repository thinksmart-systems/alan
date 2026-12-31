#![allow(clippy::expect_used, reason = "integration test helpers")]
#![cfg_attr(test, allow(clippy::unwrap_used, reason = "test fixtures fail fast"))]

//! Behavior-driven tests for `LlmFs` passive/active quota merge, local usage
//! metering, SWR ctl commands, and multi-unit pool quota ranking.

use std::time::Duration;

use alan_ap::{Fid, FileServer, OpenMode};
use alan_llm::quota::{
    AccountQuotaMeta, AccountQuotaSnapshot, BalanceBreakdown, BalanceInfo, BalanceScope,
    LocalUsageSummary, PassiveQuotaSignal, QuotaAvailability, QuotaSource, QuotaUnit, QuotaWindow,
    RateLimitHeaders, ReportedSpend, UsageTotals, unix_timestamp,
};
use alan_llm::routing::{ProtocolDriver, ProviderPreset};
use alan_llm::{GenerationResponse, LlmProvider, MockLlmProvider, TokenUsage};
use alan_llmfs::{Candidate, ConnectionProfile, LlmFs, PoolRules, PoolStrategy, RuntimeCommand};

async fn read_json(fs: &impl FileServer, path: &[&str], fid: Fid) -> serde_json::Value {
    let names: Vec<String> = path.iter().map(|s| s.to_string()).collect();
    fs.walk(Fid::ROOT, fid, &names).await.unwrap();
    fs.open(fid, OpenMode::Read).await.unwrap();
    let bytes = fs.read(fid, 0, 65_536).await.unwrap();
    fs.clunk(fid).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn write_ctl(fs: &impl FileServer, path: &[&str], fid: Fid, data: &[u8]) {
    let names: Vec<String> = path.iter().map(|s| s.to_string()).collect();
    fs.walk(Fid::ROOT, fid, &names).await.unwrap();
    fs.open(fid, OpenMode::Write).await.unwrap();
    fs.write(fid, 0, data).await.unwrap();
    fs.clunk(fid).await.unwrap();
}

async fn read_events(fs: &LlmFs, fid: Fid) -> Vec<serde_json::Value> {
    fs.walk(Fid::ROOT, fid, &["events".into()]).await.unwrap();
    fs.open(fid, OpenMode::Read).await.unwrap();
    let bytes = fs.read(fid, 0, 65_536).await.unwrap();
    fs.clunk(fid).await.unwrap();
    String::from_utf8(bytes)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

#[tokio::test]
async fn passive_and_active_quota_merge_without_clobbering_and_bump_qid() {
    let fs = LlmFs::new();
    fs.register_account(
        "or-main",
        Some(ProviderPreset::OpenRouter),
        Some(ProtocolDriver::OpenAiChat),
        Some("https://openrouter.ai/api/v1".into()),
        Some("or-cred".into()),
        Vec::new(),
    );

    let quota_path = ["accounts", "or-main", "quota"].map(str::to_owned);
    fs.walk(Fid::ROOT, Fid::new(1), &quota_path).await.unwrap();
    let initial_version = fs.stat(Fid::new(1)).await.unwrap().qid.version;

    // 1. Active probe sets balance, breakdown, reported_spend, and active window.
    let now = unix_timestamp();
    let mut active = AccountQuotaSnapshot::reported(
        ProviderPreset::OpenRouter,
        vec![QuotaWindow {
            label: Some("Free daily".into()),
            unit: QuotaUnit::Requests,
            limit: Some(50.0),
            remaining: Some(40.0),
            source: Some(QuotaSource::ActiveApi),
            ..QuotaWindow::new("free_model_daily_requests")
        }],
        BalanceInfo::reported(42.5, "USD"),
    );
    active.captured_at_unix = now;
    active.source = Some(QuotaSource::ActiveApi);
    let mut breakdown = BalanceBreakdown::new(BalanceScope::Account, "USD");
    breakdown.remaining = Some(42.5);
    breakdown.limit = Some(100.0);
    breakdown.used = Some(57.5);
    active.balances.push(breakdown);
    active.reported_spend = Some(ReportedSpend {
        currency: "USD".into(),
        daily: Some(1.25),
        weekly: Some(8.4),
        monthly: Some(24.1),
        total: Some(57.5),
    });
    active.meta = Some(AccountQuotaMeta {
        plan: Some("paid".into()),
        is_available: Some(true),
        console_url: Some("https://openrouter.ai/settings/credits".into()),
        detail_code: None,
    });
    assert!(fs.merge_active_quota("or-main", active));
    let v_after_active = fs.stat(Fid::new(1)).await.unwrap().qid.version;
    assert_ne!(v_after_active, initial_version);

    // 2. Passive 2xx headers merge passive windows WITHOUT clobbering active balance/spend/windows.
    let changes = fs.quota_changes();
    let signal = PassiveQuotaSignal {
        status: 200,
        headers: RateLimitHeaders {
            limit_requests: Some(500),
            remaining_requests: Some(480),
            reset_requests_at_unix: Some(now + 120),
            ..RateLimitHeaders::default()
        },
        observed_at_unix: now + 5,
        detail_code: None,
    };
    assert!(fs.merge_passive_quota("or-main", signal));
    assert!(changes.has_changed().unwrap());
    let pending = fs.take_quota_changes();
    assert_eq!(pending.passive_dirty.get("or-main"), Some(&false));

    let v_after_passive = fs.stat(Fid::new(1)).await.unwrap().qid.version;
    assert_ne!(v_after_passive, v_after_active);

    let doc = read_json(&fs, &["accounts", "or-main", "quota"], Fid::new(2)).await;
    assert_eq!(doc["quota"]["source"], "active_api");
    assert_eq!(doc["quota"]["balance"]["amount"], 42.5);
    assert_eq!(doc["quota"]["reported_spend"]["daily"], 1.25);
    assert_eq!(doc["quota"]["balances"][0]["scope"], "account");
    let windows = doc["quota"]["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2, "both active and passive windows present");

    // 3. Local usage projection updates `local_usage` without clobbering active balance or windows.
    let summary = LocalUsageSummary {
        today: UsageTotals {
            requests: 3,
            input_tokens: 1_200,
            output_tokens: 300,
            cached_tokens: 100,
            known_cost_usd: Some(0.05),
        },
        last_7d: UsageTotals {
            requests: 10,
            input_tokens: 5_000,
            output_tokens: 1_000,
            cached_tokens: 400,
            known_cost_usd: Some(0.20),
        },
        last_30d: UsageTotals {
            requests: 20,
            input_tokens: 9_000,
            output_tokens: 2_000,
            cached_tokens: 800,
            known_cost_usd: Some(0.45),
        },
        updated_at_unix: now + 10,
    };
    assert!(fs.update_account_local_usage("or-main", summary.clone()));
    let v_after_usage = fs.stat(Fid::new(1)).await.unwrap().qid.version;
    assert_ne!(v_after_usage, v_after_passive);

    // 4. Subsequent active probe replaces balance while preserving fresh passive windows AND local_usage.
    let mut refreshed = AccountQuotaSnapshot::reported(
        ProviderPreset::OpenRouter,
        Vec::new(),
        BalanceInfo::reported(41.0, "USD"),
    );
    refreshed.captured_at_unix = now + 20;
    refreshed.source = Some(QuotaSource::ActiveApi);
    assert!(fs.merge_active_quota("or-main", refreshed));

    let after = fs.account_quota("or-main").unwrap();
    assert_eq!(after.balance, BalanceInfo::reported(41.0, "USD"));
    assert_eq!(after.local_usage, Some(summary));
    assert!(
        after
            .windows
            .iter()
            .any(|w| w.id == "requests" && w.source == Some(QuotaSource::PassiveHeaders)),
        "fresh passive window must survive active refresh"
    );

    // 5. Passive 429 triggers urgent flag AND emits EventKind::Quota on /mnt/llm/events.
    let urgent_signal = PassiveQuotaSignal {
        status: 429,
        headers: RateLimitHeaders {
            limit_requests: Some(500),
            remaining_requests: Some(0),
            reset_requests_at_unix: Some(now + 60),
            ..RateLimitHeaders::default()
        },
        observed_at_unix: now + 25,
        detail_code: None,
    };
    assert!(fs.merge_passive_quota("or-main", urgent_signal));
    let pending_urgent = fs.take_quota_changes();
    assert_eq!(pending_urgent.passive_dirty.get("or-main"), Some(&true));

    let events = read_events(&fs, Fid::new(3)).await;
    assert!(
        events.iter().any(|ev| ev["kind"] == "quota"
            && ev["account"] == "or-main"
            && ev["reason"] == "rate_limited"),
        "expected rate_limited quota event: {events:?}"
    );
}

#[tokio::test]
async fn anthropic_passive_headers_project_anthropic_console_url_without_fake_openai_url() {
    let fs = LlmFs::new();
    fs.register_account(
        "ant-main",
        None,
        Some(ProtocolDriver::AnthropicMessages),
        Some("https://api.anthropic.com/v1".into()),
        Some("ant-key".into()),
        Vec::new(),
    );

    let now = unix_timestamp();
    assert!(fs.merge_passive_quota(
        "ant-main",
        PassiveQuotaSignal {
            status: 200,
            headers: RateLimitHeaders {
                anthropic_unified_5h_utilization: Some(0.45),
                anthropic_unified_5h_reset_at_unix: Some(now + 3600),
                anthropic_unified_5h_status: Some("allowed".into()),
                ..RateLimitHeaders::default()
            },
            observed_at_unix: now,
            detail_code: None,
        },
    ));

    let doc = read_json(&fs, &["accounts", "ant-main", "quota"], Fid::new(1)).await;
    assert_eq!(doc["quota"]["availability"], "reported");
    assert_eq!(doc["quota"]["source"], "passive_headers");
    assert_eq!(
        doc["quota"]["meta"]["console_url"],
        "https://console.anthropic.com/settings/billing"
    );
    assert_eq!(doc["quota"]["windows"][0]["id"], "anthropic_5h");
    assert_eq!(doc["quota"]["windows"][0]["remaining"], 55.0);
}

#[tokio::test]
async fn settled_generation_queues_local_usage_delta_without_fabricating_balance() {
    let provider = MockLlmProvider::new().with_response(GenerationResponse {
        content: "hello".into(),
        thinking: None,
        thinking_signature: None,
        redacted_thinking: Vec::new(),
        tool_calls: Vec::new(),
        usage: Some(TokenUsage {
            prompt_tokens: 120,
            cached_prompt_tokens: Some(40),
            completion_tokens: 30,
            total_tokens: 150,
            reasoning_tokens: None,
            cache_creation_tokens: None,
            cost_usd: Some(0.0025),
        }),
        finish_reason: Some("stop".into()),
        provider_response_id: None,
        provider_response_status: None,
        warnings: Vec::new(),
    });
    let fs = LlmFs::new();
    fs.register_account(
        "openai-main",
        Some(ProviderPreset::OpenAi),
        Some(ProtocolDriver::OpenAiResponses),
        Some("https://api.openai.com/v1".into()),
        Some("key".into()),
        vec![("gpt-5".into(), Box::new(provider) as Box<dyn LlmProvider>)],
    );

    let mut changes = fs.quota_changes();
    let names = ["accounts", "openai-main", "call", "gpt-5", "clone"].map(str::to_owned);
    fs.walk(Fid::ROOT, Fid::new(1), &names).await.unwrap();
    fs.open(Fid::new(1), OpenMode::ReadWrite).await.unwrap();
    let gen_id = String::from_utf8(fs.read(Fid::new(1), 0, 64).await.unwrap()).unwrap();
    fs.clunk(Fid::new(1)).await.unwrap();

    let data_path =
        ["accounts", "openai-main", "call", "gpt-5", &gen_id, "data"].map(str::to_owned);
    fs.walk(Fid::ROOT, Fid::new(2), &data_path).await.unwrap();
    fs.open(Fid::new(2), OpenMode::Write).await.unwrap();
    fs.write(
        Fid::new(2),
        0,
        br#"{"version":2,"messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await
    .unwrap();
    fs.clunk(Fid::new(2)).await.unwrap();

    // Wait for drain task to settle and notify quota_changes.
    tokio::time::timeout(Duration::from_secs(2), changes.changed())
        .await
        .expect("usage delta notification")
        .unwrap();
    let pending = fs.take_quota_changes();
    assert_eq!(pending.usage_deltas.len(), 1);
    let delta = &pending.usage_deltas[0];
    assert_eq!(delta.account, "openai-main");
    assert_eq!(delta.requests, 1);
    assert_eq!(delta.input_tokens, 120);
    assert_eq!(delta.output_tokens, 30);
    assert_eq!(delta.cached_tokens, 40);
    assert_eq!(delta.known_cost_usd, Some(0.0025));
    assert!(pending.turn_completed.contains("openai-main"));

    // Balance remains honestly unknown.
    let doc = read_json(&fs, &["accounts", "openai-main", "quota"], Fid::new(3)).await;
    assert_eq!(doc["quota"]["availability"], "unknown");
    assert_eq!(doc["quota"]["balance"]["kind"], "unknown");
}

#[tokio::test]
async fn ctl_enqueues_swr_refresh_commands() {
    let fs = LlmFs::new();
    fs.register_account(
        "acct1",
        Some(ProviderPreset::OpenRouter),
        None,
        None,
        None,
        Vec::new(),
    );
    let mut rx = fs.attach_runtime_commands(8);

    write_ctl(&fs, &["ctl"], Fid::new(1), b"refresh-stale-quotas 120\n").await;
    write_ctl(
        &fs,
        &["accounts", "acct1", "ctl"],
        Fid::new(2),
        b"refresh-quota-if-stale 45\n",
    )
    .await;

    assert_eq!(
        rx.recv().await,
        Some(RuntimeCommand::RefreshStaleQuotas {
            account: None,
            stale_secs: 120,
        })
    );
    assert_eq!(
        rx.recv().await,
        Some(RuntimeCommand::RefreshStaleQuotas {
            account: Some("acct1".into()),
            stale_secs: 45,
        })
    );
}

#[tokio::test]
async fn rank_quotas_supports_percent_and_currency_windows_and_breakdown_fallback() {
    let fs = LlmFs::new();
    for acct in ["cc1", "cc2", "go1", "go2"] {
        fs.register_account(
            acct,
            None,
            None,
            None,
            None,
            vec![("m1".into(), Box::new(MockLlmProvider::new()))],
        );
    }

    // 1. Currency windows (e.g., CommandCode 5h window) rank higher remaining first.
    fs.register_pool(
        "cc-pool",
        PoolRules::new(
            PoolStrategy::QuotaAware,
            vec![Candidate::new("cc1", "m1"), Candidate::new("cc2", "m1")],
        ),
    );
    let cc_snap = |remaining| {
        AccountQuotaSnapshot::reported(
            ProviderPreset::CommandCode,
            vec![QuotaWindow {
                unit: QuotaUnit::Currency,
                limit: Some(10.0),
                remaining: Some(remaining),
                ..QuotaWindow::new("5h")
            }],
            BalanceInfo::Unknown,
        )
    };
    fs.set_account_quota("cc1", Some(cc_snap(2.0)));
    fs.set_account_quota("cc2", Some(cc_snap(8.5)));
    let status = read_json(&fs, &["pools", "cc-pool", "status"], Fid::new(1)).await;
    assert_eq!(status["order"][0]["account"], "cc2");

    // 2. Percent windows (e.g., OpenCode Go rolling 5h window) rank higher remaining first.
    fs.register_pool(
        "go-pool",
        PoolRules::new(
            PoolStrategy::QuotaAware,
            vec![Candidate::new("go1", "m1"), Candidate::new("go2", "m1")],
        ),
    );
    let go_snap = |remaining_pct| {
        AccountQuotaSnapshot::reported(
            ProviderPreset::OpenCodeGo,
            vec![QuotaWindow {
                unit: QuotaUnit::Percent,
                limit: Some(100.0),
                used: Some(100.0 - remaining_pct),
                remaining: Some(remaining_pct),
                ..QuotaWindow::new("rolling")
            }],
            BalanceInfo::Unknown,
        )
    };
    fs.set_account_quota("go1", Some(go_snap(15.0)));
    fs.set_account_quota("go2", Some(go_snap(82.0)));
    let status = read_json(&fs, &["pools", "go-pool", "status"], Fid::new(2)).await;
    assert_eq!(status["order"][0]["account"], "go2");

    // 3. Key-scoped BalanceBreakdown fallback when top-level balance is Unknown (OpenRouter 403).
    let mut or1 = AccountQuotaSnapshot::unknown(ProviderPreset::OpenRouter);
    or1.availability = QuotaAvailability::Reported;
    let mut b1 = BalanceBreakdown::new(BalanceScope::ApiKey, "USD");
    b1.remaining = Some(3.0);
    or1.balances.push(b1);

    let mut or2 = AccountQuotaSnapshot::unknown(ProviderPreset::OpenRouter);
    or2.availability = QuotaAvailability::Reported;
    let mut b2 = BalanceBreakdown::new(BalanceScope::ApiKey, "USD");
    b2.remaining = Some(19.0);
    or2.balances.push(b2);

    fs.set_account_quota("cc1", Some(or1));
    fs.set_account_quota("cc2", Some(or2));
    let status = read_json(&fs, &["pools", "cc-pool", "status"], Fid::new(3)).await;
    assert_eq!(status["order"][0]["account"], "cc2");
}

#[tokio::test]
async fn unsupported_metadata_refresh_preserves_passive_codex_balance_and_limit_error() {
    let fs = LlmFs::new();
    fs.register_account(
        "chatgpt-main",
        Some(ProviderPreset::Chatgpt),
        Some(ProtocolDriver::OpenAiResponses),
        Some("https://api.openai.com/v1".into()),
        Some("chatgpt".into()),
        Vec::new(),
    );

    let now = unix_timestamp();
    // 1. Passive signal carries Codex credits balance + subscription-sharing limit error.
    assert!(fs.merge_passive_quota(
        "chatgpt-main",
        PassiveQuotaSignal {
            status: 429,
            headers: RateLimitHeaders {
                codex_primary_used_percent: Some(92.0),
                codex_primary_window_minutes: Some(300),
                codex_primary_reset_at_unix: Some(now + 3600),
                codex_credits_balance: Some(18.5),
                codex_credits_currency: Some("USD".into()),
                ..RateLimitHeaders::default()
            },
            observed_at_unix: now,
            detail_code: Some("subscription_sharing_usage_limit_exceeded".into()),
        },
    ));

    // 2. Refreshing the passive-only account produces an Unsupported metadata snapshot
    //    carrying plan + console_url + placeholder detail_code.
    let mut meta_refresh = AccountQuotaSnapshot::unknown(ProviderPreset::Chatgpt);
    meta_refresh.captured_at_unix = now + 10;
    meta_refresh.source = Some(QuotaSource::Unsupported);
    meta_refresh.meta = Some(AccountQuotaMeta {
        plan: Some("pro".into()),
        is_available: None,
        console_url: Some("https://chatgpt.com/settings/usage".into()),
        detail_code: Some("passive_headers_only".into()),
    });
    assert!(fs.merge_active_quota("chatgpt-main", meta_refresh));

    let merged = fs.account_quota("chatgpt-main").unwrap();
    assert_eq!(merged.availability, QuotaAvailability::Reported);
    assert_eq!(merged.source, Some(QuotaSource::PassiveHeaders));
    assert_eq!(merged.balance, BalanceInfo::reported(18.5, "USD"));
    assert!(merged.windows.iter().any(|w| w.id == "codex_primary"));
    let meta = merged.meta.expect("meta preserved");
    assert_eq!(meta.plan.as_deref(), Some("pro"));
    assert_eq!(
        meta.console_url.as_deref(),
        Some("https://chatgpt.com/settings/usage")
    );
    assert_eq!(meta.is_available, Some(false));
    assert_eq!(
        meta.detail_code.as_deref(),
        Some("subscription_sharing_usage_limit_exceeded")
    );
}

#[tokio::test]
async fn connection_snapshot_with_provider_forwards_settled_usage_and_turn_completion_to_live_registry()
 {
    let live = LlmFs::new();
    live.register_account(
        "openai-main",
        Some(ProviderPreset::OpenAi),
        Some(ProtocolDriver::OpenAiResponses),
        Some("https://api.openai.com/v1".into()),
        Some("key".into()),
        Vec::new(),
    );

    let explicit_provider = MockLlmProvider::new().with_responses(vec![
        GenerationResponse {
            content: "explicit model reply".into(),
            thinking: None,
            thinking_signature: None,
            redacted_thinking: Vec::new(),
            tool_calls: Vec::new(),
            usage: Some(TokenUsage {
                prompt_tokens: 210,
                cached_prompt_tokens: Some(50),
                completion_tokens: 45,
                total_tokens: 255,
                reasoning_tokens: None,
                cache_creation_tokens: None,
                cost_usd: Some(0.0042),
            }),
            finish_reason: Some("stop".into()),
            provider_response_id: None,
            provider_response_status: None,
            warnings: Vec::new(),
        },
        GenerationResponse {
            content: "no usage reply".into(),
            thinking: None,
            thinking_signature: None,
            redacted_thinking: Vec::new(),
            tool_calls: Vec::new(),
            usage: None,
            finish_reason: Some("stop".into()),
            provider_response_id: None,
            provider_response_status: None,
            warnings: Vec::new(),
        },
    ]);

    let snapshot = live.connection_snapshot_with_provider(
        "openai-main",
        ConnectionProfile::new("openai_responses", "gpt-5-mini", "key"),
        Box::new(explicit_provider),
        None,
    );

    let mut changes = live.quota_changes();

    // 1. First call settles with TokenUsage -> forwards usage delta and turn_completed to live LlmFs.
    let clone_path = ["connections", "openai-main", "clone"].map(str::to_owned);
    snapshot
        .walk(Fid::ROOT, Fid::new(1), &clone_path)
        .await
        .unwrap();
    snapshot
        .open(Fid::new(1), OpenMode::ReadWrite)
        .await
        .unwrap();
    let gen1 = String::from_utf8(snapshot.read(Fid::new(1), 0, 64).await.unwrap()).unwrap();
    snapshot.clunk(Fid::new(1)).await.unwrap();

    let data1 = ["connections", "openai-main", &gen1, "data"].map(str::to_owned);
    snapshot.walk(Fid::ROOT, Fid::new(2), &data1).await.unwrap();
    snapshot.open(Fid::new(2), OpenMode::Write).await.unwrap();
    snapshot
        .write(
            Fid::new(2),
            0,
            br#"{"version":2,"messages":[{"role":"user","content":"first"}]}"#,
        )
        .await
        .unwrap();
    snapshot.clunk(Fid::new(2)).await.unwrap();

    tokio::time::timeout(Duration::from_secs(2), changes.changed())
        .await
        .expect("usage delta from explicit-model snapshot")
        .unwrap();
    let pending1 = live.take_quota_changes();
    assert_eq!(pending1.usage_deltas.len(), 1);
    assert_eq!(pending1.usage_deltas[0].account, "openai-main");
    assert_eq!(pending1.usage_deltas[0].requests, 1);
    assert_eq!(pending1.usage_deltas[0].input_tokens, 210);
    assert_eq!(pending1.usage_deltas[0].output_tokens, 45);
    assert_eq!(pending1.usage_deltas[0].cached_tokens, 50);
    assert_eq!(pending1.usage_deltas[0].known_cost_usd, Some(0.0042));
    assert!(pending1.turn_completed.contains("openai-main"));

    // 2. Second call settles without TokenUsage -> still forwards turn_completed to live LlmFs.
    snapshot
        .walk(Fid::ROOT, Fid::new(3), &clone_path)
        .await
        .unwrap();
    snapshot
        .open(Fid::new(3), OpenMode::ReadWrite)
        .await
        .unwrap();
    let gen2 = String::from_utf8(snapshot.read(Fid::new(3), 0, 64).await.unwrap()).unwrap();
    snapshot.clunk(Fid::new(3)).await.unwrap();

    let data2 = ["connections", "openai-main", &gen2, "data"].map(str::to_owned);
    snapshot.walk(Fid::ROOT, Fid::new(4), &data2).await.unwrap();
    snapshot.open(Fid::new(4), OpenMode::Write).await.unwrap();
    snapshot
        .write(
            Fid::new(4),
            0,
            br#"{"version":2,"messages":[{"role":"user","content":"second"}]}"#,
        )
        .await
        .unwrap();
    snapshot.clunk(Fid::new(4)).await.unwrap();

    tokio::time::timeout(Duration::from_secs(2), changes.changed())
        .await
        .expect("turn completion from explicit-model snapshot")
        .unwrap();
    let pending2 = live.take_quota_changes();
    assert!(pending2.usage_deltas.is_empty());
    assert!(pending2.turn_completed.contains("openai-main"));

    // 3. Unregistered connection name must not emit usage deltas into live quota_sync.
    let unregistered = live.connection_snapshot_with_provider(
        "ephemeral-unregistered",
        ConnectionProfile::new("openai_responses", "gpt-5-mini", ""),
        Box::new(MockLlmProvider::new().with_response(GenerationResponse {
            content: "ignored".into(),
            thinking: None,
            thinking_signature: None,
            redacted_thinking: Vec::new(),
            tool_calls: Vec::new(),
            usage: Some(TokenUsage {
                prompt_tokens: 10,
                cached_prompt_tokens: None,
                completion_tokens: 5,
                total_tokens: 15,
                reasoning_tokens: None,
                cache_creation_tokens: None,
                cost_usd: None,
            }),
            finish_reason: Some("stop".into()),
            provider_response_id: None,
            provider_response_status: None,
            warnings: Vec::new(),
        })),
        None,
    );
    let unreg_clone = ["connections", "ephemeral-unregistered", "clone"].map(str::to_owned);
    unregistered
        .walk(Fid::ROOT, Fid::new(1), &unreg_clone)
        .await
        .unwrap();
    unregistered
        .open(Fid::new(1), OpenMode::ReadWrite)
        .await
        .unwrap();
    let gen3 = String::from_utf8(unregistered.read(Fid::new(1), 0, 64).await.unwrap()).unwrap();
    unregistered.clunk(Fid::new(1)).await.unwrap();

    let unreg_data = ["connections", "ephemeral-unregistered", &gen3, "data"].map(str::to_owned);
    unregistered
        .walk(Fid::ROOT, Fid::new(2), &unreg_data)
        .await
        .unwrap();
    unregistered
        .open(Fid::new(2), OpenMode::Write)
        .await
        .unwrap();
    unregistered
        .write(
            Fid::new(2),
            0,
            br#"{"version":2,"messages":[{"role":"user","content":"third"}]}"#,
        )
        .await
        .unwrap();
    unregistered.clunk(Fid::new(2)).await.unwrap();

    // Wait for the unregistered generation to settle to Done, then confirm live queue stayed empty.
    let status_path = ["connections", "ephemeral-unregistered", &gen3, "status"].map(str::to_owned);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let status = read_json(
            &unregistered,
            &[
                status_path[0].as_str(),
                status_path[1].as_str(),
                status_path[2].as_str(),
                status_path[3].as_str(),
            ],
            Fid::new(3),
        )
        .await;
        if status["status"] == "done" {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "unregistered generation never settled: {status}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let pending3 = live.take_quota_changes();
    assert!(pending3.usage_deltas.is_empty());
    assert!(pending3.turn_completed.is_empty());
}

#[tokio::test]
async fn passive_refusal_tracks_timestamp_and_clears_on_healthy_2xx_for_active_snapshots() {
    let fs = LlmFs::new();
    fs.register_account(
        "or-main",
        Some(ProviderPreset::OpenRouter),
        Some(ProtocolDriver::OpenAiChat),
        Some("https://openrouter.ai/api/v1".into()),
        Some("or-cred".into()),
        Vec::new(),
    );

    let mut active = AccountQuotaSnapshot::reported(
        ProviderPreset::OpenRouter,
        Vec::new(),
        BalanceInfo::reported(12.5, "USD"),
    );
    active.source = Some(QuotaSource::ActiveApi);
    active.captured_at_unix = 1_000;
    active.active_captured_at_unix = Some(1_000);
    active.meta = Some(AccountQuotaMeta {
        detail_code: Some("key_scope_only".into()),
        ..AccountQuotaMeta::default()
    });
    assert!(fs.merge_active_quota("or-main", active));

    // Passive 402 refusal stamps refusal_captured_at_unix = 1_050 while keeping active_captured_at_unix = 1_000.
    assert!(fs.merge_passive_quota(
        "or-main",
        PassiveQuotaSignal {
            status: 402,
            headers: RateLimitHeaders::default(),
            observed_at_unix: 1_050,
            detail_code: Some("credit_exhausted".into()),
        },
    ));
    let refused = fs.account_quota("or-main").expect("refused snapshot");
    assert_eq!(refused.active_captured_at_unix, Some(1_000));
    assert_eq!(refused.refusal_captured_at_unix, Some(1_050));
    assert_eq!(
        refused.meta.as_ref().and_then(|m| m.is_available),
        Some(false)
    );
    assert_eq!(
        refused.meta.as_ref().and_then(|m| m.detail_code.as_deref()),
        Some("credit_exhausted")
    );
    let roundtrip = AccountQuotaSnapshot::from_json(&refused.to_json()).expect("roundtrip");
    assert_eq!(roundtrip.refusal_captured_at_unix, Some(1_050));

    // A non-refusal non-2xx header update must NOT advance refusal_captured_at_unix.
    assert!(fs.merge_passive_quota(
        "or-main",
        PassiveQuotaSignal {
            status: 500,
            headers: RateLimitHeaders {
                limit_requests: Some(500),
                remaining_requests: Some(490),
                reset_requests_at_unix: Some(unix_timestamp() + 120),
                ..RateLimitHeaders::default()
            },
            observed_at_unix: 1_080,
            detail_code: None,
        },
    ));
    let after_500 = fs.account_quota("or-main").expect("after 500");
    assert_eq!(after_500.captured_at_unix, 1_080);
    assert_eq!(after_500.refusal_captured_at_unix, Some(1_050));

    // A subsequent healthy 200 OK response clears passive refusal metadata even on ActiveApi.
    assert!(fs.merge_passive_quota(
        "or-main",
        PassiveQuotaSignal {
            status: 200,
            headers: RateLimitHeaders {
                limit_requests: Some(500),
                remaining_requests: Some(489),
                reset_requests_at_unix: Some(unix_timestamp() + 120),
                ..RateLimitHeaders::default()
            },
            observed_at_unix: 1_100,
            detail_code: None,
        },
    ));
    let recovered = fs.account_quota("or-main").expect("recovered");
    assert_eq!(recovered.refusal_captured_at_unix, None);
    assert_eq!(recovered.meta.as_ref().and_then(|m| m.is_available), None);
    assert_eq!(
        recovered
            .meta
            .as_ref()
            .and_then(|m| m.detail_code.as_deref()),
        None
    );

    // A 402 without detail_code on top of `key_scope_only` preserves the active capability code on 200 recovery.
    let mut active_scoped = AccountQuotaSnapshot::reported(
        ProviderPreset::OpenRouter,
        Vec::new(),
        BalanceInfo::reported(5.0, "USD"),
    );
    active_scoped.source = Some(QuotaSource::ActiveApi);
    active_scoped.captured_at_unix = 1_150;
    active_scoped.meta = Some(AccountQuotaMeta {
        detail_code: Some("key_scope_only".into()),
        ..AccountQuotaMeta::default()
    });
    assert!(fs.merge_active_quota("or-main", active_scoped));
    assert!(fs.merge_passive_quota(
        "or-main",
        PassiveQuotaSignal {
            status: 402,
            headers: RateLimitHeaders::default(),
            observed_at_unix: 1_200,
            detail_code: None,
        },
    ));
    assert!(fs.merge_passive_quota(
        "or-main",
        PassiveQuotaSignal {
            status: 200,
            headers: RateLimitHeaders {
                limit_requests: Some(500),
                remaining_requests: Some(488),
                reset_requests_at_unix: Some(unix_timestamp() + 120),
                ..RateLimitHeaders::default()
            },
            observed_at_unix: 1_250,
            detail_code: None,
        },
    ));
    let scoped_recovered = fs.account_quota("or-main").expect("scoped recovered");
    assert_eq!(scoped_recovered.refusal_captured_at_unix, None);
    assert_eq!(
        scoped_recovered.meta.as_ref().and_then(|m| m.is_available),
        None
    );
    assert_eq!(
        scoped_recovered
            .meta
            .as_ref()
            .and_then(|m| m.detail_code.as_deref()),
        Some("key_scope_only")
    );
}
