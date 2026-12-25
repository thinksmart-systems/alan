#![allow(clippy::expect_used, reason = "integration test helpers")]
//! Model-based conformance tests binding `formal/agent_transition.qnt` to the
//! real Rust `AgentMachine` & `MachineTransitionState` runtime and `Tape`.
//!
//! Mirrors every Quint action (`beginTurn`, `emitStep`, `pauseForYield`,
//! `resolveYield`, `midTurnCompact`, `completeTurn`, `cancelTurn`) and asserts
//! all five safety invariants (`validTurnState`, `singleActiveTurn`,
//! `monotonicTapeSeq`, `boundedMidTurnCompaction`, `compactionContinuity`)
//! against live AgentFS surfaces and durable `RolloutRecorder` JSONL evidence.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use alan_agent_engine::runtime::tool_packages::ToolExecutionHints;
use alan_agent_engine::runtime::{
    NamespaceRuntimeEnvironment, RuntimeController, ToolPackageManifest,
    spawn_with_namespace_environment,
};
use alan_agent_engine::skills::SkillHostCapabilities;
use alan_agent_engine::tape::{Message, Tape};
use alan_agent_engine::tools::{
    TOOL_READ_ONLY_SYSTEM_PREFIXES, Tool, ToolContext, ToolExecutionAdapter, ToolExecutionBinding,
    ToolProcessInvocation, ToolProcessRunner, ToolRegistry, ToolResult,
};
use alan_agent_engine::{
    AgentConfig, AgentProcessConfig, AgentRuntimeStoreBindings, Config, ContentPart, Op,
    RolloutItem, RolloutRecorder, StreamingMode, Submission, TrustPosture, UiActivitySnapshot,
    UiActivityState, UiEvent, latest_compaction_attempt_from_rollout_items,
    provider_capabilities_for_config,
};
use alan_agent_protocol::{CompactionMode, ToolCapability, UiInputStatus};
use alan_agentfs::AgentFs;
use alan_ap::reference::MemFs;
use alan_ap::{Fid, FileServer, InProcessTransport, OpenMode};
use alan_kernel::{
    Access, Credentials, ExecNamespaceManifest, ExecSpec, MountFs, Namespace, Pid, ProcFs,
    ProcessInvocation, ProcessOutcome, ProcessRunner,
};
use alan_llm::{GenerationRequest, GenerationResponse, LlmProvider, StreamChunk, ToolCall};
use alan_shell::Shell;
use async_trait::async_trait;
use proptest::prelude::*;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::{mpsc, oneshot};

const MAX_MID_TURN_COMPACTIONS: usize = 2;
const MAX_PENDING_YIELDS: usize = 2;

#[derive(Debug, Clone)]
enum TurnAction {
    BeginTurn,
    EmitStep { large_output: bool },
    PauseForYield,
    ResolveYield { approve: bool },
    ManualCompact,
    CompleteTurn,
    CancelTurn,
}

fn turn_action_strategy() -> impl Strategy<Value = TurnAction> {
    prop_oneof![
        3 => Just(TurnAction::BeginTurn),
        3 => any::<bool>().prop_map(|large_output| TurnAction::EmitStep { large_output }),
        2 => Just(TurnAction::PauseForYield),
        3 => any::<bool>().prop_map(|approve| TurnAction::ResolveYield { approve }),
        2 => Just(TurnAction::ManualCompact),
        3 => Just(TurnAction::CompleteTurn),
        2 => Just(TurnAction::CancelTurn),
    ]
}

#[derive(Debug)]
struct PendingLlmCall {
    reply_tx: oneshot::Sender<GenerationResponse>,
}

struct InteractiveLlmProvider {
    incoming_tx: mpsc::UnboundedSender<PendingLlmCall>,
    compaction_calls: Arc<AtomicUsize>,
}

impl InteractiveLlmProvider {
    fn is_compaction_request(request: &GenerationRequest) -> bool {
        request.tools.is_empty()
            || request.messages.last().is_some_and(|m| {
                m.content
                    .contains("Write only the checkpoint for the next agent")
            })
    }
}

