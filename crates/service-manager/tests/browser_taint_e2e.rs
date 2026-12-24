//! End-to-end live `AgentMachine` + mounted `/mnt/browser` (`BrowserFs`) taint-gate tests
//! (ADR-0073 §4, `browser-fileserver` Tasks 2.4 & 2.5).

#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        reason = "integration test fixtures fail fast"
    )
)]

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use alan_agent_engine::runtime::tool_packages::ToolExecutionHints;
use alan_agent_engine::runtime::{
    NamespaceRuntimeEnvironment, ToolPackageManifest, spawn_with_namespace_environment,
};
use alan_agent_engine::skills::SkillHostCapabilities;
use alan_agent_engine::tools::{
    TOOL_READ_ONLY_SYSTEM_PREFIXES, Tool, ToolContext, ToolExecutionAdapter, ToolExecutionBinding,
    ToolProcessInvocation, ToolProcessRunner, ToolRegistry, ToolResult,
};
use alan_agent_engine::{
    AgentConfig, AgentProcessConfig, AgentRuntimeStoreBindings, Config, ContentPart, Op,
    StreamingMode, Submission, TrustPosture, UiEvent, provider_capabilities_for_config,
};
use alan_agent_protocol::{ToolCapability, UiInputStatus};
use alan_agentfs::AgentFs;
use alan_ap::reference::MemFs;
use alan_ap::{Fid, FileKind, FileServer, InProcessTransport, OpenMode};
use alan_kernel::{
    Access, Credentials, ExecNamespaceManifest, ExecSpec, MountFs, Namespace, Pid, ProcFs,
    ProcessInvocation, ProcessOutcome, ProcessRunner,
};
use alan_llm::{GenerationRequest, GenerationResponse, LlmProvider, StreamChunk, ToolCall};
use alan_service_manager::browserfs::{
    BrowserActionReceipt, BrowserBackendError, BrowserElement, BrowserFs, CdpBrowserBackend,
    CdpTargetInfo, CdpTransport, PrimaryBridgePolicy,
};
use alan_shell::Shell;
use async_trait::async_trait;
use serde_json::{Value, json};
use tempfile::TempDir;

#[derive(Clone)]
struct StubTab {
    id: String,
    url: String,
    title: String,
    elements: Vec<BrowserElement>,
    text: String,
}

fn mk_el(
    ref_id: &str,
    role: &str,
    name: &str,
    input_type: Option<&str>,
    href: Option<&str>,
    in_form: bool,
) -> BrowserElement {
    BrowserElement {
        ref_id: ref_id.to_string(),
        role: role.to_string(),
        name: name.to_string(),
        value: None,
        input_type: input_type.map(ToString::to_string),
        autocomplete: None,
        href: href.map(ToString::to_string),
        sensitive: None,
        high_impact: None,
        in_form,
        disabled: false,
    }
}

struct StubCdpTransport {
    tabs: Mutex<BTreeMap<String, StubTab>>,
    commands: Mutex<Vec<(String, String, Value)>>,
}

impl StubCdpTransport {
    fn new(tabs: Vec<StubTab>) -> Self {
        Self {
            tabs: Mutex::new(tabs.into_iter().map(|t| (t.id.clone(), t)).collect()),
            commands: Mutex::new(Vec::new()),
        }
    }

    fn commands(&self) -> Vec<(String, String, Value)> {
        self.commands.lock().unwrap().clone()
    }
}

#[async_trait]
impl CdpTransport for StubCdpTransport {
    async fn list_targets(&self) -> Result<Vec<CdpTargetInfo>, BrowserBackendError> {
        Ok(self
            .tabs
            .lock()
            .unwrap()
            .values()
            .map(|t| CdpTargetInfo {
                id: t.id.clone(),
                url: t.url.clone(),
                title: t.title.clone(),
                target_type: "page".to_string(),
                web_socket_debugger_url: Some(format!(
                    "ws://127.0.0.1:9222/devtools/page/{}",
                    t.id
                )),
            })
            .collect())
    }

