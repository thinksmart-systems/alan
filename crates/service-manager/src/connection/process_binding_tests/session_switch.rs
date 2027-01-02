//! Interactive secondary sessions can switch profiles/pools without mutating global defaults.

use super::*;
use crate::connection::roles::RoleMounts;
use crate::connection::store::RoleTarget;
use crate::{PoolCandidate, PoolFile};
use alan_kernel::{Access, LiveNamespace, Namespace};

fn build_profile(model: &str, cred: &str) -> ConnectionProfile {
    let mut prof = profile();
    prof.provider = ProviderId::OpenAiResponses;
    prof.credential_id = Some(cred.into());
    prof.settings = BTreeMap::from([
        ("base_url".into(), "https://api.openai.com/v1".into()),
        ("model".into(), model.into()),
    ]);
    prof
}

fn make_connection(
    service: &Arc<ConnectionService>,
    llmfs: &Arc<alan_llmfs::LlmFs>,
    profile_id: &str,
    allow_profile_switch: bool,
    persist_profile_switch: bool,
) -> ProcessConnection {
    let namespace = LiveNamespace::new(Namespace::new());
    namespace.mount(
        "/mnt/llm",
        InProcessTransport::new(llmfs.clone()),
        Access::ReadWrite,
    );
    let mounts = RoleMounts::root(llmfs.clone(), &service.role_bindings());
    mounts.mount(&namespace);
    ProcessConnection {
        service: service.clone(),
        profile: profile_id.into(),
        namespace,
        role_mounts: Some(Arc::new(std::sync::Mutex::new(mounts))),
        evaluator: None,
        guardian_profile: None,
        smart_evaluator_profile: None,
        allow_profile_switch,
        persist_profile_switch,
        selected_profile: std::sync::Mutex::new(None),
    }
}