#[async_trait]
impl LlmProvider for InteractiveLlmProvider {
    async fn generate(&mut self, request: GenerationRequest) -> anyhow::Result<GenerationResponse> {
        if Self::is_compaction_request(&request) {
            let n = self.compaction_calls.fetch_add(1, Ordering::SeqCst) + 1;
            return Ok(text_response(&format!(
                "Compaction continuity summary #{n}: preserved active goal and prior tool results."
            )));
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        self.incoming_tx
            .send(PendingLlmCall { reply_tx })
            .map_err(|_| anyhow::anyhow!("driver dropped LLM channel"))?;
        reply_rx
            .await
            .map_err(|_| anyhow::anyhow!("driver dropped reply channel"))
    }

    async fn chat(&mut self, _: Option<&str>, _: &str) -> anyhow::Result<String> {
        Ok("ok".to_string())
    }

    async fn generate_stream(
        &mut self,
        request: GenerationRequest,
    ) -> anyhow::Result<mpsc::Receiver<StreamChunk>> {
        let resp = self.generate(request).await?;
        let (tx, rx) = mpsc::channel(resp.tool_calls.len() + 2);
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
    fn visible_path(&self, p: &Path) -> PathBuf {
        p.to_path_buf()
    }
    fn project_text(&self, text: &str) -> String {
        text.to_string()
    }
    fn sandbox(&self) -> anyhow::Result<alan_agent_engine::tools::Sandbox> {
        anyhow::bail!("unused in conformance test")
    }
}

struct StepTool;

impl Tool for StepTool {
    fn name(&self) -> &str {
        "step_tool"
    }
    fn description(&self) -> &str {
        "Deterministic read-only tool step advancing tape sequence"
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "step": { "type": "integer" }, "large": { "type": "boolean" } },
            "required": ["step"]
        })
    }
    fn capability(&self, _: &Value) -> ToolCapability {
        ToolCapability::Read
    }
    fn execute(&self, args: Value, _: &ToolContext) -> ToolResult {
        Box::pin(async move {
            let step = args["step"].as_u64().unwrap_or(0);
            let large = args["large"].as_bool().unwrap_or(false);
            let body = if large {
                format!("step-{step}: {}", "payload-segment-0123456789 ".repeat(260))
            } else {
                format!("step-{step}: ok")
            };
            Ok(json!({ "ok": true, "step": step, "body": body }))
        })
    }
}

struct TestToolProcessRunner(ToolProcessRunner);

#[async_trait]
impl ProcessRunner for TestToolProcessRunner {
    async fn run(&self, inv: ProcessInvocation) -> ProcessOutcome {
        let out = self
            .0
            .run_in_namespace(
                ToolProcessInvocation {
                    pid: inv.pid.as_u64(),
                    parent: inv.parent.map(|p| p.as_u64()),
                    executable: inv.exec.executable,
                    args: inv.exec.args,
                },
                InProcessTransport::new(Arc::new(
                    MountFs::new(inv.namespace)
                        .with_read_only_prefixes(TOOL_READ_ONLY_SYSTEM_PREFIXES),
                )),
            )
            .await;
        ProcessOutcome {
            isolation: out.isolation,
            ..ProcessOutcome::exited(out.exit_code, out.output)
        }
    }
}

struct LiveTransitionHarness {
    _temp: TempDir,
    controller: RuntimeController,
    shell: Shell,
    rollout_path: PathBuf,
    llm_rx: mpsc::UnboundedReceiver<PendingLlmCall>,
    compaction_calls: Arc<AtomicUsize>,
}

