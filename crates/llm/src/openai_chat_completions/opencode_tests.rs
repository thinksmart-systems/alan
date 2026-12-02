use alan_auth::{AuthStorage, StoredOpencodeAuth};
use axum::{
    Json, Router,
    http::HeaderMap,
    routing::{get, post},
};
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::factory::{ProviderConfig, create_provider};
use crate::{GenerationRequest, resolve_opencode_oauth_access_token};

fn grant(access_token: &str, org_id: Option<&str>) -> StoredOpencodeAuth {
    StoredOpencodeAuth {
        access_token: access_token.into(),
        refresh_token: "refresh".into(),
        expires_at: Some("2099-01-01T00:00:00Z".parse().unwrap()),
        client_id: "opencode-cli".into(),
        console_url: "https://opencode.ai/console".into(),
        org_id: org_id.map(str::to_owned),
        email: None,
        last_refresh_at: None,
    }
}

#[tokio::test]
async fn managed_opencode_resolves_credentials_for_generation_streaming_and_catalog() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("auth.json");
    let storage = AuthStorage::new(path.clone()).unwrap();
    storage
        .upsert_opencode_auth("opencode", grant("first", Some("test-org")))
        .unwrap();
    let app = Router::new()
        .route("/v1/chat/completions", post(|headers: HeaderMap, Json(body): Json<Value>| async move {
            use axum::response::IntoResponse;
            assert_eq!(body["model"], "test-model");
            if body["stream"] == true {
                assert_eq!(headers["authorization"], "Bearer second");
                assert!(!headers.contains_key("x-opencode-org-id"));
                (
                    [("content-type", "text/event-stream")],
                    concat!(
                        "data: {\"id\":\"id\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"test-model\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"streamed\"},\"finish_reason\":\"stop\"}]}\n\n",
                        "data: [DONE]\n\n"
                    )
                ).into_response()
            } else {
                assert_eq!(headers["authorization"], "Bearer first");
                assert_eq!(headers["x-opencode-org-id"], "test-org");
                Json(json!({
                    "id":"id","object":"chat.completion","created":0,"model":"test-model",
                    "choices":[{"index":0,"message":{"role":"assistant","content":"generated"},"finish_reason":"stop"}]
                })).into_response()
            }
        }))
        .route("/v1/models", get(|headers: HeaderMap| async move {
            assert_eq!(headers["authorization"], "Bearer first");
            assert_eq!(headers["x-opencode-org-id"], "test-org");
            Json(json!({"data":[{"id":"test-model","context_window":64000}]}))
        }));
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let mut config = ProviderConfig::openai_chat_completions_compatible_managed_oauth("test-model")
        .with_chatgpt_auth_storage_path(path)
        .with_base_url(base);
    assert!(config.api_key.is_none());
    config.credential_id = Some("opencode".into());
    let mut client = create_provider(config).unwrap();
    let models = client.model_catalog().await.unwrap().unwrap();
    assert_eq!(models[0].slug, "test-model");
    assert_eq!(models[0].context_window_tokens, 64000);
    let request = GenerationRequest::new().with_user_message("hello");
    assert_eq!(
        client.generate(request.clone()).await.unwrap().content,
        "generated"
    );

    storage
        .upsert_opencode_auth("opencode", grant("second", None))
        .unwrap();
    let mut stream = client.generate_stream(request).await.unwrap();
    let mut output = String::new();
    while let Some(chunk) = stream.recv().await {
        if let Some(text) = chunk.text {
            output.push_str(&text);
        }
    }
    assert_eq!(output, "streamed");
    server.abort();
}

