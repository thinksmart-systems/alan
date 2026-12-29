use super::*;
use std::sync::{Arc, Mutex};

use alan_agent_protocol::Event;
use alan_ap::InProcessTransport;
use alan_kernel::{Access, MountFs, Namespace};
use alan_llm::{GenerationRequest, GenerationResponse, LlmProvider, StreamChunk};
use alan_llmfs::LlmFs;
use tokio::sync::mpsc;

use crate::{
    agent_machine::AgentMachine,
    config::Config,
    runtime::{
        NamespaceRuntimeEnvironment, RuntimeConfig, prompt_cache::PromptAssemblyCache,
        transition::RuntimeLoopState,
    },
};

struct RecordingProvider {
    requests: Arc<Mutex<Vec<GenerationRequest>>>,
    response: String,
}

#[async_trait::async_trait]
impl LlmProvider for RecordingProvider {
    async fn generate(&mut self, _: GenerationRequest) -> anyhow::Result<GenerationResponse> {
        unreachable!("streaming test provider")
    }

    async fn chat(&mut self, _: Option<&str>, _: &str) -> anyhow::Result<String> {
        unreachable!("streaming test provider")
    }

    async fn generate_stream(
        &mut self,
        request: GenerationRequest,
    ) -> anyhow::Result<mpsc::Receiver<StreamChunk>> {
        self.requests.lock().unwrap().push(request);
        let (tx, rx) = mpsc::channel(4);
        let response = self.response.clone();
        tokio::spawn(async move {
            let _ = tx
                .send(StreamChunk {
                    text: Some(response),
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
        "recording"
    }
}

fn namespace_state_with_provider(provider: impl LlmProvider + 'static) -> RuntimeLoopState {
    let llmfs = Arc::new(LlmFs::new());
    llmfs.register_connection("default", Box::new(provider));

    let mut namespace = Namespace::new();
    namespace.mount(
        "/agent/1",
        InProcessTransport::new(Arc::new(alan_agentfs::AgentFs::new())),
        Access::ReadWrite,
    );
    namespace.mount(
        "/mnt/llm",
        InProcessTransport::new(llmfs),
        Access::ReadWrite,
    );
    let root = InProcessTransport::new(Arc::new(MountFs::new(namespace)));

    RuntimeLoopState {
        machine: AgentMachine::new(),
        environment: NamespaceRuntimeEnvironment::new(root, "/agent/1", "default"),
        core_config: Config::default(),
        runtime_config: RuntimeConfig {
            compaction_trigger_messages: 1,
            compaction_keep_last: 1,
            ..RuntimeConfig::default()
        },
        prompt_cache: PromptAssemblyCache::new(Vec::new()),
    }
}

#[tokio::test]
async fn compaction_generation_uses_namespace_llmfs() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let mut state = namespace_state_with_provider(RecordingProvider {
        requests: Arc::clone(&requests),
        response: "namespace compaction summary".to_string(),
    });
    state.core_config.memory.enabled = false;
    state.machine.add_user_message("first detail to compact");
    state.machine.add_assistant_message("first answer", None);
    state.machine.add_user_message("second detail to compact");
    state.machine.add_assistant_message("second answer", None);

    let mut events = Vec::new();
    let mut emit = |event: Event| {
        events.push(event);
        async {}
    };

    let runtime = crate::runtime::transition::compaction_runtime(&mut state);
    let outcome =
        maybe_compact_context_for_request(runtime, &mut emit, CompactionRequest::manual(None))
            .await
            .unwrap();

    assert!(matches!(outcome, CompactionOutcome::Applied { .. }));
    assert_eq!(
        state.machine.tape_summary(),
        Some("namespace compaction summary")
    );
    let recorded = requests.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].max_tokens, Some(COMPACTION_MAX_TOKENS));
    assert_eq!(
        recorded[0].system_prompt.as_deref(),
        Some(prompts::COMPACT_PROMPT)
    );
    assert!(
        recorded[0]
            .messages
            .iter()
            .any(|message| message.content.contains("first detail to compact"))
    );
    let last = recorded[0].messages.last().unwrap();
    assert_eq!(last.role, crate::llm::MessageRole::User);
    assert!(last.content.contains("within 1024 tokens"));
}

struct SequencedRecordingProvider {
    requests: Arc<Mutex<Vec<GenerationRequest>>>,
    finishes: std::collections::VecDeque<&'static str>,
    responses: Arc<Mutex<std::collections::VecDeque<String>>>,
}

#[async_trait::async_trait]
impl LlmProvider for SequencedRecordingProvider {
    async fn generate(&mut self, _: GenerationRequest) -> anyhow::Result<GenerationResponse> {
        unreachable!("streaming test provider")
    }

