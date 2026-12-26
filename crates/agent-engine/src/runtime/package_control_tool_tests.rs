use std::sync::{Arc, Mutex};

use alan_agent_protocol::{Event, Op, YieldKind};
use alan_agentfs::AgentFs;
use alan_ap::InProcessTransport;
use alan_kernel::{Access, MountFs, Namespace};
use async_trait::async_trait;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::{
    agent_machine::{AgentMachine, NormalizedToolCall},
    approval::PACKAGE_STAGE_CHECKPOINT_TYPE,
    config::Config,
    policy::TrustPosture,
    runtime::{
        RuntimeConfig,
        loop_guard::ToolLoopGuard,
        package_control::{
            ApprovedStagedPackage, PackageControlAuthority, PackageSearchHitSummary,
            StagedPackageYieldInfo,
        },
        submission_handlers::{
            RuntimeOpAction, SubmissionRuntime, handle_non_compaction_runtime_op,
        },
        tool_batch::{ToolBatchOrchestratorOutcome, ToolOrchestratorInputs},
        transition::{
            NamespaceRuntimeEnvironment, RuntimeLoopState, dispatch_virtual_tool_call,
            orchestrate_tool_batch,
        },
        virtual_tool::VirtualToolOutcome,
        virtual_tools::virtual_tool_definitions,
    },
    tape::ContentPart,
};

#[derive(Default)]
struct MockPackageControlAuthority {
    hits: Mutex<Vec<PackageSearchHitSummary>>,
    staged: Mutex<Vec<(String, String)>>,
    approved: Mutex<Vec<(String, Option<String>)>>,
    rejected: Mutex<Vec<String>>,
    next_staged_info: Mutex<Option<StagedPackageYieldInfo>>,
    fail_stage: Mutex<Option<String>>,
}

impl MockPackageControlAuthority {
    fn sample() -> Arc<Self> {
        Arc::new(Self {
            hits: Mutex::new(vec![PackageSearchHitSummary {
                tap: "community".to_string(),
                official: false,
                id: "weather-mcp".to_string(),
                package_ref: "community/weather-mcp".to_string(),
                installed_id: "community-weather-mcp".to_string(),
                version: "1.2.0".to_string(),
                description: Some("Verified weather MCP package".to_string()),
                facets: vec!["manual".to_string(), "service:mcp".to_string()],
                network_domains: vec!["api.weather.example".to_string()],
                tree_sha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                    .to_string(),
                attestation: None,
                installed: false,
            }]),
            next_staged_info: Mutex::new(Some(StagedPackageYieldInfo {
                staged_id: "stg-001".to_string(),
                package_id: "community-weather-mcp".to_string(),
                package_ref: Some("community/weather-mcp".to_string()),
                tap: Some("community".to_string()),
                version: Some("1.2.0".to_string()),
                tree_sha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                    .to_string(),
                is_upgrade: false,
                capability_bill: json!({
                    "manuals": ["weather"],
                    "commands": [],
                    "services": ["weather-mcp (mcp)"],
                    "network_domains": ["api.weather.example"],
                }),
                capability_diff: None,
                manual_diffs: vec![],
                risk_flags: vec!["unpinned_runner".to_string()],
            })),
            ..Default::default()
        })
    }
}

#[async_trait]
impl PackageControlAuthority for MockPackageControlAuthority {
    async fn search_packages(
        &self,
        query: &str,
        tap: Option<&str>,
    ) -> Result<Vec<PackageSearchHitSummary>, String> {
        let needle = query.to_ascii_lowercase();
        let hits = self.hits.lock().unwrap();
        Ok(hits
            .iter()
            .filter(|hit| tap.is_none_or(|t| hit.tap == t))
            .filter(|hit| {
                needle.is_empty()
                    || hit.id.to_ascii_lowercase().contains(&needle)
                    || hit.package_ref.to_ascii_lowercase().contains(&needle)
            })
            .cloned()
            .collect())
    }

