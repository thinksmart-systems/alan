#![cfg(feature = "codemode")]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use alan_agent_engine::Config;
use alan_agent_engine::tools::alan_ap::InProcessTransport;
use alan_agent_engine::tools::{
    CodemodeDecisionError, CodemodeDecisionOutcome, CodemodeDecisionPort, CodemodeMcpError,
    CodemodeMcpReadOnlyPort, Tool, ToolCapability, ToolContext, ToolExecutionBinding,
    ToolExecutionObservations,
};
use alan_kernel::{MountFs, Namespace};
use alan_tools::codemode::{CodemodeErrorCode, CodemodeLimits, CodemodeTool};
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

fn worker_tool() -> CodemodeTool {
    CodemodeTool::with_worker_executable(PathBuf::from(env!("CARGO_BIN_EXE_alan-codemode-worker")))
}

fn base_context() -> ToolContext {
    let transport = InProcessTransport::new(Arc::new(MountFs::new(Namespace::new())));
    let binding = ToolExecutionBinding::awaiting_host_projection(
        PathBuf::from("/mnt/project"),
        PathBuf::from("/tmp/scratch"),
    );
    ToolContext::from_binding(binding, Arc::new(Config::default()))
        .with_namespace(77, transport)
        .with_observations(Arc::new(Mutex::new(ToolExecutionObservations::default())))
}

#[derive(Clone)]
enum MockDecisionMode {
    FirstChoice,
    ConnectionLimitAfter(usize),
    Unavailable,
    BlockUntilCancelled {
        started: Arc<Notify>,
        saw_cancel: Arc<AtomicBool>,
    },
}

struct MockDecisionPort {
    calls: Arc<AtomicUsize>,
    prompts: Arc<Mutex<Vec<String>>>,
    mode: MockDecisionMode,
}

#[async_trait]
impl CodemodeDecisionPort for MockDecisionPort {
    async fn decide(
        &self,
        prompt: &str,
        choices: &[String],
        _deadline_ms: u64,
        cancel: &CancellationToken,
    ) -> Result<CodemodeDecisionOutcome, CodemodeDecisionError> {
        let idx = self.calls.fetch_add(1, Ordering::SeqCst);
        self.prompts
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(prompt.to_string());
        match &self.mode {
            MockDecisionMode::Unavailable => Err(CodemodeDecisionError::Unavailable(
                "system1 provider unavailable".to_string(),
            )),
            MockDecisionMode::ConnectionLimitAfter(cap) if idx >= *cap => {
                Err(CodemodeDecisionError::LimitExceeded(format!(
                    "connection max_decisions ({cap}) exceeded"
                )))
            }
            MockDecisionMode::BlockUntilCancelled {
                started,
                saw_cancel,
            } => {
                struct CancelDropGuard {
                    cancel: CancellationToken,
                    saw_cancel: Arc<AtomicBool>,
                }
                impl Drop for CancelDropGuard {
                    fn drop(&mut self) {
                        if self.cancel.is_cancelled() {
                            self.saw_cancel.store(true, Ordering::SeqCst);
                        }
                    }
                }
                let _guard = CancelDropGuard {
                    cancel: cancel.clone(),
                    saw_cancel: Arc::clone(saw_cancel),
                };
                started.notify_waiters();
                cancel.cancelled().await;
                saw_cancel.store(true, Ordering::SeqCst);
                Err(CodemodeDecisionError::Cancelled)
            }
            MockDecisionMode::FirstChoice | MockDecisionMode::ConnectionLimitAfter(_) => {
                let selected = if prompt.contains("urgent") && choices.len() > 1 {
                    choices[1].clone()
                } else {
                    choices[0].clone()
                };
                let mut probabilities = BTreeMap::new();
                for choice in choices {
                    probabilities
                        .insert(choice.clone(), if *choice == selected { 0.9 } else { 0.1 });
                }
                Ok(CodemodeDecisionOutcome {
                    choice: selected,
                    confidence: 0.9,
                    calibration: "calibrated".to_string(),
                    probabilities,
                    model: Some("system1-mock".to_string()),
                    provider: Some("mock".to_string()),
                })
            }
        }
    }
}

