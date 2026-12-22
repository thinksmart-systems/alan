use super::*;

#[tokio::test]
async fn compaction_aborts_namespace_generation_and_degrades_on_hard_deadline() {
    check_compaction_abort(1, 0.0).await;
}

#[tokio::test]
async fn compaction_aborts_namespace_generation_without_losing_soft_pressure_history() {
    check_compaction_abort(1, 0.8).await;
}

#[tokio::test]
async fn compaction_aborts_namespace_generation_without_checkpoint_on_explicit_cancel() {
    check_compaction_abort(0, 0.0).await;
}

async fn check_compaction_abort(seconds: u64, hard_trigger_ratio: f32) {
    let started = Arc::new(tokio::sync::Notify::new());
    let (mut state, shell) = create_test_state_with_provider_and_tools_and_shell(
        BlockingStreamProvider {
            started: Arc::clone(&started),
        },
        ToolRegistry::new(),
    )
    .await;
    state.runtime_config.compaction_trigger_messages = 0;
    state.runtime_config.context_window_tokens = 16_384;
    state.runtime_config.compaction_soft_trigger_ratio = 0.0;
    state.runtime_config.compaction_hard_trigger_ratio = hard_trigger_ratio;
    state.runtime_config.compaction_keep_last = 1;
    state.machine.add_user_message("Earlier input");
    let earlier_output = "Earlier output".repeat(20);
    state.machine.add_assistant_message(&earlier_output, None);

    let before = state.machine.context_revision();
    let cancel = CancellationToken::new();
    let mut emit = |_event: Event| async {};
    let request = CompactionRequest::automatic_pre_turn();
    state.runtime_config.llm_request_timeout_secs = seconds;
    if seconds == 0 {
        let parent = cancel.clone();
        tokio::spawn(async move {
            started.notified().await;
            parent.cancel();
        });
    }
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        maybe_compact_context_with_turn_timeout(&mut state, &mut emit, &request, &cancel),
    )
    .await
    .expect("stuck compaction");
    assert_eq!(result.timed_out, seconds != 0);
    if seconds == 0 {
        assert!(matches!(result.result, Ok(CompactionOutcome::Skipped(_))));
        assert_eq!(state.machine.compaction_count(), 0);
    } else if hard_trigger_ratio > 0.0 {
        assert!(matches!(result.result, Ok(CompactionOutcome::Failed(_))));
        assert_eq!(state.machine.compaction_count(), 0);
    } else {
        assert!(matches!(
            result.result,
            Ok(CompactionOutcome::Applied(ref a))
                if a.result == alan_agent_protocol::CompactionResult::Degraded
        ));
        assert_eq!(state.machine.compaction_count(), 1);
    }
    if seconds == 0 {
        assert!(state.machine.latest_compaction_attempt().is_none());
    } else {
        let attempt = state.machine.latest_compaction_attempt().unwrap();
        assert_eq!(
            attempt.error_message.as_deref(),
            Some("compaction deadline exceeded")
        );
        assert_eq!(attempt.tape_mutated, hard_trigger_ratio == 0.0);
    }
    if seconds == 0 || hard_trigger_ratio > 0.0 {
        assert_eq!(state.machine.context_revision(), before);
        assert_eq!(state.machine.messages().len(), 2);
    }
    let status = String::from_utf8(
        shell
            .cat("/mnt/llm/connections/default/g0/status")
            .await
            .unwrap(),
    )
    .unwrap();
    let status: serde_json::Value = serde_json::from_str(&status).unwrap();
    assert_eq!(status["status"], "aborted");
}
