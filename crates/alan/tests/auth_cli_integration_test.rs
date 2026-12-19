#![allow(clippy::expect_used, reason = "integration test helpers")]
#![cfg_attr(test, allow(clippy::unwrap_used, reason = "test fixtures fail fast"))]

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use alan_auth::{AuthStorage, AuthStore, ChatgptIdTokenInfo, ChatgptTokenData, StoredChatgptAuth};
use alan_os_host::{HostEndpointPaths, HostStorePaths, SecretStore, SystemStorePaths};
use base64::Engine;
use serde_json::json;

fn detected_data_dir(home: &Path, xdg_data: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        xdg_data.to_path_buf()
    }
}

fn runtime_base(root: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        let uid = String::from_utf8(Command::new("id").arg("-u").output().unwrap().stdout).unwrap();
        root.join(format!("alan-os-{}", uid.trim()))
    }
    #[cfg(not(target_os = "macos"))]
    {
        root.join("runtime")
    }
}

fn alan_command(home: &Path, xdg_data: &Path, runtime: &Path, args: &[&str]) -> Output {
    let output = isolated_alan(home, xdg_data, runtime)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "args={args:?} output={output:?}");
    output
}

fn isolated_alan(home: &Path, xdg_data: &Path, runtime: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_alan"));
    command
        .env("HOME", home)
        .env("XDG_DATA_HOME", xdg_data)
        .env("XDG_RUNTIME_DIR", runtime_base(runtime))
        .env("TMPDIR", runtime)
        .env_remove("ALAN_INSTALL_CHANNEL")
        .env_remove("ALAN_NATIVE_CONNECTION_REQUEST_ID")
        .env_remove("ALAN_INSTANCE_RUNTIME_DIR")
        .env_remove("COMMAND_CODE_API_KEY")
        .env_remove("COMMANDCODE_API_KEY")
        .env_remove("TYPESAFE_API_KEY")
        .env_remove("TYPESAFE_AI_API_KEY");
    command
}

fn build_jwt(payload: serde_json::Value) -> String {
    let header =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT"}"#);
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload.to_string());
    format!("{header}.{payload}.sig")
}

fn seed_chatgpt_auth(data_dir: &Path, credential_id: &str) {
    let host_store = alan_os_host::HostStorePaths::from_data_dir(data_dir).unwrap();
    std::fs::create_dir_all(host_store.managed_auth.parent().unwrap()).unwrap();
    let storage = AuthStorage::new(host_store.managed_auth).unwrap();
    let id_token = build_jwt(json!({
        "email": "user@example.com",
        "https://api.openai.com/auth": {
            "chatgpt_plan_type": "pro",
            "chatgpt_user_id": "user_123",
            "chatgpt_account_id": "acct_123"
        }
    }));
    let access_token = build_jwt(json!({"exp": 4_102_444_800_i64}));

    storage
        .save(&AuthStore {
            version: 2,
            ext_agent_host_id: Some("urn:uuid:e61bbe28-07ef-466d-8e5d-a344f94ab305".into()),
            chatgpt_accounts: std::collections::BTreeMap::from([(
                credential_id.to_string(),
                StoredChatgptAuth::from_tokens(
                    ChatgptTokenData {
                        id_token: ChatgptIdTokenInfo {
                            email: Some("user@example.com".to_string()),
                            plan_type: Some("pro".to_string()),
                            user_id: Some("user_123".to_string()),
                            account_id: Some("acct_123".to_string()),
                            subject: None,
                            nonce: None,
                            raw_jwt: id_token,
                        },
                        access_token,
                        refresh_token: "refresh_token".to_string(),
                    },
                    "oaiapp_123".to_string(),
                    vec!["chatgpt.tokens.use.direct".to_string()],
                )
                .unwrap(),
            )]),
            google_accounts: std::collections::BTreeMap::new(),
            ..AuthStore::default()
        })
        .unwrap();
}

