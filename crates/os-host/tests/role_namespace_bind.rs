//! Slice 4.3 integration coverage: per-process role binds in an embedded host.

#![cfg_attr(test, allow(clippy::unwrap_used, reason = "test fixtures fail fast"))]

use std::collections::BTreeMap;
use std::path::Path;

use alan_agent_engine::{LlmClient, LlmProvider as ProviderId};
use alan_llm::MockLlmProvider;
use alan_os_host::embed::{
    EmbeddedAlan, EmbeddedConfig, HostMountAccess, LlmSource, SessionOptions,
};
use alan_service_manager::{
    ConnectionCredential, ConnectionProfile, ConnectionsFile, CredentialKind,
};

const ROLE_TARGET: &str = "accounts/openai-main/call/gpt-5.4";

fn aggregate() -> ConnectionsFile {
    let at = "2026-01-01T00:00:00Z".parse().unwrap();
    let mut file = ConnectionsFile::default();
    file.credentials.insert(
        "openai-cred".to_string(),
        ConnectionCredential {
            kind: CredentialKind::SecretString,
            provider_family: ProviderId::OpenAiResponses,
            label: "OpenAI".to_string(),
            backend: "host_credential_store".to_string(),
        },
    );
    file.profiles.insert(
        "openai-main".to_string(),
        ConnectionProfile {
            provider: ProviderId::OpenAiResponses,
            label: Some("OpenAI".to_string()),
            credential_id: Some("openai-cred".to_string()),
            created_at: at,
            updated_at: at,
            source: "managed".to_string(),
            settings: BTreeMap::from([("model".to_string(), "gpt-5.4".to_string())]),
        },
    );
    file.default_profile = Some("openai-main".to_string());
    file
}

fn write_roles(dir: &Path, roles: &[&str]) {
    let mut text = String::from("version = 1\n");
    for role in roles {
        text.push_str(&format!("\n[{role}]\ntarget = \"{ROLE_TARGET}\"\n"));
    }
    std::fs::write(dir.join("roles.toml"), text).unwrap();
}

fn connection_dir(system_root: &Path) -> std::path::PathBuf {
    let dir = system_root.join("services").join("connections");
    std::fs::create_dir_all(&dir).unwrap();
    aggregate()
        .save_to_path(&dir.join("connections.toml"))
        .unwrap();
    dir
}

fn boot(system_root: &Path) -> impl std::future::Future<Output = anyhow::Result<EmbeddedAlan>> {
    EmbeddedAlan::boot(EmbeddedConfig::isolated(
        system_root.to_path_buf(),
        LlmSource::Client(LlmClient::new(MockLlmProvider::new())),
    ))
}

#[tokio::test]
async fn roles_bind_per_process_and_withhold_unbound_capabilities() {
    let temp = tempfile::tempdir().unwrap();
    let system_root = temp.path().join("system-store");
    let conn_dir = connection_dir(&system_root);
    write_roles(&conn_dir, &["default", "system1"]);

    let app = boot(&system_root).await.unwrap();

    // The host login namespace sees the bound roles and not the withheld one.
    let shell = app.shell();
    let default_entries = shell.ls("/mnt/llm/default").await.unwrap();
    assert!(
        default_entries.contains(&"clone".to_string()),
        "bound default exposes a callable: {default_entries:?}"
    );
    assert!(shell.ls("/mnt/llm/system1").await.is_ok());
    assert!(
        shell.ls("/mnt/llm/system2").await.is_err(),
        "unbound system2 is withheld"
    );

    // A child Agent session keeps the same per-process binds and withholding.
    let session = app.open_session(SessionOptions::default()).await.unwrap();
    let child = app
        .spawn_child_session(session.pid(), SessionOptions::default())
        .await
        .unwrap();
    let child_shell = child.shell().clone();
    assert!(child_shell.ls("/mnt/llm/default").await.is_ok());
    assert!(child_shell.ls("/mnt/llm/system1").await.is_ok());
    assert!(
        child_shell.ls("/mnt/llm/system2").await.is_err(),
        "child Agent Process must withhold unbound system2"
    );
    child.close().await.unwrap();
    app.close_session(session.pid()).await.unwrap();
    app.shutdown().await.unwrap();

    // Rebinding switches the exposed role on the next launch.
    write_roles(&system_root.join("connections"), &["default", "system2"]);
    let app = boot(&system_root).await.unwrap();
    let shell = app.shell();
    assert!(shell.ls("/mnt/llm/system1").await.is_err());
    assert!(shell.ls("/mnt/llm/system2").await.is_ok());
    app.shutdown().await.unwrap();
}

