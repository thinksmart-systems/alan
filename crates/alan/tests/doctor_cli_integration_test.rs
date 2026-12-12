#![cfg_attr(test, allow(clippy::unwrap_used, reason = "test fixtures fail fast"))]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Instant;

use alan_auth::{AuthStorage, AuthStore, ChatgptIdTokenInfo, ChatgptTokenData, StoredChatgptAuth};
use alan_os_host::{HostStorePaths, SecretStore, SystemStorePaths};
use base64::Engine;
use serde_json::json;

fn detected_data_dir(home: &Path, xdg_data: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        xdg_data.to_path_buf()
    }
}

fn alan_doctor(home: &Path, xdg_data: &Path, args: &[&str]) -> Output {
    let output = Command::new(env!("CARGO_BIN_EXE_alan"))
        .env("HOME", home)
        .env("XDG_DATA_HOME", xdg_data)
        .env_remove("ALAN_CONFIG_PATH")
        .env_remove("ALAN_INSTALL_CHANNEL")
        .env_remove("ALAN_NATIVE_CONNECTION_REQUEST_ID")
        .env_remove("ALAN_INSTANCE_RUNTIME_DIR")
        .env_remove("GOOGLE_APPLICATION_CREDENTIALS")
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "alan command failed: status={:?}",
        output.status
    );
    output
}

fn build_jwt(payload: serde_json::Value) -> String {
    let header =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT"}"#);
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload.to_string());
    format!("{header}.{payload}.sig")
}

#[test]
fn doctor_cli_empty_stores_is_readonly_and_fast() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let xdg_data = temp.path().join("xdg");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&xdg_data).unwrap();
    let data_dir = detected_data_dir(&home, &xdg_data);
    std::fs::create_dir_all(&data_dir).unwrap();

    let started = Instant::now();
    let output = alan_doctor(&home, &xdg_data, &["doctor", "--json"]);
    let elapsed = started.elapsed();
    // Allow generous headroom for cold debug-binary process spawn on CI while still
    // catching any accidental remote HTTP calls or blocking loops.
    assert!(
        elapsed.as_secs() < 5,
        "alan doctor --json took unexpectedly long: {elapsed:?}"
    );

    let system = SystemStorePaths::from_data_dir(&data_dir).unwrap();
    let host = HostStorePaths::from_data_dir(&data_dir).unwrap();
    assert!(
        !system.root.exists(),
        "alan doctor must not create System Store"
    );
    assert!(
        !host.credentials.exists(),
        "alan doctor must not create Host Store"
    );

    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["healthy"], true);
    assert_eq!(report["version"]["version"], env!("ALAN_VERSION"));
    assert_eq!(report["version"]["long_version"], env!("ALAN_LONG_VERSION"));
    assert_eq!(report["environment"]["system_store"]["exists"], false);
    assert_eq!(report["environment"]["system_store"]["writable"], true);
    assert_eq!(
        report["connections"]["profiles"].as_array().unwrap().len(),
        0
    );
    assert_eq!(report["rollouts"]["rollout_count"], 0);
}