impl LiveTransitionHarness {
    async fn spawn(context_window_tokens: u32, trigger_messages: usize) -> Self {
        let temp = TempDir::new().expect("tempdir");
        let root_store = temp.path().join("system-store");
        let stores = AgentRuntimeStoreBindings {
            rollouts: root_store.join("rollouts"),
            checkpoints: root_store.join("checkpoints"),
            cache: root_store.join("cache"),
            tmp: root_store.join("tmp"),
            metadata: root_store.join("metadata"),
        };
        for dir in [
            &stores.rollouts,
            &stores.checkpoints,
            &stores.cache,
            &stores.tmp,
            &stores.metadata,
        ] {
            std::fs::create_dir_all(dir).expect("create store dir");
        }

        let (incoming_tx, llm_rx) = mpsc::unbounded_channel();
        let compaction_calls = Arc::new(AtomicUsize::new(0));
        let llmfs = Arc::new(alan_llmfs::LlmFs::new());
        llmfs.register_connection(
            "default",
            Box::new(InteractiveLlmProvider {
                incoming_tx,
                compaction_calls: Arc::clone(&compaction_calls),
            }),
        );

        let mut ns = Namespace::new();
        ns.mount(
            "/agent/1",
            InProcessTransport::new(Arc::new(AgentFs::new())),
            Access::ReadWrite,
        );
        ns.mount(
            "/mnt/llm",
            InProcessTransport::new(llmfs),
            Access::ReadWrite,
        );
        ns.mount(
            "/mnt/workstation",
            InProcessTransport::new(Arc::new(MemFs::writable())),
            Access::ReadWrite,
        );
        ns.mount(
            "/lib",
            InProcessTransport::new(Arc::new(MemFs::empty())),
            Access::ReadOnly,
        );

        let mut registry = ToolRegistry::new();
        let tool: Box<dyn Tool> = Box::new(StepTool);
        let name = tool.name().to_string();
        let manifest = ToolPackageManifest {
            version: 1,
            name: name.clone(),
            description: tool.description().to_string(),
            parameters: tool.parameters_schema(),
            capability: tool.capability(&json!({})),
            capability_is_argument_dependent: false,
            timeout_secs: 15,
            execution: ToolExecutionHints {
                arguments: "json_first_arg".into(),
                result: "stdout_json".into(),
            },
            network_domains: Vec::new(),
            required_secrets: Vec::new(),
            required_adc: None,
        };
        ns.mount(
            &format!("/lib/exec/{name}"),
            InProcessTransport::new(Arc::new(MemFs::with_read_only_file(
                "manifest",
                serde_json::to_vec(&manifest).expect("manifest json"),
            ))),
            Access::ReadOnly,
        );
        registry.register_boxed(tool);
        ns.mount(
            "/bin",
            InProcessTransport::new(Arc::new(MemFs::with_read_only_files(vec![(
                name,
                b"tool".to_vec(),
            )]))),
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
        let spawner = procfs.for_spawner(None, ns.clone(), Credentials::user("agent"));
        let fid = Fid::new(71_001);
        spawner
            .walk(Fid::ROOT, fid, &["clone".into()])
            .await
            .expect("walk clone");
        spawner
            .open(fid, OpenMode::ReadWrite)
            .await
            .expect("open clone");
        let _ = spawner.read(fid, 0, 64).await.expect("read pid");
        let exec = ExecSpec {
            executable: "/bin/agent".into(),
            args: Vec::new(),
            namespace: ExecNamespaceManifest::from_namespace(&ns),
            descriptors: Default::default(),
            link_parent: false,
        };
        spawner
            .write(fid, 0, &serde_json::to_vec(&exec).expect("exec json"))
            .await
            .expect("write exec");
        spawner.clunk(fid).await.expect("clunk clone");

        let procfs = procfs.with_runner(Arc::new(TestToolProcessRunner(runner.clone())));
        let spawn_ns = ns.clone();
        ns.mount(
            "/proc",
            InProcessTransport::new(Arc::new(procfs.for_spawner(
                Some(Pid::new(1)),
                spawn_ns,
                Credentials::user("agent"),
            ))),
            Access::ReadWrite,
        );

        let root = InProcessTransport::new(Arc::new(MountFs::new(ns)));
        let shell = Shell::new(root.clone());
        let env = NamespaceRuntimeEnvironment::new(root, "/agent/1", "default")
            .with_namespace_cwd("/mnt/workstation")
            .with_tool_process_context(1, runner);

        let mut core =
            Config::for_openai_chat_completions_compatible("sk-test", None, Some("test-model"));
        core.streaming_mode = StreamingMode::Off;
        core.memory.enabled = false;
        core.context_window_tokens = Some(context_window_tokens);
        core.max_tokens = Some(1_024);
        core.compaction_soft_trigger_ratio = Some(0.25);
        core.compaction_hard_trigger_ratio = Some(0.30);
        let mut agent_cfg = AgentConfig::from(core);
        agent_cfg.runtime_config.streaming_mode = StreamingMode::Off;
        agent_cfg.runtime_config.trust_posture = TrustPosture::ConfinedTrusted;
        agent_cfg.runtime_config.compaction_trigger_messages = trigger_messages;
        agent_cfg.runtime_config.compaction_keep_last = 2;

        let caps = provider_capabilities_for_config(&agent_cfg.core_config);
        let mut controller = spawn_with_namespace_environment(
            AgentProcessConfig {
                agent_config: agent_cfg,
                trust_posture: TrustPosture::ConfinedTrusted,
                store_bindings: Some(stores),
                ..AgentProcessConfig::default()
            },
            env,
            SkillHostCapabilities::default(),
            caps,
        )
        .expect("spawn agent runtime");
        let startup = controller.wait_until_ready().await.expect("runtime ready");
        let rollout_path = startup.rollout_path.expect("rollout path");

        Self {
            _temp: temp,
            controller,
            shell,
            rollout_path,
            llm_rx,
            compaction_calls,
        }
    }

    async fn activity(&self) -> UiActivityState {
        let bytes = self
            .shell
            .cat("/agent/1/machine/ui/activity")
            .await
            .expect("read ui/activity");
        serde_json::from_slice::<UiActivitySnapshot>(&bytes)
            .expect("parse activity")
            .state
    }

    async fn pending_request_ids(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Ok(entries) = self.shell.ls("/agent/1/requests").await {
            for raw in entries {
                let id = raw.trim_end_matches('/').to_string();
                if id.is_empty() || id == "clone" || id == "events" {
                    continue;
                }
                if let Ok(b) = self
                    .shell
                    .cat(&format!("/agent/1/requests/{id}/status"))
                    .await
                    && String::from_utf8_lossy(&b).trim() == "pending"
                {
                    out.push(id);
                }
            }
        }
        out
    }

    async fn wait_for_activity(&self, target: UiActivityState) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while self.activity().await != target {
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for {target:?} (current={:?})",
                self.activity().await
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    async fn wait_for_pending_request(&self) -> String {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(id) = self.pending_request_ids().await.into_iter().next() {
                self.wait_for_activity(UiActivityState::Paused).await;
                return id;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for pending yield"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    async fn wait_for_settlement(&self, sub_id: &str) -> UiInputStatus {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(raw) = self.shell.cat("/agent/1/machine/ui/events").await {
                for line in String::from_utf8_lossy(&raw).lines() {
                    if let Ok(UiEvent::InputCompleted {
                        submission_ids,
                        status,
                        ..
                    }) = serde_json::from_str::<UiEvent>(line)
                        && submission_ids.iter().any(|id| id == sub_id)
                    {
                        return status;
                    }
                }
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for `{sub_id}`"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    async fn cancel_and_resume_queue(&self, sub_id: &str) {
        self.controller
            .handle
            .submission_tx
            .send(Submission::new(Op::Interrupt))
            .await
            .expect("send interrupt");
        let _ = self.wait_for_settlement(sub_id).await;
        assert!(
            self.pending_request_ids().await.is_empty(),
            "cancel must clear pending yields"
        );
        // Op::Interrupt pauses the outer follow-up queue; ContinueQueue returns activity to Idle.
        self.controller
            .handle
            .submission_tx
            .send(Submission::new(Op::ContinueQueue))
            .await
            .expect("continue queue");
        self.wait_for_activity(UiActivityState::Idle).await;
    }

    async fn next_llm_call(&mut self) -> PendingLlmCall {
        match tokio::time::timeout(Duration::from_secs(5), self.llm_rx.recv()).await {
            Ok(Some(call)) => call,
            other => {
                let notice = self
                    .shell
                    .cat("/agent/1/machine/ui/notice")
                    .await
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
                    .unwrap_or_default();
                panic!("next_llm_call failed ({other:?}); ui/notice={notice}");
            }
        }
    }

    async fn rollout_history(&self) -> Vec<RolloutItem> {
        if !self.rollout_path.exists() {
            return Vec::new();
        }
        RolloutRecorder::load_history(&self.rollout_path)
            .await
            .unwrap_or_default()
    }

    async fn shutdown(self) {
        let _ = self.controller.shutdown().await;
    }
}

#[derive(Default)]
struct TransitionGhost {
    prev_rollout_len: usize,
    prev_compaction_count: usize,
    prev_compaction_base_seq: usize,
    turn_start_rollout_idx: usize,
}

async fn assert_agent_transition_invariants(
    h: &LiveTransitionHarness,
    expected: UiActivityState,
    ghost: &mut TransitionGhost,
) {
    let actual = h.activity().await;
    let pending = h.pending_request_ids().await;
    assert_eq!(actual, expected, "validTurnState mismatch");

    match actual {
        UiActivityState::Idle | UiActivityState::Running => {
            assert!(
                pending.is_empty(),
                "singleActiveTurn: unexpected pending yields {pending:?}"
            );
        }
        UiActivityState::Paused => {
            assert!(
                !pending.is_empty() && pending.len() <= MAX_PENDING_YIELDS,
                "singleActiveTurn: Paused pending yields out of bounds: {pending:?}"
            );
        }
    }

    let history = h.rollout_history().await;
    let tape_seq = history.len();
    assert!(
        tape_seq >= ghost.prev_rollout_len,
        "monotonicTapeSeq regressed"
    );
    ghost.prev_rollout_len = tape_seq;

    if actual != UiActivityState::Idle {
        let mid_turn = history
            .iter()
            .skip(ghost.turn_start_rollout_idx.min(history.len()))
            .filter(|i| {
                matches!(
                    i,
                    RolloutItem::CompactionAttempt(a)
                        if a.request.mode == CompactionMode::AutoMidTurn && a.tape_mutated
                )
            })
            .count();
        assert!(
            mid_turn <= MAX_MID_TURN_COMPACTIONS,
            "boundedMidTurnCompaction violated: {mid_turn}"
        );
    }

    let compacted: Vec<(usize, &str)> = history
        .iter()
        .enumerate()
        .filter_map(|(i, item)| match item {
            RolloutItem::Compacted(c) => Some((i + 1, c.message.as_str())),
            _ => None,
        })
        .collect();
    assert!(
        compacted.len() >= ghost.prev_compaction_count,
        "compaction count regressed"
    );
    ghost.prev_compaction_count = compacted.len();
    if let Some(&(last_seq, summary)) = compacted.last() {
        assert!(
            !summary.trim().is_empty(),
            "compaction summary must be non-empty"
        );
        assert!(last_seq >= ghost.prev_compaction_base_seq && last_seq <= tape_seq);
        ghost.prev_compaction_base_seq = last_seq;
        assert!(latest_compaction_attempt_from_rollout_items(&history).is_some());
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(20))]

    #[test]
    fn agent_machine_conforms_to_agent_transition_quint_invariants(
        actions in prop::collection::vec(turn_action_strategy(), 1..14)
    ) {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("tokio runtime");

        rt.block_on(async move {
            let mut h = LiveTransitionHarness::spawn(24_000, 4).await;
            let mut ghost = TransitionGhost::default();
            let mut state = UiActivityState::Idle;
            let mut waiting: Option<PendingLlmCall> = None;
            let mut active_sub: Option<String> = None;
            let mut active_yield: Option<String> = None;
            let mut step = 0_u64;

            assert_agent_transition_invariants(&h, state, &mut ghost).await;

            for action in actions {
                match action {
                    TurnAction::BeginTurn if state == UiActivityState::Idle => {
                        ghost.turn_start_rollout_idx = h.rollout_history().await.len();
                        step += 1;
                        let sub = Submission::new(Op::Turn {
                            parts: vec![ContentPart::text(format!("turn-{step}"))],
                            context: None,
                        });
                        active_sub = Some(sub.id.clone());
                        h.controller.handle.submission_tx.send(sub).await.expect("send turn");
                        waiting = Some(h.next_llm_call().await);
                        h.wait_for_activity(UiActivityState::Running).await;
                        state = UiActivityState::Running;
                    }
                    TurnAction::EmitStep { large_output } if state == UiActivityState::Running => {
                        let call = waiting.take().expect("waiting call");
                        step += 1;
                        let _ = call.reply_tx.send(tool_call_response(
                            &format!("call-step-{step}"),
                            "step_tool",
                            json!({ "step": step, "large": large_output }),
                        ));
                        waiting = Some(h.next_llm_call().await);
                        h.wait_for_activity(UiActivityState::Running).await;
                    }
                    TurnAction::PauseForYield if state == UiActivityState::Running => {
                        let call = waiting.take().expect("waiting call");
                        step += 1;
                        let _ = call.reply_tx.send(tool_call_response(
                            &format!("call-confirm-{step}"),
                            "request_confirmation",
                            json!({ "summary": format!("Approve step {step}?") }),
                        ));
                        active_yield = Some(h.wait_for_pending_request().await);
                        state = UiActivityState::Paused;
                    }
                    TurnAction::ResolveYield { approve } if state == UiActivityState::Paused => {
                        let req_id = active_yield.take().expect("yield id");
                        let choice = if approve { "approve" } else { "reject" };
                        h.shell
                            .write(&format!("/agent/1/requests/{req_id}/response"), format!(r#"{{"choice":"{choice}"}}"#).as_bytes())
                            .await
                            .expect("respond yield");
                        waiting = Some(h.next_llm_call().await);
                        h.wait_for_activity(UiActivityState::Running).await;
                        state = UiActivityState::Running;
                    }
                    TurnAction::ManualCompact if state == UiActivityState::Idle => {
                        h.controller.handle.submission_tx.send(Submission::new(Op::CompactWithOptions { focus: None })).await.expect("compact");
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        h.wait_for_activity(UiActivityState::Idle).await;
                    }
                    TurnAction::CompleteTurn if state == UiActivityState::Running => {
                        let call = waiting.take().expect("waiting call");
                        let sub_id = active_sub.take().expect("sub id");
                        step += 1;
                        let _ = call.reply_tx.send(text_response(&format!("done-{step}")));
                        assert_eq!(h.wait_for_settlement(&sub_id).await, UiInputStatus::Completed);
                        h.wait_for_activity(UiActivityState::Idle).await;
                        state = UiActivityState::Idle;
                    }
                    TurnAction::CancelTurn if state != UiActivityState::Idle => {
                        let sub_id = active_sub.take().expect("sub id");
                        active_yield = None;
                        waiting.take();
                        h.cancel_and_resume_queue(&sub_id).await;
                        state = UiActivityState::Idle;
                    }
                    _ => continue,
                }
                assert_agent_transition_invariants(&h, state, &mut ghost).await;
            }

            if state != UiActivityState::Idle {
                waiting.take();
                if let Some(sub_id) = active_sub.take() {
                    h.cancel_and_resume_queue(&sub_id).await;
                }
                assert_agent_transition_invariants(&h, UiActivityState::Idle, &mut ghost).await;
            }
            h.shutdown().await;
        });
    }
}

/// Explicit conformance trace mirroring `normalTurnWithCompactionTest` and
/// `negativeCompactionLimitRejectedTest` in `formal/agent_transition.qnt`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn normal_turn_with_auto_mid_turn_compaction_enforces_limit_and_continuity() {
    let mut h = LiveTransitionHarness::spawn(20_000, 3).await;
    let mut ghost = TransitionGhost::default();

    // Seed two short prior completed turns (below pre-turn threshold) so semantic retention has
    // summarizable prefix spans when Turn 3 crosses the hard threshold mid-turn.
    for prior in 1..=2_u64 {
        let sub = Submission::new(Op::Turn {
            parts: vec![ContentPart::text(format!(
                "Prior turn #{prior}: brief note."
            ))],
            context: None,
        });
        h.controller
            .handle
            .submission_tx
            .send(sub.clone())
            .await
            .expect("prior turn");
        let call = h.next_llm_call().await;
        let _ = call
            .reply_tx
            .send(text_response(&format!("Prior answer #{prior}.")));
        assert_eq!(
            h.wait_for_settlement(&sub.id).await,
            UiInputStatus::Completed
        );
        h.wait_for_activity(UiActivityState::Idle).await;
        assert_agent_transition_invariants(&h, UiActivityState::Idle, &mut ghost).await;
    }

    ghost.turn_start_rollout_idx = h.rollout_history().await.len();
    let sub = Submission::new(Op::Turn {
        parts: vec![ContentPart::text(
            "Run multi-step analysis with mid-turn compaction.",
        )],
        context: None,
    });
    h.controller
        .handle
        .submission_tx
        .send(sub.clone())
        .await
        .expect("send turn");
    let mut call = h.next_llm_call().await;
    h.wait_for_activity(UiActivityState::Running).await;

    for step in 1..=5_u64 {
        let _ = call.reply_tx.send(tool_call_response(
            &format!("compact-step-{step}"),
            "step_tool",
            json!({ "step": step, "large": true }),
        ));
        call = h.next_llm_call().await;
        assert_agent_transition_invariants(&h, UiActivityState::Running, &mut ghost).await;
    }

    let _ = call.reply_tx.send(text_response("Done after compaction."));
    assert_eq!(
        h.wait_for_settlement(&sub.id).await,
        UiInputStatus::Completed
    );
    h.wait_for_activity(UiActivityState::Idle).await;
    assert_agent_transition_invariants(&h, UiActivityState::Idle, &mut ghost).await;

    assert!(
        h.compaction_calls.load(Ordering::SeqCst) >= 1,
        "expected compaction LLM call"
    );
    let history = h.rollout_history().await;
    let applied_mid_turn = history
        .iter()
        .filter(|i| {
            matches!(
                i,
                RolloutItem::CompactionAttempt(a)
                    if a.request.mode == CompactionMode::AutoMidTurn && a.tape_mutated
            )
        })
        .count();
    assert!(
        (1..=MAX_MID_TURN_COMPACTIONS).contains(&applied_mid_turn),
        "expected 1..={MAX_MID_TURN_COMPACTIONS} auto mid-turn compactions, got {applied_mid_turn}"
    );
    h.shutdown().await;
}

/// Explicit conformance trace mirroring `yieldPauseResumeAndCancelTest` in `formal/agent_transition.qnt`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn yield_pause_resume_and_cancel_trace_conforms_to_quint() {
    let mut h = LiveTransitionHarness::spawn(24_000, 20).await;
    let mut ghost = TransitionGhost::default();

    let sub = Submission::new(Op::Turn {
        parts: vec![ContentPart::text("Confirm twice then cancel.")],
        context: None,
    });
    h.controller
        .handle
        .submission_tx
        .send(sub.clone())
        .await
        .expect("send turn");
    let call1 = h.next_llm_call().await;
    assert_agent_transition_invariants(&h, UiActivityState::Running, &mut ghost).await;

    let _ = call1.reply_tx.send(tool_call_response(
        "confirm-1",
        "request_confirmation",
        json!({ "summary": "First" }),
    ));
    let req1 = h.wait_for_pending_request().await;
    assert_agent_transition_invariants(&h, UiActivityState::Paused, &mut ghost).await;

    h.shell
        .write(
            &format!("/agent/1/requests/{req1}/response"),
            br#"{"choice":"approve"}"#,
        )
        .await
        .expect("approve");
    let call2 = h.next_llm_call().await;
    h.wait_for_activity(UiActivityState::Running).await;
    assert_agent_transition_invariants(&h, UiActivityState::Running, &mut ghost).await;

    let _ = call2.reply_tx.send(tool_call_response(
        "confirm-2",
        "request_confirmation",
        json!({ "summary": "Second" }),
    ));
    let _req2 = h.wait_for_pending_request().await;
    assert_agent_transition_invariants(&h, UiActivityState::Paused, &mut ghost).await;

    h.cancel_and_resume_queue(&sub.id).await;
    assert_agent_transition_invariants(&h, UiActivityState::Idle, &mut ghost).await;
    h.shutdown().await;
}

#[derive(Debug, Clone)]
enum TapeOp {
    PushUser(u16),
    PushAssistant(u16),
    Compact { keep_last: usize },
}

fn tape_op_strategy() -> impl Strategy<Value = TapeOp> {
    prop_oneof![
        3 => any::<u16>().prop_map(TapeOp::PushUser),
        3 => any::<u16>().prop_map(TapeOp::PushAssistant),
        2 => (1usize..6).prop_map(|keep_last| TapeOp::Compact { keep_last }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn tape_conforms_to_compaction_continuity_invariants(
        ops in prop::collection::vec(tape_op_strategy(), 1..40)
    ) {
        let mut tape = Tape::new();
        let mut prev_compactions = 0usize;
        let mut seq = 0usize;
        let mut base_seq = 0usize;

        for op in ops {
            match op {
                TapeOp::PushUser(id) => {
                    tape.push(Message::user(format!("user-{id}")));
                    seq += 1;
                }
                TapeOp::PushAssistant(id) => {
                    tape.push(Message::assistant(format!("assistant-{id}")));
                    seq += 1;
                }
                TapeOp::Compact { keep_last } if tape.len() > keep_last => {
                    let prev_len = tape.len();
                    tape.compact(format!("summary-at-seq-{seq}"), keep_last);
                    seq += 1;
                    base_seq = seq;
                    prop_assert!(tape.len() <= prev_len);
                }
                TapeOp::Compact { .. } => {}
            }
            let count = tape.compaction_count();
            prop_assert!(count >= prev_compactions);
            prev_compactions = count;
            prop_assert_eq!(tape.summary().is_some(), count > 0);
            if count > 0 {
                prop_assert!(base_seq > 0 && base_seq <= seq);
                prop_assert!(tape.summary().is_some_and(|s| !s.trim().is_empty()));
                prop_assert!(tape.prompt_view().messages.iter().any(|m| m.text_content().contains("summary-at-seq-")));
            }
        }
    }
}
