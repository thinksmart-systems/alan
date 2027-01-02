use super::*;
use crate::{CredentialKind, ProtocolDriver, ProviderPreset};
use std::time::Duration;

fn add_profile(
    connections: &mut ConnectionsFile,
    id: &str,
    preset: Option<ProviderPreset>,
    kind: CredentialKind,
) {
    let provider = ProviderId::OpenAiChatCompletionsCompatible;
    connections.credentials.insert(
        id.into(),
        crate::ConnectionCredential {
            kind,
            provider_family: provider,
            label: id.into(),
            backend: crate::default_credential_backend(kind).into(),
        },
    );
    let mut profile = profile();
    profile.provider = provider;
    profile.credential_id = Some(id.into());
    let model = if kind == CredentialKind::ManagedOauth {
        "opencode-default-fixture"
    } else {
        "qwen3.5-plus"
    };
    profile.settings.insert("model".into(), model.into());
    if let Some(preset) = preset {
        profile
            .settings
            .insert("preset".into(), preset.as_str().into());
        profile.settings.insert(
            "base_url".into(),
            preset.base_url(ProtocolDriver::OpenAiChat).unwrap().into(),
        );
    } else {
        profile
            .settings
            .insert("base_url".into(), "https://compatible.example/v1".into());
    }
    connections.profiles.insert(id.into(), profile);
}

async fn attach(
    bindings: &ConnectionStoreBindings,
    factory: Arc<CatalogFactory>,
) -> Arc<ConnectionService> {
    let service = ConnectionService::open(bindings).unwrap();
    service
        .attach_callable_registry(
            Arc::new(alan_llmfs::LlmFs::new()),
            factory,
            Config::default(),
            None,
        )
        .await
        .unwrap();
    service
}

fn authority(service: &Arc<ConnectionService>, profile: &str) -> ProcessConnection {
    ProcessConnection {
        service: service.clone(),
        profile: profile.into(),
        namespace: alan_kernel::LiveNamespace::new(alan_kernel::Namespace::new()),
        role_mounts: None,
        evaluator: None,
        guardian_profile: None,
        smart_evaluator_profile: None,
        allow_profile_switch: false,
        persist_profile_switch: false,
        selected_profile: Mutex::new(None),
    }
}

fn catalog_factory(blocked: Arc<tokio::sync::Semaphore>) -> Arc<CatalogFactory> {
    let factory = Arc::new(CatalogFactory::default());
    *factory.account.lock().unwrap() = None;
    *factory.blocked.lock().unwrap() = Some(blocked);
    *factory.models.lock().unwrap() = Some(vec![
        model("opencode-fixture"),
        ProviderModel {
            context_window_tokens: 0,
            ..model("vendor/unknown-context")
        },
    ]);
    factory
}

