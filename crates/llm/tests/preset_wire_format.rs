#![allow(clippy::expect_used, reason = "integration test helpers")]
//! Wire-format tests proving subscription presets reuse pure drivers instead
//! of duplicating vendor framing (task 2.5).
//!
//! Each test composes the documented preset path with a local mock host, so the
//! asserted request path is exactly the canonical preset path plus the driver's
//! own endpoint suffix.

#![cfg_attr(test, allow(clippy::unwrap_used, reason = "test fixtures fail fast"))]

use std::sync::{Arc, Mutex};

use alan_llm::factory::{ProviderConfig, create_provider};
use alan_llm::routing::{ProtocolDriver, ProviderPreset};
use alan_llm::{GenerationRequest, LlmProvider};
use axum::{
    Router,
    extract::{Json, OriginalUri, State},
    http::HeaderMap,
    routing::post,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

#[derive(Clone, Default)]
struct Recorded {
    paths: Arc<Mutex<Vec<String>>>,
    authorization: Arc<Mutex<Vec<Option<String>>>>,
    api_key: Arc<Mutex<Vec<Option<String>>>>,
    anthropic_version: Arc<Mutex<Vec<Option<String>>>>,
    commandcode_session_id: Arc<Mutex<Vec<Option<String>>>>,
    bodies: Arc<Mutex<Vec<Value>>>,
}

impl Recorded {
    fn record(&self, uri: &OriginalUri, headers: &HeaderMap, body: Value) {
        self.paths.lock().unwrap().push(uri.0.path().to_string());
        self.authorization
            .lock()
            .unwrap()
            .push(header(headers, "authorization"));
        self.api_key
            .lock()
            .unwrap()
            .push(header(headers, "x-api-key"));
        self.anthropic_version
            .lock()
            .unwrap()
            .push(header(headers, "anthropic-version"));
        self.commandcode_session_id
            .lock()
            .unwrap()
            .push(header(headers, "commandcode-session-id"));
        self.bodies.lock().unwrap().push(body);
    }

    fn only_path(&self) -> String {
        let paths = self.paths.lock().unwrap();
        assert_eq!(paths.len(), 1, "paths={paths:?}");
        paths[0].clone()
    }

    fn only_body(&self) -> Value {
        let bodies = self.bodies.lock().unwrap();
        assert_eq!(bodies.len(), 1, "bodies={bodies:?}");
        bodies[0].clone()
    }
}

fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(ToString::to_string)
}

async fn handle_openai(
    State(recorded): State<Recorded>,
    uri: OriginalUri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Json<Value> {
    recorded.record(&uri, &headers, body);
    Json(json!({
        "id": "chatcmpl-preset",
        "object": "chat.completion",
        "created": 0,
        "model": "preset-model",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": "ok"},
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
    }))
}

async fn handle_anthropic(
    State(recorded): State<Recorded>,
    uri: OriginalUri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Json<Value> {
    recorded.record(&uri, &headers, body);
    Json(json!({
        "id": "msg_preset",
        "type": "message",
        "role": "assistant",
        "content": [{"type": "text", "text": "ok"}],
        "model": "preset-model",
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 1, "output_tokens": 1}
    }))
}

/// Spawn the mock server and return its `host:port` authority, without a scheme.
///
/// Only [`mock_base`] adds the `http://` scheme, so the two helpers cannot
/// double it up.
async fn spawn(router: Router) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let authority = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (authority.to_string(), handle)
}

fn mock_base(authority: &str, preset: ProviderPreset, driver: ProtocolDriver) -> String {
    let path = preset
        .url_path(driver)
        .expect("preset must expose the driver path");
    assert!(
        !authority.contains("://") && path.starts_with('/'),
        "malformed mock base: authority={authority:?} path={path:?}"
    );
    format!("http://{authority}{path}")
}

