//! Behavior tests for graceful in-flight refresh drain, post-HTTP-200 rotation
//! persistence ordering, and the zero-secret `auth-refresh-audit.jsonl` log.

use super::audit::{
    AUTH_REFRESH_AUDIT_FILE_NAME, ChatgptRefreshAuditEntry, append_refresh_audit_with_limit,
    read_latest_chatgpt_refresh_audit,
};
use super::tests::build_jwt;
use super::*;
use crate::storage::AuthStorage;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Notify;

fn id_token(account: &str) -> String {
    build_jwt(json!({
        "sub": format!("user-{account}"),
        "https://api.openai.com/auth": {"chatgpt_account_id": account}
    }))
}

fn access_token(exp: i64, label: &str) -> String {
    build_jwt(json!({"exp": exp, "token": label}))
}

fn far_future() -> i64 {
    4_102_444_800
}

fn manager_for(temp: &TempDir, issuer: &str, credential_id: &str) -> ChatgptAuthManager {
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

fn seed(manager: &ChatgptAuthManager, account: &str, access: String, refresh: &str) {
    manager
        .import_token_bundle(ImportedChatgptTokenBundle {
            id_token: id_token(account),
            access_token: access,
            refresh_token: refresh.to_string(),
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

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> String {
    let mut request = Vec::new();
    loop {
        let mut chunk = [0; 4096];
        let read = stream.read(&mut chunk).await.unwrap();
        if read == 0 {
            break;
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
    String::from_utf8_lossy(&request).into_owned()
}

struct GatedTokenServer {
    issuer: String,
    request_arrived: Arc<Notify>,
    release_response: Arc<Notify>,
    requests: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for GatedTokenServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn spawn_gated_token_server(
    status_line: &'static str,
    response_body: String,
) -> GatedTokenServer {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}", listener.local_addr().unwrap());
    let request_arrived = Arc::new(Notify::new());
    let release_response = Arc::new(Notify::new());
    let requests = Arc::new(AtomicUsize::new(0));

    let arrived = request_arrived.clone();
    let release = release_response.clone();
    let counter = requests.clone();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let arrived = arrived.clone();
            let release = release.clone();
            let counter = counter.clone();
            let body = response_body.clone();
            tokio::spawn(async move {
                let _ = read_http_request(&mut stream).await;
                counter.fetch_add(1, Ordering::SeqCst);
                arrived.notify_waiters();
                release.notified().await;
                let response = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            });
        }
    });
    GatedTokenServer {
        issuer,
        request_arrived,
        release_response,
        requests,
        task,
    }
}

fn read_audit_entries(temp: &TempDir) -> (String, Vec<ChatgptRefreshAuditEntry>) {
    let path = temp.path().join(AUTH_REFRESH_AUDIT_FILE_NAME);
    let raw = std::fs::read_to_string(&path).unwrap();
    let entries = raw
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<ChatgptRefreshAuditEntry>(line).unwrap())
        .collect();
    (raw, entries)
}

#[tokio::test]
async fn wait_for_in_flight_chatgpt_refreshes_drains_and_times_out_cleanly() {
    let temp = TempDir::new().unwrap();
    let rotated_access = access_token(far_future(), "access-r2-sentinel");
    let body = json!({
        "id_token": id_token("acct-drain"),
        "access_token": rotated_access,
        "refresh_token": "refresh-r2-sentinel",
    })
    .to_string();
    let server = spawn_gated_token_server("200 OK", body).await;
    let manager = manager_for(&temp, &server.issuer, "cred-drain");
    seed(
        &manager,
        "acct-drain",
        access_token(1, "access-r1-sentinel"),
        "refresh-r1-sentinel",
    );

    // Start refresh and wait until the HTTP request is actively in flight at the server.
    let arrived = server.request_arrived.notified();
    let caller = tokio::spawn({
        let manager = manager.clone();
        async move { manager.request_auth().await }
    });
    arrived.await;

    // Drop the caller future mid-flight (simulating cancellation/exit before response arrives).
    caller.abort();
    let _ = caller.await;

    // Short drain timeout returns `false` while the refresh is still blocked at HTTP.
    assert!(
        !wait_for_in_flight_chatgpt_refreshes(Duration::from_millis(30)).await,
        "drain should return false when in-flight refresh exceeds timeout"
    );

    // Release the HTTP response and wait for graceful drain to persist R2 to auth.json.
    server.release_response.notify_waiters();
    assert!(
        wait_for_in_flight_chatgpt_refreshes(Duration::from_secs(5)).await,
        "drain should return true once in-flight refresh finishes"
    );

    let stored = manager.stored_chatgpt().unwrap().unwrap();
    assert_eq!(stored.tokens.refresh_token, "refresh-r2-sentinel");
    assert_eq!(stored.tokens.access_token, rotated_access);
    assert_eq!(server.requests.load(Ordering::SeqCst), 1);

    // Audit entry recorded `ok` with zero leaked tokens.
    let (raw, entries) = read_audit_entries(&temp);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].outcome, "ok");
    assert_eq!(entries[0].mode, "if_needed");
    assert_eq!(entries[0].credential_id, "cred-drain");
    assert_eq!(entries[0].http_status, Some(200));
    assert!(entries[0].oauth_error.is_none());
    for secret in [
        "access-r1-sentinel",
        "refresh-r1-sentinel",
        "access-r2-sentinel",
        "refresh-r2-sentinel",
        &stored.tokens.id_token.raw_jwt,
    ] {
        assert!(!raw.contains(secret), "audit log leaked sensitive token");
    }
}

