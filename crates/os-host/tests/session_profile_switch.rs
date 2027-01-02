//! End-to-end verification of per-session profile/model switching authority boundaries.

#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        reason = "test fixtures fail fast"
    )
)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use alan_agent_engine::{
    InputIntent, InputMode, LlmClient, LlmProvider as ProviderId, UserInputRecord,
};
use alan_agent_protocol::{UiEvent, UiInputStatus};
use alan_os_host::embed::{
    EmbeddedAlan, EmbeddedConfig, LlmClientFactory, LlmSource, RootAgentClient, SessionOptions,
};
use alan_service_manager::{
    ConnectionCredential, ConnectionProfile, ConnectionStoreBindings, ConnectionsFile,
    CredentialKind,
};

#[derive(Debug, Clone)]
struct RecordingProvider {
    profile: String,
    model: String,
    calls: Arc<Mutex<Vec<(String, String)>>>,
}

#[async_trait::async_trait]
impl alan_llm::LlmProvider for RecordingProvider {
    async fn generate(
        &mut self,
        _request: alan_llm::GenerationRequest,
    ) -> anyhow::Result<alan_llm::GenerationResponse> {
        self.calls
            .lock()
            .unwrap()
            .push((self.profile.clone(), self.model.clone()));
        Ok(alan_llm::GenerationResponse {
            content: format!("REPLY:{}:{}", self.profile, self.model),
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
        _request: alan_llm::GenerationRequest,
    ) -> anyhow::Result<tokio::sync::mpsc::Receiver<alan_llm::StreamChunk>> {
        self.calls
            .lock()
            .unwrap()
            .push((self.profile.clone(), self.model.clone()));
        let text = format!("REPLY:{}:{}", self.profile, self.model);
        let (tx, rx) = tokio::sync::mpsc::channel(4);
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
        Ok(rx)
    }

    fn provider_name(&self) -> &'static str {
        "recording-mock"
    }
}

#[derive(Debug, Default)]
struct RecordingFactory {
    calls: Arc<Mutex<Vec<(String, String)>>>,
}

impl LlmClientFactory for RecordingFactory {
    fn create(
        &self,
        base: &alan_agent_engine::Config,
        selected_profile: Option<&str>,
        connections: &ConnectionsFile,
    ) -> anyhow::Result<LlmClient> {
        let profile = selected_profile.unwrap_or("default").to_string();
        let model = selected_profile
            .and_then(|id| connections.profiles.get(id))
            .and_then(|prof| prof.settings.get("model"))
            .cloned()
            .unwrap_or_else(|| base.effective_model().to_string());
        Ok(LlmClient::new(RecordingProvider {
            profile,
            model,
            calls: self.calls.clone(),
        }))
    }
}

fn setup_two_profile_store(system_root: &Path) -> std::path::PathBuf {
    let dir = system_root.join("services").join("connections");
    std::fs::create_dir_all(&dir).unwrap();
    let at = "2026-01-01T00:00:00Z".parse().unwrap();
    let mut file = ConnectionsFile::default();
    for (id, cred, model) in [
        ("profile-a", "cred-a", "gpt-5.3-codex"),
        ("profile-b", "cred-b", "gpt-5.4"),
    ] {
        file.credentials.insert(
            cred.into(),
            ConnectionCredential {
                kind: CredentialKind::SecretString,
                provider_family: ProviderId::OpenAiResponses,
                label: id.into(),
                backend: "host_credential_store".into(),
            },
        );
        file.profiles.insert(
            id.into(),
            ConnectionProfile {
                provider: ProviderId::OpenAiResponses,
                label: Some(id.into()),
                credential_id: Some(cred.into()),
                created_at: at,
                updated_at: at,
                source: "managed".into(),
                settings: BTreeMap::from([
                    ("base_url".into(), "https://api.openai.com/v1".into()),
                    ("model".into(), model.into()),
                ]),
            },
        );
    }
    file.default_profile = Some("profile-a".into());
    let conn_path = dir.join("connections.toml");
    file.save_to_path(&conn_path).unwrap();
    std::fs::write(
        dir.join("roles.toml"),
        "version = 1\n\n[default]\ntarget = \"accounts/profile-a/call/gpt-5.3-codex\"\n",
    )
    .unwrap();
    conn_path
}

async fn wait_for_input_completed(
    tail: &mut alan_shell::Tail,
    submission_id: &str,
) -> (UiInputStatus, Option<String>) {
    tokio::time::timeout(Duration::from_secs(15), async {
        let mut buf = String::new();
        loop {
            let chunk = tail.read(8192).await.unwrap();
            buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(pos) = buf.find('\n') {
                let line = buf[..pos].trim().to_string();
                buf.drain(..=pos);
                if line.is_empty() {
                    continue;
                }
                if let Ok(UiEvent::InputCompleted {
                    submission_ids,
                    status,
                    error,
                }) = serde_json::from_str::<UiEvent>(&line)
                    && submission_ids.iter().any(|id| id == submission_id)
                {
                    return (status, error);
                }
            }
        }
    })
    .await
    .expect("timed out waiting for InputCompleted event")
}

async fn submit_with_model_selection(
    client: &RootAgentClient,
    text: &str,
    model_selection: Option<&str>,
) -> String {
    let mut record = UserInputRecord::new(InputIntent::Agent, InputMode::FollowUp, text);
    record.model_selection = model_selection.map(str::to_owned);
    let id = record.submission_id.clone();
    client.submit_record(&record).await.unwrap();
    id
}

#[tokio::test]
async fn interactive_session_switches_profile_and_model_without_clobbering_root_default() {
    let temp = tempfile::tempdir().unwrap();
    let system_root = temp.path().join("system-store");
    let conn_path = setup_two_profile_store(&system_root);
    let factory = Arc::new(RecordingFactory::default());

    let app = EmbeddedAlan::boot(EmbeddedConfig::isolated(
        &system_root,
        LlmSource::Factory(factory.clone()),
    ))
    .await
    .unwrap();

    // Open a non-primary interactive desktop/project session (is_primary_root: false).
    let session = app.open_session(SessionOptions::default()).await.unwrap();

    // Wait briefly for model snapshot publication and verify both profiles are visible.
    let mut last_models = String::new();
    let models_json: serde_json::Value = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match session.read_file("machine/ui/models").await {
                Ok(bytes) => {
                    last_models = String::from_utf8_lossy(&bytes).into_owned();
                    if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes)
                        && val["catalog"]["profiles"]
                            .as_array()
                            .is_some_and(|p| p.len() >= 2)
                    {
                        return val;
                    }
                }
                Err(err) => last_models = format!("read error: {err:#}"),
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "secondary interactive session should publish multi-profile catalog; last={last_models}"
        )
    });
    let profile_names: Vec<&str> = models_json["catalog"]["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| entry["profile"].as_str())
        .collect();
    assert!(profile_names.contains(&"profile-a"));
    assert!(profile_names.contains(&"profile-b"));

    // 1. Per-message model_selection to profile-b::gpt-5.4 succeeds and executes on profile-b.
    let mut ui_tail = session.tail_ui_events().await.unwrap();
    let mut out_tail = session.tail_output().await.unwrap();
    let sub_per_msg =
        submit_with_model_selection(&session, "hello per-message", Some("profile-b::gpt-5.4"))
            .await;
    let (status, error) = wait_for_input_completed(&mut ui_tail, &sub_per_msg).await;
    assert_eq!(
        status,
        UiInputStatus::Completed,
        "per-message cross-profile selection should succeed: {error:?}"
    );
    let output_chunk = tokio::time::timeout(Duration::from_secs(5), out_tail.read(4096))
        .await
        .unwrap()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&output_chunk).contains("REPLY:profile-b:gpt-5.4"),
        "expected profile-b output, got: {}",
        String::from_utf8_lossy(&output_chunk)
    );
    assert_eq!(
        factory.calls.lock().unwrap().last().cloned(),
        Some(("profile-b".into(), "gpt-5.4".into()))
    );

    // 2. Session-scoped /model switches this session to profile-b::gpt-5.4 without mutating roles.toml.
    session
        .write_ctl("select-model sel-session-1 profile-b::gpt-5.4")
        .await
        .unwrap();
    let (sel_status, sel_err) = wait_for_input_completed(&mut ui_tail, "sel-session-1").await;
    assert_eq!(
        sel_status,
        UiInputStatus::Completed,
        "session-scoped /model switch should succeed: {sel_err:?}"
    );

    // Subsequent default turn in the secondary session uses profile-b::gpt-5.4.
    let sub_followup = submit_with_model_selection(&session, "hello followup", None).await;
    let (followup_status, followup_err) =
        wait_for_input_completed(&mut ui_tail, &sub_followup).await;
    assert_eq!(
        followup_status,
        UiInputStatus::Completed,
        "followup turn after session /model should succeed: {followup_err:?}"
    );
    assert_eq!(
        factory.calls.lock().unwrap().last().cloned(),
        Some(("profile-b".into(), "gpt-5.4".into()))
    );

    // Global roles.toml and connections.toml MUST remain on profile-a!
    let bindings = ConnectionStoreBindings::new(conn_path.clone()).unwrap();
    assert_eq!(
        bindings.read_roles().unwrap().default.unwrap().target,
        "accounts/profile-a/call/gpt-5.3-codex"
    );
    assert_eq!(
        ConnectionsFile::load_from_path(&conn_path)
            .unwrap()
            .0
            .default_profile
            .as_deref(),
        Some("profile-a")
    );

    // Primary Root STILL executes on profile-a::gpt-5.3-codex!
    let root = app.root_agent();
    let mut root_ui = root.tail_ui_events().await.unwrap();
    let root_sub = submit_with_model_selection(&root, "hello root", None).await;
    let (root_status, root_err) = wait_for_input_completed(&mut root_ui, &root_sub).await;
    assert_eq!(root_status, UiInputStatus::Completed, "{root_err:?}");
    assert_eq!(
        factory.calls.lock().unwrap().last().cloned(),
        Some(("profile-a".into(), "gpt-5.3-codex".into()))
    );

    session.close().await.unwrap();
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn external_trigger_connection_locked_and_child_sessions_reject_profile_switch() {
    let temp = tempfile::tempdir().unwrap();
    let system_root = temp.path().join("system-store");
    let _conn_path = setup_two_profile_store(&system_root);
    let factory = Arc::new(RecordingFactory::default());

    let app = EmbeddedAlan::boot(EmbeddedConfig::isolated(
        &system_root,
        LlmSource::Factory(factory.clone()),
    ))
    .await
    .unwrap();

    // 1. external_trigger session must fail closed on cross-profile selection.
    let ext_session = app
        .open_session(SessionOptions::default().with_external_trigger(true))
        .await
        .unwrap();
    let mut ext_ui = ext_session.tail_ui_events().await.unwrap();
    let ext_sub =
        submit_with_model_selection(&ext_session, "external attempt", Some("profile-b::gpt-5.4"))
            .await;
    let (ext_status, ext_err) = wait_for_input_completed(&mut ext_ui, &ext_sub).await;
    assert_eq!(ext_status, UiInputStatus::Failed);
    assert!(
        ext_err
            .as_deref()
            .unwrap_or("")
            .contains("No confirmed callable binding"),
        "expected admission failure on external_trigger session, got: {ext_err:?}"
    );
    ext_session
        .write_ctl("select-model ext-sel-1 profile-b::gpt-5.4")
        .await
        .unwrap();
    let (ext_sel_status, _) = wait_for_input_completed(&mut ext_ui, "ext-sel-1").await;
    assert_eq!(ext_sel_status, UiInputStatus::Failed);
    ext_session.close().await.unwrap();

    // 2. llm_connection-locked session must fail closed on cross-profile selection.
    let locked_session = app
        .open_session(SessionOptions::default().with_llm_connection("profile-a"))
        .await
        .unwrap();
    let mut locked_ui = locked_session.tail_ui_events().await.unwrap();
    let locked_sub = submit_with_model_selection(
        &locked_session,
        "locked attempt",
        Some("profile-b::gpt-5.4"),
    )
    .await;
    let (locked_status, locked_err) = wait_for_input_completed(&mut locked_ui, &locked_sub).await;
    assert_eq!(locked_status, UiInputStatus::Failed);
    assert!(
        locked_err
            .as_deref()
            .unwrap_or("")
            .contains("No confirmed callable binding"),
        "expected admission failure on connection-locked session, got: {locked_err:?}"
    );
    locked_session.close().await.unwrap();

    // 3. Child session spawned from an interactive parent must fail closed on cross-profile switch.
    let parent = app.open_session(SessionOptions::default()).await.unwrap();
    let child = app
        .spawn_child_session(parent.pid(), SessionOptions::default())
        .await
        .unwrap();
    let mut child_ui = child.tail_ui_events().await.unwrap();
    let child_sub =
        submit_with_model_selection(&child, "child attempt", Some("profile-b::gpt-5.4")).await;
    let (child_status, child_err) = wait_for_input_completed(&mut child_ui, &child_sub).await;
    assert_eq!(child_status, UiInputStatus::Failed);
    assert!(
        child_err
            .as_deref()
            .unwrap_or("")
            .contains("No confirmed callable binding"),
        "expected admission failure on child session, got: {child_err:?}"
    );
    child.close().await.unwrap();
    parent.close().await.unwrap();

    // Zero calls ever reached profile-b across all three restricted sessions!
    assert!(
        factory
            .calls
            .lock()
            .unwrap()
            .iter()
            .all(|(profile, _)| profile != "profile-b"),
        "restricted sessions must never invoke profile-b: {:?}",
        factory.calls.lock().unwrap()
    );

    app.shutdown().await.unwrap();
}
