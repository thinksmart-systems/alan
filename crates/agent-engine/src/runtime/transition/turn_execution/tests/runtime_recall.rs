use super::*;

#[tokio::test]
async fn test_run_turn_includes_runtime_recall_bundle_for_identity_query() {
    let temp = tempfile::TempDir::new().unwrap();
    let definition_root = temp.path().join("repo");
    let memory_dir = definition_root.join("memory-store");
    crate::prompts::ensure_memory_store_layout_at(&memory_dir).unwrap();
    std::fs::write(
        memory_dir.join("USER.md"),
        "# User Memory\n- Favorite runtime marker: ALAN_IDENTITY_RECALL\n",
    )
    .unwrap();

    let seen_system_prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut state = create_test_state_with_provider(
        RecordingToolCallProvider::new(
            Vec::new(),
            "ALAN_IDENTITY_RECALL",
            seen_system_prompts.clone(),
        )
        .with_seen_requests(seen_requests.clone()),
    );
    state.core_config.memory.store_dir = Some(memory_dir);
    state.core_config.memory.routing_mode = crate::config::MemoryRoutingMode::Off;
    state.prompt_cache = prompt_cache_for_definition_root(&definition_root, Vec::new());

    let cancel = CancellationToken::new();
    let mut emit = |_event: Event| async {};
    let result = run_turn_with_cancel(
        &mut state,
        TurnRunKind::NewTurn,
        Some(vec![ContentPart::text(
            "What is my favorite runtime marker?",
        )]),
        &mut emit,
        &cancel,
        None,
    )
    .await;

    assert!(result.is_ok());

    let requests = seen_requests.lock().unwrap();
    let request = requests
        .iter()
        .find(|req| {
            req.messages.iter().any(|msg| {
                msg.role == alan_llm::MessageRole::Context
                    && msg.content.contains("## Runtime Recall Bundle")
            })
        })
        .expect("expected trailing context message with runtime recall bundle");
    assert!(
        !request
            .system_prompt
            .as_deref()
            .unwrap_or_default()
            .contains("## Runtime Recall Bundle")
    );
    let context = request
        .messages
        .iter()
        .rev()
        .find(|msg| msg.role == alan_llm::MessageRole::Context)
        .unwrap();
    assert!(context.content.contains("## Runtime Recall Bundle"));
    assert!(context.content.contains("/memory/USER.md"));
    assert!(context.content.contains("ALAN_IDENTITY_RECALL"));
}

#[tokio::test]
async fn test_run_turn_includes_runtime_recall_bundle_for_continuity_query() {
    let temp = tempfile::TempDir::new().unwrap();
    let definition_root = temp.path().join("repo");
    let memory_dir = definition_root.join("memory-store");
    crate::prompts::ensure_memory_store_layout_at(&memory_dir).unwrap();
    std::fs::write(
        memory_dir.join("handoffs/LATEST.md"),
        "# Latest Handoff\n- Continuity marker: ALAN_CONTINUITY_RECALL\n",
    )
    .unwrap();
    std::fs::create_dir_all(memory_dir.join("episodic/2026/04/15")).unwrap();
    std::fs::write(
        memory_dir.join("episodic/2026/04/15/process-1.md"),
        "# Agent Process Activity\n- Continuity marker: ALAN_CONTINUITY_RECALL\n",
    )
    .unwrap();

    let seen_system_prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut state = create_test_state_with_provider(
        RecordingToolCallProvider::new(
            Vec::new(),
            "ALAN_CONTINUITY_RECALL",
            seen_system_prompts.clone(),
        )
        .with_seen_requests(seen_requests.clone()),
    );
    state.core_config.memory.store_dir = Some(memory_dir);
    state.core_config.memory.routing_mode = crate::config::MemoryRoutingMode::Off;
    state.prompt_cache = prompt_cache_for_definition_root(&definition_root, Vec::new());

    let cancel = CancellationToken::new();
    let mut emit = |_event: Event| async {};
    let result = run_turn_with_cancel(
        &mut state,
        TurnRunKind::NewTurn,
        Some(vec![ContentPart::text(
            "What was the previous Agent Process doing?",
        )]),
        &mut emit,
        &cancel,
        None,
    )
    .await;

    assert!(result.is_ok());

    let requests = seen_requests.lock().unwrap();
    let request = requests
        .iter()
        .find(|req| {
            req.messages.iter().any(|msg| {
                msg.role == alan_llm::MessageRole::Context
                    && msg.content.contains("## Runtime Recall Bundle")
            })
        })
        .expect("expected trailing context message with runtime recall bundle");
    assert!(
        !request
            .system_prompt
            .as_deref()
            .unwrap_or_default()
            .contains("## Runtime Recall Bundle")
    );
    let context = request
        .messages
        .iter()
        .rev()
        .find(|msg| msg.role == alan_llm::MessageRole::Context)
        .unwrap();
    assert!(context.content.contains("## Runtime Recall Bundle"));
    assert!(context.content.contains("/memory/handoffs/LATEST.md"));
    assert!(
        context
            .content
            .contains("/memory/episodic/2026/04/15/process-1.md")
    );
    assert!(context.content.contains("ALAN_CONTINUITY_RECALL"));
}