#[test]
fn connection_cli_uses_the_connection_service_without_starting_a_host_or_root() {
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let runtime = temp.path().join("runtime-root");
    let home = temp.path().join("home");
    let xdg_data = temp.path().join("data");
    std::fs::create_dir_all(&runtime).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let paths = HostEndpointPaths::from_runtime_dir(&runtime_base(&runtime)).unwrap();

    alan_command(
        &home,
        &xdg_data,
        &runtime,
        &["connection", "add", "chatgpt", "--profile", "chatgpt-main"],
    );
    let data = detected_data_dir(&home, &xdg_data);
    seed_chatgpt_auth(&data, "chatgpt-main");
    let storage = AuthStorage::new(
        alan_os_host::HostStorePaths::from_data_dir(&data)
            .unwrap()
            .managed_auth,
    )
    .unwrap();
    let named = storage.chatgpt_auth("chatgpt-main").unwrap().unwrap();
    storage
        .upsert_chatgpt_auth(alan_auth::DEFAULT_CHATGPT_CREDENTIAL_ID, named)
        .unwrap();
    let show = alan_command(
        &home,
        &xdg_data,
        &runtime,
        &["connection", "show", "chatgpt-main"],
    );
    let stdout = String::from_utf8_lossy(&show.stdout);
    assert!(stdout.contains("profile_id: chatgpt-main"));
    assert!(stdout.contains("provider: chatgpt"));
    assert!(stdout.contains("credential: configured"));
    assert!(!stdout.contains("user_123"));
    assert!(!stdout.contains("user@example.com"));

    let current = alan_command(&home, &xdg_data, &runtime, &["connection", "current"]);
    assert!(String::from_utf8_lossy(&current.stdout).contains("effective_profile: chatgpt-main"));
    let logout = alan_command(
        &home,
        &xdg_data,
        &runtime,
        &["connection", "logout", "chatgpt-main"],
    );
    assert!(
        String::from_utf8_lossy(&logout.stdout).contains("Removed credentials for chatgpt-main.")
    );
    assert!(storage.chatgpt_auth("chatgpt-main").unwrap().is_none());
    assert!(
        storage
            .chatgpt_auth(alan_auth::DEFAULT_CHATGPT_CREDENTIAL_ID)
            .unwrap()
            .is_some()
    );

    alan_command(
        &home,
        &xdg_data,
        &runtime,
        &[
            "connection",
            "add",
            "openai_responses",
            "--profile",
            "openai-main",
            "--credential",
            "original-secret",
        ],
    );
    alan_command(
        &home,
        &xdg_data,
        &runtime,
        &[
            "connection",
            "edit",
            "openai-main",
            "--credential",
            "replacement-secret",
            "--setting",
            "base_url=https://example.test/v1",
        ],
    );
    alan_command(
        &home,
        &xdg_data,
        &runtime,
        &[
            "connection",
            "set-secret",
            "openai-main",
            "--value",
            "sk-replacement",
        ],
    );
    set_piped_secret(&home, &xdg_data, &runtime);
    let data = detected_data_dir(&home, &xdg_data);
    let host = alan_os_host::HostStorePaths::from_data_dir(&data).unwrap();
    let secrets = alan_os_host::SecretStore::from_directory(&host.credentials).unwrap();
    assert!(secrets.load("replacement-secret").unwrap().as_deref() == Some("sk-unauthorized"));

    // Anthropic is not a first-party catalog provider, but its wire protocol is built in:
    // `connection add anthropic` works without a Quartermaster package and is not listed
    // among `first_party_providers`.
    let anthropic_add = Command::new(env!("CARGO_BIN_EXE_alan"))
        .env("HOME", &home)
        .env("XDG_DATA_HOME", &xdg_data)
        .env("XDG_RUNTIME_DIR", runtime_base(&runtime))
        .env("TMPDIR", &runtime)
        .env_remove("ALAN_INSTALL_CHANNEL")
        .args(["connection", "add", "anthropic"])
        .output()
        .unwrap();
    assert!(anthropic_add.status.success());
    let listed = alan_command(&home, &xdg_data, &runtime, &["connection", "list"]);
    let listed_out = String::from_utf8_lossy(&listed.stdout);
    assert!(listed_out.contains(
        "openai-main | provider=openai_responses | endpoint=https://example.test/v1 | credential=configured"
    ));
    assert!(listed_out.contains("first_party_providers: openai_responses"));
    assert!(!listed_out.contains("first_party_providers: openai_responses, anthropic"));

    assert!(
        !paths.root.exists(),
        "metadata commands created a Host endpoint"
    );
    let system = SystemStorePaths::from_data_dir(&data).unwrap();
    let bindings = system.connection_bindings().unwrap();
    let directory = bindings.directory().unwrap();
    let account = std::fs::read_to_string(directory.join("accounts/openai-main.toml")).unwrap();
    assert!(account.contains("replacement-secret"));
    assert!(account.contains("https://example.test/v1"));
    assert!(!account.contains("sk-unauthorized"));
    assert!(directory.join("accounts/chatgpt-main.toml").is_file());
    assert!(directory.join("roles.toml").is_file());
    assert!(!bindings.metadata_path.exists());
    assert!(!system.service("agent-runtime").unwrap().exists());

    let missing_target = Command::new(env!("CARGO_BIN_EXE_alan"))
        .env("HOME", &home)
        .env("XDG_DATA_HOME", &xdg_data)
        .env("XDG_RUNTIME_DIR", runtime_base(&runtime))
        .env("TMPDIR", &runtime)
        .env_remove("ALAN_INSTALL_CHANNEL")
        .env("ALAN_NATIVE_CONNECTION_REQUEST_ID", "pending-request")
        .env_remove("ALAN_INSTANCE_RUNTIME_DIR")
        .args(["connection", "logout", "chatgpt-main"])
        .output()
        .unwrap();
    assert!(!missing_target.status.success());
    assert!(
        String::from_utf8_lossy(&missing_target.stderr)
            .contains("select a live Alan instance with ALAN_INSTANCE_RUNTIME_DIR")
    );
    assert!(!paths.root.exists());
}