#[test]
fn doctor_cli_reports_profiles_rollouts_and_never_leaks_secrets() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let xdg_data = temp.path().join("xdg");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&xdg_data).unwrap();
    let data_dir = detected_data_dir(&home, &xdg_data);
    std::fs::create_dir_all(&data_dir).unwrap();

    // Add OpenAI profile and store a secret sentinel directly in Host Store
    // (avoiding passing secret values through command-line args).
    let api_key_sentinel = "sk-live-doctor-integration-secret-value-xyz";
    let _ = alan_doctor(
        &home,
        &xdg_data,
        &[
            "connection",
            "add",
            "openai_responses",
            "--profile",
            "openai-main",
            "--setting",
            "model=gpt-5.4",
            "--default",
        ],
    );
    let host = HostStorePaths::from_data_dir(&data_dir).unwrap();
    std::fs::create_dir_all(&host.credentials).unwrap();
    SecretStore::from_directory(&host.credentials)
        .unwrap()
        .save("openai-main", api_key_sentinel)
        .unwrap();

    // Add ChatGPT profile and seed managed OAuth with secret token sentinels.
    let _ = alan_doctor(
        &home,
        &xdg_data,
        &["connection", "add", "chatgpt", "--profile", "chatgpt-main"],
    );
    std::fs::create_dir_all(host.managed_auth.parent().unwrap()).unwrap();
    let refresh_sentinel = "rt-super-secret-refresh-token-value-abc";
    let id_token = build_jwt(json!({
        "email": "doctor@example.com",
        "https://api.openai.com/auth": {
            "chatgpt_plan_type": "pro",
            "chatgpt_user_id": "user_doc",
            "chatgpt_account_id": "acct_doc"
        }
    }));
    let access_token = build_jwt(json!({"exp": 4_102_444_800_i64}));
    AuthStorage::new(host.managed_auth.clone())
        .unwrap()
        .save(&AuthStore {
            version: 2,
            ext_agent_host_id: None,
            chatgpt_accounts: std::collections::BTreeMap::from([(
                "chatgpt-main".to_string(),
                StoredChatgptAuth::from_tokens(
                    ChatgptTokenData {
                        id_token: ChatgptIdTokenInfo {
                            email: Some("doctor@example.com".to_string()),
                            plan_type: Some("pro".to_string()),
                            user_id: Some("user_doc".to_string()),
                            account_id: Some("acct_doc".to_string()),
                            subject: None,
                            nonce: None,
                            raw_jwt: id_token.clone(),
                        },
                        access_token: access_token.clone(),
                        refresh_token: refresh_sentinel.to_string(),
                    },
                    "oaiapp_doc".to_string(),
                    vec!["chatgpt.tokens.use.direct".to_string()],
                )
                .unwrap(),
            )]),
            google_accounts: std::collections::BTreeMap::new(),
            ..AuthStore::default()
        })
        .unwrap();

    // Verify SecretStore actually has the secret we want to ensure never leaks.
    assert_eq!(
        SecretStore::from_directory(&host.credentials)
            .unwrap()
            .load("openai-main")
            .unwrap()
            .as_deref(),
        Some(api_key_sentinel)
    );

    // Seed one rollout file.
    let system = SystemStorePaths::from_data_dir(&data_dir).unwrap();
    let rollouts_dir = system.agent_runtime().unwrap().rollouts;
    std::fs::create_dir_all(&rollouts_dir).unwrap();
    std::fs::write(rollouts_dir.join("rollout-test-1.jsonl"), "{}\n").unwrap();

    let bindings = system.connection_bindings().unwrap();
    let directory = bindings.directory().unwrap();
    assert!(!bindings.metadata_path.exists());
    assert!(directory.join("accounts/openai-main.toml").is_file());
    let human_out = alan_doctor(&home, &xdg_data, &["doctor"]);
    let human = String::from_utf8(human_out.stdout).unwrap();
    let json_out = alan_doctor(&home, &xdg_data, &["doctor", "--json"]);
    let json_text = String::from_utf8(json_out.stdout).unwrap();

    for forbidden in [api_key_sentinel, refresh_sentinel, &id_token, &access_token] {
        assert!(!human.contains(forbidden), "human output leaked secret");
        assert!(!json_text.contains(forbidden), "json output leaked secret");
    }

    assert!(human.contains("Alan Doctor"));
    assert!(human.contains("openai-main"));
    assert!(human.contains("gpt-5.4"));
    assert!(human.contains("chatgpt-main"));
    assert!(human.contains("rollout-test-1.jsonl"));

    let report: serde_json::Value = serde_json::from_str(&json_text).unwrap();
    assert_eq!(report["healthy"], true);
    assert_eq!(report["connections"]["default_profile"], "openai-main");
    assert_eq!(report["connections"]["metadata_exists"], true);
    assert_eq!(
        report["connections"]["metadata_path"],
        directory.display().to_string()
    );
    assert_eq!(
        report["routing"]["connections_dir"],
        directory.display().to_string()
    );

    assert_eq!(
        report["connections"]["missing_auth_profiles"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(report["rollouts"]["rollout_count"], 1);

    // Once migrated, a reappearing legacy file has no diagnostic authority.
    std::fs::write(&bindings.metadata_path, "invalid legacy metadata").unwrap();
    let reopened: serde_json::Value =
        serde_json::from_slice(&alan_doctor(&home, &xdg_data, &["doctor", "--json"]).stdout)
            .unwrap();
    assert_eq!(reopened["connections"], report["connections"]);
    assert_eq!(
        std::fs::read_to_string(bindings.metadata_path).unwrap(),
        "invalid legacy metadata"
    );
}

#[test]
fn doctor_cli_reads_pre_migration_layouts_without_writing() {
    for root_aggregate in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let xdg_data = temp.path().join("xdg");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&xdg_data).unwrap();
        let system = SystemStorePaths::from_data_dir(&detected_data_dir(&home, &xdg_data)).unwrap();
        let bindings = system.connection_bindings().unwrap();
        let former_dir = bindings.metadata_path.parent().unwrap();

        let metadata = if root_aggregate {
            system.root.join("connections.toml")
        } else {
            bindings.metadata_path.clone()
        };
        std::fs::create_dir_all(metadata.parent().unwrap()).unwrap();
        let profiles = r#"version = 1
default_profile = "legacy-main"

[profiles.legacy-main]
provider = "openai_responses"
credential_id = "legacy-key"

[profiles.legacy-main.settings]
model = "legacy-model"
"#;
        std::fs::write(&metadata, profiles).unwrap();

        let roles_path = former_dir.join("roles.toml");
        if !root_aggregate {
            std::fs::write(
                &roles_path,
                "version = 1\n[system1]\ntarget = \"pools/example\"\n",
            )
            .unwrap();
        }

        let human = String::from_utf8(alan_doctor(&home, &xdg_data, &["doctor"]).stdout).unwrap();
        let report: serde_json::Value =
            serde_json::from_slice(&alan_doctor(&home, &xdg_data, &["doctor", "--json"]).stdout)
                .unwrap();
        assert!(human.contains("legacy-main") && human.contains("legacy-model"));
        assert_eq!(report["connections"]["metadata_exists"], true);
        assert_eq!(
            report["connections"]["metadata_path"],
            metadata.display().to_string()
        );
        assert_eq!(
            report["connections"]["missing_auth_profiles"],
            json!(["legacy-main"])
        );
        if root_aggregate {
            assert_eq!(report["connections"]["default_profile"], "legacy-main");
        } else {
            assert_eq!(
                report["connections"]["default_profile"],
                serde_json::Value::Null
            );
            assert_eq!(report["routing"]["roles"]["system1"], "pools/example");
            assert!(human.contains("pools/example"));
            assert!(roles_path.is_file());
        }
        assert_eq!(std::fs::read_to_string(&metadata).unwrap(), profiles);
        assert!(!bindings.directory().unwrap().exists());
        assert!(!former_dir.join("connections.toml.lock").exists());
        assert!(!metadata.with_extension("toml.migrated").exists());
    }
}