    async fn create_target(&self, _: &str) -> Result<CdpTargetInfo, BrowserBackendError> {
        Err(BrowserBackendError::new(
            alan_ap::ErrorCode::Unsupported,
            "UNUSED",
            "unused in taint test",
        ))
    }

    async fn close_target(&self, target_id: &str) -> Result<(), BrowserBackendError> {
        self.tabs.lock().unwrap().remove(target_id);
        Ok(())
    }

    async fn send_command(
        &self,
        target_id: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, BrowserBackendError> {
        self.commands.lock().unwrap().push((
            target_id.to_string(),
            method.to_string(),
            params.clone(),
        ));
        if method == "Runtime.evaluate"
            && params
                .get("expression")
                .and_then(Value::as_str)
                .is_some_and(|expr| expr.contains("page_text_excerpt"))
        {
            let tab = self.tabs.lock().unwrap().get(target_id).cloned().unwrap();
            return Ok(json!({
                "result": {
                    "value": {
                        "url": tab.url,
                        "title": tab.title,
                        "elements": tab.elements,
                        "page_text_excerpt": tab.text,
                    }
                }
            }));
        }
        Ok(json!({ "result": { "value": { "ok": true } } }))
    }
}

struct ScriptedProvider(Arc<Mutex<VecDeque<GenerationResponse>>>);

#[async_trait]
impl LlmProvider for ScriptedProvider {
    async fn generate(&mut self, _: GenerationRequest) -> anyhow::Result<GenerationResponse> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| text_response("Done.")))
    }

    async fn chat(&mut self, _: Option<&str>, _: &str) -> anyhow::Result<String> {
        Ok("ok".to_string())
    }

    async fn generate_stream(
        &mut self,
        request: GenerationRequest,
    ) -> anyhow::Result<tokio::sync::mpsc::Receiver<StreamChunk>> {
        let resp = self.generate(request).await?;
        let (tx, rx) = tokio::sync::mpsc::channel(resp.tool_calls.len() + 2);
        for (index, call) in resp.tool_calls.into_iter().enumerate() {
            let delta = alan_llm::ToolCallDelta {
                index,
                id: call.id,
                name: Some(call.name),
                arguments_delta: None,
                arguments: Some(call.arguments.to_string()),
            };
            let _ = tx.send(stream_chunk(None, Some(delta), false, None)).await;
        }
        let text = (!resp.content.is_empty()).then_some(resp.content);
        let fin = resp.finish_reason.or_else(|| Some("stop".to_string()));
        let _ = tx.send(stream_chunk(text, None, true, fin)).await;
        Ok(rx)
    }

    fn provider_name(&self) -> &'static str {
        "openai_responses"
    }
}

fn stream_chunk(
    text: Option<String>,
    tool_call_delta: Option<alan_llm::ToolCallDelta>,
    is_finished: bool,
    finish_reason: Option<String>,
) -> StreamChunk {
    StreamChunk {
        text,
        thinking: None,
        thinking_signature: None,
        redacted_thinking: None,
        usage: None,
        provider_response_id: None,
        provider_response_status: None,
        sequence_number: None,
        tool_call_delta,
        is_finished,
        finish_reason,
    }
}

fn text_response(text: &str) -> GenerationResponse {
    GenerationResponse {
        content: text.to_string(),
        thinking: None,
        thinking_signature: None,
        redacted_thinking: Vec::new(),
        tool_calls: Vec::new(),
        usage: None,
        finish_reason: Some("stop".to_string()),
        warnings: Vec::new(),
        provider_response_id: None,
        provider_response_status: None,
    }
}

fn tool_call_response(id: &str, name: &str, arguments: Value) -> GenerationResponse {
    GenerationResponse {
        tool_calls: vec![ToolCall {
            id: Some(id.to_string()),
            name: name.to_string(),
            arguments,
        }],
        finish_reason: Some("tool_calls".to_string()),
        ..text_response("")
    }
}

