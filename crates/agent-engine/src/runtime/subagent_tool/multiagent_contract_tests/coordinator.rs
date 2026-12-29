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
    let raw = r#"{"display":{},"unexpected":true}"#;
    let id = coordinator
        .agent_files
        .write_action(
            NamespaceActionRecord::new("subagent:inspector", "completed")
                .with_output(raw)
                .with_approval("not_required"),
        )
        .await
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
    let slot = prepare_subagent_slot(&mut runtime, false, &check, &check.arguments)
        .await
        .unwrap();
    let (_, spec, _) = slot.launch.unwrap();
    assert!(spec.launch.goal_ref.is_none());
    assert_eq!(spec.host_mounts, request.host_mounts);
    assert!(spec.launch.task.contains(raw));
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
