use super::store::{CooldownRecord, RoutingStore};
use super::*;
use alan_service_manager::{AffinityDoc, ConnectionProfile, PoolAffinityDoc, PoolCandidate};
use std::collections::BTreeMap;

fn profile(provider: alan_agent_engine::LlmProvider) -> ConnectionProfile {
    let now = chrono::Utc::now();
    ConnectionProfile {
        provider,
        label: None,
        credential_id: None,
        created_at: now,
        updated_at: now,
        source: "managed".to_string(),
        settings: std::collections::BTreeMap::new(),
    }
}

fn fixture() -> (tempfile::TempDir, RoutingStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = RoutingStore::at(dir.path().join("connections"));
    std::fs::create_dir_all(store.accounts_dir()).unwrap();
    std::fs::create_dir_all(store.pools_dir()).unwrap();
    (dir, store)
}

#[test]
fn roles_document_round_trips_and_rejects_unknown_roles() {
    let (_dir, store) = fixture();
    std::fs::write(store.root.join("roles.toml"), "version = 1\n").unwrap();
    store
        .set_role(
            "system1",
            Some(RoleTarget {
                target: "pools/coding".into(),
                reasoning_effort: None,
            }),
        )
        .unwrap();
    store
        .set_role(
            "default",
            Some(RoleTarget {
                target: "pools/other".into(),
                reasoning_effort: None,
            }),
        )
        .unwrap();
    store.set_role("default", None).unwrap();
    let loaded = store.read_roles().unwrap();
    assert_eq!(loaded.system1.unwrap().target, "pools/coding");
    assert!(loaded.default.is_none());
    assert!(store.set_role("unknown", None).is_err());
}

#[test]
fn affinity_document_persists_pin_and_sticky() {
    let (_dir, store) = fixture();
    let mut affinity = AffinityDoc {
        version: 1,
        ..Default::default()
    };
    affinity.pools.insert(
        "coding".into(),
        PoolAffinityDoc {
            pin: Some("acc1".into()),
            sticky: Some("acc2".into()),
            updated_by: Some("alan pool pin".into()),
        },
    );
    store.edit_affinity(|stored| *stored = affinity).unwrap();
    let text = std::fs::read_to_string(store.affinity_path()).unwrap();
    assert!(text.contains("\"pin\": \"acc1\""));
    assert!(text.contains("\"pools\""));
    let loaded = store.read_affinity();
    assert_eq!(loaded.pools["coding"].pin.as_deref(), Some("acc1"));
    assert_eq!(loaded.pools["coding"].sticky.as_deref(), Some("acc2"));
}

#[test]
fn role_target_requires_existing_account_or_pool_shape() {
    let (_dir, store) = fixture();
    std::fs::write(
        store.accounts_dir().join("acc1.toml"),
        toml::to_string_pretty(&store::AccountDoc {
            version: 1,
            id: "acc1".into(),
            profile: profile(alan_agent_engine::LlmProvider::OpenAiResponses),
            credential: None,
        })
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        store.pools_dir().join("coding.toml"),
        toml::to_string_pretty(&PoolFile {
            version: 1,
            id: "coding".into(),
            strategy: "ordered".into(),
            candidates: vec![PoolCandidate {
                account: "acc1".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            }],
            cross_model_fallback: false,
        })
        .unwrap(),
    )
    .unwrap();

    assert!(validate_role_target(&store, "accounts/acc1/call/gpt-5.4").is_ok());
    let raw = "accounts/acc1/call/vendor/model%2F";
    let canonical = validate_role_target(&store, raw).unwrap();
    assert_eq!(canonical, "accounts/acc1/call/vendor%2Fmodel%252F");
    assert_eq!(validate_role_target(&store, &canonical).unwrap(), canonical);
    assert!(validate_role_target(&store, "pools/coding").is_ok());
    assert!(validate_role_target(&store, "accounts/missing/call/gpt-5.4").is_err());
    assert!(validate_role_target(&store, "pools/missing").is_err());
    assert!(validate_role_target(&store, "accounts/acc1").is_err());
    assert!(validate_role_target(&store, "pools/coding/extra").is_err());
    assert!(validate_role_target(&store, "profiles/acc1").is_err());
}

#[test]
fn cooldown_records_round_trip_and_select_known_ids() {
    let (_dir, store) = fixture();
    let mut records = store::CooldownRecords::new();
    records.insert(
        "acc1".into(),
        CooldownRecord {
            kind: "rate_limited".into(),
            until_unix: 1_900_000_000,
            reason: "429".into(),
        },
    );
    store.write_cooldowns(&records).unwrap();
    let loaded = store.read_cooldowns();
    assert_eq!(loaded["acc1"].kind, "rate_limited");
    assert_eq!(
        selected_ids(None, loaded.keys().cloned().collect()),
        vec!["acc1"]
    );
    assert_eq!(selected_ids(Some("acc2".into()), Vec::new()), vec!["acc2"]);
}