#[tokio::test]
async fn test_run_turn_includes_runtime_recall_bundle_for_recent_query_fallback() {
    let temp = tempfile::TempDir::new().unwrap();
    let definition_root = temp.path().join("repo");
    let memory_dir = definition_root.join("memory-store");
    crate::prompts::ensure_memory_store_layout_at(&memory_dir).unwrap();
    std::fs::create_dir_all(memory_dir.join("episodic/2026/04/16")).unwrap();
    for index in 1..=4 {
        std::fs::write(
            memory_dir.join(format!("topics/recent-match-{index}.md")),
            format!("# Topic Note\nwe did document topic match {index}\n"),
        )
        .unwrap();
    }
    std::fs::write(
        memory_dir.join("daily/2026-04-16.md"),
        "## 2026-04-16\nALAN_RECENT_RECALL\n",
    )
    .unwrap();
    for index in 1..=4 {
        std::fs::write(
            memory_dir.join(format!("episodic/2026/04/16/process-{index}.md")),
            format!("# Agent Process Activity\nALAN_RECENT_RECALL_{index}\n"),
        )
        .unwrap();
    }

    let seen_system_prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut state = create_test_state_with_provider(
        RecordingToolCallProvider::new(
            Vec::new(),
            "ALAN_RECENT_RECALL_4",
            seen_system_prompts.clone(),
        )
        .with_seen_requests(seen_requests.clone()),
    );
    state.core_config.memory.store_dir = Some(memory_dir);
    state.core_config.memory.routing_mode = crate::config::MemoryRoutingMode::Off;
    state.prompt_cache = prompt_cache_for_definition_root(&definition_root, Vec::new());

    let cancel = CancellationToken::new();
    let mut emit = |_event: Event| async {};
    let result = run_turn_with_cancel(
        &mut state,
        TurnRunKind::NewTurn,
        Some(vec![ContentPart::text("What did we do yesterday?")]),
        &mut emit,
        &cancel,
        None,
    )
    .await;

    assert!(result.is_ok());

    let requests = seen_requests.lock().unwrap();
    let request = requests
        .iter()
        .find(|req| {
            req.messages.iter().any(|msg| {
                msg.role == alan_llm::MessageRole::Context
                    && msg.content.contains("## Runtime Recall Bundle")
            })
        })
        .expect("expected trailing context message with runtime recall bundle");
    assert!(
        !request
            .system_prompt
            .as_deref()
            .unwrap_or_default()
            .contains("## Runtime Recall Bundle")
    );
    let context = request
        .messages
        .iter()
        .rev()
        .find(|msg| msg.role == alan_llm::MessageRole::Context)
        .unwrap();
    assert!(context.content.contains("## Runtime Recall Bundle"));
    assert!(context.content.contains("/memory/daily/2026-04-16.md"));
    assert!(
        context
            .content
            .contains("/memory/episodic/2026/04/16/process-4.md")
    );
    assert!(context.content.contains("ALAN_RECENT_RECALL_4"));
    assert!(!context.content.contains("/memory/topics/recent-match-4.md"));
}

