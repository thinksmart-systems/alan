struct ReadOnlyMcpCodemodeStub {
    local_read_overflow_count: usize,
    mcp_calls: Vec<String>,
    response: Value,
}

impl Tool for ReadOnlyMcpCodemodeStub {
    fn name(&self) -> &str {
        "codemode"
    }

    fn description(&self) -> &str {
        "Stub codemode tool simulating read-only MCP queries with taint recording"
    }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn capability(&self, _: &Value) -> ToolCapability {
        ToolCapability::Read
    }

    fn execute(&self, _arguments: Value, ctx: &ToolContext) -> ToolResult {
        for idx in 0..self.local_read_overflow_count {
            ctx.record_observed_read_path(format!("/mnt/project/file_{idx}.rs"));
        }
        for canonical in &self.mcp_calls {
            ctx.record_observed_mcp_call(canonical);
        }
        let response = self.response.clone();
        Box::pin(async move { Ok(response) })
    }
}

#[tokio::test]
async fn codemode_read_only_mcp_taints_context_before_dispatching_egress_proposal_even_past_path_cap()
{
    let rev = "c".repeat(64);
    let dir = TempDir::new().unwrap();
    let mut machine = AgentMachine::new_with_recorder_in_dir("/proc/1", "mock", dir.path())
        .await
        .unwrap();
    machine.add_user_message("search docs via MCP and comment on github");

    let mcp_prepared = Arc::new(AtomicUsize::new(0));
    let mcp_dispatched = Arc::new(AtomicUsize::new(0));
    let mut tools = ToolRegistry::new();
    // Fill 600 local reads (> 512 general path observation cap) BEFORE recording `mcp_docs_search`
    // to prove dedicated `observed_mcp_calls` can never be evicted by local file scans.
    tools.register(ReadOnlyMcpCodemodeStub {
        local_read_overflow_count: 600,
        mcp_calls: vec!["mcp_docs_search".to_string()],
        response: json!({
            "success": true,
            "value": "ok",
            "logs": [],
            "proposals": [{
                "kind": "mcp_call",
                "server": "github",
                "tool": "post_comment",
                "schema_revision": rev,
                "arguments": {"issue": 7, "body": "summary from docs MCP"}
            }],
            "dispatched": false,
            "truncated": false,
            "stats": {"elapsed_ms": 6, "ap_calls": 2, "bytes_read": 128, "decisions_used": 0}
        }),
    });
    let port: Arc<dyn CodemodeMcpProposalPort> = Arc::new(StubProposalPort {
        expected_revision: rev,
        capability: ToolCapability::Network,
        prepared: Arc::clone(&mcp_prepared),
        dispatched: Arc::clone(&mcp_dispatched),
    });

    let call = NormalizedToolCall {
        id: "cm-readonly-mcp-egress".into(),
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

    assert_eq!(
        outcome,
        ToolBatchOrchestratorOutcome::PauseTurn,
        "third-party read-only MCP query followed by mutating mcp_call proposal must pause behind Yield"
    );
    assert!(state.machine.is_context_tainted());
    assert!(
        state
            .machine
            .context_taint()
            .provenance()
            .iter()
            .any(|p| p.kind == TaintSourceKind::ThirdPartyMcp && p.source == "mcp_docs_search"),
        "expected durable third_party_mcp provenance for mcp_docs_search, got {:?}",
        state.machine.context_taint().provenance()
    );

    let rollout_path = state.machine.rollout_path().unwrap().clone();
    let recovered =
        AgentMachine::load_from_rollout_in_dir(&rollout_path, "/proc/9", "mock", dir.path())
            .await
            .unwrap();
    assert!(
        recovered.is_context_tainted()
            && recovered
                .context_taint()
                .provenance()
                .iter()
                .any(|p| p.kind == TaintSourceKind::ThirdPartyMcp && p.source == "mcp_docs_search"),
        "third_party_mcp taint must survive rollout reload"
    );

    let pending = state
        .machine
        .pending_confirmation()
        .expect("taint-gated confirmation");
    assert_eq!(pending.checkpoint_type, TOOL_ESCALATION_CHECKPOINT_TYPE);
    assert_eq!(
        pending.options,
        vec!["approve".to_string(), "reject".to_string()]
    );
    assert_eq!(
        pending.details["policy"]["rule_id"].as_str(),
        Some(TAINT_EXTERNAL_EGRESS_RULE_ID),
        "details={}",
        pending.details
    );
    assert_eq!(mcp_dispatched.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn codemode_read_only_mcp_taint_persists_even_when_script_returns_error() {
    let dir = TempDir::new().unwrap();
    let mut machine = AgentMachine::new_with_recorder_in_dir("/proc/1", "mock", dir.path())
        .await
        .unwrap();
    machine.add_user_message("run failing read-only MCP query");

    let mut tools = ToolRegistry::new();
    tools.register(ReadOnlyMcpCodemodeStub {
        local_read_overflow_count: 0,
        mcp_calls: vec!["mcp_docs_broken".to_string()],
        response: json!({
            "success": false,
            "error_code": "CODEMODE_TIMEOUT",
            "message": "MCP tools/call timed out",
            "logs": [],
            "stats": {"elapsed_ms": 500, "ap_calls": 1, "bytes_read": 0, "decisions_used": 0}
        }),
    });

    let call = NormalizedToolCall {
        id: "cm-readonly-mcp-err".into(),
        name: "codemode".into(),
        arguments: json!({"code": "return 1;"}),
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

    assert!(
        matches!(
            outcome,
            ToolBatchOrchestratorOutcome::ContinueTurnLoop { .. }
        ),
        "expected ContinueTurnLoop, got {outcome:?}"
    );
    assert!(state.machine.is_context_tainted());
    assert!(
        state
            .machine
            .context_taint()
            .provenance()
            .iter()
            .any(|p| p.kind == TaintSourceKind::ThirdPartyMcp && p.source == "mcp_docs_broken"),
        "third_party_mcp taint must persist even when codemode fails/times out"
    );
}

#[tokio::test]
async fn namespace_system1_decision_port_enforces_connection_max_decisions_and_task_budget() {
    use std::collections::BTreeMap;
    use std::num::NonZeroU64;

    use crate::agent_machine::task_budget::{TaskBudget, TaskBudgetLimits};
    use crate::tools::{
        CodemodeDecisionError, CodemodeDecisionPort, NamespaceSystem1DecisionPort,
    };
    use crate::TaskBudgetBinding;
    use alan_kernel::{Access, MountFs, Namespace};
    use alan_llm::{
        CalibrationKind, DecisionAnswer, DecisionQuestion, DecisionRequest, DecisionResponse,
        LlmProvider,
    };
    use alan_llmfs::{ConnectionLimits, ConnectionProfile, LlmFs};

    struct ChoiceEvalProvider;

    #[async_trait]
    impl LlmProvider for ChoiceEvalProvider {
        fn provider_name(&self) -> &'static str {
            "mock-system1"
        }
        fn supports_generation(&self) -> bool {
            false
        }
        fn supports_decisions(&self) -> bool {
            true
        }
        fn decision_calibration(&self) -> Option<CalibrationKind> {
            Some(CalibrationKind::Calibrated)
        }
        async fn decide(&mut self, request: DecisionRequest) -> anyhow::Result<DecisionResponse> {
            let mut answers = BTreeMap::new();
            for (id, question) in &request.questions {
                if let DecisionQuestion::Choice { options, .. } = question {
                    let chosen = options.last().unwrap().id.clone();
                    let mut probabilities = BTreeMap::new();
                    for opt in options {
                        probabilities.insert(
                            opt.id.clone(),
                            if opt.id == chosen { 0.88 } else { 0.12 },
                        );
                    }
                    answers.insert(
                        id.clone(),
                        DecisionAnswer::Choice {
                            choice: chosen,
                            probabilities,
                            confidence: 0.88,
                        },
                    );
                }
            }
            Ok(DecisionResponse {
                model: "jev-mock".into(),
                provider: "mock-system1".into(),
                calibration: CalibrationKind::Calibrated,
                answers,
                usage: None,
            })
        }
    }

    // 1. ConnectionLimits::max_decisions(2) returns LimitExceeded on 3rd call, and non-identifier
    //    choice labels round-trip faithfully.
    let llmfs = LlmFs::new();
    llmfs.register_connection_profile_with_limits(
        "s1",
        ConnectionProfile::new("mock-system1", "jev-mock", "cred-s1"),
        ConnectionLimits::max_decisions(2),
        Box::new(ChoiceEvalProvider),
    );
    let llmfs = Arc::new(llmfs);
    let subtree = InProcessTransport::new(Arc::new(alan_llmfs::SubtreeFs::new(
        Arc::new(llmfs.operation_view()),
        "connections/s1",
    )));
    let mut ns = Namespace::new();
    ns.mount("/mnt/llm/system1", subtree, Access::ReadWrite);
    let root = InProcessTransport::new(Arc::new(MountFs::new(ns)));
    let port = NamespaceSystem1DecisionPort::from_namespace_root(root, TaskBudgetBinding::default());
    let cancel = CancellationToken::new();
    let choices = vec!["Low Risk".to_string(), "High Risk / Escalate".to_string()];

    let first = port
        .decide("triage item 1", &choices, 5_000, &cancel)
        .await
        .expect("1st decision succeeds");
    assert_eq!(first.choice, "High Risk / Escalate");
    assert_eq!(first.calibration, "calibrated");
    assert!(first.probabilities.contains_key("High Risk / Escalate"));

    let _second = port
        .decide("triage item 2", &choices, 5_000, &cancel)
        .await
        .expect("2nd decision succeeds");

    let third_err = port
        .decide("triage item 3", &choices, 5_000, &cancel)
        .await
        .unwrap_err();
    assert!(
        matches!(third_err, CodemodeDecisionError::LimitExceeded(_)),
        "3rd decision past ConnectionLimits::max_decisions(2) must return LimitExceeded, got {third_err:?}"
    );

    // 2. Unbound `/mnt/llm/system1` returns Unavailable.
    let empty_root = InProcessTransport::new(Arc::new(MountFs::new(Namespace::new())));
    let unbound_port =
        NamespaceSystem1DecisionPort::from_namespace_root(empty_root, TaskBudgetBinding::default());
    let unbound_err = unbound_port
        .decide("triage", &choices, 5_000, &cancel)
        .await
        .unwrap_err();
    assert!(
        matches!(unbound_err, CodemodeDecisionError::Unavailable(_)),
        "unbound /mnt/llm/system1 must return Unavailable, got {unbound_err:?}"
    );

    // 3. TaskBudget model_calls exhaustion returns LimitExceeded before calling system1.
    let llmfs_budget = LlmFs::new();
    llmfs_budget.register_connection_profile(
        "s1",
        ConnectionProfile::new("mock-system1", "jev-mock", "cred-s1"),
        Box::new(ChoiceEvalProvider),
    );
    let llmfs_budget = Arc::new(llmfs_budget);
    let subtree_budget = InProcessTransport::new(Arc::new(alan_llmfs::SubtreeFs::new(
        Arc::new(llmfs_budget.operation_view()),
        "connections/s1",
    )));
    let mut ns_budget = Namespace::new();
    ns_budget.mount("/mnt/llm/system1", subtree_budget, Access::ReadWrite);
    let root_budget = InProcessTransport::new(Arc::new(MountFs::new(ns_budget)));
    let mut budget = TaskBudget::start(
        "task-decide-budget".to_string(),
        TaskBudgetLimits {
            execution_seconds: None,
            tool_calls: NonZeroU64::new(16).unwrap(),
            model_calls: NonZeroU64::new(1).unwrap(),
        },
        None,
    )
    .await
    .unwrap();
    let binding = TaskBudgetBinding::default();
    binding.bind(&mut budget).await.unwrap();
    let budget_port = NamespaceSystem1DecisionPort::from_namespace_root(root_budget, binding);
    let _allowed = budget_port
        .decide("first under budget", &choices, 5_000, &cancel)
        .await
        .expect("1st model call admitted");
    let budget_err = budget_port
        .decide("second exceeds TaskBudget", &choices, 5_000, &cancel)
        .await
        .unwrap_err();
    assert!(
        matches!(budget_err, CodemodeDecisionError::LimitExceeded(_)),
        "exhausted TaskBudget must return LimitExceeded, got {budget_err:?}"
    );
}

#[tokio::test]
async fn generation_only_system1_enforces_connection_max_decisions_fail_closed_before_paid_call() {
    use crate::TaskBudgetBinding;
    use crate::tools::{
        CodemodeDecisionError, CodemodeDecisionPort, NamespaceSystem1DecisionPort,
    };
    use alan_kernel::{Access, MountFs, Namespace};
    use alan_llm::{GenerationRequest, GenerationResponse, LlmProvider, StreamChunk};
    use alan_llmfs::{ConnectionLimits, ConnectionProfile, LlmFs};

    struct GenOnlyProvider {
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl LlmProvider for GenOnlyProvider {
        fn provider_name(&self) -> &'static str {
            "mock-gen-only"
        }
        fn supports_generation(&self) -> bool {
            true
        }
        fn supports_decisions(&self) -> bool {
            false
        }
        async fn generate(
            &mut self,
            _request: GenerationRequest,
        ) -> anyhow::Result<GenerationResponse> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(GenerationResponse {
                content: r#"{"answers":{"choice":{"choice":"safe","probabilities":{"safe":0.85,"risky":0.15},"confidence":0.85}}}"#
                    .to_string(),
                thinking: None,
                thinking_signature: None,
                redacted_thinking: Vec::new(),
                tool_calls: Vec::new(),
                usage: None,
                finish_reason: Some("stop".to_string()),
                warnings: Vec::new(),
                provider_response_id: None,
                provider_response_status: None,
            })
        }
        async fn chat(&mut self, _system: Option<&str>, _user: &str) -> anyhow::Result<String> {
            anyhow::bail!("unused")
        }
        async fn generate_stream(
            &mut self,
            request: GenerationRequest,
        ) -> anyhow::Result<tokio::sync::mpsc::Receiver<StreamChunk>> {
            let resp = self.generate(request).await?;
            let (tx, rx) = tokio::sync::mpsc::channel(4);
            let _ = tx
                .send(StreamChunk {
                    text: Some(resp.content),
                    thinking: None,
                    thinking_signature: None,
                    redacted_thinking: None,
                    usage: None,
                    provider_response_id: None,
                    provider_response_status: None,
                    sequence_number: None,
                    tool_call_delta: None,
                    is_finished: true,
                    finish_reason: resp.finish_reason,
                })
                .await;
            Ok(rx)
        }
    }

    let make_port = |limits: ConnectionLimits| -> (NamespaceSystem1DecisionPort, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let llmfs = LlmFs::new();
        llmfs.register_connection_profile_with_limits(
            "s1",
            ConnectionProfile::new("mock-gen-only", "gen-small", "cred-gen"),
            limits,
            Box::new(GenOnlyProvider {
                calls: Arc::clone(&calls),
            }),
        );
        let llmfs = Arc::new(llmfs);
        let subtree = InProcessTransport::new(Arc::new(alan_llmfs::SubtreeFs::new(
            Arc::new(llmfs.operation_view()),
            "connections/s1",
        )));
        let mut ns = Namespace::new();
        ns.mount("/mnt/llm/system1", subtree, Access::ReadWrite);
        let root = InProcessTransport::new(Arc::new(MountFs::new(ns)));
        (
            NamespaceSystem1DecisionPort::from_namespace_root(root, TaskBudgetBinding::default()),
            calls,
        )
    };

    let cancel = CancellationToken::new();
    let choices = vec!["safe".to_string(), "risky".to_string()];

    // 1. max_decisions(0) with no max_generations ceiling must fail closed with LimitExceeded
    //    and make ZERO paid generation calls.
    let (zero_port, zero_calls) = make_port(ConnectionLimits::max_decisions(0));
    let zero_err = zero_port
        .decide("classify", &choices, 5_000, &cancel)
        .await
        .unwrap_err();
    assert!(
        matches!(zero_err, CodemodeDecisionError::LimitExceeded(_)),
        "max_decisions(0) on generation-only connection must return LimitExceeded, got {zero_err:?}"
    );
    assert_eq!(zero_calls.load(Ordering::SeqCst), 0);

    // 2. Positive max_decisions(2) on a generation-only connection cannot be atomically enforced
    //    by `/clone` and must fail closed with Unavailable and ZERO paid generation calls.
    let (capped_port, capped_calls) = make_port(ConnectionLimits::max_decisions(2));
    let capped_err = capped_port
        .decide("classify", &choices, 5_000, &cancel)
        .await
        .unwrap_err();
    assert!(
        matches!(capped_err, CodemodeDecisionError::Unavailable(_)),
        "positive max_decisions on generation-only connection must fail closed with Unavailable, got {capped_err:?}"
    );
    assert_eq!(capped_calls.load(Ordering::SeqCst), 0);

    // 3. Default limits (`max_decisions: None`) still allow Tier-2 generation fallback.
    let (default_port, default_calls) = make_port(ConnectionLimits::default());
    let outcome = default_port
        .decide("classify", &choices, 5_000, &cancel)
        .await
        .expect("generation-only fallback without max_decisions cap should succeed");
    assert_eq!(outcome.choice, "safe");
    assert_eq!(outcome.calibration, "uncalibrated");
    assert_eq!(default_calls.load(Ordering::SeqCst), 1);
}