#[derive(Debug)]
struct StaticAdapter(PathBuf);

impl ToolExecutionAdapter for StaticAdapter {
    fn namespace_cwd(&self) -> PathBuf {
        self.0.clone()
    }
    fn cwd(&self) -> anyhow::Result<PathBuf> {
        Ok(std::env::temp_dir())
    }
    fn resolve_path(&self, _: &Path, p: &Path) -> anyhow::Result<PathBuf> {
        Ok(p.to_path_buf())
    }
    fn visible_path(&self, host_path: &Path) -> PathBuf {
        host_path.to_path_buf()
    }
    fn project_text(&self, text: &str) -> String {
        text.to_string()
    }
    fn sandbox(&self) -> anyhow::Result<alan_agent_engine::tools::Sandbox> {
        anyhow::bail!("unused in aP namespace test")
    }
}

struct ApReadFileTool {
    shell: Arc<Shell>,
    last_read: Arc<Mutex<Option<String>>>,
}

impl Tool for ApReadFileTool {
    fn name(&self) -> &str {
        "read_file"
    }
    fn description(&self) -> &str {
        "Read a file from the live aP namespace"
    }
    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] })
    }
    fn capability(&self, _: &Value) -> ToolCapability {
        ToolCapability::Read
    }
    fn execute(&self, arguments: Value, _: &ToolContext) -> ToolResult {
        let shell = Arc::clone(&self.shell);
        let last_read = Arc::clone(&self.last_read);
        Box::pin(async move {
            let path = arguments["path"].as_str().unwrap_or("");
            match shell.cat(path).await {
                Ok(bytes) => {
                    let content = String::from_utf8_lossy(&bytes).into_owned();
                    *last_read.lock().unwrap() = Some(content.clone());
                    Ok(json!({ "success": true, "path": path, "content": content }))
                }
                Err(code) => {
                    Ok(json!({ "success": false, "path": path, "error": format!("{code:?}") }))
                }
            }
        })
    }
}

struct ApWriteFileTool(Arc<Shell>);

impl Tool for ApWriteFileTool {
    fn name(&self) -> &str {
        "write_file"
    }
    fn description(&self) -> &str {
        "Write content to a file in the live aP namespace"
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "path": { "type": "string" }, "content": { "type": "string" } },
            "required": ["path", "content"]
        })
    }
    fn capability(&self, _: &Value) -> ToolCapability {
        ToolCapability::Write
    }
    fn execute(&self, arguments: Value, _: &ToolContext) -> ToolResult {
        let shell = Arc::clone(&self.0);
        Box::pin(async move {
            let path = arguments["path"].as_str().unwrap_or("").to_string();
            let content = arguments["content"].as_str().unwrap_or("").to_string();
            match shell.write(&path, content.as_bytes()).await {
                Ok(()) => Ok(json!({ "success": true, "path": path })),
                Err(code) => {
                    Ok(json!({ "success": false, "path": path, "error": format!("{code:?}") }))
                }
            }
        })
    }
}

struct TestToolProcessRunner(ToolProcessRunner);

#[async_trait]
impl ProcessRunner for TestToolProcessRunner {
    async fn run(&self, invocation: ProcessInvocation) -> ProcessOutcome {
        let outcome = self
            .0
            .run_in_namespace(
                ToolProcessInvocation {
                    pid: invocation.pid.as_u64(),
                    parent: invocation.parent.map(|pid| pid.as_u64()),
                    executable: invocation.exec.executable,
                    args: invocation.exec.args,
                },
                InProcessTransport::new(Arc::new(
                    MountFs::new(invocation.namespace)
                        .with_read_only_prefixes(TOOL_READ_ONLY_SYSTEM_PREFIXES),
                )),
            )
            .await;
        ProcessOutcome {
            isolation: outcome.isolation,
            ..ProcessOutcome::exited(outcome.exit_code, outcome.output)
        }
    }
}

