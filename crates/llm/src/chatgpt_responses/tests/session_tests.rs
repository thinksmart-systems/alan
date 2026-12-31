//! Session identity, prompt-cache routing and auth refresh/retry for managed ChatGPT.

use super::{build_jwt, seed_chatgpt_auth, test_client};
use crate::{GenerationRequest, LlmProvider};
use alan_auth::{AuthStorage, ChatgptAuthError};
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use std::collections::HashMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;
use tempfile::TempDir;
use tokio::net::TcpListener;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    AlwaysOk,
    /// `401` for the seeded access token, success for any refreshed one.
    RejectInitial,
    AlwaysUnauthorized,
}

#[derive(Clone, Debug, PartialEq)]
struct Seen {
    authorization: String,
    account: String,
    session: String,
    conversation: String,
    originator: String,
    user_agent: String,
    cache_key: serde_json::Value,
}

#[derive(Clone)]
struct Server {
    mode: Mode,
    refresh_account: &'static str,
    initial_token: String,
    refreshes: Arc<AtomicUsize>,
    seen: Arc<Mutex<Vec<Seen>>>,
}

fn header(headers: &HeaderMap, name: &str) -> String {
    headers
        .get_all(name)
        .iter()
        .map(|value| value.to_str().unwrap().to_string())
        .collect::<Vec<_>>()
        .join(",")
}

fn completed(text: &str) -> serde_json::Value {
    serde_json::json!({
        "id": "resp_1",
        "status": "completed",
        "output": [{"type": "message", "content": [{"type": "output_text", "text": text}]}],
        "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}
    })
}

