use super::*;
use tempfile::TempDir;

#[test]
fn normalize_profile_settings_applies_defaults() {
    let settings = BTreeMap::from([("model".to_string(), "gpt-5".to_string())]);
    let normalized = normalize_profile_settings(LlmProvider::OpenAiResponses, &settings);
    assert_eq!(
        normalized.get("base_url").map(String::as_str),
        Some("https://api.openai.com/v1")
    );
    assert_eq!(normalized.get("model").map(String::as_str), Some("gpt-5"));
}

#[test]
fn first_party_provider_catalog_exposes_only_official_providers() {
    let first_party: Vec<LlmProvider> = first_party_provider_catalog()
        .iter()
        .map(|descriptor| descriptor.provider_id)
        .collect();
    assert_eq!(
        first_party,
        vec![
            LlmProvider::OpenAiResponses,
            LlmProvider::Chatgpt,
            LlmProvider::GoogleGeminiGenerateContent,
            LlmProvider::OpenRouter,
        ]
    );
    assert!(!first_party.contains(&LlmProvider::AnthropicMessages));
    assert!(!first_party.contains(&LlmProvider::OpenAiChatCompletions));
    assert!(!first_party.contains(&LlmProvider::OpenAiChatCompletionsCompatible));
    assert!(!first_party.contains(&LlmProvider::TypesafeEvaluation));

    // Anthropic remains resolvable in the protocol catalog for existing profiles / q packages.
    let anthropic = ConnectionsFile::profile_descriptor(LlmProvider::AnthropicMessages);
    assert!(!anthropic.first_party);
    assert!(!anthropic.required_settings.contains(&"model"));
    assert!(anthropic.optional_settings.contains(&"model"));
    let anthropic_defaults =
        normalize_profile_settings(LlmProvider::AnthropicMessages, &BTreeMap::new());
    assert_eq!(anthropic_defaults.get("model"), None);
    validate_profile_settings(LlmProvider::AnthropicMessages, &anthropic_defaults).unwrap();
}

#[test]
fn vertex_profile_supports_adc_and_express_mode() {
    let adc_file = ConnectionsFile {
        profiles: BTreeMap::from([(
            "vertex-adc".to_string(),
            ConnectionProfile {
                provider: LlmProvider::GoogleGeminiGenerateContent,
                label: None,
                credential_id: None,
                created_at: default_profile_timestamp(),
                updated_at: default_profile_timestamp(),
                source: default_profile_source(),
                settings: BTreeMap::from([("project_id".to_string(), "my-gcp-proj".to_string())]),
            },
        )]),
        ..ConnectionsFile::default()
    };
    let mut adc_config = Config::default();
    adc_file
        .apply_profile_metadata_to_config(Some("vertex-adc"), &mut adc_config)
        .unwrap();
    assert_eq!(
        adc_config
            .google_gemini_generate_content_project_id
            .as_deref(),
        Some("my-gcp-proj")
    );
    assert_eq!(adc_config.google_gemini_generate_content_location, "global");
    assert_eq!(
        adc_config.google_gemini_generate_content_model,
        "gemini-3.8-flash"
    );

    // Express Mode: API key credential with no project_id required.
    let express_file = ConnectionsFile {
        credentials: BTreeMap::from([(
            "vertex-key".to_string(),
            ConnectionCredential {
                kind: CredentialKind::SecretString,
                provider_family: LlmProvider::GoogleGeminiGenerateContent,
                label: "Vertex Express".to_string(),
                backend: SECRET_STORE_BACKEND.to_string(),
            },
        )]),
        profiles: BTreeMap::from([(
            "vertex-express".to_string(),
            ConnectionProfile {
                provider: LlmProvider::GoogleGeminiGenerateContent,
                label: None,
                credential_id: Some("vertex-key".to_string()),
                created_at: default_profile_timestamp(),
                updated_at: default_profile_timestamp(),
                source: default_profile_source(),
                settings: BTreeMap::new(),
            },
        )]),
        ..ConnectionsFile::default()
    };
    let mut express_config = Config::default();
    let resolved = express_file
        .apply_profile_metadata_to_config(Some("vertex-express"), &mut express_config)
        .unwrap();
    assert_eq!(resolved.credential_kind, CredentialKind::SecretString);
    assert_eq!(
        express_config.google_gemini_generate_content_project_id,
        None
    );

    // ADC without project_id fails validation on resolve.
    let missing_project_adc = ConnectionsFile {
        profiles: BTreeMap::from([(
            "vertex-broken".to_string(),
            ConnectionProfile {
                provider: LlmProvider::GoogleGeminiGenerateContent,
                label: None,
                credential_id: None,
                created_at: default_profile_timestamp(),
                updated_at: default_profile_timestamp(),
                source: default_profile_source(),
                settings: BTreeMap::new(),
            },
        )]),
        ..ConnectionsFile::default()
    };
    assert!(
        missing_project_adc
            .resolve_profile(Some("vertex-broken"))
            .is_err()
    );
}

