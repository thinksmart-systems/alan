use super::*;

#[tokio::test]
async fn test_run_turn_quotes_tool_and_network_limitations_verbatim() {
    let generate_calls = Arc::new(AtomicUsize::new(0));
    let provider = SequenceMockProvider::new(
        vec![GenerationResponse {
            content:
                "Example: without tools / 无法使用工具 / I don't have access to real-time data."
                    .to_string(),
            thinking: None,
            thinking_signature: None,
            redacted_thinking: Vec::new(),
            tool_calls: vec![],
            usage: None,
            finish_reason: None,
            warnings: Vec::new(),
            provider_response_id: None,
            provider_response_status: None,
        }],
        Arc::clone(&generate_calls),
    );
    let mut tools = ToolRegistry::new();
    tools.register(NetworkCapabilityTool);
    let mut state = create_test_state_with_provider_and_tools(provider, tools).await;
    let cancel = CancellationToken::new();

    let mut events = vec![];
    let mut emit = |event: Event| {
        events.push(event);
        async {}
    };

    let result = run_turn_with_cancel(
        &mut state,
        TurnRunKind::NewTurn,
        Some(vec![ContentPart::text("Quote the example verbatim.")]),
        &mut emit,
        &cancel,
        None,
    )
    .await;

    assert!(result.is_ok());
    assert!(matches!(result.unwrap(), TurnExecutionOutcome::Finished));
    assert_eq!(generate_calls.load(Ordering::SeqCst), 1);
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::Warning { .. }))
    );

    let emitted_text = events
        .iter()
        .filter_map(|event| match event {
            Event::TextDelta { chunk, .. } if !chunk.is_empty() => Some(chunk.as_str()),
            _ => None,
        })
        .collect::<String>();

    assert_eq!(
        emitted_text,
        "Example: without tools / 无法使用工具 / I don't have access to real-time data."
    );
}

pub(super) fn scripted_reply(text: &str) -> GenerationResponse {
    GenerationResponse {
        content: text.into(),
        thinking: Some("internal reasoning".into()),
        thinking_signature: None,
        redacted_thinking: Vec::new(),
        tool_calls: vec![],
        usage: None,
        finish_reason: Some("stop".into()),
        warnings: Vec::new(),
        provider_response_id: None,
        provider_response_status: None,
    }
}

fn metered_reply(text: &str, reason: &str) -> GenerationResponse {
    GenerationResponse {
        finish_reason: Some(reason.to_owned()),
        usage: Some(alan_llm::TokenUsage {
            prompt_tokens: 7,
            completion_tokens: 2,
            total_tokens: 9,
            cost_usd: Some(0.125),
            ..Default::default()
        }),
        ..scripted_reply(text)
    }
}

#[tokio::test]
async fn test_run_turn_empty_response_recovers_once() {
    let calls = Arc::new(AtomicUsize::new(0));
    let provider = SequenceMockProvider::new(
        vec![
            metered_reply("", "STOP"),
            metered_reply("Delivered", "stop"),
        ],
        calls.clone(),
    );
    let mut state = create_test_state_with_provider(provider);
    let mut events = Vec::new();
    let result = run_turn_with_cancel(
        &mut state,
        TurnRunKind::NewTurn,
        Some(vec![ContentPart::text("Test input")]),
        &mut |event| {
            events.push(event);
            async {}
        },
        &CancellationToken::new(),
        None,
    )
    .await;
    assert!(result.is_ok(), "{:?}", result.err());
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Event::TurnCompleted { .. }))
            .count(),
        1
    );
    let replies: Vec<_> = state
        .machine
        .messages()
        .iter()
        .filter(|m| matches!(m, crate::agent_machine::Message::Assistant { .. }))
        .map(|m| m.non_thinking_text_content())
        .collect();
    assert_eq!(replies, ["Delivered"]);
    let usage = state.agent_files().read_ui_usage_snapshot().await.unwrap();
    assert_eq!((usage.input_tokens, usage.output_tokens), (14, 4));
    assert_eq!(usage.session_cost_usd, Some(0.25));
    assert_eq!(usage.context_tokens, 7);
}

