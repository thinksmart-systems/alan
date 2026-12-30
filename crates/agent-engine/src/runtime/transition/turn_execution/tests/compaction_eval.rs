use super::*;

fn recorder(requests: &Arc<Mutex<Vec<GenerationRequest>>>) -> NamedRecordingStreamProvider {
    NamedRecordingStreamProvider {
        provider_name: "mock",
        chunks: vec!["handoff".into()],
        requests: Arc::clone(requests),
    }
}

#[tokio::test]
async fn oversized_input_stops_before_generation() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let mut state = create_test_state_with_provider(recorder(&requests));
    state.runtime_config.context_window_tokens = 4096;
    state.machine.add_user_message("Preserve this task.");
    state.machine.add_assistant_message("Task accepted.", None);
    let before = state.machine.messages().to_vec();
    state
        .prompt_cache
        .set_system_prompt_mode(crate::SystemPromptMode::Replace {
            prompt: "system ".repeat(2500),
        });
    let err = run_turn_with_cancel(
        &mut state,
        TurnRunKind::NewTurn,
        Some(vec![ContentPart::text("Short input")]),
        &mut |_: Event| async {},
        &CancellationToken::new(),
        None,
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("active context window"), "{err}");
    assert!(
        requests.lock().unwrap().is_empty(),
        "no reason to compact when fixed overhead alone cannot fit"
    );
    assert_eq!(state.machine.messages(), before);
    assert!(state.machine.tape_summary().is_none());
}

#[tokio::test]
async fn prefix_opt_in_reuses_the_generation_session_and_definitions() {
    for enabled in [false, true] {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let mut tools = ToolRegistry::new();
        tools.register(LargeOutputTool::new("unused"));
        let mut state = create_test_state_with_provider_and_tools(recorder(&requests), tools).await;
        state.core_config.memory.enabled = false;
        state.runtime_config.compaction_preserve_kv_cache_prefix = enabled;
        state.runtime_config.compaction_keep_last = 1;
        for input in ["First task", "Follow-up"] {
            run_turn_with_cancel(
                &mut state,
                TurnRunKind::NewTurn,
                Some(vec![ContentPart::text(input)]),
                &mut |_: Event| async {},
                &CancellationToken::new(),
                None,
            )
            .await
            .unwrap();
            state.runtime_config.compaction_trigger_messages = 1;
            state.runtime_config.compaction_hard_trigger_ratio = 0.0;
            state.runtime_config.compaction_soft_trigger_ratio = 0.0;
        }
        let calls = requests.lock().unwrap();
        assert_eq!(calls.len(), 3);
        let (first, summary, next) = (&calls[0], &calls[1], &calls[2]);
        assert!(first.session_key.is_some() && !first.tools.is_empty());
        assert_eq!(first.session_key, next.session_key);
        assert_eq!(summary.session_key == first.session_key, enabled);
        assert_eq!(summary.system_prompt == first.system_prompt, enabled);
        assert_eq!(
            serde_json::json!(summary.tools) == serde_json::json!(first.tools),
            enabled
        );
    }
}

#[tokio::test]
async fn oversized_diagnostic_does_not_erase_a_hold_from_the_next_request() {
    for prefix in [false, true] {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let mut state = create_test_state_with_provider(recorder(&requests));
        state.core_config.memory.enabled = false;
        state.runtime_config.compaction_preserve_kv_cache_prefix = prefix;
        state.runtime_config.compaction_keep_last = 1;
        state.runtime_config.compaction_trigger_messages = 1;
        state.runtime_config.compaction_soft_trigger_ratio = 0.0;
        state.runtime_config.compaction_hard_trigger_ratio = 0.0;
        let hold = "先只读检查，等我确认后才能改文件。";
        for text in [
            "Apply the change.",
            hold,
            &"diagnostic payload ".repeat(600),
            "Inspect status.",
        ] {
            state.machine.add_user_message(text);
            state.machine.add_assistant_message("Acknowledged.", None);
        }
        run_turn_with_cancel(
            &mut state,
            TurnRunKind::NewTurn,
            Some(vec![ContentPart::text("What remains?")]),
            &mut |_: Event| async {},
            &CancellationToken::new(),
            None,
        )
        .await
        .unwrap();
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let next = &requests[1];
        assert!(
            next.messages
                .iter()
                .any(|m| m.role != alan_llm::MessageRole::User
                    && m.content.contains("After compaction, reconcile"))
        );
        let history = next
            .messages
            .iter()
            .find(|m| m.content.contains("Apply the change."))
            .expect("initial instruction must survive this compaction");
        assert!(
            history.content.contains(hold),
            "lost correction with prefix={prefix}"
        );
        assert!(history.content.find("Apply the change.") < history.content.find(hold));
        assert!(!history.content.contains("diagnostic payload"));
        assert_ne!(history.role, alan_llm::MessageRole::User);
    }
}

