use super::handler::{
    enforce_posture_ceiling, parse_confined_posture, resolve_granted_cwd, validate_agent_target,
};
use super::protocol::{
    InstanceReadyFrame, encode_lf_jsonl_line, parse_rpc_request, split_lf_frame,
};
use super::run_rpc_with_io;

use std::path::PathBuf;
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
    LocalAttachment, SavedProjectGrantStore,
};
use alan_service_manager::HostMountAccess;
use alan_shell::Shell;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::oneshot;

const TEST_TIMEOUT: Duration = Duration::from_secs(20);

struct EchoTool;

impl Tool for EchoTool {
    fn name(&self) -> &str {
        "rpc_echo"
    }

    fn description(&self) -> &str {
        "Echo payload for RPC action inspection tests"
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
            HookDecision::Escalate("confirm rpc_echo".to_string())
        } else {
            HookDecision::Allow
        }
    }
}

struct TestHost {
    paths: HostEndpointPaths,
    shell: Shell,
    shutdown: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<anyhow::Result<()>>,
    _runtime: tempfile::TempDir,
}

impl TestHost {
    async fn boot(config: AgentProcessConfig, llm: LlmClient, tools: ToolRegistry) -> Self {
        let runtime = tempfile::tempdir().unwrap();
        let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).unwrap();
        let host = AlanOsHost::boot(HostBootConfig::ephemeral(config, llm, tools), paths.clone())
            .await
            .unwrap();
        let (shutdown, stopped) = oneshot::channel();
        let task = tokio::spawn(async move {
            host.serve_until(async move {
                let _ = stopped.await;
            })
            .await
        });
        let attachment = LocalAttachment::new(paths.clone()).connect().await.unwrap();
        Self {
            paths,
            shell: Shell::new(attachment.root),
            shutdown,
            task,
            _runtime: runtime,
        }
    }

    async fn shutdown(self) {
        let _ = self.shutdown.send(());
        tokio::time::timeout(TEST_TIMEOUT, self.task)
            .await
            .expect("host shutdown timed out")
            .unwrap()
            .unwrap();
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
            completion_tokens: 5,
            total_tokens: 15,
            ..Default::default()
        }),
        finish_reason: None,
        warnings: Vec::new(),
        provider_response_id: None,
        provider_response_status: None,
    }
}

fn mock_tool_response(call_id: &str, name: &str, args: Value) -> GenerationResponse {
    GenerationResponse {
        content: String::new(),
        thinking: None,
        thinking_signature: None,
        redacted_thinking: Vec::new(),
        tool_calls: vec![ToolCall {
            id: Some(call_id.to_string()),
            name: name.to_string(),
            arguments: args,
        }],
        usage: None,
        finish_reason: None,
        warnings: Vec::new(),
        provider_response_id: None,
        provider_response_status: None,
    }
}

async fn read_json_frame<R: tokio::io::AsyncRead + Unpin>(reader: &mut BufReader<R>) -> Value {
    let mut raw = Vec::new();
    let n = tokio::time::timeout(TEST_TIMEOUT, reader.read_until(b'\n', &mut raw))
        .await
        .expect("timed out reading RPC frame")
        .unwrap();
    assert!(n > 0, "unexpected EOF on RPC stdout");
    if raw.last() == Some(&b'\n') {
        raw.pop();
    }
    if raw.last() == Some(&b'\r') {
        raw.pop();
    }
    serde_json::from_slice(&raw).unwrap()
}

fn test_ready_frame(
    mode: &'static str,
    runtime_dir: String,
    socket: String,
    boot_id: Option<String>,
    pid: Option<u32>,
) -> InstanceReadyFrame {
    InstanceReadyFrame {
        frame_type: "instance_ready",
        mode,
        runtime_dir,
        socket,
        target: "/agent/root".to_string(),
        boot_id,
        pid,
        reified_mount: None,
    }
}

async fn write_rpc_line<W: tokio::io::AsyncWrite + Unpin>(writer: &mut W, value: &Value) {
    let bytes = encode_lf_jsonl_line(value).unwrap();
    writer.write_all(&bytes).await.unwrap();
    writer.flush().await.unwrap();
}

struct RpcHarness {
    writer: tokio::io::DuplexStream,
    reader: BufReader<tokio::io::DuplexStream>,
    buffered: std::collections::VecDeque<Value>,
    sig_tx: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<anyhow::Result<()>>,
}