/// Sandboxes may deny `TcpListener::bind`, so assert URL composition directly.
///
/// The harness bug this guards against was a doubled scheme
/// (`http://http//host:port/...`), which only surfaced once a socket was bound.
#[test]
fn mock_base_composes_exactly_one_scheme_per_preset() {
    let authority = "127.0.0.1:4321";
    let cases = [
        (ProviderPreset::OpenCodeGo, ProtocolDriver::OpenAiChat),
        (
            ProviderPreset::OpenCodeGo,
            ProtocolDriver::AnthropicMessages,
        ),
        (ProviderPreset::OpenCodeZen, ProtocolDriver::OpenAiChat),
        (
            ProviderPreset::OpenCodeZen,
            ProtocolDriver::AnthropicMessages,
        ),
        (ProviderPreset::CommandCode, ProtocolDriver::OpenAiChat),
        (
            ProviderPreset::CommandCode,
            ProtocolDriver::AnthropicMessages,
        ),
        (ProviderPreset::DeepSeek, ProtocolDriver::OpenAiChat),
    ];

    for (preset, driver) in cases {
        let base = mock_base(authority, preset, driver);
        let path = preset.url_path(driver).expect("driver path");
        assert_eq!(
            base.strip_prefix(&format!("http://{authority}")),
            Some(path),
            "base={base}"
        );
        assert_eq!(base.matches("://").count(), 1, "base={base}");

        // Parse with the same `Url` implementation the HTTP client uses, so a
        // malformed authority/path fails here instead of at request time.
        let url = reqwest::Url::parse(&base).expect("mock base parses as a URL");
        assert_eq!(url.scheme(), "http", "base={base}");
        assert_eq!(url.host_str(), Some("127.0.0.1"), "base={base}");
        assert_eq!(url.port(), Some(4321), "base={base}");
        assert_eq!(url.path(), path, "base={base}");
    }
}

async fn openai_router(path: &str) -> (Recorded, String, JoinHandle<()>) {
    let recorded = Recorded::default();
    let router = Router::new()
        .route(path, post(handle_openai))
        .with_state(recorded.clone());
    let (base, handle) = spawn(router).await;
    (recorded, base, handle)
}

async fn anthropic_router(path: &str) -> (Recorded, String, JoinHandle<()>) {
    let recorded = Recorded::default();
    let router = Router::new()
        .route(path, post(handle_anthropic))
        .with_state(recorded.clone());
    let (base, handle) = spawn(router).await;
    (recorded, base, handle)
}

fn factory_client(
    preset: ProviderPreset,
    driver: ProtocolDriver,
    key: &str,
    base: &str,
    model: &str,
) -> Box<dyn LlmProvider> {
    let config = ProviderConfig::for_preset(preset, driver, Some(key.to_owned()), model).unwrap();
    create_provider(config.with_base_url(base)).unwrap()
}

async fn generate(mut client: Box<dyn LlmProvider>) {
    client
        .generate(GenerationRequest::new().with_user_message("hi"))
        .await
        .expect("mock chat completion succeeds");
}

#[tokio::test]
async fn opencode_go_openai_driver_posts_zen_go_chat_completions() {
    let (recorded, base_addr, handle) = openai_router("/zen/go/v1/chat/completions").await;
    let base = mock_base(
        &base_addr,
        ProviderPreset::OpenCodeGo,
        ProtocolDriver::OpenAiChat,
    );
    let client = factory_client(
        ProviderPreset::OpenCodeGo,
        ProtocolDriver::OpenAiChat,
        "go-key",
        &base,
        "qwen3-coder",
    );

    generate(client).await;

    assert_eq!(recorded.only_path(), "/zen/go/v1/chat/completions");
    assert_eq!(
        recorded.authorization.lock().unwrap().as_slice(),
        [Some("Bearer go-key".to_string())]
    );
    let body = recorded.only_body();
    assert_eq!(body["model"], "qwen3-coder");
    assert_eq!(body["stream"], false);
    assert_eq!(body["messages"][0]["role"], "user");
    assert_eq!(body["messages"][0]["content"], "hi");
    handle.abort();
}