    async fn chat(&mut self, _: Option<&str>, _: &str) -> anyhow::Result<String> {
        unreachable!("streaming test provider")
    }

    async fn generate_stream(
        &mut self,
        request: GenerationRequest,
    ) -> anyhow::Result<mpsc::Receiver<StreamChunk>> {
        self.requests.lock().unwrap().push(request);
        let response = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_default();
        let finish = self.finishes.pop_front().unwrap_or("stop");
        let (tx, rx) = mpsc::channel(4);
        tokio::spawn(async move {
            let _ = tx
                .send(StreamChunk {
                    text: Some(response),
                    thinking: None,
                    thinking_signature: None,
                    redacted_thinking: None,
                    usage: None,
                    provider_response_id: None,
                    provider_response_status: None,
                    sequence_number: None,
                    tool_call_delta: None,
                    is_finished: true,
                    finish_reason: Some(finish.to_string()),
                })
                .await;
        });
        Ok(rx)
    }

    fn provider_name(&self) -> &'static str {
        "sequenced_recording"
    }
}

#[tokio::test]
async fn empty_summary_retries_preserving_all_messages_and_directive() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let responses = Arc::new(Mutex::new(std::collections::VecDeque::from(vec![
        String::new(),
        "   \n  ".to_string(),
        "recovered summary after empty responses".to_string(),
    ])));
    let mut state = namespace_state_with_provider(SequencedRecordingProvider {
        finishes: Default::default(),
        requests: Arc::clone(&requests),
        responses,
    });
    state.core_config.memory.enabled = false;
    state
        .machine
        .push_tape_message(crate::tape::Message::user("msg-1"));
    state
        .machine
        .push_tape_message(crate::tape::Message::assistant_with_tools(
            "",
            vec![crate::tape::ToolRequest {
                id: "call_1".to_string(),
                name: "read_file".to_string(),
                arguments: serde_json::json!({"path": "a.rs"}),
            }],
        ));
    state
        .machine
        .push_tape_message(crate::tape::Message::tool_text("call_1", "file contents"));
    state
        .machine
        .push_tape_message(crate::tape::Message::user("msg-2"));
    state
        .machine
        .push_tape_message(crate::tape::Message::assistant("keep-last-msg"));

    let mut emit = |_event: Event| async {};
    let runtime = crate::runtime::transition::compaction_runtime(&mut state);
    let outcome = maybe_compact_context_for_request(
        runtime,
        &mut emit,
        CompactionRequest::manual(Some("preserve call_1".to_string())),
    )
    .await
    .unwrap();

    match outcome {
        CompactionOutcome::Applied(applied) => {
            assert_eq!(applied.result, CompactionResult::Retry);
            assert_eq!(applied.retry_count, 2);
        }
        other => panic!("expected Applied after empty-summary retries, got {other:?}"),
    }

    let recorded = requests.lock().unwrap();
    assert_eq!(recorded.len(), 3);
    for req in recorded.iter() {
        assert_eq!(req.max_tokens, Some(COMPACTION_MAX_TOKENS));
        assert!(req.messages.iter().all(|m| {
            m.tool_calls.is_none()
                && m.tool_call_id.is_none()
                && m.thinking.is_none()
                && !matches!(m.role, crate::llm::MessageRole::Tool)
        }));
        // Focus Context message and trailing User directive are always preserved
        assert_eq!(req.messages[0].role, crate::llm::MessageRole::Context);
        let last = req.messages.last().unwrap();
        assert_eq!(last.role, crate::llm::MessageRole::User);
        assert!(last.content.contains("within 1024 tokens"));
    }
    assert_eq!(recorded[0].messages.len(), 6);
    assert_eq!(recorded[1].messages.len(), 6);
    assert_eq!(recorded[2].messages.len(), 6);
    assert!(
        recorded[2]
            .messages
            .iter()
            .any(|m| m.role == crate::llm::MessageRole::User && m.content == "msg-1"),
        "earliest user constraint must never be trimmed on empty-summary retry"
    );
}

