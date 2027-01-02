//! Pool capture and admission preserve the mounted routing rules.

use super::*;
use crate::{PoolCandidate, PoolFile};

fn pool_for(account: &str, strategy: &str) -> PoolFile {
    PoolFile {
        version: 1,
        id: "coding".into(),
        strategy: strategy.into(),
        candidates: vec![PoolCandidate {
            account: account.into(),
            model: "gpt-5.4".into(),
            reasoning_effort: None,
        }],
        cross_model_fallback: false,
    }
}

#[test]
fn create_pool_rejects_duplicate_without_overwriting_it() {
    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let store = store::ConnectionStore::root_for(&bindings.metadata_path).unwrap();
    let first = pool_for("primary", "ordered");
    bindings.create_pool(first.clone()).unwrap();
    let error = bindings
        .create_pool(pool_for("backup", "quota_aware"))
        .unwrap_err();
    assert_eq!(error.to_string(), "Routing pool `coding` already exists");
    assert_eq!(store.read_pools().unwrap()["coding"], first);
}

#[test]
fn concurrent_pool_creation_persists_only_the_winning_payload() {
    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let store = store::ConnectionStore::root_for(&bindings.metadata_path).unwrap();
    let barrier = std::sync::Barrier::new(2);
    let [(primary, first_result), (backup, second_result)] = std::thread::scope(|scope| {
        let create = |pool: PoolFile| {
            let (bindings, barrier) = (&bindings, &barrier);
            scope.spawn(move || {
                barrier.wait();
                let result = bindings.create_pool(pool.clone());
                (pool, result)
            })
        };
        let first = create(pool_for("primary", "ordered"));
        let second = create(pool_for("backup", "quota_aware"));
        [first.join().unwrap(), second.join().unwrap()]
    });

    let (winner, duplicate) = match (first_result, second_result) {
        (Ok(()), Err(error)) => (primary, error),
        (Err(error), Ok(())) => (backup, error),
        results => panic!("expected one successful create, got {results:?}"),
    };
    assert_eq!(
        duplicate.to_string(),
        "Routing pool `coding` already exists"
    );
    assert_eq!(store.read_pools().unwrap()["coding"], winner);
}

