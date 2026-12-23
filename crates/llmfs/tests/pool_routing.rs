#![allow(clippy::expect_used, reason = "integration test helpers")]
//! Pool routing contracts: pre-stream failover, explicit cross-model fallback,
//! and fail-closed boundaries (ADR-0065 §7).

#![cfg_attr(test, allow(clippy::unwrap_used, reason = "test fixtures fail fast"))]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use alan_ap::{ErrorCode, Fid, FileServer, OpenMode};
use alan_llm::{
    ChatgptSubscriptionLimitError, ChatgptSubscriptionLimitKind, GenerationRequest,
    GenerationResponse, LlmProvider, StreamChunk, TokenUsage, mock::MockLlmProvider,
};
use alan_llmfs::{Candidate, LlmFs, PoolRules, PoolStrategy, SubtreeFs};

const REQUEST: &[u8] = br#"{"version":2,"messages":[{"role":"user","content":"hi"}]}"#;

/// Fails every `generate_stream` with a retryable pre-stream quota failure.
struct QuotaExhausted {
    calls: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl LlmProvider for QuotaExhausted {
    async fn generate_stream(
        &mut self,
        _: GenerationRequest,
    ) -> anyhow::Result<tokio::sync::mpsc::Receiver<StreamChunk>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(anyhow::Error::new(ChatgptSubscriptionLimitError {
            kind: ChatgptSubscriptionLimitKind::SharedUsageLimitExceeded,
        }))
    }

    fn provider_name(&self) -> &'static str {
        "quota-exhausted"
    }
}

/// Fails every `generate_stream` with an unclassified (fail-closed) error.
struct HardFailure {
    calls: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl LlmProvider for HardFailure {
    async fn generate_stream(
        &mut self,
        _: GenerationRequest,
    ) -> anyhow::Result<tokio::sync::mpsc::Receiver<StreamChunk>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(anyhow::anyhow!("unclassified transport failure"))
    }

    fn provider_name(&self) -> &'static str {
        "hard-failure"
    }
}

/// Emits one text chunk then a mid-stream error finish reason.
struct MidStreamFailure {
    calls: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl LlmProvider for MidStreamFailure {
    async fn generate_stream(
        &mut self,
        _: GenerationRequest,
    ) -> anyhow::Result<tokio::sync::mpsc::Receiver<StreamChunk>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        tokio::spawn(async move {
            let _ = tx
                .send(StreamChunk {
                    text: Some("partial".into()),
                    thinking: None,
                    thinking_signature: None,
                    redacted_thinking: None,
                    usage: None,
                    provider_response_id: None,
                    provider_response_status: None,
                    sequence_number: None,
                    tool_call_delta: None,
                    is_finished: false,
                    finish_reason: None,
                })
                .await;
            let _ = tx
                .send(StreamChunk {
                    text: None,
                    thinking: None,
                    thinking_signature: None,
                    redacted_thinking: None,
                    usage: None,
                    provider_response_id: None,
                    provider_response_status: None,
                    sequence_number: None,
                    tool_call_delta: None,
                    is_finished: true,
                    finish_reason: Some("stream_error:parse".into()),
                })
                .await;
        });
        Ok(rx)
    }

    fn provider_name(&self) -> &'static str {
        "mid-stream-failure"
    }
}

fn ok_provider() -> Box<dyn LlmProvider> {
    Box::new(MockLlmProvider::new().with_response(GenerationResponse {
        content: "ok".into(),
        thinking: None,
        thinking_signature: None,
        redacted_thinking: Vec::new(),
        tool_calls: Vec::new(),
        usage: Some(TokenUsage {
            prompt_tokens: 1,
            completion_tokens: 1,
            total_tokens: 2,
            ..Default::default()
        }),
        finish_reason: None,
        provider_response_id: None,
        provider_response_status: None,
        warnings: Vec::new(),
    }))
}

async fn open_clone(fs: &impl FileServer, path: &[&str], fid: Fid) -> Result<String, ErrorCode> {
    let names: Vec<String> = path.iter().map(|s| s.to_string()).collect();
    fs.walk(Fid::ROOT, fid, &names).await?;
    fs.open(fid, OpenMode::ReadWrite).await?;
    let id = String::from_utf8(fs.read(fid, 0, 64).await.unwrap()).unwrap();
    fs.clunk(fid).await.unwrap();
    Ok(id)
}

