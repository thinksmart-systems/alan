use super::{AuthStorage, AuthStore, StoredChatgptAuth};
use crate::token_data::{ChatgptIdTokenInfo, ChatgptTokenData};
use base64::Engine;
use serde_json::json;
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use tempfile::TempDir;

mod credential_accounts;
mod opencode;

fn build_jwt(payload: serde_json::Value) -> String {
    let header =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT"}"#);
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload.to_string());
    format!("{header}.{payload}.sig")
}

#[test]
fn migration_validation_is_read_only_and_rejects_unknown_schema_without_secret_errors() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("auth.json");
    let storage = AuthStorage::new(path.clone()).unwrap();
    for bytes in [
        r#"{"version":1}"#,
        r#"{"version":1,"chatgpt":null}"#,
        r#"{"version":2}"#,
        r#"{"version":2,"chatgpt_accounts":{},"google_accounts":{}}"#,
    ] {
        fs::write(&path, bytes).unwrap();
        storage.validate_for_migration().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), bytes);
    }
    for bytes in [
        r#"{"version":3}"#,
        r#"{"version":1,"future":"secret"}"#,
        r#"{"version":1,"chatgpt":"secret"}"#,
        "secret",
    ] {
        fs::write(&path, bytes).unwrap();
        let error = storage.validate_for_migration().unwrap_err();
        assert!(!error.to_string().contains("secret"));
        assert_eq!(fs::read_to_string(&path).unwrap(), bytes);
    }
}

#[test]
fn storage_round_trip() {
    let temp_dir = TempDir::new().expect("temp dir");
    let storage = AuthStorage::new(temp_dir.path().join("auth.json")).expect("storage");
    let id_token = build_jwt(json!({
        "email": "user@example.com",
        "https://api.openai.com/auth": {
            "chatgpt_plan_type": "pro",
            "chatgpt_user_id": "user_123",
            "chatgpt_account_id": "acct_123"
        }
    }));
    let access_token = build_jwt(json!({"exp": 4_102_444_800_i64}));
    let auth = StoredChatgptAuth::from_tokens(
        ChatgptTokenData {
            id_token: ChatgptIdTokenInfo {
                email: Some("user@example.com".to_string()),
                plan_type: Some("pro".to_string()),
                user_id: Some("user_123".to_string()),
                account_id: Some("acct_123".to_string()),
                subject: None,
                nonce: None,
                raw_jwt: id_token,
            },
            access_token,
            refresh_token: "refresh".to_string(),
        },
        "oaiapp_123".to_string(),
        vec![
            "openid".to_string(),
            "chatgpt.tokens.use.direct".to_string(),
        ],
    )
    .expect("stored auth");
    storage
        .save(
            &AuthStore::default()
                .with_chatgpt(super::DEFAULT_CHATGPT_CREDENTIAL_ID, auth.clone())
                .with_host_id("urn:uuid:11111111-1111-4111-8111-111111111111"),
        )
        .expect("save");

    storage
        .validate_for_migration()
        .expect("offline validation");
    let loaded = storage.load().expect("load");
    assert_eq!(loaded.default_chatgpt(), Some(&auth));
}

#[test]
fn storage_rejects_parent_directory_traversal() {
    let error = AuthStorage::new(PathBuf::from("../auth.json")).expect_err("invalid path");
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
}

#[test]
fn stored_auth_accepts_opaque_access_tokens() {
    let id_token = build_jwt(serde_json::json!({
        "email": "user@example.com",
        "https://api.openai.com/auth": {
            "chatgpt_account_id": "acct_123"
        }
    }));

    let auth = StoredChatgptAuth::from_tokens(
        ChatgptTokenData {
            id_token: ChatgptIdTokenInfo {
                email: Some("user@example.com".to_string()),
                plan_type: None,
                user_id: None,
                account_id: Some("acct_123".to_string()),
                subject: None,
                nonce: None,
                raw_jwt: id_token,
            },
            access_token: "opaque-access-token".to_string(),
            refresh_token: "refresh".to_string(),
        },
        "oaiapp_123".to_string(),
        vec!["chatgpt.tokens.use.direct".to_string()],
    )
    .expect("stored auth");

    assert_eq!(auth.access_token_expires_at, None);
}

