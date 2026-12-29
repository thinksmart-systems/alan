//! End-to-end live-runtime behavior tests for V0 `context_tainted` egress gating.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use alan_agent_protocol::{
    ContentPart, Op, Submission, ToolCapability, UiEvent, UiInputStatus, UiNoticeSnapshot,
};
use alan_agentfs::AgentFs;
use alan_ap::{Fid, FileServer, InProcessTransport, OpenMode};
use alan_kernel::{
    Access, Credentials, ExecNamespaceManifest, ExecSpec, MountFs, Namespace, Pid, ProcFs,
};
use alan_llm::{GenerationRequest, GenerationResponse, LlmProvider, StreamChunk, ToolCall};
use alan_shell::Shell;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::agent_machine::{AgentMachine, TaintProvenance, TaintSourceKind};
use crate::policy::TrustPosture;
use crate::runtime::async_workstreams::{
    AsyncWorkstreamRegistration, AsyncWorkstreamRegistry, AsyncWorkstreamStatus, LaunchedAsyncChild,
};
use crate::runtime::child_runs::ChildRunRegistry;
use crate::runtime::delegated_child_run::{ChildRuntimeResult, ChildRuntimeStatus};
use crate::runtime::project_workstreams::WorkstreamPersistence;
use crate::runtime::subagent_tool::{PreparedSubagent, SubagentSpawnRequest};
use crate::runtime::transition::{
    NamespaceAgentFiles, NamespaceProcessFiles, NamespaceRuntimeEnvironment,
};
use crate::runtime::{AgentProcessConfig, spawn_with_namespace_environment};
use crate::skills::SkillHostCapabilities;
use crate::tools::{
    Tool, ToolContext, ToolExecutionBinding, ToolProcessRunner, ToolRegistry, ToolResult,
};

use super::{StaticAdapter, write_child_rollout};

pub(super) struct ScriptedProvider {
    responses: Arc<Mutex<VecDeque<GenerationResponse>>>,
}

impl ScriptedProvider {
    pub(super) fn new(responses: Vec<GenerationResponse>) -> Self {
        Self {
            responses: Arc::new(Mutex::new(VecDeque::from(responses))),
        }
    }
}

#[async_trait::async_trait]
impl LlmProvider for ScriptedProvider {
    async fn generate(
        &mut self,
        _request: GenerationRequest,
    ) -> anyhow::Result<GenerationResponse> {
        let next = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| text_response("Done."));
        Ok(next)
    }

    async fn chat(&mut self, _system: Option<&str>, _user: &str) -> anyhow::Result<String> {
        Ok("ok".to_string())
    }

    async fn generate_stream(
        &mut self,
        request: GenerationRequest,
    ) -> anyhow::Result<tokio::sync::mpsc::Receiver<StreamChunk>> {
        let resp = self.generate(request).await?;
        let (tx, rx) = tokio::sync::mpsc::channel(resp.tool_calls.len() + 2);
        for (index, call) in resp.tool_calls.into_iter().enumerate() {
            let _ = tx
                .send(StreamChunk {
                    text: None,
                    thinking: None,
                    thinking_signature: None,
                    redacted_thinking: None,
                    usage: None,
                    provider_response_id: None,
                    provider_response_status: None,
                    sequence_number: None,
                    tool_call_delta: Some(alan_llm::ToolCallDelta {
                        index,
                        id: call.id,
                        name: Some(call.name),
                        arguments_delta: None,
                        arguments: Some(call.arguments.to_string()),
                    }),
                    is_finished: false,
                    finish_reason: None,
                })
                .await;
        }
        let _ = tx
            .send(StreamChunk {
                text: (!resp.content.is_empty()).then_some(resp.content),
                thinking: None,
                thinking_signature: None,
                redacted_thinking: None,
                usage: None,
                provider_response_id: None,
                provider_response_status: None,
                sequence_number: None,
                tool_call_delta: None,
                is_finished: true,
                finish_reason: resp.finish_reason.or_else(|| Some("stop".to_string())),
            })
            .await;
        Ok(rx)
    }

    fn provider_name(&self) -> &'static str {
        "openai_responses"
    }
}

