//! Managed access-token refresh.
//!
//! Refresh is shielded and single-flight: once a refresh is initiated for a
//! `(storage_root, credential_id)` pair, the HTTP token exchange and atomic
//! `auth.json` persistence execute inside a detached task under the Host-store
//! file lock so caller timeouts or `tokio::select!` cancellations can never
//! discard a rotated single-use `refresh_token`. Concurrent callers in the same
//! process join the in-flight refresh, while independent Processes serialize on
//! the file lock and re-read the store after acquiring it.

use super::audit::{
    ChatgptRefreshAuditEntry, allowlisted_oauth_error_code, append_refresh_audit_best_effort,
};
use super::{
    ChatgptAuthError, ChatgptAuthManager, ChatgptRequestAuth, ChatgptTransientRefreshKind,
    DIRECT_TOKEN_SCOPE, TOKEN_PATH, ensure_expected_account_matches, form_encode,
    parse_chatgpt_id_token, parse_scopes,
};
use crate::storage::StoredChatgptAuth;
use crate::token_data::{ChatgptTokenData, parse_chatgpt_jwt_claims};
use chrono::Utc;
use serde::Deserialize;
use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use std::time::Duration;
use tokio::sync::{oneshot, watch};

const REFRESH_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

type SharedOutcome = Arc<Result<StoredChatgptAuth, ChatgptAuthError>>;

struct InFlightRefresh {
    id: u64,
    observed: StoredChatgptAuth,
    rx: watch::Receiver<Option<SharedOutcome>>,
}

static IN_FLIGHT_REFRESHES: LazyLock<StdMutex<HashMap<PathBuf, InFlightRefresh>>> =
    LazyLock::new(StdMutex::default);
static NEXT_FLIGHT_ID: AtomicU64 = AtomicU64::new(1);

/// Wait up to `timeout` for all currently in-flight ChatGPT token refreshes in this process
/// to finish persisting their rotated single-use `refresh_token` before shutdown or exit.
///
/// Loops briefly within the single overall `timeout` deadline in case a queued follower
/// immediately becomes the next leader after the prior leader releases its slot.
/// Returns `true` if every in-flight refresh drained before `timeout`, or `false` on timeout.
pub async fn wait_for_in_flight_chatgpt_refreshes(timeout: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let receivers: Vec<watch::Receiver<Option<SharedOutcome>>> = {
            let map = IN_FLIGHT_REFRESHES
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            map.values().map(|entry| entry.rx.clone()).collect()
        };
        if receivers.is_empty() {
            return true;
        }
        for mut rx in receivers {
            if rx.borrow().is_some() {
                continue;
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return false;
            }
            if tokio::time::timeout(remaining, rx.wait_for(Option::is_some))
                .await
                .is_err()
            {
                return false;
            }
        }
        tokio::task::yield_now().await;
        let still_active = {
            let map = IN_FLIGHT_REFRESHES
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            !map.is_empty()
        };
        if !still_active {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
    }
}

#[derive(Default)]
struct RefreshAuditCapture {
    outcome: Option<&'static str>,
    http_status: Option<u16>,
    oauth_error: Option<&'static str>,
}

fn classify_audit_outcome(result: &Result<StoredChatgptAuth, ChatgptAuthError>) -> &'static str {
    match result {
        Ok(_) => "ok",
        Err(ChatgptAuthError::TokenExpired) => "token_expired",
        Err(ChatgptAuthError::WorkspaceMismatch { .. }) => "workspace_mismatch",
        Err(ChatgptAuthError::RefreshTransient { .. }) => "transient",
        Err(ChatgptAuthError::Http(err))
            if err
                .status()
                .is_some_and(|s| matches!(s.as_u16(), 401 | 403)) =>
        {
            "refresh_failed"
        }
        Err(ChatgptAuthError::Http(_) | ChatgptAuthError::Json(_)) => "transient",
        Err(ChatgptAuthError::Io(err)) if err.kind() == io::ErrorKind::WouldBlock => {
            "replace_conflict"
        }
        Err(ChatgptAuthError::NotLoggedIn) => "not_logged_in",
        Err(_) => "refresh_failed",
    }
}

struct InFlightCleanupGuard {
    key: PathBuf,
    id: u64,
}

impl Drop for InFlightCleanupGuard {
    fn drop(&mut self) {
        let mut map = IN_FLIGHT_REFRESHES
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if map.get(&self.key).is_some_and(|entry| entry.id == self.id) {
            map.remove(&self.key);
        }
    }
}

