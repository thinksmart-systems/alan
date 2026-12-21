use super::*;
use alan_agent_engine::tools::{Tool, ToolCapability, ToolContext, ToolRegistry, ToolResult};
use alan_agent_engine::{
    AgentProcessConfig, HookDecision, LlmClient, ToolPolicyHook, TrustPosture,
};
use alan_ap::ErrorCode;
use alan_llm::{GenerationResponse, MockLlmProvider, TokenUsage, ToolCall};
use alan_os_host::{AlanOsHost, HostBootConfig, HostEndpointPaths};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

struct NsEchoTool;

impl Tool for NsEchoTool {
    fn name(&self) -> &str {
        "ns_echo"
    }

    fn description(&self) -> &str {
        "Echo tool for ns yield test"
    }

    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": { "msg": { "type": "string" } },
            "required": ["msg"],
            "additionalProperties": false
        })
    }

    fn execute(&self, arguments: serde_json::Value, _ctx: &ToolContext) -> ToolResult {
        Box::pin(async move { Ok(serde_json::json!({ "echoed": arguments })) })
    }
}

struct YieldOnceHook {
    escalated: AtomicBool,
}

impl ToolPolicyHook for YieldOnceHook {
    fn evaluate(
        &self,
        name: &str,
        _args: &serde_json::Value,
        _capability: ToolCapability,
    ) -> HookDecision {
        if !self.escalated.swap(true, Ordering::SeqCst) {
            HookDecision::Escalate(format!("confirm {name}"))
        } else {
            HookDecision::Allow
        }
    }
}

fn mock_text_response(text: &str) -> GenerationResponse {
    GenerationResponse {
        content: text.to_string(),
        thinking: None,
        thinking_signature: None,
        redacted_thinking: Vec::new(),
        tool_calls: Vec::new(),
        usage: Some(TokenUsage {
            prompt_tokens: 10,
            cached_prompt_tokens: None,
            completion_tokens: 5,
            total_tokens: 15,
            reasoning_tokens: None,
            ..Default::default()
        }),
        finish_reason: Some("stop".to_string()),
        provider_response_id: None,
        provider_response_status: None,
        warnings: Vec::new(),
    }
}

