//! `AuthStore` v2 credential-indexing, migration, and secret-redaction tests.

use super::build_jwt;
use crate::storage::{
    AUTH_STORE_VERSION, AuthStorage, AuthStore, DEFAULT_CHATGPT_CREDENTIAL_ID,
    DEFAULT_GOOGLE_CREDENTIAL_ID, StoredChatgptAuth, StoredGoogleAuth,
};
use crate::token_data::{ChatgptIdTokenInfo, ChatgptTokenData};
use serde_json::json;
use std::fs;
use tempfile::TempDir;

fn stored_chatgpt(account: &str, access: &str, refresh: &str) -> StoredChatgptAuth {
    let raw_jwt = build_jwt(json!({
        "https://api.openai.com/auth": {"chatgpt_account_id": account}
    }));
    StoredChatgptAuth::from_tokens(
        ChatgptTokenData {
            id_token: ChatgptIdTokenInfo {
                account_id: Some(account.to_string()),
                raw_jwt,
                ..Default::default()
            },
            access_token: access.to_string(),
            refresh_token: refresh.to_string(),
        },
        "oaiapp_shared".to_string(),
        vec!["chatgpt.tokens.use.direct".to_string()],
    )
    .expect("stored chatgpt auth")
}

fn stored_google(access: &str, refresh: &str) -> StoredGoogleAuth {
    StoredGoogleAuth {
        refresh_token: refresh.to_string(),
        access_token: access.to_string(),
        expires_at: None,
        client_id: Some("google-client".to_string()),
        client_secret: Some("google-client-secret".to_string()),
        token_uri: None,
        email: None,
        last_refresh_at: None,
    }
}

#[test]
fn v1_singleton_slots_migrate_once_into_credential_indexed_v2() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("auth.json");
    let storage = AuthStorage::new(path.clone()).unwrap();
    let raw_jwt = build_jwt(json!({
        "email": "legacy@example.com",
        "https://api.openai.com/auth": {"chatgpt_account_id": "acct_legacy"}
    }));
    let legacy = json!({
        "version": 1,
        "ext_agent_host_id": "urn:uuid:11111111-1111-4111-8111-111111111111",
        "chatgpt": {
            "tokens": {
                "id_token": raw_jwt,
                "access_token": "legacy-access",
                "refresh_token": "legacy-refresh"
            },
            "account_id": "acct_legacy",
            "client_id": "oaiapp_legacy",
            "email": "legacy@example.com"
        },
        "google": {
            "refresh_token": "legacy-google-refresh",
            "access_token": "legacy-google-access"
        }
    });
    fs::write(&path, serde_json::to_string_pretty(&legacy).unwrap()).unwrap();

    let loaded = storage.load().unwrap();
    assert_eq!(loaded.version, AUTH_STORE_VERSION);
    let chatgpt = loaded.default_chatgpt().expect("migrated chatgpt grant");
    assert_eq!(chatgpt.account_id, "acct_legacy");
    assert_eq!(chatgpt.tokens.refresh_token, "legacy-refresh");
    let google = loaded.default_google().expect("migrated google grant");
    assert_eq!(google.access_token, "legacy-google-access");
    assert_eq!(
        loaded.ext_agent_host_id.as_deref(),
        Some("urn:uuid:11111111-1111-4111-8111-111111111111")
    );

    // The migration is in memory until the next write, which persists v2 only.
    storage.update(|_| {}).unwrap();
    let raw: serde_json::Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(raw["version"], AUTH_STORE_VERSION);
    assert!(raw.get("chatgpt").is_none());
    assert!(raw.get("google").is_none());
    assert!(
        raw["chatgpt_accounts"]
            .get(DEFAULT_CHATGPT_CREDENTIAL_ID)
            .is_some()
    );
    assert!(
        raw["google_accounts"]
            .get(DEFAULT_GOOGLE_CREDENTIAL_ID)
            .is_some()
    );
}

#[test]
fn credential_ids_isolate_multiple_chatgpt_and_google_accounts() {
    let temp = TempDir::new().unwrap();
    let storage = AuthStorage::new(temp.path().join("auth.json")).unwrap();

    let alpha = stored_chatgpt("acct_alpha", "alpha-access", "alpha-refresh");
    let beta = stored_chatgpt("acct_beta", "beta-access", "beta-refresh");
    storage
        .upsert_chatgpt_auth("chatgpt-alpha", alpha.clone())
        .unwrap();
    storage
        .upsert_chatgpt_auth("chatgpt-beta", beta.clone())
        .unwrap();

    assert_eq!(
        storage.chatgpt_auth("chatgpt-alpha").unwrap().unwrap(),
        alpha
    );
    assert_eq!(storage.chatgpt_auth("chatgpt-beta").unwrap().unwrap(), beta);
    // The default helper never guesses between non-canonical accounts.
    assert!(storage.default_chatgpt_auth().unwrap().is_none());

    assert!(storage.remove_chatgpt_auth("chatgpt-alpha").unwrap());
    assert!(!storage.remove_chatgpt_auth("chatgpt-alpha").unwrap());
    assert!(storage.chatgpt_auth("chatgpt-alpha").unwrap().is_none());
    assert_eq!(storage.chatgpt_auth("chatgpt-beta").unwrap().unwrap(), beta);

    let work = stored_google("google-work-access", "google-work-refresh");
    let home = stored_google("google-home-access", "google-home-refresh");
    storage
        .upsert_google_auth("google-work", work.clone())
        .unwrap();
    storage
        .upsert_google_auth("google-home", home.clone())
        .unwrap();
    assert_eq!(storage.google_auth("google-work").unwrap().unwrap(), work);
    assert_eq!(storage.google_auth("google-home").unwrap().unwrap(), home);
    assert!(storage.default_google_auth().unwrap().is_none());

    storage
        .upsert_google_auth(
            "google-work",
            stored_google("rotated-work", "rotated-refresh"),
        )
        .unwrap();
    assert_eq!(storage.google_auth("google-home").unwrap().unwrap(), home);
    assert_eq!(
        storage
            .google_auth("google-work")
            .unwrap()
            .unwrap()
            .access_token,
        "rotated-work"
    );
}