#[test]
fn malformed_account_documents_are_skipped_not_fatal() {
    let (_dir, store) = fixture();
    std::fs::write(store.accounts_dir().join("broken.toml"), "not toml").unwrap();
    std::fs::write(
        store.accounts_dir().join("acc1.toml"),
        toml::to_string_pretty(&store::AccountDoc {
            version: 1,
            id: "acc1".into(),
            profile: profile(alan_agent_engine::LlmProvider::OpenRouter),
            credential: None,
        })
        .unwrap(),
    )
    .unwrap();
    let accounts = store.read_accounts().unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].id, "acc1");
}

#[test]
fn quota_fields_keep_unknown_values_and_format_small_reported_balances() {
    let unknown = serde_json::json!({
        "availability": "unknown",
        "windows": [],
        "balance": {"kind": "unknown"}
    });
    assert_eq!(quota_list_fields(None), "quota=unknown");
    assert_eq!(
        quota_list_fields(Some(&unknown)),
        "quota=unknown | balance=unknown"
    );
    let reported = serde_json::json!({
        "availability": "reported",
        "windows": [
            {"id": "weekly", "unit": "percent", "limit": 100, "used": 20},
            {"id": "monthly", "unit": "tokens"}
        ],
        "balance": {"kind": "reported", "amount": 0.004, "currency": "USD"}
    });
    assert_eq!(quota_balance(&reported).as_deref(), Some("$0.004 USD"));
    assert_eq!(
        quota_list_fields(Some(&reported)),
        "quota=reported | balance=$0.004 USD | windows=weekly 80 percent, monthly unknown tokens"
    );
}

#[test]
fn removing_opencode_account_removes_only_its_unshared_managed_grant() {
    use alan_auth::{AuthStorage, StoredOpencodeAuth};
    use alan_service_manager::{ConnectionCredential, ConnectionsFile, default_credential_backend};

    let dir = tempfile::tempdir().unwrap();
    let store = RoutingStore::at(dir.path().join("connections"));
    let provider = LlmProvider::OpenAiChatCompletionsCompatible;
    let kind = CredentialKind::ManagedOauth;
    let grant = StoredOpencodeAuth {
        access_token: "access-test".into(),
        refresh_token: "refresh-test".into(),
        expires_at: None,
        client_id: "opencode-cli".into(),
        console_url: "https://opencode.ai/console".into(),
        org_id: None,
        email: None,
        last_refresh_at: None,
    };
    let host = alan_os_host::HostStorePaths::from_root(dir.path().join("host").as_path()).unwrap();
    let auth = AuthStorage::new(host.managed_auth.clone()).unwrap();
    let mut metadata = ConnectionsFile::default();
    for (id, slot) in [
        ("go-main", "go-grant"),
        ("go-shared", "go-grant"),
        ("go-other", "other-grant"),
    ] {
        let mut account = profile(provider);
        account.credential_id = Some(slot.into());
        account.settings = BTreeMap::from([
            ("preset".into(), "opencode_go".into()),
            ("base_url".into(), "https://opencode.ai/zen/go/v1".into()),
            ("model".into(), "kimi-k3".into()),
        ]);
        metadata.profiles.insert(id.into(), account);
        metadata.credentials.insert(
            slot.into(),
            ConnectionCredential {
                kind,
                provider_family: provider,
                label: "OpenCode OAuth".into(),
                backend: default_credential_backend(kind).into(),
            },
        );
        auth.upsert_opencode_auth(slot, grant.clone()).unwrap();
    }
    alan_service_manager::ConnectionService::open(&store.bindings).unwrap();
    metadata
        .save_to_path(&store.bindings.metadata_path)
        .unwrap();

    assert!(!remove_account(&store, &host, "go-main").unwrap());
    assert_eq!(auth.opencode_auth("go-grant").unwrap(), Some(grant.clone()));
    assert!(remove_account(&store, &host, "go-shared").unwrap());
    assert_eq!(auth.opencode_auth("go-grant").unwrap(), None);
    assert_eq!(auth.opencode_auth("other-grant").unwrap(), Some(grant));
}

#[test]
fn account_credential_state_reports_none_for_no_auth_endpoints() {
    use alan_agent_engine::LlmProvider;
    let mut local = profile(LlmProvider::OpenAiChatCompletionsCompatible);
    local
        .settings
        .insert("base_url".into(), "http://127.0.0.1:11434/v1".into());
    assert_eq!(credential_state(&local), "none");

    let mut remote = profile(LlmProvider::OpenAiChatCompletionsCompatible);
    remote
        .settings
        .insert("base_url".into(), "https://api.example.com/v1".into());
    assert_eq!(credential_state(&remote), "unset");

    remote.credential_id = Some("remote".into());
    assert_eq!(credential_state(&remote), "configured");

    let mut vertex = profile(LlmProvider::GoogleGeminiGenerateContent);
    assert_eq!(
        crate::cli::custom_endpoint::credential_state_with_adc(&vertex, true),
        "configured"
    );
    assert_eq!(
        crate::cli::custom_endpoint::credential_state_with_adc(&vertex, false),
        "unset"
    );
    vertex
        .settings
        .insert("base_url".into(), "https://proxy.example.com/v1".into());
    assert_eq!(
        crate::cli::custom_endpoint::credential_state_with_adc(&vertex, true),
        "unset"
    );
}
