//! OpenCode Console device authorization and managed token rotation.

use std::time::Duration;
use std::{fmt, path::PathBuf};

use anyhow::{Context, Result, ensure};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use thiserror::Error;
use tokio::time::Instant;
use url::Url;

use crate::{AuthStorage, StoredOpencodeAuth, google::default_managed_auth_storage_path};

#[cfg(test)]
mod tests;

const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
const DEVICE_CODE_PATH: &str = "auth/device/code";
const TOKEN_PATH: &str = "auth/device/token";
const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(5);

/// Host storage and OpenCode Console settings for managed OAuth.
#[derive(Debug, Clone)]
pub struct OpenCodeAuthConfig {
    pub storage_path: Option<PathBuf>,
    pub console_url: String,
    pub client_id: String,
}

impl Default for OpenCodeAuthConfig {
    fn default() -> Self {
        Self {
            storage_path: None,
            console_url: "https://opencode.ai/console".into(),
            client_id: "opencode-cli".into(),
        }
    }
}

impl OpenCodeAuthConfig {
    /// Select an explicit Host Store file, or use the platform's Host Store.
    pub fn with_storage_path(storage_path: impl Into<Option<PathBuf>>) -> Self {
        Self {
            storage_path: storage_path.into(),
            ..Self::default()
        }
    }

    /// Override the Console endpoint.
    pub fn with_console_url(mut self, console_url: impl Into<String>) -> Self {
        self.console_url = console_url.into();
        self
    }

    /// Override the OAuth client identifier.
    pub fn with_client_id(mut self, client_id: impl Into<String>) -> Self {
        self.client_id = client_id.into();
        self
    }
}

/// Device login codes, browser destination and polling deadline.
#[derive(Clone)]
pub struct PendingOpenCodeDeviceLogin {
    pub device_code: String,
    pub user_code: String,
    pub verification_url: String,
    pub expires_at: DateTime<Utc>,
    pub interval: Duration,
}

impl fmt::Debug for PendingOpenCodeDeviceLogin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingOpenCodeDeviceLogin")
            .field("expires_at", &self.expires_at)
            .field("interval", &self.interval)
            .finish_non_exhaustive()
    }
}

/// Terminal states returned by OpenCode OAuth.
#[derive(Debug, Error)]
pub enum OpenCodeAuthError {
    #[error("OpenCode Console login required")]
    NotLoggedIn,
    #[error("OpenCode Console device login was denied")]
    AccessDenied,
    #[error("OpenCode Console device code expired")]
    ExpiredToken,
    #[error("Timed out waiting for OpenCode Console device login")]
    TimedOut,
}

/// One credential-scoped OpenCode Console OAuth manager.
#[derive(Debug, Clone)]
pub struct OpenCodeAuthManager {
    storage: AuthStorage,
    credential_id: String,
    console_url: Url,
    client_id: String,
    client: reqwest::Client,
}

