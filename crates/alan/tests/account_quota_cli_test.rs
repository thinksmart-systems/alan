#![cfg_attr(test, allow(clippy::unwrap_used, reason = "test fixtures fail fast"))]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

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

fn alan_with_stdin(home: &Path, xdg_data: &Path, args: &[&str], stdin_text: &str) -> Output {
    let mut child = alan_command(home, xdg_data)
        .args(args)
        .env("HTTPS_PROXY", "http://127.0.0.1:0")
        .env("https_proxy", "http://127.0.0.1:0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(stdin_text.as_bytes()).unwrap();
    }
    child.wait_with_output().unwrap()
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

#[test]
fn account_quota_lists_all_configured_accounts_without_snapshots_and_enriches_json_contract() {
    let (_temp, home, xdg, connections) = fixture();
    let data = detected_data_dir(&home, &xdg);
    let bindings = alan_os_host::SystemStorePaths::from_data_dir(&data)
        .unwrap()
        .connection_bindings()
        .unwrap();

    ok(
        &home,
        &xdg,
        &["account", "add", "openrouter", "--account", "router-main"],
    );
    ok(
        &home,
        &xdg,
        &["account", "add", "openai", "--account", "openai-main"],
    );

    // Record local usage WITHOUT creating runtime/quotas.json.
    let now = chrono::Utc::now().timestamp();
    bindings
        .record_usage_entry("openai-main", now, 4, 12_000, 3_000, 1_500, Some(0.18))
        .unwrap();
    assert!(!connections.join("runtime/quotas.json").exists());

    // Human `alan account quota` MUST list all configured accounts, never "No quota snapshots recorded."
    let human = ok(&home, &xdg, &["account", "quota"]);
    assert!(
        !human.contains("No quota snapshots recorded."),
        "must not claim empty when accounts exist:\n{human}"
    );
    assert!(human.contains("router-main: quota unknown"), "{human}");
    assert!(human.contains("openai-main: quota unknown"), "{human}");
    assert!(
        human.contains("local_usage (local): today=4 req / 15.0k tok ($0.18)"),
        "{human}"
    );
    assert!(
        human.contains("console: https://openrouter.ai/settings/credits"),
        "{human}"
    );
    assert!(
        human.contains("console: https://platform.openai.com/usage"),
        "{human}"
    );

    // `alan account quota --json` emits the canonical JSON array.
    let quota_json: serde_json::Value =
        serde_json::from_str(&ok(&home, &xdg, &["account", "quota", "--json"])).unwrap();
    let rows = quota_json.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    let openai_row = rows.iter().find(|r| r["id"] == "openai-main").unwrap();
    assert_eq!(openai_row["provider"], "openai_responses");
    assert_eq!(openai_row["preset"], "openai");
    assert_eq!(openai_row["has_billing_key"], false);
    assert_eq!(openai_row["supports_billing_key"], true);
    assert_eq!(
        openai_row["console_url"],
        "https://platform.openai.com/usage"
    );
    assert!(openai_row["quota"]["captured_at_unix"].is_null());
    assert_eq!(openai_row["quota"]["local_usage"]["today"]["requests"], 4);
    assert_eq!(
        openai_row["quota"]["meta"]["console_url"],
        "https://platform.openai.com/usage"
    );

    // `alan account list --json` and `alan account show <id> --json` expose the same enriched contract.
    let list_json: serde_json::Value =
        serde_json::from_str(&ok(&home, &xdg, &["account", "list", "--json"])).unwrap();
    let list_openai = list_json
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "openai-main")
        .unwrap();
    assert_eq!(list_openai["preset"], "openai");
    assert_eq!(list_openai["has_billing_key"], false);
    assert_eq!(list_openai["supports_billing_key"], true);
    assert_eq!(
        list_openai["console_url"],
        "https://platform.openai.com/usage"
    );
    assert_eq!(list_openai["quota"]["local_usage"]["today"]["requests"], 4);

    let show_json: serde_json::Value = serde_json::from_str(&ok(
        &home,
        &xdg,
        &["account", "show", "openai-main", "--json"],
    ))
    .unwrap();
    assert_eq!(show_json["account"], "openai-main");
    assert_eq!(show_json["id"], "openai-main");
    assert_eq!(show_json["has_billing_key"], false);
    assert_eq!(show_json["supports_billing_key"], true);
    assert_eq!(show_json["quota"]["local_usage"]["today"]["requests"], 4);
}

