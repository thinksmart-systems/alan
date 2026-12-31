use std::collections::BTreeSet;

use super::*;

#[tokio::test]
async fn foreground_instances_have_independent_lifetimes() {
    use alan_ap::InProcessTransport;
    use alan_shell::Shell;
    let boot = || {
        HostBootConfig::ephemeral(
            alan_agent_engine::AgentProcessConfig::default(),
            alan_agent_engine::LlmClient::new(alan_llm::MockLlmProvider::new()),
            alan_agent_engine::ToolRegistry::new(),
        )
        .boot_foreground()
    };
    let first = boot().await.unwrap();
    let second = boot().await.unwrap();
    assert_ne!(first.boot_id(), second.boot_id());
    let first_shell = Shell::new(InProcessTransport::new(
        first.local_entry().namespace_for_local_client(),
    ));
    let second_shell = Shell::new(InProcessTransport::new(
        second.local_entry().namespace_for_local_client(),
    ));
    first_shell.ls("/agent/root").await.unwrap();
    second_shell.ls("/agent/root").await.unwrap();
    first.shutdown().await.unwrap();
    assert!(first_shell.ls("/agent/root").await.is_err());
    second_shell.ls("/agent/root").await.unwrap();
    second.shutdown().await.unwrap();
    assert!(second_shell.ls("/agent/root").await.is_err());
}

#[test]
fn product_root_agent_has_all_builtin_tools() {
    let tools = product_tool_registry(Arc::new(Config::default()));
    let names = tools
        .list_tools()
        .into_iter()
        .map(str::to_string)
        .collect::<BTreeSet<_>>();

    let expected: BTreeSet<String> = [
        "bash",
        "edit_file",
        "glob",
        "grep",
        "list_dir",
        "read_file",
        "write_file",
    ]
    .into_iter()
    .chain(cfg!(feature = "codemode").then_some("codemode"))
    .chain(cfg!(all(feature = "codemode", target_os = "macos")).then_some("check_command"))
    .map(str::to_string)
    .collect();
    assert_eq!(names, expected);
    for tool in &expected {
        assert!(tools.has_tool_factory(tool), "missing Tool factory: {tool}");
        assert!(tools.has(tool), "missing registered Tool: {tool}");
    }
}

#[tokio::test]
async fn missing_connection_keeps_host_bootable_but_generation_unavailable() {
    let temp = tempfile::tempdir().unwrap();
    let factory = ProductLlmClientFactory {
        credentials_dir: temp.path().to_path_buf(),
        managed_auth: None,
        _installation_access: None,
    };

    let mut client = factory
        .create(&Config::default(), None, &ConnectionsFile::default())
        .unwrap();

    assert_eq!(client.provider_name(), "unconfigured");
    assert_eq!(
        client.chat(None, "hello").await.unwrap_err().to_string(),
        "no Connection Service profile selected"
    );
}
