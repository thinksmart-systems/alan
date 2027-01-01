use super::*;
use crate::agent_machine::task_budget::TaskBudget;
use crate::runtime::subagent_tool::{
    evidence_refs::apply_spawn_pointers, parse_subagent_spawn_request, prepare_subagent_slot,
    resolve_subagent_spawn_spec,
};

pub(super) async fn verify_worker_projection(
    root: &mut ContractHarness,
    call: &NormalizedToolCall,
) {
    let request = parse_subagent_spawn_request(&call.arguments).unwrap();
    let mut spec = resolve_subagent_spawn_spec(Path::new("/"), &request).unwrap();
    let objective = apply_spawn_pointers(
        &runtime_from_harness(root),
        &[],
        request.goal_ref.as_ref(),
        &request.host_mounts,
        &mut spec,
    )
    .await
    .unwrap();
    let binding = crate::TaskBudgetBinding::default();
    let mut budget = TaskBudget::start("root".into(), Default::default(), None)
        .await
        .unwrap();
    binding.bind(&mut budget).await.unwrap();
    let lease = binding
        .authorize_async_workstream(Some(("audit", objective)))
        .await
        .unwrap()
        .unwrap();
    let owner = binding.child_for_async_workstream(&lease.id).unwrap();
    let mut coordinator = build_harness();
    coordinator.inputs = coordinator
        .inputs
        .with_task_budget_binding(owner)
        .with_goals_dir(None);
    // The output in the write-once action must be the exact evidence the
    // verifier gets, including a single marker for a redacted credential.
    let raw = r#"{"display":{},"note":"Bearer synthetic-example","unexpected":true}"#;
    let retained = crate::evidence::redact_durable_evidence_text(raw).text;
    assert!(!retained.contains("synthetic-example"));
    assert_eq!(retained.matches("reason=credential_token").count(), 1);
    use crate::runtime::subagent_tool::commit::allocate_running_subagent_action;
    let id = allocate_running_subagent_action(
        &coordinator.agent_files,
        "subagent:inspector",
        "inspection",
        None,
        None,
        false,
    )
    .await
    .unwrap()
    .unwrap();
    coordinator.agent_files.record_tainted_action_evidence(
        &id,
        TaintProvenance::new(TaintSourceKind::WebFetch, "https://example.test/file"),
    );
    let mut prior = ChildRunRecord::new(
        "inspection".into(),
        "/proc/1".into(),
        "/proc/7".into(),
        Some("/agent/7".into()),
        Some("AdHocSubagent".into()),
    );
    prior.latest_status_summary = Some("Only display was present".into());
    prior.state_ref = Some(crate::skills::DelegatedSkillOutputRef {
        path: format!("/agent/1/actions/{id}/output"),
        offset: None,
        length: None,
        debug: None,
    });
    coordinator.child_run_registry.register(prior);
    let mut runtime = runtime_from_harness(&mut coordinator);
    let denied = prepare_subagent_slot(&mut runtime, false, call, &call.arguments)
        .await
        .unwrap();
    assert!(denied.action_id.is_none());
    assert!(matches!(denied.launch, Err(e) if e.error_kind == "subagent_spawn_unavailable"));
    let check = NormalizedToolCall {
        id: "check".into(),
        name: "spawn_subagent".into(),
        arguments: json!({"role":"verifier","task":"Review","read_only":true,
            "evidence_refs":["inspection"], "host_mounts":call.arguments["host_mounts"]}),
    };
    use crate::runtime::delegated_child_run::{ChildRuntimeResult, ChildRuntimeStatus};
    use crate::runtime::subagent_tool::{batch::PreparedSubagent, commit::finalize_action_record};
    let kind = PreparedSubagent {
        request: parse_subagent_spawn_request(&check.arguments).unwrap(),
        persisted_arguments: check.arguments.clone(),
        workstream: None,
        write_isolation: None,
    };
    let mut result = ChildRuntimeResult::cancelled_before_launch();
    result.output_text = raw.to_owned();
    let failed = allocate_running_subagent_action(
        &runtime.agent_files,
        "subagent:inspector",
        "failed",
        None,
        None,
        false,
    )
    .await
    .unwrap()
    .unwrap();
    for (run, action, status) in [
        ("failed", &failed, ChildRuntimeStatus::Failed),
        ("inspection", &id, ChildRuntimeStatus::Completed),
    ] {
        result.status = status;
        result.child_run_id = Some(run.to_owned());
        finalize_action_record(
            Some(runtime.budget_binding()),
            &runtime.agent_files,
            Some(action),
            &kind,
            run,
            &result,
            None,
        )
        .await;
        let stored = runtime
            .agent_files
            .try_read_action_output(action, 4096)
            .await
            .unwrap();
        assert_eq!(stored, retained.as_bytes());
        assert!(
            !runtime
                .budget_binding()
                .accepts_worker_output(run, action, raw.as_bytes())
        );
        assert_eq!(
            runtime
                .budget_binding()
                .accepts_worker_output(run, action, &stored),
            matches!(result.status, ChildRuntimeStatus::Completed)
        );
    }
    // A readable published action cannot be used under a different run.
    let mut other = ChildRunRecord::new(
        "unrelated".into(),
        "/proc/1".into(),
        "/proc/9".into(),
        None,
        None,
    );
    other.state_ref = Some(crate::skills::DelegatedSkillOutputRef {
        path: format!("/agent/1/actions/{id}/output"),
        offset: None,
        length: None,
        debug: None,
    });
    runtime.child_run_registry().register(other);
    let mut wrong = check.arguments.clone();
    wrong["evidence_refs"] = json!(["unrelated"]);
    let missing = prepare_subagent_slot(&mut runtime, false, &check, &wrong)
        .await
        .unwrap();
    assert!(matches!(missing.launch, Err(e) if e.error_kind=="evidence_unavailable"));
    let slot = prepare_subagent_slot(&mut runtime, false, &check, &check.arguments)
        .await
        .unwrap();
    let (_, spec, _) = slot.launch.unwrap();
    assert!(spec.launch.goal_ref.is_none());
    assert_eq!(spec.host_mounts, request.host_mounts);
    assert!(spec.launch.task.contains(&retained));
    assert!(!spec.launch.task.contains("synthetic-example"));
    assert!(spec.launch.task.contains("child_run_id=inspection"));
    assert!(!spec.launch.task.contains("Only display was present"));
    assert_eq!(
        spec.runtime_overrides.inherited_taint_provenance.as_deref(),
        Some("https://example.test/file")
    );
    assert!(spec.launch.task.contains("rev 2"));
    assert!(
        spec.launch
            .task
            .contains("Keep preferences.json root keys strictly limited to display.")
    );
    assert!(!spec.launch.task.contains("json_equals"));
}
