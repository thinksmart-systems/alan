use super::*;

#[test]
fn lifecycle_exists_only_for_effectful_tool_calls() {
    let machine = AgentMachine::new();
    let arguments = json!({});

    assert!(
        ToolEffectLifecycle::for_call(
            &machine,
            "/proc/1",
            "call-read",
            "read_file",
            &arguments,
            ToolCapability::Read,
        )
        .is_none()
    );
    assert_eq!(
        ToolEffectLifecycle::for_call(
            &machine,
            "/proc/1",
            "call-file",
            "write_file",
            &arguments,
            ToolCapability::Write,
        )
        .unwrap()
        .effect_type(),
        "file"
    );
    assert_eq!(
        ToolEffectLifecycle::for_call(
            &machine,
            "/proc/1",
            "call-network",
            "bash",
            &arguments,
            ToolCapability::Network,
        )
        .unwrap()
        .effect_type(),
        "network"
    );
    assert_eq!(
        ToolEffectLifecycle::for_call(
            &machine,
            "/proc/1",
            "call-process",
            "bash",
            &arguments,
            ToolCapability::Unknown,
        )
        .unwrap()
        .effect_type(),
        "process"
    );
}

fn file_identity(machine: &AgentMachine, args: &Value) -> EffectIdentity {
    build_effect_identity(machine, "call-1", "write_file", args, EffectCategory::File)
}

#[test]
fn identity_canonicalizes_arguments() {
    let mut machine = AgentMachine::new();
    machine.add_user_message("write once");
    let left = json!({"path": "notes.txt", "nested": {"b": 2, "a": 1}});
    let right = json!({"nested": {"a": 1, "b": 2}, "path": "notes.txt"});

    let left = file_identity(&machine, &left);
    let right = file_identity(&machine, &right);

    assert_eq!(left.request_fingerprint, right.request_fingerprint);
    assert_eq!(left.idempotency_key, right.idempotency_key);
}

#[test]
fn identity_turn_component_remains_monotonic_across_rollback() {
    let mut machine = AgentMachine::new();
    let arguments = json!({"path":"notes.txt","payload":"hello"});

    machine.add_user_message("turn-1");
    let first = file_identity(&machine, &arguments);
    machine.add_user_message("turn-2");
    let second = file_identity(&machine, &arguments);

    let removed = machine.rollback_last_turns(1);
    assert!(removed.removed_messages > 0);
    machine.add_user_message("turn-3");
    let third = file_identity(&machine, &arguments);

    assert_ne!(first.idempotency_key, second.idempotency_key);
    assert_ne!(second.idempotency_key, third.idempotency_key);
}

#[test]
fn identity_ignores_confirmation_control_messages() {
    let mut machine = AgentMachine::new();
    let arguments = json!({"path":"notes.txt","payload":"hello"});
    machine.add_user_message("write once");
    let first = file_identity(&machine, &arguments);

    machine.add_user_control_message_parts(vec![crate::tape::ContentPart::structured(json!({
        "checkpoint_type":"effect_replay_confirmation",
        "choice":"approve"
    }))]);
    let replayed = file_identity(&machine, &arguments);

    assert_eq!(first.idempotency_key, replayed.idempotency_key);
}