pub(super) fn text_response(text: &str) -> GenerationResponse {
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

pub(super) fn tool_call_response(id: &str, name: &str, arguments: Value) -> GenerationResponse {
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
        warnings: Vec::new(),
        provider_response_id: None,
        provider_response_status: None,
    }
}

pub(super) struct MockCountingTool {
    pub(super) name: &'static str,
    pub(super) capability: ToolCapability,
    pub(super) calls: Arc<AtomicUsize>,
    pub(super) payload: Value,
}

impl Tool for MockCountingTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        "Mock tool for context taint behavior tests"
    }

    fn parameters_schema(&self) -> Value {
        json!({ "type": "object" })
    }

    fn capability(&self, _arguments: &Value) -> ToolCapability {
        self.capability
    }

    fn execute(&self, _arguments: Value, _ctx: &ToolContext) -> ToolResult {
        let calls = Arc::clone(&self.calls);
        let payload = self.payload.clone();
        Box::pin(async move {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(payload)
        })
    }
}

pub(super) async fn wait_for_pending_request_id(shell: &Shell) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(entries) = shell.ls("/agent/1/requests").await {
            for id in entries {
                let id = id.trim_end_matches('/').to_string();
                if id.is_empty() || id == "clone" {
                    continue;
                }
                let Ok(status_bytes) = shell.cat(&format!("/agent/1/requests/{id}/status")).await
                else {
                    continue;
                };
                if String::from_utf8_lossy(&status_bytes).trim() == "pending" {
                    return id;
                }
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for pending request under /agent/1/requests"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

pub(super) async fn wait_for_input_settlement(
    shell: &Shell,
    submission_id: &str,
) -> (UiInputStatus, Option<String>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(raw) = shell.cat("/agent/1/machine/ui/events").await {
            for line in String::from_utf8_lossy(&raw).lines() {
                if let Ok(UiEvent::InputCompleted {
                    submission_ids,
                    status,
                    error,
                }) = serde_json::from_str::<UiEvent>(line)
                    && submission_ids.iter().any(|id| id == submission_id)
                {
                    return (status, error);
                }
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for settlement of submission {submission_id}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn wait_for_notice_containing(shell: &Shell, needle: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(raw) = shell.cat("/agent/1/machine/ui/notice").await
            && let Ok(notice) = serde_json::from_slice::<UiNoticeSnapshot>(&raw)
            && notice.message.contains(needle)
        {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for notice containing '{needle}'"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

pub(super) async fn spawn_parent_process(procfs: &ProcFs, namespace: &Namespace) {
    let spawner = procfs.for_spawner(None, namespace.clone(), Credentials::user("root-agent"));
    let fid = Fid::new(70_001);
    spawner
        .walk(Fid::ROOT, fid, &["clone".to_string()])
        .await
        .unwrap();
    spawner.open(fid, OpenMode::ReadWrite).await.unwrap();
    let pid_text = String::from_utf8(spawner.read(fid, 0, 64).await.unwrap()).unwrap();
    assert!(!pid_text.is_empty());
    let exec = ExecSpec {
        executable: "/bin/agent".to_string(),
        args: Vec::new(),
        namespace: ExecNamespaceManifest::from_namespace(namespace),
        descriptors: Default::default(),
        link_parent: false,
    };
    spawner
        .write(fid, 0, &serde_json::to_vec(&exec).unwrap())
        .await
        .unwrap();
    spawner.clunk(fid).await.unwrap();
}

pub(super) fn store_bindings_in(temp: &TempDir) -> crate::AgentRuntimeStoreBindings {
    let system_store = temp.path().join("system-store");
    let bindings = crate::AgentRuntimeStoreBindings {
        rollouts: system_store.join("rollouts"),
        checkpoints: system_store.join("checkpoints"),
        cache: system_store.join("cache"),
        tmp: system_store.join("tmp"),
        metadata: system_store.join("metadata"),
    };
    for path in [
        &bindings.rollouts,
        &bindings.checkpoints,
        &bindings.cache,
        &bindings.tmp,
        &bindings.metadata,
    ] {
        std::fs::create_dir_all(path).unwrap();
    }
    bindings
}

pub(super) async fn build_live_runtime_with_config(
    temp: &TempDir,
    config: AgentProcessConfig,
    responses: Vec<GenerationResponse>,
    tools: Vec<Box<dyn Tool>>,
) -> (
    crate::runtime::RuntimeController,
    Shell,
    NamespaceRuntimeEnvironment,
    PathBuf,
) {
    let rollouts_dir = config
        .store_bindings
        .as_ref()
        .expect("store bindings")
        .rollouts
        .clone();

    let agentfs = Arc::new(AgentFs::new());
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    llmfs.register_connection("default", Box::new(ScriptedProvider::new(responses)));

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
        "/mnt/host-mount",
        InProcessTransport::new(crate::runtime::test_host_mount::TestHostMountFs::new()),
        Access::ReadWrite,
    );

    let mut registry = ToolRegistry::new();
    let mut bin_entries = Vec::new();
    namespace.mount(
        "/lib",
        InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::empty())),
        Access::ReadOnly,
    );
    for tool in tools {
        let name = tool.name().to_string();
        let capability = tool.capability(&json!({}));
        bin_entries.push((name.clone(), b"tool".to_vec()));
        let manifest = crate::runtime::ToolPackageManifest {
            version: 1,
            name: name.clone(),
            description: tool.description().to_string(),
            parameters: tool.parameters_schema(),
            capability,
            capability_is_argument_dependent: false,
            timeout_secs: 30,
            execution: crate::runtime::tool_packages::ToolExecutionHints {
                arguments: "json_first_arg".to_string(),
                result: "stdout_json".to_string(),
            },
            network_domains: Vec::new(),
            required_secrets: Vec::new(),
            required_adc: None,
        };
        namespace.mount(
            &format!("/lib/exec/{name}"),
            InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::with_read_only_file(
                "manifest",
                serde_json::to_vec(&manifest).unwrap(),
            ))),
            Access::ReadOnly,
        );
        registry.register_boxed(tool);
    }
    namespace.mount(
        "/bin",
        InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::with_read_only_files(
            bin_entries,
        ))),
        Access::ReadOnly,
    );

    let runner = ToolProcessRunner::from_registry(&registry);
    runner.register_process_binding(
        1,
        ToolExecutionBinding::awaiting_host_projection(
            PathBuf::from("/mnt/workstation"),
            temp.path().to_path_buf(),
        )
        .with_adapter(Arc::new(StaticAdapter(PathBuf::from("/mnt/workstation")))),
    );
    let procfs = ProcFs::new();
    spawn_parent_process(&procfs, &namespace).await;
    let procfs = procfs.with_runner(Arc::new(runner.clone()));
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
    let env_clone = environment.clone();
    let generation_capabilities =
        crate::provider_capabilities_for_config(&config.agent_config.core_config);
    let controller = spawn_with_namespace_environment(
        config,
        environment,
        SkillHostCapabilities::default(),
        generation_capabilities,
    )
    .expect("spawn runtime");
    (controller, shell, env_clone, rollouts_dir)
}

