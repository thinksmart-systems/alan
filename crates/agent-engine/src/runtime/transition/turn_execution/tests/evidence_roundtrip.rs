use super::*;
use crate::runtime::compaction::{CompactionRequest, maybe_compact_context_for_request};

pub(super) fn reply(content: &str, tool_calls: Vec<ToolCall>) -> GenerationResponse {
    GenerationResponse {
        content: content.into(),
        thinking: None,
        thinking_signature: None,
        redacted_thinking: Vec::new(),
        tool_calls,
        usage: None,
        finish_reason: None,
        warnings: Vec::new(),
        provider_response_id: None,
        provider_response_status: None,
    }
}

#[tokio::test]
async fn retained_action_can_be_read_after_repeated_compaction() {
    let provider = SequenceMockProvider::new(
        vec![
            reply(
                "",
                vec![ToolCall {
                    id: Some("call-evidence".into()),
                    name: "emit_large_output".into(),
                    arguments: json!({}),
                }],
            ),
            reply("Collected output.", vec![]),
            reply("Investigate only.", vec![]),
            reply("Investigate only. Follow-up checked.", vec![]),
        ],
        Arc::new(AtomicUsize::new(0)),
    );
    let mut tools = ToolRegistry::new();
    let marker = "retained-middle-42";
    tools.register(LargeOutputTool::new(format!(
        "{}{marker}{}",
        "A".repeat(20000),
        "B".repeat(20000)
    )));
    let mut state = create_test_state_with_provider_and_tools(provider, tools).await;
    let dir = TempDir::new().unwrap();
    state.machine = AgentMachine::new_with_recorder_in_dir("/proc/1", "mock", dir.path())
        .await
        .unwrap();
    state.core_config.memory.enabled = false;
    state.runtime_config.compaction_keep_last = 1;
    let mut emit = |_: Event| async {};
    run_turn_with_cancel(
        &mut state,
        TurnRunKind::NewTurn,
        Some(vec![ContentPart::text("Investigate only. Collect output.")]),
        &mut emit,
        &CancellationToken::new(),
        None,
    )
    .await
    .unwrap();
    for round in 1..=2 {
        if round == 2 {
            state.machine.add_user_message("Check follow-up");
            state.machine.add_assistant_message("Checked", None);
        }
        let runtime = crate::runtime::transition::compaction_runtime(&mut state);
        maybe_compact_context_for_request(runtime, &mut emit, CompactionRequest::manual(None))
            .await
            .unwrap();
        let summary = state.machine.tape_summary().unwrap();
        assert!(!summary.contains(marker));
        let path = summary
            .split('`')
            .find(|s| s.starts_with("/agent/1/actions/"))
            .unwrap_or_else(|| panic!("Round {round}: {summary}"));
        let root = state.environment.root_transport();
        assert!(
            crate::runtime::read_action_evidence(root.clone(), 2, path, 0, 4096)
                .await
                .is_err()
        );
        let read = crate::runtime::read_action_evidence(root, 1, path, 19000, 4096)
            .await
            .unwrap();
        assert!(read["content"].as_str().unwrap().contains(marker));
        state.machine.flush().await;
        let items = RolloutRecorder::load_history(state.machine.rollout_path().unwrap())
            .await
            .unwrap();
        let report = crate::evaluate_compaction_retention(&items, &["Investigate only."]);
        assert_eq!(report.total_compactions, round);
        assert_eq!(report.evidence_pointers_total, 1);
        assert_eq!(report.evidence_pointers_preserved, 1);
        assert_eq!(report.required_constraints_preserved, 1);
    }
}