fn set_piped_secret(home: &Path, xdg_data: &Path, runtime: &Path) {
    let mut pipe_child = Command::new(env!("CARGO_BIN_EXE_alan"))
        .env("HOME", home)
        .env("XDG_DATA_HOME", xdg_data)
        .env("XDG_RUNTIME_DIR", runtime_base(runtime))
        .env("TMPDIR", runtime)
        .env_remove("ALAN_INSTALL_CHANNEL")
        .args(["connection", "set-secret", "openai-main"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write as _;
        pipe_child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(b"sk-unauthorized\n")
            .unwrap();
    }
    let pipe_out = pipe_child.wait_with_output().unwrap();
    assert!(
        pipe_out.status.success(),
        "piped set-secret failed: {}",
        String::from_utf8_lossy(&pipe_out.stderr)
    );
}

#[test]
fn connection_cli_tests_replacement_credentials_against_provider() {
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let runtime = temp.path().join("runtime-root");
    let home = temp.path().join("home");
    let xdg_data = temp.path().join("data");
    std::fs::create_dir_all(&runtime).unwrap();
    std::fs::create_dir_all(&home).unwrap();

    let mock_addr = spawn_models_mock_server("sk-replacement");
    let base_setting = format!("base_url=http://{mock_addr}/v1");
    alan_command(
        &home,
        &xdg_data,
        &runtime,
        &[
            "connection",
            "add",
            "openai_responses",
            "--profile",
            "openai-main",
            "--setting",
            &base_setting,
            "--credential",
            "replacement-secret",
        ],
    );
    alan_command(
        &home,
        &xdg_data,
        &runtime,
        &[
            "connection",
            "set-secret",
            "openai-main",
            "--value",
            "sk-replacement",
        ],
    );
    let tested = alan_command(
        &home,
        &xdg_data,
        &runtime,
        &["connection", "test", "openai-main"],
    );
    assert!(String::from_utf8_lossy(&tested.stdout).contains("status: success"));
    // Invalid key fails real connectivity/auth check, while piped stdin updates the secret cleanly.
    set_piped_secret(&home, &xdg_data, &runtime);
    let failed_test = Command::new(env!("CARGO_BIN_EXE_alan"))
        .env("HOME", &home)
        .env("XDG_DATA_HOME", &xdg_data)
        .env("XDG_RUNTIME_DIR", runtime_base(&runtime))
        .env("TMPDIR", &runtime)
        .env_remove("ALAN_INSTALL_CHANNEL")
        .args(["connection", "test", "openai-main"])
        .output()
        .unwrap();
    assert!(!failed_test.status.success());
    assert!(
        String::from_utf8_lossy(&failed_test.stderr).contains("authentication failed"),
        "expected HTTP auth error, got: {}",
        String::from_utf8_lossy(&failed_test.stderr)
    );
}

fn spawn_models_mock_server(expected_token: &str) -> std::net::SocketAddr {
    use std::io::{Read as _, Write as _};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind mock listener");
    let addr = listener.local_addr().expect("mock listener addr");
    let expected = format!("authorization: bearer {expected_token}");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                }
            }
            let req = String::from_utf8_lossy(&buf).to_ascii_lowercase();
            let has_auth = req.lines().any(|line| line.starts_with("authorization:"));
            let authorized = !has_auth || req.lines().any(|line| line.trim() == expected);
            let response = if authorized {
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"data\":[]}"
            } else {
                "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            };
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });
    addr
}