#[tokio::test]
async fn test_run_turn_pre_turn_compaction_accounts_for_runtime_recall_budget() {
    let temp = tempfile::TempDir::new().unwrap();
    let definition_root = temp.path().join("repo");
    let memory_dir = definition_root.join("memory-store");
    crate::prompts::ensure_memory_store_layout_at(&memory_dir).unwrap();
    std::fs::write(
        memory_dir.join("USER.md"),
        format!(
            "# User Memory\n- Favorite runtime marker: {}\n",
            "ALAN_PRETURN_RECALL ".repeat(80)
        ),
    )
    .unwrap();

    let seen_system_prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut state = create_test_state_with_provider(
        RecordingToolCallProvider::new(
            Vec::new(),
            "COMPACTED_FOR_RECALL",
            seen_system_prompts.clone(),
        )
        .with_seen_requests(seen_requests.clone()),
    );
    state.core_config.memory.store_dir = Some(memory_dir.clone());
    state.core_config.memory.routing_mode = crate::config::MemoryRoutingMode::Off;
    state.prompt_cache = prompt_cache_for_definition_root(&definition_root, Vec::new());
    state
        .prompt_cache
        .set_system_prompt_mode(crate::SystemPromptMode::Replace {
            prompt: "Recall.".into(),
        });
    state.runtime_config.compaction_keep_last = 2;
    state.runtime_config.compaction_trigger_messages = usize::MAX;
    state.runtime_config.compaction_soft_trigger_ratio = 1.0;
    state.runtime_config.compaction_hard_trigger_ratio = 1.0;
    for idx in 0..2 {
        state
            .machine
            .add_user_message(&format!("Earlier user context {idx} {}", "u".repeat(3200)));
        state.machine.add_assistant_message(
            &format!("Earlier assistant context {idx} {}", "a".repeat(3200)),
            None,
        );
    }

    let user_input = vec![ContentPart::text("What is my favorite runtime marker?")];
    let turn_recall_bundle = crate::runtime::memory_recall::build_turn_recall_bundle(
        Some(memory_dir.as_path()),
        Some(&user_input),
    );
    let pending_prompt_tokens = estimate_pending_turn_prompt_tokens(
        Some(&user_input),
        turn_recall_bundle.as_deref(),
        None,
        None,
    );
    assert!(pending_prompt_tokens > 0);

    let base_prompt_tokens = state.machine.estimated_prompt_tokens();
    state.runtime_config.context_window_tokens =
        (base_prompt_tokens + pending_prompt_tokens - 1) as u32;

    let cancel = CancellationToken::new();
    let mut emit = |_event: Event| async {};
    let result = run_turn_with_cancel(
        &mut state,
        TurnRunKind::NewTurn,
        Some(user_input),
        &mut emit,
        &cancel,
        None,
    )
    .await;

    assert!(result.is_ok());
    assert_eq!(state.machine.tape_summary(), Some("COMPACTED_FOR_RECALL"));

    let requests = seen_requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let request = requests
        .iter()
        .find(|req| {
            req.messages.iter().any(|msg| {
                msg.role == alan_llm::MessageRole::Context
                    && msg.content.contains("## Runtime Recall Bundle")
            })
        })
        .expect("expected trailing context message with runtime recall bundle");
    assert!(
        !request
            .system_prompt
            .as_deref()
            .unwrap_or_default()
            .contains("## Runtime Recall Bundle")
    );
    let context = request
        .messages
        .iter()
        .rev()
        .find(|msg| msg.role == alan_llm::MessageRole::Context)
        .unwrap();
    assert!(context.content.contains("ALAN_PRETURN_RECALL"));
    assert_eq!(state.machine.drain_deferred_runtime_actions().len(), 1);
}