#[tokio::test]
async fn secondary_session_switches_profiles_and_pools_without_persisting_global_defaults() {
    let temp = tempfile::tempdir().unwrap();
    let conn_path = temp.path().join("connections.toml");
    let bindings = ConnectionStoreBindings::new(conn_path.clone()).unwrap();
    let service = ConnectionService::open(&bindings).unwrap();
    let mut connections = service.metadata();
    for (id, model, cred) in [
        ("profile-a", "gpt-5.3-codex", "cred-a"),
        ("profile-b", "gpt-5.4", "cred-b"),
    ] {
        connections.credentials.insert(
            cred.into(),
            crate::connection_profile::ConnectionCredential {
                kind: crate::connection_profile::CredentialKind::SecretString,
                provider_family: ProviderId::OpenAiResponses,
                label: id.into(),
                backend: "host_credential_store".into(),
            },
        );
        connections
            .profiles
            .insert(id.into(), build_profile(model, cred));
    }
    connections.default_profile = Some("profile-a".into());
    service
        .apply(ConnectionCommand::ReplaceMetadata {
            expected: service.metadata().fingerprint().unwrap(),
            connections,
        })
        .await
        .unwrap();

    bindings
        .upsert_pool(PoolFile {
            version: 1,
            id: "coding".into(),
            strategy: "ordered".into(),
            candidates: vec![PoolCandidate {
                account: "profile-b".into(),
                model: "gpt-5.4".into(),
                reasoning_effort: None,
            }],
            cross_model_fallback: false,
        })
        .unwrap();
    bindings
        .set_role(
            "default",
            Some(RoleTarget::account_call("profile-a", "gpt-5.3-codex")),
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

    let root = make_connection(&service, &llmfs, "profile-a", true, true);
    let secondary = make_connection(&service, &llmfs, "profile-a", true, false);
    let restricted = make_connection(&service, &llmfs, "profile-a", false, false);

    // Secondary interactive session sees full profiles and pools catalog; restricted does not.
    let sec_catalog = secondary.catalog().await.unwrap();
    assert!(sec_catalog["profiles"].as_array().unwrap().len() >= 2);
    assert_eq!(sec_catalog["pools"][0]["pool"], "coding");
    let restricted_catalog = restricted.catalog().await.unwrap();
    assert!(restricted_catalog.get("profiles").is_none());
    assert!(restricted_catalog.get("pools").is_none());

    // Secondary interactive session can capture and restore cross-profile selections,
    // including an OpenAI Responses model distinct from the account's configured default.
    let mut switched = secondary.capture(Some("profile-b::gpt-5.2")).await.unwrap();
    assert_eq!(switched.identity.profile, "profile-b");
    assert_eq!(switched.identity.model, "gpt-5.2");
    assert_eq!(
        secondary
            .restore(&switched.identity)
            .await
            .unwrap()
            .identity,
        switched.identity
    );

    // Session-scoped /model persists ONLY to this session's RoleMounts, NEVER global stores.
    secondary.persist_selection(&mut switched).await;
    let secondary_after = secondary.capture_initial().await.unwrap().unwrap();
    assert_eq!(secondary_after.identity.profile, "profile-b");
    assert_eq!(secondary_after.identity.model, "gpt-5.2");
    assert_eq!(
        bindings.read_roles().unwrap().default.unwrap().target,
        "accounts/profile-a/call/gpt-5.3-codex"
    );
    assert_eq!(
        ConnectionsFile::load_from_path(&conn_path)
            .unwrap()
            .0
            .default_profile
            .as_deref(),
        Some("profile-a")
    );
    let root_after = root.capture_initial().await.unwrap().unwrap();
    assert_eq!(root_after.identity.profile, "profile-a");
    assert_eq!(root_after.identity.model, "gpt-5.3-codex");

    // Global connection reload must NOT clobber the secondary session's session-local switch
    // and must reproject its non-default model callable without persisting globally.
    service.reload_connections().await.unwrap();
    let secondary_after_reload = secondary.capture_initial().await.unwrap().unwrap();
    assert_eq!(secondary_after_reload.identity.profile, "profile-b");
    assert_eq!(secondary_after_reload.identity.model, "gpt-5.2");
    assert_eq!(
        bindings.read_roles().unwrap().default.unwrap().target,
        "accounts/profile-a/call/gpt-5.3-codex"
    );

    // Pool selection in secondary session also stays session-local.
    let mut pool_selected = secondary.capture(Some("pools/coding")).await.unwrap();
    assert_eq!(pool_selected.identity.provider, "pool");
    assert_eq!(pool_selected.identity.profile, "coding");
    secondary.persist_selection(&mut pool_selected).await;
    assert_eq!(
        secondary
            .capture_initial()
            .await
            .unwrap()
            .unwrap()
            .identity
            .provider,
        "pool"
    );
    assert_eq!(
        bindings.read_roles().unwrap().default.unwrap().target,
        "accounts/profile-a/call/gpt-5.3-codex"
    );

    // Restricted process (child / external_trigger / connection-locked) fails closed.
    let err = restricted
        .capture(Some("profile-b::gpt-5.4"))
        .await
        .err()
        .expect("restricted account switch must fail");
    assert!(
        err.to_string()
            .contains("profile switch is outside Process authority"),
        "unexpected restricted account switch error: {err:#}"
    );
    let pool_err = restricted
        .capture(Some("pools/coding"))
        .await
        .err()
        .expect("restricted pool switch must fail");
    assert!(
        pool_err
            .to_string()
            .contains("profile switch is outside Process authority"),
        "unexpected restricted pool switch error: {pool_err:#}"
    );
}

#[tokio::test]
async fn unconfigured_secondary_session_adopts_first_login_then_isolates_local_switch() {
    const ROLE: &str = "/mnt/llm/default";
    let temp = tempfile::tempdir().unwrap();
    let conn_path = temp.path().join("connections.toml");
    let bindings = ConnectionStoreBindings::new(conn_path).unwrap();
    let service = ConnectionService::open(&bindings).unwrap();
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

    let secondary = make_connection(&service, &llmfs, "default", true, false);
    let secondary_direct = make_connection(&service, &llmfs, "default", true, false);
    assert!(secondary.capture_initial().await.unwrap().is_none());
    assert!(secondary.namespace.snapshot().union_at(ROLE).is_empty());

    // First login configures profile-a (default) and profile-b; reload lets the unconfigured
    // secondary session adopt the newly configured default generation role.
    let mut connections = service.metadata();
    for (id, model, cred) in [
        ("profile-a", "gpt-5.3-codex", "cred-a"),
        ("profile-b", "gpt-5.4", "cred-b"),
    ] {
        connections.credentials.insert(
            cred.into(),
            crate::connection_profile::ConnectionCredential {
                kind: crate::connection_profile::CredentialKind::SecretString,
                provider_family: ProviderId::OpenAiResponses,
                label: id.into(),
                backend: "host_credential_store".into(),
            },
        );
        connections
            .profiles
            .insert(id.into(), build_profile(model, cred));
    }
    connections.default_profile = Some("profile-a".into());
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
            Some(RoleTarget::account_call("profile-a", "gpt-5.3-codex")),
        )
        .unwrap();
    service.reload_connections().await.unwrap();

    let adopted = secondary.capture_initial().await.unwrap().unwrap();
    assert_eq!(adopted.identity.profile, "profile-a");
    assert_eq!(adopted.identity.model, "gpt-5.3-codex");
    assert!(!secondary.namespace.snapshot().union_at(ROLE).is_empty());

    // An unconfigured secondary session can also go straight to explicit model selection
    // after first login without a prior ordinary turn.
    let direct_selected = secondary_direct
        .capture(Some("profile-b::gpt-5.2"))
        .await
        .unwrap();
    assert_eq!(direct_selected.identity.profile, "profile-b");
    assert_eq!(direct_selected.identity.model, "gpt-5.2");

    // Once the secondary session selects a local model, future reloads preserve it without
    // modifying the global default role.
    let mut selected = secondary.capture(Some("profile-b::gpt-5.2")).await.unwrap();
    secondary.persist_selection(&mut selected).await;
    service.reload_connections().await.unwrap();
    let after_reload = secondary.capture_initial().await.unwrap().unwrap();
    assert_eq!(after_reload.identity.profile, "profile-b");
    assert_eq!(after_reload.identity.model, "gpt-5.2");
    assert_eq!(
        bindings.read_roles().unwrap().default.unwrap().target,
        "accounts/profile-a/call/gpt-5.3-codex"
    );
}