fn terminated_refresh_error() -> ChatgptAuthError {
    ChatgptAuthError::RefreshTransient {
        kind: ChatgptTransientRefreshKind::Unavailable,
        message: "in-flight ChatGPT token refresh terminated unexpectedly".into(),
    }
}

fn clone_refresh_error(err: &ChatgptAuthError) -> ChatgptAuthError {
    match err {
        ChatgptAuthError::NotLoggedIn => ChatgptAuthError::NotLoggedIn,
        ChatgptAuthError::MissingAccountIdentity => ChatgptAuthError::MissingAccountIdentity,
        ChatgptAuthError::WorkspaceMismatch { expected, actual } => {
            ChatgptAuthError::WorkspaceMismatch {
                expected: expected.clone(),
                actual: actual.clone(),
            }
        }
        ChatgptAuthError::TokenExpired => ChatgptAuthError::TokenExpired,
        ChatgptAuthError::RefreshFailed(msg) => ChatgptAuthError::RefreshFailed(msg.clone()),
        ChatgptAuthError::RefreshTransient { kind, message } => {
            ChatgptAuthError::RefreshTransient {
                kind: *kind,
                message: message.clone(),
            }
        }
        ChatgptAuthError::UnauthorizedAfterRefresh(msg) => {
            ChatgptAuthError::UnauthorizedAfterRefresh(msg.clone())
        }
        ChatgptAuthError::LoginFailed(msg) => ChatgptAuthError::LoginFailed(msg.clone()),
        ChatgptAuthError::Io(e) => ChatgptAuthError::Io(io::Error::new(e.kind(), e.to_string())),
        ChatgptAuthError::Http(e)
            if e.status().is_some_and(|s| matches!(s.as_u16(), 401 | 403)) =>
        {
            ChatgptAuthError::RefreshFailed(e.to_string())
        }
        ChatgptAuthError::Http(e) => ChatgptAuthError::RefreshTransient {
            kind: if e.is_timeout() {
                ChatgptTransientRefreshKind::Timeout
            } else if e.is_connect() {
                ChatgptTransientRefreshKind::Connect
            } else if e.is_body() || e.is_decode() {
                ChatgptTransientRefreshKind::Body
            } else if e.status().is_some_and(|s| s.as_u16() == 429) {
                ChatgptTransientRefreshKind::RateLimited
            } else {
                ChatgptTransientRefreshKind::Unavailable
            },
            message: e.to_string(),
        },
        ChatgptAuthError::Json(e) => ChatgptAuthError::RefreshTransient {
            kind: ChatgptTransientRefreshKind::Body,
            message: e.to_string(),
        },
        ChatgptAuthError::Url(e) => ChatgptAuthError::Url(*e),
    }
}

/// Why a caller wants credentials, which decides whether a refresh is required.
#[derive(Debug, Clone)]
pub(super) enum RefreshMode {
    /// Refresh only when the stored access token is expired or inside the safety window.
    IfNeeded,
    /// Refresh unless another refresher already rotated the observed credentials.
    Force,
    /// The backend rejected this access token; refresh only if it is still the stored one.
    Rejected(String),
}

impl RefreshMode {
    const fn as_str(&self) -> &'static str {
        match self {
            Self::IfNeeded => "if_needed",
            Self::Force => "force",
            Self::Rejected(_) => "rejected",
        }
    }

    fn requires_refresh(&self, auth: &StoredChatgptAuth) -> bool {
        match self {
            Self::IfNeeded => auth.should_refresh(Utc::now()),
            Self::Force => true,
            Self::Rejected(token) => {
                auth.tokens.access_token == *token || auth.should_refresh(Utc::now())
            }
        }
    }
}

impl ChatgptAuthManager {
    pub(super) async fn request_auth_with_mode(
        &self,
        expected_account_id: Option<&str>,
        mode: RefreshMode,
    ) -> Result<ChatgptRequestAuth, ChatgptAuthError> {
        let auth = self.refresh_if_needed(expected_account_id, mode).await?;
        ensure_expected_account_matches(expected_account_id, &auth)?;
        Ok(ChatgptRequestAuth {
            access_token: auth.tokens.access_token,
            account_id: auth.account_id,
        })
    }