#[tokio::test]
async fn test_run_turn_omits_runtime_recall_bundle_when_memory_disabled() {
    let temp = tempfile::TempDir::new().unwrap();
    let definition_root = temp.path().join("repo");
    let memory_dir = definition_root.join("memory-store");
    crate::prompts::ensure_memory_store_layout_at(&memory_dir).unwrap();
    std::fs::write(
        memory_dir.join("USER.md"),
        "# User Memory\n- Favorite runtime marker: ALAN_DISABLED_RECALL\n",
    )
    .unwrap();

    let seen_system_prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut state = create_test_state_with_provider(RecordingToolCallProvider::new(
        Vec::new(),
        "ok",
        seen_system_prompts.clone(),
    ));
    state.core_config.memory.store_dir = Some(memory_dir);
    state.core_config.memory.enabled = false;
    state.prompt_cache = prompt_cache_for_definition_root(&definition_root, Vec::new());

    let cancel = CancellationToken::new();
    let mut emit = |_event: Event| async {};
    let result = run_turn_with_cancel(
        &mut state,
        TurnRunKind::NewTurn,
        Some(vec![ContentPart::text(
            "What is my favorite runtime marker?",
        )]),
        &mut emit,
        &cancel,
        None,
    )
    .await;

    assert!(result.is_ok());

    let system_prompts = seen_system_prompts.lock().unwrap();
    let request_prompt = system_prompts.last().expect("expected system prompt");
    assert!(!request_prompt.contains("## Runtime Recall Bundle"));
    assert!(!request_prompt.contains("ALAN_DISABLED_RECALL"));
}

#[tokio::test]
async fn test_run_turn_keeps_system_prompt_static_and_deduplicates_bootstrapped_memory_across_turns()
 {
    let temp = tempfile::TempDir::new().unwrap();
    let definition_root = temp.path().join("repo");
    let memory_dir = definition_root.join("memory-store");
    crate::prompts::ensure_memory_store_layout_at(&memory_dir).unwrap();
    std::fs::write(
        memory_dir.join("USER.md"),
        "# User Memory\n- Bootstrapped identity key: BOOTSTRAP_IDENTITY_99\n",
    )
    .unwrap();
    std::fs::write(
        memory_dir.join("topics/topic-alpha.md"),
        "# Topic Alpha\n- Alpha architecture detail: ALPHA_ONLY_44\n",
    )
    .unwrap();
    std::fs::write(
        memory_dir.join("topics/topic-beta.md"),
        "# Topic Beta\n- Beta protocol detail: BETA_ONLY_55\n",
    )
    .unwrap();

    let seen_system_prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut state = create_test_state_with_provider(
        RecordingToolCallProvider::new(Vec::new(), "acknowledged", seen_system_prompts.clone())
            .with_seen_requests(seen_requests.clone()),
    );
    state.core_config.memory.store_dir = Some(memory_dir.clone());
    state.core_config.memory.routing_mode = crate::config::MemoryRoutingMode::Off;
    state.prompt_cache = prompt_cache_for_definition_root(&definition_root, Vec::new());
    state.prompt_cache.set_memory_store_dir(Some(memory_dir));

    let cancel = CancellationToken::new();
    let mut emit = |_event: Event| async {};
    run_turn_with_cancel(
        &mut state,
        TurnRunKind::NewTurn,
        Some(vec![ContentPart::text(
            "What is my identity key and ALPHA_ONLY_44?",
        )]),
        &mut emit,
        &cancel,
        None,
    )
    .await
    .unwrap();
    run_turn_with_cancel(
        &mut state,
        TurnRunKind::NewTurn,
        Some(vec![ContentPart::text("Tell me about BETA_ONLY_55")]),
        &mut emit,
        &cancel,
        None,
    )
    .await
    .unwrap();

    let requests = seen_requests.lock().unwrap();
    // Each turn executes 1 generation + optional deferred calls; filter main turns that have user messages.
    let turn_requests: Vec<_> = requests
        .iter()
        .filter(|req| !req.messages.is_empty())
        .collect();
    assert_eq!(turn_requests.len(), 2);
    assert_eq!(
        turn_requests[0].system_prompt, turn_requests[1].system_prompt,
        "system_prompt prefix must stay byte-identical across turns when recall changes"
    );
    let sys = turn_requests[0].system_prompt.as_deref().unwrap();
    assert!(sys.contains("BOOTSTRAP_IDENTITY_99"));
    assert!(!sys.contains("## Runtime Recall Bundle"));

    let ctx0 = turn_requests[0]
        .messages
        .iter()
        .rev()
        .find(|msg| msg.role == alan_llm::MessageRole::Context)
        .expect("turn 1 trailing recall context");
    assert!(ctx0.content.contains("ALPHA_ONLY_44"));
    assert!(
        !ctx0.content.contains("/memory/USER.md"),
        "already-bootstrapped USER.md must not be duplicated into Runtime Recall Bundle"
    );

    let ctx1 = turn_requests[1]
        .messages
        .iter()
        .rev()
        .find(|msg| msg.role == alan_llm::MessageRole::Context)
        .expect("turn 2 trailing recall context");
    assert!(ctx1.content.contains("BETA_ONLY_55"));
}

