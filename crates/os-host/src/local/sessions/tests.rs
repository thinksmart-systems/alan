use super::*;

#[tokio::test]
async fn local_host_runs_until_its_shutdown_signal() {
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let paths =
        super::super::HostEndpointPaths::from_endpoint_dir(&temp.path().join("run")).unwrap();
    let config = crate::HostBootConfig::ephemeral(
        Default::default(),
        alan_agent_engine::LlmClient::new(alan_llm::MockLlmProvider::new()),
        Default::default(),
    );
    let host = super::super::AlanOsHost::boot(config, paths).await.unwrap();
    let mut served = false;
    host.serve_until(async {
        served = true;
    })
    .await
    .unwrap();
    assert!(served);
}

#[tokio::test]
async fn only_a_confirmed_current_project_launch_can_be_rediscovered() {
    use alan_agent_engine::{AgentProcessConfig, LlmClient, ToolRegistry, bind_project_dir};
    use std::os::unix::fs::MetadataExt;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap().join("project");
    std::fs::create_dir(&dir).unwrap();
    let store = crate::SystemStorePaths::from_root(&tmp.path().join("store")).unwrap();
    let project = bind_project_dir(&store.projects().unwrap(), &dir, None).unwrap();
    let config = crate::HostBootConfig::ephemeral(
        AgentProcessConfig::default(),
        LlmClient::new(alan_llm::MockLlmProvider::new()),
        ToolRegistry::new(),
    );
    let mut defaults = config.session_defaults();
    defaults.process.store_bindings = Some(store.agent_runtime_bindings().unwrap());
    defaults.store = Some(store);
    let manager = Arc::new(config.boot_foreground().await.unwrap());
    let boot = Uuid::new_v4();
    let id = Uuid::new_v4();
    let meta = dir.metadata().unwrap();
    let start = || -> StartProject {
        serde_json::from_value(serde_json::json!({
            "boot_id": boot, "submission_id":id, "directory":dir, "project_key":project.project_key,
            "device":meta.dev(), "inode":meta.ino(), "goal":"one"
        }))
        .unwrap()
    };
    let mut ops = SessionOperations::default();
    let mounts = manager.host_mount();
    assert!(ops.confirmed_start(id, boot, &defaults, &mounts).is_none());
    let response = ops.start(&manager, &defaults, boot, start()).await;
    assert!(response.error.is_none(), "{:?}", response.error);
    assert_eq!(response.boot_id, boot);
    let opened = response.session.unwrap();
    let input = start()
        .input(&defaults, &mounts, Pid::new(opened.pid), &opened.grants)
        .unwrap();
    let input = alan_agent_protocol::UserInputRecord::decode_payload(&input)
        .unwrap()
        .unwrap();
    assert_eq!(input.submission_id, id.to_string());
    let mut changed = start();
    changed.inode ^= 1;
    assert!(changed.verify(&defaults).is_err());
    let mut interrupted = start();
    use sha2::{Digest, Sha256};
    let key = session_identity(
        &[mount_identity(
            &dir,
            &meta,
            HostMountAccess::ReadWrite,
            None,
        )],
        Some(&dir),
        &opened.project_key,
        &None,
    )
    .unwrap();
    let scope = format!(
        "bound-{}",
        hex::encode(&Sha256::digest(format!("session-v2:{key}"))[..8])
    );
    let recording = Uuid::new_v4().to_string();
    let source = defaults
        .process
        .store_bindings
        .as_ref()
        .unwrap()
        .rollouts
        .join("sessions")
        .join(&scope);
    std::fs::create_dir_all(&source).unwrap();
    let path = source.join(format!("rollout-test-{recording}.jsonl"));
    std::fs::write(path.with_extension("scope"), &scope).unwrap();
    use serde_json::json;
    let lines = [
        json!({"type":"agent_machine_meta","rollout_id":recording,"process_path":"/agent/9","started_at":"now","cwd":"/","model":"mock"}),
        json!({"type":"event","event_type":"machine_input_dispatched_v1","payload":{"submission_id":"input"},"timestamp":"now"}),
        json!({"type":"tool_call","name":"request_user_input","arguments":{"title":"Review","prompt":"Details","questions":[{"id":"title","label":"Title","prompt":"Title?"}]},"result":{"request_id":"r0","status":"pending_structured_input"},"success":true,"timestamp":"now"}),
    ];
    std::fs::write(
        &path,
        lines.iter().map(|r| format!("{r}\n")).collect::<String>(),
    )
    .unwrap();
    let reference = alan_agent_engine::DecisionRef {
        project_key: project.project_key.clone(),
        scope: scope.clone(),
        rollout_id: recording.clone(),
        submission: "input".into(),
        request: "r0".into(),
    };
    let defaults = Arc::new(defaults);
    let read = |expected, question| {
        history_response(
            defaults.clone(),
            boot,
            expected,
            reference.clone(),
            question,
        )
    };
    assert_eq!(
        read(boot, true).await.unwrap().project_question.as_deref(),
        Some("Title?")
    );
    assert!(read(boot, false).await.unwrap().project_reply.is_none());
    assert!(
        read(Uuid::new_v4(), true)
            .await
            .unwrap()
            .project_question
            .is_none()
    );
    interrupted.interrupted = Some((reference, "Title?".into()));
    assert_eq!(
        interrupted.continuation(&defaults).unwrap(),
        Some((scope, recording))
    );
    assert!(start().continuation(&defaults).unwrap().is_none());
    std::fs::remove_file(&path).unwrap();
    assert!(interrupted.continuation(&defaults).is_err());
    assert!(
        ops.start(&manager, &defaults, boot, start())
            .await
            .session
            .is_none()
    );
    assert!(
        ops.lookup_start(id, Uuid::new_v4(), boot, &defaults, &mounts)
            .session
            .is_none()
    );
    let found = ops.lookup_start(id, boot, boot, &defaults, &mounts);
    assert_eq!(found.session.as_ref(), Some(&opened));
    assert_eq!(found.operation_id, Some(id));
    let lookup = |boot| ops.confirmed_start(id, boot, &defaults, &mounts);
    assert!(lookup(Uuid::new_v4()).is_none());
    assert_eq!(lookup(boot).as_ref(), Some(&opened));
    let moved = dir.with_file_name("previous");
    std::fs::rename(&dir, &moved).unwrap();
    std::fs::create_dir(&dir).unwrap();
    assert!(lookup(boot).is_none());
    std::fs::remove_dir(&dir).unwrap();
    std::fs::rename(&moved, &dir).unwrap();
    assert!(lookup(boot).is_some());
    mounts
        .revoke(&opened.grants[0].grant.id, "local-user")
        .unwrap();
    assert!(lookup(boot).is_none());
    if let Ok(manager) = Arc::try_unwrap(manager) {
        manager.shutdown().await.unwrap();
    }
}