#[tokio::test]
async fn default_pool_capture_is_exact_and_withholding_does_not_use_the_launch_profile() {
    use crate::RoleTarget;
    use crate::connection::roles::RoleMounts;
    use alan_kernel::{Access, LiveNamespace, Namespace};

    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let service = ConnectionService::open(&bindings).unwrap();
    let mut connections = service.metadata();
    connections.profiles.insert("legacy".into(), profile());
    connections.profiles.insert("routed".into(), profile());
    connections.credentials.insert(
        "openai-main".into(),
        crate::connection_profile::ConnectionCredential {
            kind: crate::connection_profile::CredentialKind::SecretString,
            provider_family: ProviderId::OpenAiResponses,
            label: "test credential".into(),
            backend: "host_credential_store".into(),
        },
    );
    service
        .apply(ConnectionCommand::ReplaceMetadata {
            expected: service.metadata().fingerprint().unwrap(),
            connections,
        })
        .await
        .unwrap();

    let pool = |account| pool_for(account, "ordered");
    let mut invalid = pool("routed");
    invalid.candidates.clear();
    assert!(bindings.upsert_pool(invalid).is_err());
    for strategy in ["invalid", "round_robin"] {
        let mut invalid = pool("routed");
        invalid.strategy = strategy.into();
        assert!(bindings.upsert_pool(invalid).is_err());
    }
    let mut calibrated = pool("routed");
    calibrated.strategy = "calibrated_first".into();
    bindings.upsert_pool(calibrated.clone()).unwrap();
    let store = service.store.as_ref().unwrap();
    assert_eq!(store.read_pools().unwrap()["coding"], calibrated);
    bindings
        .set_role("default", Some(RoleTarget::new("pools/coding")))
        .unwrap();
    assert!(
        bindings
            .remove_pool("coding")
            .unwrap_err()
            .to_string()
            .contains("default")
    );
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    service
        .attach_callable_registry(
            llmfs.clone(),
            Arc::new(TestLlmClientFactory::default()),
            Config::default(),
            None,
        )
        .await
        .unwrap();

    let namespace = LiveNamespace::new(Namespace::new());
    namespace.mount(
        "/mnt/llm",
        InProcessTransport::new(llmfs.clone()),
        Access::ReadWrite,
    );
    let mounts = RoleMounts::root(llmfs.clone(), &service.role_bindings());
    mounts.mount(&namespace);
    let mut authority = ProcessConnection {
        service: service.clone(),
        profile: "legacy".into(),
        namespace: namespace.clone(),
        role_mounts: Some(Arc::new(std::sync::Mutex::new(mounts))),
        evaluator: None,
        guardian_profile: None,
        smart_evaluator_profile: None,
        allow_profile_switch: true,
        persist_profile_switch: true,
        selected_profile: std::sync::Mutex::new(None),
    };
    let initial = authority.capture_initial().await.unwrap().unwrap();
    let admitted = authority
        .capture_admitted(Some(&initial))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(admitted.identity.profile, "coding");
    assert_eq!(admitted.identity.provider, "pool");
    assert_eq!(admitted.connection, "/mnt/llm/default");
    assert_eq!(
        authority
            .restore(&admitted.identity)
            .await
            .unwrap()
            .identity,
        admitted.identity
    );

    bindings.upsert_pool(pool("legacy")).unwrap();
    let new = authority
        .capture_admitted(Some(&initial))
        .await
        .unwrap()
        .unwrap();
    assert_ne!(new.identity.revision, admitted.identity.revision);
    let admitted_shell = Shell::new(admitted.root);
    let rules: serde_json::Value =
        serde_json::from_slice(&admitted_shell.cat("/mnt/llm/default/rules").await.unwrap())
            .unwrap();
    assert_eq!(rules["strategy"], "calibrated_first");
    assert_eq!(rules["candidates"][0]["account"], "routed");
    assert!(authority.restore(&admitted.identity).await.is_err());

    bindings.set_role("default", None).unwrap();
    assert!(bindings.remove_pool("coding").unwrap());
    assert!(!bindings.remove_pool("coding").unwrap());
    let withheld = RoleMounts::root(llmfs, &service.role_bindings());
    withheld.mount(&namespace);
    authority.role_mounts = Some(Arc::new(std::sync::Mutex::new(withheld)));
    assert!(
        authority
            .capture_admitted(Some(&new))
            .await
            .unwrap()
            .is_none()
    );
    assert!(authority.restore(&new.identity).await.is_err());
    assert!(authority.capture(Some("gpt-5.4")).await.is_err());
}

#[tokio::test]
async fn catalog_preserves_healthy_profiles_when_primary_profile_is_unpublished() {
    use alan_agent_engine::runtime::model_binding::ConnectionAuthority;
    use alan_kernel::{LiveNamespace, Namespace};

    let service = ConnectionService::ephemeral().unwrap();
    let mut connections = service.metadata();
    connections.profiles.insert("healthy".into(), profile());
    connections.credentials.insert(
        "openai-main".into(),
        crate::connection_profile::ConnectionCredential {
            kind: crate::connection_profile::CredentialKind::SecretString,
            provider_family: ProviderId::OpenAiResponses,
            label: "test credential".into(),
            backend: "host_credential_store".into(),
        },
    );
    service
        .apply(ConnectionCommand::ReplaceMetadata {
            expected: service.metadata().fingerprint().unwrap(),
            connections,
        })
        .await
        .unwrap();
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    service
        .attach_callable_registry(
            llmfs,
            Arc::new(TestLlmClientFactory::default()),
            Config::default(),
            None,
        )
        .await
        .unwrap();

    let locked = ProcessConnection {
        service: service.clone(),
        profile: "missing-primary".into(),
        namespace: LiveNamespace::new(Namespace::new()),
        role_mounts: None,
        evaluator: None,
        guardian_profile: None,
        smart_evaluator_profile: None,
        allow_profile_switch: false,
        persist_profile_switch: false,
        selected_profile: std::sync::Mutex::new(None),
    };
    assert!(locked.catalog().await.is_err());

    let switchable = ProcessConnection {
        service,
        profile: "missing-primary".into(),
        namespace: LiveNamespace::new(Namespace::new()),
        role_mounts: None,
        evaluator: None,
        guardian_profile: None,
        smart_evaluator_profile: None,
        allow_profile_switch: true,
        persist_profile_switch: true,
        selected_profile: std::sync::Mutex::new(None),
    };
    let catalog = switchable.catalog().await.unwrap();
    assert_eq!(catalog["models"], serde_json::json!([]));
    let profiles = catalog["profiles"].as_array().unwrap();
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0]["profile"], "healthy");
}