#[test]
fn doctor_marks_corrupt_routing_and_auth_unhealthy() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let xdg = temp.path().join("xdg");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&xdg).unwrap();
    let data = detected_data_dir(&home, &xdg);
    let connections = SystemStorePaths::from_data_dir(&data)
        .unwrap()
        .connection_bindings()
        .unwrap()
        .directory()
        .unwrap();
    std::fs::create_dir_all(connections.join("pools")).unwrap();
    std::fs::write(connections.join("pools/broken.toml"), "[broken").unwrap();
    let host = HostStorePaths::from_data_dir(&data).unwrap();
    std::fs::create_dir_all(host.managed_auth.parent().unwrap()).unwrap();
    std::fs::write(&host.managed_auth, "{broken").unwrap();
    let report: serde_json::Value =
        serde_json::from_slice(&alan_doctor(&home, &xdg, &["doctor", "--json"]).stdout).unwrap();
    assert_eq!(report["healthy"], false);
    assert!(
        report["routing"]["error"]
            .as_str()
            .unwrap()
            .contains("invalid pool document")
    );
    assert_eq!(report["auth_store"]["schema"], "unreadable");
}

#[test]
fn doctor_checks_each_managed_opencode_profile_without_exposing_tokens() {
    use alan_auth::StoredOpencodeAuth;
    use alan_service_manager::ConnectionsFile;

    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let xdg = temp.path().join("xdg");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&xdg).unwrap();
    let data = detected_data_dir(&home, &xdg);
    let bindings = SystemStorePaths::from_data_dir(&data)
        .unwrap()
        .connection_bindings()
        .unwrap();
    let metadata: ConnectionsFile = toml::from_str(
        r#"
        version = 1
        [profiles.go-work]
        provider = "openai_chat_completions_compatible"
        credential_id = "go-grant"
        [profiles.go-work.settings]
        preset = "opencode_go"
        base_url = "https://opencode.ai/zen/go/v1"
        model = "kimi-k3"
        [profiles.zen-work]
        provider = "openai_chat_completions_compatible"
        credential_id = "missing-grant"
        [profiles.zen-work.settings]
        preset = "opencode_zen"
        base_url = "https://opencode.ai/zen/v1"
        model = "deepseek-v4.1-flash-free"
        [credentials.go-grant]
        provider_family = "openai_chat_completions_compatible"
        kind = "managed_oauth"
        label = "OpenCode Go OAuth"
        backend = "host_managed_auth"
        [credentials.missing-grant]
        provider_family = "openai_chat_completions_compatible"
        kind = "managed_oauth"
        label = "OpenCode Zen OAuth"
        backend = "host_managed_auth"
    "#,
    )
    .unwrap();
    metadata.save_to_path(&bindings.metadata_path).unwrap();
    let host = HostStorePaths::from_data_dir(&data).unwrap();
    AuthStorage::new(host.managed_auth)
        .unwrap()
        .upsert_opencode_auth(
            "go-grant",
            StoredOpencodeAuth {
                access_token: "access-sentinel".into(),
                refresh_token: "refresh-sentinel".into(),
                expires_at: None,
                client_id: "opencode-cli".into(),
                console_url: "https://opencode.ai/console".into(),
                org_id: None,
                email: None,
                last_refresh_at: None,
            },
        )
        .unwrap();

    let output = alan_doctor(&home, &xdg, &["doctor", "--json"]);
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["auth_store"]["opencode_accounts"], 1);
    assert_eq!(
        report["connections"]["missing_auth_profiles"],
        json!(["zen-work"])
    );
    let profiles = report["connections"]["profiles"].as_array().unwrap();
    assert_eq!(profiles[0]["auth_kind"], "managed_oauth");
    assert_eq!(profiles[0]["auth_present"], true);
    assert_eq!(profiles[1]["auth_kind"], "managed_oauth");
    assert_eq!(profiles[1]["auth_present"], false);
    assert!(
        profiles[1]["auth_status"]
            .as_str()
            .unwrap()
            .contains("alan login opencode_zen --profile zen-work")
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("-sentinel"));
}