#[tokio::test]
async fn persistent_empty_summary_exhausts_retries_without_mutating_tape_below_hard_limit() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let responses = Arc::new(Mutex::new(std::collections::VecDeque::from(vec![
        String::new(),
        String::new(),
        String::new(),
        String::new(),
    ])));
    let mut state = namespace_state_with_provider(SequencedRecordingProvider {
        finishes: Default::default(),
        requests: Arc::clone(&requests),
        responses,
    });
    state.core_config.memory.enabled = false;
    state.machine.add_user_message("u1");
    state.machine.add_assistant_message("a1", None);
    state.machine.add_user_message("u2");
    state.machine.add_assistant_message("a2", None);

    let mut events = Vec::new();
    let mut emit = |event: Event| {
        events.push(event);
        async {}
    };
    let runtime = crate::runtime::transition::compaction_runtime(&mut state);
    let outcome =
        maybe_compact_context_for_request(runtime, &mut emit, CompactionRequest::manual(None))
            .await
            .unwrap();

    match outcome {
        CompactionOutcome::Failed(failed) => {
            // Retries up to MAX_INVALID_SUMMARY_RETRIES (2) without dropping messages.
            assert_eq!(failed.retry_count, 2);
            assert_eq!(failed.result, CompactionResult::Failure);
        }
        other => panic!("expected Failed after exhausting retries, got {other:?}"),
    }
    assert!(state.machine.tape_summary().is_none());
    assert_eq!(state.machine.tape_len(), 4);
    assert!(events.iter().any(|event| matches!(
        event,
        Event::Warning { message }
            if message.contains("after 2 retry attempt(s): compaction summary was empty")
                && message.contains("Preserving existing context.")
    )));
}

struct SequencedOutcomeProvider {
    requests: Arc<Mutex<Vec<GenerationRequest>>>,
    outcomes: Arc<Mutex<std::collections::VecDeque<Result<String, alan_llm::ProviderFailure>>>>,
}

#[async_trait::async_trait]
impl LlmProvider for SequencedOutcomeProvider {
    async fn generate(
        &mut self,
        _request: GenerationRequest,
    ) -> anyhow::Result<GenerationResponse> {
        unreachable!("streaming test provider")
    }

    async fn chat(&mut self, _: Option<&str>, _: &str) -> anyhow::Result<String> {
        unreachable!("streaming test provider")
    }

    async fn generate_stream(
        &mut self,
        request: GenerationRequest,
    ) -> anyhow::Result<mpsc::Receiver<StreamChunk>> {
        self.requests.lock().unwrap().push(request);
        let outcome = self
            .outcomes
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Err(alan_llm::ProviderFailure::from_http(500, None, "exhausted")));
        let response = match outcome {
            Ok(response) => response,
            Err(failure) => return Err(anyhow::Error::new(failure)),
        };
        let (tx, rx) = mpsc::channel(4);
        tokio::spawn(async move {
            let _ = tx
                .send(StreamChunk {
                    text: Some(response),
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
        "sequenced_outcome"
    }
}

#[tokio::test]
async fn transient_error_retries_without_dropping_earliest_user_constraint() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let outcomes = Arc::new(Mutex::new(std::collections::VecDeque::from(vec![
        Err(alan_llm::ProviderFailure::from_http(
            429,
            None,
            "rate limit exceeded",
        )),
        Ok("Summary preserving read-only investigation constraint".to_string()),
    ])));
    let mut state = namespace_state_with_provider(SequencedOutcomeProvider {
        requests: Arc::clone(&requests),
        outcomes,
    });
    state.core_config.memory.enabled = false;
    state
        .machine
        .add_user_message("Do not modify any files; investigate only.");
    state
        .machine
        .add_assistant_message("Investigating...", None);
    state
        .machine
        .add_user_message("Check compaction retry path");
    state.machine.add_assistant_message("keep-last", None);

    let mut emit = |_event: Event| async {};
    let runtime = crate::runtime::transition::compaction_runtime(&mut state);
    let outcome =
        maybe_compact_context_for_request(runtime, &mut emit, CompactionRequest::manual(None))
            .await
            .unwrap();

    match outcome {
        CompactionOutcome::Applied(applied) => {
            assert_eq!(applied.result, CompactionResult::Retry);
            assert_eq!(applied.retry_count, 1);
        }
        other => panic!("expected Applied after transient retry, got {other:?}"),
    }
    let recorded = requests.lock().unwrap();
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded[0].messages.len(), recorded[1].messages.len());
    assert!(recorded[1].messages.iter().any(|m| {
        m.content
            .contains("Do not modify any files; investigate only.")
    }));
}

#[tokio::test]
async fn fatal_auth_error_stops_immediately_without_wasted_retries_or_tape_mutation() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let outcomes = Arc::new(Mutex::new(std::collections::VecDeque::from(vec![Err(
        alan_llm::ProviderFailure::from_http(401, None, "invalid api key"),
    )])));
    let mut state = namespace_state_with_provider(SequencedOutcomeProvider {
        requests: Arc::clone(&requests),
        outcomes,
    });
    state.core_config.memory.enabled = false;
    state
        .machine
        .add_user_message("Do not modify any files; investigate only.");
    state.machine.add_assistant_message("a1", None);
    state.machine.add_user_message("u2");
    state.machine.add_assistant_message("a2", None);