#[tokio::test]
async fn opencode_go_anthropic_driver_posts_zen_go_v1_messages() {
    let (recorded, base_addr, handle) = anthropic_router("/zen/go/v1/messages").await;
    let base = mock_base(
        &base_addr,
        ProviderPreset::OpenCodeGo,
        ProtocolDriver::AnthropicMessages,
    );
    let mut client = factory_client(
        ProviderPreset::OpenCodeGo,
        ProtocolDriver::AnthropicMessages,
        "go-key",
        &base,
        "claude-sonnet-4-6",
    );

    client
        .generate(GenerationRequest::new().with_user_message("hi"))
        .await
        .expect("mock anthropic completion succeeds");

    assert_eq!(recorded.only_path(), "/zen/go/v1/messages");
    assert_eq!(
        recorded.api_key.lock().unwrap().as_slice(),
        [Some("go-key".to_string())]
    );
    assert_eq!(
        recorded.anthropic_version.lock().unwrap().as_slice(),
        [Some("2023-06-01".to_string())]
    );
    let body = recorded.only_body();
    assert_eq!(body["model"], "claude-sonnet-4-6");
    assert!(body["max_tokens"].as_u64().is_some());
    assert_eq!(body["messages"][0]["role"], "user");
    handle.abort();
}

#[tokio::test]
async fn opencode_zen_openai_driver_posts_zen_chat_completions() {
    let (recorded, base_addr, handle) = openai_router("/zen/v1/chat/completions").await;
    let base = mock_base(
        &base_addr,
        ProviderPreset::OpenCodeZen,
        ProtocolDriver::OpenAiChat,
    );
    let client = factory_client(
        ProviderPreset::OpenCodeZen,
        ProtocolDriver::OpenAiChat,
        "public",
        &base,
        "zen-model",
    );

    generate(client).await;

    assert_eq!(recorded.only_path(), "/zen/v1/chat/completions");
    assert_eq!(
        recorded.authorization.lock().unwrap().as_slice(),
        [Some("Bearer public".to_string())]
    );
    assert_eq!(recorded.only_body()["model"], "zen-model");
    handle.abort();
}

#[tokio::test]
async fn opencode_zen_anthropic_driver_posts_zen_v1_messages() {
    let (recorded, base_addr, handle) = anthropic_router("/zen/v1/messages").await;
    let base = mock_base(
        &base_addr,
        ProviderPreset::OpenCodeZen,
        ProtocolDriver::AnthropicMessages,
    );
    let mut client = factory_client(
        ProviderPreset::OpenCodeZen,
        ProtocolDriver::AnthropicMessages,
        "zen-key",
        &base,
        "claude-sonnet-4-6",
    );

    client
        .generate(GenerationRequest::new().with_user_message("hi"))
        .await
        .expect("mock anthropic completion succeeds");

    assert_eq!(recorded.only_path(), "/zen/v1/messages");
    assert_eq!(
        recorded.api_key.lock().unwrap().as_slice(),
        [Some("zen-key".to_string())]
    );
    assert_eq!(
        recorded.commandcode_session_id.lock().unwrap().as_slice(),
        [None]
    );
    handle.abort();
}

