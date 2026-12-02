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
        store.root().join("accounts/openai-main.toml").is_file(),
        "account file written"
    );
    // Account file carries only opaque credential metadata, never secrets.
    let account_toml =
        std::fs::read_to_string(store.root().join("accounts/openai-main.toml")).unwrap();
    assert!(account_toml.contains("openai-main"));
    assert!(!account_toml.contains("sk-"));

    // roles.toml binds default to the migrated account call path.
    let roles = store.read_roles().unwrap();
    assert_eq!(
        roles.default.as_ref().map(|target| target.target.clone()),
        Some("accounts/openai-main/call/gpt-5.4".to_string())
    );

    assert!(!metadata.exists());
    assert!(metadata.with_extension("toml.migrated").exists());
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

    // A recreated legacy file has no effect once migration completes.
    std::fs::write(&metadata, "version = 1\n").unwrap();
    assert_eq!(
        ConnectionsFile::load_from_path(&metadata).unwrap().0,
        legacy_aggregate()
    );
    let aggregate = service.store.as_ref().unwrap().load_aggregate().unwrap();
    assert_eq!(aggregate.profiles, legacy_aggregate().profiles);
    assert_eq!(aggregate.default_profile.as_deref(), Some("openai-main"));
}

#[test]
fn aggregate_readers_see_only_complete_account_updates() {
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::time::Duration;

    let temp = tempfile::tempdir().unwrap();
    let metadata = temp.path().join("connections.toml");
    let store = store::ConnectionStore::root_for(&metadata).unwrap();
    let mut original = legacy_aggregate();
    for id in ["openai-other", "openai-retired"] {
        original.profiles.insert(id.into(), sample_profile());
    }
    original.save_to_path(&metadata).unwrap();
    store.initialize(&metadata).unwrap();

    let mut updated = original.clone();
    updated.profiles.remove("openai-retired");
    updated.credentials.get_mut("openai-main").unwrap().label = "Updated".into();
    let timeout = Duration::from_secs(5);

    std::thread::scope(|scope| {
        let lock = crate::connection_profile::lock_metadata(&metadata).unwrap();
        // Pause the writer after replacing one account with shared credential metadata.
        let path = store.root().join("accounts/openai-main.toml");
        let mut account: store::AccountFile =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        account.credential = updated.credentials.get("openai-main").cloned();
        std::fs::write(path, toml::to_string(&account).unwrap()).unwrap();

        let (started_tx, started_rx) = mpsc::channel();
        let (first_tx, first_rx) = mpsc::channel();
        let (original, updated, store) = (&original, &updated, &store);
        let reader = scope.spawn(move || {
            started_tx.send(()).unwrap();
            first_tx.send(store.load_aggregate()).unwrap();
            for _ in 0..50 {
                let snapshot = store.load_aggregate().unwrap();
                assert!(snapshot == *original || snapshot == *updated);
            }
        });

        started_rx.recv_timeout(timeout).unwrap();
        let during_write = first_rx.recv_timeout(Duration::from_millis(150));
        store.write_accounts(updated).unwrap();
        drop(lock);

        assert!(
            matches!(during_write, Err(RecvTimeoutError::Timeout)),
            "{during_write:?}"
        );
        assert_eq!(first_rx.recv_timeout(timeout).unwrap().unwrap(), *updated);
        for _ in 0..12 {
            original.save_to_path(&metadata).unwrap();
            updated.save_to_path(&metadata).unwrap();
        }
        reader.join().unwrap();
    });
}

#[test]
fn pre_migration_directory_reads_without_creating_a_lock() {
    let temp = tempfile::tempdir().unwrap();
    let metadata = temp.path().join("connections.toml");
    let bindings = ConnectionStoreBindings::new(metadata.clone()).unwrap();
    let store = store::ConnectionStore::root_for(&metadata).unwrap();
    let original = legacy_aggregate();
    store.write_accounts(&original).unwrap();
    store.write_roles(&store::default_roles(&original)).unwrap();

    let inspection = bindings.inspect().unwrap();
    assert_eq!(inspection.read_metadata().unwrap(), Some(original.clone()));
    assert_eq!(inspection.metadata_path(), store.root());
    assert_eq!(store.load_aggregate().unwrap(), original);
    assert!(!store.is_initialized());
    assert!(!metadata.with_extension("toml.lock").exists());
}