#[tokio::test]
async fn lifecycle_commits_unknown_applied_and_replayed_records() {
    let mut machine = AgentMachine::new();
    machine.add_user_message("write once");
    let arguments = json!({"path":"notes.txt","payload":"hello"});
    let lifecycle = ToolEffectLifecycle::for_call(
        &machine,
        "/proc/1",
        "call-1",
        "write_file",
        &arguments,
        ToolCapability::Write,
    )
    .unwrap();
    assert!(matches!(
        lifecycle.plan(&machine, false),
        ToolEffectPlan::Execute
    ));

    let started = lifecycle.begin(&mut machine).await.unwrap();
    assert_eq!(
        machine
            .effect_by_idempotency_key(lifecycle.idempotency_key())
            .unwrap()
            .status,
        EffectStatus::Unknown
    );

    let payload = json!({"success": true, "value": "x".repeat(800), "action_id":"a1"});
    lifecycle.complete(&mut machine, &started, &payload, true, None);
    let applied = machine
        .effect_by_idempotency_key(lifecycle.idempotency_key())
        .unwrap();
    assert_eq!(applied.status, EffectStatus::Applied);
    assert!(applied.result_digest.is_some());
    assert!(applied.applied_at.is_some());

    let replay = ToolEffectLifecycle::for_call(
        &machine,
        "/proc/2",
        "call-1",
        "write_file",
        &arguments,
        ToolCapability::Write,
    )
    .unwrap();
    assert_ne!(applied.result_payload.as_ref(), Some(&payload));
    let projection = json!({"type":"evidence_projection", "metadata":{"action_id":"a1"}, "reference":{"path":"output"}});
    for view in [payload, projection] {
        machine.add_tool_message("call-1", "write_file", view.clone());
        assert!(
            matches!(replay.plan(&machine, false), ToolEffectPlan::Replay { payload, success: true } if payload == view)
        );
    }
    machine.add_tool_message("call-1", "write_file", json!({"action_id":"a2"}));
    assert!(
        matches!(replay.plan(&machine, false), ToolEffectPlan::Replay { payload, .. } if Some(&payload) == applied.result_payload.as_ref())
    );
    replay.commit_replay(&mut machine, "dedupe");

    let replayed = machine
        .effect_by_idempotency_key(replay.idempotency_key())
        .unwrap();
    assert_eq!(replayed.status, EffectStatus::Applied);
    assert_eq!(replayed.process_path, "/proc/2");
    assert!(replayed.dedupe_hit);
}

#[tokio::test]
async fn lifecycle_commits_failed_terminal_status() {
    let mut machine = AgentMachine::new();
    machine.add_user_message("write once");
    let arguments = json!({"path":"notes.txt"});
    let lifecycle = ToolEffectLifecycle::for_call(
        &machine,
        "/proc/1",
        "call-1",
        "write_file",
        &arguments,
        ToolCapability::Write,
    )
    .unwrap();

    let started = lifecycle.begin(&mut machine).await.unwrap();
    lifecycle.complete(
        &mut machine,
        &started,
        &json!({"success": false}),
        false,
        Some("tool reported failure in payload".to_string()),
    );

    let failed = machine
        .effect_by_idempotency_key(lifecycle.idempotency_key())
        .unwrap();
    assert_eq!(failed.status, EffectStatus::Failed);
    assert!(failed.applied_at.is_none());
    assert_eq!(
        failed.reason.as_deref(),
        Some("tool reported failure in payload")
    );
    let redelivery = ToolEffectLifecycle::for_call(
        &machine,
        "/proc/2",
        "call-1",
        "write_file",
        &arguments,
        ToolCapability::Write,
    )
    .unwrap();
    assert!(matches!(
        redelivery.plan(&machine, false),
        ToolEffectPlan::Replay { success: false, .. }
    ));
    redelivery.commit_replay(&mut machine, "dedupe");
    let receipt = machine
        .effect_by_idempotency_key(lifecycle.idempotency_key())
        .unwrap();
    assert_eq!(receipt.status, EffectStatus::Failed);
    assert!(receipt.applied_at.is_none());
}

#[tokio::test]
async fn only_redelivery_of_the_unknown_call_needs_confirmation() {
    for legacy in [false, true] {
        let mut machine = AgentMachine::new();
        machine.add_user_message("send");
        let dispatch = |machine: &AgentMachine, id: &str| {
            ToolEffectLifecycle::for_call(
                machine,
                "/proc/2",
                id,
                "bash",
                &json!({"command":"dispatch 42"}),
                ToolCapability::Write,
            )
            .unwrap()
        };
        let mut original = dispatch(&machine, "original");
        if legacy {
            original.identity.idempotency_key = format!(
                "machine:turn:{}:{}",
                machine.user_turn_ordinal(),
                original.request_fingerprint()
            );
        }
        original.begin(&mut machine).await.unwrap();
        assert!(matches!(
            dispatch(&machine, "original").plan(&machine, false),
            ToolEffectPlan::ConfirmUnknown
        ));
        assert!(matches!(
            dispatch(&machine, "original").plan(&machine, true),
            ToolEffectPlan::Execute
        ));
        assert!(matches!(
            dispatch(&machine, "fresh").plan(&machine, false),
            ToolEffectPlan::Execute
        ));
        machine.add_user_message("new order");
        assert!(matches!(
            dispatch(&machine, "original").plan(&machine, false),
            ToolEffectPlan::Execute
        ));
        assert_eq!(
            machine
                .effect_by_idempotency_key(original.idempotency_key())
                .unwrap()
                .status,
            EffectStatus::Unknown
        );
    }
}