    async fn refresh_if_needed(
        &self,
        expected_account_id: Option<&str>,
        mode: RefreshMode,
    ) -> Result<StoredChatgptAuth, ChatgptAuthError> {
        loop {
            let observed = self
                .stored_chatgpt()?
                .ok_or(ChatgptAuthError::NotLoggedIn)?;
            ensure_expected_account_matches(expected_account_id, &observed)?;
            if !mode.requires_refresh(&observed) {
                return Ok(observed);
            }

            let key = self
                .inner
                .storage
                .refresh_lock_path("chatgpt", self.credential_id())?;
            let (leader_rx, follower) = {
                let mut map = IN_FLIGHT_REFRESHES
                    .lock()
                    .unwrap_or_else(|err| err.into_inner());
                if let Some(existing) = map.get(&key) {
                    (
                        None,
                        Some((existing.observed == observed, existing.rx.clone())),
                    )
                } else {
                    let id = NEXT_FLIGHT_ID.fetch_add(1, Ordering::Relaxed);
                    let (watch_tx, watch_rx) = watch::channel(None);
                    let (leader_tx, leader_rx) = oneshot::channel();
                    map.insert(
                        key.clone(),
                        InFlightRefresh {
                            id,
                            observed: observed.clone(),
                            rx: watch_rx,
                        },
                    );
                    let manager = self.clone();
                    let expected = expected_account_id.map(str::to_string);
                    let task_mode = mode.clone();
                    tokio::spawn(async move {
                        let cleanup = InFlightCleanupGuard { key, id };
                        let result = manager
                            .run_locked_refresh(&observed, expected.as_deref(), &task_mode)
                            .await;
                        let follower_result = match &result {
                            Ok(auth) => Ok(auth.clone()),
                            Err(err) => Err(clone_refresh_error(err)),
                        };
                        // Release the in-flight slot after lock_refresh's guard has already
                        // dropped and before waking any waiter.
                        drop(cleanup);
                        let _ = watch_tx.send(Some(Arc::new(follower_result)));
                        let _ = leader_tx.send(result);
                    });
                    (Some(leader_rx), None)
                }
            };

            if let Some(leader_rx) = leader_rx {
                return leader_rx
                    .await
                    .unwrap_or_else(|_| Err(terminated_refresh_error()));
            }
            if let Some((matches_observed, mut rx)) = follower {
                let outcome = rx
                    .wait_for(Option::is_some)
                    .await
                    .ok()
                    .and_then(|guard| guard.clone());
                if !matches_observed {
                    continue;
                }
                return match outcome.as_deref() {
                    Some(Ok(auth)) => Ok(auth.clone()),
                    Some(Err(err)) => Err(clone_refresh_error(err)),
                    None => Err(terminated_refresh_error()),
                };
            }
        }
    }

    async fn run_locked_refresh(
        &self,
        observed: &StoredChatgptAuth,
        expected_account_id: Option<&str>,
        mode: &RefreshMode,
    ) -> Result<StoredChatgptAuth, ChatgptAuthError> {
        let started = std::time::Instant::now();
        let mut capture = RefreshAuditCapture::default();
        let result = self
            .run_locked_refresh_inner(observed, expected_account_id, mode, &mut capture)
            .await;
        let outcome = capture
            .outcome
            .unwrap_or_else(|| classify_audit_outcome(&result));
        let http_status = capture.http_status.or_else(|| match &result {
            Err(ChatgptAuthError::Http(err)) => err.status().map(|s| s.as_u16()),
            _ => None,
        });
        let entry = ChatgptRefreshAuditEntry {
            ts: Utc::now().to_rfc3339(),
            pid: std::process::id(),
            exe: std::env::current_exe()
                .ok()
                .map(|path| path.display().to_string()),
            pkg_version: env!("CARGO_PKG_VERSION").to_string(),
            credential_id: self.credential_id().to_string(),
            mode: mode.as_str().to_string(),
            outcome: outcome.to_string(),
            http_status,
            oauth_error: capture.oauth_error.map(str::to_string),
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        };
        append_refresh_audit_best_effort(&self.inner.storage, &entry);
        result
    }

