use super::*;
use alan_ap::{InProcessTransport, reference::MemFs};
use alan_hostfs::{HostDirAccess, HostDirFs};
use alan_kernel::Namespace;
use alan_shell::Shell;

#[tokio::test]
async fn scoped_automation_reads_only_the_target_process_memory() {
    let procfs = ProcFs::new();
    let agents = Arc::new(AgentRootFs::new_with_process_events(
        Arc::new(procfs.clone()),
        Arc::new(procfs.clone()),
    ));
    let mut login = Namespace::new();
    let executable = "/bin/alan-agent";
    login.mount(
        executable,
        InProcessTransport::new(Arc::new(MemFs::empty())),
        Access::ReadOnly,
    );
    for path in ["/memory", "/mnt/mem", "/mnt/mem/project:alpha", "/mnt/work"] {
        login.mount(
            path,
            InProcessTransport::new(Arc::new(MemFs::with_read_only_file("note", b"A"))),
            Access::ReadOnly,
        );
    }
    let login = LiveNamespace::new(login);
    let register = async |namespace: LiveNamespace| {
        let pid = spawn_process(
            &procfs,
            None,
            namespace.clone(),
            Credentials::system(),
            executable,
        )
        .await
        .unwrap();
        procfs.bind_live_namespace(pid, namespace).await;
        let name = pid.as_u64().to_string();
        agents
            .bind_process(name.clone(), Arc::new(alan_agentfs::AgentFs::new()))
            .await;
        name
    };
    agents.set_root_process(register(login.clone()).await).await;
    let target = LiveNamespace::new(login.snapshot().child());
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("note"), b"B").unwrap();
    let store = HostDirFs::new(temp.path(), HostDirAccess::ReadWrite).unwrap();
    target.replace_mount(
        "/memory",
        InProcessTransport::new(Arc::new(store)),
        Access::ReadWrite,
    );
    let name = register(target.clone()).await;
    let service = LocalEntryService::new_with_agent_root(procfs, login, agents);
    let (scoped, _connection) = service
        .namespace_for_automation(&name, false)
        .await
        .unwrap();
    let shell = Shell::new(InProcessTransport::new(scoped));
    assert_eq!(shell.cat("/memory/note").await.unwrap(), b"B");
    assert_eq!(shell.ls("/memory").await.unwrap(), ["note"]);
    assert_eq!(
        shell.write("/memory/note", b"change").await,
        Err(ErrorCode::NoAccess)
    );
    assert!(shell.cat("/mnt/work/note").await.is_err());
    assert!(shell.cat("/mnt/mem/note").await.is_err());
    assert!(shell.cat("/mnt/mem/project:alpha/note").await.is_err());

    target.unmount("/memory");
    let (empty, _) = service
        .namespace_for_automation(&name, false)
        .await
        .unwrap();
    assert!(
        Shell::new(InProcessTransport::new(empty))
            .cat("/memory/note")
            .await
            .is_err()
    );

    let (root, _) = service
        .namespace_for_automation("root", true)
        .await
        .unwrap();
    for view in [root, service.namespace_for_local_client()] {
        let shell = Shell::new(InProcessTransport::new(view));
        assert_eq!(shell.cat("/memory/note").await.unwrap(), b"A");
        assert_eq!(shell.cat("/mnt/mem/note").await.unwrap(), b"A");
        assert_eq!(shell.cat("/mnt/work/note").await.unwrap(), b"A");
    }
}

struct StaticExport {
    tree: InProcessTransport,
}

impl std::fmt::Debug for StaticExport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StaticExport")
    }
}

