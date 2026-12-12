#![cfg_attr(test, allow(clippy::unwrap_used, reason = "test fixtures fail fast"))]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn detected_data_dir(home: &Path, xdg_data: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        xdg_data.to_path_buf()
    }
}

fn alan_command(home: &Path, xdg_data: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_alan"));
    command
        .env("HOME", home)
        .env("XDG_DATA_HOME", xdg_data)
        .env_remove("ALAN_CONFIG_PATH")
        .env_remove("ALAN_INSTALL_CHANNEL")
        .env_remove("ALAN_NATIVE_CONNECTION_REQUEST_ID")
        .env_remove("ALAN_INSTANCE_RUNTIME_DIR");
    command
}

fn alan(home: &Path, xdg_data: &Path, args: &[&str]) -> Output {
    alan_command(home, xdg_data).args(args).output().unwrap()
}

fn ok(home: &Path, xdg_data: &Path, args: &[&str]) -> String {
    let output = alan(home, xdg_data, args);
    assert!(
        output.status.success(),
        "args={args:?}\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let xdg = temp.path().join("xdg");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&xdg).unwrap();
    let data = detected_data_dir(&home, &xdg);
    std::fs::create_dir_all(&data).unwrap();
    let connections = alan_os_host::SystemStorePaths::from_data_dir(&data)
        .unwrap()
        .connection_bindings()
        .unwrap()
        .directory()
        .unwrap();
    (temp, home, xdg, connections)
}

fn write_pool(connections: &Path, id: &str, strategy: &str, account: &str, model: &str) {
    std::fs::create_dir_all(connections.join("pools")).unwrap();
    std::fs::write(
        connections.join(format!("pools/{id}.toml")),
        format!(
            "version = 1\nid = \"{id}\"\nstrategy = \"{strategy}\"\ncross_model_fallback = false\n\n[[candidates]]\naccount = \"{account}\"\nmodel = \"{model}\"\n"
        ),
    )
    .unwrap();
}

#[test]
fn account_add_list_show_and_remove_round_trip() {
    let (_temp, home, xdg, connections) = fixture();
    let created = ok(
        &home,
        &xdg,
        &[
            "account",
            "add",
            "openai_responses",
            "--account",
            "work-main",
            "--setting",
            "model=gpt-5.4",
            "--default",
        ],
    );
    assert!(
        created.contains("Created connection profile work-main"),
        "{created}"
    );
    assert!(connections.join("accounts/work-main.toml").is_file());

    let list = ok(&home, &xdg, &["account", "list"]);
    assert!(list.contains("work-main"), "{list}");
    assert!(list.contains("provider=openai_responses"), "{list}");
    assert!(list.contains("model=gpt-5.4"), "{list}");
    assert!(list.contains("default"), "{list}");

    let show = ok(&home, &xdg, &["account", "show", "work-main"]);
    assert!(show.contains("account: work-main"), "{show}");
    assert!(show.contains("quota unknown"), "{show}");

    let removed = ok(&home, &xdg, &["account", "remove", "work-main"]);
    assert!(removed.contains("Removed account work-main"), "{removed}");
    assert!(!connections.join("accounts/work-main.toml").is_file());
    let list = ok(&home, &xdg, &["account", "list"]);
    assert!(list.contains("No accounts configured."), "{list}");
}

#[test]
fn account_quota_and_cooldown_are_inspectable_and_clearable() {
    let (_temp, home, xdg, connections) = fixture();
    ok(
        &home,
        &xdg,
        &["account", "add", "openai_responses", "--account", "acc1"],
    );
    std::fs::create_dir_all(connections.join("runtime")).unwrap();
    std::fs::write(
        connections.join("runtime/quotas.json"),
        serde_json::json!({
            "acc1": {
                "preset": "openai",
                "captured_at_unix": 1_900_000_000,
                "availability": "reported",
                "windows": [{"id": "5h", "unit": "tokens", "remaining": 100.0, "resets_at_unix": 1_900_000_100}],
                "balance": {"kind": "reported", "amount": 12.34, "currency": "USD"}
            }
        })
        .to_string(),
    )
    .unwrap();
    let future = chrono::Utc::now().timestamp() + 120;
    std::fs::write(
        connections.join("runtime/cooldowns.json"),
        serde_json::json!({
            "acc1": {"kind": "rate_limited", "until_unix": future, "reason": "429"}
        })
        .to_string(),
    )
    .unwrap();

    let quota = ok(&home, &xdg, &["account", "quota", "acc1"]);
    assert!(quota.contains("quota reported"), "{quota}");
    assert!(quota.contains("window 5h"), "{quota}");
    assert!(quota.contains("balance: $12.34 USD"), "{quota}");
    let list = ok(&home, &xdg, &["account", "list"]);
    assert!(list.contains("balance=$12.34 USD"), "{list}");
    assert!(list.contains("windows=5h 100 tokens"), "{list}");
    let offline = ok(&home, &xdg, &["account", "quota", "acc1", "--refresh"]);
    assert!(offline.contains("acc1: quota unknown"), "{offline}");
    let updated: serde_json::Value =
        serde_json::from_slice(&std::fs::read(connections.join("runtime/quotas.json")).unwrap())
            .unwrap();
    assert_eq!(updated["acc1"]["availability"], "unknown");
    let missing = alan(&home, &xdg, &["account", "quota", "missing", "--refresh"]);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("unknown account"));

    let cooldown = ok(&home, &xdg, &["account", "cooldown", "acc1"]);
    assert!(cooldown.contains("kind=rate_limited"), "{cooldown}");

    let cleared = ok(&home, &xdg, &["account", "cooldown", "acc1", "--clear"]);
    assert!(
        cleared.contains("Recorded cooldown clear for 1 account(s)"),
        "{cleared}"
    );
    let after = ok(&home, &xdg, &["account", "cooldown", "acc1"]);
    assert!(after.contains("no active cooldown"), "{after}");
}

