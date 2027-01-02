//! Behavior tests for explicit `connection_profile` pinning vs `roles.toml` `[default]`.

#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        reason = "test fixtures fail fast"
    )
)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use alan_agent_engine::{
    AgentProcessConfig, AgentRuntimeStoreBindings, Config, LlmClient, LlmProvider as ProviderId,
    ToolRegistry,
};
use alan_agent_protocol::{UiEvent, UiModelSnapshot};
use alan_ap::InProcessTransport;
use alan_llm::{GenerationResponse, MockLlmProvider};
use alan_service_manager::{
    ConnectionCredential, ConnectionProfile, ConnectionService, ConnectionStoreBindings,
    ConnectionsFile, CredentialKind, LlmClientFactory, ProcessLaunchContext, RoleTarget,
    ServiceManager, ServiceManagerConfig, SessionLaunchOptions,
};
use alan_shell::Shell;
use chrono::Utc;
use serde_json::Value;

#[derive(Debug)]
struct PerProfileMockFactory {
    default_provider: MockLlmProvider,
    pinned_provider: MockLlmProvider,
}

impl PerProfileMockFactory {
    fn new() -> Self {
        let reply = |text: &str| GenerationResponse {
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
        };
        Self {
            default_provider: MockLlmProvider::new().with_responses(vec![
                reply("reply-from-default"),
                reply("reply-from-default"),
            ]),
            pinned_provider: MockLlmProvider::new()
                .with_responses(vec![reply("reply-from-pinned"), reply("reply-from-pinned")]),
        }
    }
}

impl LlmClientFactory for PerProfileMockFactory {
    fn create(
        &self,
        _base: &Config,
        selected_profile: Option<&str>,
        _connections: &ConnectionsFile,
    ) -> anyhow::Result<LlmClient> {
        match selected_profile {
            Some("pinned-profile") => Ok(LlmClient::new(self.pinned_provider.clone())),
            Some("default-profile") => Ok(LlmClient::new(self.default_provider.clone())),
            other => anyhow::bail!("unexpected profile selection `{other:?}`"),
        }
    }
}

fn openai_profile(credential_id: &str, model: &str) -> ConnectionProfile {
    let now = Utc::now();
    ConnectionProfile {
        provider: ProviderId::OpenAiResponses,
        label: Some(credential_id.to_string()),
        credential_id: Some(credential_id.to_string()),
        created_at: now,
        updated_at: now,
        source: "managed".to_string(),
        settings: BTreeMap::from([("model".to_string(), model.to_string())]),
    }
}

fn seed_two_profile_store(dir: &std::path::Path) -> (ConnectionStoreBindings, std::path::PathBuf) {
    let metadata = dir.join("connections.toml");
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
        connections
            .profiles
            .insert(profile_id.to_string(), openai_profile(cred_id, model));
    }
    connections.default_profile = Some("default-profile".to_string());
    connections.save_to_path(&metadata).unwrap();

    let bindings = ConnectionStoreBindings::new(metadata).unwrap();
    let _init = ConnectionService::open(&bindings).unwrap();
    bindings
        .set_role(
            "default",
            Some(RoleTarget::account_call("default-profile", "gpt-5.4")),
        )
        .unwrap();
    let roles_path = bindings.directory().unwrap().join("roles.toml");
    assert!(roles_path.is_file(), "roles.toml should be initialized");
    (bindings, roles_path)
}

