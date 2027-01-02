//! Runtime tests verifying pinned Roots preserve `/mnt/llm/default` mount
//! narrowing/withholding for children spawned via `/proc/clone`.

use super::*;
use alan_agent_engine::{
    AgentExecutableResult, AgentExecutableStatus, AgentProcessConfig, Config, LlmClient,
    LlmProvider as ProviderId, ProcessDescriptor, ProcessFileTree,
};
use alan_llm::{GenerationResponse, MockLlmProvider, ToolCall};
use chrono::Utc;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

fn text_reply(text: &str) -> GenerationResponse {
    GenerationResponse {
        content: text.to_string(),
        thinking: None,
        thinking_signature: None,
        redacted_thinking: Vec::new(),
        tool_calls: Vec::new(),
        usage: None,
        finish_reason: Some("stop".to_string()),
        provider_response_id: None,
        provider_response_status: None,
        warnings: Vec::new(),
    }
}

#[derive(Debug)]
struct DualProfileFactory {
    default_provider: MockLlmProvider,
    pinned_provider: MockLlmProvider,
}

impl DualProfileFactory {
    fn new() -> Self {
        let hold_root = GenerationResponse {
            content: String::new(),
            thinking: None,
            thinking_signature: None,
            redacted_thinking: Vec::new(),
            tool_calls: vec![ToolCall {
                id: Some("hold-parent".into()),
                name: "hold_parent_task".into(),
                arguments: json!({}),
            }],
            usage: None,
            finish_reason: None,
            provider_response_id: None,
            provider_response_status: None,
            warnings: Vec::new(),
        };
        Self {
            default_provider: MockLlmProvider::new()
                .with_responses(vec![text_reply("reply-from-default")]),
            pinned_provider: MockLlmProvider::new().with_responses(vec![
                hold_root,
                text_reply("reply-from-pinned-child"),
                text_reply("reply-from-pinned-root-done"),
            ]),
        }
    }
}

impl LlmClientFactory for DualProfileFactory {
    fn create(
        &self,
        _base: &Config,
        selected_profile: Option<&str>,
        _connections: &ConnectionsFile,
    ) -> Result<LlmClient> {
        match selected_profile {
            Some("pinned-profile") => Ok(LlmClient::new(self.pinned_provider.clone())),
            Some("default-profile") => Ok(LlmClient::new(self.default_provider.clone())),
            other => anyhow::bail!("unexpected profile `{other:?}`"),
        }
    }
}

fn seed_store(dir: &std::path::Path) -> (ConnectionStoreBindings, std::path::PathBuf) {
    let metadata = dir.join("connections.toml");
    let now = Utc::now();
    let mut connections = ConnectionsFile::default();
    for (profile_id, cred_id, model) in [
        ("default-profile", "default-cred", "gpt-5.4"),
        ("pinned-profile", "pinned-cred", "gpt-5.2"),
    ] {
        connections.credentials.insert(
            cred_id.to_string(),
            ConnectionCredential {
                kind: CredentialKind::SecretString,
                provider_family: ProviderId::OpenAiResponses,
                label: cred_id.to_string(),
                backend: "host_credential_store".to_string(),
            },
        );
        connections.profiles.insert(
            profile_id.to_string(),
            ConnectionProfile {
                provider: ProviderId::OpenAiResponses,
                label: Some(cred_id.to_string()),
                credential_id: Some(cred_id.to_string()),
                created_at: now,
                updated_at: now,
                source: "managed".to_string(),
                settings: BTreeMap::from([("model".to_string(), model.to_string())]),
            },
        );
    }
    connections.default_profile = Some("default-profile".to_string());
    connections.save_to_path(&metadata).unwrap();

    let bindings = ConnectionStoreBindings::new(metadata).unwrap();
    let _init = ConnectionService::open(&bindings).unwrap();
    bindings
        .set_role(
            "default",
            Some(crate::RoleTarget::account_call(
                "default-profile",
                "gpt-5.4",
            )),
        )
        .unwrap();
    let roles_path = bindings.directory().unwrap().join("roles.toml");
    (bindings, roles_path)
}