#[tokio::test]
async fn test_run_turn_empty_response_exhaustion_never_fabricates_delivery() {
    let attempts = u64::from(crate::retry::DEFAULT_MAX_RETRIES) + 1;
    let mut state = create_test_state_with_provider(SequenceMockProvider::new(
        (0..attempts).map(|_| metered_reply("", "stop")).collect(),
        Arc::new(AtomicUsize::new(0)),
    ));
    let mut events = Vec::new();
    let result = run_turn_with_cancel(
        &mut state,
        TurnRunKind::NewTurn,
        Some(vec![ContentPart::text("Test input")]),
        &mut |event| {
            events.push(event);
            async {}
        },
        &CancellationToken::new(),
        None,
    )
    .await;
    let usage = state.agent_files().read_ui_usage_snapshot().await.unwrap();
    assert_eq!(usage.input_tokens, 7 * attempts);
    assert_eq!(usage.session_output_tokens, 2 * attempts);
    assert_eq!(usage.cost_usd, Some(0.125 * attempts as f64));
    assert!(
        result
            .err()
            .is_some_and(|e| e.to_string().contains("empty response"))
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::TurnCompleted { .. }))
    );
    assert!(
        !state
            .machine
            .messages()
            .iter()
            .any(|m| matches!(m, crate::agent_machine::Message::Assistant { .. }))
    );
}

#[tokio::test]
#[allow(
    clippy::field_reassign_with_default,
    reason = "the test highlights only the compaction fields that define this scenario"
)]
async fn test_run_turn_performs_mid_turn_compaction_before_follow_up_generation() {
    let generate_calls = Arc::new(AtomicUsize::new(0));
    let provider = SequenceMockProvider::new(
        vec![
            GenerationResponse {
                content: String::new(),
                thinking: None,
                thinking_signature: None,
                redacted_thinking: Vec::new(),
                tool_calls: vec![ToolCall {
                    id: Some("call-mid-turn".to_string()),
                    name: "emit_large_output".to_string(),
                    arguments: json!({}),
                }],
                usage: None,
                finish_reason: None,
                warnings: Vec::new(),
                provider_response_id: None,
                provider_response_status: None,
            },
            GenerationResponse {
                content: "Mid-turn compaction summary".to_string(),
                thinking: None,
                thinking_signature: None,
                redacted_thinking: Vec::new(),
                tool_calls: vec![],
                usage: None,
                finish_reason: None,
                warnings: Vec::new(),
                provider_response_id: None,
                provider_response_status: None,
            },
            GenerationResponse {
                content: "Finished after compaction".to_string(),
                thinking: None,
                thinking_signature: None,
                redacted_thinking: Vec::new(),
                tool_calls: vec![],
                usage: None,
                finish_reason: None,
                warnings: Vec::new(),
                provider_response_id: None,
                provider_response_status: None,
            },
        ],
        Arc::clone(&generate_calls),
    );
    let mut tools = ToolRegistry::new();
    tools.register(LargeOutputTool::new("very long tool output\n".repeat(600)));
    let mut state = create_test_state_with_provider_and_tools(provider, tools).await;
    state.runtime_config.compaction_trigger_messages = 1_000;
    state.runtime_config.compaction_keep_last = 1;
    state
        .prompt_cache
        .set_system_prompt_mode(crate::SystemPromptMode::Replace {
            prompt: "Use the tool.".into(),
        });
    state.runtime_config.context_window_tokens = 5600;
    state.runtime_config.compaction_hard_trigger_ratio = 0.5;

    let cancel = CancellationToken::new();
    let mut events = vec![];
    let mut emit = |event: Event| {
        events.push(event);
        async {}
    };

    let result = run_turn_with_cancel(
        &mut state,
        TurnRunKind::NewTurn,
        Some(vec![ContentPart::text("Use the tool and continue")]),
        &mut emit,
        &cancel,
        None,
    )
    .await;

    assert!(result.is_ok());
    assert!(matches!(result.unwrap(), TurnExecutionOutcome::Finished));
    assert_eq!(generate_calls.load(Ordering::SeqCst), 3);
    assert_eq!(
        state.machine.tape_summary(),
        Some("Mid-turn compaction summary")
    );
    assert_eq!(state.machine.compactions_this_turn(), 1);
    assert!(
        state
            .machine
            .messages()
            .iter()
            .any(|message| message.text_content().contains("Finished after compaction"))
    );
    assert!(events.iter().any(|event| {
        matches!(
            event,
            Event::TurnCompleted {
                summary: Some(summary)
            } if summary.contains("Task completed")
        )
    }));
}

