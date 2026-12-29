use super::*;

#[tokio::test]
async fn one_off_workstream_auto_collapses_to_archived_while_retaining_rollout_evidence() {
    let temp = TempDir::new().unwrap();
    let projects_root = temp.path().join("projects");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let binding = bind_project_dir(&projects_root, &repo, None).unwrap();
    let store = ProjectWorkstreamStoreRef {
        projects_root: projects_root.clone(),
        project_key: binding.project_key.clone(),
        grant_ref: None,
    };

    let mut harness = build_harness(Some(store), None, None);
    let rollout_path = temp.path().join("oneoff-rollout.jsonl");
    let rollout_clone = rollout_path.clone();
    let spawn_fn: SubagentSpawnFn = Arc::new(move |_runtime, _spec, _cancel, _resume, _tracker| {
        let rollout_path = rollout_clone.clone();
        Box::pin(async move {
            Ok(ChildRuntimeResult {
                status: ChildRuntimeStatus::Completed,
                process_path: "/proc/11".to_string(),
                child_run_id: Some("run-oneoff".to_string()),
                rollout_path: Some(rollout_path),
                output_text: "lint ok".to_string(),
                turn_summary: None,
                structured_output: None,
                warnings: Vec::new(),
                error_message: None,
                pause: None,
                child_run: None,
            })
        })
    });

    let cancel = CancellationToken::new();
    let mut emit = |_event: Event| async {};
    let call = NormalizedToolCall {
        id: "call_oneoff".to_string(),
        name: "spawn_subagent".to_string(),
        arguments: json!({
            "role": "checker",
            "task": "Run lint check",
            "stream_name": "lint-pass"
        }),
    };
    handle_spawn_subagent_with_spawn(
        runtime_from_harness(&mut harness),
        true,
        &call,
        &call.arguments,
        &cancel,
        &cancel,
        &mut emit,
        spawn_fn,
    )
    .await
    .unwrap();

    let payload = last_tool_payload(&harness.machine, "call_oneoff");
    assert_eq!(payload["stream_name"], "lint-pass");
    assert_eq!(payload["persistence"], "one_off");
    assert_eq!(payload["workstream_state"], "archived");
    assert_eq!(payload["rollout_ref"], rollout_path.display().to_string());

    let ledger = load_project_ledger(&projects_root, &binding.project_key).unwrap();
    assert!(ledger.active_streams().is_empty());
    assert_eq!(ledger.counts().archived, 1);
    let archived = load_workstream_record(&projects_root, &binding.project_key, "lint-pass")
        .unwrap()
        .unwrap();
    assert_eq!(archived.state, WorkstreamState::Archived);
    assert_eq!(
        archived.rollout_ref.as_deref(),
        Some(rollout_path.to_string_lossy().as_ref())
    );

    let retry = NormalizedToolCall {
        id: "creation-retry".into(),
        name: call.name.clone(),
        arguments: json!({"role":"checker","task":"Retry","stream_name":"lint-pass","persistence":"one_off","create_only":true}),
    };
    let never: SubagentSpawnFn =
        Arc::new(|_, _, _, _, _| Box::pin(async { unreachable!("a duplicate must not launch") }));
    handle_spawn_subagent_with_spawn(
        runtime_from_harness(&mut harness),
        true,
        &retry,
        &retry.arguments,
        &cancel,
        &cancel,
        &mut emit,
        never,
    )
    .await
    .unwrap();
    assert_eq!(
        last_tool_payload(&harness.machine, &retry.id)["error_kind"],
        "workstream_exists"
    );
    assert_eq!(
        load_workstream_record(&projects_root, &binding.project_key, "lint-pass")
            .unwrap()
            .unwrap(),
        archived
    );
}

