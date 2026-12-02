//! Read-only validation of an existing managed-auth file for installation adoption.
//!
//! Both the legacy v1 singleton schema and the v2 credential-indexed schema are
//! accepted. Validation never mutates or rewrites the source file; migration to v2
//! happens in memory on load and persists on the next write.

use serde_json::Value;
use std::fs;
use std::io;

use super::{AUTH_STORE_VERSION, AuthStorage, AuthStore};

const AUTH_V1_FIELDS: &[&str] = &["version", "ext_agent_host_id", "chatgpt", "google"];
const AUTH_V2_FIELDS: &[&str] = &[
    "version",
    "ext_agent_host_id",
    "chatgpt_accounts",
    "google_accounts",
    "opencode_accounts",
];
const CHATGPT_FIELDS: &[&str] = &[
    "tokens",
    "account_id",
    "client_id",
    "scopes",
    "email",
    "plan_type",
    "user_id",
    "access_token_expires_at",
    "last_refresh_at",
];
const CHATGPT_TOKEN_FIELDS: &[&str] = &["id_token", "access_token", "refresh_token"];
const GOOGLE_FIELDS: &[&str] = &[
    "refresh_token",
    "access_token",
    "expires_at",
    "client_id",
    "client_secret",
    "token_uri",
    "email",
    "last_refresh_at",
];
const OPENCODE_FIELDS: &[&str] = &[
    "access_token",
    "refresh_token",
    "expires_at",
    "client_id",
    "console_url",
    "org_id",
    "email",
    "last_refresh_at",
];

impl AuthStorage {
    /// Validate an existing managed-auth file for offline installation adoption.
    /// Expired access tokens remain valid migration input; no refresh is attempted.
    pub fn validate_for_migration(&self) -> io::Result<()> {
        let path = self.resolve_path()?;
        let metadata = fs::symlink_metadata(&path)?;
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            return Err(io::Error::other("managed auth is not a regular file"));
        }
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported or invalid managed auth schema",
            )
        };
        let value: Value = serde_json::from_slice(&fs::read(path)?).map_err(|_| invalid())?;
        match value
            .get("version")
            .and_then(Value::as_u64)
            .ok_or_else(invalid)?
        {
            1 => validate_v1_schema(&value)?,
            version if version == u64::from(AUTH_STORE_VERSION) => validate_v2_schema(&value)?,
            _ => return Err(invalid()),
        }
        // Deserialization migrates either schema shape and drops pre-SIWC ChatGPT
        // grants; the remaining entries must still be structurally usable.
        let store: AuthStore = serde_json::from_value(value).map_err(|_| invalid())?;
        validate_store_invariants(&store)
    }
}

fn validate_v1_schema(value: &Value) -> io::Result<()> {
    validate_fields(value, AUTH_V1_FIELDS)?;
    if let Some(auth) = value.get("chatgpt").filter(|value| !value.is_null()) {
        validate_chatgpt_entry(auth)?;
    }
    if let Some(auth) = value.get("google").filter(|value| !value.is_null()) {
        validate_fields(auth, GOOGLE_FIELDS)?;
    }
    Ok(())
}

pub(super) fn validate_v2_schema(value: &Value) -> io::Result<()> {
    validate_fields(value, AUTH_V2_FIELDS)?;
    for (key, fields) in [
        ("chatgpt_accounts", CHATGPT_FIELDS),
        ("google_accounts", GOOGLE_FIELDS),
        ("opencode_accounts", OPENCODE_FIELDS),
    ] {
        let Some(map) = value.get(key).filter(|value| !value.is_null()) else {
            continue;
        };
        let map = map.as_object().ok_or_else(invalid_object)?;
        for (credential_id, auth) in map {
            if credential_id.trim().is_empty() || credential_id.contains('\0') {
                return Err(invalid_object());
            }
            if key == "chatgpt_accounts" {
                validate_chatgpt_entry(auth)?;
            } else {
                validate_fields(auth, fields)?;
            }
        }
    }
    Ok(())
}

fn validate_chatgpt_entry(auth: &Value) -> io::Result<()> {
    validate_fields(auth, CHATGPT_FIELDS)?;
    validate_fields(&auth["tokens"], CHATGPT_TOKEN_FIELDS)?;
    Ok(())
}

pub(super) fn validate_store_invariants(store: &AuthStore) -> io::Result<()> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "unsupported or invalid managed auth schema",
        )
    };
    if store
        .chatgpt_accounts
        .keys()
        .chain(store.google_accounts.keys())
        .chain(store.opencode_accounts.keys())
        .any(|id| id.trim().is_empty() || id.contains('\0'))
    {
        return Err(invalid());
    }
    for auth in store.chatgpt_accounts.values() {
        if auth.account_id.is_empty()
            || !auth.has_issued_client_id()
            || auth.tokens.id_token.effective_account_id() != Some(auth.account_id.as_str())
            || auth.tokens.access_token.trim().is_empty()
            || auth.tokens.refresh_token.trim().is_empty()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid managed ChatGPT credential entry",
            ));
        }
    }
    for auth in store.google_accounts.values() {
        if auth.access_token.is_empty() || auth.refresh_token.is_empty() {
            return Err(invalid());
        }
    }
    for auth in store.opencode_accounts.values() {
        if [
            &auth.access_token,
            &auth.refresh_token,
            &auth.client_id,
            &auth.console_url,
        ]
        .iter()
        .any(|value| value.trim().is_empty())
        {
            return Err(invalid());
        }
    }
    Ok(())
}

fn validate_fields(value: &Value, allowed: &[&str]) -> io::Result<()> {
    if value
        .as_object()
        .is_some_and(|fields| fields.keys().all(|key| allowed.contains(&key.as_str())))
    {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsupported managed auth fields",
        ))
    }
}

fn invalid_object() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "unsupported managed auth fields",
    )
}
