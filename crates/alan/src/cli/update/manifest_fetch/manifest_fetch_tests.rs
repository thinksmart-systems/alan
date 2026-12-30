use super::*;
use crate::cli::update::ReleaseChannel;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const TEST_TARGET: &str = "aarch64-apple-darwin";

fn valid_manifest_json() -> String {
    let sha = "a".repeat(64);
    format!(
        r#"{{
            "schema_version": 1,
            "product": "alan",
            "channel": "stable",
            "version": "0.2.0",
            "tag": "v0.2.0",
            "targets": {{
                "{TEST_TARGET}": {{
                    "asset": "alan-0.2.0-{TEST_TARGET}.tar.gz",
                    "url": "https://example.com/alan-0.2.0-{TEST_TARGET}.tar.gz",
                    "sha256": "{sha}",
                    "size": 123
                }}
            }}
        }}"#
    )
}

#[test]
fn intel_requires_an_exact_historical_artifact() {
    let intel = "x86_64-apple-darwin";
    let current: ReleaseManifest = serde_json::from_str(&valid_manifest_json()).unwrap();
    let err = validate_manifest(&current, intel, None, None).unwrap_err();
    assert!(err.to_string().contains("no Intel Mac build"));
    let historical: ReleaseManifest =
        serde_json::from_str(&valid_manifest_json().replace(TEST_TARGET, intel)).unwrap();
    validate_manifest(&historical, intel, None, None).unwrap();
    assert!(validate_manifest(&historical, TEST_TARGET, None, None).is_err());
}

async fn spawn_sequence_server(
    responses: Vec<(u16, String)>,
) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind loopback test server");
    let addr = listener.local_addr().expect("local addr");
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_clone = Arc::clone(&attempts);
    let handle = tokio::spawn(async move {
        for (status, body) in responses {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            attempts_clone.fetch_add(1, Ordering::SeqCst);
            let mut req_buf = [0u8; 1024];
            let _ = stream.read(&mut req_buf).await;
            let reply = format!(
                "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });
    (format!("http://{addr}/latest.json"), attempts, handle)
}

fn test_client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("build loopback reqwest client")
}

#[tokio::test]
async fn transient_503_then_valid_manifest_succeeds_within_retry_budget() {
    let (url, attempts, handle) = spawn_sequence_server(vec![
        (503, "busy".to_string()),
        (200, valid_manifest_json()),
    ])
    .await;

    let manifest = fetch_and_validate_manifest(
        &test_client(),
        &url,
        TEST_TARGET,
        None,
        Some(ReleaseChannel::Stable),
    )
    .await
    .expect("manifest fetch should recover after transient 503");

    handle.abort();
    assert_eq!(manifest.version, "0.2.0");
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn non_retryable_404_fails_on_first_attempt_without_retry() {
    let (url, attempts, handle) = spawn_sequence_server(vec![
        (404, "not found".to_string()),
        (200, valid_manifest_json()),
    ])
    .await;

    let err = fetch_and_validate_manifest(
        &test_client(),
        &url,
        TEST_TARGET,
        None,
        Some(ReleaseChannel::Stable),
    )
    .await
    .expect_err("404 must not be retried");

    handle.abort();
    let message = format!("{err:#}");
    assert!(
        message.contains(&url),
        "error should mention manifest URL: {message}"
    );
    assert!(
        message.contains("404"),
        "error should mention HTTP status: {message}"
    );
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn persistent_503_exhausts_retry_budget_and_reports_manifest_url() {
    let (url, attempts, handle) = spawn_sequence_server(vec![
        (503, "busy".to_string()),
        (503, "busy".to_string()),
        (503, "busy".to_string()),
    ])
    .await;

    let err = fetch_and_validate_manifest(
        &test_client(),
        &url,
        TEST_TARGET,
        None,
        Some(ReleaseChannel::Stable),
    )
    .await
    .expect_err("persistent 503 must exhaust retries");

    handle.abort();
    let message = format!("{err:#}");
    assert!(
        message.contains(&url),
        "error should mention manifest URL: {message}"
    );
    assert!(
        message.contains("503"),
        "error should mention HTTP status: {message}"
    );
    assert_eq!(attempts.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn invalid_manifest_json_is_not_retried() {
    let (url, attempts, handle) = spawn_sequence_server(vec![
        (200, "not-json".to_string()),
        (200, valid_manifest_json()),
    ])
    .await;

    let err = fetch_and_validate_manifest(
        &test_client(),
        &url,
        TEST_TARGET,
        None,
        Some(ReleaseChannel::Stable),
    )
    .await
    .expect_err("invalid JSON must not be retried");

    handle.abort();
    let message = format!("{err:#}");
    assert!(
        message.contains(&url),
        "error should mention manifest URL: {message}"
    );
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
}

#[test]
fn retryable_status_classification_matches_transient_http_codes() {
    for status in [408, 429, 500, 502, 503, 504] {
        let status = StatusCode::from_u16(status).expect("valid status code");
        assert!(is_retryable_status(status), "{status} should be retryable");
    }
    for status in [400, 401, 403, 404, 409, 422] {
        let status = StatusCode::from_u16(status).expect("valid status code");
        assert!(
            !is_retryable_status(status),
            "{status} should not be retryable"
        );
    }
}
