use super::*;
use endpoint::LEGACY_LOCAL_ATTACHMENT_PROTOCOL_VERSION;

#[test]
fn local_attach_wire_ops_keep_legacy_and_processless_semantics_distinct() {
    assert_eq!(
        serde_json::to_value(LocalRequest::Attach).unwrap(),
        serde_json::json!({"op": "attach"})
    );
    assert_eq!(
        serde_json::to_value(LocalRequest::AttachClient).unwrap(),
        serde_json::json!({"op": "attach_client"})
    );
}

#[test]
fn retired_channel_receipts_and_old_versions_are_rejected() {
    let paths = HostEndpointPaths::from_runtime_dir(&std::env::temp_dir()).unwrap();
    let mut value = serde_json::json!({
        "version": 1, "boot_id": Uuid::new_v4(), "pid": 1,
        "readiness": "ready", "socket": paths.socket,
    });
    let status: HostStatus = serde_json::from_value(value.clone()).unwrap();
    assert!(
        status
            .validate_for(&paths)
            .unwrap_err()
            .to_string()
            .contains("version")
    );
    value["version"] = STATUS_VERSION.into();
    value["channel_id"] = "stable".into();
    assert!(serde_json::from_value::<HostStatus>(value).is_err());
    assert_eq!(paths.root.file_name().unwrap(), "Alan OS");
}

#[test]
fn host_status_rejects_zero_pid() {
    let paths = HostEndpointPaths::from_runtime_dir(&std::env::temp_dir()).unwrap();
    let status = HostStatus {
        version: STATUS_VERSION,
        local_attachment_protocol_version: LOCAL_ATTACHMENT_PROTOCOL_VERSION,
        boot_id: Uuid::new_v4(),
        pid: 0,
        owner_kind: HostOwnerKind::Cli,
        root_trust_posture: None,
        readiness: HostReadiness::Ready,
        socket: paths.socket.clone(),
    };

    assert_eq!(
        status.validate_for(&paths).unwrap_err().to_string(),
        "Host status pid must be positive"
    );
}

#[test]
fn client_attribution_is_optional_for_older_processless_hosts() {
    let mut status: HostStatus = serde_json::from_value(serde_json::json!({
        "version": STATUS_VERSION,
        "local_attachment_protocol_version": 4,
        "boot_id": Uuid::new_v4(),
        "pid": 1,
        "readiness": "ready",
        "socket": "/test/namespace.ap.sock"
    }))
    .unwrap();
    assert!(status.supports_processless_attachment());
    assert!(status.supports_project_mount());
    assert!(!status.supports_input_client());
    status.local_attachment_protocol_version = LOCAL_ATTACHMENT_PROTOCOL_VERSION;
    assert!(status.supports_input_client());
}

#[test]
fn legacy_host_status_requires_an_explicit_restart_for_processless_attach() {
    let paths = HostEndpointPaths::from_runtime_dir(&std::env::temp_dir()).unwrap();
    let status: HostStatus = serde_json::from_value(serde_json::json!({
        "version": STATUS_VERSION,
        "boot_id": Uuid::new_v4(),
        "pid": 1,
        "readiness": "ready",
        "socket": paths.socket,
    }))
    .unwrap();

    assert_eq!(
        status.local_attachment_protocol_version,
        LEGACY_LOCAL_ATTACHMENT_PROTOCOL_VERSION
    );
    assert_eq!(status.owner_kind, HostOwnerKind::Cli);
    assert!(!status.supports_processless_attachment());
    assert_eq!(
        status
            .ensure_processless_attachment_supported()
            .unwrap_err()
            .to_string(),
        "Alan OS Host does not support processless attachment (local protocol 1); run `alan host stop` and retry"
    );
}

#[test]
fn host_lock_probe_does_not_create_a_missing_lock_and_detects_a_running_host() {
    let runtime = tempfile::tempdir().unwrap();
    let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).unwrap();

    assert!(!paths.has_active_host_lock().unwrap());
    assert!(!paths.lock.exists());

    std::fs::create_dir_all(&paths.root).unwrap();
    let lock = SingletonLock::acquire(&paths.lock).unwrap();
    assert!(paths.has_active_host_lock().unwrap());
    drop(lock);
    assert!(!paths.has_active_host_lock().unwrap());
}