#[test]
fn pool_create_edit_remove_preserves_omitted_fields_and_protects_bound_pools() {
    let (_temp, home, xdg, connections) = fixture();
    ok(
        &home,
        &xdg,
        &["account", "add", "openrouter", "--account", "router"],
    );
    ok(
        &home,
        &xdg,
        &["account", "add", "openai", "--account", "work"],
    );
    let create = [
        "pool",
        "create",
        "coding",
        "--strategy",
        "quota_aware",
        "--candidate",
        "router/vendor/model",
        "--candidate",
        "work/gpt-5.4",
        "--cross-model-fallback",
    ];
    ok(&home, &xdg, &create);
    let path = connections.join("pools/coding.toml");
    let pool = || {
        toml::from_str::<alan_service_manager::PoolFile>(&std::fs::read_to_string(&path).unwrap())
            .unwrap()
    };
    let initial = pool();
    assert_eq!(initial.strategy, "quota_aware");
    assert!(initial.cross_model_fallback);
    assert_eq!(initial.candidates[0].model, "vendor/model");
    assert_eq!(initial.candidates[1].account, "work");

    let duplicate = alan(
        &home,
        &xdg,
        &[
            "pool",
            "create",
            "coding",
            "--strategy",
            "ordered",
            "--candidate",
            "work/gpt-5.4",
        ],
    );
    assert!(!duplicate.status.success());
    assert!(
        String::from_utf8_lossy(&duplicate.stderr).contains("Routing pool `coding` already exists")
    );
    assert_eq!(pool(), initial);

    ok(
        &home,
        &xdg,
        &["pool", "edit", "coding", "--strategy", "calibrated_first"],
    );
    let edited = pool();
    assert_eq!(edited.strategy, "calibrated_first");
    assert_eq!(edited.candidates, initial.candidates);
    assert!(edited.cross_model_fallback);
    for candidate in ["router", "router/", "missing/model"] {
        let invalid = alan(
            &home,
            &xdg,
            &["pool", "edit", "coding", "--candidate", candidate],
        );
        assert!(!invalid.status.success(), "{candidate}");
        assert_eq!(pool(), edited);
    }
    ok(
        &home,
        &xdg,
        &[
            "pool",
            "edit",
            "coding",
            "--candidate",
            "work/gpt-5.4",
            "--no-cross-model-fallback",
        ],
    );
    let edited = pool();
    assert_eq!(edited.strategy, "calibrated_first");
    assert_eq!(edited.candidates.len(), 1);
    assert_eq!(edited.candidates[0].account, "work");
    assert!(!edited.cross_model_fallback);

    ok(&home, &xdg, &["role", "set", "system1", "pools/coding"]);
    let refused = alan(&home, &xdg, &["pool", "remove", "coding"]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("bound to role `system1`"));
    assert!(path.is_file());
    ok(&home, &xdg, &["role", "clear", "system1"]);
    ok(&home, &xdg, &["pool", "pin", "coding", "work"]);
    ok(&home, &xdg, &["pool", "remove", "coding"]);
    assert!(!path.exists());
    let affinity: serde_json::Value =
        serde_json::from_slice(&std::fs::read(connections.join("runtime/affinity.json")).unwrap())
            .unwrap();
    assert!(affinity["pools"].get("coding").is_none());
    let missing = alan(&home, &xdg, &["pool", "remove", "coding"]);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("Unknown routing pool"));
}