#[test]
fn parse_response_schema_arg_supports_inline_at_file_and_plain_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("schema.json");
    std::fs::write(
        &file,
        r#"{"type":"object","properties":{"ok":{"type":"boolean"}}}"#,
    )
    .unwrap();

    let inline = parse_response_schema_arg(r#"{"type":"string"}"#).unwrap();
    assert_eq!(inline["type"], "string");

    let at_file = parse_response_schema_arg(&format!("@{}", file.display())).unwrap();
    assert_eq!(at_file["type"], "object");

    let bare_file = parse_response_schema_arg(file.to_str().unwrap()).unwrap();
    assert_eq!(bare_file["type"], "object");

    assert!(parse_response_schema_arg("").is_err());
    assert!(parse_response_schema_arg("@/nonexistent/schema.json").is_err());
    assert!(parse_response_schema_arg(r#"{"type": 123}"#).is_err());
}

#[tokio::test]
async fn ns_commands_work_over_live_host_and_enforce_client_write_bounds() {
    let runtime = tempfile::tempdir().unwrap();
    let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).unwrap();
    let provider = MockLlmProvider::new().with_responses(vec![
        mock_text_response(r#"{"ok":true}"#),
        GenerationResponse {
            content: String::new(),
            thinking: None,
            thinking_signature: None,
            redacted_thinking: Vec::new(),
            tool_calls: vec![ToolCall {
                id: Some("call_1".to_string()),
                name: "ns_echo".to_string(),
                arguments: serde_json::json!({ "msg": "ask" }),
            }],
            usage: None,
            finish_reason: Some("tool_calls".to_string()),
            provider_response_id: None,
            provider_response_status: None,
            warnings: Vec::new(),
        },
        mock_text_response("after yield"),
    ]);
    let mut tools = ToolRegistry::new();
    tools.register(NsEchoTool);
    let process = AgentProcessConfig {
        trust_posture: TrustPosture::Governed,
        tool_policy_hook: Some(Arc::new(YieldOnceHook {
            escalated: AtomicBool::new(false),
        })),
        ..Default::default()
    };
    let config = HostBootConfig::ephemeral(process, LlmClient::new(provider), tools);
    let host = AlanOsHost::boot(config, paths.clone()).await.unwrap();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        host.serve_until(async move {
            let _ = shutdown_rx.await;
        })
        .await
    });

    let attached = LocalAttachment::new(paths).connect().await.unwrap();
    let shell = Shell::new(attached.root);

    // 1. ls, cat (with offset & max_bytes), and non-follow tail
    let mut out = Vec::new();
    run_with_shell(
        &shell,
        NsAction::Ls {
            path: "/agent/root".to_string(),
        },
        None,
        &mut out,
        std::future::pending(),
    )
    .await
    .unwrap();
    let listed = String::from_utf8(out).unwrap();
    assert!(listed.lines().any(|l| l == "machine"));

    let mut cat_full = Vec::new();
    run_with_shell(
        &shell,
        NsAction::Cat {
            path: "/agent/root/machine/ctl".to_string(),
            offset: 0,
            max_bytes: None,
        },
        None,
        &mut cat_full,
        std::future::pending(),
    )
    .await
    .unwrap();
    let mut cat_slice = Vec::new();
    run_with_shell(
        &shell,
        NsAction::Cat {
            path: "/agent/root/machine/ctl".to_string(),
            offset: 2,
            max_bytes: Some(10),
        },
        None,
        &mut cat_slice,
        std::future::pending(),
    )
    .await
    .unwrap();
    assert_eq!(cat_slice, cat_full[2..12]);

    // 2. write to engine-owned path is denied with NoAccess under AgentActorView::Client
    let write_err = run_with_shell(
        &shell,
        NsAction::Write {
            path: "/agent/root/io/output".to_string(),
        },
        Some(b"blocked".to_vec()),
        &mut Vec::new(),
        std::future::pending(),
    )
    .await
    .unwrap_err();
    assert!(
        write_err
            .to_string()
            .contains(&format!("{:?}", ErrorCode::NoAccess)),
        "unexpected error: {write_err}"
    );

    // 2b. write to client-writable machine/ctl succeeds
    run_with_shell(
        &shell,
        NsAction::Write {
            path: "/agent/root/machine/ctl".to_string(),
        },
        Some(b"interrupt".to_vec()),
        &mut Vec::new(),
        std::future::pending(),
    )
    .await
    .unwrap();

    // Hold a real Client descriptor across a generation on namespace.ap.sock.
    let summary = "/mnt/metrics/summary.json";
    let events = "/mnt/metrics/events";
    assert!(shell.write(summary, b"{}").await.is_err());
    let offset = shell.cat(events).await.unwrap().len() as u64;
    let mut telemetry = shell.tail_from(events, offset).await.unwrap();

    // 3. submit --schema --wait --json and non-follow tail
    let mut submit_out = Vec::new();
    run_with_shell(
        &shell,
        NsAction::Submit {
            target: "/agent/root".to_string(),
            mode: NsInputMode::FollowUp,
            intent: NsInputIntent::Agent,
            schema: Some(r#"{"type":"object","properties":{"ok":{"type":"boolean"}}}"#.to_string()),
            images: Vec::new(),
            wait: true,
            json: true,
            prompt: Some("return ok".to_string()),
        },
        None,
        &mut submit_out,
        std::future::pending(),
    )
    .await
    .unwrap();
    let submit_text = String::from_utf8(submit_out).unwrap();
    assert!(
        submit_text.contains("\"turn_finished\""),
        "submit_text={submit_text}"
    );

    let stats: serde_json::Value =
        serde_json::from_slice(&shell.cat(summary).await.unwrap()).unwrap();
    assert_eq!(stats["total_tokens"], 15, "{stats}");
    assert!(stats["cost_usd"].is_null());
    assert_eq!(stats["partial"], true);
    let mut metrics_out = Vec::new();
    run_with_shell(
        &shell,
        NsAction::Metrics {
            workstream: None,
            follow: false,
        },
        None,
        &mut metrics_out,
        std::future::pending(),
    )
    .await
    .unwrap();
    let cli_stats: serde_json::Value = serde_json::from_slice(&metrics_out).unwrap();
    assert_eq!(cli_stats["total_tokens"], 15);
    assert_eq!(cli_stats["partial"], true);
    let bytes = tokio::time::timeout(std::time::Duration::from_secs(3), telemetry.read(65536))
        .await
        .unwrap()
        .unwrap();
    telemetry.close().await.unwrap();
    let event = bytes
        .split(|c| *c == b'\n')
        .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
        .find(|e| e["kind"] == "generation")
        .unwrap();
    assert_eq!(event["workstream"]["input_tokens"], 10);
    assert_eq!(event["workstream"]["output_tokens"], 5);
    assert!(event["seq"].as_u64().unwrap() <= stats["seq"].as_u64().unwrap());

    let mut tail_out = Vec::new();
    run_with_shell(
        &shell,
        NsAction::Tail {
            path: "/agent/root/machine/ui/events".to_string(),
            offset: 0,
            follow: false,
        },
        None,
        &mut tail_out,
        std::future::pending(),
    )
    .await
    .unwrap();
    assert!(!tail_out.is_empty());

    // 4. submit triggering yield + respond
    let mut yield_out = Vec::new();
    run_with_shell(
        &shell,
        NsAction::Submit {
            target: "/agent/root".to_string(),
            mode: NsInputMode::FollowUp,
            intent: NsInputIntent::Agent,
            schema: None,
            images: Vec::new(),
            wait: true,
            json: true,
            prompt: Some("echo ask".to_string()),
        },
        None,
        &mut yield_out,
        std::future::pending(),
    )
    .await
    .unwrap();
    let yield_text = String::from_utf8(yield_out).unwrap();
    let req_id = yield_text
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|v| v["type"] == "yield_requested")
        .and_then(|v| v["request_id"].as_str().map(str::to_string))
        .unwrap_or_else(|| panic!("expected yield_requested event in: {yield_text}"));

    let mut stream = RootAgentClient::new(shell.clone(), "/agent/root")
        .event_stream()
        .await
        .unwrap();
    run_with_shell(
        &shell,
        NsAction::Respond {
            target: "/agent/root".to_string(),
            request_id: req_id,
            response: Some("approve".to_string()),
        },
        None,
        &mut Vec::new(),
        std::future::pending(),
    )
    .await
    .unwrap();

    let mut settled = false;
    for _ in 0..32 {
        match stream.next_event().await.unwrap() {
            EmbedEvent::TurnFinished { .. } | EmbedEvent::AgentSettled { .. } => {
                settled = true;
                break;
            }
            _ => {}
        }
    }
    assert!(settled, "turn did not complete after alan ns respond");

    // 5. ctl --wait --json
    let mut ctl_out = Vec::new();
    run_with_shell(
        &shell,
        NsAction::Ctl {
            target: "/agent/root".to_string(),
            wait: true,
            json: true,
            command: vec!["compact".to_string()],
        },
        None,
        &mut ctl_out,
        std::future::pending(),
    )
    .await
    .unwrap();
    let ctl_text = String::from_utf8(ctl_out).unwrap();
    assert!(
        ctl_text.contains("\"control_result\""),
        "ctl_text={ctl_text}"
    );
    assert!(ctl_text.contains("\"ok\":true"), "ctl_text={ctl_text}");

    let _ = shutdown_tx.send(());
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn ns_submit_wait_exits_promptly_on_shutdown_signal() {
    // Pause root queue so the queued next_turn submission waits until shutdown fires.
    let provider = MockLlmProvider::new().with_responses(vec![mock_text_response("ok")]);
    let cfg = AgentProcessConfig {
        trust_posture: TrustPosture::Governed,
        ..Default::default()
    };
    let runtime = tempfile::tempdir().unwrap();
    let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).unwrap();
    let host = AlanOsHost::boot(
        HostBootConfig::ephemeral(cfg, LlmClient::new(provider), ToolRegistry::new()),
        paths.clone(),
    )
    .await
    .unwrap();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        host.serve_until(async {
            let _ = shutdown_rx.await;
        })
        .await
    });
    let attachment = LocalAttachment::new(paths).connect().await.unwrap();
    let shell = Shell::new(attachment.root);

    RootAgentClient::new(shell.clone(), "/agent/root".to_string())
        .write_ctl("queue-v1 pause")
        .await
        .unwrap();

    let (sig_tx, sig_rx) = tokio::sync::oneshot::channel::<()>();
    let mut submit_out = Vec::new();
    let submit_fut = run_with_shell(
        &shell,
        NsAction::Submit {
            target: "/agent/root".to_string(),
            mode: NsInputMode::NextTurn,
            intent: NsInputIntent::Agent,
            schema: None,
            images: vec![],
            wait: true,
            json: true,
            prompt: Some("held in paused queue".to_string()),
        },
        None,
        &mut submit_out,
        async {
            let _ = sig_rx.await;
        },
    );
    let trigger = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let _ = sig_tx.send(());
    });
    tokio::time::timeout(std::time::Duration::from_secs(3), submit_fut)
        .await
        .expect("ns submit --wait must unblock on shutdown signal")
        .unwrap();
    trigger.await.unwrap();

    let _ = shutdown_tx.send(());
    server.await.unwrap().unwrap();
}

#[test]
fn parse_ns_reify_cli_args() {
    use crate::cli::dispatch::{Cli, Commands};
    let cli = <Cli as clap::Parser>::try_parse_from([
        "alan",
        "ns",
        "reify",
        "--runtime-dir",
        "/tmp/alan-rt",
        "--mount-dir",
        "/tmp/alan-mnt",
    ])
    .expect("ns reify args should parse");
    match cli.command {
        Some(Commands::Ns(ns)) => {
            assert_eq!(ns.runtime_dir, Some(PathBuf::from("/tmp/alan-rt")));
            match ns.action {
                NsAction::Reify { mount_dir } => {
                    assert_eq!(mount_dir, PathBuf::from("/tmp/alan-mnt"));
                }
                other => panic!("expected Reify, got {other:?}"),
            }
        }
        _ => panic!("expected Ns command"),
    }
}
