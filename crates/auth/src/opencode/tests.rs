use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use tempfile::TempDir;

use super::*;
use crate::test_http::{listener, read_request, send_json};

fn setup(base: &str) -> (TempDir, OpenCodeAuthConfig) {
    let temp = TempDir::new().unwrap();
    let config =
        OpenCodeAuthConfig::with_storage_path(temp.path().join("auth.json")).with_console_url(base);
    (temp, config)
}

#[tokio::test]
async fn device_login_obeys_slow_down_and_persists_organization_scoped_grant() {
    let (base, listener) = listener().await;
    let console = format!("{base}/console");
    let (_temp, config) = setup(&console);
    let manager = OpenCodeAuthManager::with_credential_id(config, "device").unwrap();
    let verification = format!("{console}/device?user_code=TEST-CODE");
    let expected = verification.clone();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let (headers, body) = read_request(&mut stream).await;
        assert!(headers.starts_with("POST /console/auth/device/code HTTP/1.1\r\n"));
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"client_id":"opencode-cli","supports_org_scope":true})
        );
        send_json(
            &mut stream,
            "200 OK",
            json!({
                "device_code":"device-secret", "user_code":"TEST-CODE",
                "verification_uri_complete":verification,
                "verification_uri":"https://unexpected.test/device",
                "expires_in":30, "interval":1
            }),
        )
        .await;
        drop(stream);

        let mut previous = Instant::now();
        for (status, response, delay) in [
            (
                "400 Bad Request",
                json!({"error":"authorization_pending"}),
                1,
            ),
            ("400 Bad Request", json!({"error":"slow_down"}), 1),
            (
                "200 OK",
                json!({
                    "access_token":"device-access", "refresh_token":"device-refresh",
                    "expires_in":3600, "org_id":"org-1", "email":"user@example.test"
                }),
                6,
            ),
        ] {
            let (mut stream, _) = listener.accept().await.unwrap();
            let received = Instant::now();
            assert!(received - previous >= Duration::from_secs(delay));
            let (headers, body) = read_request(&mut stream).await;
            assert!(headers.starts_with("POST /console/auth/device/token HTTP/1.1\r\n"));
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap(),
                json!({
                    "grant_type":DEVICE_GRANT, "device_code":"device-secret", "client_id":"opencode-cli"
                })
            );
            previous = received;
            send_json(&mut stream, status, response).await;
        }
    });

    let pending = manager.start_device_login().await.unwrap();
    assert_eq!(pending.user_code, "TEST-CODE");
    assert_eq!(pending.verification_url, expected);
    assert_eq!(pending.interval, Duration::from_secs(1));
    let auth = manager.poll_device_login(&pending).await.unwrap();
    assert_eq!(
        auth.last_refresh_at.unwrap() + TimeDelta::hours(1),
        auth.expires_at.unwrap()
    );
    assert_eq!(auth.org_id.as_deref(), Some("org-1"));
    assert_eq!(auth.email.as_deref(), Some("user@example.test"));
    assert_eq!(manager.storage.opencode_auth("device").unwrap(), Some(auth));
    assert_eq!(manager.access_token().await.unwrap(), "device-access");
    assert!(manager.logout().await.unwrap());
    assert!(!manager.logout().await.unwrap());
    assert!(matches!(
        manager
            .access_token()
            .await
            .unwrap_err()
            .downcast_ref::<OpenCodeAuthError>(),
        Some(OpenCodeAuthError::NotLoggedIn)
    ));
    server.await.unwrap();
}

#[tokio::test]
async fn terminal_device_errors_do_not_persist_credentials() {
    let (base, listener) = listener().await;
    let (_temp, config) = setup(&base);
    let manager = OpenCodeAuthManager::with_credential_id(config, "device").unwrap();
    let server = tokio::spawn(async move {
        for code in ["access_denied", "expired_token"] {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (request, _) = read_request(&mut stream).await;
            assert!(request.starts_with("POST /auth/device/token HTTP/1.1\r\n"));
            send_json(&mut stream, "400 Bad Request", json!({"error":code})).await;
        }
    });
    let pending = PendingOpenCodeDeviceLogin {
        device_code: "device-code".into(),
        user_code: "user-code".into(),
        verification_url: format!("{base}/device"),
        expires_at: Utc::now() + TimeDelta::seconds(10),
        interval: Duration::from_millis(1),
    };
    let denied = manager.poll_device_login(&pending).await.unwrap_err();
    assert!(matches!(
        denied.downcast_ref::<OpenCodeAuthError>(),
        Some(OpenCodeAuthError::AccessDenied)
    ));
    let expired = manager.poll_device_login(&pending).await.unwrap_err();
    assert!(matches!(
        expired.downcast_ref::<OpenCodeAuthError>(),
        Some(OpenCodeAuthError::ExpiredToken)
    ));
    assert_eq!(manager.storage.opencode_auth("device").unwrap(), None);
    server.await.unwrap();
}