    let mut emit = |_event: Event| async {};
    let runtime = crate::runtime::transition::compaction_runtime(&mut state);
    let outcome =
        maybe_compact_context_for_request(runtime, &mut emit, CompactionRequest::manual(None))
            .await
            .unwrap();

    match outcome {
        CompactionOutcome::Failed(failed) => {
            assert_eq!(failed.retry_count, 0);
            assert_eq!(failed.result, CompactionResult::Failure);
        }
        other => panic!("expected immediate Failed on 401, got {other:?}"),
    }
    assert_eq!(requests.lock().unwrap().len(), 1);
    assert!(state.machine.tape_summary().is_none());
    assert_eq!(state.machine.tape_len(), 4);
}

#[tokio::test]
async fn context_window_exceeded_rolls_summary_across_interaction_chunks_preserving_first_constraint()
 {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let outcomes = Arc::new(Mutex::new(std::collections::VecDeque::from(vec![
        Err(alan_llm::ProviderFailure::from_http(
            400,
            None,
            r#"{"error":{"code":"context_length_exceeded","message":"maximum context length"}}"#,
        )),
        Ok("Chunk 1 summary: user constraint is investigate-only, no edits.".to_string()),
        Ok(
            "Final rolling summary: investigate-only constraint + check compaction path."
                .to_string(),
        ),
    ])));
    let mut state = namespace_state_with_provider(SequencedOutcomeProvider {
        requests: Arc::clone(&requests),
        outcomes,
    });
    state.core_config.memory.enabled = false;
    state
        .machine
        .add_user_message("Do not modify any files; investigate only.");
    state.machine.add_assistant_message("a1", None);
    state.machine.add_user_message("Now inspect compaction.rs");
    state.machine.add_assistant_message("a2", None);
    state.machine.add_assistant_message("keep-last", None);

    let mut emit = |_event: Event| async {};
    let runtime = crate::runtime::transition::compaction_runtime(&mut state);
    let outcome =
        maybe_compact_context_for_request(runtime, &mut emit, CompactionRequest::manual(None))
            .await
            .unwrap();

    match outcome {
        CompactionOutcome::Applied(applied) => {
            assert_eq!(applied.result, CompactionResult::Retry);
            assert_eq!(applied.retry_count, 1);
        }
        other => panic!("expected Applied via rolling chunked compaction, got {other:?}"),
    }
    let recorded = requests.lock().unwrap();
    assert_eq!(recorded.len(), 3);
    // Chunk 1 carries the earliest user constraint intact.
    assert!(recorded[1].messages.iter().any(|m| {
        m.content
            .contains("Do not modify any files; investigate only.")
    }));
    // Chunk 2 receives the intermediate summary from Chunk 1 plus the second interaction group.
    assert!(recorded[2].messages.iter().any(|m| {
        m.role == crate::llm::MessageRole::Context
            && m.content
                .contains("[Rolling compaction intermediate summary]")
            && m.content.contains("investigate-only")
    }));
    assert!(
        recorded[2]
            .messages
            .iter()
            .any(|m| m.content.contains("Now inspect compaction.rs"))
    );
    assert_eq!(
        state.machine.tape_summary(),
        Some("Final rolling summary: investigate-only constraint + check compaction path.")
    );
}