#[test]
fn connection_edit_merges_settings_chatgpt_test_validates_token_and_login_openai_imports_env() {
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let runtime = temp.path().join("runtime-root");
    let home = temp.path().join("home");
    let xdg_data = temp.path().join("data");
    std::fs::create_dir_all(&runtime).unwrap();
    std::fs::create_dir_all(&home).unwrap();

    let mock_addr = spawn_models_mock_server("sk-merged");
    let base_setting = format!("base_url=http://{mock_addr}/v1");
    alan_command(
        &home,
        &xdg_data,
        &runtime,
        &[
            "connection",
            "add",
            "openai_responses",
            "--profile",
            "openai-main",
            "--setting",
            &base_setting,
        ],
    );
    alan_command(
        &home,
        &xdg_data,
        &runtime,
        &[
            "connection",
            "set-secret",
            "openai-main",
            "--value",
            "sk-merged",
        ],
    );
    // Partial edit of `model` only must merge and preserve `base_url`!
    alan_command(
        &home,
        &xdg_data,
        &runtime,
        &[
            "connection",
            "edit",
            "openai-main",
            "--setting",
            "model=gpt-5.2",
        ],
    );
    let tested = alan_command(
        &home,
        &xdg_data,
        &runtime,
        &["connection", "test", "openai-main"],
    );
    assert!(String::from_utf8_lossy(&tested.stdout).contains("status: success"));

    // Top-level `alan login openai` imports OPENAI_API_KEY in non-TTY mode.
    let login_out = Command::new(env!("CARGO_BIN_EXE_alan"))
        .env("HOME", &home)
        .env("XDG_DATA_HOME", &xdg_data)
        .env("XDG_RUNTIME_DIR", runtime_base(&runtime))
        .env("TMPDIR", &runtime)
        .env("OPENAI_API_KEY", "sk-env-imported")
        .env_remove("ALAN_INSTALL_CHANNEL")
        .args(["login", "openai", "--profile", "openai-env"])
        .output()
        .unwrap();
    assert!(
        login_out.status.success(),
        "alan login openai failed: {}",
        String::from_utf8_lossy(&login_out.stderr)
    );
    let login_stdout = String::from_utf8_lossy(&login_out.stdout);
    assert!(login_stdout.contains("Connected openai-env"));

    // ChatGPT connection test checks real endpoint auth when logged in.
    let chatgpt_base = format!("base_url=http://{mock_addr}");
    alan_command(
        &home,
        &xdg_data,
        &runtime,
        &[
            "connection",
            "add",
            "chatgpt",
            "--profile",
            "chatgpt-fail",
            "--setting",
            &chatgpt_base,
        ],
    );
    let chatgpt_fail = Command::new(env!("CARGO_BIN_EXE_alan"))
        .env("HOME", &home)
        .env("XDG_DATA_HOME", &xdg_data)
        .env("XDG_RUNTIME_DIR", runtime_base(&runtime))
        .env("TMPDIR", &runtime)
        .env_remove("ALAN_INSTALL_CHANNEL")
        .args(["connection", "test", "chatgpt-fail"])
        .output()
        .unwrap();
    assert!(!chatgpt_fail.status.success());

    // Now seed valid JWT with a mismatched Bearer token -> must fail HTTP 401 instead of faking success.
    seed_chatgpt_auth(&detected_data_dir(&home, &xdg_data), "chatgpt-fail");
    let chatgpt_http_fail = Command::new(env!("CARGO_BIN_EXE_alan"))
        .env("HOME", &home)
        .env("XDG_DATA_HOME", &xdg_data)
        .env("XDG_RUNTIME_DIR", runtime_base(&runtime))
        .env("TMPDIR", &runtime)
        .env_remove("ALAN_INSTALL_CHANNEL")
        .args(["connection", "test", "chatgpt-fail"])
        .output()
        .unwrap();
    assert!(!chatgpt_http_fail.status.success());
    assert!(
        String::from_utf8_lossy(&chatgpt_http_fail.stderr).contains("authentication failed"),
        "expected HTTP 401 from mock server, got: {}",
        String::from_utf8_lossy(&chatgpt_http_fail.stderr)
    );
}

