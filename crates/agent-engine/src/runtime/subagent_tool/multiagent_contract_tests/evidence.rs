use super::*;

#[tokio::test]
async fn verification_requires_complete_retained_output() {
    let at_limit = format!("  {}FAIL\n", "测".repeat(3993));
    let expired = json!({
        "type": crate::evidence::RETENTION_EXPIRED_RECORD_TYPE,
        "reference": "/agent/1/actions/a0/output",
        "cause": "age_limit",
    })
    .to_string();
    for (metadata, output, failure) in [
        (false, "", Some("evidence_unavailable")),
        (true, "", Some("evidence_unavailable")),
        (true, "  ", Some("evidence_unavailable")),
        (true, expired.as_str(), Some("evidence_unavailable")),
        (
            true,
            &format!("x{at_limit}")[..],
            Some("evidence_too_large"),
        ),
        (true, &"🦀".repeat(4001), Some("evidence_too_large")),
        (true, &at_limit, None),
    ] {
        let mut harness = build_harness();
        let mut record = ChildRunRecord::new(
            "run-7".into(),
            "/proc/1".into(),
            "/proc/7".into(),
            Some("/agent/7".into()),
            Some("AdHocSubagent".into()),
        );
        record.latest_status_summary = Some("All checks passed".into());
        if metadata {
            let id = harness
                .agent_files
                .write_action(
                    NamespaceActionRecord::new("subagent:builder", "completed")
                        .with_result(json!({"status":"completed"}).to_string())
                        .with_output(output)
                        .with_approval("not_required"),
                )
                .await
                .unwrap();
            record.state_ref = Some(crate::skills::DelegatedSkillOutputRef {
                path: format!("/agent/1/actions/{id}/output"),
                offset: None,
                length: None,
                debug: None,
            });
        }
        harness.child_run_registry.register(record);
        let captured = Arc::new(Mutex::new(Vec::new()));
        let call = NormalizedToolCall {
            id: "verify-7".into(),
            name: "spawn_subagent".into(),
            arguments: json!({"role":"verifier", "task":"Verify the report", "read_only":true, "evidence_refs":["run-7"]}),
        };
        let cancel = CancellationToken::new();
        handle_spawn_subagent_with_spawn(
            runtime_from_harness(&mut harness),
            true,
            &call,
            &call.arguments,
            &cancel,
            &cancel,
            &mut |_event: Event| async {},
            capturing_spawn_fn(captured.clone()),
        )
        .await
        .unwrap();
        let launches = captured.lock().unwrap();
        if let Some(expected) = failure {
            assert!(launches.is_empty(), "metadata={metadata}");
            assert_eq!(last_tool_result_json(&harness.machine)["status"], expected);
        } else {
            assert_eq!(launches.len(), 1);
            assert!(launches[0].launch.task.contains(&at_limit));
        }
    }
}
