use super::McpRegistry;
use super::protocol::MCP_PROTOCOL_VERSION;
use super::run_mcp_with_io;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use alan_agent_engine::tools::{Tool, ToolContext, ToolRegistry, ToolResult};
use alan_agent_engine::{
    AgentProcessConfig, HookDecision, LlmClient, ToolPolicyHook, TrustPosture,
};
use alan_agent_protocol::ToolCapability;
use alan_llm::{GenerationResponse, MockLlmProvider, TokenUsage, ToolCall};
use alan_os_host::{
    AlanOsHost, EmbeddedAlan, EmbeddedConfig, HostBootConfig, HostEndpointPaths, LlmSource,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::oneshot;

use crate::cli::rpc::protocol::encode_lf_jsonl_line;

const TEST_TIMEOUT: Duration = Duration::from_secs(20);

struct McpEchoTool;

impl Tool for McpEchoTool {
    fn name(&self) -> &str {
        "mcp_echo"
    }

    fn description(&self) -> &str {
        "Echo payload for MCP tests"
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "msg": { "type": "string" } },
            "required": ["msg"],
            "additionalProperties": false
        })
    }

    fn execute(&self, arguments: Value, _context: &ToolContext) -> ToolResult {
        Box::pin(async move { Ok(json!({ "echoed": arguments })) })
    }
}

struct EscalateOnceHook {
    escalated: AtomicBool,
}

impl ToolPolicyHook for EscalateOnceHook {
    fn evaluate(
        &self,
        _tool_name: &str,
        _arguments: &Value,
        _capability: ToolCapability,
    ) -> HookDecision {
        if !self.escalated.swap(true, Ordering::SeqCst) {
            HookDecision::Escalate("confirm mcp_echo".to_string())
        } else {
            HookDecision::Allow
        }
    }
}

fn mock_text(text: &str) -> GenerationResponse {
    GenerationResponse {
        content: text.to_string(),
        thinking: None,
        thinking_signature: None,
        redacted_thinking: Vec::new(),
        tool_calls: Vec::new(),
        usage: Some(TokenUsage {
            prompt_tokens: 12,
            completion_tokens: 6,
            total_tokens: 18,
            ..Default::default()
        }),
        finish_reason: None,
        warnings: Vec::new(),
        provider_response_id: None,
        provider_response_status: None,
    }
}

fn mock_tool(call_id: &str, name: &str, args: Value) -> GenerationResponse {
    GenerationResponse {
        tool_calls: vec![ToolCall {
            id: Some(call_id.to_string()),
            name: name.to_string(),
            arguments: args,
        }],
        usage: None,
        ..mock_text("")
    }
}

async fn send_rpc<W: tokio::io::AsyncWrite + Unpin>(writer: &mut W, msg: &Value) {
    let bytes = encode_lf_jsonl_line(msg).unwrap();
    writer.write_all(&bytes).await.unwrap();
    writer.flush().await.unwrap();
}

async fn recv_rpc<R: tokio::io::AsyncRead + Unpin>(reader: &mut BufReader<R>) -> Value {
    let mut raw = Vec::new();
    let n = tokio::time::timeout(TEST_TIMEOUT, reader.read_until(b'\n', &mut raw))
        .await
        .expect("timed out reading MCP response")
        .unwrap();
    assert!(n > 0, "unexpected EOF on MCP stdout");
    if raw.last() == Some(&b'\n') {
        raw.pop();
    }
    if raw.last() == Some(&b'\r') {
        raw.pop();
    }
    serde_json::from_slice(&raw).unwrap()
}

fn parse_tool_payload(resp: &Value) -> (Value, bool) {
    let result = &resp["result"];
    let is_error = result["isError"].as_bool().unwrap_or(false);
    let text = result["content"][0]["text"].as_str().unwrap();
    (serde_json::from_str(text).unwrap(), is_error)
}

async fn call_tool<W: tokio::io::AsyncWrite + Unpin, R: tokio::io::AsyncRead + Unpin>(
    writer: &mut W,
    reader: &mut BufReader<R>,
    id: i64,
    name: &str,
    arguments: Value,
) -> (Value, bool) {
    send_rpc(
        writer,
        &json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": name, "arguments": arguments } }),
    )
    .await;
    parse_tool_payload(&recv_rpc(reader).await)
}