#[tokio::test]
async fn root_can_switch_into_and_out_of_pools_and_child_processes_cannot() {
    use crate::RoleTarget;
    use crate::connection::roles::RoleMounts;
    use alan_agent_engine::runtime::model_binding::ConnectionAuthority;
    use alan_kernel::{Access, LiveNamespace, Namespace};

    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let service = ConnectionService::open(&bindings).unwrap();
    let mut connections = service.metadata();
    connections.profiles.insert("legacy".into(), profile());
    connections.profiles.insert("routed".into(), profile());
    connections.credentials.insert(
        "openai-main".into(),
        crate::connection_profile::ConnectionCredential {
            kind: crate::connection_profile::CredentialKind::SecretString,
            provider_family: ProviderId::OpenAiResponses,
            label: "test credential".into(),
            backend: "host_credential_store".into(),
        },
    );
    connections.default_profile = Some("legacy".into());
    service
        .apply(ConnectionCommand::ReplaceMetadata {
            expected: service.metadata().fingerprint().unwrap(),
            connections,
        })
        .await
        .unwrap();
    bindings
        .upsert_pool(pool_for("routed", "quota_aware"))
        .unwrap();
    bindings
        .set_role(
            "default",
            Some(RoleTarget::account_call("legacy", "gpt-5.4")),
        )
        .unwrap();

    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    service
        .attach_callable_registry(
            llmfs.clone(),
            Arc::new(TestLlmClientFactory::default()),
            Config::default(),
            None,
        )
        .await
        .unwrap();

    let namespace = LiveNamespace::new(Namespace::new());
    namespace.mount(
        "/mnt/llm",
        InProcessTransport::new(llmfs.clone()),
        Access::ReadWrite,
    );
    let root_mounts = RoleMounts::root(llmfs.clone(), &service.role_bindings());
    root_mounts.mount(&namespace);

    let root = ProcessConnection {
        service: service.clone(),
        profile: "legacy".into(),
        namespace: namespace.clone(),
        role_mounts: Some(Arc::new(std::sync::Mutex::new(root_mounts))),
        evaluator: None,
        guardian_profile: None,
        smart_evaluator_profile: None,
        allow_profile_switch: true,
        persist_profile_switch: true,
        selected_profile: std::sync::Mutex::new(None),
    };
    let child_mounts = RoleMounts::root(llmfs.clone(), &service.role_bindings());
    let child_ns = LiveNamespace::new(Namespace::new());
    child_ns.mount(
        "/mnt/llm",
        InProcessTransport::new(llmfs.clone()),
        Access::ReadWrite,
    );
    child_mounts.mount(&child_ns);
    let child = ProcessConnection {
        service: service.clone(),
        profile: "legacy".into(),
        namespace: child_ns,
        role_mounts: Some(Arc::new(std::sync::Mutex::new(child_mounts))),
        evaluator: None,
        guardian_profile: None,
        smart_evaluator_profile: None,
        allow_profile_switch: false,
        persist_profile_switch: false,
        selected_profile: std::sync::Mutex::new(None),
    };

    // Catalog exposes pools only when allow_profile_switch is enabled.
    let root_cat = root.catalog().await.unwrap();
    assert_eq!(root_cat["pools"][0]["pool"], "coding");
    assert_eq!(root_cat["pools"][0]["strategy"], "quota_aware");
    assert_eq!(
        child.catalog().await.unwrap()["pools"],
        serde_json::Value::Null
    );

    // Child process cannot switch into a pool.
    assert!(child.capture(Some("pools/coding")).await.is_err());

    // Root switches into pools/coding and persists roles.toml.
    let mut captured_pool = root.capture(Some("pools/coding")).await.unwrap();
    assert_eq!(captured_pool.identity.profile, "coding");
    assert_eq!(captured_pool.identity.provider, "pool");
    // A chat may capture and recover this pool without changing the default.
    let restored = root.restore(&captured_pool.identity).await.unwrap();
    assert_eq!(restored.identity, captured_pool.identity);
    assert!(child.restore(&captured_pool.identity).await.is_err());
    assert_eq!(
        bindings.read_roles().unwrap().default.unwrap().target,
        "accounts/legacy/call/gpt-5.4"
    );
    root.persist_selection(&mut captured_pool).await;
    assert_eq!(
        bindings.read_roles().unwrap().default.unwrap().target,
        "pools/coding"
    );

    // Child bound to a pool still cannot switch away from it.
    let bound_child_mounts = RoleMounts::root(llmfs, &service.role_bindings());
    let bound_child_ns = LiveNamespace::new(Namespace::new());
    bound_child_ns.mount(
        "/mnt/llm",
        InProcessTransport::new(service.shared_llmfs().await.unwrap()),
        Access::ReadWrite,
    );
    bound_child_mounts.mount(&bound_child_ns);
    let bound_child = ProcessConnection {
        service: service.clone(),
        profile: "legacy".into(),
        namespace: bound_child_ns,
        role_mounts: Some(Arc::new(std::sync::Mutex::new(bound_child_mounts))),
        evaluator: None,
        guardian_profile: None,
        smart_evaluator_profile: None,
        allow_profile_switch: false,
        persist_profile_switch: false,
        selected_profile: std::sync::Mutex::new(None),
    };
    assert!(bound_child.capture(Some("legacy::gpt-5.4")).await.is_err());

    // Root switches back out of the pool to an account::model target and persists roles.toml.
    let mut captured_account = root.capture(Some("legacy::gpt-5.4")).await.unwrap();
    assert_eq!(captured_account.identity.profile, "legacy");
    assert_ne!(captured_account.identity.provider, "pool");
    root.persist_selection(&mut captured_account).await;
    assert_eq!(
        bindings.read_roles().unwrap().default.unwrap().target,
        "accounts/legacy/call/gpt-5.4"
    );

    // Losing the unrelated default must not orphan either explicit input target.
    let direct = root.capture(Some("routed::gpt-5.4")).await.unwrap();
    let llmfs = service.shared_llmfs().await.unwrap();
    assert!(llmfs.unregister_account("legacy"));
    assert!(root.capture_initial().await.unwrap().is_none());
    assert!(root.capture(Some("gpt-5.4")).await.is_err());
    assert_eq!(
        root.restore(&direct.identity).await.unwrap().identity,
        direct.identity
    );
    assert_eq!(
        root.restore(&captured_pool.identity)
            .await
            .unwrap()
            .identity,
        captured_pool.identity
    );
    assert!(child.restore(&captured_pool.identity).await.is_err());
}