#[test]
fn read_retries_when_the_first_writer_creates_the_lock() {
    use crate::connection_profile::{lock_metadata, read_with_metadata_lock};
    use std::cell::Cell;

    let temp = tempfile::tempdir().unwrap();
    let metadata = temp.path().join("connections.toml");
    let store = store::ConnectionStore::root_for(&metadata).unwrap();
    let mut updated = legacy_aggregate();
    updated.default_profile = None;
    let attempts = Cell::new(0);

    let snapshot = read_with_metadata_lock(&metadata, || {
        let snapshot = store.load_aggregate_locked()?;
        attempts.set(attempts.get() + 1);
        if attempts.get() == 1 {
            let _lock = lock_metadata(&metadata)?;
            store.write_accounts(&updated)?;
        }
        Ok(snapshot)
    })
    .unwrap();

    assert_eq!(attempts.get(), 2);
    assert_eq!(snapshot, updated);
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
                reasoning_effort: Some(alan_llm::ReasoningEffort::Low),
            }],
            cross_model_fallback: false,
        },
    );
    store.write_pools(&pools).unwrap();
    assert!(store.root().join(store::POOLS_DIR).is_dir());
    let read = store.read_pools().unwrap();
    assert_eq!(read["coding"].strategy, "quota_aware");
    assert_eq!(read["coding"].candidates[0].account, "openai-main");
    assert_eq!(
        read["coding"].candidates[0].reasoning_effort,
        Some(alan_llm::ReasoningEffort::Low)
    );

    // roles.toml accepts account and pool targets via the typed setters.
    let mut roles = store::RolesFile::default();
    roles
        .set(
            "default",
            Some(
                store::RoleTarget::new("accounts/openai-main/call/gpt-5.4")
                    .with_reasoning_effort(Some(alan_llm::ReasoningEffort::High)),
            ),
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
        read_roles
            .get("default")
            .and_then(|target| target.reasoning_effort),
        Some(alan_llm::ReasoningEffort::High)
    );
    assert_eq!(
        read_roles.get("system1").and_then(|target| target.pool()),
        Some("coding")
    );
    let raw = std::fs::read_to_string(store.roles_path()).unwrap();
    assert!(!raw.contains("sk-"));
}

#[test]
fn migration_skips_magpie_and_verifies_files_before_retiring_source() {
    let temp = tempfile::tempdir().unwrap();
    let metadata = temp.path().join("connections.toml");
    let bindings = ConnectionStoreBindings::new(metadata.clone()).unwrap();
    let store = store::ConnectionStore::root_for(&metadata).unwrap();
    let mut legacy = legacy_aggregate();
    legacy.default_profile = Some("retired".into());
    let mut source = toml::to_string(&legacy).unwrap();
    source.push_str("\n[profiles.retired]\nprovider = \"magpie\"\n");
    std::fs::write(&metadata, &source).unwrap();
    let service = ConnectionService::open(&bindings).unwrap();
    assert_eq!(service.metadata().profiles.len(), 1);
    assert!(service.metadata().default_profile.is_none());
    assert!(store.is_initialized());
    assert_eq!(
        std::fs::read_to_string(metadata.with_extension("toml.migrated")).unwrap(),
        source
    );

    let broken = tempfile::tempdir().unwrap();
    let metadata = broken.path().join("connections.toml");
    let bindings = ConnectionStoreBindings::new(metadata.clone()).unwrap();
    let mut legacy = legacy_aggregate();
    legacy.profiles.insert("../escape".into(), sample_profile());
    std::fs::write(&metadata, toml::to_string(&legacy).unwrap()).unwrap();
    assert!(ConnectionService::open(&bindings).is_err());
    assert!(metadata.is_file());
    assert!(
        !store::ConnectionStore::root_for(&metadata)
            .unwrap()
            .is_initialized()
    );
    assert!(!broken.path().join("escape.toml").exists());
}

#[tokio::test]
async fn editing_accounts_preserves_explicit_pool_and_cleared_default_roles() {
    let temp = tempfile::tempdir().unwrap();
    let metadata = temp.path().join("connections.toml");
    let store = store::ConnectionStore::root_for(&metadata).unwrap();
    store.write_accounts(&legacy_aggregate()).unwrap();
    let roles = store::RolesFile {
        default: Some(store::RoleTarget::new("pools/coding")),
        ..Default::default()
    };
    store.write_roles(&roles).unwrap();
    let service =
        ConnectionService::open(&ConnectionStoreBindings::new(metadata).unwrap()).unwrap();
    assert!(service.has_profile("openai-main"));

    for target in [roles.default, None] {
        let roles = store::RolesFile {
            default: target,
            ..Default::default()
        };
        store.write_roles(&roles).unwrap();
        service.refresh().await.unwrap();
        let mut next = service.metadata();
        next.profiles.get_mut("openai-main").unwrap().label = Some(format!("{:?}", roles.default));
        service
            .apply(ConnectionCommand::ReplaceMetadata {
                expected: service.metadata().fingerprint().unwrap(),
                connections: next,
            })
            .await
            .unwrap();
        assert_eq!(store.read_roles().unwrap(), roles);
    }
}