#[tokio::test]
async fn test_maybe_compact_mid_turn_accounts_for_runtime_prompt_overhead() {
    let mut state =
        create_test_state_with_provider(ContentMockProvider::new("MID_TURN_COMPACTION_SUMMARY"));
    state.runtime_config.compaction_keep_last = 2;
    state.runtime_config.compaction_trigger_messages = usize::MAX;
    state.runtime_config.compaction_soft_trigger_ratio = 1.0;
    state.runtime_config.compaction_hard_trigger_ratio = 1.0;
    for idx in 0..3 {
        state
            .machine
            .add_user_message(&format!("Mid-turn user context {idx} {}", "u".repeat(220)));
        state.machine.add_assistant_message(
            &format!("Mid-turn assistant context {idx} {}", "a".repeat(220)),
            None,
        );
    }

    let pending_schema_instruction = format!(
        "Retry with a corrected answer and preserve tool intent.\n{}",
        "schema-overhead ".repeat(80)
    );
    let additional_prompt_tokens = estimate_request_prompt_overhead_tokens(
        None,
        Some(pending_schema_instruction.as_str()),
        None,
        None,
    );
    assert!(additional_prompt_tokens > 0);

    let base_prompt_tokens = state.machine.estimated_prompt_tokens();
    state.runtime_config.context_window_tokens =
        (base_prompt_tokens + additional_prompt_tokens - 1) as u32;

    let cancel = CancellationToken::new();
    let mut emit = |_event: Event| async {};
    let result = maybe_compact_mid_turn_if_needed(
        &mut state,
        &mut emit,
        &cancel,
        additional_prompt_tokens,
        "",
        &[],
    )
    .await;

    assert!(result.is_ok());
    let summary = state.machine.tape_summary().unwrap();
    assert!(summary.contains("Mid-turn user context 0"));
    assert_eq!(summary.lines().last(), Some("MID_TURN_COMPACTION_SUMMARY"));
    assert!(state.machine.estimated_prompt_tokens() < base_prompt_tokens);
    assert_eq!(state.machine.compactions_this_turn(), 1);
}

type TurnSystem1ScoreFn = Arc<dyn Fn(usize, &str) -> f64 + Send + Sync>;

#[derive(Clone)]
struct TurnSystem1RecallMock {
    decide_calls: Arc<AtomicUsize>,
    score_for_path: TurnSystem1ScoreFn,
}

#[async_trait]
impl LlmProvider for TurnSystem1RecallMock {
    async fn generate(
        &mut self,
        _request: GenerationRequest,
    ) -> anyhow::Result<GenerationResponse> {
        anyhow::bail!("unexpected generate on calibrated system1 mock")
    }

    async fn chat(&mut self, _system: Option<&str>, _user: &str) -> anyhow::Result<String> {
        anyhow::bail!("unused")
    }

    async fn generate_stream(
        &mut self,
        _request: GenerationRequest,
    ) -> anyhow::Result<tokio::sync::mpsc::Receiver<StreamChunk>> {
        anyhow::bail!("unused")
    }

