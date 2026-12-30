//! Phase 2 quota tests: SWR freshness, single-flight dedup, exponential backoff,
//! OpenCode org header, ChatGPT plan_type, Admin billing key origin guards,
//! passive persistence, local usage ledger integration, and QuotaSignalSink wiring.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use alan_llm::quota::{
    AccountQuotaSnapshot, BalanceInfo, PassiveQuotaSignal, QuotaAvailability, QuotaProbe,
    QuotaProbeCredential, QuotaSource, RateLimitHeaders, unix_timestamp,
};
use alan_llm::routing::ProviderPreset;

use super::*;
use crate::ConnectionsFile;
use crate::connection::quota_worker::ProbeBackoff;

fn openrouter_fixture() -> ConnectionsFile {
    toml::from_str(
        r#"
        version = 1
        [profiles.or-main]
        provider = "openrouter"
        credential_id = "or-key"
        [profiles.or-main.settings]
        model = "moonshotai/kimi-k2.6"
        [credentials.or-key]
        kind = "secret_string"
        provider_family = "openrouter"
        label = "OpenRouter"
        backend = "host_credential_store"
        "#,
    )
    .unwrap()
}

struct CountingProbe {
    preset: ProviderPreset,
    calls: Arc<AtomicUsize>,
    delay: Duration,
    expect_org_header: Option<String>,
}

#[async_trait::async_trait]
impl QuotaProbe for CountingProbe {
    fn preset(&self) -> ProviderPreset {
        self.preset
    }

    async fn probe(&self, _credential: Option<&str>) -> AccountQuotaSnapshot {
        self.probe_with_credential(None).await
    }

    async fn probe_with_credential(
        &self,
        credential: Option<&QuotaProbeCredential>,
    ) -> AccountQuotaSnapshot {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(expected_org) = &self.expect_org_header {
            let cred = credential.expect("credential supplied");
            assert!(
                cred.extra_headers
                    .iter()
                    .any(|(k, v)| k == "x-opencode-org-id" && v == expected_org),
                "expected x-opencode-org-id={expected_org}, got {:?}",
                cred.extra_headers
            );
        }
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        let mut snap = AccountQuotaSnapshot::reported(
            self.preset,
            Vec::new(),
            BalanceInfo::reported(55.0, "USD"),
        );
        snap.source = Some(QuotaSource::ActiveApi);
        snap
    }
}