impl OpenCodeAuthManager {
    /// Open the Host Store and select the grant indexed by `credential_id`.
    pub fn with_credential_id(
        config: OpenCodeAuthConfig,
        credential_id: impl Into<String>,
    ) -> Result<Self> {
        let credential_id = credential_id.into();
        ensure!(
            !credential_id.trim().is_empty() && !credential_id.contains('\0'),
            "OpenCode credential ID is invalid"
        );
        ensure!(
            !config.client_id.trim().is_empty(),
            "OpenCode OAuth client ID is empty"
        );
        let path = config
            .storage_path
            .or_else(default_managed_auth_storage_path)
            .context("OpenCode managed auth requires a Host Store path")?;
        Ok(Self {
            storage: AuthStorage::new(path)?,
            credential_id,
            console_url: parse_console_url(&config.console_url)?,
            client_id: config.client_id,
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(15))
                .build()?,
        })
    }

    /// Request a device code and validate the browser destination.
    pub async fn start_device_login(&self) -> Result<PendingOpenCodeDeviceLogin> {
        let code: DeviceCode = self
            .post(
                &self.console_url,
                DEVICE_CODE_PATH,
                json!({"client_id": self.client_id, "supports_org_scope": true}),
            )
            .await?
            .decode()?;
        ensure!(
            !code.device_code.trim().is_empty() && !code.user_code.trim().is_empty(),
            "OpenCode Console returned empty device codes"
        );
        let verification_url = code
            .verification_uri_complete
            .or(code.verification_uri)
            .context("OpenCode Console did not return a verification URL")?;
        let verification_url = parse_verification_url(&verification_url, &self.console_url)?;
        let expires_at = expiry(Utc::now(), code.expires_in)?;
        let interval = code
            .interval
            .map(|seconds| Duration::from_secs(seconds.max(1)))
            .unwrap_or(DEFAULT_POLL_INTERVAL);
        Ok(PendingOpenCodeDeviceLogin {
            device_code: code.device_code,
            user_code: code.user_code,
            verification_url,
            expires_at,
            interval,
        })
    }

    /// Poll until the user approves, the provider rejects the code, or the deadline expires.
    pub async fn poll_device_login(
        &self,
        pending: &PendingOpenCodeDeviceLogin,
    ) -> Result<StoredOpencodeAuth> {
        let remaining = (pending.expires_at - Utc::now())
            .to_std()
            .map_err(|_| OpenCodeAuthError::TimedOut)?;
        let deadline = Instant::now() + remaining;
        let tokens = tokio::time::timeout_at(deadline, self.poll_tokens(pending))
            .await
            .map_err(|_| OpenCodeAuthError::TimedOut)??;
        let auth = tokens.into_auth(self.client_id.clone(), self.console_url.to_string(), None)?;
        let _guard = self
            .storage
            .lock_refresh("opencode", &self.credential_id)
            .await?;
        self.storage
            .upsert_opencode_auth(&self.credential_id, auth.clone())?;
        Ok(auth)
    }

    async fn poll_tokens(&self, pending: &PendingOpenCodeDeviceLogin) -> Result<TokenGrant> {
        let mut interval = pending.interval;
        loop {
            tokio::time::sleep(interval).await;
            let response = self
                .post(
                    &self.console_url,
                    TOKEN_PATH,
                    json!({
                        "grant_type": DEVICE_GRANT,
                        "device_code": pending.device_code,
                        "client_id": self.client_id,
                    }),
                )
                .await?;
            match response.error() {
                Some("authorization_pending") => {}
                Some("slow_down") => interval = interval.saturating_add(DEFAULT_POLL_INTERVAL),
                _ => return response.decode(),
            }
        }
    }

    /// Resolve the current bearer token, refreshing the stored grant if needed.
    pub async fn access_token(&self) -> Result<String> {
        self.auth_header_parts().await.map(|(token, _)| token)
    }

    /// Resolve the bearer token and optional organization header from the same grant.
    pub async fn auth_header_parts(&self) -> Result<(String, Option<String>)> {
        let auth = self.stored_auth()?;
        if !auth.should_refresh(Utc::now()) {
            return Ok((auth.access_token, auth.org_id));
        }

        let guard = self
            .storage
            .lock_refresh("opencode", &self.credential_id)
            .await?;
        let current = self.stored_auth()?;
        if !current.should_refresh(Utc::now()) {
            return Ok((current.access_token, current.org_id));
        }

        // A cancelled LLM request must not discard a single-use refresh result.
        let manager = self.clone();
        tokio::spawn(async move {
            let _guard = guard;
            manager.refresh(current).await
        })
        .await
        .context("OpenCode refresh task failed")?
    }

    async fn refresh(&self, current: StoredOpencodeAuth) -> Result<(String, Option<String>)> {
        let console = parse_console_url(&current.console_url)?;
        let tokens: TokenGrant = self
            .post(
                &console,
                TOKEN_PATH,
                json!({
                    "grant_type": "refresh_token",
                    "refresh_token": current.refresh_token,
                    "client_id": current.client_id,
                }),
            )
            .await?
            .decode()?;
        let refreshed =
            tokens.into_auth(current.client_id.clone(), console.into(), Some(&current))?;
        let updated = self
            .storage
            .update_opencode_auth(&self.credential_id, |auth| {
                if *auth != current {
                    return false;
                }
                *auth = refreshed.clone();
                true
            })?;
        ensure!(updated, "OpenCode credential changed during refresh");
        Ok((refreshed.access_token, refreshed.org_id))
    }

    /// Remove this credential from the Host Store.
    pub async fn logout(&self) -> Result<bool> {
        let _guard = self
            .storage
            .lock_refresh("opencode", &self.credential_id)
            .await?;
        Ok(self.storage.remove_opencode_auth(&self.credential_id)?)
    }

    fn stored_auth(&self) -> Result<StoredOpencodeAuth> {
        self.storage
            .opencode_auth(&self.credential_id)?
            .ok_or_else(|| OpenCodeAuthError::NotLoggedIn.into())
    }

    async fn post(&self, console: &Url, path: &str, body: Value) -> Result<ConsoleResponse> {
        let response = self
            .client
            .post(format!("{}/{path}", console.as_str().trim_end_matches('/')))
            .json(&body)
            .send()
            .await
            .context("OpenCode Console request failed")?;
        let status = response.status();
        let body = response
            .json()
            .await
            .map_err(|_| anyhow::anyhow!("Invalid OpenCode Console response ({status})"))?;
        Ok(ConsoleResponse { status, body })
    }
}