#[tokio::test]
#[allow(
    clippy::field_reassign_with_default,
    reason = "the test highlights only the compaction fields that define this scenario"
)]
async fn test_run_turn_resets_mid_turn_compaction_budget_for_new_turns() {
    let generate_calls = Arc::new(AtomicUsize::new(0));
    let provider = SequenceMockProvider::new(
        vec![
            GenerationResponse {
                content: String::new(),
                thinking: None,
                thinking_signature: None,
                redacted_thinking: Vec::new(),
                tool_calls: vec![ToolCall {
                    id: Some("call-mid-turn".to_string()),
                    name: "emit_large_output".to_string(),
                    arguments: json!({}),
                }],
                usage: None,
                finish_reason: None,
                warnings: Vec::new(),
                provider_response_id: None,
                provider_response_status: None,
            },
            GenerationResponse {
                content: "Mid-turn compaction summary".to_string(),
                thinking: None,
                thinking_signature: None,
                redacted_thinking: Vec::new(),
                tool_calls: vec![],
                usage: None,
                finish_reason: None,
                warnings: Vec::new(),
                provider_response_id: None,
                provider_response_status: None,
            },
            GenerationResponse {
                content: "Finished after compaction".to_string(),
                thinking: None,
                thinking_signature: None,
                redacted_thinking: Vec::new(),
                tool_calls: vec![],
                usage: None,
                finish_reason: None,
                warnings: Vec::new(),
                provider_response_id: None,
                provider_response_status: None,
            },
        ],
        Arc::clone(&generate_calls),
    );
    let mut tools = ToolRegistry::new();
    tools.register(LargeOutputTool::new("very long tool output\n".repeat(600)));
    let mut state = create_test_state_with_provider_and_tools(provider, tools).await;
    state.runtime_config.compaction_trigger_messages = 1_000;
    state.runtime_config.compaction_keep_last = 1;
    state
        .prompt_cache
        .set_system_prompt_mode(crate::SystemPromptMode::Replace {
            prompt: "Use the tool.".into(),
        });
    state.runtime_config.context_window_tokens = 5600;
    state.runtime_config.compaction_hard_trigger_ratio = 0.5;
    state.machine.record_auto_mid_turn_compaction(256);
    state.machine.record_auto_mid_turn_compaction(512);

    let cancel = CancellationToken::new();
    let mut emit = |_event: Event| async {};
    let result = run_turn_with_cancel(
        &mut state,
        TurnRunKind::NewTurn,
        Some(vec![ContentPart::text("Use the tool and continue")]),
        &mut emit,
        &cancel,
        None,
    )
    .await;

    assert!(result.is_ok());
    assert!(matches!(result.unwrap(), TurnExecutionOutcome::Finished));
    assert_eq!(generate_calls.load(Ordering::SeqCst), 3);
    assert_eq!(
        state.machine.tape_summary(),
        Some("Mid-turn compaction summary")
    );
    assert_eq!(state.machine.compactions_this_turn(), 1);
}

#[tokio::test]
async fn test_run_turn_resume_turn() {
    let mut state = create_test_state_with_provider(ContentMockProvider::new("Response"));
    state.machine.add_user_message("Resume the existing task");
    state
        .machine
        .set_turn_activity(crate::agent_machine::TurnActivityState::Running);
    let cancel = CancellationToken::new();

    let mut events = vec![];
    let mut emit = |event: Event| {
        events.push(event);
        async {}
    };

    let result = run_turn_with_cancel(
        &mut state,
        TurnRunKind::ResumeTurn, // Resume, not new turn
        None,                    // No new user input
        &mut emit,
        &cancel,
        None,
    )
    .await;

    assert!(result.is_ok());

    // Resume turn should not emit TurnStarted
    let turn_started_count = events
        .iter()
        .filter(|e| matches!(e, Event::TurnStarted {}))
        .count();
    assert_eq!(
        turn_started_count, 0,
        "Resume turn should not emit TurnStarted"
    );
}