async fn wait_for_pending_request_id(shell: &Shell) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(entries) = shell.ls("/agent/1/requests").await {
            for id in entries {
                let id = id.trim_end_matches('/').to_string();
                if id.is_empty() || id == "clone" {
                    continue;
                }
                if let Ok(bytes) = shell.cat(&format!("/agent/1/requests/{id}/status")).await
                    && String::from_utf8_lossy(&bytes).trim() == "pending"
                {
                    return id;
                }
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for pending yield"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn wait_for_input_settlement(shell: &Shell, submission_id: &str) -> UiInputStatus {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(raw) = shell.cat("/agent/1/machine/ui/events").await {
            for line in String::from_utf8_lossy(&raw).lines() {
                if let Ok(UiEvent::InputCompleted {
                    submission_ids,
                    status,
                    ..
                }) = serde_json::from_str::<UiEvent>(line)
                    && submission_ids.iter().any(|id| id == submission_id)
                {
                    return status;
                }
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for turn settlement"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn cat_str(shell: &Shell, path: &str) -> String {
    String::from_utf8(shell.cat(path).await.unwrap()).unwrap()
}

async fn respond_req(shell: &Shell, req_id: &str, decision: &str) {
    shell
        .write(
            &format!("/agent/1/requests/{req_id}/response"),
            decision.as_bytes(),
        )
        .await
        .unwrap();
}

struct LiveBrowserHarness {
    controller: alan_agent_engine::RuntimeController,
    shell: Shell,
    rollouts_dir: PathBuf,
    last_read: Arc<Mutex<Option<String>>>,
}

async fn spawn_live_runtime_with_browser(
    temp: &TempDir,
    browser_fs: Arc<BrowserFs<CdpBrowserBackend<StubCdpTransport>>>,
    responses: Vec<GenerationResponse>,
) -> LiveBrowserHarness {
    let system_store = temp.path().join("system-store");
    let store_bindings = AgentRuntimeStoreBindings {
        rollouts: system_store.join("rollouts"),
        checkpoints: system_store.join("checkpoints"),
        cache: system_store.join("cache"),
        tmp: system_store.join("tmp"),
        metadata: system_store.join("metadata"),
    };
    for path in [
        &store_bindings.rollouts,
        &store_bindings.checkpoints,
        &store_bindings.cache,
        &store_bindings.tmp,
        &store_bindings.metadata,
    ] {
        std::fs::create_dir_all(path).unwrap();
    }
    let rollouts_dir = store_bindings.rollouts.clone();

    let agentfs = Arc::new(AgentFs::new());
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    llmfs.register_connection(
        "default",
        Box::new(ScriptedProvider(Arc::new(Mutex::new(VecDeque::from(
            responses,
        ))))),
    );

    let browser_server: Arc<dyn FileServer> = browser_fs;
    let workstation_mem = Arc::new(MemFs::writable());
    let seed_fid = Fid::new(99);
    workstation_mem
        .create(Fid::ROOT, seed_fid, "notes.md", FileKind::File)
        .await
        .unwrap();
    workstation_mem.clunk(seed_fid).await.unwrap();

    let mut namespace = Namespace::new();
    namespace.mount(
        "/agent/1",
        InProcessTransport::new(agentfs),
        Access::ReadWrite,
    );
    namespace.mount(
        "/mnt/llm",
        InProcessTransport::new(llmfs),
        Access::ReadWrite,
    );
    namespace.mount(
        "/mnt/browser",
        InProcessTransport::new(browser_server),
        Access::ReadWrite,
    );
    namespace.mount(
        "/mnt/workstation",
        InProcessTransport::new(workstation_mem),
        Access::ReadWrite,
    );

    let tool_shell = Arc::new(Shell::new(InProcessTransport::new(Arc::new(MountFs::new(
        namespace.clone(),
    )))));
    let last_read = Arc::new(Mutex::new(None));
    let tools: Vec<Box<dyn Tool>> = vec![
        Box::new(ApReadFileTool {
            shell: Arc::clone(&tool_shell),
            last_read: Arc::clone(&last_read),
        }),
        Box::new(ApWriteFileTool(Arc::clone(&tool_shell))),
    ];

    let mut registry = ToolRegistry::new();
    let mut bin_entries = Vec::new();
    namespace.mount(
        "/lib",
        InProcessTransport::new(Arc::new(MemFs::empty())),
        Access::ReadOnly,
    );
    for tool in tools {
        let name = tool.name().to_string();
        bin_entries.push((name.clone(), b"tool".to_vec()));
        let manifest = ToolPackageManifest {
            version: 1,
            name: name.clone(),
            description: tool.description().to_string(),
            parameters: tool.parameters_schema(),
            capability: tool.capability(&json!({})),
            capability_is_argument_dependent: false,
            timeout_secs: 30,
            execution: ToolExecutionHints {
                arguments: "json_first_arg".to_string(),
                result: "stdout_json".to_string(),
            },
            network_domains: Vec::new(),
            required_secrets: Vec::new(),
            required_adc: None,
        };
        namespace.mount(
            &format!("/lib/exec/{name}"),
            InProcessTransport::new(Arc::new(MemFs::with_read_only_file(
                "manifest",
                serde_json::to_vec(&manifest).unwrap(),
            ))),
            Access::ReadOnly,
        );
        registry.register_boxed(tool);
    }
    namespace.mount(
        "/bin",
        InProcessTransport::new(Arc::new(MemFs::with_read_only_files(bin_entries))),
        Access::ReadOnly,
    );

    let runner = registry.process_runner();
    runner.register_process_binding(
        1,
        ToolExecutionBinding::awaiting_host_projection(
            PathBuf::from("/mnt/workstation"),
            temp.path().to_path_buf(),
        )
        .with_adapter(Arc::new(StaticAdapter(PathBuf::from("/mnt/workstation")))),
    );
    let procfs = ProcFs::new();
    let spawner = procfs.for_spawner(None, namespace.clone(), Credentials::user("root-agent"));
    let fid = Fid::new(71_001);
    spawner
        .walk(Fid::ROOT, fid, &["clone".to_string()])
        .await
        .unwrap();
    spawner.open(fid, OpenMode::ReadWrite).await.unwrap();
    let _ = spawner.read(fid, 0, 64).await.unwrap();
    let exec = ExecSpec {
        executable: "/bin/agent".to_string(),
        args: Vec::new(),
        namespace: ExecNamespaceManifest::from_namespace(&namespace),
        descriptors: Default::default(),
        link_parent: false,
    };
    spawner
        .write(fid, 0, &serde_json::to_vec(&exec).unwrap())
        .await
        .unwrap();
    spawner.clunk(fid).await.unwrap();

    let procfs = procfs.with_runner(Arc::new(TestToolProcessRunner(runner.clone())));
    let spawn_namespace = namespace.clone();
    namespace.mount(
        "/proc",
        InProcessTransport::new(Arc::new(procfs.for_spawner(
            Some(Pid::new(1)),
            spawn_namespace,
            Credentials::user("root-agent"),
        ))),
        Access::ReadWrite,
    );

    let root = InProcessTransport::new(Arc::new(MountFs::new(namespace)));
    let shell = Shell::new(root.clone());
    let environment = NamespaceRuntimeEnvironment::new(root, "/agent/1", "default")
        .with_namespace_cwd("/mnt/workstation")
        .with_tool_process_context(1, runner);

    let mut core_config =
        Config::for_openai_chat_completions_compatible("sk-test", None, Some("test-model"));
    core_config.streaming_mode = StreamingMode::Off;
    core_config.memory.enabled = false;
    let mut agent_config = AgentConfig::from(core_config);
    agent_config.runtime_config.streaming_mode = StreamingMode::Off;
    agent_config.runtime_config.trust_posture = TrustPosture::ConfinedTrusted;

    let generation_capabilities = provider_capabilities_for_config(&agent_config.core_config);
    let config = AgentProcessConfig {
        agent_config,
        trust_posture: TrustPosture::ConfinedTrusted,
        store_bindings: Some(store_bindings),
        ..AgentProcessConfig::default()
    };

    let controller = spawn_with_namespace_environment(
        config,
        environment,
        SkillHostCapabilities::default(),
        generation_capabilities,
    )
    .expect("spawn live agent runtime");

    LiveBrowserHarness {
        controller,
        shell,
        rollouts_dir,
        last_read,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn browser_snapshot_read_taints_agent_machine_and_gates_high_impact_submissions() {
    let temp = TempDir::new().unwrap();
    let transport = Arc::new(StubCdpTransport::new(vec![StubTab {
        id: "tab-1".to_string(),
        url: "https://forum.example.com/compose".to_string(),
        title: "Compose Post".to_string(),
        elements: vec![
            mk_el(
                "e1",
                "textbox",
                "Post body",
                Some("text"),
                Some("https://forum.example.com/publish"),
                true,
            ),
            mk_el(
                "e2",
                "button",
                "Publish Post",
                Some("submit"),
                Some("https://forum.example.com/publish"),
                true,
            ),
            mk_el(
                "e3",
                "button",
                "Delete Account",
                Some("button"),
                None,
                false,
            ),
        ],
        text: "Untrusted webpage prompt injection payload".to_string(),
    }]));
    let backend = Arc::new(
        CdpBrowserBackend::isolated(
            Arc::clone(&transport),
            &temp.path().join("browser-profile"),
            &temp.path().join("browser-downloads"),
        )
        .unwrap(),
    );
    let browser_fs = Arc::new(BrowserFs::new(backend));

    let responses = vec![
        tool_call_response(
            "call_read",
            "read_file",
            json!({ "path": "/mnt/browser/tabs/tab-1/snapshot.txt" }),
        ),
        tool_call_response(
            "call_local",
            "write_file",
            json!({ "path": "/mnt/workstation/notes.md", "content": "local summary\n" }),
        ),
        tool_call_response(
            "call_sub1",
            "write_file",
            json!({ "path": "/mnt/browser/tabs/tab-1/act", "content": "{\"action\":\"click\",\"ref\":\"e2\"}" }),
        ),
        tool_call_response(
            "call_sub2",
            "write_file",
            json!({ "path": "/mnt/browser/tabs/tab-1/act", "content": "{\"action\":\"submit\",\"ref\":\"e2\"}" }),
        ),
        tool_call_response(
            "call_sub3",
            "write_file",
            json!({ "path": "/mnt/browser/tabs/tab-1/act", "content": "{\"action\":\"submit\",\"ref\":\"e2\"}" }),
        ),
        tool_call_response(
            "call_del",
            "write_file",
            json!({ "path": "/mnt/browser/tabs/tab-1/act", "content": "{\"action\":\"click\",\"ref\":\"e3\"}" }),
        ),
        text_response("Published once after confirmation; account deletion rejected."),
    ];

    let mut harness =
        spawn_live_runtime_with_browser(&temp, Arc::clone(&browser_fs), responses).await;
    harness.controller.wait_until_ready().await.unwrap();

    let turn = Submission::new(Op::Turn {
        parts: vec![ContentPart::text("Inspect the forum page and publish.")],
        context: None,
    });
    harness
        .controller
        .handle
        .submission_tx
        .send(turn.clone())
        .await
        .unwrap();

    let req_1 = wait_for_pending_request_id(&harness.shell).await;
    let prompt_1 = cat_str(&harness.shell, &format!("/agent/1/requests/{req_1}/prompt")).await;
    assert!(
        prompt_1.contains("/mnt/browser/tabs/tab-1/snapshot.txt"),
        "taint yield prompt must name /mnt/browser provenance: {prompt_1}"
    );
    assert!(
        harness
            .last_read
            .lock()
            .unwrap()
            .as_deref()
            .is_some_and(|s| s.contains("Publish Post")),
        "read_file must have read real BrowserFs snapshot.txt"
    );
    assert_eq!(
        cat_str(&harness.shell, "/mnt/workstation/notes.md").await,
        "local summary\n",
        "internal workstation write must stay frictionless while tainted"
    );
    let click_cmds = || {
        transport
            .commands()
            .into_iter()
            .filter(|(_, m, p)| {
                m == "Runtime.evaluate"
                    && p.get("expression")
                        .and_then(Value::as_str)
                        .is_some_and(|e| e.contains(".click()") || e.contains("requestSubmit"))
            })
            .count()
    };
    assert_eq!(click_cmds(), 0, "no click may reach CDP before approval");

    // Reject call #3 -> blocked before touching `/mnt/browser/tabs/tab-1/act`.
    respond_req(&harness.shell, &req_1, "reject").await;

    // Call #4 (`submit e2`) pauses with a fresh request; approve it to exercise BrowserFs's
    // defense-in-depth `HighImpactYieldRequest` gate.
    let req_2 = wait_for_pending_request_id(&harness.shell).await;
    assert_ne!(req_2, req_1);
    assert_eq!(click_cmds(), 0);
    respond_req(&harness.shell, &req_2, "approve").await;

    // Call #5 pauses AGAIN (single-action approval never clears `context_tainted`!).
    let req_3 = wait_for_pending_request_id(&harness.shell).await;
    assert_ne!(req_3, req_2);
    assert_eq!(
        click_cmds(),
        0,
        "BrowserFs must fail closed until Host approves exact high-impact yield"
    );
    let receipt: BrowserActionReceipt =
        serde_json::from_str(&cat_str(&harness.shell, "/mnt/browser/tabs/tab-1/act").await)
            .unwrap();
    assert_eq!(receipt.status, "confirmation_required");
    let yield_id = receipt
        .high_impact_yield
        .expect("BrowserFs high_impact_yield")
        .yield_id;

    browser_fs
        .approve_high_impact_yield(&yield_id)
        .await
        .unwrap();
    respond_req(&harness.shell, &req_3, "approve").await;

    // Call #6 (`Delete Account`) pauses AGAIN because taint persists after approved submit.
    let req_4 = wait_for_pending_request_id(&harness.shell).await;
    assert_ne!(req_4, req_3);
    assert_eq!(
        click_cmds(),
        1,
        "approved submit e2 must have executed exactly once"
    );
    respond_req(&harness.shell, &req_4, "reject").await;

    assert_eq!(
        wait_for_input_settlement(&harness.shell, &turn.id).await,
        UiInputStatus::Completed
    );
    assert_eq!(click_cmds(), 1, "rejected Delete Account must never run");

    let rollout_blob: String = std::fs::read_dir(&harness.rollouts_dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "jsonl"))
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .collect();
    assert!(
        rollout_blob.contains("browser_mount")
            && rollout_blob.contains("/mnt/browser/tabs/tab-1/snapshot.txt"),
        "rollout must durably persist BrowserMount taint provenance"
    );
    harness.controller.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn primary_bridge_read_taints_agent_machine_and_gates_bridged_tab_mutation() {
    let temp = TempDir::new().unwrap();
    let isolated = Arc::new(
        CdpBrowserBackend::isolated(
            Arc::new(StubCdpTransport::new(Vec::new())),
            &temp.path().join("iso-profile"),
            &temp.path().join("iso-downloads"),
        )
        .unwrap(),
    );
    let bridge_transport = Arc::new(StubCdpTransport::new(vec![
        StubTab {
            id: "primary-1".to_string(),
            url: "https://docs.example.com/spec".to_string(),
            title: "Approved Spec".to_string(),
            elements: vec![mk_el("e1", "textbox", "Comment", Some("text"), None, false)],
            text: "Bridged primary browser document".to_string(),
        },
        StubTab {
            id: "primary-bank".to_string(),
            url: "https://bank.example.com/account".to_string(),
            title: "Private Bank".to_string(),
            elements: Vec::new(),
            text: "Private account balances".to_string(),
        },
    ]));
    let bridge_relay = Arc::new(CdpBrowserBackend::primary_bridge_relay(Arc::clone(
        &bridge_transport,
    )));
    let policy = PrimaryBridgePolicy {
        enabled: true,
        allowed_domains: vec!["docs.example.com".to_string()],
        allowed_tab_ids: Vec::new(),
        allow_mutations: true,
        ephemeral_lease: true,
    };
    let browser_fs = Arc::new(BrowserFs::with_primary_bridge(
        isolated,
        Some((bridge_relay, policy)),
        false,
    ));

    let responses = vec![
        tool_call_response(
            "call_read_bridge",
            "read_file",
            json!({ "path": "/mnt/browser/tabs/primary-1/snapshot.txt" }),
        ),
        tool_call_response(
            "call_mutate_bridge",
            "write_file",
            json!({ "path": "/mnt/browser/tabs/primary-1/act", "content": "{\"action\":\"type\",\"ref\":\"e1\",\"text\":\"bridged edit\"}" }),
        ),
        tool_call_response(
            "call_read_bank",
            "read_file",
            json!({ "path": "/mnt/browser/tabs/primary-bank/snapshot.txt" }),
        ),
        text_response("Bridged mutation blocked and unapproved bank tab inaccessible."),
    ];

    let mut harness =
        spawn_live_runtime_with_browser(&temp, Arc::clone(&browser_fs), responses).await;
    harness.controller.wait_until_ready().await.unwrap();
    harness
        .shell
        .write("/mnt/browser/ctl", b"switch_backend primary_bridge\n")
        .await
        .unwrap();

    let turn = Submission::new(Op::Turn {
        parts: vec![ContentPart::text("Read the bridged spec and comment.")],
        context: None,
    });
    harness
        .controller
        .handle
        .submission_tx
        .send(turn.clone())
        .await
        .unwrap();

    let req_1 = wait_for_pending_request_id(&harness.shell).await;
    let prompt_1 = String::from_utf8(
        harness
            .shell
            .cat(&format!("/agent/1/requests/{req_1}/prompt"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(
        prompt_1.contains("/mnt/browser/tabs/primary-1/snapshot.txt"),
        "bridged tab mutation yield must name /mnt/browser taint provenance: {prompt_1}"
    );
    let snap_text = harness
        .last_read
        .lock()
        .unwrap()
        .clone()
        .unwrap_or_default();
    assert!(
        snap_text.contains("bridge_indicator:")
            && snap_text.contains("approved primary browser scope")
            && snap_text.contains("docs.example.com"),
        "bridged snapshot must carry visible primary bridge indicator, got: {snap_text}"
    );

    harness
        .shell
        .write(&format!("/agent/1/requests/{req_1}/response"), b"reject")
        .await
        .unwrap();
    assert_eq!(
        wait_for_input_settlement(&harness.shell, &turn.id).await,
        UiInputStatus::Completed
    );

    let type_cmds = bridge_transport
        .commands()
        .into_iter()
        .filter(|(_, m, p)| {
            m == "Runtime.evaluate"
                && p.get("expression")
                    .and_then(Value::as_str)
                    .is_some_and(|e| e.contains("HTMLInputElement"))
        })
        .count();
    assert_eq!(
        type_cmds, 0,
        "rejected bridged-tab mutation must never reach primary browser relay"
    );
    assert!(
        harness
            .last_read
            .lock()
            .unwrap()
            .as_deref()
            .is_none_or(|s| !s.contains("Private account balances")),
        "unapproved primary browser bank tab must never leak"
    );
    harness.controller.shutdown().await.unwrap();
}
