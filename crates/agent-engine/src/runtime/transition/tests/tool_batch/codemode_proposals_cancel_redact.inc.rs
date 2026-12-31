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
                captured.lock().unwrap().push(content);
                Ok(json!({"success": true}))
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
            "content": format!("token={token}")
        })],
        redacted_envelope: json!({
            "success": true,
            "value": "ok",
            "logs": [],
            "proposals": [{
                "kind": "write_file",
                "path": "/mnt/project/fixture.txt",
                "content": "token=[REDACTED]"
            }],
            "dispatched": false,
            "truncated": false
        }),
    });
    tools.register(CapturingWriteTool(Arc::clone(&written)));
    let mut machine = AgentMachine::new();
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
        &mut |_| async {},
    )
    .await
    .unwrap();
    writer.finish().await.unwrap();
    assert_eq!(*written.lock().unwrap(), vec![format!("token={token}")]);
    let tape_cm = state.machine.tool_payload_by_call_id("cm-redact").unwrap();
    let preview_content = tape_cm["proposals"][0]["content"].as_str().unwrap();
    assert!(
        preview_content.contains("[REDACTED") && !preview_content.contains(token),
        "Tape preview copy must remain redacted: {preview_content}"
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
                capability: ToolCapability::Network,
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
    assert_eq!(dispatched.load(Ordering::SeqCst), 0);
    assert!(
        state
            .environment
            .mcp_inbox
            .take("mcp:1", "mcp__github__op1", &json!({"n": 1}))
            .is_err(),
        "already-staged MCP effect #0 must be discarded from McpInbox on cancel"
    );
}
