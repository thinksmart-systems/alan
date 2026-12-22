use super::*;
use crate::cli::update::ReleaseChannel;
use std::cell::RefCell;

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

fn test_policy() -> ManifestFetchPolicy {
    ManifestFetchPolicy {
        timeout: Duration::from_secs(5),
        max_attempts: MANIFEST_FETCH_MAX_ATTEMPTS,
        backoff: Duration::from_millis(10),
    }
}

fn retryable_status_error(status: u16) -> ManifestFetchAttemptError {
    ManifestFetchAttemptError {
        retryable: true,
        error: anyhow!("release manifest request failed: HTTP {status}"),
    }
}

fn non_retryable_status_error(status: u16) -> ManifestFetchAttemptError {
    ManifestFetchAttemptError {
        retryable: false,
        error: anyhow!("release manifest request failed: HTTP {status}"),
    }
}

#[tokio::test]
async fn transient_503_then_valid_manifest_succeeds_within_retry_budget() {
    let manifest_url = "https://manifest.test/latest.json";
    let attempts = RefCell::new(0usize);
    let sleeps = RefCell::new(Vec::new());
    let manifest = fetch_and_validate_manifest_with_attempt(
        manifest_url,
        TEST_TARGET,
        None,
        Some(ReleaseChannel::Stable),
        &test_policy(),
        || {
            let mut count = attempts.borrow_mut();
            *count += 1;
            let result = if *count == 1 {
                Err(retryable_status_error(503))
            } else {
                Ok(valid_manifest_json().into_bytes())
            };
            async move { result }
        },
        |delay| {
            sleeps.borrow_mut().push(delay);
            async {}
        },
    )
    .await
    .expect("manifest fetch should recover after transient 503");

    assert_eq!(manifest.version, "0.2.0");
    assert_eq!(*attempts.borrow(), 2);
    assert_eq!(*sleeps.borrow(), vec![Duration::from_millis(10)]);
}

#[tokio::test]
async fn non_retryable_404_fails_on_first_attempt_without_retry() {
    let manifest_url = "https://manifest.test/latest.json";
    let attempts = RefCell::new(0usize);
    let sleeps = RefCell::new(Vec::new());
    let err = fetch_and_validate_manifest_with_attempt(
        manifest_url,
        TEST_TARGET,
        None,
        Some(ReleaseChannel::Stable),
        &test_policy(),
        || {
            *attempts.borrow_mut() += 1;
            let result = Err::<Vec<u8>, _>(non_retryable_status_error(404));
            async move { result }
        },
        |delay| {
            sleeps.borrow_mut().push(delay);
            async {}
        },
    )
    .await
    .expect_err("404 must not be retried");

    let message = format!("{err:#}");
    assert!(
        message.contains(manifest_url),
        "error should mention manifest URL: {message}"
    );
    assert!(
        message.contains("404"),
        "error should mention HTTP status: {message}"
    );
    assert_eq!(*attempts.borrow(), 1);
    assert!(sleeps.borrow().is_empty());
}

#[tokio::test]
async fn persistent_503_exhausts_retry_budget_and_reports_manifest_url() {
    let manifest_url = "https://manifest.test/latest.json";
    let attempts = RefCell::new(0usize);
    let sleeps = RefCell::new(Vec::new());
    let err = fetch_and_validate_manifest_with_attempt(
        manifest_url,
        TEST_TARGET,
        None,
        Some(ReleaseChannel::Stable),
        &test_policy(),
        || {
            *attempts.borrow_mut() += 1;
            let result = Err::<Vec<u8>, _>(retryable_status_error(503));
            async move { result }
        },
        |delay| {
            sleeps.borrow_mut().push(delay);
            async {}
        },
    )
    .await
    .expect_err("persistent 503 must exhaust retries");

    let message = format!("{err:#}");
    assert!(
        message.contains(manifest_url),
        "error should mention manifest URL: {message}"
    );
    assert!(
        message.contains("503"),
        "error should mention HTTP status: {message}"
    );
    assert_eq!(*attempts.borrow(), 3);
    assert_eq!(
        *sleeps.borrow(),
        vec![Duration::from_millis(10), Duration::from_millis(20)]
    );
}

#[tokio::test]
async fn invalid_manifest_json_is_not_retried() {
    let manifest_url = "https://manifest.test/latest.json";
    let attempts = RefCell::new(0usize);
    let sleeps = RefCell::new(Vec::new());
    let err = fetch_and_validate_manifest_with_attempt(
        manifest_url,
        TEST_TARGET,
        None,
        Some(ReleaseChannel::Stable),
        &test_policy(),
        || {
            *attempts.borrow_mut() += 1;
            let result = Ok::<Vec<u8>, ManifestFetchAttemptError>(b"not-json".to_vec());
            async move { result }
        },
        |delay| {
            sleeps.borrow_mut().push(delay);
            async {}
        },
    )
    .await
    .expect_err("invalid JSON must not be retried");

    let message = format!("{err:#}");
    assert!(
        message.contains(manifest_url),
        "error should mention manifest URL: {message}"
    );
    assert_eq!(*attempts.borrow(), 1);
    assert!(sleeps.borrow().is_empty());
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