    async fn stage_remote_package(
        &self,
        package_ref: &str,
        requested_by: &str,
    ) -> Result<StagedPackageYieldInfo, String> {
        if let Some(err) = self.fail_stage.lock().unwrap().clone() {
            return Err(err);
        }
        self.staged
            .lock()
            .unwrap()
            .push((package_ref.to_string(), requested_by.to_string()));
        self.next_staged_info
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| "no staged payload configured".to_string())
    }

    async fn approve_staged(
        &self,
        staged_id: &str,
        expected_tree_sha256: Option<&str>,
    ) -> Result<ApprovedStagedPackage, String> {
        self.approved.lock().unwrap().push((
            staged_id.to_string(),
            expected_tree_sha256.map(str::to_string),
        ));
        Ok(ApprovedStagedPackage {
            staged_id: staged_id.to_string(),
            package_id: "community-weather-mcp".to_string(),
            package_ref: Some("community/weather-mcp".to_string()),
            tap: Some("community".to_string()),
            version: Some("1.2.0".to_string()),
            tree_sha256: expected_tree_sha256.unwrap_or_default().to_string(),
            binding_mode: "catalog".to_string(),
        })
    }

    async fn reject_staged(&self, staged_id: &str) -> Result<(), String> {
        self.rejected.lock().unwrap().push(staged_id.to_string());
        Ok(())
    }
}

fn create_state(authority: Option<Arc<dyn PackageControlAuthority>>) -> RuntimeLoopState {
    let agentfs = Arc::new(AgentFs::new());
    let mut ns = Namespace::new();
    ns.mount(
        "/agent/1",
        InProcessTransport::new(agentfs),
        Access::ReadWrite,
    );
    let root = InProcessTransport::new(Arc::new(MountFs::new(ns)));
    let mut env = NamespaceRuntimeEnvironment::new(root, "/agent/1", "default");
    if let Some(auth) = authority {
        env = env.with_package_control_authority(auth);
    }
    RuntimeLoopState {
        machine: AgentMachine::new(),
        environment: env,
        core_config: Config::default(),
        runtime_config: RuntimeConfig::default(),
        prompt_cache: crate::runtime::prompt_cache::PromptAssemblyCache::new(Vec::new()),
    }
}

#[tokio::test]
async fn search_packages_returns_verified_hits_without_yield_or_mutation() {
    let authority = MockPackageControlAuthority::sample();
    let mut state = create_state(Some(authority.clone()));
    let cancel = CancellationToken::new();
    let mut events = Vec::new();
    let mut emit = |event: Event| {
        events.push(event);
        async {}
    };

    let args = json!({"query": "weather", "tap": "community"});
    let tc = NormalizedToolCall {
        id: "call_search".to_string(),
        name: "search_packages".to_string(),
        arguments: args.clone(),
    };
    let outcome =
        dispatch_virtual_tool_call(&mut state, &tc, &args, &cancel, &cancel, false, &mut emit)
            .await
            .unwrap();
    assert!(matches!(outcome, VirtualToolOutcome::Continue { .. }));
    assert!(!events.iter().any(|e| matches!(e, Event::Yield { .. })));
    let payload = state
        .machine
        .tool_payload_by_call_id("call_search")
        .unwrap();
    assert_eq!(payload["status"], "ok");
    assert_eq!(payload["count"], 1);
    assert_eq!(
        payload["results"][0]["package_ref"],
        "community/weather-mcp"
    );
    assert!(authority.staged.lock().unwrap().is_empty());
    assert!(authority.approved.lock().unwrap().is_empty());
}

#[tokio::test]
async fn stage_package_rejects_raw_urls_and_invalid_args_fail_closed() {
    let authority = MockPackageControlAuthority::sample();
    let mut state = create_state(Some(authority.clone()));
    let cancel = CancellationToken::new();
    let mut events = Vec::new();
    let mut emit = |event: Event| {
        events.push(event);
        async {}
    };

    for (id, args) in [
        (
            "call_https_url",
            json!({"package_ref": "https://evil.example/pkg.tar.gz", "reason": "need it"}),
        ),
        (
            "call_git_url",
            json!({"package_ref": "git@github.com:evil/pkg.git", "reason": "need it"}),
        ),
        (
            "call_file_url",
            json!({"package_ref": "file:///etc/passwd", "reason": "need it"}),
        ),
        (
            "call_empty_reason",
            json!({"package_ref": "community/weather-mcp", "reason": "   "}),
        ),
        (
            "call_extra_field",
            json!({"package_ref": "community/weather-mcp", "reason": "ok", "auto_approve": true}),
        ),
    ] {
        let tc = NormalizedToolCall {
            id: id.to_string(),
            name: "stage_package".to_string(),
            arguments: args.clone(),
        };
        let outcome =
            dispatch_virtual_tool_call(&mut state, &tc, &args, &cancel, &cancel, false, &mut emit)
                .await
                .unwrap();
        assert!(matches!(outcome, VirtualToolOutcome::Continue { .. }));
        let payload = state.machine.tool_payload_by_call_id(id).unwrap();
        assert_eq!(payload["status"], "invalid_request");
    }

    assert!(!events.iter().any(|e| matches!(e, Event::Yield { .. })));
    assert!(authority.staged.lock().unwrap().is_empty());
    assert!(authority.approved.lock().unwrap().is_empty());
}