#[derive(Clone, Copy)]
enum DefaultRoleGrant {
    ReadWrite,
    ReadOnly,
    Omitted,
}

async fn spawn_pinned_child(
    shell: &alan_shell::Shell,
    root: Pid,
    grant: DefaultRoleGrant,
) -> Vec<u8> {
    let descriptors: Value = serde_json::from_slice(
        &shell
            .cat(&format!("/proc/{}/descriptors", root.as_u64()))
            .await
            .unwrap(),
    )
    .unwrap();
    let descriptor = alan_agent_engine::AGENT_DEFINITION_FD.to_string();
    let namespace_path = format!("/proc/{}/namespace", root.as_u64());
    let namespace = String::from_utf8(shell.cat(&namespace_path).await.unwrap()).unwrap();
    let mounts: Vec<_> = namespace
        .lines()
        .filter_map(|line| {
            let (path, access) = line.rsplit_once(' ').unwrap();
            if !child_budget::child_mount(path) {
                return None;
            }
            if path == "/mnt/llm" && matches!(grant, DefaultRoleGrant::Omitted) {
                return None;
            }
            if path == "/mnt/llm/default" {
                return match grant {
                    DefaultRoleGrant::ReadWrite => Some(json!({ "path": path, "access": "rw" })),
                    DefaultRoleGrant::ReadOnly => Some(json!({ "path": path, "access": "ro" })),
                    DefaultRoleGrant::Omitted => None,
                };
            }
            let access = if path == "/mnt/route" { "ro" } else { access };
            Some(json!({ "path": path, "access": access }))
        })
        .collect();
    let generation = shell.stat(&namespace_path).await.unwrap().qid.version;
    let request = json!({
        "initial_task": "check pinned child role grant",
        "spawn": {
            "target": {
                "kind": "definition_descriptor",
                "descriptor": "agent-definition"
            },
            "launch": { "task": "check pinned child role grant" },
            "handles": []
        }
    });
    let exec = json!({
        "executable": "/bin/alan-agent",
        "args": [request.to_string()],
        "link_parent": false,
        "descriptors": { (descriptor.clone()): descriptors[&descriptor] },
        "namespace": { "generation": generation, "mounts": mounts }
    })
    .to_string();
    let child_pid = shell
        .spawn(&exec)
        .await
        .unwrap_or_else(|error| panic!("{error:?}: {exec}"))
        .trim()
        .to_string();

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if shell
                .cat(&format!("/proc/{child_pid}/status"))
                .await
                .unwrap()
                == b"exited\n"
            {
                return shell
                    .cat(&format!("/proc/{child_pid}/io/output"))
                    .await
                    .unwrap();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("child process should exit")
}

#[tokio::test]
async fn pinned_root_children_honor_pinned_profile_and_fail_closed_when_default_role_is_withheld() {
    let temp = tempfile::tempdir().unwrap();
    let (bindings, roles_path) = seed_store(temp.path());
    let roles_before = std::fs::read(&roles_path).unwrap();
    let (_, tools, entered, release, _) = child_budget::admitted_parent_fixture();

    let config_path = temp.path().join("pinned-agent.toml");
    std::fs::write(&config_path, "connection_profile = \"pinned-profile\"\n").unwrap();
    let mut process = AgentProcessConfig::from(Config::from_file(&config_path).unwrap());
    process.agent_config.core_config.memory.enabled = false;

    let launch = ProcessLaunchContext::root().with_descriptor(
        alan_agent_engine::AGENT_DEFINITION_DESCRIPTOR,
        ProcessDescriptor::with_file_tree(
            "/lib/agents/root",
            ProcessFileTree::new(BTreeMap::from([("agent.toml".into(), Vec::new())])).unwrap(),
        )
        .unwrap(),
    );

    let factory = Arc::new(DualProfileFactory::new());
    let mut config = ServiceManagerConfig::ephemeral(
        process,
        launch,
        LlmClient::new(MockLlmProvider::new()),
        tools,
    );
    config.connection_store = Some(bindings);
    config.llm_factory = factory.clone();

    let manager = ServiceManager::boot(config).await.unwrap();

    // Reloading connections must NOT revert the pinned Root back to roles.toml [default].
    manager.connection().reload_connections().await.unwrap();

    let shell = alan_shell::Shell::new(manager.root_namespace.clone());
    shell
        .write("/agent/root/io/input", b"hold parent task for child checks")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), entered.notified())
        .await
        .expect("pinned Root should enter held tool via pinned-profile");
    assert_eq!(factory.pinned_provider.recorded_requests().len(), 1);
    assert!(
        factory.default_provider.recorded_requests().is_empty(),
        "reload must not divert pinned Root to roles.toml [default]"
    );

    // 1. Child with RW `/mnt/llm/default` inherits `pinned-profile` (not `default-profile`).
    let rw_raw = spawn_pinned_child(&shell, manager.root_pid(), DefaultRoleGrant::ReadWrite).await;
    let rw_result = AgentExecutableResult::from_process_output(&rw_raw).unwrap_or_else(|err| {
        panic!(
            "unexpected RW child output: {err}: {}",
            String::from_utf8_lossy(&rw_raw)
        )
    });
    assert_eq!(
        rw_result.status,
        AgentExecutableStatus::Completed,
        "RW pinned child must succeed: {rw_result:?}"
    );
    assert!(
        rw_result.output_text.contains("reply-from-pinned-child"),
        "RW pinned child must invoke pinned-profile: {rw_result:?}"
    );
    assert_eq!(factory.pinned_provider.recorded_requests().len(), 2);
    assert!(factory.default_provider.recorded_requests().is_empty());

    // 2. Child with `/mnt/llm/default` omitted must not invoke any LLM provider.
    let omitted_raw =
        spawn_pinned_child(&shell, manager.root_pid(), DefaultRoleGrant::Omitted).await;
    let omitted_result =
        AgentExecutableResult::from_process_output(&omitted_raw).unwrap_or_else(|err| {
            panic!(
                "unexpected omitted child output: {err}: {}",
                String::from_utf8_lossy(&omitted_raw)
            )
        });
    assert!(
        omitted_result.output_text.is_empty(),
        "omitted-role pinned child must not produce model output: {omitted_result:?}"
    );
    assert_eq!(
        factory.pinned_provider.recorded_requests().len(),
        2,
        "omitted-role child must not invoke pinned-profile"
    );
    assert!(factory.default_provider.recorded_requests().is_empty());

    // 3. Child with `/mnt/llm/default` downgraded to ReadOnly must not invoke any LLM provider.
    let ro_raw = spawn_pinned_child(&shell, manager.root_pid(), DefaultRoleGrant::ReadOnly).await;
    let ro_result = AgentExecutableResult::from_process_output(&ro_raw).unwrap_or_else(|err| {
        panic!(
            "unexpected RO child output: {err}: {}",
            String::from_utf8_lossy(&ro_raw)
        )
    });
    assert!(
        ro_result.output_text.is_empty(),
        "read-only-role pinned child must not produce model output: {ro_result:?}"
    );
    assert_eq!(
        factory.pinned_provider.recorded_requests().len(),
        2,
        "read-only-role child must not invoke pinned-profile"
    );
    assert!(factory.default_provider.recorded_requests().is_empty());

    release.notify_one();
    assert_eq!(
        std::fs::read(&roles_path).unwrap(),
        roles_before,
        "pinned Root and its children must never mutate roles.toml"
    );

    manager.shutdown().await.unwrap();
}