#[test]
fn pool_create_and_edit_reject_unsupported_strategy() {
    let (_temp, home, xdg, _) = fixture();
    for action in ["create", "edit"] {
        let invalid = alan(
            &home,
            &xdg,
            &[
                "pool",
                action,
                "coding",
                "--strategy",
                "round_robin",
                "--candidate",
                "work/gpt-5.4",
            ],
        );
        assert_eq!(invalid.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&invalid.stderr);
        assert!(
            stderr.contains("invalid value 'round_robin' for '--strategy"),
            "{stderr}"
        );
        assert!(
            stderr.contains("ordered, quota_aware, calibrated_first"),
            "{stderr}"
        );
    }
}

#[test]
fn pool_pin_unpin_and_clear_affinity_persist_operator_intent() {
    let (_temp, home, xdg, connections) = fixture();
    let legacy = connections.parent().unwrap().join("services/connections");
    write_pool(&legacy, "coding", "quota_aware", "acc1", "gpt-5.4");
    std::fs::create_dir_all(legacy.join("runtime")).unwrap();
    std::fs::write(
        legacy.join("runtime/affinity.json"),
        r#"{"version":1,"pools":{"coding":{"pin":"acc1","sticky":"acc1"}}}"#,
    )
    .unwrap();

    let list = ok(&home, &xdg, &["pool", "list"]);
    assert!(list.contains("coding"), "{list}");
    assert!(list.contains("strategy=quota_aware"), "{list}");

    let show = ok(&home, &xdg, &["pool", "status", "coding"]);
    assert!(show.contains("candidate: acc1/gpt-5.4"), "{show}");
    assert!(show.contains("pin: acc1"), "{show}");
    assert!(show.contains("sticky: acc1"), "{show}");

    let pinned = ok(&home, &xdg, &["pool", "pin", "coding", "acc1"]);
    assert!(
        pinned.contains("Recorded pin for pool coding to acc1"),
        "{pinned}"
    );
    let affinity: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(connections.join("runtime/affinity.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(affinity["pools"]["coding"]["pin"], "acc1");
    assert_eq!(affinity["pools"]["coding"]["sticky"], "acc1");

    let unpinned = ok(&home, &xdg, &["pool", "unpin", "coding"]);
    assert!(
        unpinned.contains("Recorded unpin for pool coding"),
        "{unpinned}"
    );
    let affinity: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(connections.join("runtime/affinity.json")).unwrap(),
    )
    .unwrap();
    assert!(affinity["pools"]["coding"]["pin"].is_null());
    assert_eq!(affinity["pools"]["coding"]["sticky"], "acc1");

    let cleared = ok(&home, &xdg, &["pool", "clear-affinity", "coding"]);
    assert!(
        cleared.contains("Cleared recorded affinity for pool coding"),
        "{cleared}"
    );
    let affinity: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(connections.join("runtime/affinity.json")).unwrap(),
    )
    .unwrap();
    assert!(affinity["pools"].as_object().unwrap().is_empty());

    let rejected = alan(&home, &xdg, &["pool", "pin", "coding", "missing"]);
    assert!(!rejected.status.success());
}