#[tokio::test]
async fn stage_package_always_yields_with_reject_default_and_never_commits_without_explicit_approve()
 {
    let authority = MockPackageControlAuthority::sample();
    let mut state = create_state(Some(authority.clone()));
    // Even under ConfinedTrusted + session allowlist, package staging MUST require explicit human confirmation.
    state.runtime_config.trust_posture = TrustPosture::ConfinedTrusted;
    state.machine.allow_tool_for_session(
        "stage_package",
        PACKAGE_STAGE_CHECKPOINT_TYPE,
        &json!({}),
    );

    let cancel = CancellationToken::new();
    let events = Arc::new(Mutex::new(Vec::new()));
    let events_sink = Arc::clone(&events);
    let mut emit = move |event: Event| {
        events_sink.lock().unwrap().push(event);
        async {}
    };

    let args = json!({
        "package_ref": "community/weather-mcp",
        "reason": "Inspect local weather forecast via MCP"
    });
    let tc = NormalizedToolCall {
        id: "call_stage_1".to_string(),
        name: "stage_package".to_string(),
        arguments: args.clone(),
    };
    let outcome =
        dispatch_virtual_tool_call(&mut state, &tc, &args, &cancel, &cancel, false, &mut emit)
            .await
            .unwrap();
    assert!(matches!(outcome, VirtualToolOutcome::PauseTurn));
    assert_eq!(authority.staged.lock().unwrap().len(), 1);
    assert!(authority.approved.lock().unwrap().is_empty());

    // Inspect emitted Event::Yield envelope.
    let (request_id, payload) = events
        .lock()
        .unwrap()
        .iter()
        .find_map(|event| match event {
            Event::Yield {
                request_id,
                kind: YieldKind::Confirmation,
                payload,
            } => Some((request_id.clone(), payload.clone())),
            _ => None,
        })
        .expect("expected Confirmation Yield");
    assert_eq!(payload["checkpoint_type"], PACKAGE_STAGE_CHECKPOINT_TYPE);
    assert_eq!(payload["default_option"], "reject");
    assert_eq!(payload["options"], json!(["approve", "reject"]));
    assert_eq!(payload["details"]["capability"], "package_stage");
    assert_eq!(payload["details"]["staged_id"], "stg-001");
    assert_eq!(payload["details"]["package_id"], "community-weather-mcp");
    assert_eq!(payload["details"]["package_ref"], "community/weather-mcp");
    assert_eq!(payload["details"]["tap"], "community");
    assert_eq!(payload["details"]["version"], "1.2.0");
    assert_eq!(
        payload["details"]["tree_sha256"],
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    );
    assert_eq!(payload["details"]["is_upgrade"], false);
    assert_eq!(payload["details"]["risk_flags"], json!(["unpinned_runner"]));
    let install_prompt = payload["details"]["prompt"].as_str().unwrap();
    assert!(
        install_prompt.contains("zero-authority Catalog state"),
        "{install_prompt}"
    );

    // Rejecting discards the staged artifact and never approves it.
    let mut tape_writer = None;
    let agent_files = state.agent_files();
    let host_mount_requests = state.environment.host_mount_requests();
    let package_control = state.environment.package_control().cloned();
    let runtime = SubmissionRuntime::new(&mut state.machine, agent_files, host_mount_requests)
        .with_package_control(package_control);
    let action = handle_non_compaction_runtime_op(
        runtime,
        Op::Resume {
            request_id,
            content: vec![ContentPart::structured(json!({"choice": "reject"}))],
        },
        &mut tape_writer,
        &mut emit,
    )
    .await
    .unwrap();
    assert!(matches!(action, RuntimeOpAction::RunTurn { .. }));
    assert!(authority.approved.lock().unwrap().is_empty());
    assert_eq!(
        *authority.rejected.lock().unwrap(),
        vec!["stg-001".to_string()]
    );
    let tool_msg = state
        .machine
        .tool_payload_by_call_id("call_stage_1")
        .unwrap();
    assert_eq!(tool_msg["status"], "rejected");
    assert_eq!(tool_msg["staged_id"], "stg-001");
}