    async fn decide(
        &mut self,
        request: alan_llm::DecisionRequest,
    ) -> anyhow::Result<alan_llm::DecisionResponse> {
        let call_index = self.decide_calls.fetch_add(1, Ordering::SeqCst);
        let mut path_by_id = std::collections::BTreeMap::new();
        if let Some(cards) = request.state.get("candidates").and_then(|v| v.as_array()) {
            for card in cards {
                if let (Some(id), Some(path)) = (
                    card.get("id").and_then(|v| v.as_str()),
                    card.get("path").and_then(|v| v.as_str()),
                ) {
                    path_by_id.insert(id.to_string(), path.to_string());
                }
            }
        }
        let mut answers = std::collections::BTreeMap::new();
        for qid in request.questions.keys() {
            let path = path_by_id.get(qid).map(String::as_str).unwrap_or("");
            let score = (self.score_for_path)(call_index, path).clamp(0.0, 1.0);
            let (p_irr, p_help, p_ess) = if score <= 0.5 {
                let p_help = 2.0 * score;
                (1.0 - p_help, p_help, 0.0)
            } else {
                let p_ess = 2.0 * (score - 0.5);
                (0.0, 1.0 - p_ess, p_ess)
            };
            answers.insert(
                qid.clone(),
                alan_llm::DecisionAnswer::Score {
                    expected_score: score,
                    probabilities: std::collections::BTreeMap::from([
                        ("irrelevant".to_string(), p_irr),
                        ("helpful".to_string(), p_help),
                        ("essential".to_string(), p_ess),
                    ]),
                    confidence: 0.9,
                },
            );
        }
        Ok(alan_llm::DecisionResponse {
            model: "system1-router-v1".to_string(),
            provider: "typesafe".to_string(),
            calibration: alan_llm::CalibrationKind::Calibrated,
            answers,
            usage: None,
        })
    }

    fn supports_decisions(&self) -> bool {
        true
    }

    fn decision_calibration(&self) -> Option<alan_llm::CalibrationKind> {
        Some(alan_llm::CalibrationKind::Calibrated)
    }

    fn provider_name(&self) -> &'static str {
        "typesafe"
    }
}