#[tokio::test]
async fn default_role_effort_propagates_to_captured_callable_config() {
    use crate::RoleTarget;
    use crate::connection::roles::RoleMounts;
    use alan_kernel::{Access, LiveNamespace, Namespace};

    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let service = ConnectionService::open(&bindings).unwrap();
    let mut connections = service.metadata();
    connections.profiles.insert("routed".into(), profile());
    connections.credentials.insert(
        "openai-main".into(),
        crate::connection_profile::ConnectionCredential {
            kind: crate::connection_profile::CredentialKind::SecretString,
            provider_family: ProviderId::OpenAiResponses,
            label: "test credential".into(),
            backend: "host_credential_store".into(),
        },
    );
    service
        .apply(ConnectionCommand::ReplaceMetadata {
            expected: service.metadata().fingerprint().unwrap(),
            connections,
        })
        .await
        .unwrap();
    bindings
        .set_role(
            "default",
            Some(
                RoleTarget::new("accounts/routed/call/gpt-5.4")
                    .with_reasoning_effort(Some(alan_llm::ReasoningEffort::High)),
            ),
        )
        .unwrap();
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    service
        .attach_callable_registry(
            llmfs.clone(),
            Arc::new(TestLlmClientFactory::default()),
            Config::default(),
            None,
        )
        .await
        .unwrap();
    let namespace = LiveNamespace::new(Namespace::new());
    namespace.mount(
        "/mnt/llm",
        InProcessTransport::new(llmfs.clone()),
        Access::ReadWrite,
    );
    let mounts = RoleMounts::root(llmfs, &service.role_bindings());
    mounts.mount(&namespace);
    let authority = ProcessConnection {
        service,
        profile: "routed".into(),
        namespace,
        role_mounts: Some(Arc::new(std::sync::Mutex::new(mounts))),
        evaluator: None,
        guardian_profile: None,
        smart_evaluator_profile: None,
        allow_profile_switch: true,
        persist_profile_switch: true,
        selected_profile: std::sync::Mutex::new(None),
    };
    let captured = authority.capture_initial().await.unwrap().unwrap();
    assert_eq!(
        captured.config.model_reasoning_effort,
        Some(alan_llm::ReasoningEffort::High)
    );

    // Pool targets must NOT promote candidate[0].reasoning_effort into pool-wide config.
    let mixed_pool = PoolFile {
        version: 1,
        id: "mixed".into(),
        strategy: "ordered".into(),
        candidates: vec![PoolCandidate {
            account: "routed".into(),
            model: "gpt-5.4".into(),
            reasoning_effort: Some(alan_llm::ReasoningEffort::High),
        }],
        cross_model_fallback: true,
    };
    bindings.upsert_pool(mixed_pool).unwrap();
    bindings
        .set_role("default", Some(RoleTarget::new("pools/mixed")))
        .unwrap();
    authority.service.reload_connections().await.unwrap();
    let captured_pool = authority.capture_initial().await.unwrap().unwrap();
    assert_eq!(captured_pool.identity.provider, "pool");
    assert_eq!(captured_pool.config.model_reasoning_effort, None);
}

