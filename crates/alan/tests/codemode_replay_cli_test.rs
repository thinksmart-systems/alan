//! Real-binary E2E tests for Phase 3 Slice 3A:
//! - Durable `codemode` Action Evaluation Manifest persisted in AgentFS + rollout JSONL
//! - `alan codemode inspect --json` (enumeration + single-action inspection)
//! - `alan codemode capture --json` (secret scrubbing, gap reporting, mandatory `--supplied-by`)
//! - `alan codemode diff --json` / `replay --json` (offline `FixtureNamespace`, zero LLM, TS type-check)
#![cfg(unix)]
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "real-binary CLI and runtime E2E integration tests"
)]

#[allow(
    dead_code,
    reason = "shared test fixture module defines helpers used by sibling codemode tests"
)]
#[path = "support/codemode_tree_fs.rs"]
mod codemode_tree_fs;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use alan_agent_engine::{AgentProcessConfig, LlmClient, StreamingMode, ToolRegistry, TrustPosture};
use alan_kernel::Access;
use alan_llm::{GenerationResponse, MockLlmProvider, ToolCall};
use alan_os_host::{EmbedEvent, EmbeddedAlan, EmbeddedConfig, LlmSource};
use alan_tools::codemode::{CodemodeTool, WORKER_SUBCOMMAND_ARG, sha256_hex};
use serde_json::{Value, json};
use tokio::process::Command;

use codemode_tree_fs::TestTreeFs;

fn alan_bin_path() -> PathBuf {
    let raw = PathBuf::from(env!("CARGO_BIN_EXE_alan"));
    std::fs::canonicalize(&raw).unwrap_or(raw)
}

fn mock_tool_call(id: &str, name: &str, arguments: Value) -> GenerationResponse {
    GenerationResponse {
        content: String::new(),
        thinking: None,
        thinking_signature: None,
        redacted_thinking: Vec::new(),
        tool_calls: vec![ToolCall {
            id: Some(id.to_string()),
            name: name.to_string(),
            arguments,
        }],
        usage: None,
        finish_reason: Some("tool_calls".to_string()),
        provider_response_id: None,
        provider_response_status: None,
        warnings: Vec::new(),
    }
}

fn mock_text(text: &str) -> GenerationResponse {
    GenerationResponse {
        content: text.to_string(),
        thinking: None,
        thinking_signature: None,
        redacted_thinking: Vec::new(),
        tool_calls: Vec::new(),
        usage: None,
        finish_reason: Some("stop".to_string()),
        provider_response_id: None,
        provider_response_status: None,
        warnings: Vec::new(),
    }
}

