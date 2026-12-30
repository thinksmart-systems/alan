//! End-to-end HTTP mock tests verifying passive `QuotaSignalSink` wiring
//! across all HTTP provider adapters and `ProviderConfig::with_quota_sink`.

use std::sync::{Arc, Mutex};

use axum::{
    Router,
    http::{HeaderMap, HeaderValue, StatusCode},
    response::IntoResponse,
    routing::post,
};
use serde_json::json;
use tokio::net::TcpListener;

use super::{PassiveQuotaSignal, QuotaSignalSink};
use crate::GenerationRequest;
use crate::factory::{ProviderConfig, create_provider};

fn recording_sink() -> (QuotaSignalSink, Arc<Mutex<Vec<PassiveQuotaSignal>>>) {
    let signals = Arc::new(Mutex::new(Vec::new()));
    let captured = signals.clone();
    let sink: QuotaSignalSink = Arc::new(move |signal| {
        captured.lock().unwrap().push(signal);
    });
    (sink, signals)
}

async fn spawn(app: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), handle)
}

#[tokio::test]
async fn openai_chat_and_responses_clients_emit_passive_signals_via_factory() {
    let app = Router::new()
        .route(
            "/v1/chat/completions",
            post(|| async {
                let mut headers = HeaderMap::new();
                headers.insert("x-ratelimit-limit-requests", HeaderValue::from_static("100"));
                headers.insert(
                    "x-ratelimit-remaining-requests",
                    HeaderValue::from_static("98"),
                );
                headers.insert(
                    "x-ratelimit-reset-requests",
                    HeaderValue::from_static("6m0s"),
                );
                (
                    StatusCode::OK,
                    headers,
                    axum::Json(json!({
                        "id": "chatcmpl-1",
                        "object": "chat.completion",
                        "created": 1,
                        "model": "gpt-5",
                        "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}]
                    })),
                )
                    .into_response()
            }),
        )
        .route(
            "/v1/responses",
            post(|| async {
                let mut headers = HeaderMap::new();
                headers.insert("retry-after", HeaderValue::from_static("45"));
                (StatusCode::TOO_MANY_REQUESTS, headers, "rate limited").into_response()
            }),
        );
    let (base, handle) = spawn(app).await;

    let (sink, signals) = recording_sink();
    let mut chat_provider = create_provider(
        ProviderConfig::openai_chat_completions("sk-test", "gpt-5")
            .with_base_url(format!("{base}/v1"))
            .with_quota_sink(sink),
    )
    .expect("chat provider");
    let reply = chat_provider
        .generate(GenerationRequest::new().with_user_message("hi"))
        .await
        .expect("chat generate");
    assert_eq!(reply.content, "ok");

    {
        let recorded = signals.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].status, 200);
        assert_eq!(recorded[0].headers.limit_requests, Some(100));
        assert_eq!(recorded[0].headers.remaining_requests, Some(98));
        assert_eq!(
            recorded[0].headers.reset_requests_at_unix,
            Some(recorded[0].observed_at_unix + 360)
        );
    }

    let (resp_sink, resp_signals) = recording_sink();
    let mut resp_provider = create_provider(
        ProviderConfig::openai_responses("sk-test", "gpt-5")
            .with_base_url(format!("{base}/v1"))
            .with_quota_sink(resp_sink),
    )
    .expect("responses provider");
    assert!(
        resp_provider
            .generate(GenerationRequest::new().with_user_message("hi"))
            .await
            .is_err()
    );
    let recorded = resp_signals.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].status, 429);
    assert_eq!(recorded[0].headers.retry_after_secs, Some(45));
    handle.abort();
}