#[tokio::test]
async fn new_agent_can_use_the_last_reserved_tool_attempt() {
    let temp = TempDir::new().unwrap();
    let projects_root = temp.path().join("projects");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let binding = bind_project_dir(&projects_root, &repo, None).unwrap();
    let mut harness = build_harness(
        Some(ProjectWorkstreamStoreRef {
            projects_root,
            project_key: binding.project_key,
            grant_ref: None,
        }),
        None,
        None,
    );
    let limits = TaskBudgetLimits {
        tool_calls: std::num::NonZeroU64::new(1).unwrap(),
        ..Default::default()
    };
    let budget = TaskBudget::start("new".into(), limits, None).await.unwrap();
    // The orchestrator reserves once before invoking spawn_subagent.
    budget.reserve(Admission::Tool).await.unwrap();
    harness.machine.task_budget = Some(budget.clone());
    let request = parse_subagent_spawn_request(&json!({
        "role":"review", "task":"inspect", "background":true, "read_only":true,
        "stream_name":"agent-test", "persistence":"one_off", "write_mode":"read_only"
    }))
    .unwrap();
    let launch = super::super::prepare_workstream_launch(
        &runtime_from_harness(&mut harness),
        &request,
        super::super::LaunchGuard::Create,
    )
    .await;
    if let Err(error) = launch {
        panic!("reserved dispatch failed: {}", error.error_kind);
    }
    assert_eq!(budget.snapshot().await.tool_calls, 1);
    assert!(budget.reserve(Admission::Tool).await.is_err());
}

#[test]
fn project_mount_follows_live_exact_grant_without_changing_parent_cwd() {
    let roots = Arc::new(Mutex::new(vec![
        PathBuf::from("/mnt/other"),
        PathBuf::from("/mnt/project"),
    ]));
    let runner = ToolProcessRunner::from_registry(&ToolRegistry::new());
    runner.register_process_authority(
        1,
        Arc::new(FakeAuthority {
            active_roots: roots.clone(),
        }),
    );
    let cwd = PathBuf::from("/mnt/other/subdir");
    runner.register_process_binding(
        1,
        ToolExecutionBinding::awaiting_host_projection(cwd.clone(), std::env::temp_dir()),
    );
    let project = Path::new("/mnt/project");
    let mount = runner
        .read_only_project_mount(1, project, None)
        .unwrap()
        .unwrap();
    assert_eq!(mount.target, project);
    assert_eq!(mount.grant, "project");
    assert_eq!(
        mount.access,
        alan_agent_protocol::SpawnMountAccess::ReadOnly
    );
    assert_eq!(runner.process_binding(1).unwrap().namespace_cwd, cwd);
    assert!(
        runner
            .read_only_project_mount(1, &project.join("nested"), None)
            .is_err()
    );
    assert!(
        runner
            .read_only_project_mount(1, project, Some("other"))
            .is_err()
    );
    roots.lock().unwrap().retain(|p| p != project);
    assert!(runner.read_only_project_mount(1, project, None).is_err());
    roots.lock().unwrap().clear();
    assert!(
        runner
            .read_only_project_mount(1, project, Some("project"))
            .is_err()
    );
    assert!(
        runner
            .read_only_project_mount(1, project, None)
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn first_named_launch_rechecks_the_binding_before_creating_work() {
    let temp = TempDir::new().unwrap();
    let projects_root = temp.path().join("projects");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let binding = bind_project_dir(&projects_root, &repo, None).unwrap();
    let store = ProjectWorkstreamStoreRef {
        projects_root: projects_root.clone(),
        project_key: binding.project_key.clone(),
        grant_ref: None,
    };
    let mut harness = build_harness(Some(store), None, None);
    bind_project_dir(&projects_root, &repo, Some("replacement".into())).unwrap();
    for coordinator in [false, true] {
        let request = parse_subagent_spawn_request(&json!({
            "stream_name":"audit", "background":true, "coordinator":coordinator,
            "role":"reviewer", "read_only":true, "task":"check evidence"
        }))
        .unwrap();
        let err = super::super::prepare_workstream_launch(
            &runtime_from_harness(&mut harness),
            &request,
            super::super::LaunchGuard::Normal,
        )
        .await
        .expect_err("stale binding");
        assert_eq!(err.error_kind, "project_not_bound");
        assert!(
            load_workstream_record(&projects_root, &binding.project_key, "audit")
                .unwrap()
                .is_none()
        );
    }
}
