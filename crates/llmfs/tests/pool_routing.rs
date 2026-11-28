//! Pool routing contracts: pre-stream failover, explicit cross-model fallback,
//! and fail-closed boundaries (ADR-0064 §7).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use alan_ap::{ErrorCode, Fid, FileServer, OpenMode};
use alan_llm::{
    ChatgptSubscriptionLimitError, ChatgptSubscriptionLimitKind, GenerationRequest,
    GenerationResponse, LlmProvider, StreamChunk, TokenUsage, mock::MockLlmProvider,
};
use alan_llmfs::{Candidate, LlmFs, PoolRules, PoolStrategy};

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

async fn open_clone(fs: &LlmFs, path: &[&str], fid: Fid) -> Result<String, ErrorCode> {
    let names: Vec<String> = path.iter().map(|s| s.to_string()).collect();
    fs.walk(Fid::ROOT, fid, &names).await?;
    fs.open(fid, OpenMode::ReadWrite).await?;
    let id = String::from_utf8(fs.read(fid, 0, 64).await.unwrap()).unwrap();
    fs.clunk(fid).await.unwrap();
    Ok(id)
}

async fn commit(fs: &LlmFs, path: &[&str], fid: Fid, body: &[u8]) -> Result<(), ErrorCode> {
    let names: Vec<String> = path.iter().map(|s| s.to_string()).collect();
    fs.walk(Fid::ROOT, fid, &names).await?;
    fs.open(fid, OpenMode::Write).await?;
    fs.write(fid, 0, body).await?;
    fs.clunk(fid).await
}

async fn read_status(fs: &LlmFs, path: &[&str], fid: Fid) -> serde_json::Value {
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

async fn drain_events(fs: &LlmFs, path: &[&str], fid: Fid) -> String {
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

    let id = open_clone(&fs, &["pools", "coding", "clone"], Fid(1))
        .await
        .unwrap();
    commit(&fs, &["pools", "coding", &id, "data"], Fid(2), REQUEST)
        .await
        .unwrap();

    let events = drain_events(&fs, &["pools", "coding", &id, "events"], Fid(3)).await;
    assert!(
        events.contains("\"done\""),
        "second account completed: {events}"
    );
    assert_eq!(first_calls.load(Ordering::SeqCst), 1);

    // Provenance names the account that actually served the request.
    let status = read_status(&fs, &["pools", "coding", &id, "status"], Fid(4)).await;
    assert_eq!(status["status"], "done");
    assert_eq!(status["provenance"]["actual_account"], "acc2");
    assert_eq!(status["provenance"]["actual_model"], "m1");

    // A cooldown was recorded for the failing account and is inspectable.
    let cooldown = read_status(&fs, &["accounts", "acc1", "cooldown"], Fid(5)).await;
    assert_eq!(cooldown["cooldown"]["active"], true);
    assert_eq!(cooldown["cooldown"]["kind"], "quota_window_exhausted");

    // The routing event stream carries cooldown + fallback + selection records.
    let routing = read_routing_events(&fs, Fid(6)).await;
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

    let id = open_clone(&fs, &["pools", "coding", "clone"], Fid(1))
        .await
        .unwrap();
    // A fail-closed pool surfaces the failure at commit time (clunk), not as a
    // silent success.
    let commit_result = commit(&fs, &["pools", "coding", &id, "data"], Fid(2), REQUEST).await;
    assert_eq!(commit_result, Err(ErrorCode::Io));

    let events = drain_events(&fs, &["pools", "coding", &id, "events"], Fid(3)).await;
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

    let id = open_clone(&fs, &["pools", "coding", "clone"], Fid(1))
        .await
        .unwrap();
    commit(&fs, &["pools", "coding", &id, "data"], Fid(2), REQUEST)
        .await
        .unwrap();

    let events = drain_events(&fs, &["pools", "coding", &id, "events"], Fid(3)).await;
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

    let id = open_clone(&fs, &["pools", "coding", "clone"], Fid(1))
        .await
        .unwrap();
    // Without explicit cross-model rules the pool fails closed at commit time.
    let commit_result = commit(&fs, &["pools", "coding", &id, "data"], Fid(2), REQUEST).await;
    assert_eq!(commit_result, Err(ErrorCode::Io));

    let events = drain_events(&fs, &["pools", "coding", &id, "events"], Fid(3)).await;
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

    let id = open_clone(&fs, &["pools", "coding", "clone"], Fid(1))
        .await
        .unwrap();
    commit(&fs, &["pools", "coding", &id, "data"], Fid(2), REQUEST)
        .await
        .unwrap();

    let events = drain_events(&fs, &["pools", "coding", &id, "events"], Fid(3)).await;
    assert!(events.contains("\"done\""), "fallback completed: {events}");

    let status = read_status(&fs, &["pools", "coding", &id, "status"], Fid(4)).await;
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
    let id = open_clone(&fs, &["pools", "coding", "clone"], Fid(1))
        .await
        .unwrap();
    commit(&fs, &["pools", "coding", &id, "data"], Fid(2), REQUEST)
        .await
        .unwrap();
    let _ = drain_events(&fs, &["pools", "coding", &id, "events"], Fid(3)).await;

    // Read the routing event log from offset 0.
    fs.walk(Fid::ROOT, Fid(4), &["events".into()])
        .await
        .unwrap();
    fs.open(Fid(4), OpenMode::Read).await.unwrap();
    let bytes = fs.read(Fid(4), 0, 65536).await.unwrap();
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
            fs.walk(Fid::ROOT, Fid(1), &names).await.unwrap();
            fs.open(Fid(1), OpenMode::Read).await.unwrap();
            let bytes = fs.read(Fid(1), 0, 4096).await.unwrap();
            fs.clunk(Fid(1)).await.unwrap();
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
