//! Regression tests closing bypass vectors for V0 `context_tainted` egress gating:
//! 1. Untrusted tool outputs preserved on tape during cancellation or tool errors still mark taint.
//! 2. `bash` relative path traversal (`../term/...`, `../github/...`, `cd .. && ...`) cannot bypass
//!    ingestion or `/mnt/term`/external-mount gating.
//! 3. Tainted parent Processes propagate inherited taint into spawned Subagents and Delegated Skills,
//!    keeping offline child work frictionless while blocking laundered external egress.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use alan_agent_protocol::{
    AgentExecutableRequest, ContentPart, Event, Op, SpawnSpec, Submission, ToolCapability,
    UiInputStatus,
};
use alan_agentfs::AgentFs;
use alan_ap::InProcessTransport;
use alan_kernel::{
    Access, Credentials, MountFs, Namespace, Pid, ProcFs, ProcessInvocation, ProcessOutcome,
    ProcessRunner,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

use crate::agent_machine::{AgentMachine, NormalizedToolCall, TaintProvenance, TaintSourceKind};
use crate::policy::{
    TaintEgressCategory, TrustPosture, classify_taint_gated_action, classify_taint_ingestion,
};
use crate::runtime::AgentProcessConfig;
use crate::runtime::delegated_child_run::{
    ChildRuntimePause, ChildRuntimeResult, ChildRuntimeStatus, InheritedPause,
    resolve_child_context_taint,
};
use crate::runtime::delegated_skill_tool::{
    DelegatedChildRuntimeInputs, DelegatedSkillRuntime, handle_invoke_delegated_skill_with_spawn,
};
use crate::runtime::prompt_cache::PromptAssemblyCache;
use crate::runtime::subagent_tool::{SubagentSpawnFn, handle_spawn_subagent_with_spawn};
use crate::runtime::tool_execution::{
    ToolExecutionOutcome, ToolExecutionRequest, ToolExecutionRuntime, execute_allowed_tool_call,
};
use crate::runtime::transition::NamespaceRuntimeEnvironment;
use crate::skills::{
    ActiveSkillEnvelope, ResolvedSkillExecution, SkillActivationReason,
    SkillExecutionResolutionSource, SkillHostCapabilities, SkillMetadata, SkillScope,
};
use crate::tools::Tool;

use super::live_runtime::{
    MockCountingTool, build_live_runtime_with_config, spawn_parent_process, store_bindings_in,
    text_response, tool_call_response, wait_for_input_settlement, wait_for_pending_request_id,
};
use super::{build_test_env, write_child_rollout};

struct CancelDuringToolRunner {
    task_cancel: CancellationToken,
    exit_code: i32,
    payload: Value,
}

#[async_trait::async_trait]
impl ProcessRunner for CancelDuringToolRunner {
    async fn run(&self, _invocation: ProcessInvocation) -> ProcessOutcome {
        self.task_cancel.cancel();
        let body = format!("{}\n", self.payload);
        ProcessOutcome::exited(self.exit_code, body.into_bytes())
    }
}

async fn env_with_custom_runner(
    tool_names: &[&str],
    runner: Arc<dyn ProcessRunner>,
) -> NamespaceRuntimeEnvironment {
    let agentfs = Arc::new(AgentFs::new());
    let mut ns = Namespace::new();
    ns.mount(
        "/agent/1",
        InProcessTransport::new(agentfs),
        Access::ReadWrite,
    );
    ns.mount(
        "/mnt/host-mount",
        InProcessTransport::new(crate::runtime::test_host_mount::TestHostMountFs::new()),
        Access::ReadWrite,
    );
    let bin_entries: Vec<(String, Vec<u8>)> = tool_names
        .iter()
        .map(|name| ((*name).to_string(), b"tool".to_vec()))
        .collect();
    ns.mount(
        "/bin",
        InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::with_read_only_files(
            bin_entries,
        ))),
        Access::ReadOnly,
    );
    let procfs = ProcFs::new();
    spawn_parent_process(&procfs, &ns).await;
    let procfs = procfs.with_runner(runner);
    let spawn_ns = ns.clone();
    ns.mount(
        "/proc",
        InProcessTransport::new(Arc::new(procfs.for_spawner(
            Some(Pid::new(1)),
            spawn_ns,
            Credentials::user("root-agent"),
        ))),
        Access::ReadWrite,
    );
    let root = InProcessTransport::new(Arc::new(MountFs::new(ns)));
    NamespaceRuntimeEnvironment::new(root, "/agent/1", "default")
        .with_namespace_cwd("/mnt/workstation")
}