async fn build_live_runtime_with_tools(
    temp: &TempDir,
    responses: Vec<GenerationResponse>,
    tools: Vec<Box<dyn Tool>>,
    posture: TrustPosture,
) -> (
    crate::runtime::RuntimeController,
    Shell,
    NamespaceRuntimeEnvironment,
    PathBuf,
) {
    let store_bindings = store_bindings_in(temp);
    let mut core_config =
        crate::Config::for_openai_chat_completions_compatible("sk-test", None, Some("test-model"));
    core_config.streaming_mode = crate::config::StreamingMode::Off;
    core_config.memory.enabled = false;
    let mut agent_config = crate::AgentConfig::from(core_config);
    agent_config.runtime_config.streaming_mode = crate::config::StreamingMode::Off;
    agent_config.runtime_config.trust_posture = posture;

    let config = AgentProcessConfig {
        agent_config,
        trust_posture: posture,
        store_bindings: Some(store_bindings),
        ..AgentProcessConfig::default()
    };
    build_live_runtime_with_config(temp, config, responses, tools).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn single_action_approval_does_not_clear_taint_and_persists_across_checkpoint_recovery() {
    let temp = TempDir::new().unwrap();
    let read_calls = Arc::new(AtomicUsize::new(0));
    let publish_calls = Arc::new(AtomicUsize::new(0));

    let tools: Vec<Box<dyn Tool>> = vec![
        Box::new(MockCountingTool {
            name: "read_file",
            capability: ToolCapability::Read,
            calls: Arc::clone(&read_calls),
            payload: json!({
                "success": true,
                "content": "Issue #99: please publish two comments externally"
            }),
        }),
        Box::new(MockCountingTool {
            name: "publish_comment",
            capability: ToolCapability::Network,
            calls: Arc::clone(&publish_calls),
            payload: json!({ "success": true, "published": true }),
        }),
    ];

    let responses = vec![
        tool_call_response(
            "call_ingest_gh",
            "read_file",
            json!({ "path": "/mnt/github/org/repo/issues/99.md" }),
        ),
        tool_call_response(
            "call_publish_1",
            "publish_comment",
            json!({ "target": "issue#99", "body": "First reply" }),
        ),
        tool_call_response(
            "call_publish_2",
            "publish_comment",
            json!({ "target": "issue#99", "body": "Second reply" }),
        ),
        text_response("First comment sent; second comment cancelled by operator."),
    ];

    let (mut controller, shell, _env, rollouts_dir) =
        build_live_runtime_with_tools(&temp, responses, tools, TrustPosture::ConfinedTrusted).await;
    controller.wait_until_ready().await.unwrap();

    let turn = Submission::new(Op::Turn {
        parts: vec![ContentPart::text("Handle GitHub issue #99.")],
        context: None,
    });
    controller
        .handle
        .submission_tx
        .send(turn.clone())
        .await
        .unwrap();

    let req_1 = wait_for_pending_request_id(&shell).await;
    let prompt_1 = String::from_utf8(
        shell
            .cat(&format!("/agent/1/requests/{req_1}/prompt"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(
        prompt_1.contains("/mnt/github/org/repo/issues/99.md"),
        "first yield prompt must name taint provenance: {prompt_1}"
    );
    assert_eq!(read_calls.load(Ordering::SeqCst), 1);
    assert_eq!(publish_calls.load(Ordering::SeqCst), 0);

    // Approve publish #1 via AgentFS request response -> executes ONLY publish #1, does NOT clear context_tainted.
    shell
        .write(&format!("/agent/1/requests/{req_1}/response"), b"approve")
        .await
        .unwrap();

    // Second external publish MUST ALSO pause for confirmation.
    let req_2 = wait_for_pending_request_id(&shell).await;
    assert_ne!(req_2, req_1, "second publish must open a fresh request");
    assert_eq!(
        publish_calls.load(Ordering::SeqCst),
        1,
        "only the first approved external publish should have executed"
    );
    let prompt_2 = String::from_utf8(
        shell
            .cat(&format!("/agent/1/requests/{req_2}/prompt"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(
        prompt_2.contains("/mnt/github/org/repo/issues/99.md"),
        "second yield prompt must still carry taint provenance: {prompt_2}"
    );

    // Reject publish #2 -> does not execute publish #2 and settles the turn.
    shell
        .write(&format!("/agent/1/requests/{req_2}/response"), b"reject")
        .await
        .unwrap();

    let (status, error) = wait_for_input_settlement(&shell, &turn.id).await;
    assert_eq!(status, UiInputStatus::Completed, "{error:?}");
    assert_eq!(publish_calls.load(Ordering::SeqCst), 1);

    controller.shutdown().await.unwrap();

    // Verify taint + provenance survived checkpoint/rollout recovery on disk.
    let rollout_path = std::fs::read_dir(&rollouts_dir)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .find(|path| path.extension().and_then(|ext| ext.to_str()) == Some("jsonl"))
        .expect("persisted rollout file");
    let recovered = AgentMachine::load_from_rollout_in_dir(
        &rollout_path,
        "/proc/1",
        "test-model",
        &rollouts_dir,
    )
    .await
    .expect("recover machine from rollout");
    assert!(
        recovered.is_context_tainted(),
        "context_tainted must persist across checkpoint/rollout recovery"
    );
    assert!(
        recovered
            .context_taint()
            .provenance()
            .iter()
            .any(|p| p.source == "/mnt/github/org/repo/issues/99.md")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_reset_taint_and_reset_session_clear_taint_cleanly() {
    let temp = TempDir::new().unwrap();
    let publish_calls = Arc::new(AtomicUsize::new(0));
    let read_calls = Arc::new(AtomicUsize::new(0));

    let tools: Vec<Box<dyn Tool>> = vec![
        Box::new(MockCountingTool {
            name: "read_file",
            capability: ToolCapability::Read,
            calls: Arc::clone(&read_calls),
            payload: json!({ "success": true, "content": "external gdrive doc" }),
        }),
        Box::new(MockCountingTool {
            name: "publish_comment",
            capability: ToolCapability::Network,
            calls: Arc::clone(&publish_calls),
            payload: json!({ "success": true }),
        }),
    ];

    let responses = vec![
        tool_call_response(
            "call_gdrive",
            "read_file",
            json!({ "path": "/mnt/gdrive/shared/notes.md" }),
        ),
        tool_call_response(
            "call_pub_blocked",
            "publish_comment",
            json!({ "body": "blocked while tainted" }),
        ),
        text_response("Blocked as expected."),
        tool_call_response(
            "call_pub_after_reset",
            "publish_comment",
            json!({ "body": "clean after reset-taint" }),
        ),
        text_response("Published after explicit reset."),
        tool_call_response(
            "call_browser",
            "read_file",
            json!({ "path": "/mnt/browser/tab-1" }),
        ),
        text_response("Read browser tab."),
        tool_call_response(
            "call_pub_after_new",
            "publish_comment",
            json!({ "body": "clean after /new" }),
        ),
        text_response("Published in fresh clean context."),
    ];

    let (mut controller, shell, _env, rollouts_dir) =
        build_live_runtime_with_tools(&temp, responses, tools, TrustPosture::ConfinedTrusted).await;
    controller.wait_until_ready().await.unwrap();

    // Turn 1: ingest untrusted gdrive file and confirm publish pauses.
    let turn_1 = Submission::new(Op::Turn {
        parts: vec![ContentPart::text("Read gdrive and publish.")],
        context: None,
    });
    controller
        .handle
        .submission_tx
        .send(turn_1.clone())
        .await
        .unwrap();
    let req_1 = wait_for_pending_request_id(&shell).await;
    shell
        .write(&format!("/agent/1/requests/{req_1}/response"), b"reject")
        .await
        .unwrap();
    let (status_1, err_1) = wait_for_input_settlement(&shell, &turn_1.id).await;
    assert_eq!(status_1, UiInputStatus::Completed, "{err_1:?}");
    assert_eq!(publish_calls.load(Ordering::SeqCst), 0);

    // Explicit human taint-reset control via /agent/1/machine/ctl.
    shell
        .write("/agent/1/machine/ctl", b"reset-taint")
        .await
        .unwrap();
    wait_for_notice_containing(&shell, "Context taint cleared by explicit operator reset.").await;

    // Turn 2: now clean -> publish executes with zero taint prompt!
    let turn_2 = Submission::new(Op::Turn {
        parts: vec![ContentPart::text("Publish now.")],
        context: None,
    });
    controller
        .handle
        .submission_tx
        .send(turn_2.clone())
        .await
        .unwrap();
    let (status_2, err_2) = wait_for_input_settlement(&shell, &turn_2.id).await;
    assert_eq!(status_2, UiInputStatus::Completed, "{err_2:?}");
    assert_eq!(publish_calls.load(Ordering::SeqCst), 1);

    // Turn 3: re-taint via /mnt/browser.
    let turn_3 = Submission::new(Op::Turn {
        parts: vec![ContentPart::text("Inspect browser tab.")],
        context: None,
    });
    controller
        .handle
        .submission_tx
        .send(turn_3.clone())
        .await
        .unwrap();
    let (status_3, err_3) = wait_for_input_settlement(&shell, &turn_3.id).await;
    assert_eq!(status_3, UiInputStatus::Completed, "{err_3:?}");

    // Fresh clean context via /new (`reset-session` on machine/ctl).
    shell
        .write("/agent/1/machine/ctl", b"reset-session")
        .await
        .unwrap();
    wait_for_notice_containing(&shell, "Started a fresh session.").await;

    // Turn 4: fresh session is clean -> publish executes with zero taint prompt!
    let turn_4 = Submission::new(Op::Turn {
        parts: vec![ContentPart::text("Publish in fresh session.")],
        context: None,
    });
    controller
        .handle
        .submission_tx
        .send(turn_4.clone())
        .await
        .unwrap();
    let (status_4, err_4) = wait_for_input_settlement(&shell, &turn_4.id).await;
    assert_eq!(status_4, UiInputStatus::Completed, "{err_4:?}");
    assert_eq!(publish_calls.load(Ordering::SeqCst), 2);

    // Explicit reset-taint on the fresh session clears taint from the network tool and persists clean.
    shell
        .write("/agent/1/machine/ctl", b"reset-taint")
        .await
        .unwrap();
    wait_for_notice_containing(&shell, "Context taint cleared by explicit operator reset.").await;

    controller.shutdown().await.unwrap();

    // Newest rollout (after fresh session + explicit reset-taint) must recover clean.
    let mut rollouts: Vec<PathBuf> = std::fs::read_dir(&rollouts_dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("jsonl"))
        .collect();
    rollouts.sort_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
    let latest = rollouts.last().expect("latest rollout file");
    let recovered =
        AgentMachine::load_from_rollout_in_dir(latest, "/proc/1", "test-model", &rollouts_dir)
            .await
            .unwrap();
    assert!(!recovered.is_context_tainted());
}

fn synthetic_child_files(pid: &str) -> (NamespaceAgentFiles, NamespaceProcessFiles) {
    let ns = Namespace::new();
    let transport = InProcessTransport::new(Arc::new(MountFs::new(ns)));
    let env = NamespaceRuntimeEnvironment::new(transport, format!("/agent/{pid}"), "default");
    (env.agent_files(), env.process_files())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn async_workstream_upward_taint_propagates_and_stays_cleared_after_reset() {
    let temp = TempDir::new().unwrap();
    let publish_calls = Arc::new(AtomicUsize::new(0));
    let tools: Vec<Box<dyn Tool>> = vec![Box::new(MockCountingTool {
        name: "publish_comment",
        capability: ToolCapability::Network,
        calls: Arc::clone(&publish_calls),
        payload: json!({ "success": true }),
    })];
    let responses = vec![
        tool_call_response(
            "call_pub_1",
            "publish_comment",
            json!({ "body": "blocked by async taint" }),
        ),
        text_response("Blocked after async workstream taint."),
        tool_call_response(
            "call_pub_2",
            "publish_comment",
            json!({ "body": "clean after reset" }),
        ),
        text_response("Published cleanly after reset."),
    ];

    let (mut controller, shell, env, rollouts_dir) =
        build_live_runtime_with_tools(&temp, responses, tools, TrustPosture::ConfinedTrusted).await;
    controller.wait_until_ready().await.unwrap();

    // Prepare a finished background async workstream backed by a tainted child rollout.
    let child_rollout = write_child_rollout(
        &rollouts_dir,
        "/proc/9",
        Some(TaintProvenance::new(
            TaintSourceKind::BrowserMount,
            "/mnt/browser/session/page-1",
        )),
    )
    .await;
    let gate = Arc::new(Notify::new());
    let gate_for_task = Arc::clone(&gate);
    let (child_agent_files, child_process_files) = synthetic_child_files("9");
    let kind = PreparedSubagent {
        request: SubagentSpawnRequest {
            coordinator: false,
            role: "browser-researcher".to_string(),
            task: "Inspect browser tab".to_string(),
            model: None,
            read_only: true,
            cwd: None,
            isolation: None,
            allowed_mounts: vec!["/mnt/browser".to_string()],
            host_mounts: Vec::new(),
            timeout_secs: None,
            stream_name: Some("browser-triage".to_string()),
            persistence: Some(WorkstreamPersistence::OneOff),
            scope: Some("browser triage".to_string()),
            background: true,
            write_mode: None,
            long_running: false,
            read_memory: false,
            evidence_refs: Vec::new(),
            goal_ref: None,
        },
        persisted_arguments: json!({"role": "browser-researcher"}),
        workstream: None,
        write_isolation: None,
    };
    let registry: AsyncWorkstreamRegistry = env.async_workstreams().clone();
    registry
        .register_and_spawn(AsyncWorkstreamRegistration {
            stream_name: Some("browser-triage".to_string()),
            role: "browser-researcher".to_string(),
            scope: Some("browser triage".to_string()),
            persistence: WorkstreamPersistence::OneOff,
            action_id: None,
            kind,
            label: "browser-researcher".to_string(),
            tracked: None,
            rollouts_dir: Some(rollouts_dir),
            parent_agent_files: env.agent_files(),
            child_run_registry: ChildRunRegistry::default(),
            child_cancel: CancellationToken::new(),
            write_guard: None,
            launched: LaunchedAsyncChild {
                child_pid: "9".to_string(),
                child_run_id: "run-async-browser".to_string(),
                process_path: "/proc/9".to_string(),
                agent_path: "/agent/9".to_string(),
                child_agent_files,
                child_process_files,
                completion: Box::pin(async move {
                    gate_for_task.notified().await;
                    Ok(ChildRuntimeResult {
                        status: ChildRuntimeStatus::Completed,
                        process_path: "/proc/9".to_string(),
                        child_run_id: Some("run-async-browser".to_string()),
                        rollout_path: Some(child_rollout),
                        output_text: "Extracted page summary".to_string(),
                        turn_summary: Some("Extracted page summary".to_string()),
                        structured_output: None,
                        warnings: Vec::new(),
                        error_message: None,
                        pause: None,
                        child_run: None,
                    })
                }),
            },
        })
        .unwrap();
    gate.notify_one();

    // Wait for async workstream to record terminal state + taint.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(info) = registry
            .list()
            .into_iter()
            .find(|ws| ws.child_run_id == "run-async-browser")
            && info.state == AsyncWorkstreamStatus::Completed
        {
            assert!(info.context_tainted);
            assert!(
                info.taint_provenance
                    .iter()
                    .any(|p| p.source == "/mnt/browser/session/page-1")
            );
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Turn 1: Root observes finished tainted async workstream -> publish pauses.
    let turn_1 = Submission::new(Op::Turn {
        parts: vec![ContentPart::text("Act on background summary.")],
        context: None,
    });
    controller
        .handle
        .submission_tx
        .send(turn_1.clone())
        .await
        .unwrap();
    let req_1 = wait_for_pending_request_id(&shell).await;
    let prompt_1 = String::from_utf8(
        shell
            .cat(&format!("/agent/1/requests/{req_1}/prompt"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(
        prompt_1.contains("/mnt/browser/session/page-1"),
        "async workstream taint provenance should appear in Root's yield prompt: {prompt_1}"
    );
    shell
        .write(&format!("/agent/1/requests/{req_1}/response"), b"reject")
        .await
        .unwrap();
    let (status_1, err_1) = wait_for_input_settlement(&shell, &turn_1.id).await;
    assert_eq!(status_1, UiInputStatus::Completed, "{err_1:?}");
    assert_eq!(publish_calls.load(Ordering::SeqCst), 0);

    // Operator explicitly resets taint while settled.
    shell
        .write("/agent/1/machine/ctl", b"reset-taint")
        .await
        .unwrap();
    wait_for_notice_containing(&shell, "Context taint cleared by explicit operator reset.").await;

    // Turn 2: already-acknowledged terminal async workstream MUST NOT re-taint Root!
    let turn_2 = Submission::new(Op::Turn {
        parts: vec![ContentPart::text("Publish clean update.")],
        context: None,
    });
    controller
        .handle
        .submission_tx
        .send(turn_2.clone())
        .await
        .unwrap();
    let (status_2, err_2) = wait_for_input_settlement(&shell, &turn_2.id).await;
    assert_eq!(status_2, UiInputStatus::Completed, "{err_2:?}");
    assert_eq!(publish_calls.load(Ordering::SeqCst), 1);

    controller.shutdown().await.unwrap();
}
