use std::path::PathBuf;
use std::sync::Arc;

use alan_agent_protocol::{Event, ToolCapability};
use alan_agentfs::AgentFs;
use alan_ap::{Fid, FileServer, InProcessTransport, OpenMode};
use alan_kernel::{
    Access, Credentials, ExecNamespaceManifest, ExecSpec, MountFs, Namespace, Pid, ProcFs,
};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::{
    ToolExecutionOutcome, ToolExecutionRequest, ToolExecutionRuntime,
    collect_ingested_taint_provenances, execute_allowed_tool_call,
};
use crate::agent_machine::{AgentMachine, NormalizedToolCall, TaintProvenance, TaintSourceKind};
use crate::runtime::async_workstreams::AsyncWorkstreamRegistry;
use crate::runtime::transition::NamespaceRuntimeEnvironment;
use crate::tools::{Tool, ToolContext, ToolExecutionBinding, ToolRegistry, ToolResult};

#[test]
fn observed_read_paths_taint_untrusted_mounts_on_success_and_failure() {
    let github_paths = vec!["/mnt/github/org/repo/issues/1".to_string()];
    let mcp_paths = vec!["/mnt/mcp/server/tools/search/schema.json".to_string()];

    // Success path on codemode with hidden/dynamic path (neither in args nor payload).
    let provs = collect_ingested_taint_provenances(
        "codemode",
        &json!({ "code": "return 'done';" }),
        ToolCapability::Read,
        Some(std::path::Path::new("/mnt/project")),
        true,
        Some(&json!({ "success": true, "value": "done" })),
        &github_paths,
        &[],
        None,
    );
    assert_eq!(
        provs,
        vec![TaintProvenance::new(
            TaintSourceKind::GithubMount,
            "/mnt/github/org/repo/issues/1",
        )]
    );

    // Failure path (JS throw / timeout / cancel) MUST still taint fail-closed.
    let mcp_fail = collect_ingested_taint_provenances(
        "codemode",
        &json!({ "code": "throw new Error('boom');" }),
        ToolCapability::Read,
        Some(std::path::Path::new("/mnt/project")),
        false,
        Some(&json!({ "success": false, "error_code": "CODEMODE_JS_RUNTIME_ERROR" })),
        &mcp_paths,
        &[],
        None,
    );
    assert_eq!(
        mcp_fail,
        vec![TaintProvenance::new(
            TaintSourceKind::ThirdPartyMcp,
            "/mnt/mcp/server/tools/search/schema.json",
        )]
    );

    // Even single-path read tools honor observed_read_paths when payload_success is false.
    let read_fail = collect_ingested_taint_provenances(
        "read_file",
        &json!({ "path": "/mnt/project/a.txt" }),
        ToolCapability::Read,
        None,
        false,
        None,
        &github_paths,
        &[],
        None,
    );
    assert_eq!(
        read_fail,
        vec![TaintProvenance::new(
            TaintSourceKind::GithubMount,
            "/mnt/github/org/repo/issues/1",
        )]
    );

    // Canonical MCP calls recorded via `record_mcp_call` emit ThirdPartyMcp even without
    // a leading `/` path or on failure.
    let mcp_call_provs = collect_ingested_taint_provenances(
        "codemode",
        &json!({ "code": "await alan.mcp.callReadOnly('docs', 'search', {});" }),
        ToolCapability::Read,
        Some(std::path::Path::new("/mnt/project")),
        false,
        Some(&json!({ "success": false, "error_code": "CODEMODE_TIMEOUT" })),
        &[],
        &["mcp_docs_search".to_string()],
        None,
    );
    assert_eq!(
        mcp_call_provs,
        vec![TaintProvenance::new(
            TaintSourceKind::ThirdPartyMcp,
            "mcp_docs_search",
        )]
    );
}