impl RpcHarness {
    fn spawn(shell: Shell, boot_ceiling: Option<TrustPosture>, ready: InstanceReadyFrame) -> Self {
        let (writer, server_in) = tokio::io::duplex(64 * 1024);
        let (server_out, client_out) = tokio::io::duplex(64 * 1024);
        let (sig_tx, sig_rx) = oneshot::channel();
        let task = tokio::spawn(run_rpc_with_io(
            shell,
            "/agent/root".to_string(),
            boot_ceiling,
            ready,
            server_in,
            server_out,
            sig_rx,
        ));
        Self {
            writer,
            reader: BufReader::new(client_out),
            buffered: std::collections::VecDeque::new(),
            sig_tx,
            task,
        }
    }

    async fn read(&mut self) -> Value {
        if let Some(frame) = self.buffered.pop_front() {
            return frame;
        }
        read_json_frame(&mut self.reader).await
    }
    async fn send(&mut self, value: Value) {
        write_rpc_line(&mut self.writer, &value).await;
    }

    async fn req(&mut self, id: &str, cmd: &str, mut body: Value) -> Value {
        body["id"] = json!(id);
        body["command"] = json!(cmd);
        self.send(body).await;
        let mut skipped = Vec::new();
        loop {
            let frame = read_json_frame(&mut self.reader).await;
            if frame["type"] == "response" && frame["id"] == id {
                for ev in skipped {
                    self.buffered.push_back(ev);
                }
                return frame;
            }
            skipped.push(frame);
        }
    }

    async fn wait_settled(&mut self) -> Vec<Value> {
        let mut frames = Vec::new();
        loop {
            let frame = self.read().await;
            let done = frame["type"] == "agent_settled";
            frames.push(frame);
            if done {
                return frames;
            }
        }
    }

