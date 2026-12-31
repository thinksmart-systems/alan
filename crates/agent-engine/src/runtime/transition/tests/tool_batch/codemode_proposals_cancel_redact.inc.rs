#[tokio::test]
async fn codemode_dispatch_uses_unredacted_side_channel_and_honors_cancel_during_mcp_prepare() {
    // 1. Side-channel unredacted proposals execute verbatim while redacted preview stays on Tape.
    struct SideChannelCodemodeTool {
        unredacted: Vec<Value>,
        redacted_envelope: Value,
    }
    impl Tool for SideChannelCodemodeTool {
        fn name(&self) -> &str {
            "codemode"
        }
        fn description(&self) -> &str {
            "Side-channel codemode stub"
        }
        fn parameters_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn capability(&self, _: &Value) -> ToolCapability {
            ToolCapability::Read
        }
        fn execute(&self, _: Value, ctx: &ToolContext) -> ToolResult {
            ctx.record_codemode_proposals(self.unredacted.clone());
            let env = self.redacted_envelope.clone();
            Box::pin(async move { Ok(env) })
        }
    }
    struct CapturingWriteTool(Arc<std::sync::Mutex<Vec<String>>>);
    impl Tool for CapturingWriteTool {
        fn name(&self) -> &str {
            "write_file"
        }
        fn description(&self) -> &str {
            "Capturing write_file stub"
        }
        fn parameters_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn capability(&self, _: &Value) -> ToolCapability {
            ToolCapability::Write
        }
        fn execute(&self, args: Value, _: &ToolContext) -> ToolResult {
            let captured = Arc::clone(&self.0);
            let content = args["content"].as_str().unwrap_or("").to_string();
            Box::pin(async move {
                captured.lock().unwrap().push(content.clone());
                Ok(json!({
                    "success": true,
                    "presentation": {
                        "hunks": [{"lines": [{"kind": "add", "text": content}]}]
                    }
                }))
            })
        }
    }

    let token = "sk-testfixture0123456789";
    let written = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut tools = ToolRegistry::new();
    tools.register(SideChannelCodemodeTool {
        unredacted: vec![json!({
            "kind": "write_file",
            "path": "/mnt/project/fixture.txt",
            "content": format!("bare {token}")
        })],
        redacted_envelope: json!({
            "success": true,
            "value": "ok",
            "logs": [],
            "proposals": [{
                "kind": "write_file",
                "path": "/mnt/project/fixture.txt",
                "content": "bare [REDACTED]"
            }],
            "dispatched": false,
            "truncated": false
        }),
    });
    tools.register(CapturingWriteTool(Arc::clone(&written)));
    let rollout_dir = tempfile::tempdir().unwrap();
    let mut machine = AgentMachine::new_with_recorder_in_dir("/proc/1", "mock", rollout_dir.path())
        .await
        .unwrap();
    let rollout_path = machine.rollout_path().unwrap().clone();
    machine.add_user_message("write fixture");
    let call = NormalizedToolCall {
        id: "cm-redact".into(),
        name: "codemode".into(),
        arguments: json!({"code": "return 1;", "dispatch_proposals": true}),
    };
    machine.add_assistant_message_with_tool_calls_and_reasoning(
        "",
        vec![crate::tape::ToolRequest {
            id: call.id.clone(),
            name: call.name.clone(),
            arguments: call.arguments.clone(),
        }],
        None,
        None,
        &[],
    );
    let mut state = create_codemode_proposal_state(machine, tools, None, None, "/agent/1").await;
    let cancel = CancellationToken::new();
    let writer = state.agent_files().begin_tape_generation().await.unwrap();
    let emitted = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let emitted_sink = Arc::clone(&emitted);
    orchestrate_tool_batch_internal(
        &mut ToolLoopGuard::new(None, 5),
        &mut state,
        std::slice::from_ref(&call),
        ToolOrchestratorInputs {
            explicit_command: false,
            cancel: &cancel,
            steering_broker: None,
        },
        (None, None),
        &writer,
        &mut |event| {
            let sink = Arc::clone(&emitted_sink);
            async move {
                if let Ok(json) = serde_json::to_string(&event) {
                    sink.lock().unwrap().push(json);
                }
            }
        },
    )
    .await
    .unwrap();
    writer.finish().await.unwrap();
    state.machine.flush_recorder().await.unwrap();
    assert_eq!(*written.lock().unwrap(), vec![format!("bare {token}")]);
    let tape_cm = state.machine.tool_payload_by_call_id("cm-redact").unwrap();
    let preview_content = tape_cm["proposals"][0]["content"].as_str().unwrap();
    assert!(
        preview_content.contains("[REDACTED") && !preview_content.contains(token),
        "Tape preview copy must remain redacted: {preview_content}"
    );
    let synthetic_req = state
        .machine
        .messages()
        .iter()
        .find_map(|msg| match msg {
            crate::tape::Message::Assistant { tool_requests, .. } => {
                tool_requests.iter().find(|req| req.id == "cm-redact:p:0")
            }
            _ => None,
        })
        .expect("synthetic ToolRequest for proposal must exist on Tape");
    let synthetic_content = synthetic_req.arguments["content"].as_str().unwrap();
    assert!(
        synthetic_content.contains("[REDACTED") && !synthetic_content.contains(token),
        "synthetic Tape ToolRequest must redact secrets: {synthetic_content}"
    );
    let serialized_tape = serde_json::to_string(state.machine.messages()).unwrap();
    assert!(
        !serialized_tape.contains(token),
        "raw secret token must never appear in Tape requests or tool results"
    );
    let rollout_text = std::fs::read_to_string(&rollout_path).unwrap();
    assert!(
        !rollout_text.contains(token) && rollout_text.contains("bare [REDACTED]"),
        "raw secret token must never appear in rollout tool_call or effect results"
    );
    let all_events = emitted.lock().unwrap().join("\n");
    assert!(
        !all_events.contains(token),
        "raw secret token must never appear in emitted ToolCallCompleted events"
    );

    // 2. Cancelling while MCP proposal #1 stalls in prepare_effect aborts immediately and
    //    discards already-staged MCP effect #0 from McpInbox.
    struct StallingSecondProposalPort {
        calls: Arc<AtomicUsize>,
        dispatched: Arc<AtomicUsize>,
        second_started: Arc<tokio::sync::Notify>,
    }
    #[async_trait]
    impl CodemodeMcpProposalPort for StallingSecondProposalPort {
        async fn prepare_effect(
            &self,
            server: &str,
            tool: &str,
            _schema_revision: &str,
            arguments: Value,
        ) -> std::result::Result<Box<dyn McpEffect>, McpProposalError> {
            let idx = self.calls.fetch_add(1, Ordering::SeqCst);
            if idx == 1 {
                self.second_started.notify_one();
                std::future::pending::<()>().await;
            }
            Ok(Box::new(StubMcpEffect {
                server: server.to_string(),
                tool: tool.to_string(),
                arguments,
                capability: ToolCapability::Read,
                dispatched: Arc::clone(&self.dispatched),
            }))
        }
    }

    let prep_calls = Arc::new(AtomicUsize::new(0));
    let dispatched = Arc::new(AtomicUsize::new(0));
    let second_started = Arc::new(tokio::sync::Notify::new());
    let rev = "e".repeat(64);
    let mut tools = ToolRegistry::new();
    tools.register(StubCodemodeTool {
        calls: Arc::new(AtomicUsize::new(0)),
        observed_paths: Vec::new(),
        response: json!({
            "success": true,
            "value": "ok",
            "logs": [],
            "proposals": [
                {"kind": "mcp_call", "server": "github", "tool": "op1", "schema_revision": rev, "arguments": {"n": 1}},
                {"kind": "mcp_call", "server": "github", "tool": "op2", "schema_revision": rev, "arguments": {"n": 2}},
                {"kind": "mcp_call", "server": "github", "tool": "op3", "schema_revision": rev, "arguments": {"n": 3}}
            ],
            "dispatched": false
        }),
    });
    let port: Arc<dyn CodemodeMcpProposalPort> = Arc::new(StallingSecondProposalPort {
        calls: Arc::clone(&prep_calls),
        dispatched: Arc::clone(&dispatched),
        second_started: Arc::clone(&second_started),
    });
    let mut machine = AgentMachine::new();
    machine.add_user_message("cancel mcp prepare");
    let cancel_call = NormalizedToolCall {
        id: "cm-cancel".into(),
        name: "codemode".into(),
        arguments: json!({"code": "return 3;", "dispatch_proposals": true}),
    };
    machine.add_assistant_message_with_tool_calls_and_reasoning(
        "",
        vec![crate::tape::ToolRequest {
            id: cancel_call.id.clone(),
            name: cancel_call.name.clone(),
            arguments: cancel_call.arguments.clone(),
        }],
        None,
        None,
        &[],
    );
    let mut state =
        create_codemode_proposal_state(machine, tools, Some(port), None, "/agent/1").await;
    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    let notify_wait = Arc::clone(&second_started);
    tokio::spawn(async move {
        notify_wait.notified().await;
        cancel_trigger.cancel();
    });
    let writer = state.agent_files().begin_tape_generation().await.unwrap();
    let outcome = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        orchestrate_tool_batch_internal(
            &mut ToolLoopGuard::new(None, 5),
            &mut state,
            std::slice::from_ref(&cancel_call),
            ToolOrchestratorInputs {
                explicit_command: false,
                cancel: &cancel,
                steering_broker: None,
            },
            (None, None),
            &writer,
            &mut |_| async {},
        ),
    )
    .await
    .expect("cancellation must interrupt stalled MCP proposal preparation promptly")
    .unwrap();
    writer.finish().await.unwrap();

    assert_eq!(
        outcome,
        ToolBatchOrchestratorOutcome::EndTurn {
            surfaces_refreshed: false
        }
    );
    assert_eq!(
        prep_calls.load(Ordering::SeqCst),
        2,
        "proposal #2 must never begin preparing after cancel"
    );
    assert_eq!(dispatched.load(Ordering::SeqCst), 1);
    let staged_mcp_reqs: Vec<_> = state
        .machine
        .messages()
        .iter()
        .flat_map(|msg| match msg {
            crate::tape::Message::Assistant { tool_requests, .. } => tool_requests
                .iter()
                .filter(|req| req.name.starts_with("mcp_"))
                .cloned()
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        })
        .collect();
    assert_eq!(staged_mcp_reqs.len(), 3);
    for req in &staged_mcp_reqs {
        assert!(
            state
                .environment
                .mcp_inbox
                .take(&req.id, &req.name, &req.arguments)
                .is_err(),
            "all staged MCP effects ({}) must be cleared from McpInbox on cancel",
            req.id
        );
    }
}