async fn close_mcp_io(
    writer: tokio::io::DuplexStream,
    task: tokio::task::JoinHandle<anyhow::Result<()>>,
) {
    drop(writer);
    tokio::time::timeout(TEST_TIMEOUT, task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

fn spawn_mcp_io(
    registry: &Arc<McpRegistry>,
) -> (
    tokio::io::DuplexStream,
    BufReader<tokio::io::DuplexStream>,
    oneshot::Sender<()>,
    tokio::task::JoinHandle<anyhow::Result<()>>,
) {
    let (client_in, server_in) = tokio::io::duplex(64 * 1024);
    let (server_out, client_out) = tokio::io::duplex(64 * 1024);
    let (sig_tx, sig_rx) = oneshot::channel();
    let task = tokio::spawn(run_mcp_with_io(
        Arc::clone(registry),
        server_in,
        server_out,
        sig_rx,
    ));
    (client_in, BufReader::new(client_out), sig_tx, task)
}

#[tokio::test]
async fn mcp_initialize_tools_list_and_fail_closed_guardrails() {
    let registry = Arc::new(McpRegistry::new());
    let (mut writer, mut reader, _sig_tx, server_task) = spawn_mcp_io(&registry);

    // 1. initialize
    send_rpc(
        &mut writer,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
    )
    .await;
    let init = recv_rpc(&mut reader).await;
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["protocolVersion"], MCP_PROTOCOL_VERSION);

    // 2. notifications/initialized (must not emit a response) + ping
    send_rpc(
        &mut writer,
        &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    )
    .await;
    send_rpc(
        &mut writer,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
    )
    .await;
    let ping = recv_rpc(&mut reader).await;
    assert_eq!(ping["id"], 2);
    assert_eq!(ping["result"], json!({}));

    // 3. tools/list has all 7 coarse-grained tools
    send_rpc(
        &mut writer,
        &json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }),
    )
    .await;
    let tools_resp = recv_rpc(&mut reader).await;
    let names: Vec<&str> = tools_resp["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert_eq!(
        names,
        vec![
            "alan_start",
            "alan_submit",
            "alan_wait",
            "alan_respond_yield",
            "alan_control",
            "alan_inspect",
            "alan_stop"
        ]
    );

    // 4. unknown method -> -32601
    send_rpc(
        &mut writer,
        &json!({ "jsonrpc": "2.0", "id": 4, "method": "nonexistent" }),
    )
    .await;
    let err_resp = recv_rpc(&mut reader).await;
    assert_eq!(err_resp["error"]["code"], -32601);

    // 5. alan_start rejects unsafe-host-account fail-closed
    let (payload, is_err) = call_tool(
        &mut writer,
        &mut reader,
        5,
        "alan_start",
        json!({ "posture": "unsafe-host-account" }),
    )
    .await;
    assert!(is_err);
    assert!(
        payload["error"]
            .as_str()
            .unwrap()
            .contains("unsafe-host-account")
    );

    // 6. alan_start rejects ungranted cwd fail-closed
    let tmp_proj = tempfile::tempdir().unwrap();
    let (cwd_payload, cwd_is_err) = call_tool(
        &mut writer,
        &mut reader,
        6,
        "alan_start",
        json!({ "cwd": tmp_proj.path().display().to_string() }),
    )
    .await;
    assert!(cwd_is_err);
    assert!(cwd_payload["error"].as_str().unwrap().contains("grant"));

    close_mcp_io(writer, server_task).await;
}