#[test]
fn account_quota_stale_secs_skips_fresh_snapshots_while_refresh_forces_probe() {
    let (_temp, home, xdg, connections) = fixture();
    ok(
        &home,
        &xdg,
        &["account", "add", "openai", "--account", "acc1"],
    );
    let now = chrono::Utc::now().timestamp();
    let resets_at = now + 2 * 3_600 + 14 * 60;
    std::fs::create_dir_all(connections.join("runtime")).unwrap();
    std::fs::write(
        connections.join("runtime/quotas.json"),
        serde_json::json!({
            "acc1": {
                "preset": "openai",
                "captured_at_unix": now - 15,
                "availability": "reported",
                "source": "active_api",
                "windows": [{"id": "5h", "unit": "percent", "remaining": 65.0, "resets_at_unix": resets_at}],
                "balance": {"kind": "reported", "amount": 42.5, "currency": "USD"}
            }
        })
        .to_string(),
    )
    .unwrap();

    // Both `--stale-secs 120` and `--refresh --stale-secs 120` skip the fresh 15s-old snapshot.
    for args in [
        vec!["account", "quota", "acc1", "--stale-secs", "120", "--json"],
        vec![
            "account",
            "quota",
            "acc1",
            "--refresh",
            "--stale-secs",
            "120",
            "--json",
        ],
    ] {
        let out: serde_json::Value = serde_json::from_str(&ok(&home, &xdg, &args)).unwrap();
        assert_eq!(out[0]["quota"]["availability"], "reported");
        assert_eq!(out[0]["quota"]["balance"]["amount"], 42.5);
    }

    // Human output renders relative reset countdown, never the raw Unix epoch.
    let human = ok(&home, &xdg, &["account", "quota", "acc1"]);
    assert!(human.contains("reset=in 2h 1"), "{human}");
    assert!(
        !human.contains(&resets_at.to_string()),
        "raw Unix timestamp leaked into CLI output:\n{human}"
    );

    // `--refresh` without `--stale-secs` forces a probe.
    let forced: serde_json::Value = serde_json::from_str(&ok(
        &home,
        &xdg,
        &["account", "quota", "acc1", "--refresh", "--json"],
    ))
    .unwrap();
    assert_eq!(forced[0]["quota"]["availability"], "unknown");
    assert_eq!(forced[0]["quota"]["source"], "unsupported");
}

#[test]
fn billing_key_set_clear_origin_guard_and_remove_cleanup_protect_secrets() {
    let (_temp, home, xdg, connections) = fixture();
    let data = detected_data_dir(&home, &xdg);
    let host = alan_os_host::HostStorePaths::from_data_dir(&data).unwrap();
    let secrets = alan_os_host::SecretStore::from_directory(&host.credentials).unwrap();

    ok(
        &home,
        &xdg,
        &["account", "add", "openai", "--account", "openai-official"],
    );
    secrets
        .save("openai-official", "primary-openai-secret")
        .unwrap();

    ok(
        &home,
        &xdg,
        &[
            "account",
            "add",
            "openai",
            "--account",
            "openai-proxy",
            "--setting",
            "base_url=https://proxy.example.com/v1",
        ],
    );
    ok(
        &home,
        &xdg,
        &["account", "add", "openrouter", "--account", "router"],
    );
    ok(
        &home,
        &xdg,
        &["account", "add", "chatgpt", "--account", "chatgpt-main"],
    );

    // Reject non-official / unsupported targets BEFORE accepting any secret.
    for rejected in ["openai-proxy", "router", "chatgpt-main"] {
        let out = alan_with_stdin(
            &home,
            &xdg,
            &["account", "set-billing-key", rejected, "--api-key-stdin"],
            "sk-admin-should-never-store\n",
        );
        assert!(
            !out.status.success(),
            "expected `{rejected}` to reject billing admin key"
        );
        assert!(
            secrets
                .load(&format!("billing-{rejected}"))
                .unwrap()
                .is_none(),
            "rejected target `{rejected}` must not write to SecretStore"
        );
    }

    // Official OpenAI accepts read-only Admin billing key over stdin and stores ONLY in Host SecretStore.
    let billing_secret = "sk-admin-readonly-test-999";
    let set_out = alan_with_stdin(
        &home,
        &xdg,
        &[
            "account",
            "set-billing-key",
            "openai-official",
            "--api-key-stdin",
        ],
        &format!("{billing_secret}\n"),
    );
    assert!(
        set_out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&set_out.stderr)
    );
    let stdout = String::from_utf8_lossy(&set_out.stdout);
    assert!(!stdout.contains(billing_secret), "secret leaked to stdout");
    assert_eq!(
        secrets.load("billing-openai-official").unwrap().as_deref(),
        Some(billing_secret)
    );

    // Verify metadata and JSON outputs contain NO secret bytes and report `has_billing_key: true`.
    let account_toml =
        std::fs::read_to_string(connections.join("accounts/openai-official.toml")).unwrap();
    assert!(!account_toml.contains(billing_secret));
    assert!(account_toml.contains("billing_credential_id = \"billing-openai-official\""));

    let list_str = ok(&home, &xdg, &["account", "list", "--json"]);
    assert!(!list_str.contains(billing_secret));
    let list_json: serde_json::Value = serde_json::from_str(&list_str).unwrap();
    let row = list_json
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "openai-official")
        .unwrap();
    assert_eq!(row["has_billing_key"], true);
    assert_eq!(row["supports_billing_key"], true);

    // Clear billing key removes secret from SecretStore and flips has_billing_key to false.
    let cleared = ok(
        &home,
        &xdg,
        &["account", "clear-billing-key", "openai-official"],
    );
    assert!(
        cleared.contains("Cleared read-only Admin billing key"),
        "{cleared}"
    );
    assert_eq!(secrets.load("billing-openai-official").unwrap(), None);
    let list_after: serde_json::Value =
        serde_json::from_str(&ok(&home, &xdg, &["account", "list", "--json"])).unwrap();
    let row_after = list_after
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "openai-official")
        .unwrap();
    assert_eq!(row_after["has_billing_key"], false);

    // Re-set billing key and confirm `alan account remove` deletes BOTH primary and billing secrets.
    let reset_out = alan_with_stdin(
        &home,
        &xdg,
        &[
            "account",
            "set-billing-key",
            "openai-official",
            "--api-key-stdin",
        ],
        &format!("{billing_secret}\n"),
    );
    assert!(reset_out.status.success());
    assert!(secrets.load("billing-openai-official").unwrap().is_some());
    assert!(secrets.load("openai-official").unwrap().is_some());

    ok(&home, &xdg, &["account", "remove", "openai-official"]);
    assert_eq!(secrets.load("openai-official").unwrap(), None);
    assert_eq!(secrets.load("billing-openai-official").unwrap(), None);
}