#[test]
fn metadata_projections_never_expose_token_or_client_secret_bytes() {
    let chatgpt = stored_chatgpt(
        "acct_secret",
        "sentinel-access-token-value",
        "sentinel-refresh-token-value",
    );
    let google = stored_google(
        "sentinel-google-access-value",
        "sentinel-google-refresh-value",
    );
    let store = AuthStore::default()
        .with_host_id("urn:uuid:22222222-2222-4222-8222-222222222222")
        .with_chatgpt(DEFAULT_CHATGPT_CREDENTIAL_ID, chatgpt.clone())
        .with_google(DEFAULT_GOOGLE_CREDENTIAL_ID, google.clone());

    let projections = [
        format!("{store:?}"),
        format!("{chatgpt:?}"),
        format!("{google:?}"),
    ];
    for (label, value) in [
        ("chatgpt access token", "sentinel-access-token-value"),
        ("chatgpt refresh token", "sentinel-refresh-token-value"),
        ("google access token", "sentinel-google-access-value"),
        ("google refresh token", "sentinel-google-refresh-value"),
        ("google client secret", "google-client-secret"),
    ] {
        for projection in &projections {
            assert!(!projection.contains(value), "metadata leaked {label}");
        }
    }
    // Non-secret account metadata remains available to diagnostics.
    assert!(projections[0].contains("acct_secret"));
}

#[test]
fn invalid_named_v2_grant_rejects_unrelated_writes_without_changing_bytes() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("auth.json");
    let storage = AuthStorage::new(path.clone()).unwrap();
    let grant = stored_chatgpt("acct", "access", "secret-refresh");
    for client_id in [None, Some(""), Some("dynamic_agent_client")] {
        let mut entry = serde_json::to_value(&grant).unwrap();
        entry.as_object_mut().unwrap().remove("client_id");
        if let Some(id) = client_id {
            entry["client_id"] = json!(id);
        }
        let original = json!({"version":2,"chatgpt_accounts":{"work":entry}}).to_string();
        fs::write(&path, &original).unwrap();
        assert!(storage.validate_for_migration().is_err());
        let err = storage
            .upsert_google_auth("other", stored_google("a", "b"))
            .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(!err.to_string().contains("secret-refresh"));
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn refresh_lock_allows_other_credentials_and_yields_while_waiting() {
    use std::time::Duration;
    let temp = TempDir::new().unwrap();
    let storage = AuthStorage::new(temp.path().join("auth.json")).unwrap();
    let first = storage.lock_refresh("google", "alpha").await.unwrap();
    let other = storage.clone();
    let waiter = tokio::spawn(async move { other.lock_refresh("google", "alpha").await });
    let beta = tokio::time::timeout(
        Duration::from_secs(2),
        storage.lock_refresh("google", "beta"),
    )
    .await
    .unwrap()
    .unwrap();
    let chat = storage.lock_refresh("chatgpt", "alpha").await.unwrap();
    assert!(!waiter.is_finished());
    drop(first);
    tokio::time::timeout(Duration::from_secs(2), waiter)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    drop((beta, chat));
}

#[test]
fn rotated_grant_merges_with_latest_accounts_and_cannot_resurrect_a_logout() {
    let temp = TempDir::new().unwrap();
    let store = AuthStorage::new(temp.path().join("auth.json")).unwrap();
    let original = stored_chatgpt("acct-a", "access", "old-refresh");
    let rotated = stored_chatgpt("acct-a", "fresh-access", "new-refresh");
    let other = stored_chatgpt("acct-b", "b-access", "b-refresh");
    store.upsert_chatgpt_auth("a", original.clone()).unwrap();
    store.upsert_chatgpt_auth("b", other.clone()).unwrap();
    store
        .replace_refreshed_chatgpt("a", &original, &rotated)
        .unwrap();
    assert_eq!(store.chatgpt_auth("a").unwrap(), Some(rotated.clone()));
    assert_eq!(store.chatgpt_auth("b").unwrap(), Some(other));
    assert!(
        store
            .replace_refreshed_chatgpt("a", &original, &rotated)
            .is_err()
    );
    store.remove_chatgpt_auth("a").unwrap();
    assert!(
        store
            .replace_refreshed_chatgpt("a", &rotated, &original)
            .is_err()
    );
    assert!(store.chatgpt_auth("a").unwrap().is_none());
}