#[tokio::test]
async fn mcp_full_lifecycle_resources_and_control_ceiling() {
    let runtime = tempfile::tempdir().unwrap();
    let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).unwrap();
    let provider = MockLlmProvider::new().with_responses(vec![
        mock_tool("call-mcp", "mcp_echo", json!({ "msg": "hi" })),
        mock_text(r#"{"done":true}"#),
        mock_tool("call-next", "mcp_echo", json!({ "msg": "bye" })),
        mock_text(r#"{"done":false}"#),
    ]);
    let mut tools = ToolRegistry::new();
    tools.register(McpEchoTool);
    let host = AlanOsHost::boot(
        HostBootConfig::ephemeral(
            AgentProcessConfig {
                trust_posture: TrustPosture::Governed,
                ..Default::default()
            },
            LlmClient::new(provider),
            tools,
        ),
        paths.clone(),
    )
    .await
    .unwrap();
    let (host_stop_tx, host_stop_rx) = oneshot::channel();
    let host_task = tokio::spawn(async move {
        host.serve_until(async move {
            let _ = host_stop_rx.await;
        })
        .await
    });

    let registry = Arc::new(McpRegistry::new());
    let (mut writer, mut reader, _sig_tx, server_task) = spawn_mcp_io(&registry);

    send_rpc(
        &mut writer,
        &json!({
            "jsonrpc":"2.0", "id":9, "method":"initialize",
            "params":{"clientInfo":{"name":"codex-mcp-client","version":"1"}}
        }),
    )
    .await;
    assert!(recv_rpc(&mut reader).await.get("result").is_some());
    let (started, is_err) = call_tool(
        &mut writer,
        &mut reader,
        10,
        "alan_start",
        json!({ "attach_runtime_dir": runtime.path().display().to_string() }),
    )
    .await;
    assert!(!is_err, "{started}");
    let instance_id = started["instance_id"].as_str().unwrap().to_string();

    super::delegation_tests::grant(runtime.path()).await;
    // Queue two tool-using turns before reading either result.
    let mut expected = Vec::new();
    for (id, call, done, status) in [
        (11, "call-mcp", true, "turn_finished"),
        (12, "call-next", false, "settled"),
    ] {
        let (sub, err) = call_tool(&mut writer, &mut reader, id, "alan_submit", json!({
            "instance_id": instance_id, "prompt": "run mcp_echo",
            "response_schema": { "type": "object", "properties": { "done": { "type": "boolean" } }, "required": ["done"] }
        })).await;
        assert!(!err, "{sub}");
        expected.push((id, sub["submission_id"].clone(), call, done, status));
    }
    for (id, sid, call, done, status) in expected {
        let (waited, err) = call_tool(
            &mut writer,
            &mut reader,
            id + 10,
            "alan_wait",
            json!({
                "instance_id": instance_id, "until": "settled", "timeout_ms": 15000
            }),
        )
        .await;
        assert!(!err, "{waited}");
        assert_eq!(waited["status"], status);
        assert_eq!(waited["submission_id"], sid);
        assert_eq!(waited["answer"], json!({"done":done}).to_string());
        assert_eq!(waited["actions"].as_array().unwrap().len(), 1, "{waited}");
        assert_eq!(waited["actions"][0]["submission_id"], sid, "{waited}");
        assert_eq!(waited["actions"][0]["call_id"], call);
    }

    let resource = |id, file: &str| {
        json!({
            "jsonrpc": "2.0", "id": id, "method": "resources/read",
            "params": { "uri": format!("alan://{instance_id}/agent/root/machine/{file}") }
        })
    };
    send_rpc(&mut writer, &resource(23, "tape")).await;
    let tape = recv_rpc(&mut reader).await;
    let inputs: Vec<Value> = tape["result"]["contents"][0]["text"]
        .as_str()
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str::<Value>(s).unwrap())
        .filter(|r| r["role"] == "user")
        .collect();
    assert_eq!(inputs.len(), 2);
    for input in inputs {
        assert_eq!(input["input_source"], "external_agent");
        assert_eq!(input["input_client"], "codex");
        assert_eq!(input["content"], "run mcp_echo");
    }

    // alan_control(compact) succeeds; unsafe-host-account is rejected.
    let (ctl_ok, is_err) = call_tool(
        &mut writer,
        &mut reader,
        13,
        "alan_control",
        json!({ "instance_id": instance_id, "verb": "compact" }),
    )
    .await;
    assert!(!is_err, "{ctl_ok}");
    assert_eq!(ctl_ok["ok"], true);

    let (_ctl_bad, is_err) = call_tool(&mut writer, &mut reader, 14, "alan_control", json!({ "instance_id": instance_id, "verb": "set_trust_posture", "args": { "posture": "unsafe-host-account" } })).await;
    assert!(is_err);

    let (inspected, is_err) = call_tool(
        &mut writer,
        &mut reader,
        15,
        "alan_inspect",
        json!({ "instance_id": instance_id, "path": "/agent/root/machine/status" }),
    )
    .await;
    assert!(!is_err, "{inspected}");
    assert_eq!(inspected["kind"], "file");

    send_rpc(
        &mut writer,
        &json!({ "jsonrpc": "2.0", "id": 16, "method": "resources/list" }),
    )
    .await;
    let res_list = recv_rpc(&mut reader).await;
    let uris: Vec<&str> = res_list["result"]["resources"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["uri"].as_str())
        .collect();
    assert!(
        uris.contains(&format!("alan://{instance_id}/agent/root/machine/ui/activity").as_str())
    );
    assert!(uris.contains(&format!("alan://{instance_id}/agent/root/machine/tape").as_str()));

    send_rpc(&mut writer, &resource(17, "ui/activity")).await;
    let res_read = recv_rpc(&mut reader).await;
    assert_eq!(
        res_read["result"]["contents"][0]["mimeType"],
        "application/json"
    );

    let (stopped, is_err) = call_tool(
        &mut writer,
        &mut reader,
        18,
        "alan_stop",
        json!({ "instance_id": instance_id }),
    )
    .await;
    assert!(!is_err);
    assert_eq!(stopped["stopped"], true);

    close_mcp_io(writer, server_task).await;
    let _ = host_stop_tx.send(());
    host_task.await.unwrap().unwrap();
}