#[derive(Debug, Clone)]
struct DelegatedMultiMountProvider {
    rw_mount_path: String,
    rw_grant_id: String,
    ro_m3_path: String,
    ro_m3_grant_id: String,
    ro_slowpage_path: String,
    ro_slowpage_grant_id: String,
    child_tool_outputs: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    root_tool_outputs: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

fn stream_text(text: String) -> tokio::sync::mpsc::Receiver<alan_llm::StreamChunk> {
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    tokio::spawn(async move {
        let _ = tx
            .send(alan_llm::StreamChunk {
                text: Some(text),
                thinking: None,
                thinking_signature: None,
                redacted_thinking: None,
                usage: None,
                provider_response_id: None,
                provider_response_status: None,
                sequence_number: None,
                tool_call_delta: None,
                is_finished: false,
                finish_reason: None,
            })
            .await;
        let _ = tx
            .send(alan_llm::StreamChunk {
                text: None,
                thinking: None,
                thinking_signature: None,
                redacted_thinking: None,
                usage: None,
                provider_response_id: None,
                provider_response_status: None,
                sequence_number: None,
                tool_call_delta: None,
                is_finished: true,
                finish_reason: Some("stop".to_string()),
            })
            .await;
    });
    rx
}

fn stream_tool_calls(
    calls: Vec<alan_llm::ToolCall>,
) -> tokio::sync::mpsc::Receiver<alan_llm::StreamChunk> {
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    tokio::spawn(async move {
        for (index, tool_call) in calls.into_iter().enumerate() {
            let arguments =
                serde_json::to_string(&tool_call.arguments).unwrap_or_else(|_| "{}".into());
            let _ = tx
                .send(alan_llm::StreamChunk {
                    text: None,
                    thinking: None,
                    thinking_signature: None,
                    redacted_thinking: None,
                    usage: None,
                    provider_response_id: None,
                    provider_response_status: None,
                    sequence_number: None,
                    tool_call_delta: Some(alan_llm::ToolCallDelta {
                        index,
                        id: tool_call.id,
                        name: Some(tool_call.name),
                        arguments_delta: Some(arguments.clone()),
                        arguments: Some(arguments),
                    }),
                    is_finished: false,
                    finish_reason: None,
                })
                .await;
        }
        let _ = tx
            .send(alan_llm::StreamChunk {
                text: None,
                thinking: None,
                thinking_signature: None,
                redacted_thinking: None,
                usage: None,
                provider_response_id: None,
                provider_response_status: None,
                sequence_number: None,
                tool_call_delta: None,
                is_finished: true,
                finish_reason: Some("tool_calls".to_string()),
            })
            .await;
    });
    rx
}

#[async_trait::async_trait]
impl alan_llm::LlmProvider for DelegatedMultiMountProvider {
    async fn generate(
        &mut self,
        _request: alan_llm::GenerationRequest,
    ) -> anyhow::Result<alan_llm::GenerationResponse> {
        Ok(alan_llm::GenerationResponse {
            content: "ok".to_string(),
            thinking: None,
            thinking_signature: None,
            redacted_thinking: Vec::new(),
            tool_calls: Vec::new(),
            usage: None,
            finish_reason: Some("stop".to_string()),
            provider_response_id: None,
            provider_response_status: None,
            warnings: Vec::new(),
        })
    }

    async fn chat(&mut self, _system: Option<&str>, _user: &str) -> anyhow::Result<String> {
        Ok("allow".to_string())
    }