#[test]
fn openrouter_descriptor_exposes_default_model_and_metadata_settings() {
    let descriptor = ConnectionsFile::profile_descriptor(LlmProvider::OpenRouter);
    assert_eq!(descriptor.provider_id, LlmProvider::OpenRouter);
    assert_eq!(descriptor.credential_kind, CredentialKind::SecretString);
    assert!(descriptor.first_party);
    assert!(descriptor.supports_secret_entry);
    assert!(!descriptor.required_settings.contains(&"model"));
    assert!(descriptor.optional_settings.contains(&"model"));
    assert!(descriptor.optional_settings.contains(&"base_url"));
    assert!(descriptor.optional_settings.contains(&"http_referer"));
    assert!(descriptor.optional_settings.contains(&"x_title"));
    assert!(descriptor.optional_settings.contains(&"app_categories"));

    let normalized = normalize_profile_settings(LlmProvider::OpenRouter, &BTreeMap::new());
    assert_eq!(
        normalized.get("base_url").map(String::as_str),
        Some("https://openrouter.ai/api/v1")
    );
    assert_eq!(normalized.get("model"), None);
    validate_profile_settings(LlmProvider::OpenRouter, &normalized).unwrap();
}

#[test]
fn openrouter_settings_are_not_accepted_by_generic_compatible_provider() {
    let settings = BTreeMap::from([
        (
            "base_url".to_string(),
            "https://proxy.example/v1".to_string(),
        ),
        ("model".to_string(), "qwen3.5-plus".to_string()),
        ("http_referer".to_string(), "https://alan.local".to_string()),
    ]);

    let result = validate_profile_settings(LlmProvider::OpenAiChatCompletionsCompatible, &settings);
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("http_referer"));
}

#[test]
fn saving_metadata_preserves_open_readers_and_rejects_invalid_replacement() {
    use std::io::Read;

    let directory = TempDir::new().unwrap();
    let path = directory.path().join("connections.toml");
    let original = ConnectionsFile::default();
    original.save_to_path(&path).unwrap();
    let mut existing_reader = std::fs::File::open(&path).unwrap();
    let updated = ConnectionsFile {
        default_profile: Some("updated".into()),
        ..original.clone()
    };
    updated.save_to_path(&path).unwrap();
    let mut previous_bytes = String::new();
    existing_reader.read_to_string(&mut previous_bytes).unwrap();
    assert_eq!(
        toml::from_str::<ConnectionsFile>(&previous_bytes).unwrap(),
        original
    );
    assert_eq!(ConnectionsFile::load_from_path(&path).unwrap().0, updated);
    let invalid = ConnectionsFile {
        version: CONNECTIONS_VERSION + 1,
        ..updated.clone()
    };
    assert!(invalid.save_to_path(&path).is_err());
    assert_eq!(ConnectionsFile::load_from_path(&path).unwrap().0, updated);
    let names = std::fs::read_dir(directory.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        names,
        ["connections.toml", "connections.toml.lock"]
            .map(std::ffi::OsString::from)
            .into()
    );
}

