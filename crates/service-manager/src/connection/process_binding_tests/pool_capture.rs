//! Pool capture and admission preserve the mounted routing rules.

use super::*;

#[tokio::test]
async fn default_pool_capture_is_exact_and_withholding_does_not_use_the_launch_profile() {
    use crate::connection::roles::RoleMounts;
    use crate::connection::store::{PoolCandidate, PoolFile, RoleTarget};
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

    let pool = |account: &str| PoolFile {
        version: 1,
        id: "coding".into(),
        strategy: "ordered".into(),
        candidates: vec![PoolCandidate {
            account: account.into(),
            model: "gpt-5.4".into(),
        }],
        cross_model_fallback: false,
    };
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
        .set_role(
            "default",
            Some(RoleTarget {
                target: "pools/coding".into(),
            }),
        )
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
