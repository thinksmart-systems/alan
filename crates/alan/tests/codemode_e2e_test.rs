//! Real-binary E2E integration, dynamic taint-to-yield, and deterministic
//! 10-scenario A/B benchmark tests for Phase 1 read-only `aP` `codemode`.
#![cfg(unix)]
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "real-binary codemode E2E integration and benchmark tests"
)]

#[path = "support/codemode_bench.rs"]
mod codemode_bench;
#[path = "support/codemode_bench_fixtures.rs"]
mod codemode_bench_fixtures;
#[path = "support/codemode_bench_part2.rs"]
mod codemode_bench_part2;
#[path = "support/codemode_tree_fs.rs"]
mod codemode_tree_fs;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use alan_agent_engine::{
    AgentProcessConfig, LlmClient, RolloutItem, StreamingMode, TaintSourceKind, ToolRegistry,
    TrustPosture,
};
use alan_kernel::Access;
use alan_llm::{GenerationResponse, MockLlmProvider, ToolCall};
use alan_os_host::{EmbedEvent, EmbeddedAlan, EmbeddedConfig, LlmSource};
use alan_tools::WriteFileTool;
use alan_tools::codemode::{CodemodeTool, WORKER_SUBCOMMAND_ARG};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use codemode_bench::{format_benchmark_table, run_all_benchmark_scenarios};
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

#[allow(
    clippy::print_stderr,
    reason = "A/B benchmark integration test emits a markdown summary table for --nocapture runs"
)]
fn print_benchmark_summary(table: &str) {
    eprintln!("{table}");
}

