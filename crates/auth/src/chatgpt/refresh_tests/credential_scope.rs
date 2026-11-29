//! Per-`credential_id` refresh isolation across multiple stored accounts.

use super::{access_token, far_future, manager_for_credential, spawn_token_server, stored_auth};
use crate::storage::AuthStorage;
use std::sync::atomic::Ordering;
use tempfile::TempDir;

#[tokio::test]
async fn refresh_updates_only_the_bound_credential_id() {
    let server = spawn_token_server("acct-beta").await;
    let temp = TempDir::new().unwrap();
    let storage = AuthStorage::new(temp.path().join("auth.json")).unwrap();

    let alpha = stored_auth(
        "acct-alpha",
        access_token(far_future(), "alpha"),
        "alpha-refresh",
    );
    let beta = stored_auth("acct-beta", access_token(1, "beta-expired"), "beta-refresh");
    storage
        .upsert_chatgpt_auth("chatgpt-alpha", alpha.clone())
        .unwrap();
    storage.upsert_chatgpt_auth("chatgpt-beta", beta).unwrap();

    let manager = manager_for_credential(&temp, &server.issuer, "chatgpt-beta");
    let auth = manager
        .request_auth_for_account(Some("acct-beta"))
        .await
        .unwrap();
    assert_eq!(auth.account_id, "acct-beta");
    assert_eq!(auth.access_token, access_token(far_future(), "refreshed-1"));
    assert_eq!(server.refreshes.load(Ordering::SeqCst), 1);

    // The untouched account keeps its original, still-valid credentials.
    assert_eq!(
        storage.chatgpt_auth("chatgpt-alpha").unwrap().unwrap(),
        alpha
    );
    let rotated = storage.chatgpt_auth("chatgpt-beta").unwrap().unwrap();
    assert_eq!(rotated.tokens.refresh_token, "rotated-1");
    assert_eq!(rotated.account_id, "acct-beta");
}