#[test]
fn named_google_logout_removes_its_credential_and_preserves_default_oauth() {
    use alan_service_manager::{
        ConnectionCredential, ConnectionProfile, ConnectionsFile, CredentialKind,
        default_credential_backend,
    };
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let home = temp.path().join("home");
    let xdg = temp.path().join("data");
    std::fs::create_dir_all(&home).unwrap();
    let data = detected_data_dir(&home, &xdg);
    let provider = alan_agent_engine::LlmProvider::GoogleGeminiGenerateContent;
    let kind = CredentialKind::AmbientCloudAuth;
    let mut connections = ConnectionsFile::default();
    connections.credentials.insert(
        "work-google".into(),
        ConnectionCredential {
            kind,
            provider_family: provider,
            label: "Work Google".into(),
            backend: default_credential_backend(kind).into(),
        },
    );
    connections.profiles.insert(
        "work-vertex".into(),
        ConnectionProfile {
            provider,
            label: None,
            credential_id: Some("work-google".into()),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            source: "managed".into(),
            settings: std::collections::BTreeMap::from([(
                "project_id".into(),
                "work-project".into(),
            )]),
        },
    );
    let bindings = SystemStorePaths::from_data_dir(&data)
        .unwrap()
        .connection_bindings()
        .unwrap();
    connections.save_to_path(&bindings.metadata_path).unwrap();
    let host = alan_os_host::HostStorePaths::from_data_dir(&data).unwrap();
    let storage = AuthStorage::new(host.managed_auth).unwrap();
    let token = || alan_auth::StoredGoogleAuth {
        refresh_token: "mock-google-refresh".into(),
        access_token: "mock-google-access".into(),
        expires_at: None,
        client_id: None,
        client_secret: None,
        token_uri: None,
        email: None,
        last_refresh_at: None,
    };
    storage.upsert_google_auth("work-google", token()).unwrap();
    storage
        .upsert_google_auth(alan_auth::DEFAULT_GOOGLE_CREDENTIAL_ID, token())
        .unwrap();
    alan_command(
        &home,
        &xdg,
        temp.path(),
        &["account", "logout", "work-vertex"],
    );
    assert!(storage.google_auth("work-google").unwrap().is_none());
    assert!(
        storage
            .google_auth(alan_auth::DEFAULT_GOOGLE_CREDENTIAL_ID)
            .unwrap()
            .is_some()
    );
}