#[tokio::test]
async fn test_run_turn_system1_memory_routing_preserves_kv_cache_prefix_and_records_rollout() {
    let temp = tempfile::TempDir::new().unwrap();
    let definition_root = temp.path().join("repo");
    let memory_dir = definition_root.join("memory-store");
    let rollout_dir = temp.path().join("rollouts");
    std::fs::create_dir_all(&rollout_dir).unwrap();
    crate::prompts::ensure_memory_store_layout_at(&memory_dir).unwrap();
    let sentinel_body = "SEMANTIC_VERTEX_BACKOFF_SENTINEL";
    std::fs::write(
        memory_dir.join("topics/vertex-oauth.md"),
        format!("# Vertex OAuth\n{sentinel_body}\n"),
    )
    .unwrap();
    std::fs::write(
        memory_dir.join("topics/generic-config.md"),
        "# Config\nGeneric unrelated config note.\n",
    )
    .unwrap();

    let seen_system_prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let main_provider =
        RecordingToolCallProvider::new(Vec::new(), "Acknowledged.", seen_system_prompts.clone())
            .with_seen_requests(seen_requests.clone());

    let decide_calls = Arc::new(AtomicUsize::new(0));
    let s1_provider = TurnSystem1RecallMock {
        decide_calls: decide_calls.clone(),
        // Turn 1 (call 0): select semantic topic; Turn 2 (call 1): abstain on all candidates.
        score_for_path: Arc::new(|call_idx, path| {
            if call_idx == 0 && path == "topics/vertex-oauth.md" {
                0.92
            } else {
                0.10
            }
        }),
    };

    let (mut config, _machine, _tools, mut namespace, procfs) =
        turn_test_fixture_parts(main_provider, ToolRegistry::new());
    let s1_llmfs = Arc::new(alan_llmfs::LlmFs::new());
    s1_llmfs.register_connection_profile(
        "s1",
        alan_llmfs::ConnectionProfile::new("typesafe", "system1-router-v1", "cred-s1"),
        Box::new(s1_provider),
    );
    let s1_subtree = alan_ap::InProcessTransport::new(Arc::new(alan_llmfs::SubtreeFs::new(
        Arc::new(s1_llmfs.operation_view()),
        "connections/s1",
    )));
    namespace.mount(
        "/mnt/llm/system1",
        s1_subtree,
        alan_kernel::Access::ReadWrite,
    );
    let spawn_namespace = namespace.clone();
    namespace.mount(
        "/proc",
        alan_ap::InProcessTransport::new(Arc::new(procfs.for_spawner(
            None,
            spawn_namespace,
            alan_kernel::Credentials::user("root-agent"),
        ))),
        alan_kernel::Access::ReadWrite,
    );

    config.memory.enabled = true;
    config.memory.store_dir = Some(memory_dir);
    config.memory.routing_mode = crate::config::MemoryRoutingMode::Active;

    let machine = AgentMachine::new_with_recorder_in_dir("/proc/1", "mock-model", &rollout_dir)
        .await
        .unwrap();
    let rollout_path = machine.rollout_path().unwrap().to_path_buf();

    let mut state = finish_turn_test_fixture(config, machine, namespace).0;
    state.prompt_cache = prompt_cache_for_definition_root(&definition_root, Vec::new());

    let cancel = CancellationToken::new();
    let mut emit = |_event: Event| async {};

    // Turn 1: semantic match selected by System 1 -> injected into trailing context only.
    run_turn_with_cancel(
        &mut state,
        TurnRunKind::NewTurn,
        Some(vec![ContentPart::text(
            "Follow the rule we agreed on for that login failure.",
        )]),
        &mut emit,
        &cancel,
        None,
    )
    .await
    .unwrap();

    // Turn 2: System 1 abstains -> no Runtime Recall Bundle injected, system prompt unchanged.
    run_turn_with_cancel(
        &mut state,
        TurnRunKind::NewTurn,
        Some(vec![ContentPart::text("Fix the generic config typo.")]),
        &mut emit,
        &cancel,
        None,
    )
    .await
    .unwrap();

    assert_eq!(decide_calls.load(Ordering::SeqCst), 2);
    let requests = seen_requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);

    // KV-cache prefix stability: system_prompt never contains dynamic recall and stays identical.
    let sp0 = requests[0].system_prompt.as_deref().unwrap_or_default();
    let sp1 = requests[1].system_prompt.as_deref().unwrap_or_default();
    assert!(!sp0.contains("## Runtime Recall Bundle"));
    assert_eq!(sp0, sp1, "system prompt prefix must remain KV-cache stable");

    // Turn 1 trailing context contains the System 1-selected semantic topic.
    let turn1_ctx = requests[0]
        .messages
        .iter()
        .rev()
        .find(|m| m.role == alan_llm::MessageRole::Context)
        .expect("turn 1 trailing recall context");
    assert!(turn1_ctx.content.contains("## Runtime Recall Bundle"));
    assert!(turn1_ctx.content.contains("/memory/topics/vertex-oauth.md"));
    assert!(turn1_ctx.content.contains(sentinel_body));

    // Turn 2 abstained: no Runtime Recall Bundle in trailing context.
    assert!(!requests[1].messages.iter().any(|m| {
        m.role == alan_llm::MessageRole::Context && m.content.contains("## Runtime Recall Bundle")
    }));

    // Verify redacted rollout events.
    state.machine.flush_recorder().await.unwrap();
    let items = RolloutRecorder::load_history(&rollout_path).await.unwrap();
    let recall_events: Vec<_> = items
        .iter()
        .filter_map(|item| match item {
            RolloutItem::Event(ev)
                if ev.event_type
                    == crate::runtime::memory_recall::system1_routing::MEMORY_RECALL_DECISION_ROLLOUT_EVENT =>
            {
                Some(&ev.payload)
            }
            _ => None,
        })
        .collect();
    assert_eq!(recall_events.len(), 2);
    assert_eq!(recall_events[0]["mode"], "active");
    assert_eq!(recall_events[0]["applied"], true);
    assert_eq!(recall_events[0]["abstained"], false);
    assert_eq!(
        recall_events[0]["selected_paths"],
        json!(["topics/vertex-oauth.md"])
    );
    assert_eq!(recall_events[1]["applied"], true);
    assert_eq!(recall_events[1]["abstained"], true);
    assert_eq!(recall_events[1]["selected_paths"], json!([]));
    for payload in recall_events {
        let serialized = serde_json::to_string(payload).unwrap();
        assert!(
            !serialized.contains(sentinel_body),
            "rollout event must never log raw memory excerpts"
        );
    }
}