async fn responses(
    State(server): State<Server>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let authorization = header(&headers, "authorization");
    server.seen.lock().unwrap().push(Seen {
        authorization: authorization.clone(),
        account: header(&headers, "chatgpt-account-id"),
        session: header(&headers, "session_id"),
        conversation: header(&headers, "conversation_id"),
        originator: header(&headers, "originator"),
        user_agent: header(&headers, "user-agent"),
        cache_key: body["prompt_cache_key"].clone(),
    });
    let rejected = match server.mode {
        Mode::AlwaysOk => false,
        Mode::RejectInitial => authorization == format!("Bearer {}", server.initial_token),
        Mode::AlwaysUnauthorized => true,
    };
    if rejected {
        return (StatusCode::UNAUTHORIZED, "token rejected").into_response();
    }
    if body["stream"] == true {
        let event = serde_json::json!({
            "type": "response.completed",
            "sequence_number": 0,
            "response": completed("streamed")
        });
        return (
            StatusCode::OK,
            [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
            format!("data: {event}\n\n"),
        )
            .into_response();
    }
    Json(completed("plain")).into_response()
}

async fn refresh(State(server): State<Server>) -> Json<serde_json::Value> {
    let count = server.refreshes.fetch_add(1, Ordering::SeqCst) + 1;
    // Keep the refresh in flight long enough for concurrent requests to overlap it.
    tokio::time::sleep(Duration::from_millis(50)).await;
    Json(serde_json::json!({
        "id_token": build_jwt(serde_json::json!({
            "https://api.openai.com/auth": {"chatgpt_account_id": server.refresh_account}
        })),
        "access_token": refreshed_token(count),
        "refresh_token": format!("rotated-{count}"),
    }))
}

fn refreshed_token(count: usize) -> String {
    build_jwt(serde_json::json!({"exp": 4_102_444_800_i64, "token": format!("refreshed-{count}")}))
}

fn token_expiring_in(seconds: i64) -> String {
    let exp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        + seconds;
    build_jwt(serde_json::json!({"exp": exp, "token": "initial"}))
}

struct Fixture {
    url: String,
    server: Server,
    path: std::path::PathBuf,
    _temp: TempDir,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Fixture {
    fn seen(&self) -> Vec<Seen> {
        self.server.seen.lock().unwrap().clone()
    }

    fn refreshes(&self) -> usize {
        self.server.refreshes.load(Ordering::SeqCst)
    }

    fn client(&self) -> super::ChatgptResponsesClient {
        test_client(&self.url, self.path.clone())
    }
}

async fn fixture(mode: Mode, initial_token: String, refresh_account: &'static str) -> Fixture {
    let temp = TempDir::new().unwrap();
    let path = seed_chatgpt_auth(temp.path().join("auth.json"), initial_token.clone(), "r");
    let server = Server {
        mode,
        refresh_account,
        initial_token,
        refreshes: Arc::default(),
        seen: Arc::default(),
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route("/api/accounts/oauth/token", post(refresh))
        .route("/responses", post(responses))
        .with_state(server.clone());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Fixture {
        url,
        server,
        path,
        _temp: temp,
        task,
    }
}

fn user(text: &str) -> GenerationRequest {
    GenerationRequest::new().with_user_message(text)
}

async fn plain_request(client: &super::ChatgptResponsesClient) -> anyhow::Result<()> {
    let request = client.build_openai_responses_request(user("plain"), false)?;
    client.openai_responses(request).await.map(|_| ())
}

#[tokio::test]
async fn cache_key_is_stable_per_client_and_siwc_headers_omit_codex_session_headers() {
    let fixture = fixture(Mode::AlwaysOk, token_expiring_in(3600), "acct_123").await;
    let mut first = fixture.client();
    // Profile custom headers pass through while Authorization remains managed-only.
    first.custom_headers = HashMap::from([
        ("Authorization".to_string(), "spoofed".to_string()),
        ("originator".to_string(), "alan".to_string()),
        ("User-Agent".to_string(), "alan-test/1.0".to_string()),
    ]);
    let mut second = fixture.client();

    first.chat(None, "streaming").await.unwrap();
    plain_request(&first).await.unwrap();
    let mut receiver = first.generate_stream(user("stream")).await.unwrap();
    while receiver.recv().await.is_some() {}
    second.chat(None, "other client").await.unwrap();

    let seen = fixture.seen();
    assert_eq!(seen.len(), 4);
    let session = first.prompt_cache_key().to_string();
    for request in &seen[..3] {
        assert_eq!(request.session, "");
        assert_eq!(request.conversation, "");
        assert_eq!(request.account, "");
        assert_eq!(request.originator, "alan");
        assert_eq!(request.user_agent, "alan-test/1.0");
        assert_eq!(request.cache_key, serde_json::json!(session));
        assert!(request.authorization.starts_with("Bearer "));
        assert_ne!(request.authorization, "spoofed");
    }
    assert_ne!(second.prompt_cache_key(), session);
    assert_eq!(
        seen[3].cache_key,
        serde_json::json!(second.prompt_cache_key())
    );
    assert_eq!(fixture.refreshes(), 0);
}

#[tokio::test]
async fn request_session_key_derives_stable_opaque_affinity_across_clients() {
    let fixture = fixture(Mode::AlwaysOk, token_expiring_in(3600), "acct_123").await;
    let mut first = fixture.client();
    let mut second = fixture.client();

    let req_a = user("turn 1").with_session_key("boot-1/agent/root");
    let req_b = user("turn 2").with_session_key("boot-1/agent/root");
    first.generate(req_a).await.unwrap();
    let mut receiver = second.generate_stream(req_b).await.unwrap();
    while receiver.recv().await.is_some() {}

    let seen = fixture.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].cache_key, seen[1].cache_key);
    assert!(!seen[0].cache_key.as_str().unwrap().contains("agent"));
}

#[tokio::test]
async fn pinned_session_id_and_explicit_cache_key_are_respected() {
    let fixture = fixture(Mode::AlwaysOk, token_expiring_in(3600), "acct_123").await;
    let client = fixture.client().with_prompt_cache_key("process-42");
    plain_request(&client).await.unwrap();
    let mut request = client
        .build_openai_responses_request(user("explicit"), false)
        .unwrap();
    request
        .extra_params
        .insert("prompt_cache_key".into(), serde_json::json!("caller-key"));
    client.openai_responses(request).await.unwrap();

    let seen = fixture.seen();
    assert_eq!(seen[0].cache_key, serde_json::json!("process-42"));
    assert_eq!(seen[1].cache_key, serde_json::json!("caller-key"));
}

#[tokio::test]
async fn token_inside_safety_window_refreshes_before_dispatch() {
    let fixture = fixture(Mode::RejectInitial, token_expiring_in(60), "acct_123").await;
    let client = fixture.client();
    plain_request(&client).await.unwrap();

    assert_eq!(fixture.refreshes(), 1);
    let seen = fixture.seen();
    assert_eq!(seen.len(), 1, "the near-expiry token is never sent");
    assert_eq!(
        seen[0].authorization,
        format!("Bearer {}", refreshed_token(1))
    );
}

#[tokio::test]
async fn unauthorized_retries_once_with_refreshed_token_and_same_session() {
    for stream in [false, true] {
        let fixture = fixture(Mode::RejectInitial, token_expiring_in(3600), "acct_123").await;
        let mut client = fixture.client();
        if stream {
            client.chat(None, "streaming").await.unwrap();
        } else {
            plain_request(&client).await.unwrap();
        }
        assert_eq!(fixture.refreshes(), 1);
        let seen = fixture.seen();
        assert_eq!(seen.len(), 2);
        assert_eq!(
            seen[1].authorization,
            format!("Bearer {}", refreshed_token(1))
        );
        assert_eq!(seen[0].cache_key, seen[1].cache_key);
    }
}

#[tokio::test]
async fn second_unauthorized_surfaces_error_without_looping() {
    let fixture = fixture(
        Mode::AlwaysUnauthorized,
        token_expiring_in(3600),
        "acct_123",
    )
    .await;
    let error = plain_request(&fixture.client()).await.unwrap_err();
    assert!(matches!(
        error.downcast_ref::<ChatgptAuthError>(),
        Some(ChatgptAuthError::UnauthorizedAfterRefresh(body)) if body == "HTTP 401"
    ));
    assert_eq!(fixture.refreshes(), 1);
    assert_eq!(fixture.seen().len(), 2);
}

#[tokio::test]
async fn refresh_resolving_another_account_is_rejected_before_dispatch() {
    for (mode, token, dispatched) in [
        (Mode::AlwaysOk, token_expiring_in(-10), 0),
        (Mode::RejectInitial, token_expiring_in(3600), 1),
    ] {
        let fixture = fixture(mode, token, "acct_other").await;
        let before = AuthStorage::new(fixture.path.clone())
            .unwrap()
            .load()
            .unwrap();
        let error = plain_request(&fixture.client()).await.unwrap_err();
        assert!(matches!(
            error.downcast_ref::<ChatgptAuthError>(),
            Some(ChatgptAuthError::WorkspaceMismatch { expected, actual })
                if expected == "acct_123" && actual.as_deref() == Some("acct_other")
        ));
        assert_eq!(fixture.refreshes(), 1);
        assert_eq!(fixture.seen().len(), dispatched);
        let after = AuthStorage::new(fixture.path.clone())
            .unwrap()
            .load()
            .unwrap();
        assert_eq!(
            after, before,
            "a foreign-account refresh is never persisted"
        );
    }
}

#[tokio::test]
async fn concurrent_requests_share_one_refresh() {
    for (mode, token, sent) in [
        (Mode::AlwaysOk, token_expiring_in(-10), 6),
        (Mode::RejectInitial, token_expiring_in(3600), 12),
    ] {
        let fixture = fixture(mode, token, "acct_123").await;
        let client = fixture.client();
        let results = futures::future::join_all((0..6).map(|_| plain_request(&client))).await;
        assert!(results.iter().all(Result::is_ok), "{results:?}");
        assert_eq!(fixture.refreshes(), 1);
        let seen = fixture.seen();
        assert_eq!(seen.len(), sent);
        let refreshed = format!("Bearer {}", refreshed_token(1));
        assert_eq!(
            seen.iter()
                .filter(|request| request.authorization == refreshed)
                .count(),
            6
        );
        assert!(
            seen.iter()
                .all(|request| request.cache_key == serde_json::json!(client.prompt_cache_key()))
        );
    }
}

#[tokio::test]
async fn select_cancel_mid_generate_stream_refresh_still_persists_rotated_token() {
    use axum::routing::get;

    let temp = TempDir::new().unwrap();
    let path = seed_chatgpt_auth(
        temp.path().join("auth.json"),
        token_expiring_in(-60),
        "single-use-1",
    );
    let refreshes = Arc::new(AtomicUsize::new(0));
    let (started_tx, started_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let started_tx = Arc::new(Mutex::new(Some(started_tx)));
    let release_rx = Arc::new(tokio::sync::Mutex::new(Some(release_rx)));
    let refreshes_clone = refreshes.clone();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route(
            "/api/accounts/oauth/token",
            post(move || {
                let refreshes = refreshes_clone.clone();
                let started_tx = started_tx.clone();
                let release_rx = release_rx.clone();
                async move {
                    let count = refreshes.fetch_add(1, Ordering::SeqCst) + 1;
                    if let Some(tx) = started_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    if let Some(rx) = release_rx.lock().await.take() {
                        let _ = rx.await;
                    }
                    Json(serde_json::json!({
                        "id_token": build_jwt(serde_json::json!({
                            "https://api.openai.com/auth": {"chatgpt_account_id": "acct_123"}
                        })),
                        "access_token": refreshed_token(count),
                        "refresh_token": format!("rotated-after-select-cancel-{count}"),
                    }))
                }
            }),
        )
        .route(
            "/responses",
            post(|| async {
                let event = serde_json::json!({
                    "type": "response.completed",
                    "sequence_number": 0,
                    "response": completed("ok-after-cancel")
                });
                (
                    StatusCode::OK,
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    format!("data: {event}\n\n"),
                )
            }),
        )
        .route(
            "/models",
            get(|| async { Json(serde_json::json!({"models": []})) }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let mut client = test_client(&url, path.clone());
    let (abort_tx, abort_rx) = tokio::sync::oneshot::channel::<()>();
    let stream_task = tokio::spawn(async move {
        tokio::select! {
            biased;
            _ = abort_rx => Err("aborted"),
            res = client.generate_stream(user("hello")) => Ok(res),
        }
    });
    tokio::time::timeout(Duration::from_secs(2), started_rx)
        .await
        .unwrap()
        .unwrap();
    abort_tx.send(()).unwrap();
    assert!(matches!(stream_task.await.unwrap(), Err("aborted")));

    release_tx.send(()).unwrap();
    // Wait until the detached refresh persists the rotated token to disk.
    let persisted = tokio::time::timeout(Duration::from_secs(2), async {
        let storage = AuthStorage::new(path.clone()).unwrap();
        loop {
            if let Some(auth) = storage.default_chatgpt_auth().unwrap()
                && auth.tokens.refresh_token == "rotated-after-select-cancel-1"
            {
                return auth;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("detached refresh must persist rotated token after tokio::select! cancel");
    assert_eq!(persisted.tokens.access_token, refreshed_token(1));
    assert_eq!(refreshes.load(Ordering::SeqCst), 1);

    // Next turn succeeds using the persisted token with zero additional OAuth refreshes.
    let mut next_client = test_client(&url, path);
    let mut rx = next_client
        .generate_stream(user("follow-up"))
        .await
        .unwrap();
    while rx.recv().await.is_some() {}
    assert_eq!(refreshes.load(Ordering::SeqCst), 1);
    server.abort();
}

#[tokio::test]
async fn passive_model_catalog_skips_oauth_refresh_on_expired_or_401_and_uses_valid_token() {
    use axum::routing::get;

    let refreshes = Arc::new(AtomicUsize::new(0));
    let model_hits = Arc::new(AtomicUsize::new(0));
    let reject_models = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let refreshes_clone = refreshes.clone();
    let model_hits_clone = model_hits.clone();
    let reject_models_clone = reject_models.clone();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route(
            "/api/accounts/oauth/token",
            post(move || {
                let refreshes = refreshes_clone.clone();
                async move {
                    let count = refreshes.fetch_add(1, Ordering::SeqCst) + 1;
                    Json(serde_json::json!({
                        "id_token": build_jwt(serde_json::json!({
                            "https://api.openai.com/auth": {"chatgpt_account_id": "acct_123"}
                        })),
                        "access_token": refreshed_token(count),
                        "refresh_token": format!("rotated-{count}"),
                    }))
                }
            }),
        )
        .route(
            "/models",
            get(move || {
                let hits = model_hits_clone.clone();
                let reject = reject_models_clone.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    if reject.load(Ordering::SeqCst) {
                        return (StatusCode::UNAUTHORIZED, "expired").into_response();
                    }
                    Json(serde_json::json!({
                        "models": [{"slug": "gpt-5.4", "visibility": "list", "priority": 1}]
                    }))
                    .into_response()
                }
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    // 1. Expired token: passive discovery must NOT hit /oauth/token or /models.
    let temp = TempDir::new().unwrap();
    let path = seed_chatgpt_auth(
        temp.path().join("auth.json"),
        token_expiring_in(-60),
        "untouched-refresh",
    );
    let client = test_client(&url, path.clone());
    let err = client.passive_model_catalog().await.unwrap_err();
    assert!(matches!(
        err.downcast_ref::<ChatgptAuthError>(),
        Some(ChatgptAuthError::TokenExpired)
    ));
    assert_eq!(refreshes.load(Ordering::SeqCst), 0);
    assert_eq!(model_hits.load(Ordering::SeqCst), 0);
    assert_eq!(
        AuthStorage::new(path.clone())
            .unwrap()
            .default_chatgpt_auth()
            .unwrap()
            .unwrap()
            .tokens
            .refresh_token,
        "untouched-refresh"
    );

    // 2. Explicit model_catalog() DOES refresh and return live models.
    let explicit = client.model_catalog().await.unwrap().unwrap();
    assert_eq!(explicit[0].slug, "gpt-5.4");
    assert_eq!(refreshes.load(Ordering::SeqCst), 1);
    assert_eq!(model_hits.load(Ordering::SeqCst), 1);

    // 3. Valid cached token: passive discovery succeeds without refreshing.
    let passive = client.passive_model_catalog().await.unwrap().unwrap();
    assert_eq!(passive[0].slug, "gpt-5.4");
    assert_eq!(refreshes.load(Ordering::SeqCst), 1);
    assert_eq!(model_hits.load(Ordering::SeqCst), 2);

    // 4. Valid cached token receiving 401: passive discovery fails without refreshing.
    reject_models.store(true, Ordering::SeqCst);
    assert!(client.passive_model_catalog().await.is_err());
    assert_eq!(refreshes.load(Ordering::SeqCst), 1);
    assert_eq!(model_hits.load(Ordering::SeqCst), 3);

    server.abort();
}

#[tokio::test]
async fn unauthorized_followed_by_transient_refresh_503_does_not_classify_as_auth_failed() {
    for (token_status, token_body, expected_reason, expected_kind) in [
        (
            StatusCode::SERVICE_UNAVAILABLE,
            serde_json::json!({"error": "upstream_unavailable"}),
            "stream_error:unavailable",
            crate::ProviderFailureKind::UpstreamUnavailable,
        ),
        (
            StatusCode::BAD_REQUEST,
            serde_json::json!({"error": "invalid_grant"}),
            "stream_error:authentication",
            crate::ProviderFailureKind::AuthFailed,
        ),
    ] {
        let temp = TempDir::new().unwrap();
        let path = seed_chatgpt_auth(
            temp.path().join("auth.json"),
            token_expiring_in(3600),
            "refresh-token",
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .route(
                "/api/accounts/oauth/token",
                post(move || {
                    let body = token_body.clone();
                    async move { (token_status, Json(body)) }
                }),
            )
            .route(
                "/responses",
                post(|| async { (StatusCode::UNAUTHORIZED, "stale access token") }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let err = plain_request(&test_client(&url, path)).await.unwrap_err();
        let reason = crate::safe_failure_reason(&err);
        assert_eq!(reason, expected_reason, "{token_status}: {err:#}");
        assert_eq!(
            crate::ProviderFailureKind::from_safe_failure_reason(reason),
            Some(expected_kind)
        );
        if expected_kind == crate::ProviderFailureKind::AuthFailed {
            assert!(format!("{err:#}").contains("alan connection login"));
        }
        server.abort();
    }
}