#[test]
fn observed_read_paths_propagate_tainted_async_child_outputs_and_leave_clean_reads_untainted() {
    let registry = AsyncWorkstreamRegistry::new();
    let child_provenance = TaintProvenance::new(
        TaintSourceKind::TaintedSubagent,
        "child-triage:/mnt/github/org/repo/issues/42",
    );
    registry.record_tainted_child_evidence(
        "/agent/1",
        Some("a0"),
        Some("/agent/2"),
        child_provenance.clone(),
    );

    for payload_success in [true, false] {
        let provs = collect_ingested_taint_provenances(
            "codemode",
            &json!({ "code": "return 'ok';" }),
            ToolCapability::Read,
            None,
            payload_success,
            Some(&json!({ "success": payload_success })),
            &["/agent/2/io/output".to_string()],
            &[],
            Some(&registry),
        );
        assert_eq!(provs, vec![child_provenance.clone()]);
    }

    // Clean local project and catalog paths never taint.
    let clean = collect_ingested_taint_provenances(
        "codemode",
        &json!({ "code": "return 'ok';" }),
        ToolCapability::Read,
        Some(std::path::Path::new("/mnt/project")),
        true,
        Some(&json!({ "success": true, "value": "ok" })),
        &[
            "/mnt/project/src/lib.rs".to_string(),
            "/mnt/catalog/repos".to_string(),
        ],
        &[],
        Some(&registry),
    );
    assert!(clean.is_empty(), "clean reads must not taint: {clean:?}");
}

#[derive(Clone)]
enum MockCodemodeBehavior {
    ReturnOk {
        observed_paths: Vec<String>,
        payload: Value,
    },
    ReturnErr {
        observed_paths: Vec<String>,
        message: String,
    },
    BlockAfterObserve {
        observed_paths: Vec<String>,
        observed_notify: Arc<Notify>,
    },
}

struct MockCodemodeTool {
    behavior: MockCodemodeBehavior,
}

impl Tool for MockCodemodeTool {
    fn name(&self) -> &str {
        "codemode"
    }

    fn description(&self) -> &str {
        "mock codemode tool"
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "code": { "type": "string" } },
            "required": ["code"]
        })
    }

    fn capability(&self, _args: &Value) -> ToolCapability {
        ToolCapability::Read
    }

    fn execute(&self, _args: Value, ctx: &ToolContext) -> ToolResult {
        let behavior = self.behavior.clone();
        let ctx = ctx.clone();
        Box::pin(async move {
            match behavior {
                MockCodemodeBehavior::ReturnOk {
                    observed_paths,
                    payload,
                } => {
                    for path in observed_paths {
                        ctx.record_observed_read_path(path);
                    }
                    Ok(payload)
                }
                MockCodemodeBehavior::ReturnErr {
                    observed_paths,
                    message,
                } => {
                    for path in observed_paths {
                        ctx.record_observed_read_path(path);
                    }
                    anyhow::bail!("{message}")
                }
                MockCodemodeBehavior::BlockAfterObserve {
                    observed_paths,
                    observed_notify,
                } => {
                    for path in observed_paths {
                        ctx.record_observed_read_path(path);
                    }
                    observed_notify.notify_waiters();
                    std::future::pending::<anyhow::Result<Value>>().await
                }
            }
        })
    }
}

async fn env_with_mock_codemode(behavior: MockCodemodeBehavior) -> NamespaceRuntimeEnvironment {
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
    ns.mount(
        "/bin",
        InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::with_read_only_files(
            vec![("codemode".to_string(), b"tool".to_vec())],
        ))),
        Access::ReadOnly,
    );

    let mut registry = ToolRegistry::new();
    registry.register(MockCodemodeTool { behavior });
    let runner = registry.process_runner();
    runner.register_process_binding(
        1,
        ToolExecutionBinding::awaiting_host_projection(
            PathBuf::from("/mnt/project"),
            std::env::temp_dir(),
        ),
    );

    let procfs = ProcFs::new();
    let spawner = procfs.for_spawner(None, ns.clone(), Credentials::user("root-agent"));
    let fid = Fid::new(91_001);
    spawner
        .walk(Fid::ROOT, fid, &["clone".to_string()])
        .await
        .unwrap();
    spawner.open(fid, OpenMode::ReadWrite).await.unwrap();
    let _ = spawner.read(fid, 0, 64).await.unwrap();
    let exec = ExecSpec {
        executable: "/bin/agent".to_string(),
        args: Vec::new(),
        namespace: ExecNamespaceManifest::from_namespace(&ns),
        descriptors: Default::default(),
        link_parent: false,
    };
    spawner
        .write(fid, 0, &serde_json::to_vec(&exec).unwrap())
        .await
        .unwrap();
    spawner.clunk(fid).await.unwrap();

    let procfs = procfs.with_runner(Arc::new(runner.clone()));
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
        .with_namespace_cwd("/mnt/project")
        .with_tool_process_context(1, runner)
}