async fn run_turn_and_read_output(shell: &Shell, agent_base: &str, prompt: &str) -> String {
    shell
        .write(&format!("{agent_base}/io/input"), prompt.as_bytes())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let output = String::from_utf8(
                shell
                    .cat(&format!("{agent_base}/io/output"))
                    .await
                    .unwrap_or_default(),
            )
            .unwrap();
            let activity: Value = serde_json::from_slice(
                &shell
                    .cat(&format!("{agent_base}/machine/ui/activity"))
                    .await
                    .unwrap(),
            )
            .unwrap();
            if !output.trim().is_empty() && activity["state"] == "idle" {
                return output;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("turn should complete")
}

async fn send_ctl_and_wait_result(
    shell: &Shell,
    agent_base: &str,
    id: &str,
    command: &str,
) -> bool {
    let events_path = format!("{agent_base}/machine/ui/events");
    let before = shell.cat(&events_path).await.unwrap_or_default().len();
    let frame = format!(
        "ctl-v1 {}",
        serde_json::json!({ "id": id, "command": command })
    );
    shell
        .write(&format!("{agent_base}/machine/ctl"), frame.as_bytes())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let raw = shell.cat(&events_path).await.unwrap_or_default();
            if raw.len() > before {
                let tail = String::from_utf8_lossy(&raw[before..]);
                for line in tail.lines() {
                    if let Ok(UiEvent::ControlResult {
                        id: event_id, ok, ..
                    }) = serde_json::from_str::<UiEvent>(line)
                        && event_id == id
                    {
                        return ok;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("ctl_result should arrive")
}

#[tokio::test]
async fn config_pinned_connection_profile_overrides_roles_default_without_mutating_roles() {
    let temp = tempfile::tempdir().unwrap();
    let (bindings, roles_path) = seed_two_profile_store(temp.path());
    let roles_before = std::fs::read(&roles_path).unwrap();

    // Load an explicit agent.toml (identical to ALAN_CONFIG_PATH / workflow model_profile).
    let override_config_path = temp.path().join("pinned-agent.toml");
    std::fs::write(
        &override_config_path,
        "connection_profile = \"pinned-profile\"\n",
    )
    .unwrap();
    let loaded = Config::from_file(&override_config_path).unwrap();
    let process = AgentProcessConfig::from(loaded);

    let factory = Arc::new(PerProfileMockFactory::new());
    let mut config = ServiceManagerConfig::ephemeral(
        process,
        ProcessLaunchContext::root(),
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    );
    config.connection_store = Some(bindings);
    config.llm_factory = factory.clone();

    let manager = ServiceManager::boot(config).await.unwrap();
    assert_eq!(manager.root_model(), Some("gpt-5.2"));

    let (_, _, namespace) = manager.local_entry().create_and_handoff().await.unwrap();
    let shell = Shell::new(InProcessTransport::new(namespace));

    let output = run_turn_and_read_output(&shell, "/agent/root", "ping pinned").await;
    assert!(
        output.contains("reply-from-pinned"),
        "expected pinned-profile reply, got: {output}"
    );
    assert_eq!(factory.pinned_provider.recorded_requests().len(), 1);
    assert!(
        factory.default_provider.recorded_requests().is_empty(),
        "roles.toml [default] provider must not be called when connection_profile is pinned"
    );

    let models_doc: UiModelSnapshot =
        serde_json::from_slice(&shell.cat("/agent/root/machine/ui/models").await.unwrap()).unwrap();
    let catalog = models_doc.catalog.expect("catalog published");
    assert_eq!(catalog.profile, "pinned-profile");
    assert!(
        catalog.profiles.is_empty(),
        "pinned Root must not expose cross-profile switching catalog: {catalog:?}"
    );
    assert_eq!(
        models_doc
            .selected_next
            .as_ref()
            .map(|binding| binding.profile.as_str()),
        Some("pinned-profile")
    );

    // Cross-profile switch must fail closed.
    let denied = send_ctl_and_wait_result(
        &shell,
        "/agent/root",
        "ctl-cross",
        "select-model ctl-cross default-profile::gpt-5.4",
    )
    .await;
    assert!(!denied, "cross-profile switch must be rejected");

    // Same-profile model switch succeeds locally without mutating roles.toml.
    let allowed = send_ctl_and_wait_result(
        &shell,
        "/agent/root",
        "ctl-same",
        "select-model ctl-same pinned-profile::gpt-5.4",
    )
    .await;
    assert!(allowed, "same-profile switch should succeed");
    assert_eq!(
        std::fs::read(&roles_path).unwrap(),
        roles_before,
        "pinned Root must never mutate roles.toml"
    );

    manager.shutdown().await.unwrap();
}

#[tokio::test]
async fn unpinned_root_uses_roles_default_while_explicit_session_connection_pins_cleanly() {
    let temp = tempfile::tempdir().unwrap();
    let (bindings, roles_path) = seed_two_profile_store(temp.path());
    let roles_before = std::fs::read(&roles_path).unwrap();

    let factory = Arc::new(PerProfileMockFactory::new());
    let mut config = ServiceManagerConfig::ephemeral(
        AgentProcessConfig::default(),
        ProcessLaunchContext::root(),
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    );
    config.connection_store = Some(bindings);
    config.llm_factory = factory.clone();

    let manager = ServiceManager::boot(config).await.unwrap();
    let (_, _, namespace) = manager.local_entry().create_and_handoff().await.unwrap();
    let root_shell = Shell::new(InProcessTransport::new(namespace));

    let root_output = run_turn_and_read_output(&root_shell, "/agent/root", "ping default").await;
    assert!(
        root_output.contains("reply-from-default"),
        "unpinned Root should continue using roles.toml [default]: {root_output}"
    );
    assert_eq!(factory.default_provider.recorded_requests().len(), 1);
    assert!(factory.pinned_provider.recorded_requests().is_empty());

    // Opening a session with an explicit llm_connection pins that session without mutating roles.toml.
    let session = manager
        .open_session(SessionLaunchOptions::default().with_llm_connection("pinned-profile"))
        .await
        .unwrap();
    let session_shell = Shell::new(session.namespace.clone());
    let session_output =
        run_turn_and_read_output(&session_shell, &session.agent_path, "ping session").await;
    assert!(
        session_output.contains("reply-from-pinned"),
        "explicit session llm_connection must not be overridden by roles.toml [default]: {session_output}"
    );
    assert_eq!(factory.pinned_provider.recorded_requests().len(), 1);
    assert_eq!(factory.default_provider.recorded_requests().len(), 1);
    assert_eq!(
        std::fs::read(&roles_path).unwrap(),
        roles_before,
        "explicit session connection pin must not mutate roles.toml"
    );

    session.close().await.unwrap();
    manager.shutdown().await.unwrap();
}

#[tokio::test]
async fn pinned_root_recovers_persisted_role_rollout_without_mutating_roles() {
    let temp = tempfile::tempdir().unwrap();
    let (bindings, roles_path) = seed_two_profile_store(temp.path());
    let roles_before = std::fs::read(&roles_path).unwrap();

    let override_config_path = temp.path().join("pinned-agent.toml");
    std::fs::write(
        &override_config_path,
        "connection_profile = \"pinned-profile\"\n",
    )
    .unwrap();
    let stores = AgentRuntimeStoreBindings {
        rollouts: temp.path().join("rollouts"),
        checkpoints: temp.path().join("checkpoints"),
        cache: temp.path().join("cache"),
        tmp: temp.path().join("tmp"),
        metadata: temp.path().join("runtime-metadata"),
    };
    std::fs::create_dir_all(&stores.tmp).unwrap();

    let make_config = |resume_root: bool, factory: Arc<PerProfileMockFactory>| {
        let mut process =
            AgentProcessConfig::from(Config::from_file(&override_config_path).unwrap());
        process.store_bindings = Some(stores.clone());
        let mut config = ServiceManagerConfig::ephemeral(
            process,
            ProcessLaunchContext::root(),
            LlmClient::new(MockLlmProvider::new()),
            ToolRegistry::new(),
        );
        config.resume_root = resume_root;
        config.connection_store = Some(bindings.clone());
        config.llm_factory = factory;
        config
    };

    // Boot 1: persist a model selection (`pinned-profile::gpt-5.4`) into a durable rollout.
    let factory1 = Arc::new(PerProfileMockFactory::new());
    let manager1 = ServiceManager::boot(make_config(false, factory1))
        .await
        .unwrap();
    let (_, _, ns1) = manager1.local_entry().create_and_handoff().await.unwrap();
    let shell1 = Shell::new(InProcessTransport::new(ns1));
    let selected = send_ctl_and_wait_result(
        &shell1,
        "/agent/root",
        "ctl-persist",
        "select-model ctl-persist pinned-profile::gpt-5.4",
    )
    .await;
    assert!(selected, "initial same-profile selection should succeed");
    let first_reply = run_turn_and_read_output(&shell1, "/agent/root", "before restart").await;
    assert!(first_reply.contains("reply-from-pinned"), "{first_reply}");
    manager1.shutdown().await.unwrap();

    // Verify the persisted rollout records role-bound `default-account:` revisions so
    // pinned Roots remain on the mounted `/mnt/llm/default` role architecture.
    let mut rollout_files = Vec::new();
    let mut stack = vec![stores.rollouts.clone()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl") {
                rollout_files.push(path);
            }
        }
    }
    fn count_default_account_revisions(value: &Value, count: &mut usize) {
        match value {
            Value::Object(map) => {
                if let Some(Value::Object(binding)) = map.get("callable_binding")
                    && let Some(Value::String(rev)) = binding.get("revision")
                    && rev.starts_with("default-account:")
                {
                    *count += 1;
                }
                for child in map.values() {
                    count_default_account_revisions(child, count);
                }
            }
            Value::Array(items) => {
                for item in items {
                    count_default_account_revisions(item, count);
                }
            }
            _ => {}
        }
    }

    assert!(!rollout_files.is_empty(), "expected persisted rollout file");
    let mut role_revisions = 0usize;
    for path in &rollout_files {
        let content = std::fs::read_to_string(path).unwrap();
        for line in content.lines() {
            let value: Value = serde_json::from_str(line).unwrap();
            count_default_account_revisions(&value, &mut role_revisions);
        }
    }
    assert!(
        role_revisions > 0,
        "expected persisted rollout to record default-account: role revisions"
    );

    // Boot 2: resume the pinned Root from its persisted role-bound rollout.
    let factory2 = Arc::new(PerProfileMockFactory::new());
    let manager2 = ServiceManager::boot(make_config(true, factory2.clone()))
        .await
        .expect("pinned Root must recover persisted default-account: rollout bindings");
    let (_, _, ns2) = manager2.local_entry().create_and_handoff().await.unwrap();
    let shell2 = Shell::new(InProcessTransport::new(ns2));

    let models_doc: UiModelSnapshot =
        serde_json::from_slice(&shell2.cat("/agent/root/machine/ui/models").await.unwrap())
            .unwrap();
    let selected_next = models_doc
        .selected_next
        .expect("recovered selected_next model binding");
    assert_eq!(selected_next.profile, "pinned-profile");
    assert_eq!(selected_next.model, "gpt-5.4");

    let resumed_reply = run_turn_and_read_output(&shell2, "/agent/root", "after restart").await;
    assert!(
        resumed_reply.contains("reply-from-pinned"),
        "recovered pinned Root should continue using pinned-profile: {resumed_reply}"
    );
    assert_eq!(factory2.pinned_provider.recorded_requests().len(), 1);
    assert!(factory2.default_provider.recorded_requests().is_empty());
    assert_eq!(
        std::fs::read(&roles_path).unwrap(),
        roles_before,
        "recovering pinned Root must not mutate roles.toml"
    );

    manager2.shutdown().await.unwrap();
}
