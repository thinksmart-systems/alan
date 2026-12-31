use super::*;

#[test]
fn provider_and_default_profile_ids_are_normalized() {
    assert_eq!(
        parse_provider_id("openai").unwrap(),
        LlmProvider::OpenAiResponses
    );
    assert_eq!(
        suggested_profile_id(LlmProvider::OpenAiResponses, None).unwrap(),
        "openai-main"
    );
    assert_eq!(
        parse_provider_id("openrouter").unwrap(),
        LlmProvider::OpenRouter
    );
    assert_eq!(
        suggested_profile_id(LlmProvider::OpenRouter, None).unwrap(),
        "openrouter-main"
    );
}

#[test]
fn first_party_catalog_has_only_official_providers_and_demotes_anthropic() {
    let builtins: Vec<LlmProvider> = first_party_provider_catalog()
        .iter()
        .map(|d| d.provider_id)
        .collect();
    assert_eq!(
        builtins,
        vec![
            LlmProvider::OpenAiResponses,
            LlmProvider::Chatgpt,
            LlmProvider::GoogleGeminiGenerateContent,
            LlmProvider::OpenRouter,
        ]
    );
    assert!(!ConnectionsFile::profile_descriptor(LlmProvider::AnthropicMessages).first_party);
}

#[test]
fn connection_metadata_uses_the_service_file_surface() {
    let source = include_str!("../connection.rs");
    assert!(source.contains("/mnt/connections/metadata"));
    assert!(source.contains("/mnt/connections/ctl"));
    assert!(source.contains("request_native"));
    assert!(source.contains("/mnt/connections/native-responses"));
    assert!(source.contains("host-credential-store:"));
    assert!(source.contains("host-managed-auth:"));
    assert!(!source.contains(&["ConnectionsFile::load", "_from_path"].concat()));
    assert!(!source.contains(&["connections.save", "_to_path"].concat()));
}

#[tokio::test]
async fn extension_provider_requires_installed_package_before_selection() {
    let packages = PackageService::ephemeral().unwrap();
    // Built-in wire protocols need no Quartermaster package.
    let (builtin, pkg) =
        provider_packages::resolve_provider_selection("anthropic_messages", Some(&packages))
            .unwrap();
    assert_eq!(builtin, LlmProvider::AnthropicMessages);
    assert!(pkg.is_none());
    assert!(
        provider_packages::resolve_provider_selection("pkg:anthropic-provider", Some(&packages))
            .is_err()
    );

    let pkg_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../service-manager/packages/anthropic-provider");
    let installed = alan_service_manager::run_q_command_with_package_service(
        &packages,
        Some(&pkg_dir),
        &[
            "install".to_string(),
            "--name".to_string(),
            "anthropic-provider".to_string(),
            alan_service_manager::CLI_IMPORT_MOUNT_PATH.to_string(),
        ],
    )
    .await
    .unwrap();
    assert_eq!(installed.exit_code, 0);

    let (provider, pkg) =
        provider_packages::resolve_provider_selection("pkg:anthropic-provider", Some(&packages))
            .unwrap();
    assert_eq!(provider, LlmProvider::AnthropicMessages);
    assert_eq!(pkg.unwrap().0, "anthropic-provider");

    let (by_proto, _) =
        provider_packages::resolve_provider_selection("anthropic_messages", Some(&packages))
            .unwrap();
    assert_eq!(by_proto, LlmProvider::AnthropicMessages);
}

