//! Wire-format tests proving subscription presets reuse pure drivers instead
//! of duplicating vendor framing (task 2.5).
//!
//! Each test composes the documented preset path with a local mock host, so the
//! asserted request path is exactly the canonical preset path plus the driver's
//! own endpoint suffix.

use std::sync::{Arc, Mutex};

use alan_llm::anthropic_messages::AnthropicMessagesClient;
use alan_llm::openai_chat_completions::OpenAiChatCompletionsClient;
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

async fn generate(mut client: OpenAiChatCompletionsClient) {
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
    let client =
        OpenAiChatCompletionsClient::compatible_with_params("go-key", &base, "qwen3-coder");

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
    let mut client = AnthropicMessagesClient::with_params("go-key", &base, "claude-sonnet-4-6");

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
    let client = OpenAiChatCompletionsClient::compatible_with_params("public", &base, "zen-model");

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
    let mut client = AnthropicMessagesClient::with_params("zen-key", &base, "claude-sonnet-4-6");

    client
        .generate(GenerationRequest::new().with_user_message("hi"))
        .await
        .expect("mock anthropic completion succeeds");

    assert_eq!(recorded.only_path(), "/zen/v1/messages");
    assert_eq!(
        recorded.api_key.lock().unwrap().as_slice(),
        [Some("zen-key".to_string())]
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
    let client = OpenAiChatCompletionsClient::compatible_with_params("cc-key", &base, "cc-model");

    generate(client).await;

    assert_eq!(recorded.only_path(), "/provider/v1/chat/completions");
    assert_eq!(
        recorded.authorization.lock().unwrap().as_slice(),
        [Some("Bearer cc-key".to_string())]
    );
    let body = recorded.only_body();
    assert_eq!(body["model"], "cc-model");
    assert_eq!(body["stream"], false);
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
    let mut client = AnthropicMessagesClient::with_params("cc-key", &base, "claude-sonnet-4-6");

    client
        .generate(GenerationRequest::new().with_user_message("hi"))
        .await
        .expect("mock anthropic completion succeeds");

    assert_eq!(recorded.only_path(), "/provider/v1/messages");
    assert_eq!(recorded.only_body()["model"], "claude-sonnet-4-6");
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
    let client =
        OpenAiChatCompletionsClient::compatible_with_params("ds-key", &base, "deepseek-chat");

    generate(client).await;

    assert_eq!(recorded.only_path(), "/v1/chat/completions");
    assert_eq!(
        recorded.authorization.lock().unwrap().as_slice(),
        [Some("Bearer ds-key".to_string())]
    );
    let body = recorded.only_body();
    assert_eq!(body["model"], "deepseek-chat");
    assert_eq!(body["stream"], false);
    handle.abort();
}
