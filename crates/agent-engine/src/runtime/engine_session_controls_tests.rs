use super::directory_selection::{SelectionAdapter, SelectionAuthority};
use super::*;
use crate::policy::TrustPosture;
use crate::tools::{ToolExecutionBinding, ToolProcessRunner, ToolRegistry};
use alan_agent_protocol::{
    Submission, UiActivitySnapshot, UiActivityState, UiNoticeKind, UiNoticeSnapshot,
};
use std::time::Duration;

fn build_stores(root: &std::path::Path) -> crate::AgentRuntimeStoreBindings {
    crate::AgentRuntimeStoreBindings {
        rollouts: root.join("rollouts"),
        checkpoints: root.join("checkpoints"),
        cache: root.join("cache"),
        tmp: root.join("tmp"),
        metadata: root.join("metadata"),
    }
}

async fn submit_text(handle: &crate::runtime::RuntimeHandle, text: &str) {
    handle
        .submission_tx
        .send(Submission::new(Op::Input {
            parts: vec![ContentPart::text(text)],
            mode: InputMode::FollowUp,
        }))
        .await
        .unwrap();
}

async fn wait_for_notice_containing(
    shell: &alan_shell::Shell,
    agent_path: &str,
    substring: &str,
) -> UiNoticeSnapshot {
    let notice_path = format!("{agent_path}/machine/ui/notice");
    let events_path = format!("{agent_path}/machine/ui/events");
    let mut last_raw = String::new();
    let result = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(bytes) = shell.cat(&notice_path).await {
                last_raw = String::from_utf8_lossy(&bytes).into_owned();
                if let Ok(snapshot) = serde_json::from_slice::<UiNoticeSnapshot>(&bytes)
                    && snapshot.message.contains(substring)
                {
                    return snapshot;
                }
            }
            if let Ok(event_bytes) = shell.cat(&events_path).await {
                for line in String::from_utf8_lossy(&event_bytes).lines() {
                    if let Ok(alan_agent_protocol::UiEvent::Notice { snapshot }) =
                        serde_json::from_str::<alan_agent_protocol::UiEvent>(line)
                        && snapshot.message.contains(substring)
                    {
                        return snapshot;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await;
    match result {
        Ok(snapshot) => snapshot,
        Err(_) => {
            let events = shell
                .cat(&events_path)
                .await
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default();
            panic!(
                "timed out waiting for notice containing `{substring}`; last notice={last_raw}; events={events}"
            )
        }
    }
}

async fn wait_for_idle(shell: &alan_shell::Shell, agent_path: &str) {
    let activity_path = format!("{agent_path}/machine/ui/activity");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(bytes) = shell.cat(&activity_path).await
                && let Ok(snapshot) = serde_json::from_slice::<UiActivitySnapshot>(&bytes)
                && snapshot.state == UiActivityState::Idle
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("timed out waiting for idle activity");
}

#[tokio::test]
async fn reset_session_via_machine_ctl_unpauses_clears_tape_and_rotates_rollout() {
    let temp = TempDir::new().unwrap();
    let stores = build_stores(temp.path());
    std::fs::create_dir_all(&stores.rollouts).unwrap();

    // Seed a rollout with pending queued work so runtime boots PAUSED with stale queued items.
    let source =
        AgentMachine::new_with_recorder_in_dir("/agent/old", "test-model", &stores.rollouts)
            .await
            .unwrap();
    let initial_rollout_path = source.rollout_path().unwrap().clone();
    let stale = Submission::new(Op::Input {
        parts: vec![ContentPart::text("stale queued turn")],
        mode: InputMode::FollowUp,
    });
    crate::agent_machine::input_queue::admit_input(
        &source.input_queue(),
        source.input_recorder().as_ref(),
        &stale,
    )
    .await
    .unwrap();
    source.input_recorder().unwrap().close().await.unwrap();

    let mock = MockLlmProvider::new();
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    llmfs.register_connection("default", Box::new(mock.clone()));
    let agentfs = Arc::new(alan_agentfs::AgentFs::new());
    let mut ns = alan_kernel::Namespace::new();
    ns.mount(
        "/agent/2",
        InProcessTransport::new(agentfs),
        alan_kernel::Access::ReadWrite,
    );
    ns.mount(
        "/mnt/llm",
        InProcessTransport::new(llmfs),
        alan_kernel::Access::ReadWrite,
    );
    let root = InProcessTransport::new(Arc::new(alan_kernel::MountFs::new(ns)));
    let shell = alan_shell::Shell::new(root.clone());
    let runner = ToolProcessRunner::from_registry(&ToolRegistry::new());
    runner.register_process_binding(
        2,
        ToolExecutionBinding::awaiting_host_projection("/mnt/old".into(), temp.path().into())
            .with_adapter(Arc::new(SelectionAdapter("/mnt/old".into()))),
    );
    runner.register_process_authority(2, Arc::new(SelectionAuthority));
    let environment = NamespaceRuntimeEnvironment::new(root, "/agent/2", "default")
        .with_namespace_cwd("/mnt/old")
        .with_tool_process_context(2, runner);

    let mut core =
        crate::Config::for_openai_chat_completions_compatible("sk-test", None, Some("test-model"));
    let memory = temp.path().join("memory");
    core.memory.enabled = true;
    core.streaming_mode = crate::config::StreamingMode::Off;
    let capabilities = crate::provider_capabilities_for_config(&core);
    let mut runtime = spawn_with_namespace_environment(
        AgentProcessConfig {
            agent_config: crate::AgentConfig::from(core),
            store_bindings: Some(stores.clone()),
            memory_store_bound: true,
            memory_store_backing: Some(memory.clone()),
            recovery_rollout_path: Some(initial_rollout_path.clone()),
            ..Default::default()
        },
        environment,
        crate::skills::SkillHostCapabilities::default(),
        capabilities,
    )
    .unwrap();
    let recovered = runtime
        .wait_until_ready()
        .await
        .unwrap()
        .rollout_path
        .unwrap();

    let paused: UiActivitySnapshot =
        serde_json::from_slice(&shell.cat("/agent/2/machine/ui/activity").await.unwrap()).unwrap();
    assert_eq!(paused.state, UiActivityState::Paused);
    assert!(mock.recorded_requests().is_empty());

    shell
        .write("/agent/2/machine/ctl", b"reset-session")
        .await
        .unwrap();

    let notice = wait_for_notice_containing(&shell, "/agent/2", "Started a fresh session.").await;
    assert_eq!(notice.kind, UiNoticeKind::Warning);
    wait_for_idle(&shell, "/agent/2").await;

    // A new turn must run immediately without /continue and without stale history.
    submit_text(&runtime.handle, "fresh turn").await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while mock.recorded_requests().is_empty() {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap();

    // The writable store also schedules a turn-end promotion. Collect
    // after shutdown drains pending work, then count only conversation turns.
    runtime.shutdown().await.unwrap();
    let requests: Vec<_> = mock
        .recorded_requests()
        .into_iter()
        .filter(|request| {
            request.system_prompt.as_deref() != Some(crate::prompts::MEMORY_PROMOTION_PROMPT)
        })
        .collect();
    assert_eq!(requests.len(), 1);
    let user_texts: Vec<&str> = requests[0]
        .messages
        .iter()
        .filter(|msg| msg.role == alan_llm::MessageRole::User)
        .map(|msg| msg.content.as_str())
        .collect();
    assert_eq!(user_texts, vec!["fresh turn"]);

    let rollout_files = std::fs::read_dir(&stores.rollouts)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .collect::<Vec<_>>();
    let reset = rollout_files
        .iter()
        .find(|p| **p != initial_rollout_path && **p != recovered)
        .expect("reset-session must create a distinct rollout file");
    for (path, expected) in [
        (&recovered, None),
        (reset, Some(crate::rollout::memory_store_id(&memory))),
    ] {
        let history = crate::rollout::RolloutRecorder::load_history(path)
            .await
            .unwrap();
        let Some(crate::rollout::RolloutItem::AgentMachineMeta(meta)) = history.first() else {
            panic!("missing rollout header");
        };
        assert_eq!(meta.memory_store_id, expected);
    }
}

#[tokio::test]
async fn rollback_n_via_machine_ctl_removes_requested_turns() {
    exercise_machine_rollback(false).await;
}

#[tokio::test]
async fn rollback_rejects_reused_checkpoint_even_before_another_input() {
    exercise_machine_rollback(true).await;
}

async fn exercise_machine_rollback(guarded: bool) {
    let temp = TempDir::new().unwrap();
    let stores = build_stores(temp.path());
    std::fs::create_dir_all(&stores.rollouts).unwrap();

    let mock = MockLlmProvider::new();
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    llmfs.register_connection("default", Box::new(mock.clone()));
    let agentfs = Arc::new(alan_agentfs::AgentFs::new());
    let mut ns = alan_kernel::Namespace::new();
    ns.mount(
        "/agent/2",
        InProcessTransport::new(agentfs),
        alan_kernel::Access::ReadWrite,
    );
    ns.mount(
        "/mnt/llm",
        InProcessTransport::new(llmfs),
        alan_kernel::Access::ReadWrite,
    );
    let root = InProcessTransport::new(Arc::new(alan_kernel::MountFs::new(ns)));
    let shell = alan_shell::Shell::new(root.clone());
    let runner = ToolProcessRunner::from_registry(&ToolRegistry::new());
    runner.register_process_binding(
        2,
        ToolExecutionBinding::awaiting_host_projection("/mnt/old".into(), temp.path().into())
            .with_adapter(Arc::new(SelectionAdapter("/mnt/old".into()))),
    );
    runner.register_process_authority(2, Arc::new(SelectionAuthority));
    let environment = NamespaceRuntimeEnvironment::new(root, "/agent/2", "default")
        .with_namespace_cwd("/mnt/old")
        .with_tool_process_context(2, runner);

    let mut core =
        crate::Config::for_openai_chat_completions_compatible("sk-test", None, Some("test-model"));
    core.memory.enabled = false;
    core.streaming_mode = crate::config::StreamingMode::Off;
    let capabilities = crate::provider_capabilities_for_config(&core);
    let mut runtime = spawn_with_namespace_environment(
        AgentProcessConfig {
            agent_config: crate::AgentConfig::from(core),
            store_bindings: Some(stores),
            trust_posture: TrustPosture::Governed,
            ..Default::default()
        },
        environment,
        crate::skills::SkillHostCapabilities::default(),
        capabilities,
    )
    .unwrap();
    runtime.wait_until_ready().await.unwrap();

    for (idx, prompt) in ["turn one", "turn two", "turn three"].iter().enumerate() {
        submit_text(&runtime.handle, prompt).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while mock.recorded_requests().len() <= idx {
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .unwrap();
        wait_for_idle(&shell, "/agent/2").await;
    }

    let current = "/agent/2/machine/checkpoints/current";
    let checkpoint = String::from_utf8(shell.cat(current).await.unwrap()).unwrap();
    let command = if guarded {
        format!("rollback-if-current {} 2", checkpoint.trim())
    } else {
        "rollback 2".to_owned()
    };
    shell
        .write("/agent/2/machine/ctl", command.as_bytes())
        .await
        .unwrap();
    let notice = wait_for_notice_containing(&shell, "/agent/2", "rolled back 2 turns").await;
    assert_eq!(notice.kind, UiNoticeKind::Rollback);

    let updated = shell.cat(current).await.unwrap();
    assert_ne!(updated, checkpoint.as_bytes());
    if guarded {
        // Only one turn remains. Neither a stale checkpoint nor an excessive
        // depth against the new checkpoint may cause a partial rollback.
        let current_checkpoint = std::str::from_utf8(&updated).unwrap().trim();
        for (request, command, reason) in [
            ("stale", command, "Tape changed"),
            (
                "too-deep",
                format!("rollback-if-current {current_checkpoint} 2"),
                "no longer available",
            ),
        ] {
            let retry = format!(
                "ctl-v1 {}",
                serde_json::json!({"id":request,"command":command})
            );
            shell
                .write("/agent/2/machine/ctl", retry.as_bytes())
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let bytes = shell.cat("/agent/2/machine/ui/events").await.unwrap();
                    for line in bytes.split(|b| *b == b'\n') {
                        if let Ok(alan_agent_protocol::UiEvent::ControlResult {
                            id,
                            ok,
                            detail,
                            ..
                        }) = serde_json::from_slice(line)
                            && id == request
                        {
                            assert!(!ok);
                            assert!(detail.unwrap().contains(reason));
                            return;
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
            })
            .await
            .expect("missing rejection for invalid rollback");
            assert_eq!(shell.cat(current).await.unwrap(), updated);
        }
    }
    submit_text(&runtime.handle, "turn after rollback").await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while mock.recorded_requests().len() < 4 {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap();

    let last = mock.recorded_requests().pop().unwrap();
    let user_texts: Vec<&str> = last
        .messages
        .iter()
        .filter(|msg| msg.role == alan_llm::MessageRole::User)
        .map(|msg| msg.content.as_str())
        .collect();
    assert_eq!(user_texts, vec!["turn one", "turn after rollback"]);

    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn trust_posture_toggle_switches_only_between_governed_and_confined_trusted() {
    for (pid, initial_posture, verb, expected_posture, expected_notice) in [
        (
            2,
            TrustPosture::Governed,
            b"trust-posture confined-trusted".as_slice(),
            TrustPosture::ConfinedTrusted,
            "ConfinedTrusted",
        ),
        (
            2,
            TrustPosture::ConfinedTrusted,
            b"trust-posture governed".as_slice(),
            TrustPosture::Governed,
            "Governed",
        ),
        (
            3,
            TrustPosture::HostAccountTrusted,
            b"trust-posture governed".as_slice(),
            TrustPosture::HostAccountTrusted,
            "cannot be modified",
        ),
    ] {
        let temp = TempDir::new().unwrap();
        let stores = build_stores(temp.path());
        std::fs::create_dir_all(&stores.rollouts).unwrap();

        let mock = MockLlmProvider::new();
        let llmfs = Arc::new(alan_llmfs::LlmFs::new());
        llmfs.register_connection("default", Box::new(mock));
        let agentfs = Arc::new(alan_agentfs::AgentFs::new());
        let agent_path = format!("/agent/{pid}");
        let mut ns = alan_kernel::Namespace::new();
        ns.mount(
            &agent_path,
            InProcessTransport::new(agentfs),
            alan_kernel::Access::ReadWrite,
        );
        ns.mount(
            "/mnt/llm",
            InProcessTransport::new(llmfs),
            alan_kernel::Access::ReadWrite,
        );
        let root = InProcessTransport::new(Arc::new(alan_kernel::MountFs::new(ns)));
        let shell = alan_shell::Shell::new(root.clone());
        let runner = ToolProcessRunner::from_registry(&ToolRegistry::new());
        runner.register_process_binding(
            pid,
            ToolExecutionBinding::awaiting_host_projection("/mnt/old".into(), temp.path().into())
                .with_adapter(Arc::new(SelectionAdapter("/mnt/old".into()))),
        );
        runner.register_process_authority(pid, Arc::new(SelectionAuthority));
        let environment = NamespaceRuntimeEnvironment::new(root, &agent_path, "default")
            .with_namespace_cwd("/mnt/old")
            .with_tool_process_context(pid, runner.clone())
            .with_trust_posture(initial_posture);

        let mut core = crate::Config::for_openai_chat_completions_compatible(
            "sk-test",
            None,
            Some("test-model"),
        );
        core.memory.enabled = false;
        core.streaming_mode = crate::config::StreamingMode::Off;
        let capabilities = crate::provider_capabilities_for_config(&core);
        let mut runtime = spawn_with_namespace_environment(
            AgentProcessConfig {
                agent_config: crate::AgentConfig::from(core),
                store_bindings: Some(stores),
                trust_posture: initial_posture,
                ..Default::default()
            },
            environment,
            crate::skills::SkillHostCapabilities::default(),
            capabilities,
        )
        .unwrap();
        runtime.wait_until_ready().await.unwrap();

        assert_eq!(runner.process_trust_posture(pid), Some(initial_posture));
        shell
            .write(&format!("{agent_path}/machine/ctl"), verb)
            .await
            .unwrap();
        let notice = wait_for_notice_containing(&shell, &agent_path, expected_notice).await;
        assert_eq!(notice.kind, UiNoticeKind::Warning);
        assert_eq!(runner.process_trust_posture(pid), Some(expected_posture));

        runtime.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn ctl_v1_emits_correlated_control_result_and_agent_settled() {
    let temp = TempDir::new().unwrap();
    let stores = build_stores(temp.path());
    std::fs::create_dir_all(&stores.rollouts).unwrap();

    let mock = MockLlmProvider::new().with_response(alan_llm::GenerationResponse {
        content: "hello settled".to_string(),
        thinking: None,
        thinking_signature: None,
        redacted_thinking: Vec::new(),
        tool_calls: Vec::new(),
        usage: None,
        finish_reason: Some("stop".to_string()),
        provider_response_id: None,
        provider_response_status: None,
        warnings: Vec::new(),
    });
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    llmfs.register_connection("default", Box::new(mock));
    let agentfs = Arc::new(alan_agentfs::AgentFs::new());
    let agent_path = "/agent/4";
    let mut ns = alan_kernel::Namespace::new();
    ns.mount(
        agent_path,
        InProcessTransport::new(agentfs),
        alan_kernel::Access::ReadWrite,
    );
    ns.mount(
        "/mnt/llm",
        InProcessTransport::new(llmfs),
        alan_kernel::Access::ReadWrite,
    );
    let root = InProcessTransport::new(Arc::new(alan_kernel::MountFs::new(ns)));
    let shell = alan_shell::Shell::new(root.clone());
    let runner = ToolProcessRunner::from_registry(&ToolRegistry::new());
    runner.register_process_binding(
        4,
        ToolExecutionBinding::awaiting_host_projection("/mnt/old".into(), temp.path().into())
            .with_adapter(Arc::new(SelectionAdapter("/mnt/old".into()))),
    );
    runner.register_process_authority(4, Arc::new(SelectionAuthority));
    let environment = NamespaceRuntimeEnvironment::new(root, agent_path, "default")
        .with_namespace_cwd("/mnt/old")
        .with_tool_process_context(4, runner);

    let mut core =
        crate::Config::for_openai_chat_completions_compatible("sk-test", None, Some("test-model"));
    core.memory.enabled = false;
    core.streaming_mode = crate::config::StreamingMode::Off;
    let capabilities = crate::provider_capabilities_for_config(&core);
    let mut runtime = spawn_with_namespace_environment(
        AgentProcessConfig {
            agent_config: crate::AgentConfig::from(core),
            store_bindings: Some(stores),
            trust_posture: TrustPosture::Governed,
            ..Default::default()
        },
        environment,
        crate::skills::SkillHostCapabilities::default(),
        capabilities,
    )
    .unwrap();
    runtime.wait_until_ready().await.unwrap();

    // 1. Submit a normal turn and verify AgentSettled arrives after InputCompleted + Idle Activity.
    submit_text(&runtime.handle, "say hello").await;
    let events_path = format!("{agent_path}/machine/ui/events");
    let settled_events = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(bytes) = shell.cat(&events_path).await {
                let events: Vec<alan_agent_protocol::UiEvent> = String::from_utf8_lossy(&bytes)
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .map(|l| serde_json::from_str(l).unwrap())
                    .collect();
                if events
                    .iter()
                    .any(|e| matches!(e, alan_agent_protocol::UiEvent::AgentSettled { .. }))
                {
                    return events;
                }
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("timed out waiting for AgentSettled");

    let completed_idx = settled_events
        .iter()
        .position(|e| matches!(e, alan_agent_protocol::UiEvent::InputCompleted { .. }))
        .expect("InputCompleted present");
    let idle_idx = settled_events
        .iter()
        .rposition(|e| {
            matches!(
                e,
                alan_agent_protocol::UiEvent::Activity { snapshot }
                    if snapshot.state == UiActivityState::Idle
            )
        })
        .expect("Idle Activity present");
    let settled_idx = settled_events
        .iter()
        .position(|e| {
            matches!(
                e,
                alan_agent_protocol::UiEvent::AgentSettled {
                    quiesced: true,
                    active_children: 0,
                    pending_requests: 0,
                }
            )
        })
        .expect("AgentSettled present");
    assert!(completed_idx < idle_idx && idle_idx < settled_idx);

    // 2. Test ctl-v1 correlated commands: valid, unknown, malformed with recoverable id, and unsafe-host-account.
    let ctl_path = format!("{agent_path}/machine/ctl");
    let mut final_events = Vec::new();
    for (n, payload) in [
        r#"ctl-v1 {"id":"ctl-ok","command":"trust-posture confined-smart"}"#,
        r#"ctl-v1 {"id":"ctl-bad-cmd","command":"rollback 0"}"#,
        r#"ctl-v1 {"id":"ctl-unsafe","command":"unsafe-host-account"}"#,
        r#"ctl-v1 {"id":"ctl-malformed","command":123}"#,
    ]
    .into_iter()
    .enumerate()
    {
        shell.write(&ctl_path, payload.as_bytes()).await.unwrap();
        final_events = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(bytes) = shell.cat(&events_path).await {
                    let events: Vec<alan_agent_protocol::UiEvent> = String::from_utf8_lossy(&bytes)
                        .lines()
                        .filter(|l| !l.trim().is_empty())
                        .map(|l| serde_json::from_str(l).unwrap())
                        .collect();
                    let count = events
                        .iter()
                        .filter(|e| matches!(e, alan_agent_protocol::UiEvent::ControlResult { .. }))
                        .count();
                    if count > n
                        && matches!(
                            events.last(),
                            Some(alan_agent_protocol::UiEvent::AgentSettled {
                                quiesced: true,
                                pending_requests: 0,
                                ..
                            })
                        )
                    {
                        return events;
                    }
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("timed out waiting for renewed settlement after a control result");
    }
    assert!(final_events.iter().any(|e| matches!(
        e,
        alan_agent_protocol::UiEvent::ControlResult {
            id,
            command,
            ok: true,
            ..
        } if id == "ctl-ok" && command == "trust-posture confined-smart"
    )));
    assert!(final_events.iter().any(|e| matches!(
        e,
        alan_agent_protocol::UiEvent::ControlResult {
            id,
            command,
            ok: false,
            detail: Some(_),
        } if id == "ctl-bad-cmd" && command == "rollback 0"
    )));
    assert!(final_events.iter().any(|e| matches!(
        e,
        alan_agent_protocol::UiEvent::ControlResult {
            id,
            command,
            ok: false,
            detail: Some(detail),
        } if id == "ctl-unsafe" && command == "unsafe-host-account" && detail.contains("unsafe-host-account")
    )));
    assert!(final_events.iter().any(|e| matches!(
        e,
        alan_agent_protocol::UiEvent::ControlResult {
            id,
            ok: false,
            detail: Some(_),
            ..
        } if id == "ctl-malformed"
    )));

    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn batched_namespace_inputs_and_controls_are_preserved_across_iterations() {
    let temp = TempDir::new().unwrap();
    let stores = build_stores(temp.path());
    std::fs::create_dir_all(&stores.rollouts).unwrap();

    let text_resp = |text: &str| alan_llm::GenerationResponse {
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
    let mock = MockLlmProvider::new()
        .with_response(text_resp("first-batch-reply"))
        .with_response(text_resp("second-batch-reply"));
    let llmfs = Arc::new(alan_llmfs::LlmFs::new());
    llmfs.register_connection("default", Box::new(mock.clone()));
    let agentfs = Arc::new(alan_agentfs::AgentFs::new());
    let agent_path = "/agent/2";
    let mut ns = alan_kernel::Namespace::new();
    ns.mount(
        agent_path,
        InProcessTransport::new(agentfs),
        alan_kernel::Access::ReadWrite,
    );
    ns.mount(
        "/mnt/llm",
        InProcessTransport::new(llmfs),
        alan_kernel::Access::ReadWrite,
    );
    let root = InProcessTransport::new(Arc::new(alan_kernel::MountFs::new(ns)));
    let shell = alan_shell::Shell::new(root.clone());

    let mut core =
        crate::Config::for_openai_chat_completions_compatible("sk-test", None, Some("test-model"));
    core.memory.enabled = false;
    core.streaming_mode = crate::config::StreamingMode::Off;
    let capabilities = crate::provider_capabilities_for_config(&core);
    let runner = ToolProcessRunner::from_registry(&ToolRegistry::new());
    let environment = NamespaceRuntimeEnvironment::new(root, agent_path, "default")
        .with_tool_process_context(2, runner);
    let mut runtime = spawn_with_namespace_environment(
        AgentProcessConfig {
            agent_config: crate::AgentConfig::from(core),
            store_bindings: Some(stores),
            trust_posture: TrustPosture::Governed,
            ..Default::default()
        },
        environment,
        crate::skills::SkillHostCapabilities::default(),
        capabilities,
    )
    .unwrap();
    runtime.wait_until_ready().await.unwrap();

    // Enqueue two valid ctl-v1 controls and two valid io/input turns back-to-back
    // so read_ready_runtime_events() returns all four in one batch.
    let ctl_path = format!("{agent_path}/machine/ctl");
    let input_path = format!("{agent_path}/io/input");
    shell
        .write(
            &ctl_path,
            br#"ctl-v1 {"id":"batch-ctl-1","command":"trust-posture confined-smart"}"#,
        )
        .await
        .unwrap();
    shell
        .write(
            &ctl_path,
            br#"ctl-v1 {"id":"batch-ctl-2","command":"trust-posture governed"}"#,
        )
        .await
        .unwrap();

    let rec1 = alan_agent_protocol::UserInputRecord::new(
        alan_agent_protocol::InputIntent::Agent,
        alan_agent_protocol::InputMode::FollowUp,
        "batch turn one",
    );
    let rec2 = alan_agent_protocol::UserInputRecord::new(
        alan_agent_protocol::InputIntent::Agent,
        alan_agent_protocol::InputMode::FollowUp,
        "batch turn two",
    );
    shell
        .write(&input_path, &rec1.encode_payload().unwrap())
        .await
        .unwrap();
    shell
        .write(&input_path, &rec2.encode_payload().unwrap())
        .await
        .unwrap();

    let events_path = format!("{agent_path}/machine/ui/events");
    let events = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(bytes) = shell.cat(&events_path).await {
                let parsed: Vec<alan_agent_protocol::UiEvent> = String::from_utf8_lossy(&bytes)
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .map(|l| serde_json::from_str(l).unwrap())
                    .collect();
                let ctl_count = parsed
                    .iter()
                    .filter(|e| matches!(e, alan_agent_protocol::UiEvent::ControlResult { .. }))
                    .count();
                let completed_count = parsed
                    .iter()
                    .filter(|e| {
                        matches!(
                            e,
                            alan_agent_protocol::UiEvent::InputCompleted {
                                status: alan_agent_protocol::UiInputStatus::Completed,
                                ..
                            }
                        )
                    })
                    .count();
                if ctl_count >= 2 && completed_count >= 2 {
                    return parsed;
                }
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("timed out waiting for all batched controls and inputs to execute");

    assert!(events.iter().any(|e| matches!(
        e,
        alan_agent_protocol::UiEvent::ControlResult { id, ok: true, .. } if id == "batch-ctl-1"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        alan_agent_protocol::UiEvent::ControlResult { id, ok: true, .. } if id == "batch-ctl-2"
    )));
    assert_eq!(mock.recorded_requests().len(), 2);

    runtime.shutdown().await.unwrap();
}