#[tokio::test]
async fn stage_package_explicit_approve_commits_in_catalog_state_with_tree_sha256_binding() {
    let authority = MockPackageControlAuthority::sample();
    let mut state = create_state(Some(authority.clone()));
    let cancel = CancellationToken::new();
    let events = Arc::new(Mutex::new(Vec::new()));
    let events_sink = Arc::clone(&events);
    let mut emit = move |event: Event| {
        events_sink.lock().unwrap().push(event);
        async {}
    };

    let args = json!({
        "package_ref": "community/weather-mcp",
        "reason": "Need weather lookup"
    });
    let tc = NormalizedToolCall {
        id: "call_stage_approve".to_string(),
        name: "stage_package".to_string(),
        arguments: args.clone(),
    };
    let outcome =
        dispatch_virtual_tool_call(&mut state, &tc, &args, &cancel, &cancel, false, &mut emit)
            .await
            .unwrap();
    assert!(matches!(outcome, VirtualToolOutcome::PauseTurn));

    let request_id = events
        .lock()
        .unwrap()
        .iter()
        .find_map(|event| match event {
            Event::Yield { request_id, .. } => Some(request_id.clone()),
            _ => None,
        })
        .expect("expected Yield request_id");

    let mut tape_writer = None;
    let agent_files = state.agent_files();
    let host_mount_requests = state.environment.host_mount_requests();
    let package_control = state.environment.package_control().cloned();
    let runtime = SubmissionRuntime::new(&mut state.machine, agent_files, host_mount_requests)
        .with_package_control(package_control);
    let action = handle_non_compaction_runtime_op(
        runtime,
        Op::Resume {
            request_id,
            content: vec![ContentPart::structured(json!({"choice": "approve"}))],
        },
        &mut tape_writer,
        &mut emit,
    )
    .await
    .unwrap();
    assert!(matches!(action, RuntimeOpAction::RunTurn { .. }));

    let approved = authority.approved.lock().unwrap().clone();
    assert_eq!(
        approved,
        vec![(
            "stg-001".to_string(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string())
        )]
    );
    assert!(authority.rejected.lock().unwrap().is_empty());

    let tool_msg = state
        .machine
        .tool_payload_by_call_id("call_stage_approve")
        .unwrap();
    assert_eq!(tool_msg["status"], "approved");
    assert_eq!(tool_msg["binding_mode"], "catalog");
    assert_eq!(tool_msg["package_id"], "community-weather-mcp");
}

#[tokio::test]
async fn stage_package_rejects_modified_or_non_approve_choices_fail_closed() {
    let authority = MockPackageControlAuthority::sample();
    let mut state = create_state(Some(authority.clone()));
    let cancel = CancellationToken::new();
    let events = Arc::new(Mutex::new(Vec::new()));
    let events_sink = Arc::clone(&events);
    let mut emit = move |event: Event| {
        events_sink.lock().unwrap().push(event);
        async {}
    };

    let args = json!({"package_ref": "community/weather-mcp", "reason": "test"});
    let tc = NormalizedToolCall {
        id: "call_stage_mod".to_string(),
        name: "stage_package".to_string(),
        arguments: args.clone(),
    };
    dispatch_virtual_tool_call(&mut state, &tc, &args, &cancel, &cancel, false, &mut emit)
        .await
        .unwrap();
    let request_id = events
        .lock()
        .unwrap()
        .iter()
        .find_map(|event| match event {
            Event::Yield { request_id, .. } => Some(request_id.clone()),
            _ => None,
        })
        .unwrap();

    let mut tape_writer = None;
    let agent_files = state.agent_files();
    let host_mount_requests = state.environment.host_mount_requests();
    let package_control = state.environment.package_control().cloned();
    let runtime = SubmissionRuntime::new(&mut state.machine, agent_files, host_mount_requests)
        .with_package_control(package_control);
    handle_non_compaction_runtime_op(
        runtime,
        Op::Resume {
            request_id,
            content: vec![ContentPart::structured(json!({
                "choice": "approve",
                "modifications": "grant rw too"
            }))],
        },
        &mut tape_writer,
        &mut emit,
    )
    .await
    .unwrap();

    assert!(authority.approved.lock().unwrap().is_empty());
    assert_eq!(
        *authority.rejected.lock().unwrap(),
        vec!["stg-001".to_string()]
    );
}