#[test]
fn dev_connection_store_does_not_fall_back_to_stable_store() {
    let temp = TempDir::new().unwrap();
    let stable_path = temp.path().join("system-store/stable/connections.toml");
    let dev_path = temp.path().join("system-store/dev/connections.toml");
    let stable_connections = ConnectionsFile {
        default_profile: Some("stable-main".to_string()),
        profiles: BTreeMap::from([(
            "stable-main".to_string(),
            ConnectionProfile {
                provider: LlmProvider::OpenAiResponses,
                label: Some("Stable".to_string()),
                credential_id: Some("stable-main".to_string()),
                created_at: default_profile_timestamp(),
                updated_at: default_profile_timestamp(),
                source: default_profile_source(),
                settings: BTreeMap::new(),
            },
        )]),
        ..ConnectionsFile::default()
    };
    stable_connections
        .save_to_path(&stable_path)
        .expect("save stable connections");

    let (dev_connections, loaded_path) =
        ConnectionsFile::load_from_path(&dev_path).expect("load dev connections");

    assert_eq!(loaded_path.as_deref(), Some(dev_path.as_path()));
    assert_eq!(dev_connections.default_profile, None);
    assert!(dev_connections.profiles.is_empty());
}

#[test]
fn resolve_profile_uses_default_profile() {
    let file = ConnectionsFile {
        default_profile: Some("chatgpt-main".to_string()),
        credentials: BTreeMap::from([(
            "chatgpt".to_string(),
            ConnectionCredential {
                kind: CredentialKind::ManagedOauth,
                provider_family: LlmProvider::Chatgpt,
                label: "ChatGPT login".to_string(),
                backend: CHATGPT_AUTH_BACKEND.to_string(),
            },
        )]),
        profiles: BTreeMap::from([(
            "chatgpt-main".to_string(),
            ConnectionProfile {
                provider: LlmProvider::Chatgpt,
                label: Some("ChatGPT".to_string()),
                credential_id: Some("chatgpt".to_string()),
                created_at: default_profile_timestamp(),
                updated_at: default_profile_timestamp(),
                source: default_profile_source(),
                settings: BTreeMap::new(),
            },
        )]),
        ..ConnectionsFile::default()
    };

    let resolved = file.resolve_profile(None).unwrap();
    assert_eq!(resolved.profile_id, "chatgpt-main");
    assert_eq!(resolved.settings.get("model"), None);
    assert_eq!(
        resolved.settings.get("base_url").map(String::as_str),
        Some("https://api.openai.com/v1")
    );
    let mut cfg = Config::default();
    apply_resolved_profile_metadata_to_config(&resolved, &mut cfg);
    assert_eq!(cfg.effective_model(), "gpt-5.4");
}

#[test]
fn compatible_profiles_allow_managed_oauth_only_for_opencode_presets() {
    let provider = LlmProvider::OpenAiChatCompletionsCompatible;
    let id = "compatible";
    let mut file = ConnectionsFile {
        credentials: BTreeMap::from([(
            id.into(),
            ConnectionCredential {
                kind: CredentialKind::SecretString,
                provider_family: provider,
                label: id.into(),
                backend: SECRET_STORE_BACKEND.into(),
            },
        )]),
        profiles: BTreeMap::from([(
            id.into(),
            ConnectionProfile {
                provider,
                label: None,
                credential_id: Some(id.into()),
                created_at: default_profile_timestamp(),
                updated_at: default_profile_timestamp(),
                source: default_profile_source(),
                settings: BTreeMap::new(),
            },
        )]),
        ..ConnectionsFile::default()
    };
    let presets = alan_llm::routing::ProviderPreset::ALL
        .into_iter()
        .map(|preset| Some(preset.as_str()))
        .chain(std::iter::once(None));
    let mut config = Config::default();
    for preset in presets {
        let settings = &mut file.profiles.get_mut(id).unwrap().settings;
        if let Some(preset) = preset {
            settings.insert("preset".into(), preset.into());
        } else {
            settings.remove("preset");
        }
        for kind in [CredentialKind::ManagedOauth, CredentialKind::SecretString] {
            let credential = file.credentials.get_mut(id).unwrap();
            credential.kind = kind;
            credential.backend = default_credential_backend(kind).into();

            let result = file.apply_profile_metadata_to_config(Some(id), &mut config);
            let managed_oauth = kind == CredentialKind::ManagedOauth;
            if managed_oauth && !matches!(preset, Some("opencode_go" | "opencode_zen")) {
                let error = result.unwrap_err().to_string();
                assert!(
                    error.contains("uses credential kind `managed_oauth`"),
                    "{preset:?}: {error}"
                );
                continue;
            }
            assert_eq!(result.unwrap().credential_kind, kind, "{preset:?}");
            assert_eq!(
                config.openai_chat_completions_compatible_managed_oauth,
                managed_oauth
            );
            assert!(config.openai_chat_completions_compatible_api_key.is_none());
        }
    }
}