#[test]
fn role_set_list_show_and_clear_round_trip() {
    let (_temp, home, xdg, connections) = fixture();
    ok(
        &home,
        &xdg,
        &["account", "add", "openai_responses", "--account", "acc1"],
    );
    write_pool(&connections, "coding", "ordered", "acc1", "gpt-5.4");

    let bound = ok(&home, &xdg, &["role", "set", "system1", "pools/coding"]);
    assert!(
        bound.contains("Recorded role `system1` -> pools/coding"),
        "{bound}"
    );
    let listed = ok(&home, &xdg, &["role", "list"]);
    assert!(listed.contains("system1: pools/coding"), "{listed}");
    assert!(listed.contains("system2: (unbound)"), "{listed}");
    let shown = ok(&home, &xdg, &["role", "show", "system1"]);
    assert!(shown.contains("system1: pools/coding"), "{shown}");

    let cleared = ok(&home, &xdg, &["role", "clear", "system1"]);
    assert!(
        cleared.contains("Cleared recorded role `system1`"),
        "{cleared}"
    );
    let listed = ok(&home, &xdg, &["role", "list"]);
    assert!(listed.contains("system1: (unbound)"), "{listed}");

    let rejected = alan(&home, &xdg, &["role", "set", "system1", "pools/missing"]);
    assert!(!rejected.status.success());
}

#[test]
fn doctor_reports_pool_health_roles_cooldowns_and_auth_schema() {
    let (_temp, home, xdg, connections) = fixture();
    ok(
        &home,
        &xdg,
        &["account", "add", "openai_responses", "--account", "acc1"],
    );
    write_pool(&connections, "coding", "quota_aware", "acc1", "gpt-5.4");
    ok(&home, &xdg, &["role", "set", "system1", "pools/coding"]);
    std::fs::create_dir_all(connections.join("runtime")).unwrap();
    let future = chrono::Utc::now().timestamp() + 120;
    std::fs::write(
        connections.join("runtime/cooldowns.json"),
        serde_json::json!({
            "acc1": {"kind": "rate_limited", "until_unix": future, "reason": "429"}
        })
        .to_string(),
    )
    .unwrap();

    let output = ok(&home, &xdg, &["doctor", "--json"]);
    let report: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(report["routing"]["pools"][0]["id"], "coding");
    assert_eq!(report["routing"]["pools"][0]["healthy_candidates"], 0);
    assert_eq!(report["routing"]["pools"][0]["cooling_candidates"], 1);
    assert_eq!(report["routing"]["roles"]["system1"], "pools/coding");
    assert_eq!(report["routing"]["cooldowns"][0]["account"], "acc1");
    assert!(report["auth_store"]["schema"].is_string());

    let human = ok(&home, &xdg, &["doctor"]);
    assert!(human.contains("AuthStore v2"), "{human}");
    assert!(human.contains("Routing, Pools & Roles"), "{human}");
    assert!(human.contains("role system1"), "{human}");
}

#[test]
fn login_rejects_conflicting_account_and_profile_flags() {
    let (_temp, home, xdg, _connections) = fixture();
    let output = alan(
        &home,
        &xdg,
        &[
            "login",
            "chatgpt",
            "--profile",
            "a",
            "--account",
            "b",
            "--no-browser",
        ],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("cannot be used with"), "{stderr}");
}