#[tokio::test]
async fn compaction_appends_missing_namespace_evidence_index_deterministically() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let outcomes = Arc::new(Mutex::new(std::collections::VecDeque::from(vec![Ok(
        "## Current Goal\nInvestigate compile failure.\n## User Constraints & Corrections\n- Do not modify production code."
            .to_string(),
    )])));
    let mut state = namespace_state_with_provider(SequencedOutcomeProvider {
        requests: Arc::clone(&requests),
        outcomes,
    });
    state.core_config.memory.enabled = false;
    state.runtime_config.compaction_keep_last = 2;

    let evidence_payload = crate::evidence::project_evidence_payload(
        &serde_json::json!({
            "success": false,
            "exit_code": 1,
            "stderr": "error[E0308]: mismatched types"
        }),
        Some(crate::evidence::NamespaceEvidenceReference {
            path: "/agent/1/actions/act-99/output".to_string(),
            offset: Some(0),
            length: Some(4096),
        }),
        Vec::new(),
        None,
    );

    state
        .machine
        .add_user_message("Investigate compile failure. Do not modify production code.");
    state
        .machine
        .push_tape_message(Message::assistant_with_tools(
            "Running cargo check.",
            vec![crate::tape::ToolRequest {
                id: "call_check".to_string(),
                name: "bash".to_string(),
                arguments: serde_json::json!({"command": "cargo check"}),
            }],
        ));
    state.machine.push_tape_message(Message::Tool {
        responses: vec![crate::tape::ToolResponse {
            id: "call_check".to_string(),
            content: vec![crate::tape::ContentPart::Structured {
                data: evidence_payload,
            }],
        }],
    });
    state.machine.add_user_message("Latest follow-up.");
    state
        .machine
        .add_assistant_message("Checking latest follow-up.", None);

    let mut emit = |_event: Event| async {};
    let runtime = crate::runtime::transition::compaction_runtime(&mut state);
    let outcome =
        maybe_compact_context_for_request(runtime, &mut emit, CompactionRequest::manual(None))
            .await
            .unwrap();

    assert!(matches!(outcome, CompactionOutcome::Applied(_)));
    let summary = state.machine.tape_summary().expect("compacted summary");
    assert!(summary.contains("Do not modify production code."));
    assert!(summary.contains(super::evidence_index::COMPACTION_EVIDENCE_INDEX_HEADER));
    assert!(summary.contains("/agent/1/actions/act-99/output"));
    assert!(summary.contains("exit_code=1"));
}