    async fn generate_stream(
        &mut self,
        request: alan_llm::GenerationRequest,
    ) -> anyhow::Result<tokio::sync::mpsc::Receiver<alan_llm::StreamChunk>> {
        let has_user = |needle: &str| {
            request.messages.iter().any(|m| {
                m.role == alan_llm::MessageRole::User
                    && (m.content.contains(needle)
                        || m.content_parts
                            .iter()
                            .any(|p| format!("{p:?}").contains(needle)))
            })
        };
        let tool_outputs: Vec<String> = request
            .messages
            .iter()
            .filter(|m| m.role == alan_llm::MessageRole::Tool)
            .map(|m| m.content.clone())
            .collect();

        if has_user("DOGFOOD_F7_CHILD") {
            if !tool_outputs.is_empty() {
                *self.child_tool_outputs.lock().unwrap() = tool_outputs;
                return Ok(stream_text("CHILD_REPO_WORKER_OK".to_string()));
            }
            return Ok(stream_tool_calls(vec![
                alan_llm::ToolCall {
                    id: Some("child_read_rw".to_string()),
                    name: "read_file".to_string(),
                    arguments: serde_json::json!({ "path": "work.txt" }),
                },
                alan_llm::ToolCall {
                    id: Some("child_read_m3".to_string()),
                    name: "read_file".to_string(),
                    arguments: serde_json::json!({
                        "path": format!("{}/m3.txt", self.ro_m3_path)
                    }),
                },
                alan_llm::ToolCall {
                    id: Some("child_read_slowpage".to_string()),
                    name: "read_file".to_string(),
                    arguments: serde_json::json!({
                        "path": format!("{}/slowpage.txt", self.ro_slowpage_path)
                    }),
                },
            ]));
        }

        if !tool_outputs.is_empty() {
            *self.root_tool_outputs.lock().unwrap() = tool_outputs;
            return Ok(stream_text("ROOT_DELEGATED_OK".to_string()));
        }

        Ok(stream_tool_calls(vec![alan_llm::ToolCall {
            id: Some("call_delegate".to_string()),
            name: "invoke_delegated_skill".to_string(),
            arguments: serde_json::json!({
                "skill_id": "repo-coding",
                "target": "repo-worker",
                "task": "DOGFOOD_F7_CHILD Inspect mounted files.",
                "cwd": self.rw_mount_path,
                "host_mounts": [
                    {
                        "grant": self.rw_grant_id,
                        "target": self.rw_mount_path,
                        "access": "read_write"
                    },
                    {
                        "grant": self.ro_m3_grant_id,
                        "target": self.ro_m3_path,
                        "access": "read_only"
                    },
                    {
                        "grant": self.ro_slowpage_grant_id,
                        "target": self.ro_slowpage_path,
                        "access": "read_only"
                    }
                ]
            }),
        }]))
    }

    fn provider_name(&self) -> &'static str {
        "delegated-multi-mount-mock"
    }
}