#[derive(Clone)]
enum MockMcpOutcome {
    Ok(Value),
    NotReadOnly(ToolCapability),
    ApprovalRequired,
    NotMounted,
    RemoteFailed,
    TimedOut,
    BlockUntilCancelled {
        started: Arc<Notify>,
        saw_cancel: Arc<AtomicBool>,
    },
}

struct MockMcpReadOnlyPort {
    calls: Arc<AtomicUsize>,
    remote_io_count: Arc<AtomicUsize>,
    outcome: MockMcpOutcome,
}

#[async_trait]
impl CodemodeMcpReadOnlyPort for MockMcpReadOnlyPort {
    async fn call_read_only(
        &self,
        server: &str,
        tool: &str,
        arguments: Value,
        _current_cwd: Option<&Path>,
        cancel: &CancellationToken,
        before_remote_io: &(dyn Fn() + Send + Sync),
    ) -> Result<Value, CodemodeMcpError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match &self.outcome {
            MockMcpOutcome::NotReadOnly(capability) => Err(CodemodeMcpError::NotReadOnly {
                server: server.to_string(),
                tool: tool.to_string(),
                capability: *capability,
                detail: "Host-classified non-read-only".to_string(),
            }),
            MockMcpOutcome::ApprovalRequired => Err(CodemodeMcpError::ApprovalRequired {
                server: server.to_string(),
                tool: tool.to_string(),
                detail: "active policy requires human approval".to_string(),
            }),
            MockMcpOutcome::NotMounted => Err(CodemodeMcpError::NotMounted {
                server: server.to_string(),
                detail: "server not mounted".to_string(),
            }),
            MockMcpOutcome::RemoteFailed => {
                before_remote_io();
                self.remote_io_count.fetch_add(1, Ordering::SeqCst);
                Err(CodemodeMcpError::RemoteFailed {
                    server: server.to_string(),
                    tool: tool.to_string(),
                    detail: "upstream HTTP 502".to_string(),
                })
            }
            MockMcpOutcome::TimedOut => {
                before_remote_io();
                self.remote_io_count.fetch_add(1, Ordering::SeqCst);
                Err(CodemodeMcpError::TimedOut {
                    server: server.to_string(),
                    tool: tool.to_string(),
                    detail: "remote timeout".to_string(),
                })
            }
            MockMcpOutcome::BlockUntilCancelled {
                started,
                saw_cancel,
            } => {
                struct CancelDropGuard {
                    cancel: CancellationToken,
                    saw_cancel: Arc<AtomicBool>,
                }
                impl Drop for CancelDropGuard {
                    fn drop(&mut self) {
                        if self.cancel.is_cancelled() {
                            self.saw_cancel.store(true, Ordering::SeqCst);
                        }
                    }
                }
                let _guard = CancelDropGuard {
                    cancel: cancel.clone(),
                    saw_cancel: Arc::clone(saw_cancel),
                };
                before_remote_io();
                self.remote_io_count.fetch_add(1, Ordering::SeqCst);
                started.notify_waiters();
                cancel.cancelled().await;
                saw_cancel.store(true, Ordering::SeqCst);
                Err(CodemodeMcpError::Cancelled)
            }
            MockMcpOutcome::Ok(template) => {
                before_remote_io();
                self.remote_io_count.fetch_add(1, Ordering::SeqCst);
                let mut out = template.clone();
                if let Some(obj) = out.as_object_mut() {
                    obj.insert(
                        "structuredContent".to_string(),
                        json!({ "echo": arguments }),
                    );
                }
                Ok(out)
            }
        }
    }
}