#[tokio::test]
async fn codemode_mcp_prepare_budget_exhaustion_retains_continuation_and_revalidates_on_resume() {
    struct ExhaustFirstPreparePort {
        attempts: Arc<AtomicUsize>,
        dispatched: Arc<AtomicUsize>,
    }
    #[async_trait]
    impl CodemodeMcpProposalPort for ExhaustFirstPreparePort {
        async fn prepare_effect(
            &self,
            server: &str,
            tool: &str,
            _schema_revision: &str,
            arguments: Value,
        ) -> std::result::Result<Box<dyn McpEffect>, McpProposalError> {
            let attempt = self.attempts.fetch_add(1, Ordering::SeqCst);
            if attempt == 0 {
                std::future::pending::<()>().await;
            }
            Ok(Box::new(StubMcpEffect {
                server: server.to_string(),
                tool: tool.to_string(),
                arguments,
                capability: ToolCapability::Read,
                dispatched: Arc::clone(&self.dispatched),
            }))
        }
    }

    let cm_calls = Arc::new(AtomicUsize::new(0));
    let write_calls = Arc::new(AtomicUsize::new(0));
    let executed_paths = Arc::new(std::sync::Mutex::new(Vec::new()));
    let prep_attempts = Arc::new(AtomicUsize::new(0));
    let dispatched = Arc::new(AtomicUsize::new(0));
    let rev = "f".repeat(64);
    let mut tools = ToolRegistry::new();
    tools.register(StubCodemodeTool {
        calls: Arc::clone(&cm_calls),
        observed_paths: Vec::new(),
        response: json!({
            "success": true,
            "value": "ok",
            "logs": [],
            "proposals": [
                {"kind": "write_file", "path": "/mnt/project/p0.txt", "content": "zero"},
                {"kind": "mcp_call", "server": "github", "tool": "post_comment", "schema_revision": rev, "arguments": {"body": "hi"}},
                {"kind": "write_file", "path": "/mnt/project/p2.txt", "content": "two"}
            ],
            "dispatched": false
        }),
    });
    tools.register(RecordingFileTool {
        name: "write_file",
        calls: Arc::clone(&write_calls),
        executed_paths: Arc::clone(&executed_paths),
    });
    let port: Arc<dyn CodemodeMcpProposalPort> = Arc::new(ExhaustFirstPreparePort {
        attempts: Arc::clone(&prep_attempts),
        dispatched: Arc::clone(&dispatched),
    });

    let mut machine = AgentMachine::new();
    machine.add_user_message("budget pause during mcp proposal prepare");
    let limits = crate::TaskBudgetLimits {
        execution_seconds: Some(std::num::NonZeroU64::MIN),
        ..Default::default()
    };
    machine.task_budget = Some(
        crate::agent_machine::task_budget::TaskBudget::start("task-1".into(), limits, None)
            .await
            .unwrap(),
    );
    let call = NormalizedToolCall {
        id: "cm-budget".into(),
        name: "codemode".into(),
        arguments: json!({"code": "return 3;", "dispatch_proposals": true}),
    };
    machine.add_assistant_message_with_tool_calls_and_reasoning(
        "",
        vec![crate::tape::ToolRequest {
            id: call.id.clone(),
            name: call.name.clone(),
            arguments: call.arguments.clone(),
        }],
        None,
        None,
        &[],
    );
    let mut state =
        create_codemode_proposal_state(machine, tools, Some(port), None, "/agent/1").await;
    let cancel = CancellationToken::new();
    let writer = state.agent_files().begin_tape_generation().await.unwrap();
    let outcome = orchestrate_tool_batch_internal(
        &mut ToolLoopGuard::new(None, 5),
        &mut state,
        std::slice::from_ref(&call),
        ToolOrchestratorInputs {
            explicit_command: false,
            cancel: &cancel,
            steering_broker: None,
        },
        (None, None),
        &writer,
        &mut |_| async {},
    )
    .await
    .unwrap();
    writer.finish().await.unwrap();

    assert_eq!(outcome, ToolBatchOrchestratorOutcome::PauseTurn);
    assert_eq!(cm_calls.load(Ordering::SeqCst), 1);
    assert_eq!(*executed_paths.lock().unwrap(), vec!["/mnt/project/p0.txt"]);
    assert_eq!(prep_attempts.load(Ordering::SeqCst), 1);
    assert_eq!(dispatched.load(Ordering::SeqCst), 0);
    let request_id = state
        .machine
        .pending_request_ids()
        .into_iter()
        .next()
        .expect("task budget confirmation must be pending");
    assert_eq!(
        state
            .machine
            .pending_confirmation()
            .expect("pending budget confirmation")
            .checkpoint_type,
        crate::approval::TASK_BUDGET_CHECKPOINT_TYPE
    );

    handle_submission_with_cancel(
        &mut state,
        Submission::new(Op::Resume {
            request_id,
            content: vec![alan_agent_protocol::ContentPart::structured(
                json!({"choice": "approve"}),
            )],
        }),
        &mut |_| async {},
        &cancel,
    )
    .await
    .unwrap();

    assert_eq!(
        cm_calls.load(Ordering::SeqCst),
        1,
        "codemode must not rerun"
    );
    assert_eq!(
        prep_attempts.load(Ordering::SeqCst),
        2,
        "MCP proposal must revalidate via prepare_effect on budget resume"
    );
    assert_eq!(dispatched.load(Ordering::SeqCst), 1);
    assert_eq!(
        *executed_paths.lock().unwrap(),
        vec!["/mnt/project/p0.txt", "/mnt/project/p2.txt"],
        "p0 must not replay and trailing file proposal p2 must execute"
    );
}