fn find_rollout_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
                out.push(path);
            }
        }
    }
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn durable_action_evaluation_manifest_persists_and_cli_inspects_json() {
    let temp = tempfile::tempdir().expect("tempdir");
    let system_store_root = temp.path().join("system-store");

    let project_fs = Arc::new(TestTreeFs::read_only(vec![(
        "/items.json".to_string(),
        br#"{"items":["beta","alpha"]}"#.to_vec(),
    )]));
    let github_fs = Arc::new(TestTreeFs::read_only(vec![(
        "/org/repo/issues/42".to_string(),
        b"Issue #42 body (secret: sk-1234567890abcdef)".to_vec(),
    )]));

    let script = r#"
        const data = await alan.ns.readJson("/mnt/project/items.json");
        const issue = await alan.ns.read("/mnt/github/org/repo/issues/42");
        await alan.propose({
            kind: "write_file",
            path: "/mnt/project/sorted.txt",
            content: "token=sk-1234567890abcdef\n" + data.items.join(",")
        });
        return { count: data.items.length, issue_len: issue.length };
    "#;

    let mock = MockLlmProvider::new().with_responses(vec![
        mock_tool_call("call_cm_manifest", "codemode", json!({ "code": script })),
        mock_text("Inspection complete."),
    ]);

    let mut process_config = AgentProcessConfig::default();
    process_config.agent_config.core_config.memory.enabled = false;
    process_config.agent_config.core_config.streaming_mode = StreamingMode::Off;
    process_config.agent_config.runtime_config.streaming_mode = StreamingMode::Off;
    process_config.trust_posture = TrustPosture::ConfinedTrusted;
    process_config.agent_config.runtime_config.trust_posture = TrustPosture::ConfinedTrusted;

    let mut tools = ToolRegistry::new();
    tools.register(CodemodeTool::with_worker_command(
        alan_bin_path(),
        vec![WORKER_SUBCOMMAND_ARG.to_string()],
    ));

    let config =
        EmbeddedConfig::isolated(&system_store_root, LlmSource::Client(LlmClient::new(mock)))
            .with_process_config(process_config)
            .with_tools(tools)
            .with_builtin_skills(false)
            .with_mount("/mnt/project", project_fs, Access::ReadOnly)
            .with_mount("/mnt/github", github_fs, Access::ReadOnly);

    let app = EmbeddedAlan::boot(config).await.expect("boot EmbeddedAlan");
    let client = app.root_agent();
    let mut events = client.event_stream().await.expect("open event stream");

    let submission_id = client
        .submit_text("Run codemode and persist manifest.")
        .await
        .expect("submit turn");

    let mut codemode_action_path = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for turn");
        let event = tokio::time::timeout(remaining, events.next_event())
            .await
            .expect("event timeout")
            .expect("embed event");
        match event {
            EmbedEvent::ToolFinished {
                name, action_path, ..
            } if name == "codemode" => {
                codemode_action_path = Some(action_path);
            }
            EmbedEvent::TurnFinished {
                submission_id: id, ..
            } if id == submission_id => break,
            _ => {}
        }
    }

    let action_path = codemode_action_path.expect("codemode action path");
    let action_id = action_path
        .rsplit('/')
        .next()
        .expect("action id")
        .to_string();
    let result_bytes = app
        .shell()
        .cat(&format!("{action_path}/result"))
        .await
        .expect("read live action result");
    let result_json: Value = serde_json::from_slice(&result_bytes).expect("parse action result");
    let live_manifest = &result_json["evaluation_manifest"];
    assert_eq!(live_manifest["schema_version"], 1, "{result_json}");
    assert_eq!(
        live_manifest["script_sha256"],
        sha256_hex(script.as_bytes()),
        "{result_json}"
    );
    assert_eq!(live_manifest["tainted"], true, "{result_json}");
    assert!(
        !result_json.to_string().contains("sk-1234567890abcdef"),
        "persisted action result must redact secret tokens: {result_json}"
    );

    app.shutdown().await.expect("shutdown EmbeddedAlan");

    let rollout_path = find_rollout_files(&system_store_root)
        .into_iter()
        .next()
        .expect("persisted rollout jsonl");

    // 1. Enumerate codemode Actions via `alan codemode inspect --rollout <PATH> --json`.
    let list_out = Command::new(alan_bin_path())
        .args([
            "codemode",
            "inspect",
            "--rollout",
            rollout_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .await
        .expect("run alan codemode inspect list");
    assert!(
        list_out.status.success(),
        "inspect list failed: stdout={} stderr={}",
        String::from_utf8_lossy(&list_out.stdout),
        String::from_utf8_lossy(&list_out.stderr)
    );
    let list_json: Value = serde_json::from_slice(&list_out.stdout).expect("parse list json");
    assert_eq!(list_json["kind"], "list", "{list_json}");
    let actions = list_json["actions"].as_array().expect("actions array");
    assert_eq!(actions.len(), 1, "{list_json}");
    assert_eq!(actions[0]["action_id"], action_id);
    assert_eq!(actions[0]["tainted"], true);

    // 2. Inspect exact Action manifest via `alan codemode inspect --rollout <PATH> --action <ID> --json`.
    let show_out = Command::new(alan_bin_path())
        .args([
            "codemode",
            "inspect",
            "--rollout",
            rollout_path.to_str().unwrap(),
            "--action",
            &action_id,
            "--json",
        ])
        .output()
        .await
        .expect("run alan codemode inspect show");
    assert!(
        show_out.status.success(),
        "inspect show failed: stdout={} stderr={}",
        String::from_utf8_lossy(&show_out.stdout),
        String::from_utf8_lossy(&show_out.stderr)
    );
    let show_json: Value = serde_json::from_slice(&show_out.stdout).expect("parse show json");
    assert_eq!(show_json["kind"], "manifest", "{show_json}");
    let manifest = &show_json["record"]["manifest"];
    assert_eq!(manifest["script_sha256"], sha256_hex(script.as_bytes()));
    assert_eq!(manifest["tainted"], true);
    assert_eq!(manifest["proposal_digests"].as_array().unwrap().len(), 1);
    assert!(
        manifest["observed_inputs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["path"] == "/mnt/project/items.json" && i["stat_length"] == 26),
        "{manifest}"
    );
}

#[tokio::test]
async fn cli_capture_enforces_supplied_by_redacts_secrets_records_gaps_and_diffs_offline() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project_dir = temp.path().join("project");
    std::fs::create_dir_all(&project_dir).expect("create project dir");
    std::fs::write(
        project_dir.join("items.json"),
        r#"{"items":["beta","alpha","gamma"]}"#,
    )
    .expect("write items.json");
    std::fs::write(
        project_dir.join("secrets.env"),
        "API_KEY=cli-secret-val\nAuthorization: Bearer cli-bearer-secret\ntoken=sk-1234567890abcdef\n",
    )
    .expect("write secrets.env");

    let example_path = temp.path().join("example.json");
    let mount_arg = format!("/mnt/project={}", project_dir.display());

    // 1. Capture without `--supplied-by` MUST fail closed with structured `--json` error.
    let missing_supplied_by = Command::new(alan_bin_path())
        .args([
            "codemode",
            "capture",
            "--cwd",
            "/mnt/project",
            "--mount",
            &mount_arg,
            "--path",
            "/mnt/project/items.json",
            "--expect-value",
            r#"["alpha","beta","gamma"]"#,
            "--json",
        ])
        .output()
        .await
        .expect("run capture without supplied-by");
    assert!(!missing_supplied_by.status.success());
    let err_json: Value =
        serde_json::from_slice(&missing_supplied_by.stdout).expect("structured json error");
    assert_eq!(err_json["ok"], false, "{err_json}");
    assert_eq!(
        err_json["error_code"], "CODEMODE_INVALID_ARGS",
        "{err_json}"
    );
    assert!(
        err_json["remediation"]
            .as_str()
            .is_some_and(|r| r.contains("ADR-0077")),
        "{err_json}"
    );

    // 2. Capture with explicit `--supplied-by`, `--expect-value`, secret file, and missing input gap.
    let capture_out = Command::new(alan_bin_path())
        .args([
            "codemode",
            "capture",
            "--name",
            "sort-items",
            "--cwd",
            "/mnt/project",
            "--mount",
            &mount_arg,
            "--path",
            "/mnt/project/items.json",
            "--path",
            "/mnt/project/secrets.env",
            "--path",
            "/mnt/project/missing.json",
            "--supplied-by",
            "user:morris",
            "--expect-value",
            r#"["alpha","beta","gamma"]"#,
            "--output",
            example_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .await
        .expect("run capture");
    assert!(
        capture_out.status.success(),
        "capture failed: stdout={} stderr={}",
        String::from_utf8_lossy(&capture_out.stdout),
        String::from_utf8_lossy(&capture_out.stderr)
    );
    let capture_json: Value = serde_json::from_slice(&capture_out.stdout).expect("parse capture");
    assert_eq!(capture_json["input_count"], 2, "{capture_json}");
    assert_eq!(capture_json["gap_count"], 1, "{capture_json}");
    assert_eq!(capture_json["redaction_count"], 1, "{capture_json}");
    assert_eq!(capture_json["supplied_by"], "user:morris", "{capture_json}");

    let saved_raw = std::fs::read_to_string(&example_path).expect("read saved fixture");
    for (idx, needle) in ["cli-secret-val", "cli-bearer-secret", "sk-1234567890abcdef"]
        .into_iter()
        .enumerate()
    {
        assert!(
            !saved_raw.contains(needle),
            "saved fixture leaked redacted test marker at index {idx}"
        );
    }
    let saved_json: Value = serde_json::from_str(&saved_raw).expect("parse saved fixture");
    assert_eq!(saved_json["gaps"][0]["path"], "/mnt/project/missing.json");
    assert_eq!(saved_json["gaps"][0]["reason"], "not_found");

    // Remove the original host project directory to PROVE offline diff/replay never touches live mounts!
    std::fs::remove_dir_all(&project_dir).expect("remove original project dir");

    // 3. Offline `alan codemode diff --json` comparing baseline vs fixed draft.
    let baseline_ts = temp.path().join("baseline.ts");
    let draft_ts = temp.path().join("draft.ts");
    let bad_type_ts = temp.path().join("bad_type.ts");
    std::fs::write(
        &baseline_ts,
        r#"const d = await alan.ns.readJson("/mnt/project/items.json"); return d.items;"#,
    )
    .unwrap();
    std::fs::write(
        &draft_ts,
        r#"const d = await alan.ns.readJson("/mnt/project/items.json"); return [...d.items].sort();"#,
    )
    .unwrap();
    std::fs::write(
        &bad_type_ts,
        r#"const d = await alan.ns.readJson("/mnt/project/items.json"); const n: number = "bad"; return [d, n];"#,
    )
    .unwrap();

    let diff_out = Command::new(alan_bin_path())
        .args([
            "codemode",
            "diff",
            "--baseline",
            baseline_ts.to_str().unwrap(),
            "--draft",
            draft_ts.to_str().unwrap(),
            "--example",
            example_path.to_str().unwrap(),
            "--check",
            "--json",
        ])
        .output()
        .await
        .expect("run alan codemode diff");
    assert!(
        diff_out.status.success(),
        "diff failed: stdout={} stderr={}",
        String::from_utf8_lossy(&diff_out.stdout),
        String::from_utf8_lossy(&diff_out.stderr)
    );
    let diff_json: Value = serde_json::from_slice(&diff_out.stdout).expect("parse diff json");
    assert_eq!(diff_json["offline_guarantees"]["live_mounts"], false);
    assert_eq!(diff_json["offline_guarantees"]["llm_inference"], false);
    assert_eq!(diff_json["summary"]["changed_examples"], 1, "{diff_json}");
    assert_eq!(
        diff_json["summary"]["baseline_passed_expectations"], 0,
        "{diff_json}"
    );
    assert_eq!(
        diff_json["summary"]["draft_passed_expectations"], 1,
        "{diff_json}"
    );

    // 4. Offline `alan codemode replay --check --json` on the fixed draft passes.
    let replay_out = Command::new(alan_bin_path())
        .args([
            "codemode",
            "replay",
            "--script",
            draft_ts.to_str().unwrap(),
            "--example",
            example_path.to_str().unwrap(),
            "--check",
            "--json",
        ])
        .output()
        .await
        .expect("run alan codemode replay");
    assert!(
        replay_out.status.success(),
        "replay failed: stdout={} stderr={}",
        String::from_utf8_lossy(&replay_out.stdout),
        String::from_utf8_lossy(&replay_out.stderr)
    );
    let replay_json: Value = serde_json::from_slice(&replay_out.stdout).expect("parse replay");
    assert_eq!(
        replay_json["all_expectations_matched"], true,
        "{replay_json}"
    );

    // 5. Draft TypeScript type error fails BEFORE any fixture I/O (`ap_calls == 0`).
    let type_err_out = Command::new(alan_bin_path())
        .args([
            "codemode",
            "diff",
            "--baseline",
            baseline_ts.to_str().unwrap(),
            "--draft",
            bad_type_ts.to_str().unwrap(),
            "--example",
            example_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .await
        .expect("run diff on bad draft");
    assert!(type_err_out.status.success());
    let type_err_json: Value =
        serde_json::from_slice(&type_err_out.stdout).expect("parse type error diff");
    assert_eq!(
        type_err_json["summary"]["draft_type_errors"], 1,
        "{type_err_json}"
    );
    assert_eq!(
        type_err_json["examples"][0]["draft"]["error_code"],
        "CODEMODE_TYPE_ERROR"
    );
    assert_eq!(
        type_err_json["examples"][0]["draft"]["stats"]["ap_calls"],
        0
    );
    assert_eq!(
        type_err_json["examples"][0]["draft"]["stats"]["bytes_read"],
        0
    );

    // 6. Negative fixture (`expect_success: false`, `CODEMODE_TYPE_ERROR`):
    //    `diff --check` MUST exit 0 when the draft matches the negative expectation,
    //    and exit non-zero when the draft succeeds instead of producing the expected error.
    let manifest_dir = temp.path().join("external-manifest-dir");
    std::fs::create_dir_all(&manifest_dir).expect("create external manifest dir");
    let manifest_file = manifest_dir.join("action-manifest.json");
    std::fs::write(
        &manifest_file,
        serde_json::to_string(&json!({
            "schema_version": 1,
            "mode": "async_ap",
            "script_sha256": sha256_hex(b"seed"),
            "cwd": "/mnt/project",
            "observed_inputs": [],
            "tainted": false,
            "taint_provenance": [],
            "proposal_digests": [],
            "success": true,
            "stats": {
                "elapsed_ms": 0,
                "ap_calls": 0,
                "bytes_read": 0,
                "decisions_used": 0,
                "proposals_emitted": 0
            }
        }))
        .unwrap(),
    )
    .expect("write standalone manifest");

    let neg_example_path = temp.path().join("negative_example.json");
    let neg_capture = Command::new(alan_bin_path())
        .args([
            "codemode",
            "capture",
            "--manifest",
            manifest_file.to_str().unwrap(),
            "--path",
            "/mnt/project/missing-neg.json",
            "--supplied-by",
            "verifier:negative-suite",
            "--expect-error-code",
            "CODEMODE_TYPE_ERROR",
            "--output",
            neg_example_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .await
        .expect("capture negative example");
    assert!(
        neg_capture.status.success(),
        "negative capture failed: stdout={} stderr={}",
        String::from_utf8_lossy(&neg_capture.stdout),
        String::from_utf8_lossy(&neg_capture.stderr)
    );
    let neg_raw = std::fs::read_to_string(&neg_example_path).expect("read negative example");
    assert!(
        !neg_raw.contains(&manifest_dir.display().to_string()),
        "captured origin.action_ref must not leak external Host path: {neg_raw}"
    );
    let neg_json: Value = serde_json::from_str(&neg_raw).expect("parse negative example");
    assert_eq!(
        neg_json["origin"]["action_ref"], "file:action-manifest.json",
        "{neg_json}"
    );

    let neg_diff_pass = Command::new(alan_bin_path())
        .args([
            "codemode",
            "diff",
            "--baseline",
            baseline_ts.to_str().unwrap(),
            "--draft",
            bad_type_ts.to_str().unwrap(),
            "--example",
            neg_example_path.to_str().unwrap(),
            "--check",
            "--json",
        ])
        .output()
        .await
        .expect("run diff --check on matching negative fixture");
    assert!(
        neg_diff_pass.status.success(),
        "diff --check must exit 0 on matching negative fixture: stdout={} stderr={}",
        String::from_utf8_lossy(&neg_diff_pass.stdout),
        String::from_utf8_lossy(&neg_diff_pass.stderr)
    );
    let neg_diff_json: Value =
        serde_json::from_slice(&neg_diff_pass.stdout).expect("parse negative diff json");
    assert_eq!(neg_diff_json["summary"]["draft_failures"], 1);
    assert_eq!(neg_diff_json["summary"]["draft_passed_expectations"], 1);

    let neg_diff_fail = Command::new(alan_bin_path())
        .args([
            "codemode",
            "diff",
            "--baseline",
            bad_type_ts.to_str().unwrap(),
            "--draft-code",
            "return 123;",
            "--example",
            neg_example_path.to_str().unwrap(),
            "--check",
            "--json",
        ])
        .output()
        .await
        .expect("run diff --check on mismatched negative fixture");
    assert!(
        !neg_diff_fail.status.success(),
        "diff --check must exit non-zero when draft fails negative expectation"
    );

    // 7. Capture with key-based JSON secret and Host path inside `--expect-value` redacts both,
    //    and rejects symlinks via O_NOFOLLOW as a `no_access` gap.
    let secret_project_dir = temp.path().join("host-secret-project");
    std::fs::create_dir_all(&secret_project_dir).expect("create secret project dir");
    std::fs::write(secret_project_dir.join("a.txt"), "ok").expect("write a.txt");
    let outside_secret = temp.path().join("outside.txt");
    std::fs::write(&outside_secret, "OUTSIDE_SYMLINK_SECRET").expect("write outside.txt");
    std::os::unix::fs::symlink(&outside_secret, secret_project_dir.join("link.txt"))
        .expect("create symlink");
    let secret_mount = format!("/mnt/project={}", secret_project_dir.display());
    let expect_with_secrets = json!({
        "password": "cli-expect-password-secret",
        "api_key": "cli-expect-apikey-secret",
        "source": format!("{}/a.txt", secret_project_dir.display()),
    })
    .to_string();
    let scrubbed_example_path = temp.path().join("scrubbed_expect.json");
    let scrubbed_out = Command::new(alan_bin_path())
        .args([
            "codemode",
            "capture",
            "--cwd",
            "/mnt/project",
            "--mount",
            &secret_mount,
            "--path",
            "/mnt/project/a.txt",
            "--path",
            "/mnt/project/link.txt",
            "--supplied-by",
            "verifier:redaction",
            "--expect-value",
            &expect_with_secrets,
            "--output",
            scrubbed_example_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .await
        .expect("capture scrubbed expectation");
    assert!(
        scrubbed_out.status.success(),
        "scrubbed capture failed: stdout={} stderr={}",
        String::from_utf8_lossy(&scrubbed_out.stdout),
        String::from_utf8_lossy(&scrubbed_out.stderr)
    );
    let scrubbed_raw =
        std::fs::read_to_string(&scrubbed_example_path).expect("read scrubbed fixture");
    for (idx, needle) in [
        "cli-expect-password-secret",
        "cli-expect-apikey-secret",
        "OUTSIDE_SYMLINK_SECRET",
        &secret_project_dir.display().to_string(),
    ]
    .into_iter()
    .enumerate()
    {
        assert!(
            !scrubbed_raw.contains(needle),
            "captured expectation leaked redacted test marker at index {idx}"
        );
    }
    let scrubbed_json: Value = serde_json::from_str(&scrubbed_raw).expect("parse scrubbed fixture");
    assert_eq!(
        scrubbed_json["expectation"]["value"]["password"],
        "[REDACTED reason=secret_key]"
    );
    assert_eq!(
        scrubbed_json["expectation"]["value"]["source"],
        "/mnt/project/a.txt"
    );
    assert_eq!(scrubbed_json["gaps"][0]["path"], "/mnt/project/link.txt");
    assert_eq!(scrubbed_json["gaps"][0]["reason"], "no_access");
}