#[test]
fn managed_opencode_restricts_the_bearer_to_its_origin_or_loopback() {
    let temp = TempDir::new().unwrap();
    let mut config = ProviderConfig::openai_chat_completions_compatible_managed_oauth("test-model")
        .with_chatgpt_auth_storage_path(temp.path().join("auth.json"));
    config.credential_id = Some("opencode".into());
    for base in [
        "https://other.example/v1",
        "https://opencode.ai.other.example/v1",
        "http://opencode.ai/v1",
        "https://opencode.ai:444/v1",
        "https://opencode.ai@other.example/v1",
        "https://localhost.other.example/v1",
    ] {
        assert!(
            create_provider(config.clone().with_base_url(base)).is_err(),
            "{base}"
        );
    }
    assert!(create_provider(config.clone()).is_ok());
    assert!(create_provider(config.clone().with_base_url("http://localhost:9876/v1")).is_ok());
    assert!(create_provider(config.with_base_url("http://[::1]:9876/v1")).is_ok());
}

#[tokio::test]
async fn opencode_token_resolver_distinguishes_missing_and_present_grants() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("auth.json");
    let storage = AuthStorage::new(path.clone()).unwrap();
    assert_eq!(
        resolve_opencode_oauth_access_token(Some(path.clone()), "missing")
            .await
            .unwrap(),
        None
    );
    storage
        .upsert_opencode_auth("opencode", grant("present", None))
        .unwrap();
    assert_eq!(
        resolve_opencode_oauth_access_token(Some(path), "opencode")
            .await
            .unwrap()
            .as_deref(),
        Some("present")
    );
}

#[tokio::test]
async fn compatible_api_key_client_fetches_models_filters_endpoints_and_parses_context_lengths() {
    let app = Router::new().route(
        "/v1/models",
        get(|headers: HeaderMap| async move {
            assert_eq!(headers["authorization"], "Bearer sk-compat-test");
            Json(json!({
                "data": [
                    {
                        "id": "claude-sonnet-5",
                        "context_length": 1_000_000,
                        "supported_endpoints": ["/messages"]
                    },
                    {
                        "id": "deepseek/deepseek-v4-flash",
                        "context_length": 131_072,
                        "supported_endpoints": ["/chat/completions"]
                    },
                    {
                        "id": "gpt-6.2-sol",
                        "contextLength": 1_050_000,
                        "supported_endpoints": ["/chat/completions", "/responses"]
                    },
                    {
                        "id": "opencode-limit-model",
                        "limit": { "context": 200_000 }
                    },
                    {
                        "id": "   ",
                        "context_window": 1000
                    }
                ]
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let config = ProviderConfig::openai_chat_completions_compatible(
        "sk-compat-test",
        "deepseek/deepseek-v4-flash",
    )
    .with_base_url(base);
    let client = create_provider(config).unwrap();
    let models = client.model_catalog().await.unwrap().unwrap();
    let summary: Vec<(&str, u32, Option<crate::routing::ProtocolDriver>)> = models
        .iter()
        .map(|m| (m.slug.as_str(), m.context_window_tokens, m.driver))
        .collect();
    assert_eq!(
        summary,
        vec![
            (
                "claude-sonnet-5",
                1_000_000,
                Some(crate::routing::ProtocolDriver::AnthropicMessages),
            ),
            (
                "deepseek/deepseek-v4-flash",
                131_072,
                Some(crate::routing::ProtocolDriver::OpenAiChat),
            ),
            (
                "gpt-6.2-sol",
                1_050_000,
                Some(crate::routing::ProtocolDriver::OpenAiChat),
            ),
            ("opencode-limit-model", 200_000, None),
        ]
    );
    server.abort();
}

#[tokio::test]
async fn compatible_model_catalog_times_out_when_endpoint_stalls() {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (_socket, _) = listener.accept().await.unwrap();
        std::future::pending::<()>().await;
    });

    let client = super::OpenAiChatCompletionsClient::new(
        "sk-compat-test",
        &base,
        "deepseek/deepseek-v4-flash",
        super::OpenAiChatCompletionsApiFlavor::Compatible,
    );
    let err = client
        .fetch_compatible_model_catalog(std::time::Duration::from_millis(100))
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("timed out"), "{err:#}");
    server.abort();
}