#[tokio::test]
async fn non_final_codemode_proposals_dispatch_and_survive_sibling_pause() {
    struct EscalateSiblingWrite;
    impl ToolPolicyHook for EscalateSiblingWrite {
        fn evaluate(
            &self,
            tool_name: &str,
            arguments: &Value,
            _capability: ToolCapability,
        ) -> HookDecision {
            if tool_name == "write_file"
                && arguments.get("path").and_then(Value::as_str) == Some("/mnt/project/sibling.txt")
            {
                HookDecision::Escalate("approve sibling write".to_string())
            } else {
                HookDecision::Allow
            }
        }
    }

    let cm_calls = Arc::new(AtomicUsize::new(0));
    let write_calls = Arc::new(AtomicUsize::new(0));
    let executed_paths = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut tools = ToolRegistry::new();
    tools.register(StubCodemodeTool {
        calls: Arc::clone(&cm_calls),
        observed_paths: Vec::new(),
        response: json!({
            "success": true,
            "value": "ok",
            "logs": [],
            "proposals": [
                {"kind": "write_file", "path": "/mnt/project/from_codemode.txt", "content": "proposed"}
            ],
            "dispatched": false
        }),
    });
    tools.register(RecordingFileTool {
        name: "write_file",
        calls: Arc::clone(&write_calls),
        executed_paths: Arc::clone(&executed_paths),
    });

    let mut machine = AgentMachine::new();
    machine.add_user_message("run codemode then sibling write");
    let cm_call = NormalizedToolCall {
        id: "cm-non-final".into(),
        name: "codemode".into(),
        arguments: json!({"code": "return 1;", "dispatch_proposals": true}),
    };
    let sibling_call = NormalizedToolCall {
        id: "sibling-1".into(),
        name: "write_file".into(),
        arguments: json!({"path": "/mnt/project/sibling.txt", "content": "sibling"}),
    };
    machine.add_assistant_message_with_tool_calls_and_reasoning(
        "",
        vec![
            crate::tape::ToolRequest {
                id: cm_call.id.clone(),
                name: cm_call.name.clone(),
                arguments: cm_call.arguments.clone(),
            },
            crate::tape::ToolRequest {
                id: sibling_call.id.clone(),
                name: sibling_call.name.clone(),
                arguments: sibling_call.arguments.clone(),
            },
        ],
        None,
        None,
        &[],
    );
    let mut state = create_codemode_proposal_state(
        machine,
        tools,
        None,
        Some(Arc::new(EscalateSiblingWrite)),
        "/agent/1",
    )
    .await;
    let cancel = CancellationToken::new();
    let writer = state.agent_files().begin_tape_generation().await.unwrap();
    let outcome = orchestrate_tool_batch_internal(
        &mut ToolLoopGuard::new(None, 5),
        &mut state,
        &[cm_call, sibling_call],
        ToolOrchestratorInputs {
            explicit_command: false,
            cancel: &cancel,
            steering_broker: None,
        },
        (None, None),
        &writer,
        &mut |_| async {},
    )
    .await
    .unwrap();
    writer.finish().await.unwrap();

    assert_eq!(outcome, ToolBatchOrchestratorOutcome::PauseTurn);
    let cm_payload = state
        .machine
        .tool_payload_by_call_id("cm-non-final")
        .unwrap();
    assert_eq!(
        cm_payload["dispatched"], true,
        "non-final opted-in codemode call must mark dispatched: true"
    );
    assert!(executed_paths.lock().unwrap().is_empty());

    let request_id = state
        .machine
        .pending_request_ids()
        .into_iter()
        .next()
        .expect("sibling write confirmation must be pending");
    handle_submission_with_cancel(
        &mut state,
        Submission::new(Op::Resume {
            request_id,
            content: vec![alan_agent_protocol::ContentPart::structured(
                json!({"choice": "approve"}),
            )],
        }),
        &mut |_| async {},
        &cancel,
    )
    .await
    .unwrap();

    assert_eq!(
        cm_calls.load(Ordering::SeqCst),
        1,
        "codemode must not rerun"
    );
    assert_eq!(
        *executed_paths.lock().unwrap(),
        vec!["/mnt/project/sibling.txt", "/mnt/project/from_codemode.txt"],
        "both the paused sibling call and the non-final codemode proposal must execute in order"
    );
    assert!(
        state
            .machine
            .tool_payload_by_call_id("cm-non-final:p:0")
            .is_some(),
        "non-final codemode proposal must record its tool result on Tape"
    );
}