#[tokio::test]
async fn commandcode_openai_driver_posts_provider_v1_chat_completions() {
    let (recorded, base_addr, handle) = openai_router("/provider/v1/chat/completions").await;
    let base = mock_base(
        &base_addr,
        ProviderPreset::CommandCode,
        ProtocolDriver::OpenAiChat,
    );
    let mut client = factory_client(
        ProviderPreset::CommandCode,
        ProtocolDriver::OpenAiChat,
        "cc-key",
        &base,
        "cc-model",
    );

    client
        .generate(
            GenerationRequest::new()
                .with_user_message("turn 1")
                .with_session_key("boot-1/agent/root"),
        )
        .await
        .expect("first commandcode completion succeeds");
    client
        .generate(
            GenerationRequest::new()
                .with_user_message("turn 2")
                .with_session_key("boot-1/agent/root"),
        )
        .await
        .expect("second commandcode completion succeeds");
    client
        .generate(
            GenerationRequest::new()
                .with_user_message("other session")
                .with_session_key("boot-1/agent/7"),
        )
        .await
        .expect("other-session commandcode completion succeeds");

    let paths = recorded.paths.lock().unwrap().clone();
    assert_eq!(paths, vec!["/provider/v1/chat/completions"; 3]);
    assert_eq!(
        recorded.authorization.lock().unwrap().as_slice(),
        [
            Some("Bearer cc-key".to_string()),
            Some("Bearer cc-key".to_string()),
            Some("Bearer cc-key".to_string()),
        ]
    );
    let session_ids = recorded.commandcode_session_id.lock().unwrap().clone();
    let first = session_ids[0]
        .as_deref()
        .expect("CommandCode-Session-Id header must be present");
    assert!(!first.is_empty() && first.len() <= 256 && first.is_ascii());
    assert_eq!(session_ids[1].as_deref(), Some(first));
    assert_ne!(session_ids[2].as_deref(), Some(first));
    assert!(session_ids[2].as_deref().is_some_and(|id| !id.is_empty()));

    let bodies = recorded.bodies.lock().unwrap().clone();
    assert_eq!(bodies[0]["model"], "cc-model");
    assert_eq!(bodies[0]["stream"], false);
    handle.abort();
}

#[tokio::test]
async fn commandcode_anthropic_driver_posts_provider_v1_messages() {
    let (recorded, base_addr, handle) = anthropic_router("/provider/v1/messages").await;
    let base = mock_base(
        &base_addr,
        ProviderPreset::CommandCode,
        ProtocolDriver::AnthropicMessages,
    );
    let mut client = factory_client(
        ProviderPreset::CommandCode,
        ProtocolDriver::AnthropicMessages,
        "cc-key",
        &base,
        "claude-sonnet-4-6",
    );

    client
        .generate(
            GenerationRequest::new()
                .with_user_message("turn 1")
                .with_session_key("boot-1/agent/root"),
        )
        .await
        .expect("first mock anthropic completion succeeds");
    client
        .generate(
            GenerationRequest::new()
                .with_user_message("turn 2")
                .with_session_key("boot-1/agent/root"),
        )
        .await
        .expect("second mock anthropic completion succeeds");
    client
        .generate(
            GenerationRequest::new()
                .with_user_message("other session")
                .with_session_key("boot-1/agent/7"),
        )
        .await
        .expect("other-session mock anthropic completion succeeds");

    let paths = recorded.paths.lock().unwrap().clone();
    assert_eq!(paths, vec!["/provider/v1/messages"; 3]);
    let session_ids = recorded.commandcode_session_id.lock().unwrap().clone();
    let first = session_ids[0]
        .as_deref()
        .expect("CommandCode-Session-Id header must be present");
    assert!(!first.is_empty() && first.len() <= 256 && first.is_ascii());
    assert_eq!(session_ids[1].as_deref(), Some(first));
    assert_ne!(session_ids[2].as_deref(), Some(first));
    assert_eq!(
        recorded.bodies.lock().unwrap()[0]["model"],
        "claude-sonnet-4-6"
    );
    handle.abort();
}