#[tokio::test]
async fn decide_classifies_five_items_freezes_bindings_and_reports_stats_decisions_used() {
    let calls = Arc::new(AtomicUsize::new(0));
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let port: Arc<dyn CodemodeDecisionPort> = Arc::new(MockDecisionPort {
        calls: Arc::clone(&calls),
        prompts: Arc::clone(&prompts),
        mode: MockDecisionMode::FirstChoice,
    });
    let ctx = base_context().with_codemode_decision_port(port);

    let result = worker_tool()
        .execute(
            json!({
                "code": r#"
                    const items = ["ok-1", "urgent-2", "ok-3", "urgent-4", "ok-5"];
                    const choices = ["Safe / Routine", "Needs Security Review"];
                    const verdicts: string[] = [];
                    for (const item of items) {
                        const res = await alan.llm.decide({ prompt: item, choices });
                        verdicts.push(res.choice);
                    }
                    let llmFrozenErr: string | null = null;
                    try { (alan.llm as any).decide = () => {}; } catch (err) { llmFrozenErr = (err as any).name; }
                    let mcpFrozenErr: string | null = null;
                    try { (alan.mcp as any).callReadOnly = () => {}; } catch (err) { mcpFrozenErr = (err as any).name; }
                    return { verdicts, llmFrozenErr, mcpFrozenErr };
                "#
            }),
            &ctx,
        )
        .await
        .unwrap();

    assert_eq!(result["success"], true, "{result}");
    assert_eq!(result["stats"]["decisions_used"], 5, "{result}");
    assert_eq!(result["stats"]["ap_calls"], 0, "{result}");
    assert_eq!(calls.load(Ordering::SeqCst), 5);
    assert_eq!(result["value"]["llmFrozenErr"], "TypeError", "{result}");
    assert_eq!(result["value"]["mcpFrozenErr"], "TypeError", "{result}");
    assert_eq!(
        result["value"]["verdicts"],
        json!([
            "Safe / Routine",
            "Needs Security Review",
            "Safe / Routine",
            "Needs Security Review",
            "Safe / Routine"
        ])
    );
}