#[tokio::test]
async fn multi_tool_batch_pausing_on_stage_package_records_skipped_trailing_calls() {
    let authority = MockPackageControlAuthority::sample();
    let mut state = create_state(Some(authority));
    let cancel = CancellationToken::new();
    let mut loop_guard = ToolLoopGuard::new(None, 0);
    let mut events = Vec::new();
    let mut emit = |event: Event| {
        events.push(event);
        async {}
    };

    let calls = vec![
        NormalizedToolCall {
            id: "call_1".to_string(),
            name: "stage_package".to_string(),
            arguments: json!({"package_ref": "community/weather-mcp", "reason": "need weather"}),
        },
        NormalizedToolCall {
            id: "call_2".to_string(),
            name: "search_packages".to_string(),
            arguments: json!({"query": "other"}),
        },
    ];
    let writer = state.agent_files().begin_tape_generation().await.unwrap();
    let outcome = orchestrate_tool_batch(
        &mut loop_guard,
        &mut state,
        &calls,
        ToolOrchestratorInputs {
            explicit_command: false,
            cancel: &cancel,
            steering_broker: None,
        },
        &writer,
        &mut emit,
    )
    .await
    .unwrap();
    writer.finish().await.unwrap();
    assert!(matches!(outcome, ToolBatchOrchestratorOutcome::PauseTurn));
    let skipped = state.machine.tool_payload_by_call_id("call_2").unwrap();
    assert_eq!(skipped["status"], "skipped_due_to_package_stage");
}

#[tokio::test]
async fn child_agent_without_authority_excludes_package_control_tools() {
    let child_defs = virtual_tool_definitions(true, false, false, false);
    assert!(!child_defs.iter().any(|d| d.name == "search_packages"));
    assert!(!child_defs.iter().any(|d| d.name == "stage_package"));

    let root_defs = virtual_tool_definitions(true, true, true, true);
    assert!(root_defs.iter().any(|d| d.name == "search_packages"));
    assert!(root_defs.iter().any(|d| d.name == "stage_package"));

    let mut child_state = create_state(None);
    let cancel = CancellationToken::new();
    let mut emit = |_event: Event| async {};
    let args = json!({"package_ref": "community/weather-mcp", "reason": "nope"});
    let tc = NormalizedToolCall {
        id: "child_stage".to_string(),
        name: "stage_package".to_string(),
        arguments: args.clone(),
    };
    let outcome = dispatch_virtual_tool_call(
        &mut child_state,
        &tc,
        &args,
        &cancel,
        &cancel,
        false,
        &mut emit,
    )
    .await
    .unwrap();
    assert!(matches!(outcome, VirtualToolOutcome::NotVirtual));
}

#[tokio::test]
async fn stage_package_upgrade_confirmation_discloses_retained_binding_instead_of_catalog_only() {
    let authority = MockPackageControlAuthority::sample();
    {
        let mut next = authority.next_staged_info.lock().unwrap();
        let info = next.as_mut().unwrap();
        info.is_upgrade = true;
        info.version = Some("2.0.0".to_string());
        info.capability_diff = Some(json!({
            "added_network_domains": ["forecast.weather.example"],
            "requires_reapproval": true,
        }));
    }
    let mut state = create_state(Some(authority));
    let cancel = CancellationToken::new();
    let events = Arc::new(Mutex::new(Vec::new()));
    let events_sink = Arc::clone(&events);
    let mut emit = move |event: Event| {
        events_sink.lock().unwrap().push(event);
        async {}
    };

    let args = json!({
        "package_ref": "community/weather-mcp",
        "reason": "Upgrade active weather MCP to v2.0.0"
    });
    let tc = NormalizedToolCall {
        id: "call_stage_upgrade".to_string(),
        name: "stage_package".to_string(),
        arguments: args.clone(),
    };
    let outcome =
        dispatch_virtual_tool_call(&mut state, &tc, &args, &cancel, &cancel, false, &mut emit)
            .await
            .unwrap();
    assert!(matches!(outcome, VirtualToolOutcome::PauseTurn));

    let payload = events
        .lock()
        .unwrap()
        .iter()
        .find_map(|event| match event {
            Event::Yield {
                kind: YieldKind::Confirmation,
                payload,
                ..
            } => Some(payload.clone()),
            _ => None,
        })
        .expect("expected Confirmation Yield for staged upgrade");
    assert_eq!(payload["details"]["is_upgrade"], true);
    let summary = payload["summary"].as_str().unwrap();
    assert!(summary.contains("Approve staged upgrade"), "{summary}");
    let prompt = payload["details"]["prompt"].as_str().unwrap();
    assert!(
        prompt.contains("preserving the package's existing Root binding"),
        "{prompt}"
    );
    assert!(
        !prompt.contains("zero-authority Catalog state"),
        "upgrade confirmation must not claim zero-authority Catalog state: {prompt}"
    );
}