impl crate::host_mount::HostMountExport for StaticExport {
    fn file_tree(&self) -> InProcessTransport {
        self.tree.clone()
    }
    fn revoke(&self) {}
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[tokio::test]
async fn scoped_automation_reads_only_target_host_mount_grants_read_only() {
    let procfs = ProcFs::new();
    let agents = Arc::new(AgentRootFs::new_with_process_events(
        Arc::new(procfs.clone()),
        Arc::new(procfs.clone()),
    ));
    let host_mount = crate::HostMountService::unavailable();

    let mut login = Namespace::new();
    let executable = "/bin/alan-agent";
    login.mount(
        executable,
        InProcessTransport::new(Arc::new(MemFs::empty())),
        Access::ReadOnly,
    );
    login.mount(
        "/mnt/host-mount",
        InProcessTransport::new(host_mount.file_server()),
        Access::ReadWrite,
    );
    let login = LiveNamespace::new(login);

    let spawn_agent = async |namespace: LiveNamespace| {
        let pid = spawn_process(
            &procfs,
            None,
            namespace.clone(),
            Credentials::system(),
            executable,
        )
        .await
        .unwrap();
        namespace.replace_mount(
            "/mnt/host-mount",
            InProcessTransport::new(host_mount.file_server_for_process(pid.as_u64())),
            Access::ReadWrite,
        );
        procfs.bind_live_namespace(pid, namespace.clone()).await;
        host_mount.register_process(pid, namespace);
        agents
            .bind_process(
                pid.as_u64().to_string(),
                Arc::new(alan_agentfs::AgentFs::new()),
            )
            .await;
        pid
    };

    let root_ns = LiveNamespace::new(login.snapshot().child());
    let root_pid = spawn_agent(root_ns).await;
    agents.set_root_process(root_pid.as_u64().to_string()).await;

    let scoped_ns = LiveNamespace::new(login.snapshot().child());
    let scoped_pid = spawn_agent(scoped_ns).await;

    let empty_ns = LiveNamespace::new(login.snapshot().child());
    let empty_pid = spawn_agent(empty_ns).await;

    let export = Arc::new(StaticExport {
        tree: InProcessTransport::new(Arc::new(MemFs::empty())),
    });
    host_mount
        .grant_direct_with_scopes(
            root_pid,
            "root-proj".into(),
            "root-proj".into(),
            "/mnt/grants/root-proj".into(),
            crate::HostMountAccess::ReadWrite,
            export.clone(),
            "saved-grant",
            Vec::new(),
        )
        .unwrap();
    host_mount
        .grant_direct_with_scopes(
            scoped_pid,
            "scoped-proj".into(),
            "scoped-proj".into(),
            "/mnt/grants/scoped-proj".into(),
            crate::HostMountAccess::ReadOnly,
            export,
            "saved-grant",
            Vec::new(),
        )
        .unwrap();

    let service = LocalEntryService::new_with_agent_root(procfs, login, agents);

    // Scoped process sees ONLY its own grant record, strictly read-only.
    let (scoped_view, _conn1) = service
        .namespace_for_automation(&scoped_pid.as_u64().to_string(), false)
        .await
        .unwrap();
    let scoped_shell = Shell::new(InProcessTransport::new(scoped_view));
    assert_eq!(
        scoped_shell.ls("/mnt/host-mount/grants").await.unwrap(),
        vec!["scoped-proj".to_string()]
    );
    let record: crate::HostMountGrantRecord = serde_json::from_slice(
        &scoped_shell
            .cat("/mnt/host-mount/grants/scoped-proj/record")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(record.id, "scoped-proj");
    assert_eq!(record.namespace_path, "/mnt/grants/scoped-proj");
    assert_eq!(record.access, crate::HostMountAccess::ReadOnly);
    assert!(record.active);

    // Root's grant is hidden fail-closed with NotFound (not NotDirectory).
    assert_eq!(
        scoped_shell.stat("/mnt/host-mount/grants/root-proj").await,
        Err(ErrorCode::NotFound)
    );
    // Automation view cannot open requests/clone for writing.
    assert_eq!(
        scoped_shell
            .write("/mnt/host-mount/requests/clone", b"{}")
            .await,
        Err(ErrorCode::NoAccess)
    );

    // Unmounted scoped process sees zero grants (never leaks Root's grant).
    let (empty_view, _conn2) = service
        .namespace_for_automation(&empty_pid.as_u64().to_string(), false)
        .await
        .unwrap();
    let empty_shell = Shell::new(InProcessTransport::new(empty_view));
    assert_eq!(
        empty_shell.ls("/mnt/host-mount/grants").await.unwrap(),
        Vec::<String>::new()
    );
}