#[test]
fn persistence_rejects_credential_urls_and_pool_path_traversal() {
    let temp = tempfile::tempdir().unwrap();
    let metadata = temp.path().join("connections.toml");
    let mut connections = legacy_aggregate();
    connections
        .profiles
        .get_mut("openai-main")
        .unwrap()
        .settings
        .insert(
            "base_url".into(),
            "https://user:secret@example.test/v1?token=secret".into(),
        );
    assert!(connections.save_to_path(&metadata).is_err());
    assert!(!metadata.exists());
    let store = store::ConnectionStore::root_for(&metadata).unwrap();
    let pool = store::PoolFile {
        version: store::STORE_VERSION,
        id: "../escaped".into(),
        strategy: "ordered".into(),
        candidates: vec![],
        cross_model_fallback: false,
    };
    assert!(
        store
            .write_pools(&BTreeMap::from([(pool.id.clone(), pool)]))
            .is_err()
    );
    assert!(!store.root().join("escaped.toml").exists());
}

#[test]
fn migration_preserves_legacy_affinity_and_keeps_canonical_affinity_authoritative() {
    use serde_json::json;

    for (canonical_exists, canonical_affinity) in [
        (false, None),
        (true, None),
        (
            true,
            Some(json!({"version": 1, "pools": {
                "coding": {"pin": "canonical", "sticky": "canonical", "updated_by": "alan pool pin"},
            }})),
        ),
        (true, Some(json!({"version": 1, "pools": {}}))),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let legacy = temp.path().join("services/connections");
        let metadata = legacy.join("connections.toml");
        let bindings = ConnectionStoreBindings::new(metadata.clone()).unwrap();
        let store = store::ConnectionStore::root_for(&metadata).unwrap();
        let former_affinity = legacy.join("runtime/affinity.json");
        let affinity_path = store.root().join("runtime/affinity.json");
        let old_affinity = json!({"version": 1, "pools": {
            "coding": {"pin": "legacy-pin", "sticky": "legacy-sticky", "updated_by": "alan pool pin"},
        }});
        std::fs::create_dir_all(former_affinity.parent().unwrap()).unwrap();
        std::fs::write(&former_affinity, old_affinity.to_string()).unwrap();
        if canonical_exists {
            std::fs::create_dir_all(affinity_path.parent().unwrap()).unwrap();
        }
        if let Some(affinity) = &canonical_affinity {
            std::fs::write(&affinity_path, affinity.to_string()).unwrap();
        }

        ConnectionService::open(&bindings).unwrap();
        assert!(store.is_initialized());
        let bytes = std::fs::read(&affinity_path).expect("canonical store contains affinity");
        let migrated: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(migrated, canonical_affinity.unwrap_or(old_affinity));
        std::fs::write(&former_affinity, "invalid legacy document").unwrap();
        ConnectionService::open(&bindings).unwrap();
        assert_eq!(std::fs::read(&affinity_path).unwrap(), bytes);
    }
}

#[test]
fn migration_rejects_invalid_affinity_before_retiring_legacy_metadata() {
    let temp = tempfile::tempdir().unwrap();
    let metadata = temp.path().join("services/connections/connections.toml");
    let bindings = ConnectionStoreBindings::new(metadata.clone()).unwrap();
    legacy_aggregate().save_to_path(&metadata).unwrap();
    let source = metadata.parent().unwrap().join("runtime/affinity.json");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    let invalid = r#"{"version":1,"pools":{"coding":{"pin":123}}}"#;
    std::fs::write(&source, invalid).unwrap();

    let error = ConnectionService::open(&bindings)
        .err()
        .expect("reject invalid affinity");
    assert!(format!("{error:#}").contains("affinity.json"));
    let store = store::ConnectionStore::root_for(&metadata).unwrap();
    assert!(!store.is_initialized());
    assert!(metadata.is_file());
    assert_eq!(std::fs::read_to_string(&source).unwrap(), invalid);
}