#[test]
fn canonical_endpoint_uses_direct_run_directory_and_resolve_handles_both_layouts() {
    let canonical = HostEndpointPaths::canonical().unwrap();
    assert_eq!(canonical.root.file_name().unwrap(), "run");
    assert_eq!(canonical.socket, canonical.root.join("namespace.ap.sock"));
    assert_eq!(canonical.status, canonical.root.join("host.json"));
    assert_eq!(canonical.lock, canonical.root.join("host.lock"));
    #[cfg(target_os = "macos")]
    assert!(
        canonical
            .root
            .ends_with("Library/Application Support/Alan/run"),
        "unexpected macOS canonical root: {}",
        canonical.root.display()
    );
    assert_eq!(HostEndpointPaths::resolve(None).unwrap(), canonical);
    assert_eq!(
        HostEndpointPaths::resolve(Some(&canonical.root)).unwrap(),
        canonical
    );

    let isolated = tempfile::tempdir().unwrap();
    let resolved_isolated = HostEndpointPaths::resolve(Some(isolated.path())).unwrap();
    assert_eq!(
        resolved_isolated,
        HostEndpointPaths::from_runtime_dir(isolated.path()).unwrap()
    );

    let direct = tempfile::tempdir().unwrap();
    std::fs::write(direct.path().join("host.lock"), b"").unwrap();
    let resolved_direct = HostEndpointPaths::resolve(Some(direct.path())).unwrap();
    assert_eq!(
        resolved_direct,
        HostEndpointPaths::from_endpoint_dir(direct.path()).unwrap()
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn host_endpoint_rejects_socket_paths_that_exceed_the_platform_limit() {
    let runtime = PathBuf::from(format!("/{}", "x".repeat(160)));

    assert!(HostEndpointPaths::from_runtime_dir(&runtime).is_err());
    assert!(HostEndpointPaths::from_endpoint_dir(&runtime).is_err());
}

#[tokio::test]
async fn mount_companion_term_cleans_up_on_ack_write_failure() {
    let mock = alan_llm::MockLlmProvider::new();
    let service_manager = Arc::new(
        crate::HostBootConfig::ephemeral(
            alan_agent_engine::AgentProcessConfig::default(),
            alan_agent_engine::LlmClient::new(mock),
            alan_agent_engine::ToolRegistry::new(),
        )
        .boot_foreground()
        .await
        .unwrap(),
    );
    let root_pid = service_manager.root_pid();
    let root_ns = service_manager
        .live_namespace_for_pid(root_pid)
        .await
        .unwrap();

    // Drop the client half before calling `handle_mount_companion_term` so writing the JSON
    // acknowledgement fails deterministically with BrokenPipe AFTER mount installation.
    let (client_stream, server_stream) = UnixStream::pair().unwrap();
    drop(client_stream);
    let (read, write) = server_stream.into_split();
    let result = companion_term::handle_mount_companion_term(
        &service_manager,
        Uuid::new_v4(),
        alan_service_manager::CompanionMountRequest {
            tier: alan_service_manager::CompanionTier::Tier1ReadOnly,
            idle_timeout_ms: Some(60_000),
            device_label: "disconnected-client".to_string(),
        },
        read,
        write,
    )
    .await;
    assert!(
        result.is_err(),
        "ACK write to a closed peer stream must surface an error"
    );

    // Cleanup path MUST have immediately unmounted `/mnt/term` and cleared mounted status.
    let status = service_manager.companion_term().status().await;
    assert!(!status.mounted);
    let root_shell = alan_shell::Shell::new(InProcessTransport::new(Arc::new(
        alan_kernel::MountFs::from_live_namespace(root_ns),
    )));
    assert!(
        root_shell
            .ls(alan_service_manager::COMPANION_TERM_MOUNT_PATH)
            .await
            .is_err()
    );

    if let Ok(manager) = Arc::try_unwrap(service_manager) {
        manager.shutdown().await.unwrap();
    }
}
