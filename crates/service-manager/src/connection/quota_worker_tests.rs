//! Live `QuotaWorker`, `QuotaSignalSink`, and `ServiceManager::boot` passive-quota tests.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use alan_agent_engine::LlmProvider as ProviderId;
use alan_llm::quota::{
    BalanceInfo, PassiveQuotaSignal, QuotaAvailability, RateLimitHeaders, unix_timestamp,
};
use alan_llm::{MockLlmProvider, TokenUsage};
use anyhow::Result;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::{ConnectionStoreBindings, ConnectionsFile};

#[tokio::test]
async fn worker_flushes_urgent_passive_quota_and_local_usage_ledger_and_restores_across_restart() {
    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let connections: ConnectionsFile = toml::from_str(
        r#"
        version = 1
        [profiles.openai-main]
        provider = "openai_responses"
        credential_id = "openai-key"
        [profiles.openai-main.settings]
        base_url = "https://api.openai.com/v1"
        model = "gpt-5"
        [credentials.openai-key]
        kind = "secret_string"
        provider_family = "openai_responses"
        label = "OpenAI"
        backend = "host_credential_store"
        "#,
    )
    .unwrap();
    connections.save_to_path(&bindings.metadata_path).unwrap();

    #[derive(Debug)]
    struct StubFactory;
    impl crate::LlmClientFactory for StubFactory {
        fn create(
            &self,
            _: &alan_agent_engine::Config,
            _: Option<&str>,
            _: &ConnectionsFile,
        ) -> Result<alan_agent_engine::LlmClient> {
            Ok(alan_agent_engine::LlmClient::new(MockLlmProvider::new()))
        }
    }

    let service = crate::ConnectionService::open(&bindings).unwrap();
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    service
        .attach_callable_registry(
            llmfs.clone(),
            Arc::new(StubFactory),
            alan_agent_engine::Config::default(),
            None,
        )
        .await
        .unwrap();

    // 1. Urgent 429 passive signal flushes promptly to runtime/quotas.json without waiting 15s.
    let now = unix_timestamp();
    assert!(llmfs.merge_passive_quota(
        "openai-main",
        PassiveQuotaSignal {
            status: 429,
            headers: RateLimitHeaders {
                limit_requests: Some(100),
                remaining_requests: Some(0),
                reset_requests_at_unix: Some(now + 60),
                ..RateLimitHeaders::default()
            },
            observed_at_unix: now,
            detail_code: None,
        },
    ));
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if service.runtime_quotas().contains_key("openai-main") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("urgent 429 passive quota must flush immediately");

    // 2. Local usage recording persists to runtime/usage_ledger.json and re-projects onto LlmFs.
    assert!(llmfs.record_account_usage(
        "openai-main",
        &TokenUsage {
            prompt_tokens: 500,
            cached_prompt_tokens: Some(100),
            completion_tokens: 150,
            total_tokens: 650,
            reasoning_tokens: None,
            cache_creation_tokens: None,
            cost_usd: None,
        },
    ));
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if llmfs
                .account_quota("openai-main")
                .and_then(|snap| snap.local_usage)
                .is_some_and(|u| u.today.input_tokens == 500)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("local usage must project onto live /mnt/llm/accounts/<id>/quota");

    service.shutdown_quota_worker().await.unwrap();

    // 3. Restarting ConnectionService restores BOTH passive quota AND local_usage from disk.
    let restarted = crate::ConnectionService::open(&bindings).unwrap();
    let restarted_fs = Arc::new(alan_llmfs::LlmFs::new());
    restarted
        .attach_callable_registry(
            restarted_fs.clone(),
            Arc::new(StubFactory),
            alan_agent_engine::Config::default(),
            None,
        )
        .await
        .unwrap();
    let restored = restarted_fs
        .account_quota("openai-main")
        .expect("restored quota");
    assert_eq!(restored.availability, QuotaAvailability::Reported);
    assert_eq!(restored.balance, BalanceInfo::Unknown);
    assert_eq!(
        restored.local_usage.as_ref().map(|u| u.today.input_tokens),
        Some(500)
    );
    assert_eq!(
        restored
            .local_usage
            .as_ref()
            .and_then(|u| u.today.known_cost_usd),
        None
    );
    restarted.shutdown_quota_worker().await.unwrap();
}