async fn commit(
    fs: &impl FileServer,
    path: &[&str],
    fid: Fid,
    body: &[u8],
) -> Result<(), ErrorCode> {
    let names: Vec<String> = path.iter().map(|s| s.to_string()).collect();
    fs.walk(Fid::ROOT, fid, &names).await?;
    fs.open(fid, OpenMode::Write).await?;
    fs.write(fid, 0, body).await?;
    fs.clunk(fid).await
}

async fn read_status(fs: &impl FileServer, path: &[&str], fid: Fid) -> serde_json::Value {
    let names: Vec<String> = path.iter().map(|s| s.to_string()).collect();
    fs.walk(Fid::ROOT, fid, &names).await.unwrap();
    fs.open(fid, OpenMode::Read).await.unwrap();
    let bytes = fs.read(fid, 0, 65536).await.unwrap();
    fs.clunk(fid).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// Read the routing event log (one JSON record per line) from offset 0.
async fn read_routing_events(fs: &LlmFs, fid: Fid) -> Vec<serde_json::Value> {
    fs.walk(Fid::ROOT, fid, &["events".into()]).await.unwrap();
    fs.open(fid, OpenMode::Read).await.unwrap();
    let bytes = fs.read(fid, 0, 65536).await.unwrap();
    fs.clunk(fid).await.unwrap();
    String::from_utf8(bytes)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

async fn drain_events(fs: &impl FileServer, path: &[&str], fid: Fid) -> String {
    let names: Vec<String> = path.iter().map(|s| s.to_string()).collect();
    fs.walk(Fid::ROOT, fid, &names).await.unwrap();
    fs.open(fid, OpenMode::Read).await.unwrap();
    let mut acc = String::new();
    let mut offset = 0u64;
    loop {
        let chunk = tokio::time::timeout(Duration::from_millis(500), fs.read(fid, offset, 65536))
            .await
            .expect("events stalled")
            .unwrap();
        offset += chunk.len() as u64;
        acc.push_str(&String::from_utf8_lossy(&chunk));
        if acc.contains("\"done\"") || acc.contains("\"error\"") {
            break;
        }
    }
    acc
}

fn pool_fs(first: Box<dyn LlmProvider>, second: Box<dyn LlmProvider>, cross_model: bool) -> LlmFs {
    let fs = LlmFs::new();
    fs.register_account(
        "acc1",
        None,
        None,
        None,
        Some("ref1".into()),
        vec![("m1".to_string(), first)],
    );
    fs.register_account(
        "acc2",
        None,
        None,
        None,
        Some("ref2".into()),
        vec![("m1".to_string(), second)],
    );
    fs.register_pool(
        "coding",
        PoolRules::new(
            PoolStrategy::Ordered,
            vec![Candidate::new("acc1", "m1"), Candidate::new("acc2", "m1")],
        )
        .with_cross_model_fallback(cross_model),
    );
    fs
}

#[tokio::test]
async fn pre_stream_retryable_failure_fails_over_to_second_account() {
    let first_calls = Arc::new(AtomicUsize::new(0));
    let fs = pool_fs(
        Box::new(QuotaExhausted {
            calls: first_calls.clone(),
        }),
        ok_provider(),
        false,
    );

    let id = open_clone(&fs, &["pools", "coding", "clone"], Fid::new(1))
        .await
        .unwrap();
    commit(&fs, &["pools", "coding", &id, "data"], Fid::new(2), REQUEST)
        .await
        .unwrap();

    let events = drain_events(&fs, &["pools", "coding", &id, "events"], Fid::new(3)).await;
    assert!(
        events.contains("\"done\""),
        "second account completed: {events}"
    );
    assert_eq!(first_calls.load(Ordering::SeqCst), 1);

    // Provenance names the account that actually served the request.
    let status = read_status(&fs, &["pools", "coding", &id, "status"], Fid::new(4)).await;
    assert_eq!(status["status"], "done");
    assert_eq!(status["provenance"]["actual_account"], "acc2");
    assert_eq!(status["provenance"]["actual_model"], "m1");

    // A cooldown was recorded for the failing account and is inspectable.
    let cooldown = read_status(&fs, &["accounts", "acc1", "cooldown"], Fid::new(5)).await;
    assert_eq!(cooldown["cooldown"]["active"], true);
    assert_eq!(cooldown["cooldown"]["kind"], "quota_window_exhausted");

    // The routing event stream carries cooldown + fallback + selection records.
    let routing = read_routing_events(&fs, Fid::new(6)).await;
    let kinds: Vec<&str> = routing
        .iter()
        .filter_map(|record| record["kind"].as_str())
        .collect();
    assert!(kinds.contains(&"cooldown"), "kinds: {kinds:?}");
    assert!(kinds.contains(&"fallback"), "kinds: {kinds:?}");
    assert!(kinds.contains(&"selection"), "kinds: {kinds:?}");
}

#[tokio::test]
async fn fail_closed_error_does_not_retry_or_fall_back() {
    let first_calls = Arc::new(AtomicUsize::new(0));
    let second_calls = Arc::new(AtomicUsize::new(0));
    let fs = pool_fs(
        Box::new(HardFailure {
            calls: first_calls.clone(),
        }),
        Box::new(HardFailure {
            calls: second_calls.clone(),
        }),
        false,
    );

    let id = open_clone(&fs, &["pools", "coding", "clone"], Fid::new(1))
        .await
        .unwrap();
    // A fail-closed pool surfaces the failure at commit time (clunk), not as a
    // silent success.
    let commit_result = commit(&fs, &["pools", "coding", &id, "data"], Fid::new(2), REQUEST).await;
    assert_eq!(commit_result, Err(ErrorCode::Io));

    let events = drain_events(&fs, &["pools", "coding", &id, "events"], Fid::new(3)).await;
    assert!(events.contains("\"error\""), "fail-closed error: {events}");
    assert_eq!(first_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        second_calls.load(Ordering::SeqCst),
        0,
        "a fail-closed error must not try the next candidate"
    );
}

#[tokio::test]
async fn mid_stream_failure_fails_closed_without_retry() {
    let first_calls = Arc::new(AtomicUsize::new(0));
    let second_calls = Arc::new(AtomicUsize::new(0));
    let fs = pool_fs(
        Box::new(MidStreamFailure {
            calls: first_calls.clone(),
        }),
        Box::new(MockLlmProvider::new()),
        false,
    );

    let id = open_clone(&fs, &["pools", "coding", "clone"], Fid::new(1))
        .await
        .unwrap();
    commit(&fs, &["pools", "coding", &id, "data"], Fid::new(2), REQUEST)
        .await
        .unwrap();

    let events = drain_events(&fs, &["pools", "coding", &id, "events"], Fid::new(3)).await;
    assert!(
        events.contains("partial"),
        "streamed before failure: {events}"
    );
    assert!(events.contains("\"error\""), "terminal error: {events}");
    assert_eq!(first_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        second_calls.load(Ordering::SeqCst),
        0,
        "mid-stream failure must not retry another account"
    );
}

#[tokio::test]
async fn cross_model_fallback_is_not_attempted_without_explicit_rules() {
    let first_calls = Arc::new(AtomicUsize::new(0));
    let fs = LlmFs::new();
    fs.register_account(
        "acc1",
        None,
        None,
        None,
        None,
        vec![(
            "m1".to_string(),
            Box::new(QuotaExhausted {
                calls: first_calls.clone(),
            }) as Box<dyn LlmProvider>,
        )],
    );
    fs.register_account(
        "acc2",
        None,
        None,
        None,
        None,
        vec![("m2".to_string(), ok_provider())],
    );
    // Same-model candidate first, then a different-model candidate; cross-model
    // fallback is NOT enabled.
    fs.register_pool(
        "coding",
        PoolRules::new(
            PoolStrategy::Ordered,
            vec![Candidate::new("acc1", "m1"), Candidate::new("acc2", "m2")],
        ),
    );

    let id = open_clone(&fs, &["pools", "coding", "clone"], Fid::new(1))
        .await
        .unwrap();
    // Without explicit cross-model rules the pool fails closed at commit time.
    let commit_result = commit(&fs, &["pools", "coding", &id, "data"], Fid::new(2), REQUEST).await;
    assert_eq!(commit_result, Err(ErrorCode::Io));

    let events = drain_events(&fs, &["pools", "coding", &id, "events"], Fid::new(3)).await;
    assert!(
        events.contains("\"error\""),
        "no cross-model fallback without explicit rules: {events}"
    );
    assert_eq!(first_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn explicit_cross_model_fallback_reports_provenance() {
    let first_calls = Arc::new(AtomicUsize::new(0));
    let fs = LlmFs::new();
    fs.register_account(
        "acc1",
        None,
        None,
        None,
        None,
        vec![(
            "m1".to_string(),
            Box::new(QuotaExhausted {
                calls: first_calls.clone(),
            }) as Box<dyn LlmProvider>,
        )],
    );
    fs.register_account(
        "acc2",
        None,
        None,
        None,
        None,
        vec![("m2".to_string(), ok_provider())],
    );
    fs.register_pool(
        "coding",
        PoolRules::new(
            PoolStrategy::Ordered,
            vec![Candidate::new("acc1", "m1"), Candidate::new("acc2", "m2")],
        )
        .with_cross_model_fallback(true),
    );

    let id = open_clone(&fs, &["pools", "coding", "clone"], Fid::new(1))
        .await
        .unwrap();
    commit(&fs, &["pools", "coding", &id, "data"], Fid::new(2), REQUEST)
        .await
        .unwrap();

    let events = drain_events(&fs, &["pools", "coding", &id, "events"], Fid::new(3)).await;
    assert!(events.contains("\"done\""), "fallback completed: {events}");

    let status = read_status(&fs, &["pools", "coding", &id, "status"], Fid::new(4)).await;
    assert_eq!(status["provenance"]["actual_account"], "acc2");
    assert_eq!(status["provenance"]["actual_model"], "m2");
}

#[tokio::test]
async fn pool_events_stream_records_selection_and_cooldown() {
    let first_calls = Arc::new(AtomicUsize::new(0));
    let fs = pool_fs(
        Box::new(QuotaExhausted {
            calls: first_calls.clone(),
        }),
        ok_provider(),
        false,
    );
    let id = open_clone(&fs, &["pools", "coding", "clone"], Fid::new(1))
        .await
        .unwrap();
    commit(&fs, &["pools", "coding", &id, "data"], Fid::new(2), REQUEST)
        .await
        .unwrap();
    let _ = drain_events(&fs, &["pools", "coding", &id, "events"], Fid::new(3)).await;

    // Read the routing event log from offset 0.
    fs.walk(Fid::ROOT, Fid::new(4), &["events".into()])
        .await
        .unwrap();
    fs.open(Fid::new(4), OpenMode::Read).await.unwrap();
    let bytes = fs.read(Fid::new(4), 0, 65536).await.unwrap();
    let text = String::from_utf8(bytes).unwrap();
    let kinds: Vec<String> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter_map(|record| record["kind"].as_str().map(str::to_string))
        .collect();
    assert!(kinds.contains(&"cooldown".to_string()), "kinds: {kinds:?}");
    assert!(kinds.contains(&"fallback".to_string()), "kinds: {kinds:?}");
    assert!(kinds.contains(&"selection".to_string()), "kinds: {kinds:?}");
}

#[tokio::test]
async fn account_call_and_pool_are_duck_typed() {
    let fs = pool_fs(ok_provider(), ok_provider(), false);
    // Both surfaces expose the identical callable layout.
    for path in [
        vec!["accounts", "acc1", "call", "m1"],
        vec!["pools", "coding"],
    ] {
        let listing = {
            let names: Vec<String> = path.iter().map(|s| s.to_string()).collect();
            fs.walk(Fid::ROOT, Fid::new(1), &names).await.unwrap();
            fs.open(Fid::new(1), OpenMode::Read).await.unwrap();
            let bytes = fs.read(Fid::new(1), 0, 4096).await.unwrap();
            fs.clunk(Fid::new(1)).await.unwrap();
            String::from_utf8(bytes).unwrap()
        };
        for entry in ["clone", "evaluate", "decide", "capabilities", "meter"] {
            assert!(
                listing.lines().any(|line| line == entry),
                "{path:?} lists {entry}: {listing:?}"
            );
        }
    }
}

struct AsyncHandshakeFailure(&'static str);

#[async_trait::async_trait]
impl LlmProvider for AsyncHandshakeFailure {
    async fn generate_stream(
        &mut self,
        _: GenerationRequest,
    ) -> anyhow::Result<tokio::sync::mpsc::Receiver<StreamChunk>> {
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        let reason = self.0;
        tokio::spawn(async move {
            tokio::task::yield_now().await;
            tx.send(StreamChunk {
                text: None,
                thinking: None,
                thinking_signature: None,
                redacted_thinking: None,
                usage: None,
                provider_response_id: None,
                provider_response_status: None,
                sequence_number: None,
                tool_call_delta: None,
                is_finished: true,
                finish_reason: Some(reason.into()),
            })
            .await
            .unwrap();
        });
        Ok(rx)
    }

    fn provider_name(&self) -> &'static str {
        "async-handshake-failure"
    }
}

#[tokio::test]
async fn asynchronous_handshake_errors_fail_over_before_selection_and_meter_the_serving_connection()
{
    for reason in [
        "stream_error:rate_limit",
        "stream_error:unavailable",
        "stream_error:credit_exhausted",
        "stream_error:authentication",
        "stream_error:connect",
    ] {
        let fs = pool_fs(
            Box::new(AsyncHandshakeFailure(reason)),
            ok_provider(),
            false,
        );
        let id = open_clone(&fs, &["pools", "coding", "clone"], Fid::new(1))
            .await
            .unwrap();
        commit(&fs, &["pools", "coding", &id, "data"], Fid::new(2), REQUEST)
            .await
            .unwrap();
        assert!(
            drain_events(&fs, &["pools", "coding", &id, "events"], Fid::new(3))
                .await
                .contains("\"done\"")
        );
        let routing = read_routing_events(&fs, Fid::new(4)).await;
        assert_eq!(
            routing
                .iter()
                .map(|record| record["kind"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["cooldown", "fallback", "selection"],
            "{reason}: {routing:?}"
        );
        assert_eq!(routing[2]["account"], "acc2");
        for (path, starts, tokens) in [
            (vec!["pools", "coding", "meter"], 1, 2),
            (vec!["accounts", "acc1", "call", "m1", "meter"], 0, 0),
            (vec!["accounts", "acc2", "call", "m1", "meter"], 1, 2),
        ] {
            let meter = read_status(&fs, &path, Fid::new(5)).await;
            assert_eq!(meter["meter"]["generation_starts"], starts);
            assert_eq!(meter["meter"]["total_tokens"], tokens);
        }
        assert!(
            read_status(&fs, &["pools", "coding", "capabilities"], Fid::new(6)).await["capabilities"]
                .is_object()
        );
    }
}

#[tokio::test]
async fn configured_primary_survives_pin_and_unavailability() {
    let fs = pool_fs(ok_provider(), ok_provider(), false);
    fs.register_account(
        "other",
        None,
        None,
        None,
        None,
        vec![("m2".into(), ok_provider())],
    );
    let rules = PoolRules::new(
        PoolStrategy::QuotaAware,
        vec![
            Candidate::new("acc1", "m1"),
            Candidate::new("other", "m2"),
            Candidate::new("acc2", "m1"),
        ],
    );
    fs.register_pool("coding", rules.clone().with_cross_model_fallback(true));
    commit(&fs, &["pools", "coding", "ctl"], Fid::new(1), b"pin other")
        .await
        .unwrap();
    let status = read_status(&fs, &["pools", "coding", "status"], Fid::new(2)).await;
    assert_eq!(status["order"][0]["account"], "acc1");
    assert_eq!(status["order"][1]["account"], "acc2");
    assert_eq!(status["order"][2]["account"], "other");

    fs.register_pool("coding", rules);
    fs.record_cooldown(
        "acc1",
        alan_llm::ProviderFailureKind::RateLimited,
        Duration::from_secs(30),
        "test",
    );
    commit(&fs, &["accounts", "acc2", "ctl"], Fid::new(3), b"disable")
        .await
        .unwrap();
    assert_eq!(
        open_clone(&fs, &["pools", "coding", "clone"], Fid::new(4)).await,
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(
        open_clone(
            &fs,
            &["accounts", "acc1", "call", "m1", "clone"],
            Fid::new(5)
        )
        .await,
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(
        open_clone(
            &fs,
            &["accounts", "acc2", "call", "m1", "clone"],
            Fid::new(6)
        )
        .await,
        Err(ErrorCode::NoAccess)
    );
}

#[tokio::test]
async fn default_role_generation_routes_using_live_candidate_quota() {
    use alan_llm::quota::{AccountQuotaSnapshot, BalanceInfo};
    use alan_llm::routing::ProviderPreset;

    let fs = pool_fs(ok_provider(), ok_provider(), false);
    fs.register_pool(
        "coding",
        PoolRules::new(
            PoolStrategy::QuotaAware,
            vec![Candidate::new("acc1", "m1"), Candidate::new("acc2", "m1")],
        ),
    );
    let quota = |amount| {
        Some(AccountQuotaSnapshot::reported(
            ProviderPreset::OpenRouter,
            Vec::new(),
            BalanceInfo::reported(amount, "USD"),
        ))
    };
    fs.set_account_quota("acc1", quota(1.));
    fs.set_account_quota("acc2", quota(10.));
    let role = SubtreeFs::new(
        Arc::new(fs.generation_role_snapshot("pools/coding")),
        "pools/coding",
    );

    // Drive the same subtree that Service Manager mounts at /mnt/llm/default.
    for (refresh, expected) in [(None, "acc2"), (Some(20.), "acc1")] {
        if let Some(amount) = refresh {
            // Clear the live sticky preference before ranking the refreshed quota.
            commit(
                &fs,
                &["pools", "coding", "ctl"],
                Fid::new(5),
                b"clear-affinity",
            )
            .await
            .unwrap();
            fs.set_account_quota("acc1", quota(amount));
        }
        let id = open_clone(&role, &["clone"], Fid::new(1)).await.unwrap();
        commit(&role, &[&id, "data"], Fid::new(2), REQUEST)
            .await
            .unwrap();
        assert!(
            drain_events(&role, &[&id, "events"], Fid::new(3))
                .await
                .contains(r#""done""#)
        );
        role.clunk(Fid::new(3)).await.unwrap();
        let status = read_status(&role, &[&id, "status"], Fid::new(4)).await;
        assert_eq!(status["provenance"]["actual_account"], expected);
    }
}

#[tokio::test]
async fn quota_ranking_compares_matching_balances_and_window_bases() {
    use alan_llm::quota::{AccountQuotaSnapshot, BalanceInfo, QuotaUnit, QuotaWindow};
    use alan_llm::routing::ProviderPreset;

    let fs = pool_fs(ok_provider(), ok_provider(), false);
    fs.register_pool(
        "coding",
        PoolRules::new(
            PoolStrategy::QuotaAware,
            vec![Candidate::new("acc1", "m1"), Candidate::new("acc2", "m1")],
        ),
    );
    let snapshot = |unit, remaining, balance, currency| {
        let mut window = QuotaWindow::new("weekly");
        window.unit = unit;
        window.remaining = Some(remaining);
        AccountQuotaSnapshot::reported(
            ProviderPreset::OpenRouter,
            vec![window],
            BalanceInfo::reported(balance, currency),
        )
    };
    fs.set_account_quota(
        "acc1",
        Some(snapshot(QuotaUnit::Tokens, 1_000_000., 1., "USD")),
    );
    fs.set_account_quota("acc2", Some(snapshot(QuotaUnit::Requests, 1., 2., "USD")));
    let status = read_status(&fs, &["pools", "coding", "status"], Fid::new(1)).await;
    assert_eq!(status["order"][0]["account"], "acc2");
    fs.set_account_quota("acc2", Some(snapshot(QuotaUnit::Requests, 1., 2., "EUR")));
    let status = read_status(&fs, &["pools", "coding", "status"], Fid::new(1)).await;
    assert_eq!(status["order"][0]["account"], "acc1");
    fs.set_account_quota("acc1", Some(snapshot(QuotaUnit::Requests, 0., 1., "USD")));
    let status = read_status(&fs, &["pools", "coding", "status"], Fid::new(1)).await;
    assert_eq!(status["order"][0]["account"], "acc2");
}

#[tokio::test]
async fn restoring_affinity_replaces_previous_values_and_versions_status() {
    let fs = pool_fs(ok_provider(), ok_provider(), false);
    let path = ["pools", "coding", "status"].map(str::to_owned);
    let fid = Fid::new(1);
    fs.walk(Fid::ROOT, fid, &path).await.unwrap();
    let initial = fs.stat(fid).await.unwrap().qid.version;

    fs.restore_pool_affinity("coding", Some("acc2"), Some("acc1"));
    let pinned = fs.stat(fid).await.unwrap().qid.version;
    assert_ne!(pinned, initial);
    fs.restore_pool_affinity("coding", Some("acc2"), Some("acc1"));
    assert_eq!(fs.stat(fid).await.unwrap().qid.version, pinned);

    fs.restore_pool_affinity("coding", None, Some("outside-pool"));
    assert_ne!(fs.stat(fid).await.unwrap().qid.version, pinned);
    let status = read_status(&fs, &["pools", "coding", "status"], Fid::new(2)).await;
    assert!(status["pin"].is_null());
    assert!(status["sticky"].is_null());
}

#[tokio::test]
async fn invalid_pool_request_is_terminal_and_retired_operations_are_unreachable() {
    let fs = pool_fs(ok_provider(), ok_provider(), false);
    let id = open_clone(&fs, &["pools", "coding", "clone"], Fid::new(1))
        .await
        .unwrap();
    let data = ["pools", "coding", &id, "data"];
    assert_eq!(
        commit(&fs, &data, Fid::new(2), br#"{"version":2,"messages":[]}"#).await,
        Err(ErrorCode::BadRequest)
    );
    let status = read_status(&fs, &["pools", "coding", &id, "status"], Fid::new(3)).await;
    assert_eq!(status["status"], "rejected");

    let direct = open_clone(
        &fs,
        &["accounts", "acc1", "call", "m1", "clone"],
        Fid::new(4),
    )
    .await
    .unwrap();
    commit(
        &fs,
        &["accounts", "acc1", "call", "m1", &direct, "data"],
        Fid::new(5),
        REQUEST,
    )
    .await
    .unwrap();
    drain_events(
        &fs,
        &["accounts", "acc1", "call", "m1", &direct, "events"],
        Fid::new(6),
    )
    .await;
    let status = read_status(
        &fs,
        &["accounts", "acc1", "call", "m1", &direct, "status"],
        Fid::new(7),
    )
    .await;
    assert_eq!(status["provenance"]["actual_account"], "acc1");

    commit(&fs, &["pools", "coding", "ctl"], Fid::new(8), b"pin acc1")
        .await
        .unwrap();
    fs.record_cooldown(
        "acc1",
        alan_llm::ProviderFailureKind::AuthFailed,
        Duration::from_secs(30),
        "test",
    );
    fs.register_account(
        "acc1",
        None,
        None,
        None,
        None,
        vec![("m1".into(), ok_provider())],
    );
    assert!(fs.active_cooldowns().is_empty());
    assert!(read_status(&fs, &["pools", "coding", "affinity"], Fid::new(9)).await["pin"].is_null());
    assert_eq!(
        fs.walk(
            Fid::ROOT,
            Fid::new(10),
            &[
                "accounts".into(),
                "acc1".into(),
                "call".into(),
                "m1".into(),
                direct
            ]
        )
        .await,
        Err(ErrorCode::NotFound)
    );

    assert!(fs.unregister_pool("coding"));
    fs.register_pool(
        "coding",
        PoolRules::new(PoolStrategy::Ordered, vec![Candidate::new("acc1", "m1")]),
    );
    assert_eq!(
        fs.walk(
            Fid::ROOT,
            Fid::new(11),
            &["pools".into(), "coding".into(), id]
        )
        .await,
        Err(ErrorCode::NotFound)
    );
}

#[tokio::test]
async fn direct_stream_cooldown_uses_the_account_id_and_does_not_emit_fallback() {
    let fs = pool_fs(
        Box::new(AsyncHandshakeFailure("stream_error:authentication")),
        ok_provider(),
        false,
    );
    let id = open_clone(
        &fs,
        &["accounts", "acc1", "call", "m1", "clone"],
        Fid::new(1),
    )
    .await
    .unwrap();
    commit(
        &fs,
        &["accounts", "acc1", "call", "m1", &id, "data"],
        Fid::new(2),
        REQUEST,
    )
    .await
    .unwrap();
    let events = drain_events(
        &fs,
        &["accounts", "acc1", "call", "m1", &id, "events"],
        Fid::new(3),
    )
    .await;
    assert!(events.contains("stream_error:authentication"));
    let cooling = fs.active_cooldowns();
    assert_eq!(
        cooling.keys().map(String::as_str).collect::<Vec<_>>(),
        ["acc1"]
    );
    let routing = read_routing_events(&fs, Fid::new(4)).await;
    assert_eq!(routing.len(), 1);
    assert_eq!(routing[0]["kind"], "cooldown");
    assert_eq!(routing[0]["account"], "acc1");
}

#[tokio::test]
async fn fallback_rechecks_candidate_health_after_the_first_attempt() {
    struct GatedFailure {
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    }

    #[async_trait::async_trait]
    impl LlmProvider for GatedFailure {
        async fn generate_stream(
            &mut self,
            request: GenerationRequest,
        ) -> anyhow::Result<tokio::sync::mpsc::Receiver<StreamChunk>> {
            self.entered.notify_one();
            self.release.notified().await;
            AsyncHandshakeFailure("stream_error:rate_limit")
                .generate_stream(request)
                .await
        }

        fn provider_name(&self) -> &'static str {
            "gated-failure"
        }
    }

    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let fs = pool_fs(
        Box::new(GatedFailure {
            entered: entered.clone(),
            release: release.clone(),
        }),
        ok_provider(),
        false,
    );
    let id = open_clone(&fs, &["pools", "coding", "clone"], Fid::new(1))
        .await
        .unwrap();
    let path = ["pools", "coding", &id, "data"];
    let operation = commit(&fs, &path, Fid::new(2), REQUEST);
    let disable = async {
        entered.notified().await;
        commit(&fs, &["accounts", "acc2", "ctl"], Fid::new(3), b"disable")
            .await
            .unwrap();
        release.notify_one();
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(1), async {
        tokio::join!(operation, disable)
    })
    .await
    .unwrap();
    assert_eq!(result, Err(ErrorCode::Io));
    let routing = read_routing_events(&fs, Fid::new(4)).await;
    assert_eq!(
        routing
            .iter()
            .map(|event| event["kind"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["control", "cooldown"]
    );
}

#[tokio::test]
async fn meter_wait_hint_requires_a_temporary_block_without_live_fallback() {
    use alan_llm::ProviderFailureKind::{AuthFailed, UpstreamUnavailable};
    let fs = pool_fs(ok_provider(), ok_provider(), false);
    let account = ["accounts", "acc1", "call", "m1", "meter"];
    let pool = ["pools", "coding", "meter"];
    let delay = Duration::from_secs(30);
    fs.record_cooldown("acc1", UpstreamUnavailable, delay, "test");
    let direct = read_status(&fs, &account, Fid::new(1)).await;
    assert!(
        direct["retry_after_secs"]
            .as_u64()
            .is_some_and(|s| (1..=31).contains(&s))
    );
    let ready = read_status(&fs, &pool, Fid::new(2)).await;
    assert!(ready["retry_after_secs"].is_null());
    fs.record_cooldown("acc2", AuthFailed, delay, "test");
    let blocked = read_status(&fs, &pool, Fid::new(3)).await;
    assert!(blocked["retry_after_secs"].as_u64().is_some());
    let auth = read_status(
        &fs,
        &["accounts", "acc2", "call", "m1", "meter"],
        Fid::new(4),
    )
    .await;
    assert!(auth["retry_after_secs"].is_null());
}