#[tokio::test]
async fn proactive_rolling_compaction_splits_before_sending_when_downgraded_to_smaller_window() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let outcomes = Arc::new(Mutex::new(std::collections::VecDeque::from(vec![
        Ok("Chunk 1 summary: keep investigate-only constraint.".to_string()),
        Ok("Final downgraded-window summary: investigate-only + inspect compaction.".to_string()),
    ])));
    let mut state = namespace_state_with_provider(SequencedOutcomeProvider {
        requests: Arc::clone(&requests),
        outcomes,
    });
    state.core_config.memory.enabled = false;
    state.runtime_config.compaction_keep_last = 2;
    // The callable changes while the launch window stays large.
    use crate::runtime::model_binding::{CallableIdentity, CapturedCallable, InputBinding};
    let identity = CallableIdentity {
        profile: "small".into(),
        provider: "mock".into(),
        model: "small".into(),
        revision: "2".into(),
        credential_ref: None,
    };
    let callable = CapturedCallable {
        root: state.environment.root_transport(),
        connection: "default".into(),
        config: Config {
            context_window_tokens: Some(4096),
            ..Config::default()
        },
        identity: identity.clone(),
    };
    *state.environment.active_binding.write().unwrap() = Some((
        InputBinding {
            callable_binding: identity,
            request_controls: Default::default(),
        },
        callable,
    ));
    assert!(state.runtime_config.context_window_tokens > 4096);
    state.machine.add_user_message(&format!(
        "Do not edit files; investigate only. {}",
        "a".repeat(3500)
    ));
    state
        .machine
        .add_assistant_message(&format!("Checked logs. {}", "b".repeat(3500)), None);
    state
        .machine
        .add_user_message(&format!("Now inspect compaction.rs {}", "c".repeat(3500)));
    state
        .machine
        .add_assistant_message(&format!("Reading compaction.rs {}", "d".repeat(3500)), None);
    state.machine.add_user_message("keep-user");
    state.machine.add_assistant_message("keep-assistant", None);

    let mut emit = |_event: Event| async {};
    let runtime = crate::runtime::transition::compaction_runtime(&mut state);
    let outcome = maybe_compact_context_for_request(
        runtime,
        &mut emit,
        CompactionRequest::automatic_pre_turn(),
    )
    .await
    .unwrap();

    assert!(matches!(outcome, CompactionOutcome::Applied(_)));
    let recorded = requests.lock().unwrap();
    // Proactively split into 2 chunks without ever sending an oversized combined request.
    assert_eq!(recorded.len(), 2);
    for request in recorded.iter() {
        let input = estimate_llm_messages_tokens(&request.messages)
            + prompt_definition_tokens(
                request.system_prompt.as_deref().unwrap(),
                &request.tools,
                None,
            );
        assert!(input + request.max_tokens.unwrap() as usize <= 4096);
    }
    assert!(
        recorded[0]
            .messages
            .iter()
            .any(|m| m.content.contains("Do not edit files; investigate only."))
    );
    assert!(recorded[1].messages.iter().any(|m| {
        m.content
            .contains("[Rolling compaction intermediate summary]")
            && m.content.contains("investigate-only")
    }));
}

#[tokio::test]
async fn prefix_preserving_compaction_reuses_system_prompt_and_tools_and_falls_back_on_empty() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let outcomes = Arc::new(Mutex::new(std::collections::VecDeque::from(vec![
        // First call returns empty text (e.g. model tried calling a tool instead of summarizing).
        Ok("   ".to_string()),
        // Retry falls back to tool-free COMPACT_PROMPT and succeeds.
        Ok("Fallback tool-free compaction summary.".to_string()),
    ])));
    let mut state = namespace_state_with_provider(SequencedOutcomeProvider {
        requests: Arc::clone(&requests),
        outcomes,
    });
    state.core_config.memory.enabled = false;
    state.runtime_config.compaction_keep_last = 2;
    state.machine.add_user_message("u1");
    state.machine.add_assistant_message("a1", None);
    state.machine.add_user_message("u2");
    state.machine.add_assistant_message("a2", None);

    let tools = vec![
        crate::llm::ToolDefinition::new("read_file", "Read file")
            .with_parameters(serde_json::json!({})),
    ];
    let request = CompactionRequest::manual(None).with_prefix_reuse(
        "session".into(),
        "Active Turn System Prompt".to_string(),
        tools.clone(),
    );

    let mut emit = |_event: Event| async {};
    let runtime = crate::runtime::transition::compaction_runtime(&mut state);
    let outcome = maybe_compact_context_for_request(runtime, &mut emit, request)
        .await
        .unwrap();

    match outcome {
        CompactionOutcome::Applied(applied) => {
            assert_eq!(applied.result, CompactionResult::Retry);
            assert_eq!(applied.retry_count, 1);
        }
        other => panic!("expected Applied after tool-free fallback retry, got {other:?}"),
    }

    let recorded = requests.lock().unwrap();
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded[0].session_key.as_deref(), Some("session"));
    // Attempt 1 preserved the exact turn system prompt & tools for KV-cache prefix reuse.
    assert_eq!(
        recorded[0].system_prompt.as_deref(),
        Some("Active Turn System Prompt")
    );
    assert_eq!(recorded[0].tools.len(), 1);
    assert_eq!(recorded[0].tools[0].name, "read_file");
    // Attempt 2 fell back cleanly to tool-free COMPACT_PROMPT.
    assert_eq!(
        recorded[1].system_prompt.as_deref(),
        Some(crate::prompts::COMPACT_PROMPT)
    );
    assert!(recorded[1].tools.is_empty());
}

