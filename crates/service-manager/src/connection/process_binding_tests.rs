//! Startup classification never confuses missing managed metadata with injection.
use super::catalog_tests::unconfigured_role_root;
use super::*;
use crate::connection::process_binding::ProcessConnection;
use alan_agent_engine::runtime::model_binding::ConnectionAuthority;

#[tokio::test]
async fn managed_none_catalog_exact_restore_preserves_full_authority() {
    for provider in [
        ProviderId::Chatgpt,
        ProviderId::OpenRouter,
        ProviderId::GoogleGeminiGenerateContent,
        ProviderId::AnthropicMessages,
    ] {
        let service = ConnectionService::ephemeral().unwrap();
        let factory = Arc::new(TestLlmClientFactory::default());
        service
            .attach_callable_registry(
                Arc::new(alan_llmfs::LlmFs::new()),
                factory.clone(),
                Config::default(),
                None,
            )
            .await
            .unwrap();
        let mut connections = service.metadata();
        let kind = ConnectionsFile::profile_descriptor(provider).credential_kind;
        connections.credentials.insert(
            "managed-ref".into(),
            crate::connection_profile::ConnectionCredential {
                kind,
                provider_family: provider,
                label: "test reference".into(),
                backend: crate::connection_profile::default_credential_backend(kind).into(),
            },
        );
        let mut managed = profile();
        managed.provider = provider;
        managed.credential_id = Some("managed-ref".into());
        managed.settings = crate::connection_profile::normalize_profile_settings(
            provider,
            &BTreeMap::from([
                ("model".into(), "original-managed-model".into()),
                ("project_id".into(), "test-project".into()),
                ("location".into(), "us-central1".into()),
            ]),
        );
        managed.settings.retain(|key, _| {
            let descriptor = ConnectionsFile::profile_descriptor(provider);
            descriptor.required_settings.contains(&key.as_str())
                || descriptor.optional_settings.contains(&key.as_str())
        });
        connections.profiles.insert("managed".into(), managed);
        service
            .apply(ConnectionCommand::ReplaceMetadata {
                expected: service.metadata().fingerprint().unwrap(),
                connections,
            })
            .await
            .unwrap();
        let authority = ProcessConnection {
            service: service.clone(),
            profile: "managed".into(),
            namespace: alan_kernel::LiveNamespace::new(alan_kernel::Namespace::new()),
            role_mounts: None,
            evaluator: None,
            guardian_profile: None,
            smart_evaluator_profile: None,
            allow_profile_switch: false,
            selected_profile: std::sync::Mutex::new(None),
        };
        let captured = authority.capture_initial().await.unwrap().unwrap();
        assert!(captured.config.effective_model_info().is_none());
        let has_static_catalog = matches!(
            provider,
            ProviderId::Chatgpt
                | ProviderId::GoogleGeminiGenerateContent
                | ProviderId::AnthropicMessages
        );
        if has_static_catalog {
            let static_catalog = authority.catalog().await.unwrap();
            assert!(!static_catalog["models"].as_array().unwrap().is_empty());
        } else {
            assert!(authority.catalog().await.is_err());
        }
        assert!(
            authority
                .capture(Some("arbitrary-new-model"))
                .await
                .is_err()
        );
        assert_eq!(
            authority
                .restore(&captured.identity)
                .await
                .unwrap()
                .identity,
            captured.identity,
            "unchanged managed {provider:?} capture must restore"
        );
        if has_static_catalog {
            assert!(authority.catalog().await.is_ok());
        } else {
            assert!(authority.catalog().await.is_err());
        }
        for field in ["model", "provider", "credential", "revision", "profile"] {
            let mut wrong = captured.identity.clone();
            match field {
                "model" => wrong.model = "arbitrary-new-model".into(),
                "provider" => wrong.provider = "wrong-provider".into(),
                "credential" => wrong.credential_ref = Some("wrong-ref".into()),
                "revision" => wrong.revision.push_str("changed"),
                "profile" => wrong.profile = "outside-authority".into(),
                _ => unreachable!(),
            }
            assert!(authority.restore(&wrong).await.is_err(), "{field}");
        }
        factory.unavailable.lock().unwrap().insert("managed".into());
        service
            .callables
            .lock()
            .await
            .as_mut()
            .unwrap()
            .published_profiles
            .remove("managed");
        assert!(
            authority.restore(&captured.identity).await.is_err(),
            "unchanged identity cannot restore an unpublished callable"
        );
        let mut unavailable = service.metadata();
        unavailable.profiles.get_mut("managed").unwrap().label = Some("unavailable".into());
        service
            .apply(ConnectionCommand::ReplaceMetadata {
                expected: service.metadata().fingerprint().unwrap(),
                connections: unavailable,
            })
            .await
            .unwrap();
        assert!(
            authority.capture(None).await.is_err(),
            "unavailable changed-label profile cannot capture its ordinary callable"
        );
        assert!(authority.restore(&captured.identity).await.is_err());
    }
}