#[test]
fn login_api_key_presets_store_canonical_settings_and_keep_named_accounts_separate() {
    use alan_service_manager::ProviderPreset;
    use std::io::Write as _;

    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let home = temp.path().join("home");
    let xdg = temp.path().join("data");
    std::fs::create_dir_all(&home).unwrap();
    let data_dir = detected_data_dir(&home, &xdg);
    let bindings = SystemStorePaths::from_data_dir(&data_dir)
        .unwrap()
        .connection_bindings()
        .unwrap();

    for (name, env_var, model) in [
        (
            "commandcode",
            "COMMANDCODE_API_KEY",
            "deepseek/deepseek-v4-flash",
        ),
        ("opencode_go", "OPENCODE_API_KEY", "kimi-k3"),
        (
            "opencode_zen",
            "OPENCODE_API_KEY",
            "deepseek-v4.1-flash-free",
        ),
        ("deepseek", "DEEPSEEK_API_KEY", "deepseek-flash"),
    ] {
        for (profile, key) in [
            (format!("{name}-main"), "first-key"),
            (format!("{name}-2"), "second-key"),
            (format!("{name}-3"), "third-key"),
        ] {
            let output = isolated_alan(&home, &xdg, temp.path())
                .env(env_var, format!(" {key} "))
                .args(["login", name])
                .output()
                .unwrap();
            assert!(output.status.success(), "{name}: {output:?}");
            assert!(
                String::from_utf8_lossy(&output.stdout).contains(&format!("Connected {profile}"))
            );
        }

        let custom = format!("{name}-work");
        let manual_key = if name == "opencode_zen" {
            "public"
        } else {
            "manual-key"
        };
        let mut child = isolated_alan(&home, &xdg, temp.path())
            .env_remove(env_var)
            .args(["login", name, "--profile", &custom])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(child.stdin.take().unwrap(), "{manual_key}").unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{name}: {output:?}");
        if name == "opencode_zen" {
            assert!(String::from_utf8_lossy(&output.stdout).contains("Enter `public`"));
        }

        let connections = bindings
            .inspect()
            .unwrap()
            .read_metadata()
            .unwrap()
            .unwrap();
        let secret_store = SecretStore::from_directory(
            &HostStorePaths::from_data_dir(&data_dir)
                .unwrap()
                .credentials,
        )
        .unwrap();
        let preset = ProviderPreset::from_name(name).unwrap();
        let driver = preset.preferred_driver();
        assert_eq!(
            connections.default_profile.as_deref(),
            Some(custom.as_str())
        );
        for (id, key) in [
            (format!("{name}-main"), "first-key"),
            (format!("{name}-2"), "second-key"),
            (format!("{name}-3"), "third-key"),
            (custom, manual_key),
        ] {
            let profile = &connections.profiles[&id];
            assert_eq!(profile.settings["preset"], name);
            assert_eq!(profile.settings["driver"], driver.as_str());
            assert_eq!(
                profile.settings["base_url"],
                preset.base_url(driver).unwrap()
            );
            assert_eq!(profile.settings["model"], model);
            let credential_id = profile.credential_id.as_deref().unwrap();
            assert_eq!(
                secret_store.load(credential_id).unwrap().as_deref(),
                Some(key)
            );
        }
    }

    let commandcode = isolated_alan(&home, &xdg, temp.path())
        .env("COMMAND_CODE_API_KEY", "preferred-key")
        .env("COMMANDCODE_API_KEY", "alternate-key")
        .args([
            "login",
            "commandcode",
            "--no-browser",
            "--profile",
            "commandcode-preferred",
        ])
        .output()
        .unwrap();
    assert!(commandcode.status.success(), "{commandcode:?}");

    let replacement = isolated_alan(&home, &xdg, temp.path())
        .env("DEEPSEEK_API_KEY", "replacement-key")
        .args(["login", "deepseek", "--profile", "deepseek-main"])
        .output()
        .unwrap();
    assert!(replacement.status.success(), "{replacement:?}");
    let collision = isolated_alan(&home, &xdg, temp.path())
        .env("OPENCODE_API_KEY", "unrelated-key")
        .args(["login", "opencode_go", "--profile", "deepseek-main"])
        .output()
        .unwrap();
    assert!(!collision.status.success());
    assert!(String::from_utf8_lossy(&collision.stderr).contains("does not belong"));

    let metadata = bindings
        .inspect()
        .unwrap()
        .read_metadata()
        .unwrap()
        .unwrap();
    let host = HostStorePaths::from_data_dir(&data_dir).unwrap();
    let secrets = SecretStore::from_directory(&host.credentials).unwrap();
    for (id, key) in [
        ("deepseek-main", "replacement-key"),
        ("deepseek-2", "second-key"),
        ("commandcode-preferred", "preferred-key"),
    ] {
        let profile = &metadata.profiles[id];
        assert_eq!(
            secrets
                .load(profile.credential_id.as_deref().unwrap())
                .unwrap()
                .as_deref(),
            Some(key)
        );
    }
}