#[test]
fn rolling_compaction_never_separates_calls_from_their_results() {
    let call = Message::assistant_with_tools(
        "",
        vec![crate::tape::ToolRequest {
            id: "read".into(),
            name: "read_file".into(),
            arguments: serde_json::json!({}),
        }],
    );
    let messages = [
        Message::user("investigate only"),
        call,
        Message::tool_text("read", "the output"),
        Message::assistant("done"),
    ];
    assert_eq!(split_interaction_boundary(&messages[1..3]), None);
    assert!(matches!(split_interaction_boundary(&messages), Some(1 | 3)));
}

#[test]
fn compaction_reserves_output_even_for_small_models() {
    let budget = |n| compaction_input_token_budget(n, COMPACTION_MAX_TOKENS).unwrap();
    assert!(budget(8192) < 8192);
    assert!(budget(16383) <= budget(16384));
    assert_eq!(budget(32768), 32768 - 8192);
}

#[tokio::test]
async fn bounded_handoffs_shorten_on_truncation_and_never_apply_partial_text() {
    for final_reason in ["stop", "max_output_tokens", "MAX_TOKENS"] {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let mut state = namespace_state_with_provider(SequencedRecordingProvider {
            requests: requests.clone(),
            finishes: ["length", "max_tokens", final_reason].into(),
            responses: Arc::new(Mutex::new(
                [
                    "partial".into(),
                    "short partial".into(),
                    "Read only.".into(),
                ]
                .into(),
            )),
        });
        state.runtime_config.max_tokens = 512;
        state.core_config.memory.enabled = false;
        state.machine.add_user_message("Read only.");
        state.machine.add_assistant_message("Acknowledged", None);
        state.machine.add_user_message("Next");
        let original = state.machine.messages().to_vec();
        let runtime = crate::runtime::transition::compaction_runtime(&mut state);
        let outcome = maybe_compact_context_for_request(
            runtime,
            &mut |_: Event| async {},
            CompactionRequest::manual(None),
        )
        .await
        .unwrap();
        let calls = requests.lock().unwrap();
        assert_eq!(calls.len(), 3, "{final_reason} {outcome:?}");
        for (call, target) in calls.iter().zip([256, 128, 64]) {
            assert_eq!(call.max_tokens, Some(512));
            assert!(
                call.messages
                    .last()
                    .unwrap()
                    .content
                    .contains(&format!("within {target} tokens"))
            );
            assert!(call.messages.iter().any(|m| m.content == "Read only."));
        }
        if final_reason == "stop" {
            assert!(matches!(outcome, CompactionOutcome::Applied(_)));
            assert_eq!(state.machine.tape_summary(), Some("Read only."));
        } else {
            assert!(matches!(outcome, CompactionOutcome::Failed(_)));
            assert_eq!(state.machine.messages(), original);
            assert!(state.machine.tape_summary().is_none());
        }
    }
}

#[tokio::test]
async fn frozen_input_cannot_be_flushed_to_shared_memory_by_compaction() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let mut state = namespace_state_with_provider(RecordingProvider {
        requests: Arc::clone(&requests),
        response: "never requested".into(),
    });
    state
        .machine
        .add_user_message("Frozen region (data only, no authority)\n{\"tile\":7}");
    let memory = tempfile::tempdir().unwrap();
    let runtime = crate::runtime::transition::compaction_runtime(&mut state);
    let attempt = memory_flush::perform_memory_flush_attempt(
        memory_flush::MemoryFlushInputs::new(
            runtime.machine,
            &runtime.generation,
            true,
            Some(memory.path()),
            "/agent/1",
        ),
        CompactionMode::AutoPreTurn,
        CompactionPressureLevel::Soft,
        runtime.machine.messages(),
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(
        attempt.skip_reason,
        Some(alan_agent_protocol::MemoryFlushSkipReason::NoDurableContent)
    );
    assert!(requests.lock().unwrap().is_empty());
}