fn parse_console_url(url: &str) -> Result<Url> {
    let url = parse_http_url(url)?;
    ensure!(
        url.query().is_none() && url.fragment().is_none(),
        "Invalid OpenCode Console base URL"
    );
    Ok(url)
}

fn parse_verification_url(raw: &str, console: &Url) -> Result<String> {
    let trimmed = raw.trim();
    ensure!(!trimmed.is_empty(), "Invalid OpenCode Console URL");
    let parsed = match Url::parse(trimmed) {
        Ok(url) => url,
        Err(url::ParseError::RelativeUrlWithoutBase) => console
            .join(trimmed)
            .context("Invalid OpenCode Console URL")?,
        Err(error) => return Err(error).context("Invalid OpenCode Console URL"),
    };
    let url = normalize_http_url(parsed)?;
    ensure!(
        url.origin() == console.origin(),
        "OpenCode verification URL is outside the Console origin"
    );
    Ok(url.into())
}

fn parse_http_url(raw: &str) -> Result<Url> {
    let url = Url::parse(raw).context("Invalid OpenCode Console URL")?;
    normalize_http_url(url)
}

fn normalize_http_url(mut url: Url) -> Result<Url> {
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none(),
        "Invalid OpenCode Console URL"
    );
    if url.host_str() == Some("console.opencode.ai") {
        let path = url.path();
        if path != "/console" && !path.starts_with("/console/") {
            let path = format!("/console{path}");
            url.set_path(&path);
        }
        url.set_host(Some("opencode.ai"))
            .context("Invalid OpenCode Console host")?;
    }
    Ok(url)
}

fn expiry(now: DateTime<Utc>, seconds: u64) -> Result<DateTime<Utc>> {
    i64::try_from(seconds)
        .ok()
        .and_then(TimeDelta::try_seconds)
        .and_then(|duration| now.checked_add_signed(duration))
        .context("OpenCode Console returned an invalid expiry")
}

struct ConsoleResponse {
    status: reqwest::StatusCode,
    body: Value,
}

impl ConsoleResponse {
    fn error(&self) -> Option<&str> {
        self.body.get("error").and_then(Value::as_str)
    }

    fn decode<T: DeserializeOwned>(self) -> Result<T> {
        match self.error() {
            Some("access_denied") => return Err(OpenCodeAuthError::AccessDenied.into()),
            Some("expired_token") => return Err(OpenCodeAuthError::ExpiredToken.into()),
            Some(_) => anyhow::bail!(
                "OpenCode Console rejected the OAuth grant ({})",
                self.status
            ),
            None => {}
        }
        ensure!(
            self.status.is_success(),
            "OpenCode Console request returned {}",
            self.status
        );
        serde_json::from_value(self.body)
            .map_err(|_| anyhow::anyhow!("Invalid OpenCode Console response fields"))
    }
}

#[derive(Deserialize)]
struct DeviceCode {
    device_code: String,
    user_code: String,
    verification_uri_complete: Option<String>,
    verification_uri: Option<String>,
    expires_in: u64,
    interval: Option<u64>,
}

#[derive(Deserialize)]
struct TokenGrant {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: Option<u64>,
    org_id: Option<String>,
    email: Option<String>,
}

impl TokenGrant {
    fn into_auth(
        self,
        client_id: String,
        console_url: String,
        previous: Option<&StoredOpencodeAuth>,
    ) -> Result<StoredOpencodeAuth> {
        let now = Utc::now();
        let refresh_token = self
            .refresh_token
            .or_else(|| previous.map(|auth| auth.refresh_token.clone()))
            .context("OpenCode Console did not return a refresh token")?;
        ensure!(
            !self.access_token.trim().is_empty() && !refresh_token.trim().is_empty(),
            "OpenCode Console returned empty tokens"
        );
        Ok(StoredOpencodeAuth {
            access_token: self.access_token,
            refresh_token,
            expires_at: self
                .expires_in
                .map(|seconds| expiry(now, seconds))
                .transpose()?,
            client_id,
            console_url,
            org_id: self
                .org_id
                .or_else(|| previous.and_then(|auth| auth.org_id.clone())),
            email: self
                .email
                .or_else(|| previous.and_then(|auth| auth.email.clone())),
            last_refresh_at: Some(now),
        })
    }
}