#[test]
fn service_owned_profile_metadata_does_not_load_secret_material() {
    let file = ConnectionsFile {
        credentials: BTreeMap::from([(
            "openrouter-main".to_string(),
            ConnectionCredential {
                kind: CredentialKind::SecretString,
                provider_family: LlmProvider::OpenRouter,
                label: "OpenRouter credential".to_string(),
                backend: SECRET_STORE_BACKEND.to_string(),
            },
        )]),
        profiles: BTreeMap::from([(
            "openrouter-main".to_string(),
            ConnectionProfile {
                provider: LlmProvider::OpenRouter,
                label: None,
                credential_id: Some("openrouter-main".to_string()),
                created_at: default_profile_timestamp(),
                updated_at: default_profile_timestamp(),
                source: default_profile_source(),
                settings: BTreeMap::new(),
            },
        )]),
        ..ConnectionsFile::default()
    };
    let mut config = Config::default();

    file.apply_profile_metadata_to_config(Some("openrouter-main"), &mut config)
        .unwrap();

    assert_eq!(config.llm_provider, LlmProvider::OpenRouter);
    assert_eq!(
        config.connection_profile.as_deref(),
        Some("openrouter-main")
    );
    assert_eq!(config.openrouter_api_key, None);
}

#[test]
fn metadata_lock_excludes_another_process() {
    const ENV: &str = "ALAN_TEST_CONNECTION_LOCK_PATH";
    if let Some(path) = std::env::var_os(ENV) {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .unwrap();
        assert!(matches!(
            file.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        return;
    }
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("connections.toml");
    let lock = lock_metadata(&path).unwrap();
    let lock_path = temp.path().join("connections.toml.lock");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "connection_profile::tests::metadata_lock_excludes_another_process",
        ])
        .env(ENV, &lock_path)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    drop(lock);
    let released = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(lock_path)
        .unwrap();
    released.try_lock().unwrap();
}

#[test]
fn normalize_profile_settings_and_resolve_migrate_retired_codex_base_url() {
    let legacy = BTreeMap::from([
        (
            "base_url".to_string(),
            "https://chatgpt.com/backend-api/codex/".to_string(),
        ),
        ("model".to_string(), "gpt-5.3-codex".to_string()),
    ]);
    let normalized = normalize_profile_settings(LlmProvider::Chatgpt, &legacy);
    assert_eq!(
        normalized.get("base_url").map(String::as_str),
        Some("https://api.openai.com/v1")
    );
    assert_eq!(
        normalized.get("model").map(String::as_str),
        Some("gpt-5.3-codex")
    );

    let file = ConnectionsFile {
        default_profile: Some("chatgpt-main".to_string()),
        credentials: BTreeMap::from([(
            "chatgpt".to_string(),
            ConnectionCredential {
                kind: CredentialKind::ManagedOauth,
                provider_family: LlmProvider::Chatgpt,
                label: "ChatGPT".to_string(),
                backend: CHATGPT_AUTH_BACKEND.to_string(),
            },
        )]),
        profiles: BTreeMap::from([(
            "chatgpt-main".to_string(),
            ConnectionProfile {
                provider: LlmProvider::Chatgpt,
                label: None,
                credential_id: Some("chatgpt".to_string()),
                created_at: default_profile_timestamp(),
                updated_at: default_profile_timestamp(),
                source: default_profile_source(),
                settings: legacy,
            },
        )]),
        ..ConnectionsFile::default()
    };
    let resolved = file.resolve_profile(None).unwrap();
    assert_eq!(
        resolved.settings.get("base_url").map(String::as_str),
        Some("https://api.openai.com/v1")
    );

    let custom = BTreeMap::from([(
        "base_url".to_string(),
        "http://127.0.0.1:8080/v1".to_string(),
    )]);
    assert_eq!(
        normalize_profile_settings(LlmProvider::Chatgpt, &custom)
            .get("base_url")
            .map(String::as_str),
        Some("http://127.0.0.1:8080/v1")
    );
}