#[test]
fn account_add_persists_canonical_preset_and_driver_for_each_first_party_preset() {
    use alan_llm::routing::ProviderPreset;
    let (_temp, home, xdg, connections) = fixture();
    for preset in ProviderPreset::ALL {
        let id = preset.as_str();
        ok(&home, &xdg, &["account", "add", id, "--account", id]);
        let document =
            std::fs::read_to_string(connections.join(format!("accounts/{id}.toml"))).unwrap();
        let account: toml::Value = toml::from_str(&document).unwrap();
        let settings = &account["profile"]["settings"];
        assert_eq!(settings["preset"].as_str(), Some(id));
        assert_eq!(
            settings["driver"].as_str(),
            Some(preset.endpoints()[0].driver.as_str())
        );
    }
}

#[test]
fn account_remove_keeps_metadata_when_host_delete_fails_and_can_retry() {
    let (_temp, home, xdg, connections) = fixture();
    ok(
        &home,
        &xdg,
        &["account", "add", "openai", "--account", "retryable"],
    );
    let data = detected_data_dir(&home, &xdg);
    let host = alan_os_host::HostStorePaths::from_data_dir(&data).unwrap();
    let store = alan_os_host::SecretStore::from_directory(&host.credentials).unwrap();
    store.save("retryable", "fake-retry-credential").unwrap();
    let path = host.credentials.join("secrets.toml");
    let original = std::fs::read(&path).unwrap();
    let malformed_marker = "fake-credential-in-a-malformed-line";
    std::fs::write(&path, format!("[{malformed_marker}")).unwrap();

    let failed = alan(&home, &xdg, &["account", "remove", "retryable"]);
    assert!(!failed.status.success());
    let error = String::from_utf8_lossy(&failed.stderr);
    assert!(error.contains("remove Host credential"));
    assert!(!error.contains(malformed_marker));
    assert!(connections.join("accounts/retryable.toml").is_file());
    std::fs::write(path, original).unwrap();
    ok(&home, &xdg, &["account", "remove", "retryable"]);
    assert!(store.load("retryable").unwrap().is_none());
    assert!(!connections.join("accounts/retryable.toml").exists());
}