#[tokio::test]
async fn managed_opencode_catalog_discovers_projects_and_hydrates_models() {
    for preset in [ProviderPreset::OpenCodeGo, ProviderPreset::OpenCodeZen] {
        let temp = tempfile::tempdir().unwrap();
        let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
        let id = preset.as_str();
        let mut connections = ConnectionsFile::default();
        add_profile(
            &mut connections,
            id,
            Some(preset),
            CredentialKind::ManagedOauth,
        );
        connections.save_to_path(&bindings.metadata_path).unwrap();

        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let factory = catalog_factory(gate.clone());
        let service = attach(&bindings, factory.clone()).await;
        let root = authority(&service, id);
        tokio::time::timeout(Duration::from_secs(2), factory.started.notified())
            .await
            .expect("managed OpenCode must start discovery");
        let config = root.capture_initial().await.unwrap().unwrap().config;
        let fallback = catalog::catalog_entries_for_config(&config, None).unwrap();
        assert!(
            fallback
                .iter()
                .any(|entry| entry["model"] == "qwen3.5-plus")
        );
        assert_eq!(
            root.catalog().await.unwrap()["models"],
            serde_json::json!(fallback)
        );

        gate.add_permits(1);
        tokio::time::timeout(Duration::from_secs(2), service.wait_for_catalog_discovery())
            .await
            .unwrap();
        assert_eq!(factory.reads.load(Ordering::SeqCst), 1);
        let published = service
            .callables
            .lock()
            .await
            .as_ref()
            .unwrap()
            .published_catalogs[id]
            .published()
            .unwrap();
        assert!(published.engine_catalog.is_none());
        let entries = catalog::catalog_entries_for_config(&config, Some(&published)).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["model"], "opencode-fixture");
        assert_eq!(entries[1]["model"], "vendor/unknown-context");
        assert_eq!(
            root.catalog().await.unwrap()["models"],
            serde_json::json!(entries)
        );

        let llmfs = service.shared_llmfs().await.unwrap();
        assert_eq!(
            llmfs.connection_models(id).unwrap()[0].slug,
            "opencode-fixture"
        );
        let shell = Shell::new(InProcessTransport::new(llmfs));
        let account_models: serde_json::Value =
            serde_json::from_slice(&shell.cat(&format!("/accounts/{id}/models")).await.unwrap())
                .unwrap();
        assert!(
            account_models["models"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| {
                    entry["slug"] == "vendor/unknown-context" && entry["generation"] == true
                })
        );
        let call_capabilities = format!(
            "/accounts/{id}/call/{}/capabilities",
            alan_llmfs::encode_model_id("vendor/unknown-context")
        );
        shell.cat(&call_capabilities).await.unwrap();
        let captured = root.capture(Some("opencode-fixture")).await.unwrap();
        assert_eq!(
            captured.config.to_provider_config().unwrap().model,
            "opencode-fixture"
        );
        assert_eq!(captured.config.effective_context_window_tokens(), 100_000);
        let captured = root.capture(Some("vendor/unknown-context")).await.unwrap();
        assert_eq!(captured.config.context_window_tokens, None);
        assert!(captured.config.effective_context_window_tokens() > 0);
        assert!(root.capture(Some("absent-fixture")).await.is_err());

        let warm_gate = Arc::new(tokio::sync::Semaphore::new(0));
        let warm_factory = catalog_factory(warm_gate.clone());
        let warm = attach(&bindings, warm_factory.clone()).await;
        tokio::time::timeout(Duration::from_secs(2), warm_factory.started.notified())
            .await
            .unwrap();
        assert_eq!(
            authority(&warm, id).catalog().await.unwrap()["models"],
            serde_json::json!(entries)
        );
        let shell = Shell::new(InProcessTransport::new(warm.shared_llmfs().await.unwrap()));
        shell.cat(&call_capabilities).await.unwrap();
        warm_gate.add_permits(1);
        tokio::time::timeout(Duration::from_secs(2), warm.wait_for_catalog_discovery())
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn compatible_key_profiles_discover_live_models_and_fall_back_with_configured_model() {
    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let mut connections = ConnectionsFile::default();
    for (id, preset, model_slug) in [
        ("proxy", None, "qwen3.5-plus"),
        ("deepseek", Some(ProviderPreset::DeepSeek), "deepseek-flash"),
        (
            "commandcode",
            Some(ProviderPreset::CommandCode),
            "deepseek/deepseek-v4-flash",
        ),
        (
            "opencode-go-key",
            Some(ProviderPreset::OpenCodeGo),
            "kimi-k3",
        ),
        (
            "opencode-zen-key",
            Some(ProviderPreset::OpenCodeZen),
            "deepseek-v4.1-flash-free",
        ),
    ] {
        add_profile(&mut connections, id, preset, CredentialKind::SecretString);
        connections
            .profiles
            .get_mut(id)
            .unwrap()
            .settings
            .insert("model".into(), model_slug.into());
    }
    connections.save_to_path(&bindings.metadata_path).unwrap();

    // When live discovery is unavailable, compatible profiles keep their configured model + static fallback.
    let unavailable = Arc::new(CatalogFactory::default());
    let service = attach(&bindings, unavailable.clone()).await;
    service.wait_for_catalog_discovery().await;
    for (id, profile) in &connections.profiles {
        let mut config = Config::default();
        connections
            .apply_profile_metadata_to_config(Some(id), &mut config)
            .unwrap();
        let expected = catalog::catalog_entries_for_config(&config, None).unwrap();
        assert!(
            expected
                .iter()
                .any(|entry| entry["model"] == profile.settings["model"])
        );
        if id != "proxy" {
            assert_eq!(expected[0]["model"], profile.settings["model"]);
        }
        assert_eq!(
            authority(&service, id).catalog().await.unwrap()["models"],
            serde_json::json!(expected)
        );
    }
    assert_eq!(unavailable.reads.load(Ordering::SeqCst), 5);

    // When live discovery returns models, API-key compatible profiles publish and authorize them.
    let live = Arc::new(CatalogFactory::default());
    *live.models.lock().unwrap() = Some(vec![
        model("gpt-6.2-sol"),
        model("deepseek/deepseek-v4-flash"),
    ]);
    let live_service = attach(&bindings, live.clone()).await;
    live_service.wait_for_catalog_discovery().await;
    assert_eq!(live.reads.load(Ordering::SeqCst), 5);
    assert_eq!(
        authority(&live_service, "commandcode")
            .catalog()
            .await
            .unwrap()["models"][0]["model"],
        "gpt-6.2-sol"
    );
    let captured = authority(&live_service, "commandcode")
        .capture(Some("gpt-6.2-sol"))
        .await
        .unwrap();
    assert_eq!(captured.identity.model, "gpt-6.2-sol");
    assert_eq!(captured.config.effective_model(), "gpt-6.2-sol");
    assert!(
        authority(&live_service, "commandcode")
            .capture(Some("absent-fixture"))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn compatible_configured_model_capture_skips_stalled_live_discovery_and_discovery_timeout_settles_slot()
 {
    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let mut connections = ConnectionsFile::default();
    add_profile(
        &mut connections,
        "commandcode",
        Some(ProviderPreset::CommandCode),
        CredentialKind::SecretString,
    );
    connections
        .profiles
        .get_mut("commandcode")
        .unwrap()
        .settings
        .insert("model".into(), "deepseek/deepseek-v4-flash".into());
    connections.save_to_path(&bindings.metadata_path).unwrap();

    let blocked = Arc::new(tokio::sync::Semaphore::new(0));
    let factory = catalog_factory(blocked);
    let service = attach(&bindings, factory.clone()).await;
    tokio::time::timeout(Duration::from_secs(2), factory.started.notified())
        .await
        .expect("discovery started");

    // Selecting the already-configured model must not block on stalled live discovery.
    let captured = tokio::time::timeout(
        Duration::from_millis(200),
        authority(&service, "commandcode").capture(Some("deepseek/deepseek-v4-flash")),
    )
    .await
    .expect("configured model selection must not block on stalled catalog")
    .unwrap();
    assert_eq!(captured.identity.model, "deepseek/deepseek-v4-flash");

    // Bounded discovery settles a stalled slot as failed instead of hanging forever.
    let slot = {
        let callables = service.callables.lock().await;
        callables.as_ref().unwrap().published_catalogs["commandcode"].clone()
    };
    catalog::discover_catalog_with_timeout(
        service.discovery_context(),
        "commandcode",
        ProviderId::OpenAiChatCompletionsCompatible,
        &slot,
        Duration::from_millis(50),
    )
    .await;
    assert!(slot.is_live_failed());
    tokio::time::timeout(Duration::from_millis(50), slot.wait_settled())
        .await
        .expect("settled slot wakes waiters promptly");
}

#[tokio::test]
async fn commandcode_secret_account_routes_secondary_anthropic_driver_and_managed_oauth_filters_it()
{
    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let mut connections = ConnectionsFile::default();
    add_profile(
        &mut connections,
        "commandcode",
        Some(ProviderPreset::CommandCode),
        CredentialKind::SecretString,
    );
    connections
        .profiles
        .get_mut("commandcode")
        .unwrap()
        .settings
        .insert("model".into(), "deepseek/deepseek-v4-flash".into());
    add_profile(
        &mut connections,
        "opencode-go",
        Some(ProviderPreset::OpenCodeGo),
        CredentialKind::ManagedOauth,
    );
    connections.save_to_path(&bindings.metadata_path).unwrap();

    let factory = Arc::new(CatalogFactory::default());
    *factory.account.lock().unwrap() = Some("acct_oc".into());
    *factory.models.lock().unwrap() = Some(vec![
        ProviderModel {
            driver: Some(ProtocolDriver::OpenAiChat),
            ..model("deepseek/deepseek-v4-flash")
        },
        ProviderModel {
            driver: Some(ProtocolDriver::AnthropicMessages),
            ..model("claude-sonnet-5")
        },
    ]);

    let service = attach(&bindings, factory).await;
    service.wait_for_catalog_discovery().await;

    let cc_catalog = authority(&service, "commandcode").catalog().await.unwrap();
    let cc_models = cc_catalog["models"].as_array().unwrap();
    assert_eq!(cc_models.len(), 2);
    assert_eq!(cc_models[0]["model"], "deepseek/deepseek-v4-flash");
    assert_eq!(cc_models[1]["model"], "claude-sonnet-5");
    assert_eq!(cc_models[1]["driver"], "anthropic_messages");

    let claude = authority(&service, "commandcode")
        .capture(Some("claude-sonnet-5"))
        .await
        .unwrap();
    assert_eq!(claude.identity.model, "claude-sonnet-5");
    assert_eq!(claude.config.llm_provider, ProviderId::AnthropicMessages);
    assert_eq!(
        claude.config.anthropic_messages_base_url,
        "https://api.commandcode.ai/provider"
    );
    assert_eq!(
        claude.config.llm_provider_preset,
        Some(ProviderPreset::CommandCode)
    );

    let chat = authority(&service, "commandcode")
        .capture(Some("deepseek/deepseek-v4-flash"))
        .await
        .unwrap();
    assert_eq!(
        chat.config.llm_provider,
        ProviderId::OpenAiChatCompletionsCompatible
    );
    assert_eq!(
        chat.config.llm_provider_preset,
        Some(ProviderPreset::CommandCode)
    );

    let oc_catalog = authority(&service, "opencode-go").catalog().await.unwrap();
    let oc_models = oc_catalog["models"].as_array().unwrap();
    assert!(
        oc_models
            .iter()
            .any(|entry| entry["model"] == "deepseek/deepseek-v4-flash")
    );
    assert!(
        !oc_models
            .iter()
            .any(|entry| entry["model"] == "claude-sonnet-5"),
        "managed_oauth OpenCode must filter unsupported AnthropicMessages models"
    );
}

#[tokio::test]
async fn api_key_opencode_active_secondary_model_resolves_from_cache_and_repairs_on_discovery() {
    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let mut connections = ConnectionsFile::default();
    add_profile(
        &mut connections,
        "opencode-go-key",
        Some(ProviderPreset::OpenCodeGo),
        CredentialKind::SecretString,
    );
    connections
        .profiles
        .get_mut("opencode-go-key")
        .unwrap()
        .settings
        .insert("model".into(), "claude-sonnet-5".into());
    connections.save_to_path(&bindings.metadata_path).unwrap();

    // 1. Cold start without cache: initial registration uses primary driver, then discovery
    // replaces the active model's callable in llmfs once the secondary driver is discovered.
    let factory = Arc::new(CatalogFactory::default());
    *factory.models.lock().unwrap() = Some(vec![
        ProviderModel {
            driver: Some(ProtocolDriver::OpenAiChat),
            ..model("kimi-k3")
        },
        ProviderModel {
            driver: Some(ProtocolDriver::AnthropicMessages),
            ..model("claude-sonnet-5")
        },
    ]);
    let service = attach(&bindings, factory).await;
    service.wait_for_catalog_discovery().await;

    let llmfs = service.shared_llmfs().await.unwrap();
    let cold_caps: serde_json::Value = serde_json::from_slice(
        &alan_shell::Shell::new(alan_ap::InProcessTransport::new(llmfs))
            .cat("/accounts/opencode-go-key/call/claude-sonnet-5/capabilities")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        cold_caps["provider"], "anthropic_messages",
        "discovery must repair wrong initial active-model driver: {cold_caps}"
    );
    drop(service);

    // 2. Warm restart with blocked discovery: cache immediately routes the initial active model
    // through its cached secondary driver before live discovery settles.
    let blocked = Arc::new(tokio::sync::Semaphore::new(0));
    let blocked_factory = catalog_factory(blocked);
    let restarted = attach(&bindings, blocked_factory.clone()).await;
    tokio::time::timeout(Duration::from_secs(2), blocked_factory.started.notified())
        .await
        .expect("discovery started");
    let restarted_llmfs = restarted.shared_llmfs().await.unwrap();
    let warm_caps: serde_json::Value = serde_json::from_slice(
        &alan_shell::Shell::new(alan_ap::InProcessTransport::new(restarted_llmfs))
            .cat("/accounts/opencode-go-key/call/claude-sonnet-5/capabilities")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        warm_caps["provider"], "anthropic_messages",
        "warm boot must resolve active model driver from disk cache: {warm_caps}"
    );
}

#[tokio::test]
async fn custom_gateway_urls_never_fall_back_to_public_vendor_endpoints_on_driver_switch() {
    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let mut connections = ConnectionsFile::default();
    add_profile(
        &mut connections,
        "gw-openai",
        None,
        CredentialKind::SecretString,
    );
    connections
        .profiles
        .get_mut("gw-openai")
        .unwrap()
        .settings
        .insert("base_url".into(), "https://proxy.example/openai".into());

    add_profile(
        &mut connections,
        "gw-commandcode",
        Some(ProviderPreset::CommandCode),
        CredentialKind::SecretString,
    );
    connections
        .profiles
        .get_mut("gw-commandcode")
        .unwrap()
        .settings
        .insert("base_url".into(), "https://proxy.example/custom".into());
    connections.save_to_path(&bindings.metadata_path).unwrap();

    let factory = Arc::new(CatalogFactory::default());
    *factory.models.lock().unwrap() = Some(vec![
        ProviderModel {
            driver: Some(ProtocolDriver::OpenAiResponses),
            ..model("gpt-responses")
        },
        ProviderModel {
            driver: Some(ProtocolDriver::AnthropicMessages),
            ..model("claude-sonnet-5")
        },
    ]);
    let service = attach(&bindings, factory).await;
    service.wait_for_catalog_discovery().await;

    // 1. Custom OpenAI-compatible gateway without `/v1` suffix preserves its configured URL
    // rather than falling back to https://api.openai.com/v1.
    let responses = authority(&service, "gw-openai")
        .capture(Some("gpt-responses"))
        .await
        .unwrap();
    assert_eq!(responses.config.llm_provider, ProviderId::OpenAiResponses);
    assert_eq!(
        responses.config.openai_responses_base_url,
        "https://proxy.example/openai"
    );

    // 2. Ambiguous custom path on CommandCode must reject/filter secondary Anthropic driver rather
    // than falling back to https://api.commandcode.ai/provider.
    let cc_catalog = authority(&service, "gw-commandcode")
        .catalog()
        .await
        .unwrap();
    let cc_models = cc_catalog["models"].as_array().unwrap();
    assert!(
        !cc_models
            .iter()
            .any(|entry| entry["model"] == "claude-sonnet-5"),
        "ambiguous custom base URL must filter incompatible secondary driver: {cc_models:?}"
    );
    let claude = authority(&service, "gw-commandcode")
        .capture(Some("claude-sonnet-5"))
        .await;
    assert!(
        claude.is_err(),
        "ambiguous custom base URL must not capture via public commandcode endpoint"
    );
}

#[tokio::test]
async fn omitted_model_setting_preserves_provider_default_during_publish_and_capture() {
    let temp = tempfile::tempdir().unwrap();
    let bindings = ConnectionStoreBindings::new(temp.path().join("connections.toml")).unwrap();
    let mut connections = ConnectionsFile::default();
    connections.credentials.insert(
        "openai-default".into(),
        crate::ConnectionCredential {
            kind: CredentialKind::SecretString,
            provider_family: ProviderId::OpenAiResponses,
            label: "openai-default".into(),
            backend: crate::default_credential_backend(CredentialKind::SecretString).into(),
        },
    );
    let mut prof = profile();
    prof.provider = ProviderId::OpenAiResponses;
    prof.credential_id = Some("openai-default".into());
    prof.settings.clear();
    connections.profiles.insert("openai-default".into(), prof);
    connections.default_profile = Some("openai-default".into());
    connections.save_to_path(&bindings.metadata_path).unwrap();

    let factory = Arc::new(CatalogFactory::default());
    let service = attach(&bindings, factory).await;

    let captured = authority(&service, "openai-default")
        .capture(None)
        .await
        .unwrap();
    assert_eq!(captured.config.llm_provider, ProviderId::OpenAiResponses);
    assert!(
        !captured.config.effective_model().is_empty(),
        "omitted settings.model must preserve descriptor default model"
    );
}

#[test]
fn commandcode_published_window_refresh_is_not_a_user_override() {
    let slug = "deepseek/deepseek-v4.1-flash";
    let mut config = Config::for_openai_chat_completions_compatible("test", None, Some(slug));
    config.llm_provider_preset = Some(ProviderPreset::CommandCode);
    let mut published = catalog::PublishedCatalog {
        models: vec![model(slug), model("unrelated")],
        engine_catalog: None,
    };
    for (window, expected) in [(100_000, 100_000), (900_000, 900_000), (0, 1_000_000)] {
        published.models[0].context_window_tokens = window;
        catalog::apply_published_catalog_to_config(&mut config, Some(&published)).unwrap();
        assert_eq!(config.effective_context_window_tokens(), expected);
        assert_eq!(config.context_window_tokens, None);
    }
    published.models[0].context_window_tokens = 500_000;
    catalog::apply_published_catalog_to_config(&mut config, Some(&published)).unwrap();
    config.set_effective_model("unrelated");
    assert_eq!(config.effective_context_window_tokens(), 32_768);
    config.set_effective_model(slug);
    config.context_window_tokens = Some(60_000);
    catalog::apply_published_catalog_to_config(&mut config, Some(&published)).unwrap();
    assert_eq!(config.effective_context_window_tokens(), 60_000);
}
