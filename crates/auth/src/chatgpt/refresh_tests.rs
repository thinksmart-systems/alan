//! Expiry-aware and single-flight refresh behaviour against a local token endpoint.

use super::tests::build_jwt;
use super::*;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

mod credential_scope;

/// Minimal `/oauth/token` endpoint answering every request with `account`'s tokens.
struct TokenServer {
    issuer: String,
    refreshes: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for TokenServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn id_token(account: &str) -> String {
    build_jwt(json!({"https://api.openai.com/auth": {"chatgpt_account_id": account}}))
}

fn access_token(exp: i64, label: &str) -> String {
    build_jwt(json!({"exp": exp, "token": label}))
}

fn far_future() -> i64 {
    4_102_444_800
}

async fn spawn_token_server(account: &'static str) -> TokenServer {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}", listener.local_addr().unwrap());
    let refreshes = Arc::new(AtomicUsize::new(0));
    let counter = refreshes.clone();
    let task = tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let count = counter.clone();
            tokio::spawn(async move {
                let mut request = Vec::new();
                loop {
                    let mut chunk = [0; 4096];
                    let read = stream.read(&mut chunk).await.unwrap();
                    if read == 0 {
                        return;
                    }
                    request.extend_from_slice(&chunk[..read]);
                    let raw = String::from_utf8_lossy(&request);
                    let Some(end) = raw.find("\r\n\r\n") else {
                        continue;
                    };
                    let length = raw[..end]
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if request.len() >= end + 4 + length {
                        break;
                    }
                }
                let request_raw = String::from_utf8_lossy(&request);
                assert!(request_raw.starts_with("POST /api/accounts/oauth/token "));
                let body_part = request_raw
                    .split_once("\r\n\r\n")
                    .map(|(_, b)| b)
                    .unwrap_or("");
                assert!(body_part.contains("grant_type=refresh_token"));
                assert!(body_part.contains("client_id=oaiapp_test"));
                assert!(body_part.contains("resource=https%3A%2F%2Fapi.openai.com%2Fv1"));
                let n = count.fetch_add(1, Ordering::SeqCst) + 1;
                // Hold the response so concurrent callers really overlap the refresh.
                tokio::time::sleep(Duration::from_millis(50)).await;
                let body = json!({
                    "id_token": id_token(account),
                    "access_token": access_token(far_future(), &format!("refreshed-{n}")),
                    "refresh_token": format!("rotated-{n}"),
                })
                .to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes()).await;
            });
        }
    });
    TokenServer {
        issuer,
        refreshes,
        task,
    }
}

fn manager_for(temp: &TempDir, issuer: &str) -> ChatgptAuthManager {
    manager_for_credential(temp, issuer, crate::storage::DEFAULT_CHATGPT_CREDENTIAL_ID)
}

fn manager_for_credential(temp: &TempDir, issuer: &str, credential_id: &str) -> ChatgptAuthManager {
    let mut manager = ChatgptAuthManager::with_credential_id(
        ChatgptAuthConfig {
            storage_path: temp.path().join("auth.json"),
            issuer: issuer.to_string(),
            resource: "https://api.openai.com/v1".to_string(),
            agent_name_hint: "Alan".to_string(),
            browser_callback_port: 1455,
        },
        credential_id,
    )
    .unwrap();
    Arc::get_mut(&mut manager.inner).unwrap().client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    manager
}

fn stored_auth(account: &str, access: String, refresh: &str) -> StoredChatgptAuth {
    use crate::token_data::{ChatgptIdTokenInfo, ChatgptTokenData};
    StoredChatgptAuth::from_tokens(
        ChatgptTokenData {
            id_token: ChatgptIdTokenInfo {
                account_id: Some(account.to_string()),
                raw_jwt: id_token(account),
                ..Default::default()
            },
            access_token: access,
            refresh_token: refresh.to_string(),
        },
        "oaiapp_test".to_string(),
        vec!["chatgpt.tokens.use.direct".to_string()],
    )
    .expect("stored auth")
}

fn seed(manager: &ChatgptAuthManager, access: String) {
    manager
        .import_token_bundle(ImportedChatgptTokenBundle {
            id_token: id_token("acct-test"),
            access_token: access,
            refresh_token: "old-refresh".into(),
            client_id: "oaiapp_test".into(),
            scopes: vec![
                "openid".into(),
                "offline_access".into(),
                "resource.invoke".into(),
                "chatgpt.tokens.use.direct".into(),
            ],
        })
        .unwrap();
}