#[test]
fn set_billing_key_avoids_colliding_with_existing_inference_credential_and_rotates_atomically() {
    let (_temp, home, xdg, connections) = fixture();
    let data = detected_data_dir(&home, &xdg);
    let host = alan_os_host::HostStorePaths::from_data_dir(&data).unwrap();
    let secrets = alan_os_host::SecretStore::from_directory(&host.credentials).unwrap();

    // Existing inference account whose credential_id is `billing-work`, plus account `work`.
    ok(
        &home,
        &xdg,
        &["account", "add", "openai", "--account", "billing-work"],
    );
    ok(
        &home,
        &xdg,
        &["account", "add", "openai", "--account", "work"],
    );
    secrets
        .save("billing-work", "sk-inference-keep-me")
        .unwrap();
    secrets.save("work", "sk-work-inference").unwrap();

    // Setting a billing key on `work` must NOT overwrite `billing-work`!
    let set_out = alan_with_stdin(
        &home,
        &xdg,
        &["account", "set-billing-key", "work", "--api-key-stdin"],
        "sk-admin-first-key\n",
    );
    assert!(
        set_out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&set_out.stderr)
    );
    assert_eq!(
        secrets.load("billing-work").unwrap().as_deref(),
        Some("sk-inference-keep-me"),
        "existing inference credential named `billing-work` must never be overwritten"
    );
    assert_eq!(
        secrets.load("billing-work-2").unwrap().as_deref(),
        Some("sk-admin-first-key")
    );
    let work_toml = std::fs::read_to_string(connections.join("accounts/work.toml")).unwrap();
    assert!(work_toml.contains("billing_credential_id = \"billing-work-2\""));

    // Rotating the billing key allocates a fresh ID, swaps metadata, cleans up old billing secret,
    // and keeps the colliding inference credential intact.
    let rotate_out = alan_with_stdin(
        &home,
        &xdg,
        &["account", "set-billing-key", "work", "--api-key-stdin"],
        "sk-admin-rotated-key\n",
    );
    assert!(
        rotate_out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&rotate_out.stderr)
    );
    assert_eq!(
        secrets.load("billing-work").unwrap().as_deref(),
        Some("sk-inference-keep-me")
    );
    assert_eq!(secrets.load("billing-work-2").unwrap(), None);
    assert_eq!(
        secrets.load("billing-work-3").unwrap().as_deref(),
        Some("sk-admin-rotated-key")
    );
}
