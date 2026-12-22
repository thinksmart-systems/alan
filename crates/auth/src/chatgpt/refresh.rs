//! Managed access-token refresh.
//!
//! Refresh is single-flight twice over: an in-process mutex serializes callers of one
//! manager, and a Host-store file lock serializes independent managers and Processes
//! sharing the same backing. Every waiter re-reads the store after acquiring both
//! locks, so a rotation performed by the first refresher satisfies all later ones.

use super::{
    ChatgptAuthError, ChatgptAuthManager, ChatgptRequestAuth, DIRECT_TOKEN_SCOPE, TOKEN_PATH,
    ensure_expected_account_matches, form_encode, parse_chatgpt_id_token, parse_scopes,
};
use crate::storage::StoredChatgptAuth;
use crate::token_data::{ChatgptTokenData, parse_chatgpt_jwt_claims};
use chrono::Utc;
use serde::Deserialize;
use std::time::Duration;

const REFRESH_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Why a caller wants credentials, which decides whether a refresh is required.
#[derive(Debug, Clone, Copy)]
pub(super) enum RefreshMode<'a> {
    /// Refresh only when the stored access token is expired or inside the safety window.
    IfNeeded,
    /// Refresh unless another refresher already rotated the observed credentials.
    Force,
    /// The backend rejected this access token; refresh only if it is still the stored one.
    Rejected(&'a str),
}

impl RefreshMode<'_> {
    fn requires_refresh(self, auth: &StoredChatgptAuth) -> bool {
        match self {
            Self::IfNeeded => auth.should_refresh(Utc::now()),
            Self::Force => true,
            Self::Rejected(token) => {
                auth.tokens.access_token == token || auth.should_refresh(Utc::now())
            }
        }
    }
}

impl ChatgptAuthManager {
    pub(super) async fn request_auth_with_mode(
        &self,
        expected_account_id: Option<&str>,
        mode: RefreshMode<'_>,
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
        mode: RefreshMode<'_>,
    ) -> Result<StoredChatgptAuth, ChatgptAuthError> {
        let observed = self
            .stored_chatgpt()?
            .ok_or(ChatgptAuthError::NotLoggedIn)?;
        ensure_expected_account_matches(expected_account_id, &observed)?;
        if !mode.requires_refresh(&observed) {
            return Ok(observed);
        }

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
        if auth != observed || !mode.requires_refresh(&auth) {
            return Ok(auth);
        }

        if auth.tokens.refresh_token.trim().is_empty() {
            return Err(ChatgptAuthError::TokenExpired);
        }
        if !auth.has_issued_client_id() {
            return Err(ChatgptAuthError::RefreshFailed(
                "stored ChatGPT credential is missing an issued client_id; re-run `alan login chatgpt`"
                    .to_string(),
            ));
        }

        self.refresh_inner(&auth, expected_account_id).await
    }

    async fn refresh_inner(
        &self,
        existing: &StoredChatgptAuth,
        expected_account_id: Option<&str>,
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
        if !status.is_success() {
            // Only surface known OAuth codes. Provider descriptions can contain credentials.
            if matches!(status.as_u16(), 400 | 401)
                && let Ok(body) = response.json::<serde_json::Value>().await
                && let Some(error) = body.get("error")
                && let Some(code) = error.as_str().or_else(|| error.get("code")?.as_str())
            {
                match code {
                    "invalid_grant"
                    | "refresh_token_expired"
                    | "refresh_token_reused"
                    | "refresh_token_revoked"
                    | "refresh_token_invalidated" => {
                        return Err(ChatgptAuthError::RefreshFailed(format!(
                            "ChatGPT rejected this session ({code}). Sign in again with `alan connection login <profile-id>`."
                        )));
                    }
                    "invalid_client" | "invalid_request" | "invalid_scope" | "invalid_target" => {
                        return Err(ChatgptAuthError::RefreshFailed(format!(
                            "token endpoint returned HTTP {status} ({code})"
                        )));
                    }
                    _ => {}
                }
            }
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
        ensure_expected_account_matches(expected_account_id, &persisted)?;
        self.inner
            .storage
            .replace_refreshed_chatgpt(credential_id, existing, &persisted)?;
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