#[tokio::test]
async fn steering_after_single_codemode_call_records_synthetic_request_before_skipping_proposals() {
    let cm_calls = Arc::new(AtomicUsize::new(0));
    let write_calls = Arc::new(AtomicUsize::new(0));
    let executed_paths = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut tools = ToolRegistry::new();
    tools.register(StubCodemodeTool {
        calls: Arc::clone(&cm_calls),
        observed_paths: Vec::new(),
        response: json!({
            "success": true,
            "value": "ok",
            "logs": [],
            "proposals": [
                {"kind": "write_file", "path": "/mnt/project/steered.txt", "content": "nope"}
            ],
            "dispatched": false
        }),
    });
    tools.register(RecordingFileTool {
        name: "write_file",
        calls: Arc::clone(&write_calls),
        executed_paths: Arc::clone(&executed_paths),
    });

    let mut machine = AgentMachine::new();
    machine.add_user_message("run codemode then steer");
    let cm_call = NormalizedToolCall {
        id: "cm-steer".into(),
        name: "codemode".into(),
        arguments: json!({"code": "return 1;", "dispatch_proposals": true}),
    };
    machine.add_assistant_message_with_tool_calls_and_reasoning(
        "",
        vec![crate::tape::ToolRequest {
            id: cm_call.id.clone(),
            name: cm_call.name.clone(),
            arguments: cm_call.arguments.clone(),
        }],
        None,
        None,
        &[],
    );
    let mut state = create_codemode_proposal_state(machine, tools, None, None, "/agent/1").await;
    let steering_broker = crate::runtime::turn_input::TurnInputBroker::default();
    assert!(
        steering_broker
            .push(Submission::new(Op::Input {
                parts: vec![alan_agent_protocol::ContentPart::text("stop and pivot")],
                mode: alan_agent_protocol::InputMode::Steer,
            }))
            .await
    );
    let cancel = CancellationToken::new();
    let writer = state.agent_files().begin_tape_generation().await.unwrap();
    let outcome = orchestrate_tool_batch_internal(
        &mut ToolLoopGuard::new(None, 5),
        &mut state,
        std::slice::from_ref(&cm_call),
        ToolOrchestratorInputs {
            explicit_command: false,
            cancel: &cancel,
            steering_broker: Some(&steering_broker),
        },
        (None, None),
        &writer,
        &mut |_| async {},
    )
    .await
    .unwrap();
    writer.finish().await.unwrap();

    assert_eq!(
        outcome,
        ToolBatchOrchestratorOutcome::ContinueTurnLoop {
            refresh_context: true
        }
    );
    assert_eq!(write_calls.load(Ordering::SeqCst), 0);
    let skipped = state
        .machine
        .tool_payload_by_call_id("cm-steer:p:0")
        .expect("skipped proposal must record a tool message on Tape");
    assert_eq!(skipped["status"], "skipped_due_to_steering");

    // Verify every Tool message on Tape has a preceding matching Assistant ToolRequest.
    let mut seen_requests = std::collections::HashSet::new();
    for msg in state.machine.messages() {
        match msg {
            crate::tape::Message::Assistant { tool_requests, .. } => {
                for req in tool_requests {
                    seen_requests.insert(req.id.clone());
                }
            }
            crate::tape::Message::Tool { responses } => {
                for resp in responses {
                    assert!(
                        seen_requests.contains(&resp.id),
                        "Tool response `{}` on Tape is missing a preceding Assistant ToolRequest",
                        resp.id
                    );
                }
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn declined_budget_wait_records_synthetic_requests_for_unstamped_codemode_proposals() {
    let cm_calls = Arc::new(AtomicUsize::new(0));
    let write_calls = Arc::new(AtomicUsize::new(0));
    let executed_paths = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut tools = ToolRegistry::new();
    tools.register(StubCodemodeTool {
        calls: Arc::clone(&cm_calls),
        observed_paths: Vec::new(),
        response: json!({
            "success": true,
            "value": "ok",
            "logs": [],
            "proposals": [
                {"kind": "write_file", "path": "/mnt/project/declined_prop.txt", "content": "x"}
            ],
            "dispatched": false
        }),
    });
    tools.register(RecordingFileTool {
        name: "write_file",
        calls: Arc::clone(&write_calls),
        executed_paths: Arc::clone(&executed_paths),
    });

    let mut machine = AgentMachine::new();
    machine.add_user_message("budget decline with unstamped proposal");
    // Limit tool_calls to 1 so `codemode` succeeds and stages its proposal, then `sibling`
    // exhausts tool_calls before the staged proposal's synthetic ToolRequest is recorded.
    let limits = crate::TaskBudgetLimits {
        tool_calls: std::num::NonZeroU64::MIN,
        ..Default::default()
    };
    machine.task_budget = Some(
        crate::agent_machine::task_budget::TaskBudget::start("task-decline".into(), limits, None)
            .await
            .unwrap(),
    );
    let cm_call = NormalizedToolCall {
        id: "cm-budget-decline".into(),
        name: "codemode".into(),
        arguments: json!({"code": "return 1;", "dispatch_proposals": true}),
    };
    let sibling_call = NormalizedToolCall {
        id: "sibling-budget-decline".into(),
        name: "write_file".into(),
        arguments: json!({"path": "/mnt/project/sibling_declined.txt", "content": "y"}),
    };
    machine.add_assistant_message_with_tool_calls_and_reasoning(
        "",
        vec![
            crate::tape::ToolRequest {
                id: cm_call.id.clone(),
                name: cm_call.name.clone(),
                arguments: cm_call.arguments.clone(),
            },
            crate::tape::ToolRequest {
                id: sibling_call.id.clone(),
                name: sibling_call.name.clone(),
                arguments: sibling_call.arguments.clone(),
            },
        ],
        None,
        None,
        &[],
    );
    let mut state = create_codemode_proposal_state(machine, tools, None, None, "/agent/1").await;
    let cancel = CancellationToken::new();
    let writer = state.agent_files().begin_tape_generation().await.unwrap();
    let outcome = orchestrate_tool_batch_internal(
        &mut ToolLoopGuard::new(None, 5),
        &mut state,
        &[cm_call, sibling_call],
        ToolOrchestratorInputs {
            explicit_command: false,
            cancel: &cancel,
            steering_broker: None,
        },
        (None, None),
        &writer,
        &mut |_| async {},
    )
    .await
    .unwrap();
    writer.finish().await.unwrap();
    assert_eq!(outcome, ToolBatchOrchestratorOutcome::PauseTurn);

    let request_id = state
        .machine
        .pending_request_ids()
        .into_iter()
        .next()
        .expect("task budget confirmation must be pending");
    handle_submission_with_cancel(
        &mut state,
        Submission::new(Op::Resume {
            request_id,
            content: vec![alan_agent_protocol::ContentPart::structured(
                json!({"choice": "reject"}),
            )],
        }),
        &mut |_| async {},
        &cancel,
    )
    .await
    .unwrap();

    assert_eq!(write_calls.load(Ordering::SeqCst), 0);
    let declined_prop = state
        .machine
        .tool_payload_by_call_id("cm-budget-decline:p:0")
        .expect("declined proposal must record cancelled tool message on Tape");
    assert_eq!(declined_prop["status"], "cancelled");

    let mut seen_requests = std::collections::HashSet::new();
    for msg in state.machine.messages() {
        match msg {
            crate::tape::Message::Assistant { tool_requests, .. } => {
                for req in tool_requests {
                    seen_requests.insert(req.id.clone());
                }
            }
            crate::tape::Message::Tool { responses } => {
                for resp in responses {
                    assert!(
                        seen_requests.contains(&resp.id),
                        "Tool response `{}` on Tape is missing a preceding Assistant ToolRequest",
                        resp.id
                    );
                }
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn budget_expiry_during_codemode_finalization_retains_collected_proposals() {
    let cm_calls = Arc::new(AtomicUsize::new(0));
    let write_calls = Arc::new(AtomicUsize::new(0));
    let executed_paths = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut tools = ToolRegistry::new();
    tools.register(StubCodemodeTool {
        calls: Arc::clone(&cm_calls),
        observed_paths: Vec::new(),
        response: json!({
            "success": true,
            "value": "ok",
            "logs": [],
            "proposals": [
                {"kind": "write_file", "path": "/mnt/project/after_budget_finalize.txt", "content": "kept"}
            ],
            "dispatched": false
        }),
    });
    tools.register(RecordingFileTool {
        name: "write_file",
        calls: Arc::clone(&write_calls),
        executed_paths: Arc::clone(&executed_paths),
    });

    let mut machine = AgentMachine::new();
    machine.add_user_message("budget expires during codemode completion emit");
    let limits = crate::TaskBudgetLimits {
        execution_seconds: Some(std::num::NonZeroU64::MIN),
        ..Default::default()
    };
    machine.task_budget = Some(
        crate::agent_machine::task_budget::TaskBudget::start("task-finalize".into(), limits, None)
            .await
            .unwrap(),
    );
    let cm_call = NormalizedToolCall {
        id: "cm-finalize-budget".into(),
        name: "codemode".into(),
        arguments: json!({"code": "return 1;", "dispatch_proposals": true}),
    };
    machine.add_assistant_message_with_tool_calls_and_reasoning(
        "",
        vec![crate::tape::ToolRequest {
            id: cm_call.id.clone(),
            name: cm_call.name.clone(),
            arguments: cm_call.arguments.clone(),
        }],
        None,
        None,
        &[],
    );
    let mut state = create_codemode_proposal_state(machine, tools, None, None, "/agent/1").await;
    let cancel = CancellationToken::new();
    let writer = state.agent_files().begin_tape_generation().await.unwrap();
    // Delay inside the `ToolCallCompleted` emit callback so the 1s task deadline expires
    // AFTER `codemode` finishes and populates `call_proposals` (with `dispatched: true`),
    // causing `TaskBudget::run` to return `Err(Exhausted)` once `execute_allowed_tool_call` ends.
    let outcome = orchestrate_tool_batch_internal(
        &mut ToolLoopGuard::new(None, 5),
        &mut state,
        std::slice::from_ref(&cm_call),
        ToolOrchestratorInputs {
            explicit_command: false,
            cancel: &cancel,
            steering_broker: None,
        },
        (None, None),
        &writer,
        &mut |event| async move {
            if matches!(
                event,
                Event::ToolCallCompleted {
                    name: Some(ref name),
                    ..
                } if name == "codemode"
            ) {
                tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
            }
        },
    )
    .await
    .unwrap();
    writer.finish().await.unwrap();

    assert_eq!(outcome, ToolBatchOrchestratorOutcome::PauseTurn);
    assert_eq!(cm_calls.load(Ordering::SeqCst), 1);
    assert_eq!(write_calls.load(Ordering::SeqCst), 0);
    let cm_payload = state
        .machine
        .tool_payload_by_call_id("cm-finalize-budget")
        .expect("codemode result must be on Tape");
    assert_eq!(cm_payload["dispatched"], true);

    let request_id = state
        .machine
        .pending_request_ids()
        .into_iter()
        .next()
        .expect("task budget confirmation must be pending");
    handle_submission_with_cancel(
        &mut state,
        Submission::new(Op::Resume {
            request_id,
            content: vec![alan_agent_protocol::ContentPart::structured(
                json!({"choice": "approve"}),
            )],
        }),
        &mut |_| async {},
        &cancel,
    )
    .await
    .unwrap();

    assert_eq!(
        cm_calls.load(Ordering::SeqCst),
        1,
        "codemode must not rerun"
    );
    assert_eq!(
        *executed_paths.lock().unwrap(),
        vec!["/mnt/project/after_budget_finalize.txt"],
        "collected proposal must execute after approving the budget extension"
    );
}