#[tokio::test]
async fn delegated_skill_repo_coding_launches_with_bound_roles_and_multi_grant_host_mounts() {
    let temp = tempfile::tempdir().unwrap();
    let system_root = temp.path().join("system-store");
    let conn_dir = connection_dir(&system_root);
    write_roles(&conn_dir, &["default", "system1", "system2"]);

    let rw_dir = temp.path().join("alan-gui-wt");
    let ro_m3_dir = temp.path().join("m3-ref");
    let ro_slowpage_dir = temp.path().join("slowpage-ref");
    std::fs::create_dir_all(&rw_dir).unwrap();
    std::fs::create_dir_all(&ro_m3_dir).unwrap();
    std::fs::create_dir_all(&ro_slowpage_dir).unwrap();
    std::fs::write(rw_dir.join("work.txt"), "rw-marker\n").unwrap();
    std::fs::write(ro_m3_dir.join("m3.txt"), "m3-marker\n").unwrap();
    std::fs::write(ro_slowpage_dir.join("slowpage.txt"), "slowpage-marker\n").unwrap();

    let child_tool_outputs = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let root_tool_outputs = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let placeholder_provider = DelegatedMultiMountProvider {
        rw_mount_path: String::new(),
        rw_grant_id: String::new(),
        ro_m3_path: String::new(),
        ro_m3_grant_id: String::new(),
        ro_slowpage_path: String::new(),
        ro_slowpage_grant_id: String::new(),
        child_tool_outputs: child_tool_outputs.clone(),
        root_tool_outputs: root_tool_outputs.clone(),
    };

    let shared_provider = std::sync::Arc::new(std::sync::Mutex::new(placeholder_provider));
    #[derive(Debug, Clone)]
    struct SharedProxy(std::sync::Arc<std::sync::Mutex<DelegatedMultiMountProvider>>);
    #[async_trait::async_trait]
    impl alan_llm::LlmProvider for SharedProxy {
        async fn generate(
            &mut self,
            request: alan_llm::GenerationRequest,
        ) -> anyhow::Result<alan_llm::GenerationResponse> {
            let mut inner = self.0.lock().unwrap().clone();
            inner.generate(request).await
        }
        async fn chat(&mut self, system: Option<&str>, user: &str) -> anyhow::Result<String> {
            let mut inner = self.0.lock().unwrap().clone();
            inner.chat(system, user).await
        }
        async fn generate_stream(
            &mut self,
            request: alan_llm::GenerationRequest,
        ) -> anyhow::Result<tokio::sync::mpsc::Receiver<alan_llm::StreamChunk>> {
            let mut inner = self.0.lock().unwrap().clone();
            inner.generate_stream(request).await
        }
        fn provider_name(&self) -> &'static str {
            "delegated-multi-mount-proxy"
        }
    }

    let mut process = alan_agent_engine::AgentProcessConfig::default();
    process.agent_config.runtime_config.trust_posture =
        alan_agent_engine::TrustPosture::ConfinedSmart;
    process.agent_config.core_config.memory.enabled = false;

    let mut tools = alan_agent_engine::ToolRegistry::new();
    alan_tools::register_builtin_tool_catalog(&mut tools);
    for tool in alan_tools::create_core_tools() {
        tools.register_boxed(tool);
    }

    let app = EmbeddedAlan::boot(
        EmbeddedConfig::isolated(
            &system_root,
            LlmSource::Client(LlmClient::new(SharedProxy(shared_provider.clone()))),
        )
        .with_process_config(process)
        .with_tools(tools),
    )
    .await
    .unwrap();

    let rw_grant = app.host_mount(&rw_dir, HostMountAccess::ReadWrite).unwrap();
    let ro_m3 = app
        .host_mount(&ro_m3_dir, HostMountAccess::ReadOnly)
        .unwrap();
    let ro_slowpage = app
        .host_mount(&ro_slowpage_dir, HostMountAccess::ReadOnly)
        .unwrap();

    {
        let mut guard = shared_provider.lock().unwrap();
        guard.rw_mount_path = rw_grant.namespace_path.clone();
        guard.rw_grant_id = rw_grant.id.clone();
        guard.ro_m3_path = ro_m3.namespace_path.clone();
        guard.ro_m3_grant_id = ro_m3.id.clone();
        guard.ro_slowpage_path = ro_slowpage.namespace_path.clone();
        guard.ro_slowpage_grant_id = ro_slowpage.id.clone();
    }

    let mut out = app.root_agent().tail_output().await.unwrap();
    app.root_agent()
        .submit_text("DOGFOOD_F7_PARENT")
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        let mut collected = String::new();
        while !collected.contains("ROOT_DELEGATED_OK") {
            let chunk = out.read(4096).await.unwrap();
            collected.push_str(&String::from_utf8_lossy(&chunk));
        }
    })
    .await
    .expect("root turn must complete after delegated repo-coding child launch");

    let root_outputs = root_tool_outputs.lock().unwrap().clone();
    assert_eq!(root_outputs.len(), 1);
    assert!(
        root_outputs[0].contains("\"status\":\"completed\""),
        "delegated repo-coding child must succeed through /proc/clone: {}",
        root_outputs[0]
    );
    assert!(
        root_outputs[0].contains("CHILD_REPO_WORKER_OK"),
        "expected child summary in tool output: {}",
        root_outputs[0]
    );

    let child_outputs = child_tool_outputs.lock().unwrap().clone();
    let joined = child_outputs.join("\n");
    assert!(
        joined.contains("rw-marker"),
        "child failed to read rw cwd: {joined}"
    );
    assert!(
        joined.contains("m3-marker"),
        "child failed to read m3-ref ro grant: {joined}"
    );
    assert!(
        joined.contains("slowpage-marker"),
        "child failed to read slowpage-ref ro grant: {joined}"
    );

    app.shutdown().await.unwrap();
}