#[tokio::test]
async fn polling_deadline_caps_sleep_and_leaves_store_empty() {
    let base = "http://127.0.0.1:9";
    let (_temp, config) = setup(base);
    let manager = OpenCodeAuthManager::with_credential_id(config, "device").unwrap();
    let pending = PendingOpenCodeDeviceLogin {
        device_code: "unused".into(),
        user_code: "unused".into(),
        verification_url: format!("{base}/device"),
        expires_at: Utc::now() + TimeDelta::milliseconds(30),
        interval: Duration::from_secs(10),
    };
    let error = manager.poll_device_login(&pending).await.unwrap_err();
    assert!(matches!(
        error.downcast_ref::<OpenCodeAuthError>(),
        Some(OpenCodeAuthError::TimedOut)
    ));
    assert_eq!(manager.storage.opencode_auth("device").unwrap(), None);
}

#[test]
fn verification_url_canonicalizes_legacy_console_and_checks_full_origin() {
    let console = parse_console_url("https://opencode.ai/console").unwrap();
    for path in ["device", "console/device"] {
        let legacy = format!("https://console.opencode.ai/{path}?user_code=AB%2BC");
        assert_eq!(
            parse_verification_url(&legacy, &console).unwrap(),
            "https://opencode.ai/console/device?user_code=AB%2BC"
        );
    }
    assert_eq!(
        parse_verification_url(
            "/console/device?user_code=ABCD-EFGH&client_id=opencode-cli",
            &console
        )
        .unwrap(),
        "https://opencode.ai/console/device?user_code=ABCD-EFGH&client_id=opencode-cli"
    );
    assert_eq!(
        parse_verification_url("/console/device", &console).unwrap(),
        "https://opencode.ai/console/device"
    );
    for invalid in [
        "",
        "   ",
        "//evil.example/console/device",
        "https://opencode.ai.attacker.test/console/device",
        "http://opencode.ai/console/device",
        "https://opencode.ai:444/console/device",
        "https://someone@opencode.ai/console/device",
        "file:///console/device",
        "javascript:alert(1)",
    ] {
        assert!(
            parse_verification_url(invalid, &console).is_err(),
            "{invalid}"
        );
    }
}

#[tokio::test]
async fn single_use_refresh_rotates_once_across_managers_and_is_persisted() {
    let (base, listener) = listener().await;
    let (_temp, config) = setup(&format!("{base}/console"));
    let left = OpenCodeAuthManager::with_credential_id(config.clone(), "refresh").unwrap();
    let right = OpenCodeAuthManager::with_credential_id(config, "refresh").unwrap();
    let original = StoredOpencodeAuth {
        access_token: "old-access".into(),
        refresh_token: "single-use".into(),
        expires_at: Some(Utc::now()),
        console_url: format!("{base}/console"),
        client_id: "configured-cli".into(),
        org_id: Some("existing-org".into()),
        email: Some("user@example.test".into()),
        last_refresh_at: None,
    };
    left.storage
        .upsert_opencode_auth("refresh", original)
        .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let received = Arc::new(tokio::sync::Notify::new());
    let first_request = Arc::clone(&received);
    let release_response = Arc::new(tokio::sync::Notify::new());
    let send_response = Arc::clone(&release_response);
    let server = tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (headers, body) = read_request(&mut stream).await;
            assert!(headers.starts_with("POST /console/auth/device/token HTTP/1.1\r\n"));
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap(),
                json!({
                    "grant_type":"refresh_token", "refresh_token":"single-use", "client_id":"configured-cli"
                })
            );
            if counted.fetch_add(1, Ordering::SeqCst) == 0 {
                first_request.notify_one();
                send_response.notified().await;
                send_json(&mut stream, "200 OK", json!({
                    "access_token":"rotated-access", "refresh_token":"rotated-refresh", "expires_in":3600
                })).await;
            } else {
                send_json(
                    &mut stream,
                    "400 Bad Request",
                    json!({"error":"invalid_grant"}),
                )
                .await;
            }
        }
    });
    let manager = left.clone();
    let cancelled_caller = tokio::spawn(async move { manager.access_token().await });
    tokio::time::timeout(Duration::from_secs(2), received.notified())
        .await
        .unwrap();
    cancelled_caller.abort();
    assert!(cancelled_caller.await.unwrap_err().is_cancelled());
    release_response.notify_one();

    let (first, second) = tokio::join!(left.auth_header_parts(), right.auth_header_parts());
    let expected = (
        "rotated-access".to_string(),
        Some("existing-org".to_string()),
    );
    assert_eq!(first.unwrap(), expected);
    assert_eq!(second.unwrap(), expected);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let saved = left.storage.opencode_auth("refresh").unwrap().unwrap();
    assert_eq!(saved.access_token, expected.0);
    assert_eq!(saved.refresh_token, "rotated-refresh");
    assert_eq!(saved.email.as_deref(), Some("user@example.test"));
    assert_eq!(
        saved.last_refresh_at.unwrap() + TimeDelta::hours(1),
        saved.expires_at.unwrap()
    );
    server.abort();
}