#[test]
fn account_remove_preserves_oauth_metadata_if_host_auth_store_is_unreadable() {
    let (_temp, home, xdg, connections) = fixture();
    ok(
        &home,
        &xdg,
        &["account", "add", "chatgpt", "--account", "retry-oauth"],
    );
    let data = detected_data_dir(&home, &xdg);
    let host = alan_os_host::HostStorePaths::from_data_dir(&data).unwrap();
    std::fs::create_dir_all(host.managed_auth.parent().unwrap()).unwrap();
    std::fs::write(&host.managed_auth, "{broken").unwrap();
    let failed = alan(&home, &xdg, &["account", "remove", "retry-oauth"]);
    assert!(!failed.status.success());
    assert!(
        String::from_utf8_lossy(&failed.stderr).contains("managed_oauth store deletion failed")
    );
    assert!(connections.join("accounts/retry-oauth.toml").is_file());

    std::fs::write(&host.managed_auth, r#"{"version":2}"#).unwrap();
    ok(&home, &xdg, &["account", "remove", "retry-oauth"]);
    assert!(!connections.join("accounts/retry-oauth.toml").exists());
}

#[test]
fn account_remove_deletes_the_managed_opencode_grant() {
    let (_temp, home, xdg, _) = fixture();
    let (bindings, auth) = seed_managed_opencode_accounts(&home, &xdg);

    let removed = ok(&home, &xdg, &["account", "remove", "zen-work"]);
    assert!(removed.contains("credential removed"));
    assert_eq!(auth.opencode_auth("zen-grant").unwrap(), None);
    assert!(auth.opencode_auth("go-grant").unwrap().is_some());
    let metadata = bindings
        .inspect()
        .unwrap()
        .read_metadata()
        .unwrap()
        .unwrap();
    assert!(!metadata.profiles.contains_key("zen-work"));
    assert!(metadata.profiles.contains_key("go-work"));
}

#[tokio::test]
async fn account_and_connection_logout_remove_only_the_referenced_managed_opencode_grant() {
    use alan_auth::opencode::{OpenCodeAuthConfig, OpenCodeAuthError, OpenCodeAuthManager};

    let (_temp, home, xdg, _) = fixture();
    let (bindings, auth) = seed_managed_opencode_accounts(&home, &xdg);
    let config = OpenCodeAuthConfig::with_storage_path(auth.path().unwrap());
    let zen = OpenCodeAuthManager::with_credential_id(config, "zen-grant").unwrap();
    assert_eq!(zen.access_token().await.unwrap(), "test-access");
    let go_grant = auth.opencode_auth("go-grant").unwrap().unwrap();

    let removed = ok(&home, &xdg, &["account", "logout", "zen-work"]);
    assert_eq!(removed.trim(), "Removed credentials for zen-work.");
    assert_eq!(auth.opencode_auth("zen-grant").unwrap(), None);
    assert_eq!(auth.opencode_auth("go-grant").unwrap(), Some(go_grant));
    let error = zen.access_token().await.unwrap_err();
    assert!(matches!(
        error.downcast_ref::<OpenCodeAuthError>(),
        Some(OpenCodeAuthError::NotLoggedIn)
    ));
    let absent = ok(&home, &xdg, &["account", "logout", "zen-work"]);
    assert_eq!(absent.trim(), "No credentials were present for zen-work.");

    let removed = ok(&home, &xdg, &["connection", "logout", "go-work"]);
    assert_eq!(removed.trim(), "Removed credentials for go-work.");
    assert!(auth.load().unwrap().opencode_accounts.is_empty());
    let absent = ok(&home, &xdg, &["connection", "logout", "go-work"]);
    assert_eq!(absent.trim(), "No credentials were present for go-work.");

    let metadata = bindings
        .inspect()
        .unwrap()
        .read_metadata()
        .unwrap()
        .unwrap();
    assert_eq!(metadata.profiles.len(), 2);
}

#[test]
fn opencode_login_dispatches_to_device_oauth_or_secret_entry_by_credential_kind() {
    use std::fs::File;

    let (temp, home, xdg, _) = fixture();
    let (bindings, auth) = seed_managed_opencode_accounts(&home, &xdg);
    let data = detected_data_dir(&home, &xdg);
    let host = alan_os_host::HostStorePaths::from_data_dir(&data).unwrap();
    let secrets = alan_os_host::SecretStore::from_directory(&host.credentials).unwrap();
    let stdin_file = temp.path().join("login-input");
    std::fs::write(&stdin_file, "test-api-key\n").unwrap();

    ok(&home, &xdg, &["account", "logout", "zen-work"]);
    let metadata = || {
        bindings
            .inspect()
            .unwrap()
            .read_metadata()
            .unwrap()
            .unwrap()
    };
    let before = metadata();
    for (command, profile, grant) in [
        ("account", "zen-work", "zen-grant"),
        ("connection", "go-work", "go-grant"),
    ] {
        // Stop the real Console request at a loopback proxy without a listening port.
        let output = alan_command(&home, &xdg)
            .args([command, "login", profile, "--no-browser"])
            .env("HTTPS_PROXY", "http://127.0.0.1:0")
            .env("https_proxy", "http://127.0.0.1:0")
            .env("NO_PROXY", "")
            .env("no_proxy", "")
            .stdin(File::open(&stdin_file).unwrap())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success());
        assert!(
            stderr.contains("OpenCode Console request failed"),
            "{stderr}"
        );
        assert!(stderr.contains("/auth/device/code"), "{stderr}");
        assert_eq!(secrets.load(grant).unwrap(), None);
    }
    assert_eq!(metadata(), before);
    assert_eq!(auth.opencode_auth("zen-grant").unwrap(), None);
    assert!(auth.opencode_auth("go-grant").unwrap().is_some());

    ok(
        &home,
        &xdg,
        &["account", "add", "opencode_go", "--account", "key-work"],
    );
    let output = alan_command(&home, &xdg)
        .args(["account", "login", "key-work", "--no-browser"])
        .stdin(File::open(&stdin_file).unwrap())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        secrets.load("key-work").unwrap().as_deref(),
        Some("test-api-key")
    );
    assert_eq!(auth.opencode_auth("key-work").unwrap(), None);
}

