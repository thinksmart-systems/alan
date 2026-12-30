//! Bounded transient retry for release manifest fetching.

use super::archive::is_valid_sha256_hex;
use super::semver::{SemVer, parse_semver};
use super::{ReleaseChannel, ReleaseManifest, validate_http_url};
use anyhow::{Context, Result, anyhow, ensure};
use reqwest::StatusCode;
use std::time::Duration;

/// Per-attempt timeout for release manifest HTTP requests.
pub(crate) const MANIFEST_FETCH_TIMEOUT_SECS: u64 = 15;
/// Maximum number of manifest fetch attempts (initial request plus retries).
const MANIFEST_FETCH_MAX_ATTEMPTS: usize = 3;
/// Base delay between manifest fetch retries.
#[cfg(not(test))]
const MANIFEST_FETCH_BACKOFF_MILLIS: u64 = 250;
#[cfg(test)]
const MANIFEST_FETCH_BACKOFF_MILLIS: u64 = 1;

/// Fetch and validate the release manifest, retrying bounded transient failures.
pub(crate) async fn fetch_and_validate_manifest(
    client: &reqwest::Client,
    manifest_url: &str,
    target_triple: &str,
    requested_ver: Option<&SemVer>,
    expected_channel: Option<ReleaseChannel>,
) -> Result<ReleaseManifest> {
    let timeout = Duration::from_secs(MANIFEST_FETCH_TIMEOUT_SECS);
    let base_backoff = Duration::from_millis(MANIFEST_FETCH_BACKOFF_MILLIS);
    let mut attempt = 0usize;

    let body = loop {
        attempt += 1;
        let outcome = fetch_manifest_body_once(client, manifest_url, timeout).await;
        match outcome {
            Ok(bytes) => break bytes,
            Err((true, _)) if attempt < MANIFEST_FETCH_MAX_ATTEMPTS => {
                let delay = base_backoff.saturating_mul(1u32 << (attempt - 1));
                tokio::time::sleep(delay).await;
            }
            Err((_, err)) => {
                return Err(err.context(format!("fetch release manifest from `{manifest_url}`")));
            }
        }
    };

    let manifest: ReleaseManifest = serde_json::from_slice(&body)
        .with_context(|| format!("parse release manifest JSON from `{manifest_url}`"))?;
    validate_manifest(&manifest, target_triple, requested_ver, expected_channel)?;
    Ok(manifest)
}

async fn fetch_manifest_body_once(
    client: &reqwest::Client,
    manifest_url: &str,
    timeout: Duration,
) -> std::result::Result<Vec<u8>, (bool, anyhow::Error)> {
    let response = client
        .get(manifest_url)
        .timeout(timeout)
        .send()
        .await
        .map_err(|err| (is_retryable_transport_error(&err), anyhow::Error::new(err)))?;

    let status = response.status();
    if !status.is_success() {
        return Err((
            is_retryable_status(status),
            anyhow!("release manifest request failed: HTTP {status}"),
        ));
    }

    response
        .bytes()
        .await
        .map(|bytes| bytes.to_vec())
        .map_err(|err| (is_retryable_transport_error(&err), anyhow::Error::new(err)))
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
        if target_triple == "x86_64-apple-darwin" {
            return "This release has no Intel Mac build. Keep your existing installation or select a historical version. On Apple silicon, rerun install.sh for the native build.".to_owned();
        }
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

pub(crate) fn validate_manifest_metadata(
    manifest: &ReleaseManifest,
    requested_ver: Option<&SemVer>,
    expected_channel: Option<ReleaseChannel>,
) -> Result<(SemVer, ReleaseChannel)> {
    ensure!(
        manifest.schema_version == 1,
        "unsupported release manifest schema_version `{}` (expected 1)",
        manifest.schema_version
    );
    ensure!(
        manifest.product == "alan",
        "unexpected release manifest product `{}` (expected `alan`)",
        manifest.product
    );
    let manifest_channel = ReleaseChannel::parse(&manifest.channel)
        .with_context(|| format!("invalid release manifest channel `{}`", manifest.channel))?;
    if let Some(expected) = expected_channel {
        ensure!(
            manifest_channel == expected,
            "release manifest channel `{}` does not match expected channel `{}`",
            manifest_channel.as_str(),
            expected.as_str()
        );
    }

    let manifest_ver = parse_semver(&manifest.version)
        .with_context(|| format!("invalid manifest version `{}`", manifest.version))?;
    ensure!(
        !manifest.tag.trim().is_empty(),
        "release manifest `tag` cannot be empty"
    );

    match manifest_channel {
        ReleaseChannel::Stable => {
            let tag_ver = parse_semver(&manifest.tag)
                .with_context(|| format!("invalid manifest tag `{}`", manifest.tag))?;
            ensure!(
                tag_ver == manifest_ver,
                "release manifest tag `{}` does not match version `{}`",
                manifest.tag,
                manifest.version
            );
        }
        ReleaseChannel::Beta => {
            ensure!(
                !manifest_ver.pre.is_empty(),
                "beta release manifest version `{}` must include a pre-release identifier",
                manifest.version
            );
            if manifest.tag.trim() != "beta" {
                let tag_ver = parse_semver(&manifest.tag)
                    .with_context(|| format!("invalid beta manifest tag `{}`", manifest.tag))?;
                ensure!(
                    tag_ver == manifest_ver,
                    "beta release manifest tag `{}` does not match version `{}`",
                    manifest.tag,
                    manifest.version
                );
            }
        }
    }

    if let Some(req) = requested_ver {
        ensure!(
            &manifest_ver == req,
            "requested version `{req}` does not match release manifest version `{}`",
            manifest.version
        );
    }

    Ok((manifest_ver, manifest_channel))
}

#[cfg(test)]
mod manifest_fetch_tests;