#[derive(Debug)]
struct WireSinkFactory;

impl crate::LlmClientFactory for WireSinkFactory {
    fn create(
        &self,
        base: &alan_agent_engine::Config,
        selected: Option<&str>,
        connections: &ConnectionsFile,
    ) -> Result<alan_agent_engine::LlmClient> {
        self.create_with_quota_sink(base, selected, connections, None)
    }

    fn create_with_quota_sink(
        &self,
        base: &alan_agent_engine::Config,
        selected: Option<&str>,
        connections: &ConnectionsFile,
        quota_sink: Option<alan_llm::quota::QuotaSignalSink>,
    ) -> Result<alan_agent_engine::LlmClient> {
        let mut cfg = base.clone();
        connections.apply_profile_metadata_to_config(selected, &mut cfg)?;
        let mut provider_cfg = cfg.to_provider_config()?;
        if let Some(sink) = quota_sink {
            provider_cfg = provider_cfg.with_quota_sink(sink);
        }
        alan_agent_engine::LlmClient::from_config(provider_cfg)
    }
}

async fn drive_stream_generation(llmfs: &alan_llmfs::LlmFs, account: &str, model: &str) {
    use alan_ap::{Fid, FileServer, OpenMode};
    let clone_path = ["accounts", account, "call", model, "clone"].map(str::to_owned);
    llmfs
        .walk(Fid::ROOT, Fid::new(1), &clone_path)
        .await
        .unwrap();
    llmfs.open(Fid::new(1), OpenMode::ReadWrite).await.unwrap();
    let gen_id = String::from_utf8(llmfs.read(Fid::new(1), 0, 64).await.unwrap()).unwrap();
    llmfs.clunk(Fid::new(1)).await.unwrap();

    let data_path = ["accounts", account, "call", model, &gen_id, "data"].map(str::to_owned);
    llmfs
        .walk(Fid::ROOT, Fid::new(2), &data_path)
        .await
        .unwrap();
    llmfs.open(Fid::new(2), OpenMode::Write).await.unwrap();
    llmfs
        .write(
            Fid::new(2),
            0,
            br#"{"version":2,"messages":[{"role":"user","content":"ping"}]}"#,
        )
        .await
        .unwrap();
    llmfs.clunk(Fid::new(2)).await.unwrap();
}