fn seed_managed_opencode_accounts(
    home: &Path,
    xdg: &Path,
) -> (
    alan_service_manager::ConnectionStoreBindings,
    alan_auth::AuthStorage,
) {
    use alan_auth::{AuthStorage, StoredOpencodeAuth};
    use alan_os_host::{HostStorePaths, SystemStorePaths};
    use alan_service_manager::ConnectionsFile;

    let data = detected_data_dir(home, xdg);
    let bindings = SystemStorePaths::from_data_dir(&data)
        .unwrap()
        .connection_bindings()
        .unwrap();
    let metadata: ConnectionsFile = toml::from_str(
        r#"
        version = 1
        [profiles.zen-work]
        provider = "openai_chat_completions_compatible"
        credential_id = "zen-grant"
        [profiles.zen-work.settings]
        preset = "opencode_zen"
        driver = "openai_chat"
        base_url = "https://opencode.ai/zen/v1"
        model = "deepseek-v4.1-flash-free"
        [credentials.zen-grant]
        provider_family = "openai_chat_completions_compatible"
        kind = "managed_oauth"
        label = "OpenCode OAuth"
        backend = "host_managed_auth"
        [profiles.go-work]
        provider = "openai_chat_completions_compatible"
        credential_id = "go-grant"
        [profiles.go-work.settings]
        preset = "opencode_go"
        driver = "openai_chat"
        base_url = "https://opencode.ai/zen/go/v1"
        model = "kimi-k3"
        [credentials.go-grant]
        provider_family = "openai_chat_completions_compatible"
        kind = "managed_oauth"
        label = "OpenCode OAuth"
        backend = "host_managed_auth"
    "#,
    )
    .unwrap();
    metadata.save_to_path(&bindings.metadata_path).unwrap();

    let host = HostStorePaths::from_data_dir(&data).unwrap();
    let auth = AuthStorage::new(host.managed_auth).unwrap();
    let grant = StoredOpencodeAuth {
        access_token: "test-access".into(),
        refresh_token: "test-refresh".into(),
        expires_at: Some(chrono::Utc::now() + chrono::TimeDelta::hours(1)),
        client_id: "opencode-cli".into(),
        console_url: "https://opencode.ai/console".into(),
        org_id: None,
        email: None,
        last_refresh_at: None,
    };
    auth.upsert_opencode_auth("zen-grant", grant.clone())
        .unwrap();
    auth.upsert_opencode_auth("go-grant", grant).unwrap();
    (bindings, auth)
}