#[tokio::test]
async fn connection_reload_keeps_child_default_role_effort_isolated() {
    use crate::RoleTarget;
    use crate::connection::roles::RoleMounts;
    use alan_kernel::{Access, LiveNamespace, Namespace};

    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let service = ConnectionService::open(&bindings).unwrap();
    let mut connections = service.metadata();
    connections.profiles.insert("routed".into(), profile());
    connections.credentials.insert(
        "openai-main".into(),
        crate::connection_profile::ConnectionCredential {
            kind: crate::connection_profile::CredentialKind::SecretString,
            provider_family: ProviderId::OpenAiResponses,
            label: "test credential".into(),
            backend: "host_credential_store".into(),
        },
    );
    service
        .apply(ConnectionCommand::ReplaceMetadata {
            expected: service.metadata().fingerprint().unwrap(),
            connections,
        })
        .await
        .unwrap();
    bindings
        .set_role(
            "default",
            Some(
                RoleTarget::new("accounts/routed/call/gpt-5.4")
                    .with_reasoning_effort(Some(alan_llm::ReasoningEffort::Low)),
            ),
        )
        .unwrap();
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    service
        .attach_callable_registry(
            llmfs.clone(),
            Arc::new(TestLlmClientFactory::default()),
            Config::default(),
            None,
        )
        .await
        .unwrap();
    let root_namespace = LiveNamespace::new(Namespace::new());
    root_namespace.mount(
        "/mnt/llm",
        InProcessTransport::new(llmfs.clone()),
        Access::ReadWrite,
    );
    let root_mounts = RoleMounts::root(llmfs, &service.role_bindings());
    root_mounts.mount(&root_namespace);
    let child_mounts = root_mounts.narrow(&root_namespace.snapshot());
    let child_namespace = LiveNamespace::new(root_namespace.snapshot());
    let root = ProcessConnection {
        service: service.clone(),
        profile: "routed".into(),
        namespace: root_namespace,
        role_mounts: Some(Arc::new(std::sync::Mutex::new(root_mounts))),
        evaluator: None,
        guardian_profile: None,
        smart_evaluator_profile: None,
        allow_profile_switch: true,
        persist_profile_switch: true,
        selected_profile: std::sync::Mutex::new(None),
    };
    let child = ProcessConnection {
        service,
        profile: "routed".into(),
        namespace: child_namespace,
        role_mounts: Some(Arc::new(std::sync::Mutex::new(child_mounts))),
        evaluator: None,
        guardian_profile: None,
        smart_evaluator_profile: None,
        allow_profile_switch: false,
        persist_profile_switch: false,
        selected_profile: std::sync::Mutex::new(None),
    };

    bindings
        .set_role(
            "default",
            Some(
                RoleTarget::new("accounts/routed/call/gpt-5.4")
                    .with_reasoning_effort(Some(alan_llm::ReasoningEffort::High)),
            ),
        )
        .unwrap();
    root.service.reload_connections().await.unwrap();

    let captured_root = root.capture_initial().await.unwrap().unwrap();
    assert_eq!(
        captured_root.config.model_reasoning_effort,
        Some(alan_llm::ReasoningEffort::High)
    );
    assert!(captured_root.identity.revision.ends_with(":effort=high"));

    let captured_child = child.capture_initial().await.unwrap().unwrap();
    assert_eq!(
        captured_child.config.model_reasoning_effort,
        Some(alan_llm::ReasoningEffort::Low)
    );
    assert!(captured_child.identity.revision.ends_with(":effort=low"));
}