#[tokio::test]
async fn post_http_200_expected_account_mismatch_still_persists_rotated_refresh_token() {
    let temp = TempDir::new().unwrap();
    let rotated_access = access_token(far_future(), "access-r2-mismatch");
    let body = json!({
        "id_token": id_token("acct-stored"),
        "access_token": rotated_access,
        "refresh_token": "refresh-r2-preserved",
    })
    .to_string();
    let server = spawn_gated_token_server("200 OK", body).await;
    let manager = manager_for(&temp, &server.issuer, "cred-mismatch");
    seed(
        &manager,
        "acct-stored",
        access_token(1, "access-r1-mismatch"),
        "refresh-r1-mismatch",
    );
    let existing = manager.stored_chatgpt().unwrap().unwrap();

    // Release response immediately when the HTTP request arrives.
    let releaser = tokio::spawn({
        let arrived = server.request_arrived.clone();
        let release = server.release_response.clone();
        async move {
            arrived.notified().await;
            release.notify_waiters();
        }
    });

    // Server rotated tokens cleanly for `acct-stored`, while caller expected `acct-other`.
    let err = manager
        .refresh_inner_for_audit(&existing, Some("acct-other"))
        .await
        .unwrap_err();
    releaser.await.unwrap();

    assert!(matches!(
        err,
        ChatgptAuthError::WorkspaceMismatch { ref expected, ref actual }
            if expected == "acct-other" && actual.as_deref() == Some("acct-stored")
    ));

    // Critical invariant: R2 MUST have been saved so single-use R1 is never burned!
    let stored = manager.stored_chatgpt().unwrap().unwrap();
    assert_eq!(stored.tokens.refresh_token, "refresh-r2-preserved");
    assert_eq!(stored.tokens.access_token, rotated_access);

    // Negative control: if the server itself returns a different account_id than `existing`,
    // auth.json MUST NOT be overwritten.
    let wrong_acct_body = json!({
        "id_token": id_token("acct-hijack"),
        "access_token": access_token(far_future(), "access-hijack"),
        "refresh_token": "refresh-hijack",
    })
    .to_string();
    let wrong_server = spawn_gated_token_server("200 OK", wrong_acct_body).await;
    let manager2 = manager_for(&temp, &wrong_server.issuer, "cred-mismatch");
    let current = manager2.stored_chatgpt().unwrap().unwrap();
    let releaser2 = tokio::spawn({
        let arrived = wrong_server.request_arrived.clone();
        let release = wrong_server.release_response.clone();
        async move {
            arrived.notified().await;
            release.notify_waiters();
        }
    });
    let err2 = manager2
        .refresh_inner_for_audit(&current, Some("acct-stored"))
        .await
        .unwrap_err();
    releaser2.await.unwrap();
    assert!(matches!(err2, ChatgptAuthError::WorkspaceMismatch { .. }));
    let still_stored = manager2.stored_chatgpt().unwrap().unwrap();
    assert_eq!(still_stored.tokens.refresh_token, "refresh-r2-preserved");
}