#[tokio::test]
async fn test_run_turn_with_cancel() {
    let mut state = create_test_state_with_provider(ContentMockProvider::new("Response"));
    state
        .machine
        .set_turn_activity(crate::agent_machine::TurnActivityState::Running);
    let cancel = CancellationToken::new();
    cancel.cancel(); // Cancel immediately

    let mut events = vec![];
    let mut emit = |event: Event| {
        events.push(event);
        async {}
    };

    let result = run_turn_with_cancel(
        &mut state,
        TurnRunKind::NewTurn,
        Some(vec![ContentPart::text("Test input")]),
        &mut emit,
        &cancel,
        None,
    )
    .await;

    assert!(result.is_ok());
    // Should finish early due to cancellation
    assert!(matches!(result.unwrap(), TurnExecutionOutcome::Finished));
}

#[tokio::test]
async fn test_run_turn_with_update_plan_tool() {
    // A tool-only generation is valid. A blank subsequent stop must
    // retry generation without replaying the accepted plan update.
    let mut tool = scripted_reply("");
    tool.tool_calls = vec![ToolCall {
        id: Some("call_1".to_string()),
        name: "update_plan".to_string(),
        arguments: json!({
            "explanation": "Test plan",
            "items": [{"id": "1", "content": "Step 1", "status": "in_progress"}]
        }),
    }];
    let calls = Arc::new(AtomicUsize::new(0));
    let mut state = create_test_state_with_provider(SequenceMockProvider::new(
        vec![tool, scripted_reply(""), scripted_reply("Plan updated")],
        calls.clone(),
    ));
    state.core_config.memory.enabled = false;
    let cancel = CancellationToken::new();

    let mut events = vec![];
    let mut emit = |event: Event| {
        events.push(event);
        async {}
    };

    let result = run_turn_with_cancel(
        &mut state,
        TurnRunKind::NewTurn,
        Some(vec![ContentPart::text("Test input")]),
        &mut emit,
        &cancel,
        None,
    )
    .await;

    assert!(result.is_ok());
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, Event::PlanUpdated { .. }))
            .count(),
        1
    );
    // Should report update_plan completion via tool lifecycle event.
    let has_update_plan_completion = events.iter().any(|e| {
        matches!(
            e,
            Event::ToolCallCompleted {
                id,
                result_preview: Some(preview),
                ..
            } if id == "call_1" && preview.contains("plan_updated")
        )
    });
    assert!(
        has_update_plan_completion,
        "Expected ToolCallCompleted preview for update_plan"
    );
    assert!(events.iter().any(|event| matches!(
        event,
        Event::PlanUpdated { explanation, items }
            if explanation.as_deref() == Some("Test plan")
                && items.len() == 1
                && items[0].content == "Step 1"
    )));
}

#[tokio::test]
async fn test_run_turn_with_confirmation_tool() {
    let mut state = create_test_state_with_provider(ToolCallMockProvider::new(
        vec![ToolCall {
            id: Some("call_1".to_string()),
            name: "request_confirmation".to_string(),
            arguments: json!({
                "checkpoint_id": "chk_123",
                "checkpoint_type": "test",
                "summary": "Test confirmation"
            }),
        }],
        "",
    ));
    let cancel = CancellationToken::new();

    let mut events = vec![];
    let mut emit = |event: Event| {
        events.push(event);
        async {}
    };

    let result = run_turn_with_cancel(
        &mut state,
        TurnRunKind::NewTurn,
        Some(vec![ContentPart::text("Test input")]),
        &mut emit,
        &cancel,
        None,
    )
    .await;

    assert!(result.is_ok());
    assert!(matches!(result.unwrap(), TurnExecutionOutcome::Paused));

    // Should have Yield Confirmation event
    let has_confirmation = events.iter().any(|e| {
        matches!(
            e,
            Event::Yield {
                kind: alan_agent_protocol::YieldKind::Confirmation,
                ..
            }
        )
    });
    assert!(has_confirmation, "Expected Yield Confirmation event");
}