#[tokio::test]
async fn mcp_yield_respond_yield_and_posture_ceiling_enforced() {
    let provider = MockLlmProvider::new().with_responses(vec![
        mock_tool("call-y", "mcp_echo", json!({ "msg": "confirm" })),
        mock_text("yield-approved"),
    ]);
    let mut tools = ToolRegistry::new();
    tools.register(McpEchoTool);
    let hook = Arc::new(EscalateOnceHook {
        escalated: AtomicBool::new(false),
    });

    let app = EmbeddedAlan::boot(
        EmbeddedConfig::ephemeral(LlmSource::Client(LlmClient::new(provider)))
            .with_process_config(AgentProcessConfig {
                trust_posture: TrustPosture::Governed,
                ..Default::default()
            })
            .with_tools(tools)
            .with_tool_policy_hook(hook),
    )
    .await
    .unwrap();

    let registry = Arc::new(McpRegistry::new());
    registry
        .insert_test_instance(
            "inst-1",
            std::path::PathBuf::from("/tmp/test-inst"),
            app.shell(),
            Some(TrustPosture::Governed),
        )
        .await;

    let (mut writer, mut reader, _sig_tx, server_task) = spawn_mcp_io(&registry);

    // Exceeding boot ceiling Governed -> confined-smart fails closed.
    let (_, is_err) = call_tool(
        &mut writer, &mut reader, 20, "alan_control",
        json!({ "instance_id": "inst-1", "verb": "set_trust_posture", "args": { "posture": "confined-smart" } }),
    ).await;
    assert!(is_err);

    // Submit -> wait hits yield -> respond_yield -> wait settles.
    assert!(
        !call_tool(
            &mut writer,
            &mut reader,
            21,
            "alan_submit",
            json!({ "instance_id": "inst-1", "prompt": "run escalated tool" })
        )
        .await
        .1
    );

    let (yielded, is_err) = call_tool(
        &mut writer,
        &mut reader,
        22,
        "alan_wait",
        json!({ "instance_id": "inst-1", "until": "settled", "timeout_ms": 15000 }),
    )
    .await;
    assert!(!is_err);
    assert_eq!(yielded["status"], "yield");
    let req_id = yielded["pending_yields"][0]["request_id"]
        .as_str()
        .unwrap()
        .to_string();

    assert!(
        !call_tool(
            &mut writer,
            &mut reader,
            23,
            "alan_respond_yield",
            json!({ "instance_id": "inst-1", "request_id": req_id, "response": "approve" })
        )
        .await
        .1
    );

    let (settled, is_err) = call_tool(
        &mut writer,
        &mut reader,
        24,
        "alan_wait",
        json!({ "instance_id": "inst-1", "until": "settled", "timeout_ms": 15000 }),
    )
    .await;
    assert!(!is_err);
    assert_eq!(settled["status"], "settled");
    assert_eq!(settled["answer"], "yield-approved");

    close_mcp_io(writer, server_task).await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn mcp_turn_finished_followed_by_second_submit_ignores_stale_settled() {
    let provider = MockLlmProvider::new().with_responses(vec![
        mock_text("first-turn-answer"),
        mock_text("second-turn-answer"),
    ]);
    let app = EmbeddedAlan::boot(EmbeddedConfig::ephemeral(LlmSource::Client(
        LlmClient::new(provider),
    )))
    .await
    .unwrap();

    let registry = Arc::new(McpRegistry::new());
    registry
        .insert_test_instance(
            "inst-stale",
            std::path::PathBuf::from("/tmp/test-inst-stale"),
            app.shell(),
            Some(TrustPosture::Governed),
        )
        .await;

    let (mut writer, mut reader, _sig_tx, server_task) = spawn_mcp_io(&registry);

    let (_, is_err) = call_tool(
        &mut writer,
        &mut reader,
        1,
        "alan_submit",
        json!({ "instance_id": "inst-stale", "prompt": "turn one" }),
    )
    .await;
    assert!(!is_err);

    // Wait only until turn_finished so turn 1's AgentSettled arrives afterward into the shared buffer.
    let (first, is_err) = call_tool(
        &mut writer,
        &mut reader,
        2,
        "alan_wait",
        json!({ "instance_id": "inst-stale", "until": "turn_finished", "timeout_ms": 15000 }),
    )
    .await;
    assert!(!is_err, "{first}");
    assert_eq!(first["status"], "turn_finished");
    assert_eq!(first["answer"], "first-turn-answer");

    // Let turn 1's AgentSettled get buffered before submitting turn 2.
    tokio::time::sleep(Duration::from_millis(100)).await;

    let (_, is_err) = call_tool(
        &mut writer,
        &mut reader,
        3,
        "alan_submit",
        json!({ "instance_id": "inst-stale", "prompt": "turn two" }),
    )
    .await;
    assert!(!is_err);

    let (second, is_err) = call_tool(
        &mut writer,
        &mut reader,
        4,
        "alan_wait",
        json!({ "instance_id": "inst-stale", "until": "settled", "timeout_ms": 15000 }),
    )
    .await;
    assert!(!is_err, "{second}");
    assert_eq!(second["status"], "settled");
    assert_eq!(second["answer"], "second-turn-answer");

    close_mcp_io(writer, server_task).await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn mcp_eof_and_signal_cancel_pending_wait_promptly() {
    for use_signal in [false, true] {
        let app = EmbeddedAlan::boot(EmbeddedConfig::ephemeral(LlmSource::Client(
            LlmClient::new(MockLlmProvider::new()),
        )))
        .await
        .unwrap();

        let registry = Arc::new(McpRegistry::new());
        registry
            .insert_test_instance(
                "inst-cancel",
                std::path::PathBuf::from("/tmp/test-inst-cancel"),
                app.shell(),
                Some(TrustPosture::Governed),
            )
            .await;

        let (mut writer, server_in) = tokio::io::duplex(64 * 1024);
        let (server_out, _client_out) = tokio::io::duplex(64 * 1024);
        let (sig_tx, sig_rx) = oneshot::channel();
        let server_task = tokio::spawn(run_mcp_with_io(
            Arc::clone(&registry),
            server_in,
            server_out,
            sig_rx,
        ));

        // Issue a 60s wait while the agent is idle so it blocks in tool_wait.
        send_rpc(
            &mut writer,
            &json!({
                "jsonrpc": "2.0",
                "id": 99,
                "method": "tools/call",
                "params": {
                    "name": "alan_wait",
                    "arguments": { "instance_id": "inst-cancel", "until": "settled", "timeout_ms": 60000 }
                }
            }),
        )
        .await;
        tokio::time::sleep(Duration::from_millis(50)).await;

        if use_signal {
            let _ = sig_tx.send(());
        } else {
            drop(writer);
        }

        tokio::time::timeout(Duration::from_secs(2), server_task)
            .await
            .expect("MCP server should shut down promptly without waiting 60s")
            .unwrap()
            .unwrap();
        assert!(registry.instance_targets().is_empty());
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn mcp_attach_ignores_already_resolved_historical_yield() {
    let provider = MockLlmProvider::new().with_responses(vec![
        mock_tool("call-hist", "mcp_echo", json!({ "msg": "ask" })),
        mock_text("hist-approved"),
        mock_text("post-attach-answer"),
    ]);
    let mut tools = ToolRegistry::new();
    tools.register(McpEchoTool);
    let hook = Arc::new(EscalateOnceHook {
        escalated: AtomicBool::new(false),
    });
    let app = EmbeddedAlan::boot(
        EmbeddedConfig::ephemeral(LlmSource::Client(LlmClient::new(provider)))
            .with_process_config(AgentProcessConfig {
                trust_posture: TrustPosture::Governed,
                ..Default::default()
            })
            .with_tools(tools)
            .with_tool_policy_hook(hook),
    )
    .await
    .unwrap();

    // Run and resolve a yield BEFORE MCP opens a fresh EventCollector from offset 0.
    let mut pre_stream = alan_os_host::EmbedEventStream::open(app.shell(), "/agent/root".into())
        .await
        .unwrap();
    let pre_client = app.root_agent();
    pre_client
        .submit_text("trigger historical yield")
        .await
        .unwrap();
    loop {
        match tokio::time::timeout(TEST_TIMEOUT, pre_stream.next_event())
            .await
            .unwrap()
            .unwrap()
        {
            alan_os_host::EmbedEvent::PendingRequest { request_id, .. } => {
                pre_client
                    .respond_request(&request_id, "approve")
                    .await
                    .unwrap();
            }
            alan_os_host::EmbedEvent::AgentSettled { quiesced: true, .. } => break,
            _ => {}
        }
    }
    drop(pre_stream);

    let registry = Arc::new(McpRegistry::new());
    registry
        .insert_test_instance(
            "inst-hist",
            std::path::PathBuf::from("/tmp/test-inst-hist"),
            app.shell(),
            Some(TrustPosture::Governed),
        )
        .await;

    let (mut writer, mut reader, _sig_tx, server_task) = spawn_mcp_io(&registry);

    let (_, is_err) = call_tool(
        &mut writer,
        &mut reader,
        2,
        "alan_submit",
        json!({ "instance_id": "inst-hist", "prompt": "new turn after attach" }),
    )
    .await;
    assert!(!is_err);

    let (waited, is_err) = call_tool(
        &mut writer,
        &mut reader,
        3,
        "alan_wait",
        json!({ "instance_id": "inst-hist", "until": "settled", "timeout_ms": 15000 }),
    )
    .await;
    assert!(!is_err, "{waited}");
    assert_eq!(waited["status"], "settled", "{waited}");
    assert!(
        waited["answer"]
            .as_str()
            .unwrap()
            .contains("post-attach-answer"),
        "{waited}"
    );
    assert_eq!(waited["pending_yields"], json!([]));

    close_mcp_io(writer, server_task).await;
    app.shutdown().await.unwrap();
}

struct FailingLlmProvider;

#[async_trait::async_trait]
impl alan_llm::LlmProvider for FailingLlmProvider {
    async fn generate(
        &mut self,
        _request: alan_llm::GenerationRequest,
    ) -> anyhow::Result<GenerationResponse> {
        anyhow::bail!("simulated provider 503")
    }

    async fn chat(&mut self, _system: Option<&str>, _user: &str) -> anyhow::Result<String> {
        anyhow::bail!("simulated provider 503")
    }

    async fn generate_stream(
        &mut self,
        _request: alan_llm::GenerationRequest,
    ) -> anyhow::Result<tokio::sync::mpsc::Receiver<alan_llm::StreamChunk>> {
        anyhow::bail!("simulated provider 503")
    }

    fn provider_name(&self) -> &'static str {
        "failing-stub"
    }
}

#[tokio::test]
async fn mcp_wait_surfaces_failed_turn_status_and_error() {
    for until in ["turn_finished", "settled"] {
        let app = EmbeddedAlan::boot(EmbeddedConfig::ephemeral(LlmSource::Client(
            LlmClient::new(FailingLlmProvider),
        )))
        .await
        .unwrap();

        let registry = Arc::new(McpRegistry::new());
        registry
            .insert_test_instance(
                "inst-fail",
                std::path::PathBuf::from("/tmp/test-inst-fail"),
                app.shell(),
                Some(TrustPosture::Governed),
            )
            .await;

        let (client_in, server_in) = tokio::io::duplex(64 * 1024);
        let (server_out, client_out) = tokio::io::duplex(64 * 1024);
        let (_sig_tx, sig_rx) = oneshot::channel();
        let server_task = tokio::spawn(run_mcp_with_io(
            Arc::clone(&registry),
            server_in,
            server_out,
            sig_rx,
        ));

        let mut writer = client_in;
        let mut reader = BufReader::new(client_out);

        let (_, is_err) = call_tool(
            &mut writer,
            &mut reader,
            1,
            "alan_submit",
            json!({ "instance_id": "inst-fail", "prompt": "fail please" }),
        )
        .await;
        assert!(!is_err);

        let (waited, is_err) = call_tool(
            &mut writer,
            &mut reader,
            2,
            "alan_wait",
            json!({ "instance_id": "inst-fail", "until": until, "timeout_ms": 15000 }),
        )
        .await;
        assert!(
            is_err,
            "expected MCP isError=true for failed turn: {waited}"
        );
        assert_eq!(waited["turn_status"], "failed", "{waited}");
        assert!(
            waited["error"]
                .as_str()
                .is_some_and(|e| !e.trim().is_empty() && e.contains("failed")),
            "{waited}"
        );

        close_mcp_io(writer, server_task).await;
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn mcp_attach_returns_agent_root_pid_and_honors_default_target() {
    let provider = MockLlmProvider::new().with_responses(vec![mock_text("pid-target-reply")]);
    let cfg = AgentProcessConfig {
        trust_posture: TrustPosture::Governed,
        ..Default::default()
    };
    let runtime = tempfile::tempdir().unwrap();
    let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).unwrap();
    let host = AlanOsHost::boot(
        HostBootConfig::ephemeral(cfg, LlmClient::new(provider), ToolRegistry::new()),
        paths,
    )
    .await
    .unwrap();
    let expected_root_pid = host.root_pid().as_u64();
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let host_task = tokio::spawn(async move {
        host.serve_until(async {
            let _ = shutdown_rx.await;
        })
        .await
    });

    let target = format!("/agent/{expected_root_pid}");
    let registry = Arc::new(McpRegistry::new());
    let attached = registry
        .attach_instance(
            "default".into(),
            runtime.path().to_path_buf(),
            &target,
            None,
        )
        .await
        .unwrap();
    assert_eq!(attached["root_pid"], expected_root_pid);
    super::delegation_tests::grant(runtime.path()).await;

    let (mut writer, mut reader, _sig_tx, server_task) = spawn_mcp_io(&registry);

    send_rpc(
        &mut writer,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "resources/list" }),
    )
    .await;
    let res_list = recv_rpc(&mut reader).await;
    let uris: Vec<&str> = res_list["result"]["resources"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["uri"].as_str())
        .collect();
    assert!(uris.contains(&format!("alan://default{target}/machine/ui/activity").as_str()));

    let (sub, is_err) = call_tool(
        &mut writer,
        &mut reader,
        2,
        "alan_submit",
        json!({ "instance_id": "default", "prompt": "hi" }),
    )
    .await;
    assert!(!is_err && sub["target"] == target);

    let (waited, is_err) = call_tool(
        &mut writer,
        &mut reader,
        3,
        "alan_wait",
        json!({ "instance_id": "default", "until": "settled", "timeout_ms": 15000 }),
    )
    .await;
    assert!(!is_err && waited["answer"] == "pid-target-reply");

    close_mcp_io(writer, server_task).await;
    let _ = shutdown_tx.send(());
    host_task.await.unwrap().unwrap();
}

#[tokio::test]
async fn mcp_stop_wakes_outstanding_wait_promptly() {
    let app = EmbeddedAlan::boot(EmbeddedConfig::ephemeral(LlmSource::Client(
        LlmClient::new(MockLlmProvider::new()),
    )))
    .await
    .unwrap();
    let registry = Arc::new(McpRegistry::new());
    registry
        .insert_test_instance(
            "inst-stop",
            "/tmp/test-inst-stop".into(),
            app.shell(),
            Some(TrustPosture::Governed),
        )
        .await;
    let (mut writer, mut reader, _sig_tx, server_task) = spawn_mcp_io(&registry);
    let wait_req = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "alan_wait", "arguments": { "instance_id": "inst-stop", "until": "settled", "timeout_ms": 60000 } } });
    let stop_req = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "alan_stop", "arguments": { "instance_id": "inst-stop" } } });
    send_rpc(&mut writer, &wait_req).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    send_rpc(&mut writer, &stop_req).await;
    let mut responses = Vec::new();
    for _ in 0..2 {
        responses.push(
            tokio::time::timeout(Duration::from_secs(2), recv_rpc(&mut reader))
                .await
                .unwrap(),
        );
    }
    let wait_resp = responses.iter().find(|r| r["id"] == 1).unwrap();
    assert_eq!(parse_tool_payload(wait_resp).0["status"], "closed");
    close_mcp_io(writer, server_task).await;
    app.shutdown().await.unwrap();
}