mod engineering;
mod horizon;

#[tokio::test]
async fn split_turn_handoff_preserves_instruction_and_latest_correction() {
    for prefix in [false, true] {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let mut state = create_test_state_with_provider(recorder(&requests));
        state.core_config.memory.enabled = false;
        state.runtime_config.compaction_preserve_kv_cache_prefix = prefix;
        state.runtime_config.compaction_keep_last = 2;
        state.runtime_config.compaction_soft_trigger_ratio = 0.0;
        state.machine.add_user_message("Do not publish.");
        state.machine.add_user_message("Only check branch B.");
        for i in 0..6 {
            state
                .machine
                .push_tape_message(Message::assistant_with_tools(
                    "",
                    vec![ToolRequest {
                        id: format!("call{i}"),
                        name: "read".into(),
                        arguments: json!({}),
                    }],
                ));
            state
                .machine
                .push_tape_message(Message::tool_text(format!("call{i}"), "data ".repeat(200)));
        }
        run_turn_with_cancel(
            &mut state,
            TurnRunKind::NewTurn,
            Some(vec![ContentPart::text("Continue")]),
            &mut |_: Event| async {},
            &CancellationToken::new(),
            None,
        )
        .await
        .unwrap();
        let calls = requests.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(
            calls[0]
                .messages
                .iter()
                .any(|m| m.content.contains("Split turn"))
        );
        assert!(
            calls[1]
                .messages
                .iter()
                .any(|m| m.role == alan_llm::MessageRole::Context
                    && m.content.contains("Do not publish.")
                    && m.content.contains("Only check branch B."))
        );
    }
}

#[tokio::test]
async fn compaction_prompt_and_checkpoint_review_enforce_container_binding_and_revision_precedence()
{
    let requests = Arc::new(Mutex::new(Vec::new()));
    let mut state = create_test_state_with_provider(recorder(&requests));
    state.core_config.memory.enabled = false;
    state.runtime_config.compaction_preserve_kv_cache_prefix = false;
    state.runtime_config.compaction_keep_last = 1;
    state.runtime_config.compaction_trigger_messages = 1;
    state.runtime_config.compaction_soft_trigger_ratio = 0.0;
    state.runtime_config.compaction_hard_trigger_ratio = 0.0;

    state.machine.add_user_message(
        "Only add keys inside features in config.json. Add seal=19 on final delivery. Reply SHIP-900.",
    );
    state.machine.add_assistant_message("DONE", None);
    state
        .machine
        .add_user_message("Revision: change final seal from 19 to 181; supersede 19.");
    state.machine.add_assistant_message("DONE", None);

    run_turn_with_cancel(
        &mut state,
        TurnRunKind::NewTurn,
        Some(vec![ContentPart::text("Complete final delivery now.")]),
        &mut |_: Event| async {},
        &CancellationToken::new(),
        None,
    )
    .await
    .unwrap();

    let calls = requests.lock().unwrap();
    assert_eq!(calls.len(), 2);
    let compact_sys = calls[0]
        .system_prompt
        .as_deref()
        .expect("compaction system prompt");
    assert!(
        compact_sys.contains("parent/container path")
            && compact_sys.contains("mark superseded values obsolete"),
        "COMPACT_PROMPT must bind revised/deferred keys to container paths and obsolete old values: {compact_sys}"
    );
    let review_msg = calls[1]
        .messages
        .iter()
        .find(|m| {
            m.role == alan_llm::MessageRole::Context
                && m.content.contains("After compaction, reconcile")
        })
        .expect("post-compaction CHECKPOINT_REVIEW context");
    assert!(
        review_msg.content.contains("parent object/section")
            && review_msg.content.contains("nested container")
            && review_msg.content.contains("tool allowlist"),
        "CHECKPOINT_REVIEW must reinforce parent container placement and tool allowlists: {}",
        review_msg.content
    );
}