#[tokio::test]
async fn anthropic_client_emits_standard_and_unified_headers_and_skips_headerless_200() {
    let app = Router::new()
        .route(
            "/with-headers/v1/messages",
            post(|| async {
                let mut headers = HeaderMap::new();
                headers.insert(
                    "anthropic-ratelimit-requests-limit",
                    HeaderValue::from_static("50"),
                );
                headers.insert(
                    "anthropic-ratelimit-requests-remaining",
                    HeaderValue::from_static("49"),
                );
                headers.insert(
                    "anthropic-ratelimit-requests-reset",
                    HeaderValue::from_static("2026-04-20T12:34:56Z"),
                );
                headers.insert(
                    "anthropic-ratelimit-unified-5h-utilization",
                    HeaderValue::from_static("0.35"),
                );
                (
                    StatusCode::OK,
                    headers,
                    axum::Json(json!({
                        "id": "msg_1",
                        "content": [{"type": "text", "text": "hello"}],
                        "stop_reason": "end_turn"
                    })),
                )
                    .into_response()
            }),
        )
        .route(
            "/plain/v1/messages",
            post(|| async {
                axum::Json(json!({
                    "id": "msg_2",
                    "content": [{"type": "text", "text": "plain"}],
                    "stop_reason": "end_turn"
                }))
            }),
        );
    let (base, handle) = spawn(app).await;

    let (sink, signals) = recording_sink();
    let mut provider = create_provider(
        ProviderConfig::anthropic_messages("sk-ant", "claude-sonnet-4-6")
            .with_base_url(format!("{base}/with-headers"))
            .with_quota_sink(sink),
    )
    .expect("anthropic provider");
    provider
        .generate(GenerationRequest::new().with_user_message("hi"))
        .await
        .expect("anthropic generate");
    {
        let recorded = signals.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].headers.anthropic_requests_limit, Some(50));
        assert_eq!(
            recorded[0].headers.anthropic_unified_5h_utilization,
            Some(0.35)
        );
    }

    let (plain_sink, plain_signals) = recording_sink();
    let mut plain_provider = create_provider(
        ProviderConfig::anthropic_messages("sk-ant", "claude-sonnet-4-6")
            .with_base_url(format!("{base}/plain"))
            .with_quota_sink(plain_sink),
    )
    .expect("anthropic plain");
    plain_provider
        .generate(GenerationRequest::new().with_user_message("hi"))
        .await
        .expect("plain generate");
    assert!(
        plain_signals.lock().unwrap().is_empty(),
        "200 response with no quota headers must not emit a signal"
    );
    handle.abort();
}

#[tokio::test]
async fn chatgpt_client_emits_codex_headers_and_subscription_limit_detail_codes() {
    use alan_auth::{
        AuthStorage, AuthStore, ChatgptIdTokenInfo, ChatgptTokenData, StoredChatgptAuth,
    };
    use base64::Engine;

    let dir = tempfile::TempDir::new().unwrap();
    let auth_path = dir.path().join("auth.json");
    let storage = AuthStorage::new(auth_path.clone()).unwrap();
    let header =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT"}"#);
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
        json!({
            "email": "user@example.com",
            "exp": 4_102_444_800_i64,
            "https://api.openai.com/auth": {
                "chatgpt_plan_type": "plus",
                "chatgpt_user_id": "user_test",
                "chatgpt_account_id": "acct_test"
            }
        })
        .to_string(),
    );
    let jwt = format!("{header}.{payload}.sig");
    storage
        .save(&AuthStore {
            version: 2,
            ext_agent_host_id: None,
            chatgpt_accounts: std::collections::BTreeMap::from([(
                alan_auth::DEFAULT_CHATGPT_CREDENTIAL_ID.to_string(),
                StoredChatgptAuth::from_tokens(
                    ChatgptTokenData {
                        id_token: ChatgptIdTokenInfo {
                            email: Some("user@example.com".into()),
                            plan_type: Some("plus".into()),
                            user_id: Some("user_test".into()),
                            account_id: Some("acct_test".into()),
                            subject: None,
                            nonce: None,
                            raw_jwt: jwt.clone(),
                        },
                        access_token: jwt,
                        refresh_token: "test-refresh".into(),
                    },
                    "oaiapp_test".into(),
                    vec!["chatgpt.tokens.use.direct".into()],
                )
                .unwrap(),
            )]),
            ..AuthStore::default()
        })
        .unwrap();

    let app = Router::new()
        .route(
            "/ok/responses",
            post(|| async {
                let mut headers = HeaderMap::new();
                headers.insert(
                    "x-codex-primary-used-percent",
                    HeaderValue::from_static("40"),
                );
                headers.insert(
                    "x-codex-primary-window-minutes",
                    HeaderValue::from_static("300"),
                );
                headers.insert(
                    "x-codex-credits-balance",
                    HeaderValue::from_static("12.5"),
                );
                let sse = concat!(
                    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\",\"sequence_number\":0}\n\n",
                    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"output\":[]}}\n\n"
                );
                (StatusCode::OK, headers, sse).into_response()
            }),
        )
        .route(
            "/limit/responses",
            post(|| async {
                let mut headers = HeaderMap::new();
                headers.insert("retry-after", HeaderValue::from_static("60"));
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    headers,
                    r#"{"error":{"code":"subscription_sharing_usage_limit_exceeded"}}"#,
                )
                    .into_response()
            }),
        )
        .route(
            "/workplace-limit/responses",
            post(|| async {
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    r#"{"error":{"code":"subscription_sharing_workplace_individual_usage_limit_exceeded"}}"#,
                )
                    .into_response()
            }),
        );
    let (base, handle) = spawn(app).await;

    let (sink, signals) = recording_sink();
    let mut ok_provider = create_provider(
        ProviderConfig::chatgpt("gpt-5.4")
            .with_base_url(format!("{base}/ok"))
            .with_chatgpt_auth_storage_path(&auth_path)
            .with_quota_sink(sink),
    )
    .expect("chatgpt ok");
    let reply = ok_provider
        .generate(GenerationRequest::new().with_user_message("hi"))
        .await
        .expect("chatgpt ok generate");
    assert_eq!(reply.content, "hi");
    {
        let recorded = signals.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].status, 200);
        assert_eq!(recorded[0].headers.codex_primary_used_percent, Some(40.0));
        assert_eq!(recorded[0].headers.codex_credits_balance, Some(12.5));
        assert_eq!(recorded[0].detail_code, None);
    }

    let (limit_sink, limit_signals) = recording_sink();
    let mut limit_provider = create_provider(
        ProviderConfig::chatgpt("gpt-5.4")
            .with_base_url(format!("{base}/limit"))
            .with_chatgpt_auth_storage_path(&auth_path)
            .with_quota_sink(limit_sink),
    )
    .expect("chatgpt limit");
    assert!(
        limit_provider
            .generate(GenerationRequest::new().with_user_message("hi"))
            .await
            .is_err()
    );
    {
        let recorded = limit_signals.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].status, 429);
        assert_eq!(
            recorded[0].detail_code.as_deref(),
            Some("subscription_sharing_usage_limit_exceeded")
        );
    }

    let (wp_sink, wp_signals) = recording_sink();
    let mut wp_provider = create_provider(
        ProviderConfig::chatgpt("gpt-5.4")
            .with_base_url(format!("{base}/workplace-limit"))
            .with_chatgpt_auth_storage_path(&auth_path)
            .with_quota_sink(wp_sink),
    )
    .expect("chatgpt workplace limit");
    assert!(
        wp_provider
            .generate(GenerationRequest::new().with_user_message("hi"))
            .await
            .is_err()
    );
    let recorded = wp_signals.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    assert_eq!(
        recorded[0].detail_code.as_deref(),
        Some("subscription_sharing_workplace_individual_usage_limit_exceeded")
    );
    handle.abort();
}