#[tokio::test]
async fn connection_add_persists_selected_provider_id_for_multi_driver_package() {
    let packages = PackageService::ephemeral().unwrap();
    let pkg_dir = tempfile::tempdir().unwrap();
    std::fs::write(
        pkg_dir.path().join("alan-package.toml"),
        r#"
schema_version = 2
description = "Dual same-protocol LLM drivers"

[[llm_drivers]]
id = "alpha-driver"
protocol = "openai_chat"
display_name = "Alpha Driver"
default_base_url = "https://alpha.example.test/v1"
default_model = "alpha-1"
models = ["alpha-1"]
auth_mode = "bearer_api_key"

[[llm_drivers]]
id = "beta-driver"
protocol = "openai_chat"
display_name = "Beta Driver"
default_base_url = "https://beta.example.test/v1"
default_model = "beta-2"
models = ["beta-1", "beta-2"]
auth_mode = "bearer_api_key"
"#,
    )
    .unwrap();

    let installed = alan_service_manager::run_q_command_with_package_service(
        &packages,
        Some(pkg_dir.path()),
        &[
            "install".to_string(),
            "--name".to_string(),
            "multi-openai-pack".to_string(),
            alan_service_manager::CLI_IMPORT_MOUNT_PATH.to_string(),
        ],
    )
    .await
    .unwrap();
    assert_eq!(
        installed.exit_code,
        0,
        "{}",
        String::from_utf8_lossy(&installed.output)
    );

    // Selecting the second driver either by bare provider_id or `pkg:<pkg>/<provider_id>`
    // preserves `pkg:multi-openai-pack/beta-driver` in `ConnectionProfile.source` and hydrates
    // beta's settings/models instead of falling back to alpha.
    for selector in ["beta-driver", "pkg:multi-openai-pack/beta-driver"] {
        let (provider, profile_id, settings, source) = resolve_connection_add_params(
            selector,
            Some("beta-profile".to_string()),
            &[],
            Some(&packages),
        )
        .unwrap();
        assert_eq!(provider, LlmProvider::OpenAiChatCompletionsCompatible);
        assert_eq!(profile_id, "beta-profile");
        assert_eq!(source, "pkg:multi-openai-pack/beta-driver");
        assert_eq!(
            settings.get("base_url").map(String::as_str),
            Some("https://beta.example.test/v1")
        );
        assert_eq!(settings.get("model").map(String::as_str), Some("beta-2"));

        let now = Utc::now();
        let profile = ConnectionProfile {
            provider,
            label: Some("Beta".to_string()),
            credential_id: Some("beta-profile".to_string()),
            settings: BTreeMap::new(),
            source,
            created_at: now,
            updated_at: now,
        };
        let resolved =
            provider_packages::validate_provider_package_for_profile(Some(&packages), &profile)
                .unwrap()
                .expect("profile should resolve to beta-driver");
        assert_eq!(resolved.provider_id, "beta-driver");
        assert_eq!(resolved.default_base_url, "https://beta.example.test/v1");
        assert_eq!(resolved.default_model.as_deref(), Some("beta-2"));
        assert_eq!(
            resolved.models,
            vec!["beta-1".to_string(), "beta-2".to_string()]
        );
    }
}

#[tokio::test]
async fn connection_login_native_ready_and_best_effort_clear_remove_stale_cooldowns() {
    let temp = tempfile::tempdir().unwrap();
    let bindings =
        alan_service_manager::ConnectionStoreBindings::new(temp.path().join("connections.toml"))
            .unwrap();
    let mut connections = ConnectionsFile::default();
    let now = Utc::now();
    connections.credentials.insert(
        "chatgpt".into(),
        ConnectionCredential {
            kind: CredentialKind::ManagedOauth,
            provider_family: LlmProvider::Chatgpt,
            label: "ChatGPT".into(),
            backend: default_credential_backend(CredentialKind::ManagedOauth).into(),
        },
    );
    connections.profiles.insert(
        "chatgpt-main".into(),
        ConnectionProfile {
            provider: LlmProvider::Chatgpt,
            label: Some("ChatGPT".into()),
            credential_id: Some("chatgpt".into()),
            created_at: now,
            updated_at: now,
            source: "managed".into(),
            settings: normalize_profile_settings(LlmProvider::Chatgpt, &BTreeMap::new()),
        },
    );
    connections.save_to_path(&bindings.metadata_path).unwrap();

    // Seed a stale persisted cooldown as written by a prior 1h auth_failed lockout.
    let runtime_dir = bindings.directory().unwrap().join("runtime");
    std::fs::create_dir_all(&runtime_dir).unwrap();
    let cooldowns_path = runtime_dir.join("cooldowns.json");
    let until = Utc::now().timestamp() + 3600;
    std::fs::write(
        &cooldowns_path,
        serde_json::to_vec(&serde_json::json!({
            "chatgpt-main": {
                "kind": "auth_failed",
                "until_unix": until,
                "reason": "stream_error:authentication"
            },
            "other-profile": {
                "kind": "rate_limited",
                "until_unix": until,
                "reason": "stream_error:rate_limit"
            }
        }))
        .unwrap(),
    )
    .unwrap();

    // Exercise the exact /mnt/connections native login handshake used by run_connection_login.
    let shell = crate::cli::connection_setup::open_connection_shell(&bindings).unwrap();
    let request_id = "cli-login-test";
    shell
        .write(
            "/mnt/connections/ctl",
            &serde_json::to_vec(&serde_json::json!({
                "op": "request_native",
                "request": {
                    "id": request_id,
                    "profile_id": "chatgpt-main",
                    "action": "browser_login"
                }
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    respond_native(
        &shell,
        request_id,
        Some("host-managed-auth:chatgpt".into()),
        "ready",
    )
    .await
    .unwrap();

    let after: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&cooldowns_path).unwrap()).unwrap();
    assert!(after.get("chatgpt-main").is_none(), "{after}");
    assert!(after.get("other-profile").is_some(), "{after}");

    // Best-effort clear helper succeeds silently when cooldowns.json is absent.
    let empty_temp = tempfile::tempdir().unwrap();
    let empty_bindings = alan_service_manager::ConnectionStoreBindings::new(
        empty_temp.path().join("connections.toml"),
    )
    .unwrap();
    crate::cli::connection_setup::clear_profile_cooldown_best_effort(
        &empty_bindings,
        "chatgpt-main",
    );
    assert!(
        !empty_bindings
            .directory()
            .unwrap()
            .join("runtime/cooldowns.json")
            .exists()
    );
}