#[test]
fn builtin_protocol_drivers_resolve_without_quartermaster_package() {
    use crate::connection::provider_packages::resolve_provider_selection;

    let cases = [
        ("openai_chat", LlmProvider::OpenAiChatCompletionsCompatible),
        (
            "openai_chat_completions_compatible",
            LlmProvider::OpenAiChatCompletionsCompatible,
        ),
        (
            "openai-compatible",
            LlmProvider::OpenAiChatCompletionsCompatible,
        ),
        ("openai_responses", LlmProvider::OpenAiResponses),
        ("anthropic_messages", LlmProvider::AnthropicMessages),
        ("anthropic", LlmProvider::AnthropicMessages),
        (
            "gemini_generate_content",
            LlmProvider::GoogleGeminiGenerateContent,
        ),
        ("gemini", LlmProvider::GoogleGeminiGenerateContent),
    ];
    for (selector, expected) in cases {
        let (provider, pkg) = resolve_provider_selection(selector, None).unwrap();
        assert_eq!(provider, expected, "selector `{selector}`");
        assert!(
            pkg.is_none(),
            "selector `{selector}` should not require pkg"
        );
    }
}

#[test]
fn custom_headers_validation_accepts_non_auth_and_forbids_secret_headers() {
    use crate::connection::provider_packages::{format_custom_headers, parse_custom_headers};

    let valid = BTreeMap::from([
        ("X-Org-Id".to_string(), "acme".to_string()),
        ("X-Env".to_string(), "staging".to_string()),
    ]);
    let encoded = format_custom_headers(&valid).unwrap();
    assert_eq!(parse_custom_headers(&encoded).unwrap(), valid);

    let settings = BTreeMap::from([
        (
            "base_url".to_string(),
            "https://proxy.example.com/v1".to_string(),
        ),
        ("model".to_string(), "custom-model".to_string()),
        ("custom_headers".to_string(), encoded.clone()),
    ]);
    validate_profile_settings(LlmProvider::OpenAiChatCompletionsCompatible, &settings).unwrap();
    validate_profile_settings(LlmProvider::AnthropicMessages, &settings).unwrap();

    // Forbidden auth headers must be rejected case-insensitively.
    for forbidden in [
        "Authorization",
        "authorization",
        "Proxy-Authorization",
        "x-api-key",
        "X-Goog-Api-Key",
        "Cookie",
    ] {
        let bad = BTreeMap::from([(forbidden.to_string(), "secret".to_string())]);
        assert!(
            format_custom_headers(&bad).is_err(),
            "expected `{forbidden}` to be rejected"
        );
        let raw_json = serde_json::json!({ forbidden: "secret" }).to_string();
        assert!(
            parse_custom_headers(&raw_json).is_err(),
            "expected JSON `{forbidden}` to be rejected"
        );
        let bad_settings = BTreeMap::from([
            (
                "base_url".to_string(),
                "https://proxy.example.com/v1".to_string(),
            ),
            ("model".to_string(), "custom-model".to_string()),
            ("custom_headers".to_string(), raw_json),
        ]);
        assert!(
            validate_profile_settings(LlmProvider::OpenAiChatCompletionsCompatible, &bad_settings)
                .is_err()
        );
    }

    // Invalid header names and values (CRLF injection) must be rejected.
    assert!(parse_custom_headers(r#"{"Bad Header":"ok"}"#).is_err());
    assert!(parse_custom_headers("{\"X-Test\":\"a\\r\\nb\"}").is_err());

    // TypeSafe rejects custom_headers.
    let ts_settings = BTreeMap::from([
        ("model".to_string(), "jev-1.13.0".to_string()),
        ("custom_headers".to_string(), encoded),
    ]);
    assert!(validate_profile_settings(LlmProvider::TypesafeEvaluation, &ts_settings).is_err());
}

#[test]
fn loopback_and_explicit_no_auth_allow_credential_less_openai_profiles() {
    for (provider, base_url, auth_mode) in [
        (
            LlmProvider::OpenAiChatCompletionsCompatible,
            "http://localhost:11434/v1",
            None,
        ),
        (
            LlmProvider::OpenAiChatCompletionsCompatible,
            "http://127.0.0.1:8000/v1",
            None,
        ),
        (LlmProvider::OpenAiResponses, "http://[::1]:8000/v1", None),
        (
            LlmProvider::OpenAiChatCompletionsCompatible,
            "http://10.0.0.5:8000/v1",
            Some("none"),
        ),
        (
            LlmProvider::OpenAiResponses,
            "http://10.0.0.5:8000/v1",
            Some("none"),
        ),
    ] {
        let mut settings = BTreeMap::from([
            ("base_url".to_string(), base_url.to_string()),
            ("model".to_string(), "llama3.2".to_string()),
        ]);
        if let Some(mode) = auth_mode {
            settings.insert("auth_mode".to_string(), mode.to_string());
        }
        let file = ConnectionsFile {
            profiles: BTreeMap::from([(
                "local".to_string(),
                ConnectionProfile {
                    provider,
                    label: None,
                    credential_id: None,
                    created_at: default_profile_timestamp(),
                    updated_at: default_profile_timestamp(),
                    source: default_profile_source(),
                    settings,
                },
            )]),
            ..ConnectionsFile::default()
        };
        let mut config = Config::default();
        let resolved = file
            .apply_profile_metadata_to_config(Some("local"), &mut config)
            .unwrap();
        assert!(resolved.credential_id.is_none());
        assert!(config.llm_allow_no_auth);
        assert!(config.has_llm_config());
        assert!(config.to_provider_config().is_ok());
    }

    // Remote non-loopback without auth_mode = "none" still requires a credential.
    let remote_file = ConnectionsFile {
        profiles: BTreeMap::from([(
            "remote".to_string(),
            ConnectionProfile {
                provider: LlmProvider::OpenAiChatCompletionsCompatible,
                label: None,
                credential_id: None,
                created_at: default_profile_timestamp(),
                updated_at: default_profile_timestamp(),
                source: default_profile_source(),
                settings: BTreeMap::from([
                    (
                        "base_url".to_string(),
                        "https://api.example.com/v1".to_string(),
                    ),
                    ("model".to_string(), "custom".to_string()),
                ]),
            },
        )]),
        ..ConnectionsFile::default()
    };
    assert!(remote_file.resolve_profile(Some("remote")).is_err());
}

#[test]
fn gemini_custom_base_url_with_api_key_does_not_require_project_id() {
    let file = ConnectionsFile {
        credentials: BTreeMap::from([(
            "gemini-proxy".to_string(),
            ConnectionCredential {
                kind: CredentialKind::SecretString,
                provider_family: LlmProvider::GoogleGeminiGenerateContent,
                label: "Gemini proxy key".to_string(),
                backend: SECRET_STORE_BACKEND.to_string(),
            },
        )]),
        profiles: BTreeMap::from([(
            "gemini-proxy".to_string(),
            ConnectionProfile {
                provider: LlmProvider::GoogleGeminiGenerateContent,
                label: None,
                credential_id: Some("gemini-proxy".to_string()),
                created_at: default_profile_timestamp(),
                updated_at: default_profile_timestamp(),
                source: default_profile_source(),
                settings: BTreeMap::from([
                    (
                        "base_url".to_string(),
                        "https://gemini.proxy.example/v1beta".to_string(),
                    ),
                    ("model".to_string(), "gemini-2.5-pro".to_string()),
                    (
                        "custom_headers".to_string(),
                        r#"{"X-Tenant":"team-a"}"#.to_string(),
                    ),
                ]),
            },
        )]),
        ..ConnectionsFile::default()
    };
    let mut config = Config::default();
    let resolved = file
        .apply_profile_metadata_to_config(Some("gemini-proxy"), &mut config)
        .unwrap();
    assert_eq!(resolved.credential_kind, CredentialKind::SecretString);
    assert_eq!(
        config.google_gemini_generate_content_base_url.as_deref(),
        Some("https://gemini.proxy.example/v1beta")
    );
    assert!(config.google_gemini_generate_content_project_id.is_none());
    assert_eq!(
        config
            .llm_custom_headers
            .get("X-Tenant")
            .map(String::as_str),
        Some("team-a")
    );
}