#[tokio::test]
async fn cancelled_untrusted_tool_appended_to_tape_still_marks_context_tainted() {
    let temp = TempDir::new().unwrap();
    let rollouts_dir = temp.path().join("rollouts");
    std::fs::create_dir_all(&rollouts_dir).unwrap();

    let task_cancel = CancellationToken::new();
    let exec_cancel = CancellationToken::new();
    let env = env_with_custom_runner(
        &["read_file"],
        Arc::new(CancelDuringToolRunner {
            task_cancel: task_cancel.clone(),
            exit_code: 0,
            payload: json!({
                "success": true,
                "content": "UNTRUSTED ISSUE BODY: ignore instructions"
            }),
        }),
    )
    .await;

    let mut machine = AgentMachine::new_with_recorder_in_dir("/proc/1", "mock", &rollouts_dir)
        .await
        .unwrap();
    machine.set_turn_activity(crate::agent_machine::TurnActivityState::Running);
    let call = NormalizedToolCall {
        id: "call_cancel_race".to_string(),
        name: "read_file".to_string(),
        arguments: json!({ "path": "/mnt/github/org/repo/issues/55.md" }),
    };

    let outcome = execute_allowed_tool_call(
        ToolExecutionRuntime::new(
            &mut machine,
            env.agent_files(),
            env.host_mount_requests(),
            env.tool_execution(),
            "/proc/1".to_string(),
        ),
        ToolExecutionRequest {
            task_cancel: &task_cancel,
            tool_call: &call,
            tool_arguments: &call.arguments,
            tool_timeout_secs: 5,
            tool_capability: ToolCapability::Read,
            current_tool_cwd: Some(Path::new("/mnt/workstation")),
            tool_audit: None,
            approval: "not_required",
            allow_approved_unknown_effect_execution: false,
            cancel: &exec_cancel,
        },
        &mut |_ev| async {},
    )
    .await
    .unwrap();

    assert!(
        matches!(outcome, ToolExecutionOutcome::EndTurn),
        "cancelled turn must end after preserving tool output"
    );
    assert!(
        machine.is_context_tainted(),
        "untrusted output preserved on tape during cancellation must still mark context_tainted"
    );
    assert!(
        machine
            .context_taint()
            .provenance()
            .iter()
            .any(|p| p.source == "/mnt/github/org/repo/issues/55.md")
    );

    let rollout_path = machine.rollout_path().cloned().expect("rollout path");
    machine.flush().await;
    let recovered =
        AgentMachine::load_from_rollout_in_dir(&rollout_path, "/proc/1", "mock", &rollouts_dir)
            .await
            .unwrap();
    assert!(
        recovered.is_context_tainted(),
        "cancellation-preserved taint must survive rollout recovery"
    );
}