#[test]
fn should_refresh_uses_safety_window_and_opaque_age_fallback() {
    let now = chrono::Utc::now();
    let id_token = ChatgptIdTokenInfo {
        account_id: Some("acct_123".to_string()),
        raw_jwt: build_jwt(json!({})),
        ..Default::default()
    };
    let auth = |access_token: String| {
        StoredChatgptAuth::from_tokens(
            ChatgptTokenData {
                id_token: id_token.clone(),
                access_token,
                refresh_token: "refresh".to_string(),
            },
            "oaiapp_123".to_string(),
            vec!["chatgpt.tokens.use.direct".to_string()],
        )
        .unwrap()
    };
    let window = super::ACCESS_TOKEN_REFRESH_WINDOW_SECS;
    let exp = |offset: i64| build_jwt(json!({"exp": now.timestamp() + offset}));
    assert!(auth(exp(-1)).should_refresh(now));
    assert!(auth(exp(window - 10)).should_refresh(now));
    assert!(!auth(exp(window + 60)).should_refresh(now));

    let mut opaque = auth("opaque".to_string());
    assert!(!opaque.should_refresh(now));
    opaque.last_refresh_at = Some(now - chrono::Duration::days(9));
    assert!(opaque.should_refresh(now));

    // Even when stored expiry metadata is absent, JWT `exp` triggers refresh.
    let mut missing_stored_exp = auth(exp(window - 10));
    missing_stored_exp.access_token_expires_at = None;
    assert!(missing_stored_exp.should_refresh(now));

    // Stored expiry earlier than JWT `exp` also triggers refresh.
    let mut earlier_stored_exp = auth(exp(window + 3600));
    earlier_stored_exp.access_token_expires_at = Some(now + chrono::Duration::seconds(30));
    assert!(earlier_stored_exp.should_refresh(now));
}

#[test]
fn ext_agent_host_id_is_persistent_across_clear_chatgpt() {
    let temp_dir = TempDir::new().expect("temp dir");
    let storage = AuthStorage::new(temp_dir.path().join("auth.json")).expect("storage");
    let first = storage.ensure_ext_agent_host_id().expect("host id");
    assert!(first.starts_with("urn:uuid:"));
    assert_eq!(first.len(), "urn:uuid:".len() + 36);
    assert_eq!(storage.ensure_ext_agent_host_id().unwrap(), first);

    storage.clear_chatgpt().unwrap();
    assert_eq!(
        storage.load().unwrap().ext_agent_host_id.as_deref(),
        Some(first.as_str())
    );
}

#[test]
fn legacy_chatgpt_auth_without_client_id_is_invalidated_while_preserving_google_and_allowing_reauth()
 {
    let temp_dir = TempDir::new().expect("temp dir");
    let path = temp_dir.path().join("auth.json");
    let storage = AuthStorage::new(path.clone()).expect("storage");
    let id_token = build_jwt(json!({
        "email": "user@example.com",
        "https://api.openai.com/auth": {
            "chatgpt_account_id": "acct_legacy"
        }
    }));
    let legacy_json = json!({
        "version": 1,
        "chatgpt": {
            "tokens": {
                "id_token": id_token,
                "access_token": "legacy-access",
                "refresh_token": "legacy-refresh"
            },
            "account_id": "acct_legacy",
            "email": "user@example.com"
        },
        "google": {
            "refresh_token": "g-refresh",
            "access_token": "g-access"
        }
    });
    fs::write(&path, serde_json::to_string_pretty(&legacy_json).unwrap()).unwrap();

    let loaded = storage.load().expect("legacy store should still load");
    assert!(loaded.chatgpt_accounts.is_empty());
    assert!(loaded.has_google());
    storage
        .validate_for_migration()
        .expect("legacy chatgpt entry should validate without blocking migration");

    let host_id = storage
        .ensure_ext_agent_host_id()
        .expect("ensure host id for reauthentication");
    assert!(host_id.starts_with("urn:uuid:"));
    assert!(storage.load().unwrap().has_google());

    storage.clear_chatgpt().expect("clear obsolete chatgpt");
    assert!(storage.load().unwrap().has_google());
}