#[test]
fn role_effort_and_pool_candidate_effort_cli_round_trip() {
    let (_temp, home, xdg, _connections) = fixture();
    ok(
        &home,
        &xdg,
        &["account", "add", "chatgpt", "--account", "chatgpt-main"],
    );
    ok(
        &home,
        &xdg,
        &[
            "account",
            "add",
            "openrouter",
            "--account",
            "commandcode-main",
        ],
    );

    let created = ok(
        &home,
        &xdg,
        &[
            "pool",
            "create",
            "system1-fallback",
            "--strategy",
            "ordered",
            "--cross-model-fallback",
            "--candidate",
            "chatgpt-main/gpt-6.2-sol@low",
            "--candidate",
            "commandcode-main/deepseek/deepseek-v4.1-flash@low",
        ],
    );
    assert!(created.contains("Created routing pool system1-fallback"));

    let shown_pool = ok(&home, &xdg, &["pool", "show", "system1-fallback"]);
    assert!(shown_pool.contains("candidate: chatgpt-main/gpt-6.2-sol@low"));
    assert!(shown_pool.contains("candidate: commandcode-main/deepseek/deepseek-v4.1-flash@low"));

    let bound = ok(
        &home,
        &xdg,
        &[
            "role",
            "set",
            "system2",
            "accounts/chatgpt-main/call/gpt-6.2-astra",
            "--effort",
            "high",
        ],
    );
    assert!(bound.contains("(effort=high)"));

    let listed = ok(&home, &xdg, &["role", "list"]);
    assert!(listed.contains("system2: accounts/chatgpt-main/call/gpt-6.2-astra (effort=high)"));
    let shown_role = ok(&home, &xdg, &["role", "show", "system2"]);
    assert!(shown_role.contains("system2: accounts/chatgpt-main/call/gpt-6.2-astra (effort=high)"));

    ok(
        &home,
        &xdg,
        &[
            "role",
            "set",
            "default",
            "accounts/chatgpt-main/call/gpt-6.2-sol",
            "--effort",
            "medium",
        ],
    );
    ok(
        &home,
        &xdg,
        &[
            "role",
            "set",
            "system1",
            "pools/system1-fallback",
            "--effort",
            "low",
        ],
    );

    let doctor_json: serde_json::Value =
        serde_json::from_str(&ok(&home, &xdg, &["doctor", "--json"])).unwrap();
    assert_eq!(
        doctor_json["routing"]["roles"]["default"],
        "accounts/chatgpt-main/call/gpt-6.2-sol"
    );
    assert_eq!(
        doctor_json["routing"]["roles"]["default_reasoning_effort"],
        "medium"
    );
    assert_eq!(
        doctor_json["routing"]["roles"]["system1"],
        "pools/system1-fallback"
    );
    assert_eq!(
        doctor_json["routing"]["roles"]["system1_reasoning_effort"],
        "low"
    );
    assert_eq!(
        doctor_json["routing"]["roles"]["system2"],
        "accounts/chatgpt-main/call/gpt-6.2-astra"
    );
    assert_eq!(
        doctor_json["routing"]["roles"]["system2_reasoning_effort"],
        "high"
    );
    let details = doctor_json["routing"]["pools"][0]["candidate_details"]
        .as_array()
        .unwrap();
    assert_eq!(details.len(), 2);
    assert_eq!(details[0]["account"], "chatgpt-main");
    assert_eq!(details[0]["model"], "gpt-6.2-sol");
    assert_eq!(details[0]["reasoning_effort"], "low");
    assert_eq!(details[1]["account"], "commandcode-main");
    assert_eq!(details[1]["model"], "deepseek/deepseek-v4.1-flash");
    assert_eq!(details[1]["reasoning_effort"], "low");

    let doctor_human = ok(&home, &xdg, &["doctor"]);
    assert!(
        doctor_human.contains("candidate: chatgpt-main/gpt-6.2-sol@low"),
        "{doctor_human}"
    );
    assert!(
        doctor_human.contains("candidate: commandcode-main/deepseek/deepseek-v4.1-flash@low"),
        "{doctor_human}"
    );
    assert!(
        doctor_human
            .contains("role default  accounts/chatgpt-main/call/gpt-6.2-sol (effort=medium)"),
        "{doctor_human}"
    );
    assert!(
        doctor_human.contains("role system1  pools/system1-fallback (effort=low)"),
        "{doctor_human}"
    );
    assert!(
        doctor_human
            .contains("role system2  accounts/chatgpt-main/call/gpt-6.2-astra (effort=high)"),
        "{doctor_human}"
    );
}