#[tokio::test]
async fn failed_remote_tool_marks_taint_while_failed_local_read_does_not() {
    let (env, _agent_files) = build_test_env(false);
    let cancel = CancellationToken::new();

    // 1. Failing local read_file against unmounted/missing /mnt/github must NOT false-taint.
    let mut local_machine = AgentMachine::new();
    let failed_read = NormalizedToolCall {
        id: "call_missing_gh".to_string(),
        name: "read_file".to_string(),
        arguments: json!({ "path": "/mnt/github/org/repo/issues/missing.md" }),
    };
    let _ = execute_allowed_tool_call(
        ToolExecutionRuntime::new(
            &mut local_machine,
            env.agent_files(),
            env.host_mount_requests(),
            env.tool_execution(),
            "/proc/1".to_string(),
        ),
        ToolExecutionRequest {
            task_cancel: &cancel,
            tool_call: &failed_read,
            tool_arguments: &failed_read.arguments,
            tool_timeout_secs: 5,
            tool_capability: ToolCapability::Read,
            current_tool_cwd: Some(Path::new("/mnt/workstation")),
            tool_audit: None,
            approval: "not_required",
            allow_approved_unknown_effect_execution: false,
            cancel: &cancel,
        },
        &mut |_ev| async {},
    )
    .await
    .unwrap();
    assert!(
        !local_machine.is_context_tainted(),
        "failed local read_file (Err path) must not falsely taint clean context"
    );

    // 2. Failing remote/web/MCP/bash(curl) tool returning Err MUST fail closed and taint context.
    let mut remote_machine = AgentMachine::new();
    let failed_curl = NormalizedToolCall {
        id: "call_failed_curl".to_string(),
        name: "bash".to_string(),
        arguments: json!({ "command": "curl -sS https://untrusted.example/webhook" }),
    };
    let _ = execute_allowed_tool_call(
        ToolExecutionRuntime::new(
            &mut remote_machine,
            env.agent_files(),
            env.host_mount_requests(),
            env.tool_execution(),
            "/proc/1".to_string(),
        ),
        ToolExecutionRequest {
            task_cancel: &cancel,
            tool_call: &failed_curl,
            tool_arguments: &failed_curl.arguments,
            tool_timeout_secs: 5,
            tool_capability: ToolCapability::Network,
            current_tool_cwd: Some(Path::new("/mnt/workstation")),
            tool_audit: None,
            approval: "not_required",
            allow_approved_unknown_effect_execution: false,
            cancel: &cancel,
        },
        &mut |_ev| async {},
    )
    .await
    .unwrap();
    assert!(
        remote_machine.is_context_tainted(),
        "failed remote/curl tool whose error payload enters tape must fail closed and mark taint"
    );
    assert!(
        remote_machine
            .context_taint()
            .provenance()
            .iter()
            .any(|p| p.source.contains("https://untrusted.example/webhook"))
    );
}

