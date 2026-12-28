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