    async fn run_locked_refresh_inner(
        &self,
        observed: &StoredChatgptAuth,
        expected_account_id: Option<&str>,
        mode: &RefreshMode,
        capture: &mut RefreshAuditCapture,
    ) -> Result<StoredChatgptAuth, ChatgptAuthError> {
        let _store_guard = self
            .inner
            .storage
            .lock_refresh("chatgpt", self.credential_id())
            .await?;
        let auth = self
            .stored_chatgpt()?
            .ok_or(ChatgptAuthError::NotLoggedIn)?;
        ensure_expected_account_matches(expected_account_id, &auth)?;
        // Another refresher (this Process or another one) rotated the credentials
        // while this caller waited; reuse its result instead of refreshing again.
        if auth != *observed || !mode.requires_refresh(&auth) {
            capture.outcome = Some("reused_after_lock");
            return Ok(auth);
        }

        if auth.tokens.refresh_token.trim().is_empty() {
            capture.outcome = Some("token_expired");
            return Err(ChatgptAuthError::TokenExpired);
        }
        if !auth.has_issued_client_id() {
            capture.outcome = Some("missing_client_id");
            return Err(ChatgptAuthError::RefreshFailed(
                "stored ChatGPT credential is missing an issued client_id; re-run `alan login chatgpt`"
                    .to_string(),
            ));
        }

        self.refresh_inner(&auth, expected_account_id, capture)
            .await
    }

    #[cfg(test)]
    pub(super) async fn refresh_inner_for_audit(
        &self,
        existing: &StoredChatgptAuth,
        expected_account_id: Option<&str>,
    ) -> Result<StoredChatgptAuth, ChatgptAuthError> {
        let mut capture = RefreshAuditCapture::default();
        self.refresh_inner(existing, expected_account_id, &mut capture)
            .await
    }

    async fn refresh_inner(
        &self,
        existing: &StoredChatgptAuth,
        expected_account_id: Option<&str>,
        capture: &mut RefreshAuditCapture,
    ) -> Result<StoredChatgptAuth, ChatgptAuthError> {
        #[derive(Deserialize)]
        struct RefreshResponse {
            id_token: Option<String>,
            access_token: String,
            refresh_token: Option<String>,
            #[serde(default)]
            expires_in: Option<i64>,
            #[serde(default)]
            scope: Option<String>,
        }

        let credential_id = self.credential_id();
        let body = form_encode(&[
            ("grant_type", "refresh_token"),
            ("client_id", &existing.client_id),
            ("refresh_token", &existing.tokens.refresh_token),
            ("resource", &self.inner.config.resource),
        ]);
        let response = self
            .inner
            .client
            .post(format!(
                "{}{TOKEN_PATH}",
                self.inner.config.issuer.trim_end_matches('/')
            ))
            .timeout(REFRESH_REQUEST_TIMEOUT)
            .header("Accept", "application/json")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await?;

        let status = response.status();
        capture.http_status = Some(status.as_u16());
        if !status.is_success() {
            let transient_kind = match status.as_u16() {
                408 => Some(ChatgptTransientRefreshKind::Timeout),
                429 => Some(ChatgptTransientRefreshKind::RateLimited),
                500..=599 => Some(ChatgptTransientRefreshKind::Unavailable),
                _ => None,
            };
            if let Some(kind) = transient_kind {
                capture.outcome = Some("transient");
                return Err(ChatgptAuthError::RefreshTransient {
                    kind,
                    message: format!("token endpoint returned HTTP {status}"),
                });
            }
            // Only surface known OAuth codes. Provider descriptions can contain credentials.
            if matches!(status.as_u16(), 400 | 401)
                && let Ok(body) = response.json::<serde_json::Value>().await
                && let Some(error) = body.get("error")
                && let Some(code) = error.as_str().or_else(|| error.get("code")?.as_str())
            {
                capture.oauth_error = allowlisted_oauth_error_code(code);
                match code {
                    "invalid_grant"
                    | "refresh_token_expired"
                    | "refresh_token_reused"
                    | "refresh_token_revoked"
                    | "refresh_token_invalidated" => {
                        capture.outcome = Some("invalid_grant");
                        return Err(ChatgptAuthError::RefreshFailed(format!(
                            "ChatGPT rejected this session ({code}). Sign in again with `alan connection login <profile-id>`."
                        )));
                    }
                    "temporarily_unavailable" | "server_error" => {
                        capture.outcome = Some("transient");
                        return Err(ChatgptAuthError::RefreshTransient {
                            kind: ChatgptTransientRefreshKind::Unavailable,
                            message: format!("token endpoint returned HTTP {status} ({code})"),
                        });
                    }
                    "invalid_client" | "invalid_request" | "invalid_scope" | "invalid_target" => {
                        capture.outcome = Some("refresh_failed");
                        return Err(ChatgptAuthError::RefreshFailed(format!(
                            "token endpoint returned HTTP {status} ({code})"
                        )));
                    }
                    _ => {}
                }
            }
            capture.outcome = Some("refresh_failed");
            return Err(ChatgptAuthError::RefreshFailed(format!(
                "token endpoint returned HTTP {status}"
            )));
        }

        let refreshed: RefreshResponse = response.json().await?;
        let scopes = match refreshed.scope.as_deref() {
            Some(raw) => {
                let parsed = parse_scopes(raw);
                if !parsed.iter().any(|scope| scope == DIRECT_TOKEN_SCOPE) {
                    return Err(ChatgptAuthError::RefreshFailed(format!(
                        "refreshed OpenAI OAuth grant did not include `{DIRECT_TOKEN_SCOPE}`"
                    )));
                }
                parsed
            }
            None => existing.scopes.clone(),
        };
        let id_token = refreshed
            .id_token
            .unwrap_or_else(|| existing.tokens.id_token.raw_jwt.clone());
        let refresh_token = refreshed
            .refresh_token
            .unwrap_or_else(|| existing.tokens.refresh_token.clone());
        let mut persisted = StoredChatgptAuth::from_tokens(
            ChatgptTokenData {
                id_token: parse_chatgpt_id_token(&id_token)?,
                access_token: refreshed.access_token,
                refresh_token,
            },
            existing.client_id.clone(),
            scopes,
        )?;
        if persisted.access_token_expires_at.is_none()
            && let Some(expires_in) = refreshed.expires_in.filter(|secs| *secs >= 0)
        {
            persisted.access_token_expires_at =
                Some(Utc::now() + chrono::Duration::seconds(expires_in));
        }
        // A refresh can never move the stored login to another account or OIDC subject;
        // compare like identities (`account_id` vs `account_id`, `subject` vs `subject`)
        // so an access token carrying only `sub` is never rejected against `chatgpt_account_id`.
        if persisted.account_id != existing.account_id {
            return Err(ChatgptAuthError::WorkspaceMismatch {
                expected: existing.account_id.clone(),
                actual: Some(persisted.account_id),
            });
        }
        ensure_matching_optional_identity(
            existing.tokens.id_token.subject.as_deref(),
            persisted.tokens.id_token.subject.as_deref(),
        )?;
        if let Ok(access_claims) = parse_chatgpt_jwt_claims(&persisted.tokens.access_token) {
            ensure_matching_optional_identity(
                existing.tokens.id_token.account_id.as_deref(),
                access_claims.account_id.as_deref(),
            )?;
            ensure_matching_optional_identity(
                existing.tokens.id_token.subject.as_deref(),
                access_claims.subject.as_deref(),
            )?;
        }
        // Persist a valid rotation for the stored account BEFORE checking caller-supplied
        // `expected_account_id`, so a caller workspace mismatch never burns a single-use
        // `refresh_token` without saving its rotated replacement.
        self.inner
            .storage
            .replace_refreshed_chatgpt(credential_id, existing, &persisted)?;
        ensure_expected_account_matches(expected_account_id, &persisted)?;
        capture.outcome = Some("ok");
        Ok(persisted)
    }
}