#[tokio::test]
async fn token_inside_safety_window_refreshes_before_use() {
    let server = spawn_token_server("acct-test").await;
    let temp = TempDir::new().unwrap();
    let manager = manager_for(&temp, &server.issuer);
    let near_expiry = Utc::now().timestamp() + 60;
    seed(&manager, access_token(near_expiry, "near-expiry"));

    let auth = manager
        .request_auth_for_account(Some("acct-test"))
        .await
        .unwrap();
    assert_eq!(auth.access_token, access_token(far_future(), "refreshed-1"));
    assert_eq!(server.refreshes.load(Ordering::SeqCst), 1);
    let stored = manager
        .inner
        .storage
        .default_chatgpt_auth()
        .unwrap()
        .unwrap();
    assert_eq!(stored.tokens.refresh_token, "rotated-1");

    // A token comfortably outside the window is used as-is.
    manager.request_auth().await.unwrap();
    assert_eq!(server.refreshes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn token_outside_safety_window_is_not_refreshed() {
    let server = spawn_token_server("acct-test").await;
    let temp = TempDir::new().unwrap();
    let manager = manager_for(&temp, &server.issuer);
    let fresh = access_token(Utc::now().timestamp() + 3600, "fresh");
    seed(&manager, fresh.clone());

    assert_eq!(manager.request_auth().await.unwrap().access_token, fresh);
    assert_eq!(server.refreshes.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn concurrent_requests_with_expired_token_share_one_refresh() {
    let server = spawn_token_server("acct-test").await;
    let temp = TempDir::new().unwrap();
    let manager = manager_for(&temp, &server.issuer);
    seed(&manager, access_token(1, "expired"));
    // A second manager over the same Host store models another client/Process.
    let other = manager_for(&temp, &server.issuer);

    let mut tasks = Vec::new();
    for index in 0..8 {
        let manager = if index % 2 == 0 {
            manager.clone()
        } else {
            other.clone()
        };
        tasks.push(tokio::spawn(async move {
            manager.request_auth_for_account(Some("acct-test")).await
        }));
    }
    for task in tasks {
        let auth = task.await.unwrap().unwrap();
        assert_eq!(auth.access_token, access_token(far_future(), "refreshed-1"));
    }
    assert_eq!(server.refreshes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn rejected_token_refreshes_once_for_concurrent_unauthorized_requests() {
    let server = spawn_token_server("acct-test").await;
    let temp = TempDir::new().unwrap();
    let manager = manager_for(&temp, &server.issuer);
    let rejected = access_token(far_future(), "rejected");
    seed(&manager, rejected.clone());

    let mut tasks = Vec::new();
    for _ in 0..4 {
        let manager = manager.clone();
        let rejected = rejected.clone();
        tasks.push(tokio::spawn(async move {
            manager
                .refresh_rejected_auth_for_account(Some("acct-test"), &rejected)
                .await
        }));
    }
    for task in tasks {
        let auth = task.await.unwrap().unwrap();
        assert_eq!(auth.access_token, access_token(far_future(), "refreshed-1"));
    }
    assert_eq!(server.refreshes.load(Ordering::SeqCst), 1);

    // A late 401 for the already-replaced token reuses the rotation.
    let late = manager
        .refresh_rejected_auth_for_account(Some("acct-test"), &rejected)
        .await
        .unwrap();
    assert_eq!(late.access_token, access_token(far_future(), "refreshed-1"));
    assert_eq!(server.refreshes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn refresh_resolving_another_account_is_rejected_and_not_persisted() {
    let server = spawn_token_server("acct-intruder").await;
    let temp = TempDir::new().unwrap();
    let manager = manager_for(&temp, &server.issuer);
    seed(&manager, access_token(1, "expired"));
    let before = manager.inner.storage.load().unwrap();

    for result in [
        manager.request_auth_for_account(Some("acct-test")).await,
        manager.request_auth().await,
    ] {
        assert!(matches!(
            result,
            Err(ChatgptAuthError::WorkspaceMismatch { ref expected, ref actual })
                if expected == "acct-test" && actual.as_deref() == Some("acct-intruder")
        ));
    }
    assert_eq!(manager.inner.storage.load().unwrap(), before);
}

#[tokio::test]
async fn mismatched_account_constraint_aborts_before_refreshing() {
    let server = spawn_token_server("acct-test").await;
    let temp = TempDir::new().unwrap();
    let manager = manager_for(&temp, &server.issuer);
    seed(&manager, access_token(1, "expired"));

    let error = manager
        .request_auth_for_account(Some("acct-expected"))
        .await
        .expect_err("bound account mismatch");
    assert!(matches!(
        error,
        ChatgptAuthError::WorkspaceMismatch { ref expected, ref actual }
            if expected == "acct-expected" && actual.as_deref() == Some("acct-test")
    ));
    assert_eq!(server.refreshes.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn refresh_keeps_subject_and_account_id_distinct() {
    let id_with_both = build_jwt(json!({
        "sub": "auth0|user-1",
        "https://api.openai.com/auth": {
            "chatgpt_account_id": "acct-test"
        }
    }));
    let valid_access = build_jwt(json!({
        "sub": "auth0|user-1",
        "exp": far_future()
    }));
    let wrong_subject_access = build_jwt(json!({
        "sub": "auth0|intruder",
        "exp": far_future()
    }));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}", listener.local_addr().unwrap());
    let first_id = id_with_both.clone();
    let first_access = valid_access.clone();
    let second_id = id_with_both.clone();
    let second_access = wrong_subject_access;
    let task = tokio::spawn(async move {
        for (body_id, body_access, next_refresh) in [
            (first_id, first_access, "rotated-ok"),
            (second_id, second_access, "rotated-bad"),
        ] {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 4096];
            let _ = stream.read(&mut request).await.unwrap();
            let body = json!({
                "id_token": body_id,
                "access_token": body_access,
                "refresh_token": next_refresh,
            })
            .to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes()).await;
        }
    });

    let temp = TempDir::new().unwrap();
    let manager = manager_for(&temp, &issuer);
    manager
        .import_token_bundle(ImportedChatgptTokenBundle {
            id_token: id_with_both,
            access_token: build_jwt(json!({"sub": "auth0|user-1", "exp": 1})),
            refresh_token: "old-refresh".into(),
            client_id: "oaiapp_test".into(),
            scopes: vec!["openid".into(), "chatgpt.tokens.use.direct".into()],
        })
        .unwrap();

    // First refresh returns access_token with `sub: auth0|user-1` and no `chatgpt_account_id`:
    // must succeed without comparing `sub` against `acct-test`.
    let auth = manager
        .request_auth_for_account(Some("acct-test"))
        .await
        .expect("sub-only access token must pass refresh check");
    assert_eq!(auth.account_id, "acct-test");
    assert_eq!(auth.access_token, valid_access);
    let stored_after_ok = manager.inner.storage.load().unwrap();
    assert_eq!(
        stored_after_ok
            .default_chatgpt()
            .unwrap()
            .tokens
            .refresh_token,
        "rotated-ok"
    );

    // Second refresh returns access_token with a different `sub`: must reject and not persist.
    let err = manager
        .force_refresh_auth_for_account(Some("acct-test"))
        .await
        .expect_err("different access-token sub must fail");
    assert!(matches!(
        err,
        ChatgptAuthError::WorkspaceMismatch { ref expected, ref actual }
            if expected == "auth0|user-1" && actual.as_deref() == Some("auth0|intruder")
    ));
    assert_eq!(manager.inner.storage.load().unwrap(), stored_after_ok);
    task.abort();
}

#[tokio::test]
async fn refresh_rejections_explain_recovery_without_leaking_or_replacing_credentials() {
    use crate::test_http::{listener, read_request, send_json};
    for (status, error, hint) in [
        (
            "400 Bad Request",
            json!("invalid_grant"),
            "alan connection login",
        ),
        (
            "401 Unauthorized",
            json!({"code":"refresh_token_reused","message":"secret"}),
            "alan connection login",
        ),
        (
            "400 Bad Request",
            json!("invalid_request"),
            "(invalid_request)",
        ),
        ("400 Bad Request", json!("secret"), "HTTP 400 Bad Request"),
        (
            "500 Internal Server Error",
            json!("invalid_grant"),
            "HTTP 500 Internal Server Error",
        ),
    ] {
        let (issuer, socket) = listener().await;
        let server = tokio::spawn(async move {
            let (mut stream, _) = socket.accept().await.unwrap();
            read_request(&mut stream).await;
            send_json(
                &mut stream,
                status,
                json!({"error":error, "error_description":"secret"}),
            )
            .await;
        });
        let temp = TempDir::new().unwrap();
        let manager = manager_for(&temp, &issuer);
        seed(&manager, access_token(1, "expired"));
        let before = manager.stored_chatgpt().unwrap();
        let error = manager.request_auth().await.unwrap_err().to_string();
        server.await.unwrap();
        assert!(error.contains(hint), "{error}");
        assert_eq!(error.contains("login"), hint.contains("login"));
        assert!(!error.contains("secret"));
        assert!(manager.stored_chatgpt().unwrap() == before);
    }
}

#[tokio::test]
async fn refresh_distinguishes_transient_http_errors_from_permanent_grant_rejection() {
    use crate::test_http::{listener, read_request, send_json};

    for (status, body, expected_transient_kind, expected_kind) in [
        (
            "400 Bad Request",
            json!({"error": "invalid_grant"}),
            None,
            Some(ChatgptAuthErrorKind::RefreshFailed),
        ),
        (
            "401 Unauthorized",
            json!({"error": "unauthorized"}),
            None,
            Some(ChatgptAuthErrorKind::RefreshFailed),
        ),
        (
            "403 Forbidden",
            json!({"error": "forbidden"}),
            None,
            Some(ChatgptAuthErrorKind::RefreshFailed),
        ),
        (
            "408 Request Timeout",
            json!({"error": "timeout"}),
            Some(ChatgptTransientRefreshKind::Timeout),
            Some(ChatgptAuthErrorKind::RefreshTransient),
        ),
        (
            "429 Too Many Requests",
            json!({"error": "rate_limit"}),
            Some(ChatgptTransientRefreshKind::RateLimited),
            Some(ChatgptAuthErrorKind::RefreshTransient),
        ),
        (
            "503 Service Unavailable",
            json!({"error": "upstream_down"}),
            Some(ChatgptTransientRefreshKind::Unavailable),
            Some(ChatgptAuthErrorKind::RefreshTransient),
        ),
    ] {
        let (issuer, socket) = listener().await;
        let server = tokio::spawn(async move {
            let (mut stream, _) = socket.accept().await.unwrap();
            read_request(&mut stream).await;
            send_json(&mut stream, status, body).await;
        });
        let temp = TempDir::new().unwrap();
        let manager = manager_for(&temp, &issuer);
        seed(&manager, access_token(1, "expired"));
        let err = manager.request_auth().await.unwrap_err();
        server.await.unwrap();
        assert_eq!(err.kind(), expected_kind, "{status}: {err}");
        let actual_transient = match &err {
            ChatgptAuthError::RefreshTransient { kind, .. } => Some(*kind),
            _ => None,
        };
        assert_eq!(actual_transient, expected_transient_kind, "{status}: {err}");
    }
}

#[test]
fn cached_request_auth_returns_only_non_expiring_tokens_without_refreshing() {
    let temp = TempDir::new().unwrap();
    let manager = manager_for(&temp, "http://127.0.0.1:1");

    assert!(
        manager
            .cached_request_auth_for_account(None)
            .unwrap()
            .is_none()
    );

    // Expired or inside the 5-minute refresh window -> None (no refresh triggered).
    seed(&manager, access_token(1, "expired"));
    assert!(
        manager
            .cached_request_auth_for_account(Some("acct-test"))
            .unwrap()
            .is_none()
    );
    seed(
        &manager,
        access_token(Utc::now().timestamp() + 60, "near-expiry"),
    );
    assert!(
        manager
            .cached_request_auth_for_account(Some("acct-test"))
            .unwrap()
            .is_none()
    );

    // Fresh token outside the refresh window -> returned directly.
    let fresh = access_token(far_future(), "fresh");
    seed(&manager, fresh.clone());
    let cached = manager
        .cached_request_auth_for_account(Some("acct-test"))
        .unwrap()
        .expect("fresh token should be returned without refresh");
    assert_eq!(cached.access_token, fresh);
    assert_eq!(cached.account_id, "acct-test");

    // Bound account mismatch still fails closed.
    assert!(matches!(
        manager.cached_request_auth_for_account(Some("acct-other")),
        Err(ChatgptAuthError::WorkspaceMismatch { .. })
    ));
}