#[tokio::test]
async fn openrouter_and_gemini_clients_emit_passive_signals_on_quota_errors() {
    let app = Router::new()
        .route(
            "/or/chat/completions",
            post(|| async { (StatusCode::PAYMENT_REQUIRED, "no credits").into_response() }),
        )
        .route(
            "/gemini/models/gemini-2.5-pro:generateContent",
            post(|| async {
                let mut headers = HeaderMap::new();
                headers.insert("retry-after", HeaderValue::from_static("15"));
                (StatusCode::TOO_MANY_REQUESTS, headers, "quota exceeded").into_response()
            }),
        );
    let (base, handle) = spawn(app).await;

    let (or_sink, or_signals) = recording_sink();
    let mut or_provider = create_provider(
        ProviderConfig::openrouter("or-key", "openai/gpt-5")
            .with_base_url(format!("{base}/or"))
            .with_quota_sink(or_sink),
    )
    .expect("openrouter provider");
    assert!(
        or_provider
            .generate(GenerationRequest::new().with_user_message("hi"))
            .await
            .is_err()
    );
    assert_eq!(or_signals.lock().unwrap().len(), 1);
    assert_eq!(or_signals.lock().unwrap()[0].status, 402);

    let (gem_sink, gem_signals) = recording_sink();
    let mut gem_provider = create_provider(
        ProviderConfig::google_gemini_express("gem-key", "gemini-2.5-pro")
            .with_base_url(format!("{base}/gemini"))
            .with_quota_sink(gem_sink),
    )
    .expect("gemini provider");
    assert!(
        gem_provider
            .generate(GenerationRequest::new().with_user_message("hi"))
            .await
            .is_err()
    );
    assert_eq!(gem_signals.lock().unwrap().len(), 1);
    assert_eq!(gem_signals.lock().unwrap()[0].status, 429);
    assert_eq!(
        gem_signals.lock().unwrap()[0].headers.retry_after_secs,
        Some(15)
    );
    handle.abort();
}
