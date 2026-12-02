use chrono::{TimeDelta, Utc};
use tempfile::TempDir;

use crate::{AuthStorage, AuthStore, StoredOpencodeAuth};

fn auth() -> StoredOpencodeAuth {
    StoredOpencodeAuth {
        access_token: "secret-access".into(),
        refresh_token: "secret-refresh".into(),
        expires_at: None,
        client_id: "opencode-cli".into(),
        console_url: "https://opencode.ai/console".into(),
        org_id: None,
        email: None,
        last_refresh_at: None,
    }
}

#[test]
fn pre_opencode_auth_documents_still_load_and_omit_empty_accounts() {
    for raw in [r#"{"version":1}"#, r#"{"version":2,"google_accounts":{}}"#] {
        let store: AuthStore = serde_json::from_str(raw).unwrap();
        assert!(store.opencode_accounts.is_empty());
        assert!(
            serde_json::to_value(store)
                .unwrap()
                .get("opencode_accounts")
                .is_none()
        );
    }
}

#[test]
fn storage_updates_only_the_selected_opencode_grant() {
    let temp = TempDir::new().unwrap();
    let storage = AuthStorage::new(temp.path().join("auth.json")).unwrap();
    storage.upsert_opencode_auth("a", auth()).unwrap();
    storage.upsert_opencode_auth("b", auth()).unwrap();
    storage.validate_for_migration().unwrap();
    assert!(
        !storage
            .update_opencode_auth("absent", |_| panic!("absent grant"))
            .unwrap()
    );
    assert!(
        storage
            .update_opencode_auth("a", |auth| {
                auth.access_token = "replacement".into();
                true
            })
            .unwrap()
    );
    assert_eq!(
        storage.opencode_auth("a").unwrap().unwrap().access_token,
        "replacement"
    );
    assert_eq!(storage.opencode_auth("b").unwrap(), Some(auth()));
    assert!(storage.remove_opencode_auth("a").unwrap());
    assert!(!storage.remove_opencode_auth("a").unwrap());
    assert_eq!(storage.opencode_auth("a").unwrap(), None);
}

#[test]
fn opencode_grant_redacts_tokens_and_uses_the_five_minute_refresh_window() {
    let now = Utc::now();
    let mut grant = auth();
    assert!(grant.should_refresh(now));
    grant.expires_at = Some(now + TimeDelta::minutes(5));
    assert!(grant.should_refresh(now));
    grant.expires_at = Some(now + TimeDelta::seconds(301));
    assert!(!grant.should_refresh(now));
    assert!(!format!("{grant:?}").contains("secret-"));
}