async fn spawn_mock_openai_sse_server(
    model: &'static str,
    limit_requests: u64,
    remaining_requests: u64,
    prompt_tokens: i32,
    completion_tokens: i32,
) -> (
    std::net::SocketAddr,
    Arc<std::sync::atomic::AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let chat_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let chat_hits_task = chat_hits.clone();

    let server = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let chat_hits = chat_hits_task.clone();
            tokio::spawn(async move {
                let mut req = Vec::new();
                let mut buf = [0u8; 4096];
                let mut header_end = None;
                let mut content_length = 0usize;
                loop {
                    let Ok(n) = socket.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    req.extend_from_slice(&buf[..n]);
                    if header_end.is_none()
                        && let Some(pos) = req.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let headers = String::from_utf8_lossy(&req[..pos]);
                        for line in headers.lines().skip(1) {
                            if let Some((name, value)) = line.split_once(':')
                                && name.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_length = value.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    if let Some(end) = header_end
                        && req.len() >= end + content_length
                    {
                        break;
                    }
                }
                let first_line = String::from_utf8_lossy(&req)
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .to_string();
                let resp = if first_line.starts_with("POST ")
                    && first_line.contains("/chat/completions")
                {
                    chat_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let total_tokens = prompt_tokens + completion_tokens;
                    let chunk = serde_json::json!({
                        "id": "cmpl-test",
                        "object": "chat.completion.chunk",
                        "created": 0,
                        "model": model,
                        "choices": [{
                            "index": 0,
                            "delta": {"content": "ok"},
                            "finish_reason": "stop"
                        }],
                        "usage": {
                            "prompt_tokens": prompt_tokens,
                            "completion_tokens": completion_tokens,
                            "total_tokens": total_tokens
                        }
                    });
                    let body = format!("data: {chunk}\n\ndata: [DONE]\n\n");
                    format!(
                        "HTTP/1.1 200 OK\r\n\
                         content-type: text/event-stream\r\n\
                         x-ratelimit-limit-requests: {limit_requests}\r\n\
                         x-ratelimit-remaining-requests: {remaining_requests}\r\n\
                         x-ratelimit-reset-requests: 30s\r\n\
                         content-length: {}\r\n\
                         connection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else {
                    let body = serde_json::json!({
                        "object": "list",
                        "data": [{"id": model}]
                    })
                    .to_string();
                    format!(
                        "HTTP/1.1 200 OK\r\n\
                         content-type: application/json\r\n\
                         content-length: {}\r\n\
                         connection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                };
                let _ = socket.write_all(resp.as_bytes()).await;
            });
        }
    });

    (addr, chat_hits, server)
}

#[tokio::test]
async fn connection_service_wires_quota_signal_sink_into_published_callables() {
    let (addr, chat_hits, server) =
        spawn_mock_openai_sse_server("test-model", 200, 199, 10, 5).await;

    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let mut connections = ConnectionsFile::default();
    let now = chrono::Utc::now();
    connections.profiles.insert(
        "local-openai".into(),
        crate::ConnectionProfile {
            provider: ProviderId::OpenAiChatCompletionsCompatible,
            label: None,
            credential_id: None,
            created_at: now,
            updated_at: now,
            source: "managed".into(),
            settings: BTreeMap::from([
                ("base_url".into(), format!("http://{addr}/v1")),
                ("model".into(), "test-model".into()),
                ("auth_mode".into(), "none".into()),
            ]),
        },
    );
    connections.save_to_path(&bindings.metadata_path).unwrap();

    let service = crate::ConnectionService::open(&bindings).unwrap();
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    service
        .attach_callable_registry(
            llmfs.clone(),
            Arc::new(WireSinkFactory),
            alan_agent_engine::Config::default(),
            None,
        )
        .await
        .unwrap();

    drive_stream_generation(&llmfs, "local-openai", "test-model").await;

    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(snap) = llmfs.account_quota("local-openai")
                && snap
                    .windows
                    .iter()
                    .any(|w| w.id == "requests" && w.remaining == Some(199.0))
                && snap
                    .local_usage
                    .as_ref()
                    .is_some_and(|u| u.today.input_tokens == 10 && u.today.output_tokens == 5)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("live HTTP call must populate BOTH passive headers AND local_usage on /mnt/llm");

    assert_eq!(chat_hits.load(std::sync::atomic::Ordering::SeqCst), 1);
    server.abort();
    service.shutdown_quota_worker().await.unwrap();

    let persisted = service.runtime_quotas();
    assert_eq!(persisted["local-openai"]["availability"], "reported");
    assert_eq!(persisted["local-openai"]["windows"][0]["remaining"], 199.0);
}

#[tokio::test]
async fn service_manager_boot_wires_quota_sink_into_bootstrapped_default_client() {
    let (addr, chat_hits, server) =
        spawn_mock_openai_sse_server("boot-model", 500, 497, 12, 4).await;

    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let now = chrono::Utc::now();
    let mut connections = ConnectionsFile {
        default_profile: Some("boot-acct".into()),
        ..ConnectionsFile::default()
    };
    connections.profiles.insert(
        "boot-acct".into(),
        crate::ConnectionProfile {
            provider: ProviderId::OpenAiChatCompletionsCompatible,
            label: None,
            credential_id: None,
            created_at: now,
            updated_at: now,
            source: "managed".into(),
            settings: BTreeMap::from([
                ("base_url".into(), format!("http://{addr}/v1")),
                ("model".into(), "boot-model".into()),
                ("auth_mode".into(), "none".into()),
            ]),
        },
    );
    connections.save_to_path(&bindings.metadata_path).unwrap();

    let mut cfg = crate::ServiceManagerConfig::ephemeral(
        alan_agent_engine::AgentProcessConfig::default(),
        crate::ProcessLaunchContext::root(),
        alan_agent_engine::LlmClient::new(MockLlmProvider::new()),
        alan_agent_engine::ToolRegistry::new(),
    );
    cfg.connection_store = Some(bindings);
    cfg.llm_factory = Arc::new(WireSinkFactory);

    let manager = crate::ServiceManager::boot(cfg).await.unwrap();
    let llmfs = manager
        .connection()
        .shared_llmfs()
        .await
        .expect("llmfs attached");

    drive_stream_generation(&llmfs, "boot-acct", "boot-model").await;

    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(snap) = llmfs.account_quota("boot-acct")
                && snap
                    .windows
                    .iter()
                    .any(|w| w.id == "requests" && w.remaining == Some(497.0))
                && snap
                    .local_usage
                    .as_ref()
                    .is_some_and(|u| u.today.input_tokens == 12 && u.today.output_tokens == 4)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("bootstrapped default client must emit passive quota headers and local_usage");

    assert_eq!(chat_hits.load(std::sync::atomic::Ordering::SeqCst), 1);
    server.abort();
    manager.shutdown().await.unwrap();
}

#[tokio::test]
async fn worker_retains_usage_deltas_across_transient_ledger_write_failure() {
    use super::{ConnectionStore, WorkerState, drain_quota_sync};
    use alan_llm::routing::ProviderPreset;

    let temp = tempfile::tempdir().unwrap();
    let store = ConnectionStore::root_for(&temp.path().join("connections.toml")).unwrap();
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    llmfs.register_account(
        "retry-acct",
        Some(ProviderPreset::OpenAi),
        None,
        Some("https://api.openai.com/v1".into()),
        Some("retry-acct".into()),
        Vec::new(),
    );

    // Force `usage_ledger.json` persistence to fail transiently by placing a directory at the target path.
    let ledger_path = store.usage_ledger_path();
    std::fs::create_dir_all(&ledger_path).unwrap();

    let mut state = WorkerState::default();
    assert!(llmfs.record_account_usage(
        "retry-acct",
        &alan_llm::TokenUsage {
            prompt_tokens: 320,
            completion_tokens: 80,
            total_tokens: 400,
            reasoning_tokens: None,
            cached_prompt_tokens: Some(40),
            cache_creation_tokens: None,
            cost_usd: Some(0.05),
        },
    ));

    drain_quota_sync(Some(&store), &llmfs, None, &mut state, false);
    assert_eq!(
        state.pending_usage_batches.len(),
        1,
        "failed ledger persistence must retain settled deltas for retry"
    );
    assert!(
        state.passive_flush_deadline.is_some(),
        "failed ledger persistence must schedule retry deadline"
    );

    // Clear the transient failure and flush again; retained deltas must land intact.
    std::fs::remove_dir(&ledger_path).unwrap();
    drain_quota_sync(Some(&store), &llmfs, None, &mut state, true);
    assert!(state.pending_usage_batches.is_empty());

    let summary = store
        .usage_summary_for_account("retry-acct")
        .unwrap()
        .expect("retried usage persisted to ledger");
    assert_eq!(summary.today.requests, 1);
    assert_eq!(summary.today.input_tokens, 320);
    assert_eq!(summary.today.output_tokens, 80);
    assert_eq!(summary.today.cached_tokens, 40);
    assert_eq!(summary.today.known_cost_usd, Some(0.05));

    let live = llmfs.account_quota("retry-acct").expect("live quota");
    assert_eq!(
        live.local_usage.as_ref().map(|u| u.today.input_tokens),
        Some(320)
    );
}

#[test]
fn usage_ledger_idempotent_batch_retry_never_double_counts_after_committed_write() {
    use super::ConnectionStore;

    let temp = tempfile::tempdir().unwrap();
    let store = ConnectionStore::root_for(&temp.path().join("connections.toml")).unwrap();
    let now = super::unix_now();
    let delta = alan_llmfs::AccountUsageDelta {
        account: "idempotent-acct".into(),
        observed_at_unix: now,
        requests: 1,
        input_tokens: 500,
        output_tokens: 125,
        cached_tokens: 50,
        known_cost_usd: Some(0.04),
    };

    // First write commits batch-1.
    let first = store
        .record_usage_deltas_idempotent("batch-1", std::slice::from_ref(&delta))
        .unwrap();
    assert_eq!(first["idempotent-acct"].today.requests, 1);
    assert_eq!(first["idempotent-acct"].today.input_tokens, 500);

    // Replaying the same batch_id (e.g. after a post-rename sync_all failure) must NOT double-count.
    let replayed = store
        .record_usage_deltas_idempotent("batch-1", std::slice::from_ref(&delta))
        .unwrap();
    assert_eq!(replayed["idempotent-acct"].today.requests, 1);
    assert_eq!(replayed["idempotent-acct"].today.input_tokens, 500);
    assert_eq!(replayed["idempotent-acct"].today.known_cost_usd, Some(0.04));

    // A new distinct batch_id still accumulates normally.
    let next = store
        .record_usage_deltas_idempotent("batch-2", std::slice::from_ref(&delta))
        .unwrap();
    assert_eq!(next["idempotent-acct"].today.requests, 2);
    assert_eq!(next["idempotent-acct"].today.input_tokens, 1_000);
}

#[test]
fn worker_reprojects_idle_accounts_local_usage_across_utc_midnight_and_30d_expiry() {
    use super::{ConnectionStore, WorkerState, reproject_local_usage_rollover};
    use alan_llm::routing::ProviderPreset;

    let temp = tempfile::tempdir().unwrap();
    let store = ConnectionStore::root_for(&temp.path().join("connections.toml")).unwrap();
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    for id in ["idle-recent", "idle-expired"] {
        llmfs.register_account(
            id,
            Some(ProviderPreset::OpenAi),
            None,
            Some("https://api.openai.com/v1".into()),
            Some(id.into()),
            Vec::new(),
        );
    }

    // Day 0 at 23:30 UTC (2026-06-15T23:30:00Z).
    let day0 = 1_781_566_200_i64;
    // Day 1 at 00:05 UTC (2026-06-16T00:05:00Z) — right after UTC midnight rollover.
    let day1 = day0 + 35 * 60;
    // 30 days before Day 1 (already outside [0..30) on Day 1).
    let aged_out = day0 - 29 * 86_400;

    let mut ledger = crate::connection::usage_ledger::UsageLedgerDoc::default();
    ledger.record_entry_at("idle-recent", day0, 2, 1_000, 200, 0, Some(0.10), day0);
    ledger.record_entry_at("idle-expired", aged_out, 3, 2_000, 300, 0, Some(0.20), day0);
    std::fs::create_dir_all(store.usage_ledger_path().parent().unwrap()).unwrap();
    std::fs::write(
        store.usage_ledger_path(),
        serde_json::to_vec_pretty(&ledger).unwrap(),
    )
    .unwrap();

    // Seed initial Day 0 live summaries on LlmFs.
    assert!(llmfs.update_account_local_usage(
        "idle-recent",
        ledger.summary_for_account("idle-recent", day0).unwrap()
    ));
    assert!(llmfs.update_account_local_usage(
        "idle-expired",
        ledger.summary_for_account("idle-expired", day0).unwrap()
    ));

    let mut state = WorkerState {
        last_usage_utc_day: Some(day0.div_euclid(86_400)),
        ..WorkerState::default()
    };

    // Roll over to Day 1 without any new LLM requests.
    reproject_local_usage_rollover(Some(&store), &llmfs, &mut state, day1);
    assert_eq!(state.last_usage_utc_day, Some(day1.div_euclid(86_400)));

    let recent_live = llmfs.account_quota("idle-recent").unwrap();
    let recent_usage = recent_live.local_usage.expect("recent still in 7d/30d");
    assert_eq!(
        recent_usage.today.requests, 0,
        "yesterday's usage must drop out of `today` after UTC midnight"
    );
    assert_eq!(recent_usage.last_7d.requests, 2);
    assert_eq!(recent_usage.last_30d.requests, 2);

    let expired_live = llmfs.account_quota("idle-expired").unwrap();
    assert_eq!(
        expired_live.local_usage, None,
        "30d-expired idle account must clear live local_usage on rollover"
    );

    // Persisted quotas.json must also reflect both updated/cleared summaries.
    let persisted = store.read_quotas();
    let persisted_recent =
        alan_llm::quota::AccountQuotaSnapshot::from_json(&persisted["idle-recent"]).unwrap();
    assert_eq!(persisted_recent.local_usage.unwrap().today.requests, 0);
    let persisted_expired =
        alan_llm::quota::AccountQuotaSnapshot::from_json(&persisted["idle-expired"]).unwrap();
    assert_eq!(persisted_expired.local_usage, None);
}

#[tokio::test]
async fn hanging_quota_probe_does_not_block_passive_usage_persistence_or_shutdown() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let connections: ConnectionsFile = toml::from_str(
        r#"
        version = 1
        [profiles.or-slow]
        provider = "openrouter"
        credential_id = "or-key"
        [profiles.or-slow.settings]
        base_url = "https://openrouter.ai/api/v1"
        model = "anthropic/claude-sonnet-4"
        [credentials.or-key]
        kind = "secret_string"
        provider_family = "openrouter"
        label = "OpenRouter"
        backend = "host_credential_store"
        "#,
    )
    .unwrap();
    connections.save_to_path(&bindings.metadata_path).unwrap();

    #[derive(Debug)]
    struct SlowProbeFactory {
        allow_credential: Arc<AtomicBool>,
    }
    impl crate::LlmClientFactory for SlowProbeFactory {
        fn create(
            &self,
            _: &alan_agent_engine::Config,
            _: Option<&str>,
            _: &ConnectionsFile,
        ) -> Result<alan_agent_engine::LlmClient> {
            Ok(alan_agent_engine::LlmClient::new(MockLlmProvider::new()))
        }

        fn quota_credential(&self, _: &str, _: &ConnectionsFile) -> Result<Option<String>> {
            Ok(self
                .allow_credential
                .load(Ordering::SeqCst)
                .then(|| "or-secret".into()))
        }
    }

    struct DropFlag(Arc<AtomicBool>);
    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    struct HangingProbe {
        preset: alan_llm::routing::ProviderPreset,
        started: Arc<tokio::sync::Notify>,
        started_flag: Arc<AtomicBool>,
        dropped_flag: Arc<AtomicBool>,
    }

    #[async_trait::async_trait]
    impl alan_llm::quota::QuotaProbe for HangingProbe {
        fn preset(&self) -> alan_llm::routing::ProviderPreset {
            self.preset
        }

        async fn probe(&self, _credential: Option<&str>) -> alan_llm::quota::AccountQuotaSnapshot {
            let _guard = DropFlag(self.dropped_flag.clone());
            self.started_flag.store(true, Ordering::SeqCst);
            self.started.notify_waiters();
            std::future::pending().await
        }
    }

    let allow_credential = Arc::new(AtomicBool::new(false));
    let service = crate::ConnectionService::open(&bindings).unwrap();
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    service
        .attach_callable_registry(
            llmfs.clone(),
            Arc::new(SlowProbeFactory {
                allow_credential: allow_credential.clone(),
            }),
            alan_agent_engine::Config::default(),
            None,
        )
        .await
        .unwrap();
    // Replace the default worker with one backed by a deterministic hanging probe
    // before enabling credentials so no real HTTP request is ever sent.
    service.shutdown_quota_worker().await.unwrap();
    allow_credential.store(true, Ordering::SeqCst);

    let started = Arc::new(tokio::sync::Notify::new());
    let started_flag = Arc::new(AtomicBool::new(false));
    let dropped_flag = Arc::new(AtomicBool::new(false));
    {
        let started = started.clone();
        let started_flag = started_flag.clone();
        let dropped_flag = dropped_flag.clone();
        service.start_quota_worker_with_probe(llmfs.clone(), move |preset| HangingProbe {
            preset,
            started: started.clone(),
            started_flag: started_flag.clone(),
            dropped_flag: dropped_flag.clone(),
        });
    }

    // Wait until the periodic worker's probe is genuinely in flight and stalled.
    tokio::time::timeout(Duration::from_secs(2), async {
        while !started_flag.load(Ordering::SeqCst) {
            started.notified().await;
        }
    })
    .await
    .expect("worker must start the active quota probe");
    assert!(!dropped_flag.load(Ordering::SeqCst));

    // While the probe is stalled forever, urgent 429 passive updates and settled
    // local usage MUST still flush and project promptly.
    let now = unix_timestamp();
    assert!(llmfs.merge_passive_quota(
        "or-slow",
        PassiveQuotaSignal {
            status: 429,
            headers: RateLimitHeaders {
                limit_requests: Some(50),
                remaining_requests: Some(0),
                reset_requests_at_unix: Some(now + 60),
                ..RateLimitHeaders::default()
            },
            observed_at_unix: now,
            detail_code: None,
        },
    ));
    assert!(llmfs.record_account_usage(
        "or-slow",
        &TokenUsage {
            prompt_tokens: 321,
            cached_prompt_tokens: None,
            completion_tokens: 45,
            total_tokens: 366,
            reasoning_tokens: None,
            cache_creation_tokens: None,
            cost_usd: Some(0.01),
        },
    ));

    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            let has_persisted = service.runtime_quotas().contains_key("or-slow");
            let has_usage = llmfs
                .account_quota("or-slow")
                .and_then(|snap| snap.local_usage)
                .is_some_and(|u| u.today.input_tokens == 321);
            if has_persisted && has_usage {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("passive quota & local usage must persist while probe is hanging");

    // Shutdown must abort the hanging probe promptly rather than blocking on it.
    tokio::time::timeout(Duration::from_secs(1), service.shutdown_quota_worker())
        .await
        .expect("worker shutdown must abort hanging probe promptly")
        .unwrap();
    tokio::time::timeout(Duration::from_secs(1), async {
        while !dropped_flag.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("aborted hanging probe future must be dropped on shutdown");
}

#[test]
fn active_probe_completion_defers_pending_post_turn_refresh_by_min_interval() {
    use super::{POST_TURN_MIN_INTERVAL_SECS, WorkerState};

    let connections: ConnectionsFile = toml::from_str(
        r#"
        version = 1
        [profiles.or-main]
        provider = "openrouter"
        credential_id = "or-key"
        [profiles.or-main.settings]
        base_url = "https://openrouter.ai/api/v1"
        [credentials.or-key]
        kind = "secret_string"
        provider_family = "openrouter"
        label = "OpenRouter"
        backend = "host_credential_store"
        "#,
    )
    .unwrap();
    let llmfs = alan_llmfs::LlmFs::new();
    let mut state = WorkerState::default();

    // 1. Turn completes while an in-flight periodic probe has not returned yet -> 20s deadline.
    let before = tokio::time::Instant::now();
    state.schedule_post_turn("or-main", &connections, &llmfs);
    let initial = state.pending_post_turn["or-main"];
    assert!(
        initial.saturating_duration_since(before) < Duration::from_secs(30),
        "initial post-turn deadline should be ~20s"
    );

    // 2. Periodic probe returns before the 20s deadline -> pending deadline must move forward
    //    to at least POST_TURN_MIN_INTERVAL_SECS (60s) and remaining_post_turn_wait_secs > 0.
    let now = unix_timestamp();
    let mut outcomes = BTreeMap::new();
    outcomes.insert(
        "or-main".into(),
        (
            QuotaAvailability::Reported,
            Some(alan_llm::quota::QuotaSource::ActiveApi),
        ),
    );
    state.apply_outcomes(outcomes, now);

    let deferred = state.pending_post_turn["or-main"];
    assert!(
        deferred.saturating_duration_since(before)
            >= Duration::from_secs(u64::try_from(POST_TURN_MIN_INTERVAL_SECS).unwrap() - 1),
        "active probe completion must push pending post-turn deadline forward by min interval"
    );
    assert_eq!(
        state.remaining_post_turn_wait_secs("or-main", &llmfs, now + 10),
        u64::try_from(POST_TURN_MIN_INTERVAL_SECS - 10).unwrap()
    );
    assert_eq!(
        state.remaining_post_turn_wait_secs("or-main", &llmfs, now + POST_TURN_MIN_INTERVAL_SECS),
        0
    );
}