#[tokio::test]
async fn deepseek_openai_driver_posts_v1_chat_completions() {
    let (recorded, base_addr, handle) = openai_router("/v1/chat/completions").await;
    let base = mock_base(
        &base_addr,
        ProviderPreset::DeepSeek,
        ProtocolDriver::OpenAiChat,
    );
    let client = factory_client(
        ProviderPreset::DeepSeek,
        ProtocolDriver::OpenAiChat,
        "ds-key",
        &base,
        "deepseek-chat",
    );

    generate(client).await;

    assert_eq!(recorded.only_path(), "/v1/chat/completions");
    assert_eq!(
        recorded.authorization.lock().unwrap().as_slice(),
        [Some("Bearer ds-key".to_string())]
    );
    assert_eq!(
        recorded.commandcode_session_id.lock().unwrap().as_slice(),
        [None]
    );
    let body = recorded.only_body();
    assert_eq!(body["model"], "deepseek-chat");
    assert_eq!(body["stream"], false);
    handle.abort();
}

#[test]
fn factory_builds_exactly_the_advertised_pairs() {
    let dir = tempfile::tempdir().unwrap();
    for preset in ProviderPreset::ALL {
        for driver in ProtocolDriver::ALL {
            let config =
                ProviderConfig::for_preset(preset, driver, Some("key".into()), "jev-1.13.0");
            assert_eq!(
                config.is_ok(),
                preset.supports_driver(driver),
                "{preset}/{driver}"
            );
            if let Ok(config) = config {
                assert_eq!(config.protocol_driver(), driver);
                let calibration = config.decision_calibration();
                let provider = create_provider(
                    config.with_chatgpt_auth_storage_path(dir.path().join("auth.json")),
                )
                .unwrap();
                assert_eq!(provider.supports_generation(), driver.supports_generation());
                assert_eq!(provider.decision_calibration(), calibration);
                if driver == ProtocolDriver::DecisionsNative {
                    assert_eq!(calibration, Some(alan_llm::CalibrationKind::Calibrated));
                }
            }
        }
    }
}

#[tokio::test]
async fn opencode_go_gemini_driver_posts_to_model_resource() {
    let router = Router::new().route(
        "/inference/go/v1/models/test:generateContent",
        post(|headers: HeaderMap, Json(body): Json<Value>| async move {
            assert_eq!(headers["x-goog-api-key"], "go-key");
            assert_eq!(body["contents"][0]["parts"][0]["text"], "hi");
            Json(
                json!({"candidates":[{"content":{"parts":[{"text":"ok"}]},"finishReason":"STOP"}]}),
            )
        }),
    );
    let (authority, handle) = spawn(router).await;
    let preset = ProviderPreset::OpenCodeGo;
    let driver = ProtocolDriver::GeminiGenerateContent;
    let mut client = factory_client(
        preset,
        driver,
        "go-key",
        &mock_base(&authority, preset, driver),
        "test",
    );
    assert_eq!(client.chat(None, "hi").await.unwrap(), "ok");
    handle.abort();
}

#[tokio::test]
async fn opencode_zen_native_decisions_uses_selected_endpoint() {
    let router = Router::new().route(
        "/zen/v1/decisions",
        post(|headers: HeaderMap| async move {
            assert_eq!(headers["authorization"], "Bearer zen-key");
            axum::http::StatusCode::PAYMENT_REQUIRED
        }),
    );
    let (authority, handle) = spawn(router).await;
    let preset = ProviderPreset::OpenCodeZen;
    let driver = ProtocolDriver::DecisionsNative;
    let mut client = factory_client(
        preset,
        driver,
        "zen-key",
        &mock_base(&authority, preset, driver),
        "test",
    );
    let request = alan_llm::DecisionRequest::new(
        json!("state"),
        std::collections::BTreeMap::from([(
            "ok".into(),
            alan_llm::DecisionQuestion::Predicate {
                prompt: "Is it OK?".into(),
            },
        )]),
    );
    let err = client.decide(request).await.unwrap_err();
    assert_eq!(
        err.downcast_ref::<alan_llm::ProviderFailure>()
            .unwrap()
            .kind,
        alan_llm::ProviderFailureKind::CreditExhausted
    );
    handle.abort();
}
