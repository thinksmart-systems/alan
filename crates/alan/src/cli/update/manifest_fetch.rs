//! Bounded transient retry for release manifest fetching.

use super::archive::is_valid_sha256_hex;
use super::semver::SemVer;
use super::{ReleaseChannel, ReleaseManifest, validate_http_url, validate_manifest_metadata};
use anyhow::{Context, Result, anyhow, ensure};
use reqwest::StatusCode;
use std::future::Future;
use std::time::Duration;

/// Per-attempt timeout for release manifest HTTP requests.
pub(crate) const MANIFEST_FETCH_TIMEOUT_SECS: u64 = 15;
/// Maximum number of manifest fetch attempts (initial request plus retries).
pub(crate) const MANIFEST_FETCH_MAX_ATTEMPTS: usize = 3;
/// Base delay between manifest fetch retries.
pub(crate) const MANIFEST_FETCH_BACKOFF_MILLIS: u64 = 250;

/// Retry policy for release manifest fetching.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ManifestFetchPolicy {
    /// Per-attempt request timeout.
    pub timeout: Duration,
    /// Total attempts, including the initial request.
    pub max_attempts: usize,
    /// Base backoff delay, doubled after each failed attempt.
    pub backoff: Duration,
}

impl Default for ManifestFetchPolicy {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(MANIFEST_FETCH_TIMEOUT_SECS),
            max_attempts: MANIFEST_FETCH_MAX_ATTEMPTS,
            backoff: Duration::from_millis(MANIFEST_FETCH_BACKOFF_MILLIS),
        }
    }
}

pub(crate) struct ManifestFetchAttemptError {
    pub retryable: bool,
    pub error: anyhow::Error,
}

/// Fetch and validate the release manifest using the default retry policy.
pub(crate) async fn fetch_and_validate_manifest(
    client: &reqwest::Client,
    manifest_url: &str,
    target_triple: &str,
    requested_ver: Option<&SemVer>,
    expected_channel: Option<ReleaseChannel>,
) -> Result<ReleaseManifest> {
    fetch_and_validate_manifest_with(
        client,
        manifest_url,
        target_triple,
        requested_ver,
        expected_channel,
        &ManifestFetchPolicy::default(),
        tokio::time::sleep,
    )
    .await
}

/// Fetch and validate the release manifest with an injectable retry policy and sleep function.
pub(crate) async fn fetch_and_validate_manifest_with<S, SFut>(
    client: &reqwest::Client,
    manifest_url: &str,
    target_triple: &str,
    requested_ver: Option<&SemVer>,
    expected_channel: Option<ReleaseChannel>,
    policy: &ManifestFetchPolicy,
    sleep: S,
) -> Result<ReleaseManifest>
where
    S: FnMut(Duration) -> SFut,
    SFut: Future<Output = ()>,
{
    fetch_and_validate_manifest_with_attempt(
        manifest_url,
        target_triple,
        requested_ver,
        expected_channel,
        policy,
        || fetch_manifest_body_once(client, manifest_url, policy.timeout),
        sleep,
    )
    .await
}

/// Fetch and validate the release manifest with an injectable attempt function.
pub(crate) async fn fetch_and_validate_manifest_with_attempt<F, Fut, S, SFut>(
    manifest_url: &str,
    target_triple: &str,
    requested_ver: Option<&SemVer>,
    expected_channel: Option<ReleaseChannel>,
    policy: &ManifestFetchPolicy,
    attempt: F,
    sleep: S,
) -> Result<ReleaseManifest>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<Vec<u8>, ManifestFetchAttemptError>>,
    S: FnMut(Duration) -> SFut,
    SFut: Future<Output = ()>,
{
    let body = retry_manifest_fetch(manifest_url, policy, attempt, sleep).await?;
    let manifest: ReleaseManifest = serde_json::from_slice(&body)
        .with_context(|| format!("parse release manifest JSON from `{manifest_url}`"))?;
    validate_manifest(&manifest, target_triple, requested_ver, expected_channel)?;
    Ok(manifest)
}

/// Run a manifest fetch attempt up to `policy.max_attempts` times, retrying transient failures.
pub(crate) async fn retry_manifest_fetch<T, F, Fut, S, SFut>(
    manifest_url: &str,
    policy: &ManifestFetchPolicy,
    mut attempt: F,
    mut sleep: S,
) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, ManifestFetchAttemptError>>,
    S: FnMut(Duration) -> SFut,
    SFut: Future<Output = ()>,
{
    let max_attempts = policy.max_attempts.max(1);
    let mut attempt_index = 0usize;
    loop {
        attempt_index += 1;
        match attempt().await {
            Ok(value) => return Ok(value),
            Err(err) if err.retryable && attempt_index < max_attempts => {
                let delay = policy
                    .backoff
                    .saturating_mul(1u32 << (attempt_index - 1).min(8));
                sleep(delay).await;
            }
            Err(err) => {
                return Err(err
                    .error
                    .context(format!("fetch release manifest from `{manifest_url}`")));
            }
        }
    }
}

async fn fetch_manifest_body_once(
    client: &reqwest::Client,
    manifest_url: &str,
    timeout: Duration,
) -> Result<Vec<u8>, ManifestFetchAttemptError> {
    let response = client
        .get(manifest_url)
        .timeout(timeout)
        .send()
        .await
        .map_err(transport_attempt_error)?;

    let status = response.status();
    if !status.is_success() {
        return Err(ManifestFetchAttemptError {
            retryable: is_retryable_status(status),
            error: anyhow!("release manifest request failed: HTTP {status}"),
        });
    }

    response
        .bytes()
        .await
        .map(|bytes| bytes.to_vec())
        .map_err(transport_attempt_error)
}

fn transport_attempt_error(err: reqwest::Error) -> ManifestFetchAttemptError {
    ManifestFetchAttemptError {
        retryable: is_retryable_transport_error(&err),
        error: anyhow::Error::new(err),
    }
}

fn is_retryable_transport_error(err: &reqwest::Error) -> bool {
    err.is_timeout() || err.is_connect() || err.is_request() || err.is_body()
}

fn is_retryable_status(status: StatusCode) -> bool {
    status == StatusCode::REQUEST_TIMEOUT
        || status == StatusCode::TOO_MANY_REQUESTS
        || status.is_server_error()
}

fn validate_manifest(
    manifest: &ReleaseManifest,
    target_triple: &str,
    requested_ver: Option<&SemVer>,
    expected_channel: Option<ReleaseChannel>,
) -> Result<()> {
    validate_manifest_metadata(manifest, requested_ver, expected_channel)?;

    let artifact = manifest.targets.get(target_triple).with_context(|| {
        let available = manifest
            .targets
            .keys()
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "release manifest has no target `{target_triple}` (available: {})",
            if available.is_empty() {
                "<none>"
            } else {
                &available
            }
        )
    })?;

    validate_http_url("target download URL", &artifact.url)?;
    ensure!(
        is_valid_sha256_hex(&artifact.sha256),
        "release manifest target `{target_triple}` has invalid sha256 digest `{}`",
        artifact.sha256
    );
    if let Some(app_artifact) = manifest.apps.get(target_triple).or(artifact.app.as_deref()) {
        validate_http_url("target app bundle download URL", &app_artifact.url)?;
        ensure!(
            is_valid_sha256_hex(&app_artifact.sha256),
            "release manifest target `{target_triple}` app has invalid sha256 digest `{}`",
            app_artifact.sha256
        );
    }

    Ok(())
}

#[cfg(test)]
mod manifest_fetch_tests;