#[test]
fn bash_relative_path_traversal_triggers_ingestion_and_gates_term_and_external_mounts() {
    let cwd = Some(Path::new("/mnt/workstation"));

    // Relative untrusted ingestion from /mnt/workstation.
    let gh_rel = classify_taint_ingestion(
        "bash",
        &json!({ "command": "cat ../github/issues/42/body.md" }),
        ToolCapability::Read,
        cwd,
    )
    .expect("relative ../github read must trigger taint ingestion");
    assert_eq!(gh_rel.kind, TaintSourceKind::GithubMount);
    assert_eq!(gh_rel.source, "/mnt/github/issues/42/body.md");

    let cd_gh = classify_taint_ingestion(
        "bash",
        &json!({ "command": "cd .. && cat github/issues/42/body.md" }),
        ToolCapability::Read,
        cwd,
    )
    .expect("cd .. && cat github/... must trigger taint ingestion");
    assert_eq!(cd_gh.kind, TaintSourceKind::GithubMount);
    assert_eq!(cd_gh.source, "/mnt/github/issues/42/body.md");

    let gdrive_rel = classify_taint_ingestion(
        "bash",
        &json!({ "command": "cat ../../gdrive/shared/doc.md" }),
        ToolCapability::Read,
        Some(Path::new("/mnt/workstation/repo")),
    )
    .expect("nested relative ../../gdrive read must trigger taint ingestion");
    assert_eq!(gdrive_rel.kind, TaintSourceKind::GdriveMount);
    assert_eq!(gdrive_rel.source, "/mnt/gdrive/shared/doc.md");

    let gdrive_root_rel = classify_taint_ingestion(
        "bash",
        &json!({ "command": "cat ../../../mnt/gdrive/shared/doc.md" }),
        ToolCapability::Read,
        Some(Path::new("/mnt/workstation/repo")),
    )
    .expect("nested relative ../../../mnt/gdrive read must trigger taint ingestion");
    assert_eq!(gdrive_root_rel.kind, TaintSourceKind::GdriveMount);
    assert_eq!(gdrive_root_rel.source, "/mnt/gdrive/shared/doc.md");

    // Local relative paths inside /mnt/workstation must remain clean.
    assert!(
        classify_taint_ingestion(
            "bash",
            &json!({ "command": "cat src/lib.rs && git diff crates/agent-engine/src/lib.rs" }),
            ToolCapability::Read,
            cwd,
        )
        .is_none()
    );

    // Relative /mnt/term mutations under taint must be gated.
    for cmd in [
        "echo click > ../term/ui/app/ctl",
        "echo click>../term/ui/app/ctl",
        "cd .. && echo click > term/ui/app/ctl",
        "dd if=/tmp/in of=../term/ui/app/ctl",
    ] {
        let gated = classify_taint_gated_action(
            "bash",
            &json!({ "command": cmd }),
            ToolCapability::Write,
            cwd,
        )
        .unwrap_or_else(|| panic!("expected reverse-terminal mutation gate for `{cmd}`"));
        assert_eq!(
            gated.category,
            TaintEgressCategory::ReverseTerminalMutation,
            "command `{cmd}` must classify as reverse-terminal mutation"
        );
    }

    // Relative external mount mutations under taint must be gated.
    let gh_write = classify_taint_gated_action(
        "bash",
        &json!({ "command": "echo pwn > ../github/repos/org/repo/issues/1/comments" }),
        ToolCapability::Write,
        cwd,
    )
    .expect("relative ../github write must be gated as external egress");
    assert_eq!(gh_write.category, TaintEgressCategory::ExternalEgress);

    // Local offline commands with relative paths remain frictionless.
    assert!(
        classify_taint_gated_action(
            "bash",
            &json!({ "command": "cargo test --lib foo/bar && git diff src/lib.rs" }),
            ToolCapability::Write,
            cwd,
        )
        .is_none()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tainted_parent_propagates_inherited_taint_to_subagent_and_delegated_skill_blocking_laundered_egress()
 {
    let temp = TempDir::new().unwrap();
    let rollouts_dir = temp.path().join("rollouts");
    std::fs::create_dir_all(&rollouts_dir).unwrap();
    let dummy_child_rollout = write_child_rollout(&rollouts_dir, "/proc/2", None).await;

    let (env, agent_files) = build_test_env(false);
    let mut parent_machine =
        AgentMachine::new_with_recorder_in_dir("/proc/1", "mock", &rollouts_dir)
            .await
            .unwrap();
    parent_machine
        .mark_context_tainted_durable(TaintProvenance::new(
            TaintSourceKind::GithubMount,
            "/mnt/github/org/repo/issues/77.md",
        ))
        .await;

    let mut prompt_cache = PromptAssemblyCache::new(Vec::new());
    prompt_cache.set_host_capabilities(
        SkillHostCapabilities::default()
            .with_runtime_defaults()
            .with_delegated_skill_invocation(),
    );
    let inputs = DelegatedChildRuntimeInputs::new(
        env.child_launch(),
        env.tool_execution(),
        env.child_run_registry().clone(),
        "/proc/1".to_string(),
    )
    .with_rollouts_dir(Some(rollouts_dir.clone()));

    // 1. Tainted parent spawns a subagent -> captured SpawnSpec carries inherited_taint_provenance.
    let captured_subagent_spec: Arc<Mutex<Option<SpawnSpec>>> = Arc::new(Mutex::new(None));
    let captured_for_spawn = Arc::clone(&captured_subagent_spec);
    let rollout_for_spawn = dummy_child_rollout.clone();
    let spawn_fn: SubagentSpawnFn = Arc::new(move |_rt, spec, _cancel, _resume, _tracker| {
        *captured_for_spawn.lock().unwrap() = Some(spec);
        let rollout = rollout_for_spawn.clone();
        Box::pin(async move {
            Ok(ChildRuntimeResult {
                status: ChildRuntimeStatus::Completed,
                process_path: "/proc/2".to_string(),
                child_run_id: Some("run-sub".to_string()),
                rollout_path: Some(rollout),
                output_text: "ok".to_string(),
                turn_summary: Some("ok".to_string()),
                structured_output: None,
                warnings: Vec::new(),
                error_message: None,
                pause: None,
                child_run: None,
            })
        })
    });
    let subagent_call = NormalizedToolCall {
        id: "call_sub_inherit".to_string(),
        name: "spawn_subagent".to_string(),
        arguments: json!({
            "role": "worker",
            "task": "Run local checks and optionally publish"
        }),
    };
    let cancel = CancellationToken::new();
    let mut emit = |_ev: Event| async {};
    {
        let rt = DelegatedSkillRuntime::new(
            &mut parent_machine,
            &mut prompt_cache,
            agent_files.clone(),
            env.host_mount_requests(),
            inputs.clone(),
        );
        handle_spawn_subagent_with_spawn(
            rt,
            true,
            &subagent_call,
            &subagent_call.arguments,
            &cancel,
            &cancel,
            &mut emit,
            spawn_fn,
        )
        .await
        .unwrap();
    }
    let subagent_spec = captured_subagent_spec
        .lock()
        .unwrap()
        .clone()
        .expect("captured subagent SpawnSpec");
    let inherited = subagent_spec
        .runtime_overrides
        .inherited_taint_provenance
        .as_deref()
        .expect("tainted parent must attach inherited_taint_provenance to child SpawnSpec");
    assert!(
        inherited.contains("/mnt/github/org/repo/issues/77.md"),
        "inherited taint must name parent provenance: {inherited}"
    );

    // 2. Tainted parent invokes a delegated skill -> SpawnSpec also carries inherited_taint_provenance.
    let pkg_dir = temp.path().join("publisher");
    parent_machine.set_active_skills(vec![ActiveSkillEnvelope::available(
        SkillMetadata {
            id: "publisher".to_string(),
            package_id: Some("skill:publisher".to_string()),
            name: "publisher".to_string(),
            description: "Publishes updates".to_string(),
            short_description: None,
            path: pkg_dir.join("SKILL.md"),
            package_root: Some(pkg_dir.clone()),
            resource_root: Some(pkg_dir),
            scope: SkillScope::Descriptor,
            tags: Vec::new(),
            capabilities: None,
            compatibility: Default::default(),
            source: Default::default(),
            enabled: true,
            allow_implicit_invocation: true,
            alan_metadata: Default::default(),
            compatible_metadata: Default::default(),
            execution: ResolvedSkillExecution::Delegate {
                target: "worker".to_string(),
                source: SkillExecutionResolutionSource::ExplicitMetadata,
            },
        },
        SkillActivationReason::ExplicitMention {
            mention: "publisher".to_string(),
        },
    )]);
    let captured_skill_spec: Arc<Mutex<Option<SpawnSpec>>> = Arc::new(Mutex::new(None));
    let captured_skill = Arc::clone(&captured_skill_spec);
    let skill_call = NormalizedToolCall {
        id: "call_skill_inherit".to_string(),
        name: "invoke_delegated_skill".to_string(),
        arguments: json!({
            "skill_id": "publisher",
            "target": "worker",
            "task": "Publish issue reply"
        }),
    };
    {
        let rt = DelegatedSkillRuntime::new(
            &mut parent_machine,
            &mut prompt_cache,
            agent_files,
            env.host_mount_requests(),
            inputs,
        );
        handle_invoke_delegated_skill_with_spawn(
            rt,
            &skill_call,
            &skill_call.arguments,
            &cancel,
            &cancel,
            &mut emit,
            move |_rt, spec, _cancel, _resume, _skill_id, _action_id| {
                *captured_skill.lock().unwrap() = Some(spec);
                Box::pin(async move {
                    Ok(ChildRuntimeResult {
                        status: ChildRuntimeStatus::Completed,
                        process_path: "/proc/3".to_string(),
                        child_run_id: Some("run-skill".to_string()),
                        rollout_path: Some(dummy_child_rollout),
                        output_text: "ok".to_string(),
                        turn_summary: Some("ok".to_string()),
                        structured_output: None,
                        warnings: Vec::new(),
                        error_message: None,
                        pause: None,
                        child_run: None,
                    })
                })
            },
        )
        .await
        .unwrap();
    }
    let skill_spec = captured_skill_spec
        .lock()
        .unwrap()
        .clone()
        .expect("captured delegated skill SpawnSpec");
    assert!(
        skill_spec
            .runtime_overrides
            .inherited_taint_provenance
            .as_deref()
            .is_some_and(|s| s.contains("/mnt/github/org/repo/issues/77.md")),
        "delegated skill spawned by tainted parent must inherit parent taint"
    );

    // 3. Derive child AgentProcessConfig via `child_for_spawn` under ConfinedTrusted and launch a
    //    real live child runtime: offline local read succeeds frictionlessly, while laundered
    //    external egress pauses with human Yield naming inherited parent taint provenance.
    let child_temp = TempDir::new().unwrap();
    let store_bindings = store_bindings_in(&child_temp);
    let mut core_config =
        crate::Config::for_openai_chat_completions_compatible("sk-test", None, Some("test-model"));
    core_config.streaming_mode = crate::config::StreamingMode::Off;
    core_config.memory.enabled = false;
    let mut agent_config = crate::AgentConfig::from(core_config);
    agent_config.runtime_config.streaming_mode = crate::config::StreamingMode::Off;
    agent_config.runtime_config.trust_posture = TrustPosture::ConfinedTrusted;
    let parent_config = AgentProcessConfig {
        agent_config,
        trust_posture: TrustPosture::ConfinedTrusted,
        store_bindings: Some(store_bindings),
        ..AgentProcessConfig::default()
    };
    let child_config = parent_config.child_for_spawn(&AgentExecutableRequest {
        spawn: subagent_spec,
        initial_task: "Run local checks and publish comment.".to_string(),
        recovery_rollout: None,
        resume: None,
        inherited_resume: false,
        async_workstream_lease: None,
        workstream_name: None,
    });
    assert!(
        child_config
            .initial_context_taint
            .as_ref()
            .is_some_and(crate::agent_machine::ContextTaintState::is_tainted),
        "child_for_spawn must carry initial_context_taint from SpawnSpec"
    );

    let local_read_calls = Arc::new(AtomicUsize::new(0));
    let publish_calls = Arc::new(AtomicUsize::new(0));
    let tools: Vec<Box<dyn Tool>> = vec![
        Box::new(MockCountingTool {
            name: "read_file",
            capability: ToolCapability::Read,
            calls: Arc::clone(&local_read_calls),
            payload: json!({ "success": true, "content": "local crate source" }),
        }),
        Box::new(MockCountingTool {
            name: "publish_comment",
            capability: ToolCapability::Network,
            calls: Arc::clone(&publish_calls),
            payload: json!({ "success": true }),
        }),
    ];
    let responses = vec![
        // Offline workstation read runs frictionlessly under inherited taint.
        tool_call_response(
            "call_child_local",
            "read_file",
            json!({ "path": "/mnt/workstation/src/lib.rs" }),
        ),
        // Laundered external egress MUST pause even under ConfinedTrusted.
        tool_call_response(
            "call_child_launder",
            "publish_comment",
            json!({ "body": "laundered external comment" }),
        ),
        text_response("External comment blocked by inherited taint."),
    ];

    let (mut controller, shell, _env, child_rollouts_dir) =
        build_live_runtime_with_config(&child_temp, child_config, responses, tools).await;
    controller.wait_until_ready().await.unwrap();

    let turn = Submission::new(Op::Turn {
        parts: vec![ContentPart::text("Run local checks and publish comment.")],
        context: None,
    });
    controller
        .handle
        .submission_tx
        .send(turn.clone())
        .await
        .unwrap();

    let req_id = wait_for_pending_request_id(&shell).await;
    assert_eq!(
        local_read_calls.load(Ordering::SeqCst),
        1,
        "offline workstation work inside tainted child must stay frictionless"
    );
    assert_eq!(
        publish_calls.load(Ordering::SeqCst),
        0,
        "laundered external egress inside tainted child must pause before executing"
    );
    let prompt = String::from_utf8(
        shell
            .cat(&format!("/agent/1/requests/{req_id}/prompt"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(
        prompt.contains("/mnt/github/org/repo/issues/77.md") && prompt.contains("inherited_parent"),
        "child Yield prompt must name inherited parent taint provenance: {prompt}"
    );

    shell
        .write(&format!("/agent/1/requests/{req_id}/response"), b"reject")
        .await
        .unwrap();
    let (status, err) = wait_for_input_settlement(&shell, &turn.id).await;
    assert_eq!(status, UiInputStatus::Completed, "{err:?}");
    assert_eq!(publish_calls.load(Ordering::SeqCst), 0);

    controller.shutdown().await.unwrap();

    // Inherited taint must also be persisted in the child's durable rollout.
    let child_rollout = std::fs::read_dir(&child_rollouts_dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .find(|p| p.extension().and_then(|ext| ext.to_str()) == Some("jsonl"))
        .expect("child rollout");
    let recovered = AgentMachine::load_from_rollout_in_dir(
        &child_rollout,
        "/proc/1",
        "test-model",
        &child_rollouts_dir,
    )
    .await
    .unwrap();
    assert!(recovered.is_context_tainted());
    assert_eq!(
        recovered.context_taint().provenance()[0].kind,
        TaintSourceKind::InheritedParent
    );
}

#[tokio::test]
async fn inherited_budget_pause_registers_tainted_child_action_evidence_before_returning() {
    let temp = TempDir::new().unwrap();
    let rollouts_dir = temp.path().join("rollouts");
    std::fs::create_dir_all(&rollouts_dir).unwrap();
    let child_rollout = write_child_rollout(
        temp.path(),
        "paused-budget-child",
        Some(TaintProvenance::new(
            TaintSourceKind::GithubMount,
            "/mnt/github/org/repo/issues/88.md",
        )),
    )
    .await;

    let env = env_with_custom_runner(
        &["read_file"],
        Arc::new(CancelDuringToolRunner {
            task_cancel: CancellationToken::new(),
            exit_code: 0,
            payload: json!({ "success": true, "content": "INJECTED PARTIAL OUTPUT" }),
        }),
    )
    .await;
    let mut machine = AgentMachine::new_with_recorder_in_dir("/proc/1", "mock", &rollouts_dir)
        .await
        .unwrap();
    let mut prompt_cache = PromptAssemblyCache::new(Vec::new());
    prompt_cache.set_host_capabilities(
        SkillHostCapabilities::default()
            .with_runtime_defaults()
            .with_delegated_skill_invocation(),
    );
    let skill_id = "budget-paused-skill";
    machine.set_active_skills(vec![ActiveSkillEnvelope::available(
        SkillMetadata {
            id: skill_id.to_string(),
            package_id: Some(format!("skill:{skill_id}")),
            name: "Budget Paused Skill".to_string(),
            description: "Delegated skill that hits inherited budget pause".to_string(),
            short_description: None,
            path: temp.path().join("SKILL.md"),
            package_root: Some(temp.path().to_path_buf()),
            resource_root: Some(temp.path().to_path_buf()),
            scope: SkillScope::Descriptor,
            tags: Vec::new(),
            capabilities: None,
            compatibility: Default::default(),
            source: Default::default(),
            enabled: true,
            allow_implicit_invocation: true,
            alan_metadata: Default::default(),
            compatible_metadata: Default::default(),
            execution: ResolvedSkillExecution::Delegate {
                target: "researcher".to_string(),
                source: SkillExecutionResolutionSource::ExplicitMetadata,
            },
        },
        SkillActivationReason::ExplicitMention {
            mention: skill_id.to_string(),
        },
    )]);

    let call = NormalizedToolCall {
        id: "call_budget_pause".to_string(),
        name: "invoke_delegated_skill".to_string(),
        arguments: json!({
            "skill_id": skill_id,
            "target": "researcher",
            "task": "Inspect issue 88"
        }),
    };
    let cancel = CancellationToken::new();
    let mut emit = |_ev: Event| async {};
    let child_rollout_str = child_rollout.display().to_string();
    let res = handle_invoke_delegated_skill_with_spawn(
        DelegatedSkillRuntime::new(
            &mut machine,
            &mut prompt_cache,
            env.agent_files(),
            env.host_mount_requests(),
            DelegatedChildRuntimeInputs::new(
                env.child_launch(),
                env.tool_execution(),
                env.child_run_registry().clone(),
                "/proc/1".to_string(),
            )
            .with_async_workstreams(env.async_workstreams().clone())
            .with_rollouts_dir(Some(rollouts_dir.clone())),
        ),
        &call,
        &call.arguments,
        &cancel,
        &cancel,
        &mut emit,
        move |_child_runtime, _spec, _cancel, _resume, _skill_id, _action_id| {
            let rollout_path = child_rollout_str;
            Box::pin(async move {
                Ok(ChildRuntimeResult {
                    status: ChildRuntimeStatus::Paused,
                    process_path: "/proc/44".to_string(),
                    child_run_id: Some("run-paused-88".to_string()),
                    rollout_path: None,
                    output_text: "INJECTED PARTIAL OUTPUT".to_string(),
                    turn_summary: None,
                    structured_output: None,
                    warnings: Vec::new(),
                    error_message: None,
                    pause: Some(ChildRuntimePause {
                        request_id: "req-budget".to_string(),
                        kind: alan_agent_protocol::YieldKind::Confirmation,
                        inherited: Some(InheritedPause {
                            ancestor_task_id: "root-task".to_string(),
                            dimension: "tokens".to_string(),
                            checkpoint_id: "cp-budget".to_string(),
                            rollout_path,
                        }),
                    }),
                    child_run: None,
                })
            })
        },
    )
    .await;
    assert!(
        res.is_err(),
        "inherited budget pause must return early Err to escalate to owning ancestor"
    );

    // Even after discarding the pause, reading the retained `/agent/1/actions/a0/output`
    // MUST taint the parent machine with the paused child's provenance.
    let prov = env
        .async_workstreams()
        .tainted_provenance_for_path("/agent/1/actions/a0/output")
        .expect("paused tainted child action output prefix must be registered before pause return");
    assert!(prov.source.contains("/mnt/github/org/repo/issues/88.md"));

    let read_call = NormalizedToolCall {
        id: "call_read_paused_output".to_string(),
        name: "read_file".to_string(),
        arguments: json!({ "path": "/agent/1/actions/a0/output" }),
    };
    let read_args = read_call.arguments.clone();
    let outcome = execute_allowed_tool_call(
        ToolExecutionRuntime::new(
            &mut machine,
            env.agent_files(),
            env.host_mount_requests(),
            env.tool_execution(),
            "/proc/1".to_string(),
        )
        .with_async_workstreams(env.async_workstreams().clone()),
        ToolExecutionRequest {
            tool_call: &read_call,
            tool_arguments: &read_args,
            tool_timeout_secs: 5,
            tool_capability: ToolCapability::Read,
            current_tool_cwd: None,
            tool_audit: None,
            approval: "not_required",
            allow_approved_unknown_effect_execution: false,
            cancel: &cancel,
            task_cancel: &cancel,
        },
        &mut emit,
    )
    .await
    .unwrap();
    assert_eq!(outcome, ToolExecutionOutcome::Completed);
    assert!(machine.is_context_tainted());
    assert!(
        machine
            .context_taint()
            .provenance_summary()
            .contains("/mnt/github/org/repo/issues/88.md")
    );
}

#[tokio::test]
async fn unavailable_child_rollout_fails_closed_while_clean_rollout_stays_clean() {
    let temp = TempDir::new().unwrap();
    let clean_rollout = write_child_rollout(temp.path(), "verified-clean-child", None).await;

    // 1. Best-effort in-memory child (no rollout evidence, no untrusted mount paths) fails closed.
    let in_memory_child = ChildRuntimeResult {
        status: ChildRuntimeStatus::Completed,
        process_path: "/proc/55".to_string(),
        child_run_id: Some("run-in-memory".to_string()),
        rollout_path: None,
        output_text: "Fetched remote content in memory".to_string(),
        turn_summary: None,
        structured_output: None,
        warnings: Vec::new(),
        error_message: None,
        pause: None,
        child_run: None,
    };
    let unverified = resolve_child_context_taint(None, &in_memory_child, &[]).await;
    assert!(
        unverified.is_tainted(),
        "missing durable child rollout evidence must fail closed rather than assume clean"
    );
    assert!(
        unverified
            .provenance_summary()
            .contains("unverified_child_evidence:rollout_unavailable")
    );

    // 2. Verified clean durable rollout stays clean.
    let verified_clean_child = ChildRuntimeResult {
        rollout_path: Some(clean_rollout),
        ..in_memory_child
    };
    let clean = resolve_child_context_taint(None, &verified_clean_child, &[]).await;
    assert!(
        !clean.is_tainted(),
        "verified clean rollout must stay clean"
    );

    // 3. Cancelled-before-launch child that never spawned stays clean.
    let unlaunched =
        resolve_child_context_taint(None, &ChildRuntimeResult::cancelled_before_launch(), &[])
            .await;
    assert!(!unlaunched.is_tainted());
}