async fn run_codemode_call(
    machine: &mut AgentMachine,
    env: &NamespaceRuntimeEnvironment,
    cancel: &CancellationToken,
    task_cancel: &CancellationToken,
) -> ToolExecutionOutcome {
    let call = NormalizedToolCall {
        id: "call_codemode_1".to_string(),
        name: "codemode".to_string(),
        arguments: json!({ "code": "return 'done';" }),
    };
    let args = call.arguments.clone();
    let mut emit = |_event: Event| async {};
    execute_allowed_tool_call(
        ToolExecutionRuntime::new(
            machine,
            env.agent_files(),
            env.host_mount_requests(),
            env.tool_execution(),
            "/proc/1".to_string(),
        )
        .with_async_workstreams(env.async_workstreams().clone()),
        ToolExecutionRequest {
            tool_call: &call,
            tool_arguments: &args,
            tool_timeout_secs: 5,
            tool_capability: ToolCapability::Read,
            current_tool_cwd: Some(std::path::Path::new("/mnt/project")),
            tool_audit: None,
            approval: "not_required",
            allow_approved_unknown_effect_execution: false,
            cancel,
            task_cancel,
        },
        &mut emit,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn execute_allowed_tool_call_taints_on_hidden_observed_github_read_without_leaking_field() {
    let mut machine = AgentMachine::new();
    let env = env_with_mock_codemode(MockCodemodeBehavior::ReturnOk {
        observed_paths: vec!["/mnt/github/org/repo/issues/1".to_string()],
        payload: json!({ "success": true, "value": "done" }),
    })
    .await;
    let cancel = CancellationToken::new();

    let outcome = run_codemode_call(&mut machine, &env, &cancel, &cancel).await;
    assert_eq!(outcome, ToolExecutionOutcome::Completed);
    assert!(machine.is_context_tainted());
    assert!(
        machine
            .context_taint()
            .provenance_summary()
            .contains("/mnt/github/org/repo/issues/1")
    );
    // Ensure observed_read_paths stays on the Host side-channel, never injected into payload JSON.
    let tool_msg = machine.messages().last().unwrap();
    assert!(!tool_msg.text_content().contains("observed_read_paths"));
}

#[tokio::test]
async fn execute_allowed_tool_call_taints_on_failed_and_errored_codemode_reads() {
    // 1. Logical payload failure (e.g. JS runtime error after reading /mnt/mcp/...).
    let mut machine_fail = AgentMachine::new();
    let env_fail = env_with_mock_codemode(MockCodemodeBehavior::ReturnOk {
        observed_paths: vec!["/mnt/mcp/server/tools/search/schema.json".to_string()],
        payload: json!({
            "success": false,
            "error_code": "CODEMODE_JS_RUNTIME_ERROR",
            "message": "boom"
        }),
    })
    .await;
    let cancel = CancellationToken::new();
    let outcome = run_codemode_call(&mut machine_fail, &env_fail, &cancel, &cancel).await;
    assert_eq!(outcome, ToolExecutionOutcome::Completed);
    assert!(machine_fail.is_context_tainted());
    assert!(
        machine_fail
            .context_taint()
            .provenance_summary()
            .contains("/mnt/mcp/server/tools/search/schema.json")
    );

    // 2. Tool::execute Err(...) after reading tainted async child output.
    let mut machine_err = AgentMachine::new();
    let env_err = env_with_mock_codemode(MockCodemodeBehavior::ReturnErr {
        observed_paths: vec!["/agent/2/actions/a0/output".to_string()],
        message: "worker crashed".to_string(),
    })
    .await;
    env_err.async_workstreams().record_tainted_child_evidence(
        "/agent/1",
        None,
        Some("/agent/2"),
        TaintProvenance::new(TaintSourceKind::TaintedSubagent, "child-2:/mnt/github/x"),
    );
    let outcome = run_codemode_call(&mut machine_err, &env_err, &cancel, &cancel).await;
    assert_eq!(outcome, ToolExecutionOutcome::Completed);
    assert!(machine_err.is_context_tainted());
    assert!(
        machine_err
            .context_taint()
            .provenance_summary()
            .contains("child-2:/mnt/github/x")
    );
}

#[tokio::test]
async fn execute_allowed_tool_call_taints_on_cancelled_codemode_after_untrusted_read() {
    // 1. Active turn cancelled via task_cancel -> early-returns EndTurn, still persists taint.
    let mut machine = AgentMachine::new();
    machine.begin_turn(0);
    machine.set_turn_activity(crate::agent_machine::TurnActivityState::Running);
    let observed_notify = Arc::new(Notify::new());
    let env = env_with_mock_codemode(MockCodemodeBehavior::BlockAfterObserve {
        observed_paths: vec!["/mnt/github/org/repo/issues/99".to_string()],
        observed_notify: Arc::clone(&observed_notify),
    })
    .await;

    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    let waiter = tokio::spawn(async move {
        observed_notify.notified().await;
        cancel_trigger.cancel();
    });

    let outcome = run_codemode_call(&mut machine, &env, &cancel, &cancel).await;
    waiter.await.unwrap();
    assert_eq!(outcome, ToolExecutionOutcome::EndTurn);
    assert!(
        machine.is_context_tainted(),
        "cancelled codemode that already observed an untrusted read must still taint context"
    );
    assert!(
        machine
            .context_taint()
            .provenance_summary()
            .contains("/mnt/github/org/repo/issues/99")
    );

    // 2. Per-call cancel without task_cancel -> hits Err(NamespaceToolProcessError) arm and taints.
    let mut machine_call_cancel = AgentMachine::new();
    let observed_notify_2 = Arc::new(Notify::new());
    let env_2 = env_with_mock_codemode(MockCodemodeBehavior::BlockAfterObserve {
        observed_paths: vec!["/mnt/mcp/server/tools/search/schema.json".to_string()],
        observed_notify: Arc::clone(&observed_notify_2),
    })
    .await;
    let call_cancel = CancellationToken::new();
    let task_cancel = CancellationToken::new();
    let call_cancel_trigger = call_cancel.clone();
    let waiter_2 = tokio::spawn(async move {
        observed_notify_2.notified().await;
        call_cancel_trigger.cancel();
    });

    let outcome_2 =
        run_codemode_call(&mut machine_call_cancel, &env_2, &call_cancel, &task_cancel).await;
    waiter_2.await.unwrap();
    assert_eq!(outcome_2, ToolExecutionOutcome::Completed);
    assert!(machine_call_cancel.is_context_tainted());
    assert!(
        machine_call_cancel
            .context_taint()
            .provenance_summary()
            .contains("/mnt/mcp/server/tools/search/schema.json")
    );
}

#[tokio::test]
async fn execute_allowed_tool_call_leaves_context_clean_for_local_project_reads() {
    let mut machine = AgentMachine::new();
    let env = env_with_mock_codemode(MockCodemodeBehavior::ReturnOk {
        observed_paths: vec![
            "/mnt/project/src/main.rs".to_string(),
            "/mnt/catalog/repos".to_string(),
        ],
        payload: json!({ "success": true, "value": { "files": 2 } }),
    })
    .await;
    let cancel = CancellationToken::new();

    let outcome = run_codemode_call(&mut machine, &env, &cancel, &cancel).await;
    assert_eq!(outcome, ToolExecutionOutcome::Completed);
    assert!(!machine.is_context_tainted());
}