#[tokio::test]
async fn refresh_audit_records_outcomes_enforces_0600_nofollow_bounds_and_never_leaks_secrets() {
    let temp = TempDir::new().unwrap();

    // 1. `invalid_grant` with raw secret-bearing error_description: only safe code is logged.
    let invalid_grant_body = json!({
        "error": "invalid_grant",
        "error_description": "refresh_token=raw-secret-desc-999 access_token=raw-access-desc-888"
    })
    .to_string();
    let ig_server = spawn_gated_token_server("400 Bad Request", invalid_grant_body).await;
    let manager = manager_for(&temp, &ig_server.issuer, "cred-audit");
    seed(
        &manager,
        "acct-audit",
        access_token(1, "access-audit-secret"),
        "refresh-audit-secret",
    );
    let rel1 = tokio::spawn({
        let a = ig_server.request_arrived.clone();
        let r = ig_server.release_response.clone();
        async move {
            a.notified().await;
            r.notify_waiters();
        }
    });
    let err = manager.request_auth().await.unwrap_err();
    rel1.await.unwrap();
    assert_eq!(err.kind(), Some(ChatgptAuthErrorKind::RefreshFailed));

    // 2. Transient 503 outcome.
    let transient_body = json!({
        "error": "unlisted_secret_code_xyz",
        "error_description": "internal-secret-body-777"
    })
    .to_string();
    let tr_server = spawn_gated_token_server("503 Service Unavailable", transient_body).await;
    let manager_tr = manager_for(&temp, &tr_server.issuer, "cred-audit");
    let rel2 = tokio::spawn({
        let a = tr_server.request_arrived.clone();
        let r = tr_server.release_response.clone();
        async move {
            a.notified().await;
            r.notify_waiters();
        }
    });
    let tr_err = manager_tr.request_auth().await.unwrap_err();
    rel2.await.unwrap();
    assert_eq!(tr_err.kind(), Some(ChatgptAuthErrorKind::RefreshTransient));

    // 3. `reused_after_lock`: hold the refresh lock externally while another refresher updates auth.json.
    let storage = AuthStorage::new(temp.path().join("auth.json")).unwrap();
    let ok_server = spawn_gated_token_server(
        "200 OK",
        json!({
            "id_token": id_token("acct-audit"),
            "access_token": access_token(far_future(), "should-not-run"),
            "refresh_token": "should-not-run-rt",
        })
        .to_string(),
    )
    .await;
    let manager_reuse = manager_for(&temp, &ok_server.issuer, "cred-audit");
    let guard = storage.lock_refresh("chatgpt", "cred-audit").await.unwrap();
    let waiter = tokio::spawn({
        let m = manager_reuse.clone();
        async move { m.request_auth().await }
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    // Rotate auth.json while waiter is blocked on lock_refresh.
    seed(
        &manager_reuse,
        "acct-audit",
        access_token(far_future(), "rotated-by-peer"),
        "peer-rotated-rt",
    );
    drop(guard);
    let reused = waiter.await.unwrap().unwrap();
    assert_eq!(reused.account_id, "acct-audit");
    assert_eq!(ok_server.requests.load(Ordering::SeqCst), 0);

    // Inspect recorded audit entries + zero-secret assertions.
    let (raw, entries) = read_audit_entries(&temp);
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].outcome, "invalid_grant");
    assert_eq!(entries[0].http_status, Some(400));
    assert_eq!(entries[0].oauth_error.as_deref(), Some("invalid_grant"));
    assert_eq!(entries[1].outcome, "transient");
    assert_eq!(entries[1].http_status, Some(503));
    assert!(entries[1].oauth_error.is_none());
    assert_eq!(entries[2].outcome, "reused_after_lock");
    assert!(entries[2].http_status.is_none());

    for forbidden in [
        "raw-secret-desc-999",
        "raw-access-desc-888",
        "internal-secret-body-777",
        "unlisted_secret_code_xyz",
        "access-audit-secret",
        "refresh-audit-secret",
        "peer-rotated-rt",
    ] {
        assert!(!raw.contains(forbidden), "audit log leaked sensitive value");
    }

    // Verify 0600 permissions on Unix.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(temp.path().join(AUTH_REFRESH_AUDIT_FILE_NAME))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    // Verify read_latest_chatgpt_refresh_audit returns newest matching entry.
    let latest =
        read_latest_chatgpt_refresh_audit(&temp.path().join("auth.json"), Some("cred-audit"))
            .unwrap();
    assert_eq!(latest.outcome, "reused_after_lock");
    assert!(
        read_latest_chatgpt_refresh_audit(&temp.path().join("auth.json"), Some("other-cred"))
            .is_none()
    );

    // 4. Verify bounded size trimming keeps valid trailing JSONL and mode 0600.
    let bound_temp = TempDir::new().unwrap();
    let bound_storage = AuthStorage::new(bound_temp.path().join("auth.json")).unwrap();
    for idx in 0..25u64 {
        let entry = ChatgptRefreshAuditEntry {
            ts: "2027-01-01T00:00:00Z".to_string(),
            pid: 42,
            exe: Some("/usr/local/bin/alan".to_string()),
            pkg_version: "0.1.15".to_string(),
            credential_id: format!("cred-{idx}"),
            mode: "if_needed".to_string(),
            outcome: "ok".to_string(),
            http_status: Some(200),
            oauth_error: None,
            duration_ms: idx,
        };
        append_refresh_audit_with_limit(&bound_storage, &entry, 1024).unwrap();
    }
    let audit_path = bound_temp.path().join(AUTH_REFRESH_AUDIT_FILE_NAME);
    let len = std::fs::metadata(&audit_path).unwrap().len();
    assert!(len <= 1024, "audit log exceeded bound: {len}");
    let (_, trimmed_entries) = read_audit_entries(&bound_temp);
    assert!(!trimmed_entries.is_empty());
    assert_eq!(trimmed_entries.last().unwrap().credential_id, "cred-24");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&audit_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    // 5. Verify symlink rejection (`O_NOFOLLOW`) neither follows nor replaces a symlink.
    #[cfg(unix)]
    {
        let sym_temp = TempDir::new().unwrap();
        let sym_storage = AuthStorage::new(sym_temp.path().join("auth.json")).unwrap();
        let victim = sym_temp.path().join("victim.txt");
        std::fs::write(&victim, "untouched").unwrap();
        let sym_audit = sym_temp.path().join(AUTH_REFRESH_AUDIT_FILE_NAME);
        std::os::unix::fs::symlink(&victim, &sym_audit).unwrap();

        let entry = ChatgptRefreshAuditEntry {
            ts: "2027-01-01T00:00:00Z".to_string(),
            pid: 99,
            exe: None,
            pkg_version: "0.1.15".to_string(),
            credential_id: "cred-sym".to_string(),
            mode: "force".to_string(),
            outcome: "ok".to_string(),
            http_status: Some(200),
            oauth_error: None,
            duration_ms: 1,
        };
        assert!(append_refresh_audit_with_limit(&sym_storage, &entry, 4096).is_err());
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched");
        assert!(
            std::fs::symlink_metadata(&sym_audit)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(
            read_latest_chatgpt_refresh_audit(&sym_temp.path().join("auth.json"), None).is_none()
        );
    }
}