#[tokio::test]
async fn opencode_probe_attaches_org_id_header_from_managed_oauth() {
    let temp = tempfile::tempdir().unwrap();
    let auth_path = temp.path().join("auth.json");
    std::fs::write(
        &auth_path,
        r#"{"version":2,"opencode_accounts":{"go-grant":{
            "access_token":"tok-opencode-123","refresh_token":"unused",
            "expires_at":"2099-01-01T00:00:00Z","client_id":"opencode-cli",
            "console_url":"https://opencode.ai/console",
            "org_id":"org_alpha_42"
        }}}"#,
    )
    .unwrap();
    let connections: ConnectionsFile = toml::from_str(
        r#"
        version = 1
        [profiles.go-main]
        provider = "openai_chat_completions_compatible"
        credential_id = "go-grant"
        [profiles.go-main.settings]
        preset = "opencode_go"
        model = "kimi-k3"
        base_url = "https://opencode.ai/zen/go/v1"
        [credentials.go-grant]
        kind = "managed_oauth"
        provider_family = "openai_chat_completions_compatible"
        label = "OpenCode"
        backend = "host_managed_auth"
        "#,
    )
    .unwrap();
    let resolved = connections.resolve_profile(Some("go-main")).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_probe = calls.clone();
    let snap = probe_account_quota(
        &connections,
        "go-main",
        false,
        async |preset| {
            resolve_account_quota_credential(&resolved, preset, Some(&auth_path), |_| {
                panic!("managed OAuth must not call secret store")
            })
            .await
        },
        move |preset| CountingProbe {
            preset,
            calls: calls_probe,
            delay: Duration::ZERO,
            expect_org_header: Some("org_alpha_42".into()),
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(snap.balance, BalanceInfo::reported(55.0, "USD"));
}

#[tokio::test]
async fn swr_skips_fresh_snapshots_forces_on_zero_and_deduplicates_concurrent_probes() {
    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    openrouter_fixture()
        .save_to_path(&bindings.metadata_path)
        .unwrap();

    let calls = Arc::new(AtomicUsize::new(0));

    // Concurrent calls for the same stale account coalesce via in-process single-flight.
    let (r1, r2) = tokio::join!(
        probe_and_persist_quotas(
            &bindings,
            Some("or-main"),
            120,
            None,
            |_| Ok(Some("secret-key".into())),
            |preset| CountingProbe {
                preset,
                calls: calls.clone(),
                delay: Duration::from_millis(80),
                expect_org_header: None,
            },
        ),
        probe_and_persist_quotas(
            &bindings,
            Some("or-main"),
            120,
            None,
            |_| Ok(Some("secret-key".into())),
            |preset| CountingProbe {
                preset,
                calls: calls.clone(),
                delay: Duration::from_millis(80),
                expect_org_header: None,
            },
        ),
    );
    r1.unwrap();
    r2.unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "concurrent SWR callers must deduplicate into one probe"
    );

    // Subsequent call within stale_secs skips probing completely.
    probe_and_persist_quotas(
        &bindings,
        Some("or-main"),
        120,
        None,
        |_| Ok(Some("secret-key".into())),
        |preset| CountingProbe {
            preset,
            calls: calls.clone(),
            delay: Duration::ZERO,
            expect_org_header: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1, "fresh snapshot skipped");

    // stale_secs == 0 forces refresh.
    probe_and_persist_quotas(
        &bindings,
        Some("or-main"),
        0,
        None,
        |_| Ok(Some("secret-key".into())),
        |preset| CountingProbe {
            preset,
            calls: calls.clone(),
            delay: Duration::ZERO,
            expect_org_header: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2, "stale_secs=0 forced probe");
}

#[tokio::test]
async fn passive_and_unsupported_accounts_receive_non_secret_meta_and_chatgpt_plan() {
    let temp = tempfile::tempdir().unwrap();
    let auth_path = temp.path().join("auth.json");
    std::fs::write(
        &auth_path,
        r#"{
            "version": 2,
            "chatgpt_accounts": {
                "chatgpt": {
                    "tokens": {
                        "id_token": "eyJ.secret.jwt",
                        "access_token": "secret-access-token",
                        "refresh_token": "secret-refresh-token"
                    },
                    "account_id": "acct-123",
                    "client_id": "client-123",
                    "email": "private@example.com",
                    "plan_type": "pro"
                }
            }
        }"#,
    )
    .unwrap();

    let connections: ConnectionsFile = toml::from_str(
        r#"
        version = 1
        [profiles.chatgpt-main]
        provider = "chatgpt"
        credential_id = "chatgpt"
        [profiles.chatgpt-main.settings]
        base_url = "https://api.openai.com/v1"

        [profiles.anthropic-main]
        provider = "anthropic_messages"
        credential_id = "ant-key"
        [profiles.anthropic-main.settings]
        base_url = "https://api.anthropic.com/v1"

        [profiles.local-vllm]
        provider = "openai_chat_completions_compatible"
        [profiles.local-vllm.settings]
        base_url = "http://localhost:8000/v1"
        auth_mode = "none"

        [credentials.chatgpt]
        kind = "managed_oauth"
        provider_family = "chatgpt"
        label = "ChatGPT"
        backend = "host_managed_auth"

        [credentials.ant-key]
        kind = "secret_string"
        provider_family = "anthropic_messages"
        label = "Anthropic"
        backend = "host_credential_store"
        "#,
    )
    .unwrap();

    let chatgpt = probe_account_quota_with_client(
        &connections,
        "chatgpt-main",
        false,
        Some(&auth_path),
        async |_| Ok(None),
        |_| Ok(None),
        HttpQuotaProbe::for_preset,
    )
    .await
    .unwrap()
    .unwrap();
    let chatgpt_json = chatgpt.to_json().to_string();
    assert_eq!(chatgpt.source, Some(QuotaSource::Unsupported));
    assert_eq!(
        chatgpt.meta.as_ref().and_then(|m| m.plan.as_deref()),
        Some("pro")
    );
    assert_eq!(
        chatgpt.meta.as_ref().and_then(|m| m.console_url.as_deref()),
        Some("https://chatgpt.com/settings/usage")
    );
    assert_eq!(
        chatgpt.meta.as_ref().and_then(|m| m.detail_code.as_deref()),
        Some("passive_headers_only")
    );
    assert!(!chatgpt_json.contains("secret-access-token"));
    assert!(!chatgpt_json.contains("private@example.com"));
    assert!(!chatgpt_json.contains("eyJ.secret.jwt"));

    let anthropic = probe_account_quota_with_client(
        &connections,
        "anthropic-main",
        false,
        Some(&auth_path),
        async |_| Ok(None),
        |_| Ok(None),
        HttpQuotaProbe::for_preset,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        anthropic
            .meta
            .as_ref()
            .and_then(|m| m.console_url.as_deref()),
        Some("https://console.anthropic.com/settings/billing")
    );
    assert_eq!(
        anthropic
            .meta
            .as_ref()
            .and_then(|m| m.detail_code.as_deref()),
        Some("passive_headers_only")
    );

    let local = probe_account_quota_with_client(
        &connections,
        "local-vllm",
        false,
        Some(&auth_path),
        async |_| Ok(None),
        |_| Ok(None),
        HttpQuotaProbe::for_preset,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        local.meta.as_ref().and_then(|m| m.console_url.as_deref()),
        None,
        "custom local host must not falsely display OpenAI's console URL"
    );
    assert_eq!(
        local.meta.as_ref().and_then(|m| m.detail_code.as_deref()),
        Some("no_provider_api")
    );
}

#[test]
fn chatgpt_plan_sanitizer_rejects_jwt_like_or_secret_values() {
    assert_eq!(sanitize_non_secret_plan("plus").as_deref(), Some("plus"));
    assert_eq!(sanitize_non_secret_plan("pro").as_deref(), Some("pro"));
    assert_eq!(
        sanitize_non_secret_plan("eyJhbGciOiJSUzI1NiJ9.payload.sig"),
        None
    );
    assert_eq!(sanitize_non_secret_plan(&"a".repeat(64)), None);
}

#[test]
fn exponential_backoff_follows_5m_15m_30m_cap() {
    let t0 = 1_780_000_000;
    let b1 = ProbeBackoff::record_failure(None, t0);
    assert_eq!(b1.consecutive_failures, 1);
    assert_eq!(b1.next_allowed_unix - t0, 5 * 60);
    assert!(b1.is_active_at(t0 + 299));
    assert!(!b1.is_active_at(t0 + 300));

    let b2 = ProbeBackoff::record_failure(Some(b1), t0);
    assert_eq!(b2.consecutive_failures, 2);
    assert_eq!(b2.next_allowed_unix - t0, 15 * 60);

    let b3 = ProbeBackoff::record_failure(Some(b2), t0);
    assert_eq!(b3.consecutive_failures, 3);
    assert_eq!(b3.next_allowed_unix - t0, 30 * 60);

    let b4 = ProbeBackoff::record_failure(Some(b3), t0);
    assert_eq!(b4.next_allowed_unix - t0, 30 * 60);
}

#[tokio::test]
async fn billing_admin_key_is_never_resolved_for_non_official_origin() {
    let connections: ConnectionsFile = toml::from_str(
        r#"
        version = 1
        [profiles.openai-proxy]
        provider = "openai_responses"
        credential_id = "k1"
        [profiles.openai-proxy.settings]
        base_url = "https://proxy.example.test/v1"
        billing_credential_id = "billing-openai-proxy"
        [credentials.k1]
        kind = "secret_string"
        provider_family = "openai_responses"
        label = "Proxy"
        backend = "host_credential_store"
        "#,
    )
    .unwrap();

    let snap = probe_account_quota_with_client(
        &connections,
        "openai-proxy",
        false,
        None,
        async |_| Ok(None),
        |_| panic!("billing key must NEVER be resolved for non-official origin"),
        HttpQuotaProbe::for_preset,
    )
    .await
    .unwrap()
    .unwrap();
    assert!(snap.reported_spend.is_none());
}

#[tokio::test]
async fn local_usage_placeholder_snapshot_is_not_treated_as_fresh_by_swr() {
    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    openrouter_fixture()
        .save_to_path(&bindings.metadata_path)
        .unwrap();

    // Seed a local-usage-only placeholder snapshot (source: None, unknown availability).
    let now = unix_timestamp();
    let summary = bindings
        .record_usage_entry("or-main", now, 2, 400, 100, 50, Some(0.01))
        .unwrap();
    let mut placeholder = AccountQuotaSnapshot::unknown(ProviderPreset::OpenRouter);
    placeholder.captured_at_unix = now;
    placeholder.local_usage = Some(summary);
    bindings
        .reconcile_quotas(BTreeMap::from([("or-main".into(), placeholder.to_json())]))
        .unwrap();

    let calls = Arc::new(AtomicUsize::new(0));
    probe_and_persist_quotas(
        &bindings,
        Some("or-main"),
        120,
        None,
        |_| Ok(Some("secret-key".into())),
        |preset| CountingProbe {
            preset,
            calls: calls.clone(),
            delay: Duration::ZERO,
            expect_org_header: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "local-usage placeholder must NOT skip active SWR probe"
    );

    let quotas = bindings.read_quotas_with_usage().unwrap();
    assert_eq!(quotas["or-main"]["balance"]["amount"], 55.0);
    assert_eq!(
        quotas["or-main"]["local_usage"]["today"]["input_tokens"],
        400
    );
}

#[tokio::test]
async fn opencode_zen_public_key_skips_http_and_reports_free_plan() {
    let connections: ConnectionsFile = toml::from_str(
        r#"
        version = 1
        [profiles.zen-free]
        provider = "openai_chat_completions_compatible"
        credential_id = "zen-public"
        [profiles.zen-free.settings]
        preset = "opencode_zen"
        base_url = "https://opencode.ai/zen/v1"
        [credentials.zen-public]
        kind = "secret_string"
        provider_family = "openai_chat_completions_compatible"
        label = "Zen Public"
        backend = "host_credential_store"
        "#,
    )
    .unwrap();

    let snap = probe_account_quota_with_client(
        &connections,
        "zen-free",
        false,
        None,
        async |_| Ok(Some(QuotaProbeCredential::bearer("public"))),
        |_| Ok(None),
        HttpQuotaProbe::for_preset,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(snap.source, Some(QuotaSource::Unsupported));
    assert_eq!(snap.balance, BalanceInfo::None);
    assert_eq!(
        snap.meta.as_ref().and_then(|m| m.plan.as_deref()),
        Some("free")
    );
}

#[test]
fn persisted_merge_preserves_passive_balance_and_limit_state_on_unsupported_refresh() {
    let now = unix_timestamp();
    let existing = PassiveQuotaSignal {
        status: 429,
        headers: RateLimitHeaders {
            codex_credits_balance: Some(14.25),
            codex_credits_currency: Some("USD".into()),
            ..RateLimitHeaders::default()
        },
        observed_at_unix: now,
        detail_code: Some("subscription_sharing_usage_limit_exceeded".into()),
    }
    .to_snapshot(ProviderPreset::Chatgpt);

    let mut fresh = AccountQuotaSnapshot::unknown(ProviderPreset::Chatgpt);
    fresh.captured_at_unix = now + 15;
    fresh.source = Some(QuotaSource::Unsupported);
    fresh.meta = Some(alan_llm::quota::AccountQuotaMeta {
        plan: Some("plus".into()),
        is_available: None,
        console_url: Some("https://chatgpt.com/settings/usage".into()),
        detail_code: Some("passive_headers_only".into()),
    });

    let merged = merge_with_persisted_snapshot(Some(existing), fresh, now + 15);
    assert_eq!(merged.availability, QuotaAvailability::Reported);
    assert_eq!(merged.source, Some(QuotaSource::PassiveHeaders));
    assert_eq!(merged.balance, BalanceInfo::reported(14.25, "USD"));
    let meta = merged.meta.expect("meta present");
    assert_eq!(meta.plan.as_deref(), Some("plus"));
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
async fn probe_and_persist_rereads_concurrent_passive_and_usage_updates_after_probe() {
    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    openrouter_fixture()
        .save_to_path(&bindings.metadata_path)
        .unwrap();

    struct MidProbeConcurrentWriter {
        bindings: ConnectionStoreBindings,
    }

    #[async_trait::async_trait]
    impl QuotaProbe for MidProbeConcurrentWriter {
        fn preset(&self) -> ProviderPreset {
            ProviderPreset::OpenRouter
        }

        async fn probe(&self, _credential: Option<&str>) -> AccountQuotaSnapshot {
            let now = unix_timestamp();
            // Simulate a live Host flushing passive headers + usage ledger while this probe runs.
            let passive = PassiveQuotaSignal {
                status: 200,
                headers: RateLimitHeaders {
                    limit_requests: Some(100),
                    remaining_requests: Some(88),
                    reset_requests_at_unix: Some(now + 120),
                    ..RateLimitHeaders::default()
                },
                observed_at_unix: now,
                detail_code: None,
            }
            .to_snapshot(ProviderPreset::OpenRouter);
            self.bindings
                .reconcile_quotas(BTreeMap::from([("or-main".into(), passive.to_json())]))
                .unwrap();
            self.bindings
                .record_usage_entry("or-main", now, 1, 777, 111, 22, Some(0.03))
                .unwrap();

            let mut active = AccountQuotaSnapshot::reported(
                ProviderPreset::OpenRouter,
                Vec::new(),
                BalanceInfo::reported(60.0, "USD"),
            );
            active.source = Some(QuotaSource::ActiveApi);
            active
        }
    }

    probe_and_persist_quotas(
        &bindings,
        Some("or-main"),
        0,
        None,
        |_| Ok(Some("secret-key".into())),
        |_| MidProbeConcurrentWriter {
            bindings: bindings.clone(),
        },
    )
    .await
    .unwrap();

    let stored = ConnectionStore::root_for(&bindings.metadata_path)
        .unwrap()
        .read_quotas();
    let snap = AccountQuotaSnapshot::from_json(&stored["or-main"]).unwrap();
    assert_eq!(snap.balance, BalanceInfo::reported(60.0, "USD"));
    assert!(
        snap.windows
            .iter()
            .any(|w| w.id == "requests" && w.remaining == Some(88.0)),
        "concurrent passive window written mid-probe must be preserved"
    );
    assert_eq!(
        snap.local_usage.as_ref().map(|u| u.today.input_tokens),
        Some(777),
        "concurrent local usage written mid-probe must be preserved"
    );
}

#[test]
fn expired_usage_ledger_clears_stale_persisted_local_usage_on_restore_and_read() {
    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let store = ConnectionStore::root_for(&bindings.metadata_path).unwrap();
    let now = unix_timestamp();

    // Seed quotas.json with stale local_usage from >30 days ago and a ledger whose only
    // bucket has already aged past the 30-UTC-day retention window.
    let stale_ts = now - 45 * 86_400;
    let mut stale_snapshot = AccountQuotaSnapshot::unknown(ProviderPreset::OpenAi);
    stale_snapshot.captured_at_unix = stale_ts;
    stale_snapshot.local_usage = Some(alan_llm::quota::LocalUsageSummary {
        today: alan_llm::quota::UsageTotals {
            requests: 9,
            input_tokens: 9_000,
            output_tokens: 900,
            cached_tokens: 0,
            known_cost_usd: Some(1.25),
        },
        last_7d: alan_llm::quota::UsageTotals {
            requests: 9,
            input_tokens: 9_000,
            output_tokens: 900,
            cached_tokens: 0,
            known_cost_usd: Some(1.25),
        },
        last_30d: alan_llm::quota::UsageTotals {
            requests: 9,
            input_tokens: 9_000,
            output_tokens: 900,
            cached_tokens: 0,
            known_cost_usd: Some(1.25),
        },
        updated_at_unix: stale_ts,
    });
    store
        .record_quota("openai-idle", stale_snapshot.to_json())
        .unwrap();

    let mut expired_ledger = crate::connection::usage_ledger::UsageLedgerDoc::default();
    expired_ledger.record_entry_at(
        "openai-idle",
        stale_ts,
        9,
        9_000,
        900,
        0,
        Some(1.25),
        stale_ts,
    );
    std::fs::create_dir_all(store.usage_ledger_path().parent().unwrap()).unwrap();
    std::fs::write(
        store.usage_ledger_path(),
        serde_json::to_vec_pretty(&expired_ledger).unwrap(),
    )
    .unwrap();

    // 1. Offline CLI/GUI reader must clear stale cached local_usage when all ledger buckets expired.
    let read_back = bindings.read_quotas_with_usage().unwrap();
    let read_snap = AccountQuotaSnapshot::from_json(&read_back["openai-idle"]).unwrap();
    assert_eq!(
        read_snap.local_usage, None,
        "expired usage ledger must clear stale persisted local_usage in read_quotas_with_usage"
    );

    // 2. Host restart restore_quotas() must likewise clear stale local_usage on LlmFs.
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    llmfs.register_account(
        "openai-idle",
        Some(ProviderPreset::OpenAi),
        None,
        Some("https://api.openai.com/v1".into()),
        Some("openai-idle".into()),
        Vec::new(),
    );
    let restored = QuotaRefresher::new(Some(store), llmfs.clone()).restore_quotas();
    assert_eq!(restored, 1);
    let live_snap = llmfs
        .account_quota("openai-idle")
        .expect("restored snapshot");
    assert_eq!(
        live_snap.local_usage, None,
        "expired usage ledger must clear stale local_usage during restore_quotas"
    );
}

#[tokio::test]
async fn passive_headers_do_not_mask_stale_active_billing_snapshot_under_swr() {
    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let connections = openrouter_fixture();
    connections.save_to_path(&bindings.metadata_path).unwrap();
    let profile = &connections.profiles["or-main"];

    let now = unix_timestamp();
    let mut active = AccountQuotaSnapshot::reported(
        ProviderPreset::OpenRouter,
        Vec::new(),
        BalanceInfo::reported(40.0, "USD"),
    );
    active.source = Some(QuotaSource::ActiveApi);
    active.captured_at_unix = now - 300;

    // A fresh passive header arrives 5 seconds ago, advancing captured_at_unix while
    // leaving the active balance 300 seconds old.
    let passive = PassiveQuotaSignal {
        status: 200,
        headers: RateLimitHeaders {
            limit_requests: Some(500),
            remaining_requests: Some(490),
            reset_requests_at_unix: Some(now + 120),
            ..RateLimitHeaders::default()
        },
        observed_at_unix: now - 5,
        detail_code: None,
    }
    .to_snapshot(ProviderPreset::OpenRouter);
    active.merge_passive(&passive);
    assert_eq!(active.captured_at_unix, now - 5);
    assert_eq!(active.effective_active_captured_at_unix(), Some(now - 300));
    assert!(
        !is_snapshot_fresh(Some(&active), profile, 120, now),
        "recent passive headers must not make a 300s-old active billing snapshot appear fresh"
    );

    bindings
        .reconcile_quotas(BTreeMap::from([("or-main".into(), active.to_json())]))
        .unwrap();

    // SWR refresh with 120s TTL must execute an active probe and replace the stale balance.
    let probes = Arc::new(AtomicUsize::new(0));
    probe_and_persist_quotas(
        &bindings,
        Some("or-main"),
        120,
        None,
        |_| Ok(Some("secret-key".into())),
        |preset| CountingProbe {
            preset,
            calls: probes.clone(),
            delay: Duration::ZERO,
            expect_org_header: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(probes.load(Ordering::SeqCst), 1);

    let stored = ConnectionStore::root_for(&bindings.metadata_path)
        .unwrap()
        .read_quotas();
    let refreshed = AccountQuotaSnapshot::from_json(&stored["or-main"]).unwrap();
    assert_eq!(refreshed.balance, BalanceInfo::reported(55.0, "USD"));
    assert!(
        is_snapshot_fresh(Some(&refreshed), profile, 120, unix_timestamp()),
        "freshly probed active snapshot must now satisfy SWR TTL"
    );

    // Repeating SWR refresh within TTL must now be skipped.
    probe_and_persist_quotas(
        &bindings,
        Some("or-main"),
        120,
        None,
        |_| Ok(Some("secret-key".into())),
        |preset| CountingProbe {
            preset,
            calls: probes.clone(),
            delay: Duration::ZERO,
            expect_org_header: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(probes.load(Ordering::SeqCst), 1);
}