#[tokio::test]
async fn non_role_restore_accepts_legacy_default_account_revisions_and_rejects_tampered_ones() {
    use alan_agent_engine::runtime::model_binding::ConnectionAuthority;
    use alan_kernel::{Access, LiveNamespace, Namespace};

    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let service = ConnectionService::open(&bindings).unwrap();
    let mut connections = service.metadata();
    connections.profiles.insert("pinned".into(), profile());
    connections.profiles.insert("other".into(), profile());
    connections.credentials.insert(
        "openai-main".into(),
        crate::connection_profile::ConnectionCredential {
            kind: crate::connection_profile::CredentialKind::SecretString,
            provider_family: ProviderId::OpenAiResponses,
            label: "test credential".into(),
            backend: "host_credential_store".into(),
        },
    );
    service
        .apply(ConnectionCommand::ReplaceMetadata {
            expected: service.metadata().fingerprint().unwrap(),
            connections,
        })
        .await
        .unwrap();
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    service
        .attach_callable_registry(
            llmfs.clone(),
            Arc::new(TestLlmClientFactory::default()),
            Config::default(),
            None,
        )
        .await
        .unwrap();
    let namespace = LiveNamespace::new(Namespace::new());
    namespace.mount(
        "/mnt/llm",
        InProcessTransport::new(llmfs),
        Access::ReadWrite,
    );
    let pinned = ProcessConnection {
        service,
        profile: "pinned".into(),
        namespace,
        role_mounts: None,
        evaluator: None,
        guardian_profile: None,
        smart_evaluator_profile: None,
        allow_profile_switch: false,
        persist_profile_switch: false,
        selected_profile: std::sync::Mutex::new(None),
    };

    let base = pinned.capture(Some("gpt-5.2")).await.unwrap();

    // Pre-upgrade role-captured identity (`default-account:<rev>`) restores cleanly.
    let mut legacy_plain = base.identity.clone();
    legacy_plain.revision = format!("default-account:{}", base.identity.revision);
    let restored_plain = pinned.restore(&legacy_plain).await.unwrap();
    assert_eq!(restored_plain.identity, legacy_plain);
    assert_eq!(restored_plain.config.effective_model(), "gpt-5.2");

    // Pre-upgrade role-captured identity with `:effort=high` restores and preserves effort.
    let mut legacy_effort = base.identity.clone();
    legacy_effort.revision = format!("default-account:{}:effort=high", base.identity.revision);
    let restored_effort = pinned.restore(&legacy_effort).await.unwrap();
    assert_eq!(restored_effort.identity, legacy_effort);
    assert_eq!(
        restored_effort.config.model_reasoning_effort,
        Some(alan_llm::ReasoningEffort::High)
    );

    // Invalid effort suffix, tampered revision, and cross-profile identities must fail closed.
    let mut bogus_effort = base.identity.clone();
    bogus_effort.revision = format!("default-account:{}:effort=bogus", base.identity.revision);
    assert!(pinned.restore(&bogus_effort).await.is_err());

    let mut tampered = legacy_plain.clone();
    tampered.revision.push_str("tampered");
    assert!(pinned.restore(&tampered).await.is_err());

    let mut cross_profile = legacy_plain;
    cross_profile.profile = "other".into();
    assert!(pinned.restore(&cross_profile).await.is_err());
}