    async fn finish(self) {
        let Self {
            writer,
            sig_tx,
            task,
            ..
        } = self;
        drop(writer);
        drop(sig_tx);
        tokio::time::timeout(TEST_TIMEOUT, task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}

#[test]
fn lf_only_framing_preserves_unicode_separators_and_handles_crlf() {
    let line_sep = "alpha\u{2028}beta\u{2029}gamma";
    let payload = json!({ "id": "u-1", "command": "submit", "message": line_sep });
    let encoded = encode_lf_jsonl_line(&payload).unwrap();
    let encoded_str = std::str::from_utf8(&encoded).unwrap();
    assert!(!encoded_str.contains('\u{2028}'));
    assert!(!encoded_str.contains('\u{2029}'));
    assert!(encoded_str.contains("\\u2028"));
    assert!(encoded_str.contains("\\u2029"));

    // Raw U+2028/U+2029 inside an incoming byte buffer must NOT split a frame.
    let mut buf = format!(
        "{{\"id\":\"raw-1\",\"command\":\"submit\",\"message\":\"{line_sep}\"}}\r\nsecond\n"
    )
    .into_bytes();
    let first = split_lf_frame(&mut buf).unwrap();
    let parsed = parse_rpc_request(&first).unwrap();
    assert_eq!(parsed.id, Some(json!("raw-1")));
    assert_eq!(parsed.command, "submit");
    assert_eq!(parsed.payload["message"], line_sep);

    let second = split_lf_frame(&mut buf).unwrap();
    assert_eq!(second, b"second");
    assert!(split_lf_frame(&mut buf).is_none());
}

#[test]
fn fail_closed_trust_ceiling_and_ungranted_cwd_checks() {
    assert!(parse_confined_posture("unsafe-host-account").is_err());
    assert!(parse_confined_posture("unsafe_host_account").is_err());
    assert!(parse_confined_posture("host_account_trusted").is_err());

    let (smart, _) = parse_confined_posture("confined-smart").unwrap();
    let (trusted, _) = parse_confined_posture("confined-trusted").unwrap();
    let (governed, _) = parse_confined_posture("governed").unwrap();

    assert!(enforce_posture_ceiling(governed, Some(TrustPosture::Governed)).is_ok());
    assert!(enforce_posture_ceiling(smart, Some(TrustPosture::Governed)).is_err());
    assert!(enforce_posture_ceiling(trusted, Some(TrustPosture::ConfinedSmart)).is_err());
    assert!(enforce_posture_ceiling(governed, Some(TrustPosture::ConfinedSmart)).is_ok());
    assert!(enforce_posture_ceiling(governed, Some(TrustPosture::HostAccountTrusted)).is_err());

    // Ungranted cwd must fail closed.
    let tmp = tempfile::tempdir().unwrap();
    let store = SavedProjectGrantStore::from_path(tmp.path().join("grants.json"));
    let project = tmp.path().join("repo");
    std::fs::create_dir_all(&project).unwrap();
    assert!(resolve_granted_cwd(Some(&store), &[], Some(&project), None).is_err());

    store
        .save_grant(
            "repo",
            &project,
            HostMountAccess::ReadWrite,
            None,
            Vec::new(),
        )
        .unwrap();
    let (cwd, mounts) =
        resolve_granted_cwd(Some(&store), &["repo".into()], Some(&project), None).unwrap();
    let resolved = cwd.unwrap();
    assert_eq!(mounts[0].canonical_path, resolved.host_path);
    assert_eq!(resolved.namespace_path, PathBuf::from("/mnt/grants/repo"));

    assert!(validate_agent_target("/agent/root").is_ok());
    assert!(validate_agent_target("/etc/passwd").is_err());
}

#[tokio::test]
async fn rpc_handles_parse_error_submit_schema_state_tape_action_and_ceiling() {
    let provider = MockLlmProvider::new().with_responses(vec![
        mock_tool_response("call-1", "rpc_echo", json!({ "msg": "hi" })),
        mock_text_response(r#"{"ok":true}"#),
        mock_text_response("follow-up-ok"),
    ]);
    let mut tools = ToolRegistry::new();
    tools.register(EchoTool);

    let host = TestHost::boot(
        AgentProcessConfig {
            trust_posture: TrustPosture::ConfinedSmart,
            ..Default::default()
        },
        LlmClient::new(provider),
        tools,
    )
    .await;

    let ready = test_ready_frame(
        "owner",
        host.paths.root.display().to_string(),
        host.paths.socket.display().to_string(),
        None,
        None,
    );
    let mut h = RpcHarness::spawn(host.shell.clone(), Some(TrustPosture::ConfinedSmart), ready);

    let first = h.read().await;
    assert!(first["type"] == "instance_ready" && first["target"] == "/agent/root");

    h.writer.write_all(b"{not-json\n").await.unwrap();
    h.writer.flush().await.unwrap();
    let parse_err = h.read().await;
    assert!(
        parse_err["type"] == "response"
            && parse_err["command"] == "parse"
            && parse_err["success"] == false
            && parse_err["error_code"] == "PARSE_ERROR"
            && parse_err["remediation"].is_string()
    );

    let resp = h
        .req(
            "p-escalate",
            "set_trust_posture",
            json!({ "posture": "confined-trusted" }),
        )
        .await;
    assert!(resp["id"] == "p-escalate" && resp["success"] == false);

    h.send(json!({ "id": "p-down", "command": "set_trust_posture", "posture": "governed" }))
        .await;
    let (mut saw_down, mut saw_ctl) = (false, false);
    while !(saw_down && saw_ctl) {
        let frame = h.read().await;
        if frame["type"] == "response" && frame["id"] == "p-down" {
            assert_eq!(frame["success"], true);
            saw_down = true;
        } else if frame["type"] == "control_result" {
            assert_eq!(frame["ok"], true);
            saw_ctl = true;
        }
    }

    h.send(json!({
        "id": "sub-req-1", "command": "submit", "message": "run tool\u{2028}please", "mode": "follow_up",
        "response_schema": { "type": "object", "properties": { "ok": { "type": "boolean" } }, "required": ["ok"] }
    })).await;
    let frames = h.wait_settled().await;
    assert!(frames.iter().any(|f| f["type"] == "response"
        && f["id"] == "sub-req-1"
        && f["success"] == true
        && f["data"]["submission_id"].is_string()));
    assert!(
        frames.iter().any(|f| f["type"] == "tool_start")
            && frames.iter().any(|f| f["type"] == "tool_end")
    );

    h.send(
        json!({ "id": "sub-steer", "command": "submit", "message": "steer note", "mode": "steer" }),
    )
    .await;
    let _ = h.wait_settled().await;

    let state_resp = h.req("st-1", "get_state", json!({})).await;
    assert!(
        state_resp["id"] == "st-1"
            && state_resp["success"] == true
            && state_resp["data"]["activity"].is_object()
            && state_resp["data"]["models"].get("catalog").is_none()
            && state_resp["data"]["models"]["catalog_count"].is_u64()
    );
    let state_full = h
        .req("st-full", "get_state", json!({ "include_catalog": true }))
        .await;
    assert!(state_full["success"] == true && state_full["data"]["models"].get("catalog").is_some());

    let tape0 = h
        .req("tp-0", "get_tape", json!({ "since_offset": 0 }))
        .await;
    let next_off = tape0["data"]["next_offset"].as_u64().unwrap();
    assert!(tape0["success"] == true && next_off > 0);
    assert!(
        tape0["data"].get("content").is_none(),
        "get_tape must omit raw content by default: {tape0}"
    );
    let tape_raw = h
        .req(
            "tp-raw",
            "get_tape",
            json!({ "since_offset": 0, "include_raw": true }),
        )
        .await;
    assert!(
        tape_raw["data"]["content"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "get_tape include_raw=true must return raw content: {tape_raw}"
    );
    let tape1 = h
        .req("tp-1", "get_tape", json!({ "since_offset": next_off }))
        .await;
    assert_eq!(tape1["data"]["entries"].as_array().unwrap().len(), 0);

    let ps = h.req("ps-1", "list_processes", json!({})).await;
    assert!(
        ps["data"]["agent"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "root")
    );

    let ls = h
        .req("ls-1", "ns_ls", json!({ "path": "/agent/root/actions" }))
        .await;
    let action_id = ls["data"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .find(|e| !matches!(*e, "clone" | "events" | "help"))
        .unwrap()
        .to_string();

    let act = h
        .req("act-1", "get_action", json!({ "action_id": action_id }))
        .await;
    assert_eq!(act["data"]["name"], "rpc_echo");

    let rd = h
        .req(
            "rd-1",
            "ns_read",
            json!({ "path": "/agent/root/machine/status" }),
        )
        .await;
    assert_eq!(rd["success"], true);

    h.writer.write_all(b"trailing-bad-json").await.unwrap();
    h.writer.shutdown().await.unwrap();
    let eof_err = h.read().await;
    assert_eq!(eof_err["error_code"], "PARSE_ERROR");
    assert!(eof_err["remediation"].is_string());
    h.task.await.unwrap().unwrap();
    host.shutdown().await;
}

#[tokio::test]
async fn rpc_yield_respond_yield_and_attach_eof_preserves_host() {
    let provider = MockLlmProvider::new().with_responses(vec![
        mock_tool_response("call-y", "rpc_echo", json!({ "msg": "ask" })),
        mock_text_response("after-yield"),
    ]);
    let mut tools = ToolRegistry::new();
    tools.register(EchoTool);
    let host = TestHost::boot(
        AgentProcessConfig {
            trust_posture: TrustPosture::Governed,
            ..Default::default()
        },
        LlmClient::new(provider),
        tools,
    )
    .await;
    let attached = LocalAttachment::new(host.paths.clone())
        .connect()
        .await
        .unwrap();
    let ready = test_ready_frame(
        "attach",
        host.paths.root.display().to_string(),
        host.paths.socket.display().to_string(),
        Some(attached.boot_id.to_string()),
        Some(attached.status.pid),
    );
    let mut h = RpcHarness::spawn(Shell::new(attached.root), None, ready);
    assert_eq!(h.read().await["mode"], "attach");

    let missing_resp = h
        .req(
            "y-missing",
            "respond_yield",
            json!({ "request_id": "req-missing", "response": "approve" }),
        )
        .await;
    assert!(missing_resp["id"] == "y-missing" && missing_resp["success"] == false);

    h.send(json!({ "id": "att-sub", "command": "prompt", "message": "hello attach" }))
        .await;
    let _ = h.wait_settled().await;
    h.finish().await;

    let entries = host.shell.ls("/agent/root").await.unwrap();
    assert!(entries.iter().any(|e| e == "machine"));
    host.shutdown().await;
}

#[tokio::test]
async fn rpc_real_yield_and_respond_yield_flow() {
    let provider = MockLlmProvider::new().with_responses(vec![
        mock_tool_response("call-real-y", "rpc_echo", json!({ "msg": "ask" })),
        mock_text_response("yield-resolved-ok"),
    ]);
    let mut tools = ToolRegistry::new();
    tools.register(EchoTool);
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

    let ready = test_ready_frame(
        "owner",
        "/tmp/rpc-yield".into(),
        "/tmp/rpc-yield/Alan OS/namespace.ap.sock".into(),
        Some(app.boot_id().to_string()),
        None,
    );
    let mut h = RpcHarness::spawn(app.shell(), Some(TrustPosture::Governed), ready);
    assert_eq!(h.read().await["type"], "instance_ready");

    h.send(json!({ "id": "y-sub", "command": "submit", "message": "trigger yield" }))
        .await;
    let req_id = loop {
        let frame = h.read().await;
        if frame["type"] == "yield_requested" {
            break frame["request_id"].as_str().unwrap().to_string();
        }
    };

    h.send(json!({ "id": "y-ans", "command": "respond_yield", "request_id": req_id, "response": "approve" })).await;
    let frames = h.wait_settled().await;
    assert!(
        frames
            .iter()
            .any(|f| f["type"] == "response" && f["id"] == "y-ans" && f["success"] == true)
    );
    assert!(
        frames
            .iter()
            .any(|f| f["type"] == "yield_resolved" && f["status"] == "answered")
    );

    h.finish().await;
    app.shutdown().await.unwrap();
}

struct LiteralMemRecallFs {
    fids: std::sync::Mutex<std::collections::HashMap<alan_ap::Fid, Option<String>>>,
}

impl LiteralMemRecallFs {
    fn new() -> Self {
        Self {
            fids: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }
}

#[async_trait::async_trait]
impl alan_ap::FileServer for LiteralMemRecallFs {
    async fn walk(
        &self,
        fid: alan_ap::Fid,
        newfid: alan_ap::Fid,
        names: &[String],
    ) -> Result<alan_ap::Qid, alan_ap::ErrorCode> {
        let mut fids = self.fids.lock().unwrap();
        let state = if fid == alan_ap::Fid::ROOT && names == ["recall"] {
            None
        } else if fid == alan_ap::Fid::ROOT && names.len() == 2 && names[0] == "recall" {
            Some(names[1].clone())
        } else if matches!(fids.get(&fid), Some(None)) && names.len() == 1 {
            Some(names[0].clone())
        } else {
            return Err(alan_ap::ErrorCode::NotFound);
        };
        let kind = if state.is_some() {
            alan_ap::FileKind::File
        } else {
            alan_ap::FileKind::Dir
        };
        fids.insert(newfid, state);
        Ok(alan_ap::Qid {
            kind,
            path: newfid.as_u64(),
            version: 1,
        })
    }

    async fn open(
        &self,
        _fid: alan_ap::Fid,
        _mode: alan_ap::OpenMode,
    ) -> Result<alan_ap::Qid, alan_ap::ErrorCode> {
        Ok(alan_ap::Qid {
            kind: alan_ap::FileKind::File,
            path: 1,
            version: 1,
        })
    }

    async fn read(
        &self,
        fid: alan_ap::Fid,
        offset: alan_ap::Offset,
        count: u32,
    ) -> Result<Vec<u8>, alan_ap::ErrorCode> {
        let fids = self.fids.lock().unwrap();
        let Some(Some(query)) = fids.get(&fid) else {
            return Err(alan_ap::ErrorCode::NotFound);
        };
        let bytes = serde_json::to_vec(&json!({ "query": query, "hits": [query] })).unwrap();
        let start = usize::try_from(offset)
            .unwrap_or(bytes.len())
            .min(bytes.len());
        let end = start.saturating_add(count as usize).min(bytes.len());
        Ok(bytes[start..end].to_vec())
    }

    async fn write(
        &self,
        _fid: alan_ap::Fid,
        _offset: alan_ap::Offset,
        _data: &[u8],
    ) -> Result<u32, alan_ap::ErrorCode> {
        Err(alan_ap::ErrorCode::NoAccess)
    }

    async fn stat(&self, fid: alan_ap::Fid) -> Result<alan_ap::Stat, alan_ap::ErrorCode> {
        let fids = self.fids.lock().unwrap();
        let Some(Some(query)) = fids.get(&fid) else {
            return Err(alan_ap::ErrorCode::NotFound);
        };
        let len = serde_json::to_vec(&json!({ "query": query, "hits": [query] }))
            .unwrap()
            .len() as u64;
        Ok(alan_ap::Stat {
            name: query.clone(),
            qid: alan_ap::Qid {
                kind: alan_ap::FileKind::File,
                path: fid.as_u64(),
                version: 1,
            },
            length: len,
            executable: false,
            writable: false,
        })
    }

    async fn create(
        &self,
        _fid: alan_ap::Fid,
        _newfid: alan_ap::Fid,
        _name: &str,
        _kind: alan_ap::FileKind,
    ) -> Result<alan_ap::Qid, alan_ap::ErrorCode> {
        Err(alan_ap::ErrorCode::NoAccess)
    }

    async fn remove(&self, _fid: alan_ap::Fid) -> Result<(), alan_ap::ErrorCode> {
        Err(alan_ap::ErrorCode::NoAccess)
    }

    async fn clunk(&self, fid: alan_ap::Fid) -> Result<(), alan_ap::ErrorCode> {
        self.fids.lock().unwrap().remove(&fid);
        Ok(())
    }
}

#[tokio::test]
async fn rpc_memory_recall_preserves_literal_non_ascii_and_spaces() {
    let app = EmbeddedAlan::boot(EmbeddedConfig::ephemeral(LlmSource::Client(
        LlmClient::new(MockLlmProvider::new()),
    )))
    .await
    .unwrap();

    let mut ns = alan_kernel::Namespace::new();
    ns.mount("/", app.root_transport(), alan_kernel::Access::ReadWrite);
    ns.mount(
        "/mnt/mem",
        alan_ap::InProcessTransport::new(Arc::new(LiteralMemRecallFs::new())),
        alan_kernel::Access::ReadOnly,
    );
    let shell = Shell::new(alan_ap::InProcessTransport::new(Arc::new(
        alan_kernel::MountFs::new(ns),
    )));

    let ready = test_ready_frame(
        "owner",
        "/tmp/rpc-mem".into(),
        "/tmp/rpc-mem/Alan OS/namespace.ap.sock".into(),
        Some(app.boot_id().to_string()),
        None,
    );
    let mut h = RpcHarness::spawn(shell, Some(TrustPosture::Governed), ready);
    assert_eq!(h.read().await["type"], "instance_ready");

    let ok = h
        .req("mem-1", "memory_recall", json!({ "query": "项目 架构" }))
        .await;
    assert_eq!(ok["success"], true, "{ok}");
    assert_eq!(ok["data"]["query"], "项目 架构");
    assert_eq!(ok["data"]["path"], "/mnt/mem/recall/项目 架构");
    assert_eq!(ok["data"]["result"]["hits"], json!(["项目 架构"]));

    let invalid = ["a/b", " ", " . ", "..", "x\n", &"字".repeat(342)];
    for (index, query) in invalid.iter().enumerate() {
        let id = format!("bad-{index}");
        let bad = h.req(&id, "memory_recall", json!({ "query": query })).await;
        assert_eq!(bad["success"], false, "{bad}");
    }

    h.finish().await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn rpc_stalled_stdout_unblocks_promptly_on_signal() {
    let app = EmbeddedAlan::boot(EmbeddedConfig::ephemeral(LlmSource::Client(
        LlmClient::new(MockLlmProvider::new()),
    )))
    .await
    .unwrap();
    let shell = Shell::new(app.root_transport());
    let (mut client_in, server_in) = tokio::io::duplex(64 * 1024);
    // Tiny stdout buffer held open without reading so writer_task blocks and write_tx fills.
    let (server_out, _stalled_reader) = tokio::io::duplex(256);
    let (sig_tx, sig_rx) = oneshot::channel();
    let ready = test_ready_frame(
        "owner",
        "/tmp/rpc-stall".into(),
        "/tmp/rpc-stall/Alan OS/namespace.ap.sock".into(),
        Some(app.boot_id().to_string()),
        None,
    );
    let task = tokio::spawn(run_rpc_with_io(
        shell,
        "/agent/root".to_string(),
        Some(TrustPosture::Governed),
        ready,
        server_in,
        server_out,
        sig_rx,
    ));

    // Enqueue enough invalid/large commands to fill both the 256-byte pipe and 256-slot channel.
    let big_unknown = json!({
        "id": "fill",
        "command": "get_tape",
        "since_offset": 0,
        "padding": "x".repeat(512)
    });
    for _ in 0..300 {
        write_rpc_line(&mut client_in, &big_unknown).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;

    let _ = sig_tx.send(());
    tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .expect("rpc shutdown must not deadlock on stalled stdout")
        .unwrap()
        .unwrap();
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn rpc_rejects_non_default_execution_targets_while_allowing_reads() {
    let mock = MockLlmProvider::new();
    let app = EmbeddedAlan::boot(EmbeddedConfig::ephemeral(LlmSource::Client(
        LlmClient::new(mock.clone()),
    )))
    .await
    .unwrap();
    let shell = Shell::new(app.root_transport());
    let ready = test_ready_frame(
        "owner",
        "/tmp/rpc-target".into(),
        "/tmp/rpc-target/Alan OS/namespace.ap.sock".into(),
        Some(app.boot_id().to_string()),
        None,
    );
    let mut h = RpcHarness::spawn(shell, Some(TrustPosture::Governed), ready);
    assert_eq!(h.read().await["type"], "instance_ready");

    let bad_submit = h
        .req(
            "sub-bad-target",
            "submit",
            json!({ "message": "hi", "target": "/agent/99" }),
        )
        .await;
    assert_eq!(bad_submit["success"], false);
    assert_eq!(bad_submit["error_code"], "TARGET_MISMATCH");
    assert!(bad_submit["remediation"].as_str().is_some());
    assert!(
        bad_submit["error"]
            .as_str()
            .is_some_and(|e| e.contains("does not match RPC session target")),
        "{bad_submit}"
    );

    let bad_cas = h
        .req(
            "cas-bad",
            "rollback_if_current",
            json!({ "checkpoint": "sha256:bad" }),
        )
        .await;
    assert_eq!(bad_cas["success"], false);
    assert_eq!(bad_cas["error_code"], "INVALID_ARGUMENT");

    let valid_cas = h
        .req(
            "cas-ok",
            "rollback_if_current",
            json!({ "checkpoint": format!("sha256:{}", "0".repeat(64)), "turns": 1 }),
        )
        .await;
    assert_eq!(valid_cas["success"], true, "{valid_cas}");
    assert_eq!(valid_cas["data"]["turns"], 1);
    let cas_frames = h.wait_settled().await;
    assert!(
        cas_frames.iter().any(|ev| {
            ev["type"] == "error"
                && ev["error_code"] == "RUNTIME_RECOVERABLE_ERROR"
                && ev["recoverable"] == true
        }),
        "expected RUNTIME_RECOVERABLE_ERROR on stale CAS rollback: {cas_frames:?}"
    );

    let bad_cmd = h.req("cmd-bad", "no_such_command", json!({})).await;
    assert_eq!(bad_cmd["success"], false);
    assert_eq!(bad_cmd["error_code"], "UNKNOWN_COMMAND");

    let bad_ctl = h
        .req(
            "ctl-bad-target",
            "compact",
            json!({ "target": "/agent/99" }),
        )
        .await;
    assert_eq!(bad_ctl["success"], false);

    let ok_read = h
        .req(
            "read-default-target",
            "get_state",
            json!({ "target": "/agent/root" }),
        )
        .await;
    assert_eq!(ok_read["success"], true, "{ok_read}");

    let ok_effort = h
        .req(
            "sub-with-effort",
            "submit",
            json!({ "message": "hi", "reasoning_effort": "low" }),
        )
        .await;
    assert_eq!(ok_effort["success"], true, "{ok_effort}");
    let _settled = h.wait_settled().await;
    assert_eq!(
        mock.recorded_requests()
            .last()
            .expect("recorded request")
            .reasoning
            .effort,
        Some(alan_agent_protocol::ReasoningEffort::Low)
    );

    h.finish().await;
    app.shutdown().await.unwrap();
}

#[test]
fn channel_stdin_reader_does_not_block_tokio_runtime_shutdown() {
    struct BlockingRead(std::sync::mpsc::Receiver<()>);
    impl std::io::Read for BlockingRead {
        fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            let _ = self.0.recv();
            Ok(0)
        }
    }

    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let mut reader = super::spawn_channel_reader(BlockingRead(release_rx));
            let mut buf = [0u8; 16];
            let _ = tokio::time::timeout(
                Duration::from_millis(20),
                tokio::io::AsyncReadExt::read(&mut reader, &mut buf),
            )
            .await;
        });
        drop(rt);
        let _ = done_tx.send(());
    });
    done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("Tokio runtime shutdown must not block on idle stdin thread");
    let _ = release_tx.send(());
}