#[tokio::test]
async fn process_initial_binding_classifies_injection_and_preserves_managed_validation() {
    let service = ConnectionService::ephemeral().unwrap();
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    service
        .attach_callable_registry(
            llmfs.clone(),
            Arc::new(TestLlmClientFactory::default()),
            Config::default(),
            Some(("injected".into(), LlmClient::new(MockLlmProvider::new()))),
        )
        .await
        .unwrap();
    let mut ns = alan_kernel::Namespace::new();
    ns.mount(
        "/mnt/llm",
        InProcessTransport::new(Arc::new(
            service.capture_connection("injected").await.unwrap(),
        )),
        alan_kernel::Access::ReadWrite,
    );
    let ns = alan_kernel::LiveNamespace::new(ns);
    let injected = ProcessConnection {
        service: service.clone(),
        profile: "injected".into(),
        namespace: ns.clone(),
        role_mounts: None,
        evaluator: None,
        guardian_profile: None,
        smart_evaluator_profile: None,
        allow_profile_switch: false,
        selected_profile: std::sync::Mutex::new(None),
    };
    let captured = injected.capture_initial().await.unwrap().unwrap();
    assert_eq!(captured.identity.revision, "injected-namespace-callable");
    assert_eq!(
        injected.restore(&captured.identity).await.unwrap().identity,
        captured.identity
    );
    assert!(injected.capture(Some("unauthorized-model")).await.is_err());
    let catalog = injected.catalog().await.unwrap();
    assert_eq!(catalog["profile"], "injected");
    assert_eq!(
        catalog["models"].as_array().unwrap().len(),
        1,
        "injected fallback only authorizes its original callable"
    );
    assert_eq!(catalog["models"][0]["model"], captured.identity.model);
    assert!(catalog.get("credential_ref").is_none());
    assert!(catalog.get("revision").is_none());
    let missing = ProcessConnection {
        service: service.clone(),
        profile: "missing".into(),
        namespace: ns.clone(),
        role_mounts: None,
        evaluator: None,
        guardian_profile: None,
        smart_evaluator_profile: None,
        allow_profile_switch: false,
        selected_profile: std::sync::Mutex::new(None),
    };
    assert!(missing.capture_initial().await.unwrap().is_none());
    assert!(missing.capture(None).await.is_err());
    assert!(missing.restore(&captured.identity).await.is_err());
    let mut connections = service.metadata();
    connections.credentials.insert(
        "openai-main".into(),
        crate::connection_profile::ConnectionCredential {
            kind: crate::connection_profile::CredentialKind::SecretString,
            provider_family: ProviderId::OpenAiResponses,
            label: "test reference".into(),
            backend: crate::connection_profile::default_credential_backend(
                crate::connection_profile::CredentialKind::SecretString,
            )
            .into(),
        },
    );
    service
        .apply(ConnectionCommand::ReplaceMetadata {
            expected: service.metadata().fingerprint().unwrap(),
            connections,
        })
        .await
        .unwrap();
    service
        .apply(ConnectionCommand::AddProfile {
            profile_id: "main".into(),
            profile: profile(),
        })
        .await
        .unwrap();
    let managed = ProcessConnection {
        service: service.clone(),
        profile: "main".into(),
        namespace: ns,
        role_mounts: None,
        evaluator: None,
        guardian_profile: None,
        smart_evaluator_profile: None,
        allow_profile_switch: false,
        selected_profile: std::sync::Mutex::new(None),
    };
    let captured = managed.capture_initial().await.unwrap().unwrap();
    assert_ne!(captured.identity.revision, "injected-namespace-callable");
    assert!(
        captured.config.model_catalog.is_none(),
        "ordinary default configuration has no explicit catalog"
    );
    let info = captured.config.effective_model_info().unwrap();
    let catalog = managed.catalog().await.unwrap();
    let choice = catalog["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|choice| choice["model"] == info.slug)
        .expect("canonical current model is selectable");
    assert_eq!(
        choice["supported_reasoning_efforts"],
        serde_json::to_value(&info.supported_reasoning_efforts).unwrap()
    );
    assert_eq!(
        choice["default_reasoning_effort"],
        serde_json::to_value(info.default_reasoning_effort).unwrap()
    );
    assert_eq!(
        managed.restore(&captured.identity).await.unwrap().identity,
        captured.identity
    );
    let changed_model = "gpt-5.2";
    let changed = managed.capture(Some(changed_model)).await.unwrap();
    assert_ne!(changed.identity.model, captured.identity.model);
    assert!(
        catalog["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|choice| choice["model"] == changed.identity.model),
        "catalog and explicit capture authorize the same canonical model"
    );
    assert_eq!(
        managed.restore(&changed.identity).await.unwrap().identity,
        changed.identity
    );
    let mut uncatalogued = captured.identity.clone();
    uncatalogued.model = "arbitrary-uncatalogued-model".into();
    assert!(managed.restore(&uncatalogued).await.is_err());
    let mut wrong = captured.identity;
    wrong.revision.push_str("changed");
    assert!(managed.restore(&wrong).await.is_err());
}

#[tokio::test]
async fn catalog_observes_published_authority_without_recapturing_on_idle_polls() {
    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let service = ConnectionService::open(&bindings).unwrap();
    let writer = ConnectionService::open(&bindings).unwrap();
    service
        .attach_callable_registry(
            Arc::new(alan_llmfs::LlmFs::new()),
            Arc::new(TestLlmClientFactory::default()),
            Config::default(),
            Some(("main".into(), LlmClient::new(MockLlmProvider::new()))),
        )
        .await
        .unwrap();
    let managed = profile();
    let mut connections = service.metadata();
    connections.credentials.insert(
        "openai-main".into(),
        crate::connection_profile::ConnectionCredential {
            kind: crate::connection_profile::CredentialKind::SecretString,
            provider_family: ProviderId::OpenAiResponses,
            label: "test reference".into(),
            backend: crate::connection_profile::default_credential_backend(
                crate::connection_profile::CredentialKind::SecretString,
            )
            .into(),
        },
    );
    service
        .apply(ConnectionCommand::ReplaceMetadata {
            expected: service.metadata().fingerprint().unwrap(),
            connections,
        })
        .await
        .unwrap();
    let authority = ProcessConnection {
        service: service.clone(),
        profile: "main".into(),
        namespace: alan_kernel::LiveNamespace::new(alan_kernel::Namespace::new()),
        role_mounts: None,
        evaluator: None,
        guardian_profile: None,
        smart_evaluator_profile: None,
        allow_profile_switch: false,
        selected_profile: std::sync::Mutex::new(None),
    };
    let published = authority.catalog().await.unwrap();
    let credentials = temp.path().join("connections/credentials.toml");
    let bytes = std::fs::read(&credentials).unwrap();
    // This sentinel proves observation performs no disk read. It is not a fresh
    // external metadata assertion: only the already-published callable is observed.
    std::fs::write(&credentials, "invalid = [").unwrap();
    for _ in 0..100 {
        assert_eq!(authority.catalog().await.unwrap(), published);
    }
    assert!(
        authority.capture(None).await.is_err(),
        "capture still validates durable metadata"
    );
    std::fs::write(&credentials, bytes).unwrap();
    writer.refresh().await.unwrap();
    writer
        .apply(ConnectionCommand::AddProfile {
            profile_id: "main".into(),
            profile: managed.clone(),
        })
        .await
        .unwrap();
    assert_eq!(
        authority.catalog().await.unwrap(),
        published,
        "external change waits for an existing refresh boundary"
    );
    let captured = authority.capture(None).await.unwrap();
    assert_ne!(
        captured.identity.revision, "injected-namespace-callable",
        "capture refreshes the external managed profile"
    );
    let managed_catalog = authority.catalog().await.unwrap();
    assert!(
        managed_catalog["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|choice| choice["model"] == captured.identity.model),
        "refreshed managed profile uses canonical model metadata"
    );
    service
        .apply(ConnectionCommand::RemoveProfile {
            profile_id: "main".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        authority.catalog().await.unwrap_err().to_string(),
        "Process profile unavailable",
        "same-service removal publishes immediately"
    );
    service
        .apply(ConnectionCommand::AddProfile {
            profile_id: "main".into(),
            profile: managed,
        })
        .await
        .unwrap();
    assert_eq!(authority.catalog().await.unwrap(), managed_catalog);
    service
        .apply(ConnectionCommand::RequestNative {
            request: NativeConnectionRequest {
                id: "logout-main".into(),
                profile_id: "main".into(),
                action: NativeConnectionAction::Logout,
            },
        })
        .await
        .unwrap();
    assert_eq!(
        authority.catalog().await.unwrap_err().to_string(),
        "Process profile is not callable",
        "pending native request removes callable authority"
    );
    service
        .respond_native(NativeConnectionResponse {
            request_id: "logout-main".into(),
            opaque_credential_ref: None,
            status: "logged_out".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        authority.catalog().await.unwrap_err().to_string(),
        "Process profile is not callable",
        "logout must not retain a catalog grant"
    );
}

#[derive(Debug)]
struct EvaluationCaptureFactory(bool);
impl LlmClientFactory for EvaluationCaptureFactory {
    fn create(
        &self,
        _base: &Config,
        selected: Option<&str>,
        _connections: &ConnectionsFile,
    ) -> Result<LlmClient> {
        if selected == Some("eval") && self.0 {
            Ok(LlmClient::new(alan_llm::TypesafeEvaluationClient::new(
                "fixture-secret-never-sent".into(),
                "jev-1.13.0".into(),
            )?))
        } else {
            Ok(LlmClient::new(MockLlmProvider::new()))
        }
    }
}

#[tokio::test]
async fn evaluation_capture_checks_callable_capability_and_preserves_generation_authority() {
    for supported in [false, true] {
        let service = ConnectionService::ephemeral().unwrap();
        service
            .apply(ConnectionCommand::AddProfile {
                profile_id: "main".into(),
                profile: profile(),
            })
            .await
            .unwrap();
        let mut evaluation = profile();
        evaluation.provider = ProviderId::TypesafeEvaluation;
        evaluation.credential_id = Some("eval-key".into());
        evaluation.settings = BTreeMap::from([("model".into(), "jev-1.13.0".into())]);
        service
            .apply(ConnectionCommand::AddProfile {
                profile_id: "eval".into(),
                profile: evaluation,
            })
            .await
            .unwrap();
        service
            .apply(ConnectionCommand::SetDefault {
                profile_id: "main".into(),
            })
            .await
            .unwrap();
        service.select(42, "main").unwrap();
        let mut connections = service.metadata();
        for (id, provider) in [
            ("openai-main", ProviderId::OpenAiResponses),
            ("eval-key", ProviderId::TypesafeEvaluation),
        ] {
            connections.credentials.insert(
                id.into(),
                crate::ConnectionCredential {
                    kind: crate::CredentialKind::SecretString,
                    provider_family: provider,
                    label: "fixture".into(),
                    backend: "host_credential_store".into(),
                },
            );
        }
        service
            .apply(ConnectionCommand::ReplaceMetadata {
                expected: service.metadata().fingerprint().unwrap(),
                connections,
            })
            .await
            .unwrap();
        service
            .attach_callable_registry(
                Arc::new(alan_llmfs::LlmFs::new()),
                Arc::new(EvaluationCaptureFactory(supported)),
                Config::default(),
                None,
            )
            .await
            .unwrap();
        let namespace = alan_kernel::LiveNamespace::new(alan_kernel::Namespace::new());
        assert!(
            service
                .capture_evaluation("missing", &namespace)
                .await
                .is_err()
        );
        assert!(
            service
                .capture_evaluation("main", &namespace)
                .await
                .is_err()
        );
        let captured = service.capture_evaluation("eval", &namespace).await;
        assert_eq!(
            captured.is_ok(),
            supported,
            "metadata alone is not a capability"
        );
        if let Ok(captured) = captured {
            let authority = ProcessConnection {
                service: service.clone(),
                profile: "main".into(),
                namespace: namespace.clone(),
                role_mounts: None,
                evaluator: None,
                guardian_profile: None,
                smart_evaluator_profile: None,
                allow_profile_switch: false,
                selected_profile: std::sync::Mutex::new(None),
            };
            assert!(authority.capture_evaluation("eval").await.is_err());
            let granted = ProcessConnection {
                evaluator: Some(captured.clone()),
                ..authority
            };
            assert!(granted.capture_evaluation("main").await.is_err());
            assert_eq!(
                granted.capture_evaluation("eval").await.unwrap().identity,
                captured.identity
            );
            assert_eq!(captured.identity.profile, "eval");
            assert_eq!(captured.identity.provider, "typesafe");
            assert_eq!(captured.identity.model, "jev-1.13.0");
            let shell = Shell::new(captured.root);
            let capabilities: serde_json::Value = serde_json::from_slice(
                &shell
                    .cat("/mnt/llm/connections/eval/capabilities")
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(capabilities["evaluation"]["choice_v1"], true);
            assert_eq!(capabilities["generation"], false);
            assert!(
                shell
                    .cat("/mnt/llm/connections/main/profile")
                    .await
                    .is_err()
            );
            let original = shell
                .cat("/mnt/llm/connections/eval/profile")
                .await
                .unwrap();
            let mut replacement = service.metadata();
            replacement
                .profiles
                .get_mut("eval")
                .unwrap()
                .settings
                .insert("model".into(), "jev-1.14.0".into());
            service
                .apply(ConnectionCommand::ReplaceMetadata {
                    expected: service.metadata().fingerprint().unwrap(),
                    connections: replacement,
                })
                .await
                .unwrap();
            assert_eq!(
                shell
                    .cat("/mnt/llm/connections/eval/profile")
                    .await
                    .unwrap(),
                original
            );
        }
        assert_eq!(service.default_profile().as_deref(), Some("main"));
        assert_eq!(service.selected_profile(42).as_deref(), Some("main"));
    }
}

#[tokio::test]
async fn unconfigured_isolated_store_captures_its_injected_connection() {
    use crate::connection::roles::RoleMounts;
    use crate::connection::store::RoleTarget;
    use alan_kernel::{Access, LiveNamespace, Namespace};

    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let service = ConnectionService::open(&bindings).unwrap();
    assert!(service.role_generation_enabled("default").await);
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    service
        .attach_callable_registry(
            llmfs.clone(),
            Arc::new(TestLlmClientFactory::default()),
            Config::default(),
            Some(("default".into(), LlmClient::new(MockLlmProvider::new()))),
        )
        .await
        .unwrap();
    assert!(service.role_generation_enabled("unrelated").await);

    let namespace = LiveNamespace::new(Namespace::new());
    namespace.mount(
        "/mnt/llm",
        InProcessTransport::new(Arc::new(
            service.capture_connection("default").await.unwrap(),
        )),
        Access::ReadWrite,
    );
    let mounts = RoleMounts::root(llmfs, &service.role_bindings());
    mounts.mount(&namespace);
    let authority = ProcessConnection {
        service: service.clone(),
        profile: "default".into(),
        namespace,
        role_mounts: service
            .role_generation_enabled("default")
            .await
            .then(|| Arc::new(Mutex::new(mounts))),
        evaluator: None,
        guardian_profile: None,
        smart_evaluator_profile: None,
        allow_profile_switch: true,
        selected_profile: Mutex::new(None),
    };
    let captured = authority.capture_initial().await.unwrap().unwrap();
    assert_eq!(captured.connection, "default");
    assert_eq!(captured.identity.revision, "injected-namespace-callable");
    assert_eq!(
        authority
            .restore(&captured.identity)
            .await
            .unwrap()
            .identity,
        captured.identity
    );

    bindings
        .set_role("system1", Some(RoleTarget::account_call("review", "model")))
        .unwrap();
    assert!(service.role_generation_enabled("default").await);
    bindings.set_role("system1", None).unwrap();

    service
        .apply(ConnectionCommand::AddProfile {
            profile_id: "managed".into(),
            profile: profile(),
        })
        .await
        .unwrap();
    assert!(bindings.read_roles().unwrap().default.is_none());
    assert!(service.role_generation_enabled("default").await);
}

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

async fn persist_first_login(service: &ConnectionService) {
    let mut connections = service.metadata();
    super::catalog_tests::add_login_profile(
        &mut connections,
        "openai-main",
        ProviderId::OpenAiResponses,
        Some("openai-main"),
    );
    service
        .apply(ConnectionCommand::ReplaceMetadata {
            expected: service.metadata().fingerprint().unwrap(),
            connections,
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn root_generation_role_syncs_after_first_login_and_store_clear() {
    const ROLE: &str = "/mnt/llm/default";
    let temp = tempfile::tempdir().unwrap();
    let root = unconfigured_role_root(temp.path(), Arc::new(TestLlmClientFactory::default())).await;
    assert!(root.capture_initial().await.unwrap().is_none());
    assert!(root.namespace.snapshot().union_at(ROLE).is_empty());

    persist_first_login(&root.service).await;
    assert!(root.capture_initial().await.unwrap().is_none());
    root.service.reload_connections().await.unwrap();
    assert_eq!(root.catalog().await.unwrap()["profile"], "openai-main");
    let admitted = root.capture_initial().await.unwrap().unwrap();
    assert_eq!(admitted.identity.profile, "openai-main");
    assert_eq!(admitted.connection, ROLE);
    assert!(!root.namespace.snapshot().union_at(ROLE).is_empty());

    let mut selected = root.capture(Some("openai-main::gpt-5.2")).await.unwrap();
    root.persist_selection(&mut selected).await;
    assert_eq!(
        root.service.metadata().profiles["openai-main"].settings["model"],
        "gpt-5.2"
    );
    assert_eq!(
        root.restore(&selected.identity).await.unwrap().identity,
        selected.identity
    );

    root.service
        .apply(ConnectionCommand::ReplaceMetadata {
            expected: root.service.metadata().fingerprint().unwrap(),
            connections: ConnectionsFile::default(),
        })
        .await
        .unwrap();
    assert!(root.capture_initial().await.unwrap().is_none());
    assert!(!root.namespace.snapshot().union_at(ROLE).is_empty());
    root.service.reload_connections().await.unwrap();
    assert!(root.capture_initial().await.unwrap().is_none());
    assert!(root.namespace.snapshot().union_at(ROLE).is_empty());
}

#[tokio::test]
async fn connection_reload_preserves_a_childs_withheld_generation_role() {
    use crate::connection::roles::RoleMounts;
    use alan_kernel::LiveNamespace;

    const ROLE: &str = "/mnt/llm/default";
    let temp = tempfile::tempdir().unwrap();
    let root = unconfigured_role_root(temp.path(), Arc::new(TestLlmClientFactory::default())).await;
    persist_first_login(&root.service).await;
    let mounts = RoleMounts::root(
        root.service.shared_llmfs().await.unwrap(),
        &root.service.role_bindings(),
    );
    let namespace = root.namespace.snapshot();
    let withheld = mounts.narrow(&namespace);
    assert!(mounts.default_target().is_some());
    assert!(withheld.default_target().is_none());
    let child = ProcessConnection {
        namespace: LiveNamespace::new(namespace),
        role_mounts: Some(Arc::new(Mutex::new(withheld))),
        allow_profile_switch: false,
        ..root
    };

    child.service.reload_connections().await.unwrap();
    assert!(child.capture_initial().await.unwrap().is_none());
    assert!(child.capture(Some("openai-main::gpt-5.4")).await.is_err());
    assert!(child.namespace.snapshot().union_at(ROLE).is_empty());
}

#[tokio::test]
async fn first_chatgpt_login_selects_and_restores_while_discovery_is_pending() {
    use super::catalog_tests::{MultiProviderCatalogFactory, add_login_profile};

    for credential in [None, Some("scoped-chatgpt")] {
        let temp = tempfile::tempdir().unwrap();
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let factory = MultiProviderCatalogFactory {
            chatgpt_gate: Some(gate.clone()),
        };
        let root = unconfigured_role_root(temp.path(), Arc::new(factory)).await;
        let path = temp.path().join("connections.toml");
        let mut connections = root.service.metadata();
        assert!(connections.profiles.is_empty());
        add_login_profile(
            &mut connections,
            "openrouter-main",
            ProviderId::OpenRouter,
            Some("router"),
        );
        connections.save_to_path(&path).unwrap();
        root.service.reload_connections().await.unwrap();
        root.service.wait_for_catalog_discovery().await;

        add_login_profile(
            &mut connections,
            "chatgpt-main",
            ProviderId::Chatgpt,
            credential,
        );
        if credential.is_some() {
            connections
                .profiles
                .get_mut("chatgpt-main")
                .unwrap()
                .settings
                .insert("model".into(), "gpt-5.3-codex".into());
        }
        connections.save_to_path(&path).unwrap();
        root.service.reload_connections().await.unwrap();
        let (mut selected, catalog) =
            tokio::time::timeout(std::time::Duration::from_secs(1), async {
                let selected = root.capture(Some("chatgpt-main::gpt-5.4")).await.unwrap();
                assert_eq!(
                    root.restore(&selected.identity).await.unwrap().identity,
                    selected.identity
                );
                (selected, root.catalog().await.unwrap())
            })
            .await
            .expect("selection must complete before discovery is released");
        assert_eq!(
            selected.identity.credential_ref.as_deref(),
            credential.or(Some("chatgpt"))
        );
        assert_eq!(
            selected.config.chatgpt_account_id.as_deref(),
            Some("acct-1")
        );
        assert_eq!(catalog["profiles"][0]["profile"], "chatgpt-main");
        assert_eq!(catalog["profiles"][0]["models"][0]["model"], "gpt-5.4");
        assert_eq!(catalog["profiles"][1]["profile"], "openrouter-main");
        root.persist_selection(&mut selected).await;
        assert_eq!(
            root.restore(&selected.identity).await.unwrap().identity,
            selected.identity
        );
        let (persisted, _) = ConnectionsFile::load_from_path(&path).unwrap();
        assert_eq!(
            persisted.profiles["chatgpt-main"].settings["model"],
            "gpt-5.4"
        );
        gate.add_permits(1);
        root.service.wait_for_catalog_discovery().await;
        assert_eq!(
            root.catalog().await.unwrap()["models"][0]["model"],
            "gpt-5.3-codex"
        );
    }
}