#[tokio::test]
async fn pinned_parent_preserves_child_withheld_or_read_only_generation_role_across_reloads() {
    use alan_agent_engine::runtime::model_binding::ConnectionAuthority;
    use alan_kernel::{Access, LiveNamespace, Namespace};

    const ROLE: &str = "/mnt/llm/default";
    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let service = ConnectionService::open(&bindings).unwrap();
    let mut connections = service.metadata();
    connections
        .profiles
        .insert("default-profile".into(), profile());
    connections.profiles.insert("pinned".into(), profile());
    connections.default_profile = Some("default-profile".into());
    connections.credentials.insert(
        "openai-main".into(),
        crate::connection_profile::ConnectionCredential {
            kind: crate::connection_profile::CredentialKind::SecretString,
            provider_family: ProviderId::OpenAiResponses,
            label: "test credential".into(),
            backend: "host_credential_store".into(),
        },
    );
    service
        .apply(ConnectionCommand::ReplaceMetadata {
            expected: service.metadata().fingerprint().unwrap(),
            connections,
        })
        .await
        .unwrap();
    bindings
        .set_role(
            "default",
            Some(store::RoleTarget::account_call(
                "default-profile",
                "gpt-5.4",
            )),
        )
        .unwrap();
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    service
        .attach_callable_registry(
            llmfs.clone(),
            Arc::new(TestLlmClientFactory::default()),
            Config::default(),
            None,
        )
        .await
        .unwrap();
    service.refresh().await.unwrap();

    let parent_mounts = service.root_role_mounts(llmfs.clone(), Some("pinned"));
    assert_eq!(
        parent_mounts.default_target(),
        Some("accounts/pinned/call/gpt-5.4")
    );
    let parent_ns = LiveNamespace::new(Namespace::new());
    parent_ns.mount(
        "/mnt/llm",
        InProcessTransport::new(llmfs.clone()),
        Access::ReadWrite,
    );
    parent_mounts.mount(&parent_ns);

    // 1. Child with `/mnt/llm/default` omitted fails closed across reloads.
    let omitted_ns = Namespace::new();
    let omitted_roles = parent_mounts.narrow(&omitted_ns);
    assert!(omitted_roles.default_target().is_none());
    let omitted_live = LiveNamespace::new(omitted_ns);
    omitted_live.mount(
        "/mnt/llm",
        InProcessTransport::new(llmfs.clone()),
        Access::ReadWrite,
    );
    omitted_roles.mount(&omitted_live);
    let omitted_child = ProcessConnection {
        service: service.clone(),
        profile: "pinned".into(),
        namespace: omitted_live,
        role_mounts: Some(Arc::new(std::sync::Mutex::new(omitted_roles))),
        evaluator: None,
        guardian_profile: None,
        smart_evaluator_profile: None,
        allow_profile_switch: false,
        persist_profile_switch: false,
        selected_profile: std::sync::Mutex::new(None),
    };

    // 2. Child with `/mnt/llm/default` narrowed to ReadOnly also fails closed across reloads.
    let ro_ns = parent_ns
        .snapshot()
        .project_mounts([
            ("/mnt/llm", "/mnt/llm", Access::ReadWrite),
            (ROLE, ROLE, Access::ReadOnly),
        ])
        .unwrap();
    let ro_roles = parent_mounts.narrow(&ro_ns);
    assert!(ro_roles.default_target().is_none());
    let ro_live = LiveNamespace::new(ro_ns);
    ro_roles.mount(&ro_live);
    let ro_child = ProcessConnection {
        service: service.clone(),
        profile: "pinned".into(),
        namespace: ro_live,
        role_mounts: Some(Arc::new(std::sync::Mutex::new(ro_roles))),
        evaluator: None,
        guardian_profile: None,
        smart_evaluator_profile: None,
        allow_profile_switch: false,
        persist_profile_switch: false,
        selected_profile: std::sync::Mutex::new(None),
    };

    service.reload_connections().await.unwrap();

    for (label, child, expect_role_absent) in [
        ("omitted", &omitted_child, true),
        ("read-only", &ro_child, false),
    ] {
        assert!(
            child.capture_initial().await.unwrap().is_none(),
            "{label} child must have no initial generation callable"
        );
        assert!(
            child.capture(Some("pinned::gpt-5.2")).await.is_err(),
            "{label} child must reject pinned profile selection"
        );
        assert!(
            child
                .capture(Some("default-profile::gpt-5.4"))
                .await
                .is_err(),
            "{label} child must reject roles.toml default profile selection"
        );
        if expect_role_absent {
            assert!(child.namespace.snapshot().union_at(ROLE).is_empty());
        } else {
            assert_eq!(
                child.namespace.snapshot().resolve(ROLE).unwrap().access,
                Access::ReadOnly
            );
        }
    }
}
