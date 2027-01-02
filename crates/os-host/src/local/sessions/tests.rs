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

#[tokio::test]
async fn p9_3_least_privilege_saved_grants_enforce_read_only_revocation_and_non_replay() {
    use alan_agent_engine::{AgentProcessConfig, LlmClient, ToolRegistry, bind_project_dir};
    use std::os::unix::fs::MetadataExt;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let rw_dir = root.join("maple");
    let ro_dir = root.join("cedar");
    std::fs::create_dir(&rw_dir).unwrap();
    std::fs::create_dir(&ro_dir).unwrap();
    std::fs::write(rw_dir.join("README.md"), "maple-readme").unwrap();
    std::fs::write(ro_dir.join("README.md"), "cedar-readme").unwrap();

    let store = crate::SystemStorePaths::from_root(&root.join("store")).unwrap();
    let grant_store = crate::SavedProjectGrantStore::from_path(store.host_mount_grants().unwrap());
    let rw_grant = grant_store
        .save_grant(
            "grant-maple",
            &rw_dir,
            HostMountAccess::ReadWrite,
            None,
            vec![],
        )
        .unwrap();
    let ro_grant = grant_store
        .save_grant(
            "grant-cedar",
            &ro_dir,
            HostMountAccess::ReadOnly,
            None,
            vec![],
        )
        .unwrap();

    let rw_binding = bind_project_dir(
        &store.projects().unwrap(),
        &rw_dir,
        Some("grant-maple".into()),
    )
    .unwrap();
    let ro_binding = bind_project_dir(
        &store.projects().unwrap(),
        &ro_dir,
        Some("grant-cedar".into()),
    )
    .unwrap();

    let config = crate::HostBootConfig::ephemeral(
        AgentProcessConfig::default(),
        LlmClient::new(alan_llm::MockLlmProvider::new()),
        ToolRegistry::new(),
    );
    let mut defaults = config.session_defaults();
    defaults.process.store_bindings = Some(store.agent_runtime_bindings().unwrap());
    defaults.store = Some(store.clone());
    let manager = Arc::new(config.boot_foreground().await.unwrap());
    let mounts = manager.host_mount();
    let boot = Uuid::new_v4();
    let mut ops = SessionOperations::default();

    let rw_meta = rw_dir.metadata().unwrap();
    let ro_meta = ro_dir.metadata().unwrap();

    let make_start = |dir: &std::path::Path,
                      meta: &std::fs::Metadata,
                      key: &str,
                      id: Uuid,
                      access: &str,
                      grant_id: &str,
                      rev: u64|
     -> StartProject {
        serde_json::from_value(serde_json::json!({
            "boot_id": boot,
            "submission_id": id,
            "directory": dir,
            "project_key": key,
            "device": meta.dev(),
            "inode": meta.ino(),
            "goal": "inspect repository",
            "access": access,
            "saved_grant_id": grant_id,
            "saved_grant_revision": rev,
        }))
        .unwrap()
    };

    // 1. Read-only saved grant rejects ReadWrite fail-closed without spawning a session.
    let escalated_id = Uuid::new_v4();
    let escalated = ops
        .start(
            &manager,
            &defaults,
            boot,
            make_start(
                &ro_dir,
                &ro_meta,
                &ro_binding.project_key,
                escalated_id,
                "read_write",
                &ro_grant.id,
                ro_grant.revision,
            ),
        )
        .await;
    assert!(escalated.session.is_none());
    assert!(
        escalated
            .error
            .as_deref()
            .is_some_and(|e| e.contains("read-only")),
        "{:?}",
        escalated.error
    );

    // 2. Read-write saved grant narrowed to ReadOnly launches a true read-only Process.
    let narrowed_id = Uuid::new_v4();
    let narrowed = ops
        .start(
            &manager,
            &defaults,
            boot,
            make_start(
                &rw_dir,
                &rw_meta,
                &rw_binding.project_key,
                narrowed_id,
                "read_only",
                &rw_grant.id,
                rw_grant.revision,
            ),
        )
        .await;
    assert!(narrowed.error.is_none(), "{:?}", narrowed.error);
    let narrowed_session = narrowed.session.unwrap();
    let narrowed_pid = Pid::new(narrowed_session.pid);
    let narrowed_mount = &narrowed_session.grants[0];
    assert!(mounts.process_holds_grant(narrowed_pid, &narrowed_mount.grant.id));
    assert!(
        !mounts.process_can_write_grant(narrowed_pid, &narrowed_mount.grant.id),
        "narrowed read-only launch must not hold write capability"
    );
    assert_eq!(
        narrowed_session.project_grant_ref.as_deref(),
        Some("grant-maple")
    );
    assert_eq!(narrowed_mount.grant.id, "grant-maple.ro");

    // 2b. Concurrent ReadWrite launch from the SAME saved grant succeeds without colliding
    //     with or escalating the already-running narrowed ReadOnly process.
    let rw_id = Uuid::new_v4();
    let rw_resp = ops
        .start(
            &manager,
            &defaults,
            boot,
            make_start(
                &rw_dir,
                &rw_meta,
                &rw_binding.project_key,
                rw_id,
                "read_write",
                &rw_grant.id,
                rw_grant.revision,
            ),
        )
        .await;
    assert!(rw_resp.error.is_none(), "{:?}", rw_resp.error);
    let rw_session = rw_resp.session.unwrap();
    let rw_pid = Pid::new(rw_session.pid);
    assert_eq!(rw_session.grants[0].grant.id, "grant-maple");
    assert!(mounts.process_can_write_grant(rw_pid, "grant-maple"));
    assert!(!mounts.process_can_write_grant(narrowed_pid, &narrowed_mount.grant.id));
    handle_close_session(&manager, rw_session.pid)
        .await
        .unwrap();

    // Verify actual aP namespace mount allows reads and denies writes.
    let live_ns = manager
        .live_namespace_for_pid(narrowed_pid)
        .await
        .expect("narrowed process live namespace");
    let proc_shell = alan_shell::Shell::new(alan_ap::InProcessTransport::new(Arc::new(
        alan_kernel::MountFs::from_live_namespace(live_ns),
    )));
    let readme_path = format!("{}/README.md", narrowed_mount.grant.namespace_path);
    assert_eq!(proc_shell.cat(&readme_path).await.unwrap(), b"maple-readme");
    let forbidden_write = format!("{}/mutated.txt", narrowed_mount.grant.namespace_path);
    assert!(
        proc_shell.write(&forbidden_write, b"nope").await.is_err(),
        "read-only narrowed mount must deny writes at the aP boundary"
    );
    assert!(!rw_dir.join("mutated.txt").exists());

    // 3. Duplicate submission_id is rejected without replay.
    let duplicate = ops
        .start(
            &manager,
            &defaults,
            boot,
            make_start(
                &rw_dir,
                &rw_meta,
                &rw_binding.project_key,
                narrowed_id,
                "read_only",
                &rw_grant.id,
                rw_grant.revision,
            ),
        )
        .await;
    assert!(duplicate.session.is_none());
    assert!(
        duplicate
            .error
            .as_deref()
            .is_some_and(|e| e.contains("Already requested")),
        "{:?}",
        duplicate.error
    );

    // 4. Stale grant revision is rejected fail-closed.
    let stale_rev = ops
        .start(
            &manager,
            &defaults,
            boot,
            make_start(
                &rw_dir,
                &rw_meta,
                &rw_binding.project_key,
                Uuid::new_v4(),
                "read_only",
                &rw_grant.id,
                rw_grant.revision + 99,
            ),
        )
        .await;
    assert!(stale_rev.session.is_none());

    // 5. Cross-restart reply recovery works for narrowed read-only saved-grant sessions,
    //    and withholds the reply once the saved grant is revoked.
    use sha2::{Digest, Sha256};
    let key = session_identity(
        &[mount_identity(
            &rw_dir,
            &rw_meta,
            HostMountAccess::ReadOnly,
            Some((rw_grant.id.clone(), rw_grant.revision)),
        )],
        Some(&rw_dir),
        &Some(rw_binding.project_key.clone()),
        &Some(rw_grant.id.clone()),
    )
    .unwrap();
    let scope = format!(
        "bound-{}",
        hex::encode(&Sha256::digest(format!("session-v2:{key}"))[..8])
    );
    let recording = Uuid::new_v4().to_string();
    let rollout_dir = defaults
        .process
        .store_bindings
        .as_ref()
        .unwrap()
        .rollouts
        .join("sessions")
        .join(&scope);
    std::fs::create_dir_all(&rollout_dir).unwrap();
    let rollout_path = rollout_dir.join(format!("rollout-test-{recording}.jsonl"));
    std::fs::write(rollout_path.with_extension("scope"), &scope).unwrap();
    let final_reply = "Verified read-only maple summary";
    let digest = hex::encode(Sha256::digest(final_reply.as_bytes()));
    let lines = [
        serde_json::json!({"type":"agent_machine_meta","rollout_id":recording,"process_path":"/agent/9","started_at":"now","cwd":"/","model":"mock"}),
        serde_json::json!({"type":"event","event_type":"machine_input_dispatched_v1","payload":{"submission_id":narrowed_id.to_string()},"timestamp":"now"}),
        serde_json::json!({"type":"message","role":"assistant","content":final_reply,"timestamp":"now"}),
        serde_json::json!({"type":"event","event_type":"final_response","payload":{"input":narrowed_id.to_string(),"sha256":digest},"timestamp":"now"}),
        serde_json::json!({"type":"event","event_type":"input_terminal","payload":{"inputs":[narrowed_id.to_string()],"status":"completed"},"timestamp":"now"}),
    ];
    std::fs::write(
        &rollout_path,
        lines.iter().map(|r| format!("{r}\n")).collect::<String>(),
    )
    .unwrap();
    let decision = alan_agent_engine::DecisionRef {
        project_key: rw_binding.project_key.clone(),
        scope,
        rollout_id: recording,
        submission: narrowed_id.to_string(),
        request: String::new(),
    };
    assert_eq!(
        read_history(&defaults, &decision, false).as_deref(),
        Some(final_reply)
    );
    assert!(
        ops.confirmed_start(narrowed_id, boot, &defaults, &mounts)
            .is_some()
    );

    // 6. Revoking the saved grant invalidates confirmed_start, withholds read_history,
    //    and blocks any fresh start with that grant.
    grant_store.revoke_grant(&rw_grant.id).unwrap();
    assert!(
        ops.confirmed_start(narrowed_id, boot, &defaults, &mounts)
            .is_none()
    );
    assert!(read_history(&defaults, &decision, false).is_none());
    let after_revoke = ops
        .start(
            &manager,
            &defaults,
            boot,
            make_start(
                &rw_dir,
                &rw_meta,
                &rw_binding.project_key,
                Uuid::new_v4(),
                "read_only",
                &rw_grant.id,
                rw_grant.revision,
            ),
        )
        .await;
    assert!(after_revoke.session.is_none());

    // 7. Cancelling / closing the spawned session cleanly tears it down.
    handle_close_session(&manager, narrowed_session.pid)
        .await
        .unwrap();

    if let Ok(manager) = Arc::try_unwrap(manager) {
        manager.shutdown().await.unwrap();
    }
}