#[tokio::test]
async fn decide_enforces_narrowing_only_max_decisions_and_connection_limit_fail_closed() {
    // 1. Narrowing-only per-call override (max_decisions: 2) rejects 3rd call without upstream RPC.
    let calls = Arc::new(AtomicUsize::new(0));
    let port: Arc<dyn CodemodeDecisionPort> = Arc::new(MockDecisionPort {
        calls: Arc::clone(&calls),
        prompts: Arc::new(Mutex::new(Vec::new())),
        mode: MockDecisionMode::FirstChoice,
    });
    let ctx = base_context().with_codemode_decision_port(port);

    let narrowed = worker_tool()
        .execute(
            json!({
                "max_decisions": 2,
                "code": r#"
                    await alan.llm.decide({ prompt: "one", choices: ["a", "b"] });
                    await alan.llm.decide({ prompt: "two", choices: ["a", "b"] });
                    await alan.llm.decide({ prompt: "three", choices: ["a", "b"] });
                    return "unreachable";
                "#
            }),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(narrowed["success"], false, "{narrowed}");
    assert_eq!(
        narrowed["error_code"],
        CodemodeErrorCode::DecisionLimit.as_str(),
        "{narrowed}"
    );
    assert_eq!(narrowed["stats"]["decisions_used"], 2, "{narrowed}");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "broker must reject 3rd decide BEFORE invoking upstream port"
    );

    // 2. max_decisions: 0 disables decisions completely with zero upstream calls.
    calls.store(0, Ordering::SeqCst);
    let zero_cap = worker_tool()
        .execute(
            json!({
                "max_decisions": 0,
                "code": r#"
                    await alan.llm.decide({ prompt: "one", choices: ["a", "b"] });
                    return "unreachable";
                "#
            }),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(zero_cap["success"], false, "{zero_cap}");
    assert_eq!(
        zero_cap["error_code"],
        CodemodeErrorCode::DecisionLimit.as_str(),
        "{zero_cap}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // 3. Caller cannot widen past Host ceiling (host = 2, caller asks for 16).
    calls.store(0, Ordering::SeqCst);
    let tight_tool = worker_tool().with_limits(CodemodeLimits {
        max_decisions: 2,
        ..CodemodeLimits::default()
    });
    let widen = tight_tool
        .execute(
            json!({
                "max_decisions": 16,
                "code": r#"
                    await alan.llm.decide({ prompt: "1", choices: ["a", "b"] });
                    await alan.llm.decide({ prompt: "2", choices: ["a", "b"] });
                    await alan.llm.decide({ prompt: "3", choices: ["a", "b"] });
                    return "unreachable";
                "#
            }),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(widen["success"], false, "{widen}");
    assert_eq!(
        widen["error_code"],
        CodemodeErrorCode::DecisionLimit.as_str(),
        "{widen}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // 4. Concurrent Promise.all burst cannot race past max_decisions.
    calls.store(0, Ordering::SeqCst);
    let burst = worker_tool()
        .execute(
            json!({
                "max_decisions": 2,
                "code": r#"
                    const items = ["1", "2", "3", "4", "5", "6"];
                    const settled = await Promise.all(items.map(async (item) => {
                        try {
                            const out = await alan.llm.decide({ prompt: item, choices: ["a", "b"] });
                            return { ok: true, choice: out.choice };
                        } catch (err) {
                            return { ok: false, code: (err as any).code };
                        }
                    }));
                    return settled;
                "#
            }),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(burst["success"], true, "{burst}");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(burst["stats"]["decisions_used"], 2, "{burst}");
    let settled = burst["value"].as_array().unwrap();
    let ok_count = settled.iter().filter(|r| r["ok"] == true).count();
    let limit_count = settled
        .iter()
        .filter(|r| r["code"] == CodemodeErrorCode::DecisionLimit.as_str())
        .count();
    assert_eq!(ok_count, 2, "{burst}");
    assert_eq!(limit_count, 4, "{burst}");

    // 5. ConnectionLimits::max_decisions exhaustion maps to CODEMODE_DECISION_LIMIT.
    let conn_calls = Arc::new(AtomicUsize::new(0));
    let conn_port: Arc<dyn CodemodeDecisionPort> = Arc::new(MockDecisionPort {
        calls: Arc::clone(&conn_calls),
        prompts: Arc::new(Mutex::new(Vec::new())),
        mode: MockDecisionMode::ConnectionLimitAfter(2),
    });
    let conn_ctx = base_context().with_codemode_decision_port(conn_port);
    let conn_limited = worker_tool()
        .execute(
            json!({
                "code": r#"
                    await alan.llm.decide({ prompt: "1", choices: ["a", "b"] });
                    await alan.llm.decide({ prompt: "2", choices: ["a", "b"] });
                    await alan.llm.decide({ prompt: "3", choices: ["a", "b"] });
                    return "unreachable";
                "#
            }),
            &conn_ctx,
        )
        .await
        .unwrap();
    assert_eq!(conn_limited["success"], false, "{conn_limited}");
    assert_eq!(
        conn_limited["error_code"],
        CodemodeErrorCode::DecisionLimit.as_str(),
        "{conn_limited}"
    );
    assert_eq!(conn_limited["stats"]["decisions_used"], 2, "{conn_limited}");
}

#[tokio::test]
async fn decide_reports_unavailable_and_validates_prompt_and_choices_without_consuming_budget() {
    // 1. Missing port -> CODEMODE_DECISION_UNAVAILABLE.
    let no_port_ctx = base_context();
    let no_port = worker_tool()
        .execute(
            json!({
                "code": r#"
                    await alan.llm.decide({ prompt: "hello", choices: ["a", "b"] });
                    return "unreachable";
                "#
            }),
            &no_port_ctx,
        )
        .await
        .unwrap();
    assert_eq!(no_port["success"], false, "{no_port}");
    assert_eq!(
        no_port["error_code"],
        CodemodeErrorCode::DecisionUnavailable.as_str(),
        "{no_port}"
    );
    assert_eq!(no_port["stats"]["decisions_used"], 0, "{no_port}");

    // 2. Port returning Unavailable -> CODEMODE_DECISION_UNAVAILABLE.
    let unavail_port: Arc<dyn CodemodeDecisionPort> = Arc::new(MockDecisionPort {
        calls: Arc::new(AtomicUsize::new(0)),
        prompts: Arc::new(Mutex::new(Vec::new())),
        mode: MockDecisionMode::Unavailable,
    });
    let unavail_ctx = base_context().with_codemode_decision_port(unavail_port);
    let unavail = worker_tool()
        .execute(
            json!({
                "code": r#"
                    await alan.llm.decide({ prompt: "hello", choices: ["a", "b"] });
                    return "unreachable";
                "#
            }),
            &unavail_ctx,
        )
        .await
        .unwrap();
    assert_eq!(unavail["success"], false, "{unavail}");
    assert_eq!(
        unavail["error_code"],
        CodemodeErrorCode::DecisionUnavailable.as_str(),
        "{unavail}"
    );
    assert_eq!(unavail["stats"]["decisions_used"], 0, "{unavail}");

    // 3. Invalid inputs (>16 KiB prompt, <2 choices, >16 choices, duplicates) reject with
    //    CODEMODE_INVALID_ARGS and consume zero decision slots.
    let calls = Arc::new(AtomicUsize::new(0));
    let port: Arc<dyn CodemodeDecisionPort> = Arc::new(MockDecisionPort {
        calls: Arc::clone(&calls),
        prompts: Arc::new(Mutex::new(Vec::new())),
        mode: MockDecisionMode::FirstChoice,
    });
    let ctx = base_context().with_codemode_decision_port(port);

    let validated = worker_tool()
        .execute(
            json!({
                "max_decisions": 1,
                "code": r#"
                    const codes: string[] = [];
                    const recordErr = async (fn: () => Promise<any>) => {
                        try { await fn(); codes.push("OK"); }
                        catch (err) { codes.push((err as any).code ?? "NO_CODE"); }
                    };
                    await recordErr(() => alan.llm.decide({ prompt: "x".repeat(16385), choices: ["a", "b"] }));
                    await recordErr(() => alan.llm.decide({ prompt: "one choice", choices: ["only"] }));
                    await recordErr(() => alan.llm.decide({
                        prompt: "too many",
                        choices: Array.from({ length: 17 }, (_, i) => `c${i}`),
                    }));
                    await recordErr(() => alan.llm.decide({ prompt: "dup", choices: ["a", "a"] }));
                    const valid = await alan.llm.decide({ prompt: "valid", choices: ["a", "b"] });
                    return { codes, choice: valid.choice };
                "#
            }),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(validated["success"], true, "{validated}");
    assert_eq!(
        validated["value"]["codes"],
        json!([
            "CODEMODE_INVALID_ARGS",
            "CODEMODE_INVALID_ARGS",
            "CODEMODE_INVALID_ARGS",
            "CODEMODE_INVALID_ARGS",
        ]),
        "{validated}"
    );
    assert_eq!(validated["value"]["choice"], "a");
    assert_eq!(validated["stats"]["decisions_used"], 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn mcp_call_read_only_rejects_non_read_only_approval_required_and_unmounted_with_zero_remote_io()
 {
    for capability in [
        ToolCapability::Write,
        ToolCapability::Network,
        ToolCapability::Unknown,
    ] {
        let remote_io = Arc::new(AtomicUsize::new(0));
        let port: Arc<dyn CodemodeMcpReadOnlyPort> = Arc::new(MockMcpReadOnlyPort {
            calls: Arc::new(AtomicUsize::new(0)),
            remote_io_count: Arc::clone(&remote_io),
            outcome: MockMcpOutcome::NotReadOnly(capability),
        });
        let ctx = base_context().with_codemode_mcp_read_only_port(port);

        let result = worker_tool()
            .execute(
                json!({
                    "code": r#"
                        await alan.mcp.callReadOnly("github", "create_issue", { title: "hi" });
                        return "unreachable";
                    "#
                }),
                &ctx,
            )
            .await
            .unwrap();
        assert_eq!(result["success"], false, "{capability:?}: {result}");
        assert_eq!(
            result["error_code"],
            CodemodeErrorCode::McpNotReadOnly.as_str(),
            "{capability:?}: {result}"
        );
        assert!(
            result["remediation"]
                .as_str()
                .is_some_and(|r| r.contains("alan.propose")),
            "remediation must direct caller to alan.propose: {result}"
        );
        assert_eq!(remote_io.load(Ordering::SeqCst), 0);
        assert!(
            ctx.observed_mcp_calls().is_empty(),
            "rejected non-read-only MCP call must not record false taint"
        );
    }

    // Active policy requiring human Yield -> CODEMODE_APPROVAL_REQUIRED, zero remote I/O.
    let remote_io = Arc::new(AtomicUsize::new(0));
    let approval_port: Arc<dyn CodemodeMcpReadOnlyPort> = Arc::new(MockMcpReadOnlyPort {
        calls: Arc::new(AtomicUsize::new(0)),
        remote_io_count: Arc::clone(&remote_io),
        outcome: MockMcpOutcome::ApprovalRequired,
    });
    let approval_ctx = base_context().with_codemode_mcp_read_only_port(approval_port);
    let approval_res = worker_tool()
        .execute(
            json!({
                "code": r#"
                    await alan.mcp.callReadOnly("docs", "search", { q: "policy" });
                    return "unreachable";
                "#
            }),
            &approval_ctx,
        )
        .await
        .unwrap();
    assert_eq!(approval_res["success"], false, "{approval_res}");
    assert_eq!(
        approval_res["error_code"],
        CodemodeErrorCode::ApprovalRequired.as_str(),
        "{approval_res}"
    );
    assert!(
        approval_res["remediation"]
            .as_str()
            .is_some_and(|r| r.contains("alan.propose")),
        "{approval_res}"
    );
    assert_eq!(remote_io.load(Ordering::SeqCst), 0);
    assert!(approval_ctx.observed_mcp_calls().is_empty());

    // Unmounted server (missing port and NotMounted) -> CODEMODE_PATH_DENIED.
    let no_port = worker_tool()
        .execute(
            json!({
                "code": r#"
                    await alan.mcp.callReadOnly("missing", "search");
                    return "unreachable";
                "#
            }),
            &base_context(),
        )
        .await
        .unwrap();
    assert_eq!(no_port["success"], false, "{no_port}");
    assert_eq!(
        no_port["error_code"],
        CodemodeErrorCode::PathDenied.as_str(),
        "{no_port}"
    );

    let unmounted_port: Arc<dyn CodemodeMcpReadOnlyPort> = Arc::new(MockMcpReadOnlyPort {
        calls: Arc::new(AtomicUsize::new(0)),
        remote_io_count: Arc::new(AtomicUsize::new(0)),
        outcome: MockMcpOutcome::NotMounted,
    });
    let unmounted = worker_tool()
        .execute(
            json!({
                "code": r#"
                    await alan.mcp.callReadOnly("unmounted", "search");
                    return "unreachable";
                "#
            }),
            &base_context().with_codemode_mcp_read_only_port(unmounted_port),
        )
        .await
        .unwrap();
    assert_eq!(unmounted["success"], false, "{unmounted}");
    assert_eq!(
        unmounted["error_code"],
        CodemodeErrorCode::PathDenied.as_str(),
        "{unmounted}"
    );
}

#[tokio::test]
async fn mcp_call_read_only_succeeds_enforces_read_budget_and_taints_even_on_remote_error() {
    // 1. Authorized read-only call succeeds, charges read budget, and records MCP taint.
    let ok_port: Arc<dyn CodemodeMcpReadOnlyPort> = Arc::new(MockMcpReadOnlyPort {
        calls: Arc::new(AtomicUsize::new(0)),
        remote_io_count: Arc::new(AtomicUsize::new(0)),
        outcome: MockMcpOutcome::Ok(json!({
            "content": [{ "type": "text", "text": "search result payload" }],
            "isError": false
        })),
    });
    let ok_ctx = base_context().with_codemode_mcp_read_only_port(ok_port);
    let ok_res = worker_tool()
        .execute(
            json!({
                "code": r#"
                    const out = await alan.mcp.callReadOnly("docs", "search", { q: "codemode" });
                    return {
                        text: out.content[0].text,
                        echoed: out.structuredContent.echo.q,
                        isError: out.isError,
                    };
                "#
            }),
            &ok_ctx,
        )
        .await
        .unwrap();
    assert_eq!(ok_res["success"], true, "{ok_res}");
    assert_eq!(ok_res["value"]["text"], "search result payload");
    assert_eq!(ok_res["value"]["echoed"], "codemode");
    assert_eq!(ok_res["value"]["isError"], false);
    assert_eq!(ok_res["stats"]["ap_calls"], 1);
    assert!(ok_res["stats"]["bytes_read"].as_u64().unwrap_or(0) > 0);
    assert!(
        ok_ctx
            .observed_mcp_calls()
            .contains(&"mcp_docs_search".to_string()),
        "observed_mcp_calls={:?}",
        ok_ctx.observed_mcp_calls()
    );
    assert!(
        ok_ctx
            .observed_read_paths()
            .contains(&"/mnt/mcp/docs/tools/search".to_string()),
        "observed_read_paths={:?}",
        ok_ctx.observed_read_paths()
    );

    // 2. Oversize MCP response triggers CODEMODE_READ_LIMIT while preserving recorded taint.
    let big_port: Arc<dyn CodemodeMcpReadOnlyPort> = Arc::new(MockMcpReadOnlyPort {
        calls: Arc::new(AtomicUsize::new(0)),
        remote_io_count: Arc::new(AtomicUsize::new(0)),
        outcome: MockMcpOutcome::Ok(json!({
            "content": [{ "type": "text", "text": "x".repeat(4096) }],
            "isError": false
        })),
    });
    let big_ctx = base_context().with_codemode_mcp_read_only_port(big_port);
    let limited_tool = worker_tool().with_limits(CodemodeLimits {
        max_per_file_bytes: 512,
        ..CodemodeLimits::default()
    });
    let big_res = limited_tool
        .execute(
            json!({
                "code": r#"
                    await alan.mcp.callReadOnly("docs", "big");
                    return "unreachable";
                "#
            }),
            &big_ctx,
        )
        .await
        .unwrap();
    assert_eq!(big_res["success"], false, "{big_res}");
    assert_eq!(
        big_res["error_code"],
        CodemodeErrorCode::ReadLimit.as_str(),
        "{big_res}"
    );
    assert!(
        big_ctx
            .observed_mcp_calls()
            .contains(&"mcp_docs_big".to_string())
    );

    // 3. Remote failure and timeout still durably record third-party MCP taint.
    for (label, outcome, expected_code) in [
        (
            "remote_error",
            MockMcpOutcome::RemoteFailed,
            CodemodeErrorCode::JsRuntimeError,
        ),
        (
            "remote_timeout",
            MockMcpOutcome::TimedOut,
            CodemodeErrorCode::Timeout,
        ),
    ] {
        let port: Arc<dyn CodemodeMcpReadOnlyPort> = Arc::new(MockMcpReadOnlyPort {
            calls: Arc::new(AtomicUsize::new(0)),
            remote_io_count: Arc::new(AtomicUsize::new(0)),
            outcome,
        });
        let ctx = base_context().with_codemode_mcp_read_only_port(port);
        let res = worker_tool()
            .execute(
                json!({
                    "code": format!(
                        r#"await alan.mcp.callReadOnly("docs", "{label}"); return "unreachable";"#
                    )
                }),
                &ctx,
            )
            .await
            .unwrap();
        assert_eq!(res["success"], false, "{label}: {res}");
        assert_eq!(res["error_code"], expected_code.as_str(), "{label}: {res}");
        assert!(
            ctx.observed_mcp_calls()
                .contains(&format!("mcp_docs_{label}")),
            "{label}: taint must persist even on remote failure/timeout: {:?}",
            ctx.observed_mcp_calls()
        );
    }
}

#[tokio::test]
async fn in_flight_decide_and_mcp_read_only_honor_explicit_and_drop_cancellation() {
    // 1. Explicit cancel of in-flight alan.llm.decide.
    let started = Arc::new(Notify::new());
    let saw_cancel = Arc::new(AtomicBool::new(false));
    let decide_port: Arc<dyn CodemodeDecisionPort> = Arc::new(MockDecisionPort {
        calls: Arc::new(AtomicUsize::new(0)),
        prompts: Arc::new(Mutex::new(Vec::new())),
        mode: MockDecisionMode::BlockUntilCancelled {
            started: Arc::clone(&started),
            saw_cancel: Arc::clone(&saw_cancel),
        },
    });
    let ctx = base_context().with_codemode_decision_port(decide_port);
    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    let notified = started.notified();
    let start = Instant::now();
    let handle = tokio::spawn(async move {
        worker_tool()
            .execute_with_cancel(
                json!({
                    "timeout_ms": 15_000,
                    "code": r#"return await alan.llm.decide({ prompt: "slow", choices: ["a", "b"] });"#
                }),
                &ctx,
                cancel,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), notified)
        .await
        .expect("decide should reach port");
    cancel_trigger.cancel();
    let res = tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("cancelled decide must return promptly")
        .unwrap()
        .unwrap();
    assert_eq!(res["success"], false, "{res}");
    assert_eq!(
        res["error_code"],
        CodemodeErrorCode::Cancelled.as_str(),
        "{res}"
    );
    assert!(saw_cancel.load(Ordering::SeqCst));
    assert!(start.elapsed() < Duration::from_secs(5));

    // 2. Drop-cancellation of in-flight alan.mcp.callReadOnly cancels the port's child token.
    let mcp_started = Arc::new(Notify::new());
    let mcp_saw_cancel = Arc::new(AtomicBool::new(false));
    let mcp_port: Arc<dyn CodemodeMcpReadOnlyPort> = Arc::new(MockMcpReadOnlyPort {
        calls: Arc::new(AtomicUsize::new(0)),
        remote_io_count: Arc::new(AtomicUsize::new(0)),
        outcome: MockMcpOutcome::BlockUntilCancelled {
            started: Arc::clone(&mcp_started),
            saw_cancel: Arc::clone(&mcp_saw_cancel),
        },
    });
    let mcp_ctx = base_context().with_codemode_mcp_read_only_port(mcp_port);
    let mcp_notified = mcp_started.notified();
    let mut fut = Box::pin(async move {
        worker_tool()
            .execute_with_cancel(
                json!({
                    "timeout_ms": 15_000,
                    "code": r#"return await alan.mcp.callReadOnly("docs", "slow", {});"#
                }),
                &mcp_ctx,
                CancellationToken::new(),
            )
            .await
    });
    tokio::select! {
        _ = &mut fut => panic!("blocking callReadOnly should not finish before drop"),
        () = mcp_notified => {}
    }
    drop(fut);
    let deadline = Instant::now() + Duration::from_secs(2);
    while !mcp_saw_cancel.load(Ordering::SeqCst) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        mcp_saw_cancel.load(Ordering::SeqCst),
        "dropping execute_with_cancel future must cancel in-flight callReadOnly via CancelOnDrop"
    );
}

#[tokio::test]
async fn typescript_type_errors_on_decide_and_mcp_fail_before_any_broker_or_port_io() {
    let decide_calls = Arc::new(AtomicUsize::new(0));
    let mcp_calls = Arc::new(AtomicUsize::new(0));
    let decide_port: Arc<dyn CodemodeDecisionPort> = Arc::new(MockDecisionPort {
        calls: Arc::clone(&decide_calls),
        prompts: Arc::new(Mutex::new(Vec::new())),
        mode: MockDecisionMode::FirstChoice,
    });
    let mcp_port: Arc<dyn CodemodeMcpReadOnlyPort> = Arc::new(MockMcpReadOnlyPort {
        calls: Arc::clone(&mcp_calls),
        remote_io_count: Arc::new(AtomicUsize::new(0)),
        outcome: MockMcpOutcome::Ok(json!({ "content": [], "isError": false })),
    });
    let ctx = base_context()
        .with_codemode_decision_port(decide_port)
        .with_codemode_mcp_read_only_port(mcp_port);

    for (label, code) in [
        (
            "bad_decide_prompt_type",
            r#"return await alan.llm.decide({ prompt: 123, choices: ["a", "b"] });"#,
        ),
        (
            "bad_mcp_server_type",
            r#"return await alan.mcp.callReadOnly(42, "search");"#,
        ),
    ] {
        let res = worker_tool()
            .execute(json!({ "code": code }), &ctx)
            .await
            .unwrap();
        assert_eq!(res["success"], false, "{label}: {res}");
        assert_eq!(
            res["error_code"],
            CodemodeErrorCode::TypeError.as_str(),
            "{label}: {res}"
        );
        assert_eq!(res["stats"]["ap_calls"], 0, "{label}: {res}");
        assert_eq!(res["stats"]["decisions_used"], 0, "{label}: {res}");
    }
    assert_eq!(decide_calls.load(Ordering::SeqCst), 0);
    assert_eq!(mcp_calls.load(Ordering::SeqCst), 0);

    // Pure `file` mode rejects `max_decisions`.
    let pure_bad = worker_tool()
        .execute(
            json!({
                "file": "transform.ts",
                "input": [1, 2],
                "max_decisions": 2
            }),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(pure_bad["success"], false, "{pure_bad}");
    assert_eq!(
        pure_bad["error_code"],
        CodemodeErrorCode::InvalidArgs.as_str(),
        "{pure_bad}"
    );
}
