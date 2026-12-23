#![cfg_attr(test, allow(clippy::unwrap_used, reason = "test fixtures fail fast"))]

//! `alan account add custom` end to end against an isolated Connection store.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

struct Env {
    _temp: tempfile::TempDir,
    home: PathBuf,
    xdg_data: PathBuf,
    runtime: PathBuf,
}

impl Env {
    fn new() -> Self {
        let temp = tempfile::tempdir_in("/tmp").unwrap();
        let runtime = temp.path().join("runtime-root");
        let home = temp.path().join("home");
        std::fs::create_dir_all(&runtime).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        Self {
            xdg_data: temp.path().join("data"),
            _temp: temp,
            home,
            runtime,
        }
    }

    fn run(&self, args: &[&str], stdin: Option<&str>) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_alan"));
        command
            .env("HOME", &self.home)
            .env("XDG_DATA_HOME", &self.xdg_data)
            .env("XDG_RUNTIME_DIR", runtime_base(&self.runtime))
            .env("TMPDIR", &self.runtime)
            .env_remove("ALAN_INSTALL_CHANNEL")
            .env_remove("ALAN_INSTANCE_RUNTIME_DIR")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let mut pipe = child.stdin.take().unwrap();
        if let Some(text) = stdin {
            pipe.write_all(text.as_bytes()).unwrap();
        }
        drop(pipe);
        child.wait_with_output().unwrap()
    }

    fn ok(&self, args: &[&str], stdin: Option<&str>) -> Output {
        let output = self.run(args, stdin);
        assert!(output.status.success(), "args={args:?} output={output:?}");
        output
    }

    fn list(&self) -> String {
        let output = self.ok(&["connection", "list"], None);
        String::from_utf8_lossy(&output.stdout).into_owned()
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

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn every_protocol_can_be_added_with_a_key_from_stdin_and_a_host_derived_id() {
    let env = Env::new();
    for (protocol, host, _provider) in [
        (
            "openai_chat",
            "chat.example.com",
            "openai_chat_completions_compatible",
        ),
        ("openai_responses", "resp.example.com", "openai_responses"),
        (
            "anthropic_messages",
            "claude.example.com",
            "anthropic_messages",
        ),
        (
            "gemini_generate_content",
            "gem.example.com",
            "google_gemini_generate_content",
        ),
    ] {
        let url = format!("https://{host}/v1");
        let output = env.ok(
            &[
                "account",
                "add",
                "custom",
                "--protocol",
                protocol,
                "--base-url",
                &url,
                "--model",
                "m-1",
                "--header",
                "X-Org-Id: acme",
                "--api-key-stdin",
            ],
            Some("sk-never-echoed\n"),
        );
        let combined = format!("{}{}", text(&output.stdout), text(&output.stderr));
        assert!(!combined.contains("sk-never-echoed"), "{combined}");
        assert!(combined.contains(&host.replace('.', "-")), "{combined}");
    }
    let listed = env.list();
    for (protocol, host, provider) in [
        (
            "openai_chat",
            "chat.example.com",
            "openai_chat_completions_compatible",
        ),
        ("openai_responses", "resp.example.com", "openai_responses"),
        (
            "anthropic_messages",
            "claude.example.com",
            "anthropic_messages",
        ),
        (
            "gemini_generate_content",
            "gem.example.com",
            "google_gemini_generate_content",
        ),
    ] {
        let id = host.replace('.', "-");
        let expected = format!(
            "{id} | provider={provider} | driver={protocol} | endpoint=https://{host}/v1 | credential=configured"
        );
        assert!(
            listed.contains(&expected),
            "missing `{expected}` in:\n{listed}"
        );
    }
    assert!(!listed.contains("sk-never-echoed"));
}

#[test]
fn no_auth_loopback_endpoint_is_listed_without_a_credential_and_does_not_warn() {
    let env = Env::new();
    let output = env.ok(
        &[
            "account",
            "add",
            "custom",
            "--protocol",
            "openai_chat",
            "--base-url",
            "http://localhost:11434/v1",
            "--model",
            "llama3",
            "--no-auth",
            "--default",
        ],
        None,
    );
    assert!(!text(&output.stderr).contains("warning"));
    let listed = env.list();
    assert!(
        listed.contains(
            "localhost-11434 | provider=openai_chat_completions_compatible | driver=openai_chat | endpoint=http://localhost:11434/v1 | credential=none | default"
        ),
        "{listed}"
    );

    // Loopback OpenAI endpoints also need neither flag when stdin carries no key.
    env.ok(
        &[
            "account",
            "add",
            "custom",
            "--protocol",
            "openai_responses",
            "--base-url",
            "http://127.0.0.1:8000/v1",
            "--model",
            "qwen",
            "--account",
            "vllm",
            "--api-key-stdin",
        ],
        Some("\n"),
    );
    assert!(env.list().contains("vllm | provider=openai_responses"));
    assert!(env.list().contains("credential=none"));
}

#[test]
fn plain_http_remote_endpoint_warns_but_is_still_saved() {
    let env = Env::new();
    let output = env.ok(
        &[
            "account",
            "add",
            "custom",
            "--protocol",
            "openai_chat",
            "--base-url",
            "http://llm.internal.example:8000/v1",
            "--model",
            "m",
            "--no-auth",
        ],
        None,
    );
    assert!(text(&output.stderr).contains("plain http://"));
    assert!(env.list().contains("llm-internal-example-8000"));
}

#[test]
fn forbidden_headers_and_missing_keys_are_rejected_without_creating_accounts() {
    let env = Env::new();
    let base = [
        "account",
        "add",
        "custom",
        "--protocol",
        "openai_chat",
        "--base-url",
        "https://api.example.com/v1",
        "--model",
        "m",
    ];
    for header in ["Authorization: Bearer x", "X-Api-Key: k", "Cookie: a=b"] {
        let mut args = base.to_vec();
        args.extend(["--header", header, "--api-key-stdin"]);
        let output = env.run(&args, Some("sk-x\n"));
        assert!(!output.status.success(), "{header}");
        assert!(text(&output.stderr).contains("forbidden"), "{header}");
    }
    // A remote endpoint without --api-key-stdin/--no-auth never reads a key from argv.
    let output = env.run(&base, None);
    assert!(!output.status.success());
    assert!(text(&output.stderr).contains("--api-key-stdin"));
    // No-auth is refused where the protocol cannot run without a key.
    let output = env.run(
        &[
            "account",
            "add",
            "custom",
            "--protocol",
            "anthropic_messages",
            "--base-url",
            "http://localhost:1/v1",
            "--model",
            "m",
            "--no-auth",
        ],
        None,
    );
    assert!(!output.status.success());
    // The CLI exposes no `--api-key <secret>` flag.
    let mut args = base.to_vec();
    args.extend(["--api-key", "sk-secret"]);
    assert!(!env.run(&args, None).status.success());
    assert!(env.list().contains("No connection profiles configured."));
}

#[test]
fn connection_add_supports_a_no_auth_loopback_profile() {
    let env = Env::new();
    env.ok(
        &[
            "connection",
            "add",
            "openai_chat",
            "--profile",
            "ollama",
            "--setting",
            "base_url=http://localhost:11434/v1",
            "--setting",
            "model=llama3",
            "--setting",
            "auth_mode=none",
        ],
        None,
    );
    assert!(
        env.list()
            .contains("ollama | provider=openai_chat_completions_compatible")
    );
    assert!(env.list().contains("credential=none"));
}

#[test]
fn jev_key_is_saved_only_on_explicit_input_without_binding_a_role() {
    let env = Env::new();
    let roles = || env.ok(&["role", "list", "--json"], None).stdout;
    let before = roles();
    let args = [
        "account",
        "add",
        "jev",
        "--account",
        "decision-test",
        "--api-key-stdin",
    ];
    assert!(!env.run(&args, Some("\n")).status.success());
    let output = env.ok(&args, Some("fixture-jev-key"));
    assert!(!text(&output.stdout).contains("fixture-jev-key"));
    assert!(!text(&output.stderr).contains("fixture-jev-key"));
    assert!(env.list().contains("decision-test"));
    assert!(!env.run(&args, Some("replacement")).status.success());
    assert_eq!(before, roles());
}