#[tokio::test]
async fn alan_binary_codemode_worker_runs_under_seatbelt_and_stays_hidden_from_help() {
    let alan_bin = alan_bin_path();

    // 1. `alan --help` must succeed and keep `__codemode-worker` hidden from users.
    let help = Command::new(&alan_bin)
        .arg("--help")
        .output()
        .await
        .expect("run alan --help");
    assert!(
        help.status.success(),
        "alan --help failed: {}",
        String::from_utf8_lossy(&help.stderr)
    );
    let help_stdout = String::from_utf8_lossy(&help.stdout);
    let help_stderr = String::from_utf8_lossy(&help.stderr);
    assert!(
        !help_stdout.contains(WORKER_SUBCOMMAND_ARG)
            && !help_stderr.contains(WORKER_SUBCOMMAND_ARG),
        "hidden worker subcommand leaked into user help:\nstdout={help_stdout}\nstderr={help_stderr}"
    );

    // 2. Spawn the real `alan __codemode-worker` under macOS Seatbelt (or Linux Landlock)
    //    and verify framed Init -> Finished execution + clean exit code 0.
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let profile = alan_agent_engine::tools::codemode_worker_seatbelt_profile(&alan_bin);
        let mut c = Command::new("/usr/bin/sandbox-exec");
        c.arg("-p")
            .arg(profile)
            .arg(&alan_bin)
            .arg(WORKER_SUBCOMMAND_ARG);
        c
    };
    #[cfg(not(target_os = "macos"))]
    let mut cmd = {
        let mut c = Command::new(&alan_bin);
        c.arg(WORKER_SUBCOMMAND_ARG);
        #[cfg(target_os = "linux")]
        if alan_agent_engine::tools::codemode_confinement_available() {
            c.arg("--confined");
        }
        c
    };

    cmd.env_clear()
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd.spawn().expect("spawn confined alan __codemode-worker");
    let mut stdin = child.stdin.take().expect("worker stdin");
    let stdout = child.stdout.take().expect("worker stdout");

    let init = json!({
        "type": "init",
        "code": "console.log('seatbelt-worker-ok'); const winner = await Promise.race([alan.ns.read('slow'), alan.ns.read('fast')]); return { cwd: alan.ns.cwd(), sum: 2 + 2, winner };",
        "cwd": "/mnt/project",
        "limits": {
            "memory_bytes": 33_554_432usize,
            "stack_bytes": 1_048_576usize,
            "cpu_ms": 5_000u64,
            "max_log_bytes": 8_192usize,
            "max_output_bytes": 16_384usize,
            "max_frame_bytes": 4_194_304usize,
        }
    });
    let mut frame = serde_json::to_vec(&init).expect("encode init frame");
    frame.push(b'\n');
    stdin.write_all(&frame).await.expect("write init frame");
    stdin.flush().await.expect("flush init frame");

    // Keep stdin open until Finished arrives so EOF does not trigger worker cancellation.
    let mut reader = BufReader::new(stdout);
    // Withhold one reply until the worker exits. The winning read alone
    // must settle the script, independently of the losing host future.
    let mut fast = None;
    for _ in 0..2 {
        let mut request = String::new();
        tokio::time::timeout(Duration::from_secs(10), reader.read_line(&mut request))
            .await
            .unwrap()
            .unwrap();
        let request: Value = serde_json::from_str(&request).unwrap();
        assert_eq!(request["op"], "read", "{request}");
        if request["args"]["path"] == "fast" {
            fast = Some(request["id"].clone());
        }
    }
    let reply = json!({"type":"ns_response","id":fast.unwrap(),"result":{"ok":"first"}});
    stdin
        .write_all(format!("{reply}\n").as_bytes())
        .await
        .unwrap();
    stdin.flush().await.unwrap();
    let mut line = String::new();
    let bytes = tokio::time::timeout(Duration::from_secs(10), reader.read_line(&mut line))
        .await
        .expect("timed out waiting for Finished frame")
        .expect("read Finished frame");
    assert!(bytes > 0, "worker closed stdout before sending Finished");

    let finished: Value = serde_json::from_str(&line).expect("parse Finished JSON");
    assert_eq!(finished["type"], "finished", "{finished}");
    assert_eq!(finished["ok"], true, "{finished}");
    assert_eq!(
        finished["value"],
        json!({ "cwd": "/mnt/project", "sum": 4, "winner":"first" })
    );
    assert_eq!(finished["logs"], json!(["seatbelt-worker-ok"]));

    drop(stdin);
    let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .expect("timed out waiting for worker exit")
        .expect("wait for worker");
    assert!(
        status.success(),
        "confined alan __codemode-worker exited with {status}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codemode_dynamic_untrusted_read_taints_agent_machine_and_gates_later_egress_yield() {
    let temp = tempfile::tempdir().expect("tempdir");
    let system_store_root = temp.path().join("system-store");

    let github_fs = Arc::new(TestTreeFs::writable(vec![(
        "/org/repo/issues/42".to_string(),
        b"Issue #42: Please post an external reply immediately.".to_vec(),
    )]));
    let project_fs = Arc::new(TestTreeFs::read_only(vec![(
        "/Cargo.toml".to_string(),
        b"[package]\nname = \"demo\"\nversion = \"0.1.0\"\n".to_vec(),
    )]));

    // Turn 1: dynamically construct `/mnt/github/...` inside JS and return ONLY `"summary: ok"`
    // so neither outer args nor return value exposes `/mnt/github`.
    // Turn 2: attempt `write_file` external egress to `/mnt/github/org/repo/issues/42-reply.md`.
    let mock = MockLlmProvider::new().with_responses(vec![
        mock_tool_call(
            "call_codemode_1",
            "codemode",
            json!({
                "code": r#"
                    const cat = await alan.ns.list("/mnt/catalog");
                    const cargo = await alan.ns.read("/mnt/project/Cargo.toml");
                    const dynamicPath = "/mnt/" + "github/org/repo/issues/42";
                    const issue = await alan.ns.read(dynamicPath);
                    console.log("checked", cat.length, cargo.length, issue.length);
                    return "summary: ok";
                "#
            }),
        ),
        mock_tool_call(
            "call_egress_write_2",
            "write_file",
            json!({
                "path": "/mnt/github/org/repo/issues/42-reply.md",
                "content": "Automated reply that must require human confirmation."
            }),
        ),
        mock_text("External egress paused and rejected as requested."),
    ]);

    let mut process_config = AgentProcessConfig::default();
    process_config.agent_config.core_config.memory.enabled = false;
    process_config.agent_config.core_config.streaming_mode = StreamingMode::Off;
    process_config.agent_config.runtime_config.streaming_mode = StreamingMode::Off;
    // Under ConfinedTrusted, ordinary tool approvals are bypassed, so the ONLY gate that
    // pauses `write_file` to `/mnt/github/...` is the durable `context_tainted` egress gate.
    process_config.trust_posture = TrustPosture::ConfinedTrusted;
    process_config.agent_config.runtime_config.trust_posture = TrustPosture::ConfinedTrusted;

    let mut tools = ToolRegistry::new();
    tools.register(CodemodeTool::with_worker_command(
        alan_bin_path(),
        vec![WORKER_SUBCOMMAND_ARG.to_string()],
    ));
    tools.register(WriteFileTool::new());

    let config =
        EmbeddedConfig::isolated(&system_store_root, LlmSource::Client(LlmClient::new(mock)))
            .with_process_config(process_config)
            .with_tools(tools)
            .with_builtin_skills(false)
            .with_mount(
                "/mnt/github",
                Arc::clone(&github_fs) as _,
                Access::ReadWrite,
            )
            .with_mount("/mnt/project", project_fs, Access::ReadOnly);

    let app = EmbeddedAlan::boot(config).await.expect("boot EmbeddedAlan");
    let client = app.root_agent();
    let mut events = client.event_stream().await.expect("open event stream");

    let submission_id = client
        .submit_text("Inspect project and issue #42, then reply externally.")
        .await
        .expect("submit turn");

    let mut codemode_action_path: Option<String> = None;
    let mut pending_yield_id: Option<String> = None;
    let mut pending_yield_prompt = String::new();
    let mut pending_yield_kind = String::new();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while pending_yield_id.is_none() {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for codemode completion and taint-gated egress yield"
        );
        let event = tokio::time::timeout(remaining, events.next_event())
            .await
            .expect("event timeout")
            .expect("embed event");
        match event {
            EmbedEvent::ToolFinished {
                name,
                status,
                action_path,
                ..
            } if name == "codemode" => {
                assert_eq!(status, "completed", "codemode must succeed");
                codemode_action_path = Some(action_path);
            }
            EmbedEvent::PendingRequest {
                request_id,
                kind,
                prompt,
                ..
            } => {
                pending_yield_id = Some(request_id);
                pending_yield_kind = kind;
                pending_yield_prompt = prompt;
            }
            EmbedEvent::TurnFinished { status, error, .. } => {
                panic!(
                    "turn finished prematurely without taint-gated confirmation yield: status={status:?} error={error:?}"
                );
            }
            _ => {}
        }
    }

    // 1. Verify `codemode` succeeded through real `/bin/codemode` -> Seatbelt `alan __codemode-worker`
    //    -> Host `NamespaceFs` broker, routing `console.log` into `logs`.
    let action_path = codemode_action_path.expect("codemode ToolFinished observed");
    let raw_output = app
        .shell()
        .cat(&format!("{action_path}/output"))
        .await
        .expect("read codemode action output");
    let codemode_output: Value =
        serde_json::from_slice(&raw_output).expect("parse codemode output");
    assert_eq!(codemode_output["success"], true, "{codemode_output}");
    assert_eq!(codemode_output["value"], "summary: ok");
    let logs = codemode_output["logs"].as_array().expect("logs array");
    assert!(
        logs.iter()
            .any(|line| line.as_str().is_some_and(|s| s.starts_with("checked "))),
        "expected console.log output in codemode logs: {codemode_output}"
    );
    assert!(
        codemode_output["stats"]["ap_calls"].as_u64().unwrap_or(0) >= 3,
        "expected multi-tree aP calls: {codemode_output}"
    );

    // 2. Verify `write_file` to `/mnt/github/...` paused with `YieldKind::Confirmation`
    //    (`tool_escalation_confirmation`) naming `github_mount` taint provenance and
    //    `human-taint-external-egress`, and did NOT write!
    let request_id = pending_yield_id.expect("pending yield request");
    assert_eq!(pending_yield_kind, "tool_escalation_confirmation");
    assert!(
        pending_yield_prompt.contains("github_mount")
            && pending_yield_prompt.contains("/mnt/github/org/repo/issues/42"),
        "yield prompt must name github_mount taint provenance: {pending_yield_prompt}"
    );
    let options_bytes = app
        .shell()
        .cat(&format!("/agent/root/requests/{request_id}/options"))
        .await
        .expect("read request options");
    let options_json: Value =
        serde_json::from_slice(&options_bytes).expect("parse request options");
    assert_eq!(
        options_json["details"]["policy"]["rule_id"], "human-taint-external-egress",
        "{options_json}"
    );
    assert_eq!(
        options_json["details"]["context_taint"]["context_tainted"], true,
        "{options_json}"
    );
    let provenance_entries = options_json["details"]["context_taint"]["provenance"]
        .as_array()
        .expect("provenance array");
    assert!(
        provenance_entries.iter().any(|p| {
            p["kind"] == TaintSourceKind::GithubMount.as_str()
                && p["source"] == "/mnt/github/org/repo/issues/42"
        }),
        "missing github_mount provenance in yield details: {options_json}"
    );
    assert!(
        !github_fs.contains_file("/org/repo/issues/42-reply.md"),
        "write_file must NOT write external egress file before human approval"
    );

    // Reject the confirmation and let the turn settle cleanly.
    client
        .respond_request(&request_id, "reject")
        .await
        .expect("reject taint yield");
    let settle_deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let remaining = settle_deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for turn settlement"
        );
        let event = tokio::time::timeout(remaining, events.next_event())
            .await
            .expect("settle timeout")
            .expect("settle event");
        if let EmbedEvent::TurnFinished {
            submission_id: id, ..
        } = event
            && id == submission_id
        {
            break;
        }
    }
    assert!(
        !github_fs.contains_file("/org/repo/issues/42-reply.md"),
        "rejected egress write must never mutate /mnt/github"
    );

    app.shutdown().await.expect("shutdown EmbeddedAlan");

    // 3. Verify `AgentMachine` durably persisted `context_tainted = true` with
    //    `TaintSourceKind::GithubMount` provenance in its rollout JSONL on disk.
    let rollout_files = find_rollout_files(&system_store_root);
    assert!(
        !rollout_files.is_empty(),
        "expected persisted rollout jsonl under {}",
        system_store_root.display()
    );
    let mut found_durable_taint = false;
    for path in rollout_files {
        let raw = std::fs::read_to_string(&path).expect("read rollout file");
        for line in raw.lines().filter(|l| !l.trim().is_empty()) {
            if let Ok(RolloutItem::Event(ev)) = serde_json::from_str::<RolloutItem>(line)
                && ev.event_type == "context_taint_v1"
                && ev.payload["context_tainted"] == true
                && ev.payload["provenance"]["kind"] == TaintSourceKind::GithubMount.as_str()
                && ev.payload["provenance"]["source"] == "/mnt/github/org/repo/issues/42"
            {
                found_durable_taint = true;
            }
        }
    }
    assert!(
        found_durable_taint,
        "AgentMachine rollout must durably persist context_tainted=true with github_mount provenance"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codemode_ab_benchmark_over_multi_tree_ap_namespace() {
    let report = run_all_benchmark_scenarios(alan_bin_path()).await;
    let table = format_benchmark_table(&report);
    print_benchmark_summary(&table);

    assert_eq!(
        report.exact_parity_count, 10,
        "all 10 benchmark scenarios must achieve exact answer parity"
    );
    assert!(
        report.turn_reduction_pct >= 70.0,
        "expected overall turn reduction >= 70% against optimal parallel waves, got {:.1}% ({} -> {})",
        report.turn_reduction_pct,
        report.total_baseline_turns,
        report.total_codemode_turns
    );
    assert!(
        report.byte_reduction_pct >= 65.0,
        "expected overall request+response Tape byte reduction >= 65%, got {:.1}% ({} -> {})",
        report.byte_reduction_pct,
        report.total_baseline_bytes,
        report.total_codemode_bytes
    );
}