#[test]
fn typesafe_login_imports_both_env_aliases_and_preserves_the_chat_default() {
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let home = temp.path().join("home");
    let xdg = temp.path().join("data");
    std::fs::create_dir_all(&home).unwrap();
    alan_command(
        &home,
        &xdg,
        temp.path(),
        &[
            "connection",
            "add",
            "openai_responses",
            "--profile",
            "chat-main",
        ],
    );
    let data = detected_data_dir(&home, &xdg);
    let bindings = SystemStorePaths::from_data_dir(&data)
        .unwrap()
        .connection_bindings()
        .unwrap();
    let host = HostStorePaths::from_data_dir(&data).unwrap();
    let secrets = SecretStore::from_directory(&host.credentials).unwrap();

    for (provider, var, profile, key) in [
        ("jev", "TYPESAFE_AI_API_KEY", "jev-primary", "primary-key"),
        ("typesafe", "TYPESAFE_API_KEY", "jev-other", "other-key"),
    ] {
        let output = isolated_alan(&home, &xdg, temp.path())
            .env(var, key)
            .args(["login", provider, "--profile", profile])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");

        let metadata = bindings
            .inspect()
            .unwrap()
            .read_metadata()
            .unwrap()
            .unwrap();
        let resolved = metadata.resolve_profile(Some(profile)).unwrap();
        assert_eq!(metadata.default_profile.as_deref(), Some("chat-main"));
        assert_eq!(resolved.provider.as_str(), "typesafe");
        assert_eq!(resolved.settings["preset"], "typesafe");
        assert_eq!(resolved.settings["driver"], "decisions_native");
        assert_eq!(resolved.settings["model"], "jev-1.13.0");
        assert_eq!(
            secrets
                .load(&resolved.credential_id.unwrap())
                .unwrap()
                .as_deref(),
            Some(key)
        );
        assert_eq!(
            bindings.read_roles().unwrap().system1.unwrap().target,
            "accounts/jev-primary/call/jev-1.13.0",
        );
    }
}

#[test]
fn connection_test_uses_opencode_bearer_and_org_from_managed_auth() {
    use alan_auth::StoredOpencodeAuth;
    use alan_os_host::SystemStorePaths;
    use alan_service_manager::{ConnectionsFile, CredentialKind, default_credential_backend};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let home = temp.path().join("home");
    let xdg = temp.path().join("data");
    std::fs::create_dir_all(&home).unwrap();
    let data = detected_data_dir(&home, &xdg);
    let host = HostStorePaths::from_data_dir(&data).unwrap();
    let bindings = SystemStorePaths::from_data_dir(&data)
        .unwrap()
        .connection_bindings()
        .unwrap();
    let auth = AuthStorage::new(host.managed_auth).unwrap();
    auth.upsert_opencode_auth(
        "go-grant",
        StoredOpencodeAuth {
            access_token: "test-bearer".into(),
            refresh_token: "test-refresh".into(),
            expires_at: Some(chrono::Utc::now() + chrono::TimeDelta::hours(1)),
            client_id: "opencode-cli".into(),
            console_url: "https://opencode.ai/console".into(),
            org_id: Some("test-org".into()),
            email: None,
            last_refresh_at: None,
        },
    )
    .unwrap();

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let mut metadata: ConnectionsFile = toml::from_str(&format!(
        r#"
        version = 1
        [profiles.go-work]
        provider = "openai_chat_completions_compatible"
        credential_id = "go-grant"
        [profiles.go-work.settings]
        preset = "opencode_go"
        driver = "openai_chat"
        base_url = "http://{addr}/zen/go/v1/"
        model = "kimi-k3"
        [credentials.go-grant]
        provider_family = "openai_chat_completions_compatible"
        kind = "managed_oauth"
        label = "OpenCode OAuth"
        backend = "{}"
        "#,
        default_credential_backend(CredentialKind::ManagedOauth)
    ))
    .unwrap();
    metadata.default_profile = Some("go-work".into());
    metadata.save_to_path(&bindings.metadata_path).unwrap();

    let (headers_tx, headers_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        let mut headers = String::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                break;
            }
            headers.push_str(&line.to_ascii_lowercase());
        }
        reader
            .get_mut()
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
        headers_tx.send(headers).unwrap();
    });
    let output = isolated_alan(&home, &xdg, temp.path())
        .env("NO_PROXY", "127.0.0.1")
        .args(["connection", "test", "go-work"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let headers = headers_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(headers.starts_with("get /zen/go/v1/models http/1.1\r\n"));
    assert!(headers.contains("authorization: bearer test-bearer\r\n"));
    assert!(headers.contains("x-opencode-org-id: test-org\r\n"));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("test-bearer"));
}
