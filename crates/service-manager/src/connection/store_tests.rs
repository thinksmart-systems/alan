//! Directory-backed Connection store tests (Slice 4.1): one-shot legacy migration.

use super::*;
use crate::connection_profile::{ConnectionCredential, ConnectionProfile, CredentialKind};
use alan_agent_engine::LlmProvider as ProviderId;
use std::collections::BTreeMap;

fn sample_profile() -> ConnectionProfile {
    let mut settings = BTreeMap::new();
    settings.insert(
        "base_url".to_string(),
        "https://api.openai.com/v1".to_string(),
    );
    settings.insert("model".to_string(), "gpt-5.4".to_string());
    ConnectionProfile {
        provider: ProviderId::OpenAiResponses,
        label: Some("main".to_string()),
        credential_id: Some("openai-main".to_string()),
        created_at: crate::connection_profile::default_profile_timestamp(),
        updated_at: crate::connection_profile::default_profile_timestamp(),
        source: "managed".to_string(),
        settings,
    }
}

fn legacy_aggregate() -> ConnectionsFile {
    let mut file = ConnectionsFile::default();
    file.credentials.insert(
        "openai-main".into(),
        ConnectionCredential {
            kind: CredentialKind::SecretString,
            provider_family: ProviderId::OpenAiResponses,
            label: "OpenAI".into(),
            backend: crate::connection_profile::default_credential_backend(
                CredentialKind::SecretString,
            )
            .into(),
        },
    );
    file.profiles.insert("openai-main".into(), sample_profile());
    file.default_profile = Some("openai-main".into());
    file
}

#[test]
fn legacy_connections_toml_migrates_once_into_directory_store() {
    let temp = tempfile::tempdir().unwrap();
    let metadata = temp.path().join("connections.toml");
    legacy_aggregate().save_to_path(&metadata).unwrap();

    let store = store::ConnectionStore::root_for(&metadata).unwrap();
    assert!(!store.is_initialized(), "store starts uninitialized");

    let service =
        ConnectionService::open(&ConnectionStoreBindings::new(metadata.clone()).unwrap()).unwrap();

    // Directory layout materialized from the legacy aggregate.
    assert!(store.roles_path().is_file(), "roles.toml written");
    assert!(
        temp.path().join("accounts/openai-main.toml").is_file(),
        "account file written"
    );
    // Account file carries only opaque credential metadata, never secrets.
    let account_toml =
        std::fs::read_to_string(temp.path().join("accounts/openai-main.toml")).unwrap();
    assert!(account_toml.contains("openai-main"));
    assert!(!account_toml.contains("sk-"));

    // roles.toml binds default to the migrated account call path.
    let roles = store.read_roles().unwrap();
    assert_eq!(
        roles.default.as_ref().map(|target| target.target.clone()),
        Some("accounts/openai-main/call/gpt-5.4".to_string())
    );

    // Aggregate is still served for the legacy mirror so downstream stays green.
    assert_eq!(service.metadata(), legacy_aggregate());

    // One-shot: a second open does not rewrite/migrate again (roles untouched).
    let before = std::fs::read(store.roles_path()).unwrap();
    let _second =
        ConnectionService::open(&ConnectionStoreBindings::new(metadata).unwrap()).unwrap();
    assert_eq!(std::fs::read(store.roles_path()).unwrap(), before);
}

#[test]
fn directory_store_reconstructs_aggregate_without_legacy_mirror() {
    let temp = tempfile::tempdir().unwrap();
    let metadata = temp.path().join("connections.toml");
    legacy_aggregate().save_to_path(&metadata).unwrap();
    let service =
        ConnectionService::open(&ConnectionStoreBindings::new(metadata.clone()).unwrap()).unwrap();

    // Retire the legacy mirror; the directory store must remain the owner.
    std::fs::remove_file(&metadata).unwrap();
    let aggregate = service.store.as_ref().unwrap().load_aggregate().unwrap();
    assert_eq!(aggregate.profiles, legacy_aggregate().profiles);
    assert_eq!(aggregate.default_profile.as_deref(), Some("openai-main"));
}

#[test]
fn pool_and_role_layout_round_trips_without_secrets() {
    let temp = tempfile::tempdir().unwrap();
    let store = store::ConnectionStore::root_for(&temp.path().join("connections.toml")).unwrap();

    // pools/<id>.toml persists strategy + candidates (no secret material).
    let mut pools = BTreeMap::new();
    pools.insert(
        "coding".to_string(),
        store::PoolFile {
            version: store::STORE_VERSION,
            id: "coding".to_string(),
            strategy: "quota_aware".to_string(),
            candidates: vec![store::PoolCandidate {
                account: "openai-main".to_string(),
                model: "gpt-5.4".to_string(),
            }],
            cross_model_fallback: false,
        },
    );
    store.write_pools(&pools).unwrap();
    assert!(store.root().join(store::POOLS_DIR).is_dir());
    let read = store.read_pools().unwrap();
    assert_eq!(read["coding"].strategy, "quota_aware");
    assert_eq!(read["coding"].candidates[0].account, "openai-main");

    // roles.toml accepts account and pool targets via the typed setters.
    let mut roles = store::RolesFile::default();
    roles
        .set(
            "default",
            Some(store::RoleTarget::new("accounts/openai-main/call/gpt-5.4")),
        )
        .unwrap();
    roles
        .set("system1", Some(store::RoleTarget::new("pools/coding")))
        .unwrap();
    store.write_roles(&roles).unwrap();
    let read_roles = store.read_roles().unwrap();
    assert_eq!(
        read_roles
            .get("default")
            .and_then(|target| target.account()),
        Some("openai-main")
    );
    assert_eq!(
        read_roles.get("system1").and_then(|target| target.pool()),
        Some("coding")
    );
    let raw = std::fs::read_to_string(store.roles_path()).unwrap();
    assert!(!raw.contains("sk-"));
}