fn ensure_matching_optional_identity(
    expected: Option<&str>,
    actual: Option<&str>,
) -> Result<(), ChatgptAuthError> {
    if let (Some(expected), Some(actual)) = (expected, actual)
        && expected != actual
    {
        return Err(ChatgptAuthError::WorkspaceMismatch {
            expected: expected.to_string(),
            actual: Some(actual.to_string()),
        });
    }
    Ok(())
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use crate::ChatgptAuthErrorKind;

    #[test]
    fn clone_refresh_error_preserves_variant_kinds_without_overclassifying() {
        let url_err = ChatgptAuthError::Url(url::ParseError::EmptyHost);
        assert!(matches!(
            clone_refresh_error(&url_err),
            ChatgptAuthError::Url(url::ParseError::EmptyHost)
        ));
        let unauth = ChatgptAuthError::UnauthorizedAfterRefresh("HTTP 401".into());
        assert_eq!(
            clone_refresh_error(&unauth).kind(),
            Some(ChatgptAuthErrorKind::UnauthorizedAfterRefresh)
        );
        let login = ChatgptAuthError::LoginFailed("denied".into());
        assert_eq!(
            clone_refresh_error(&login).kind(),
            Some(ChatgptAuthErrorKind::LoginFailed)
        );
        let transient = ChatgptAuthError::RefreshTransient {
            kind: ChatgptTransientRefreshKind::Unavailable,
            message: "HTTP 503".into(),
        };
        assert!(matches!(
            clone_refresh_error(&transient),
            ChatgptAuthError::RefreshTransient {
                kind: ChatgptTransientRefreshKind::Unavailable,
                ..
            }
        ));
    }
}
