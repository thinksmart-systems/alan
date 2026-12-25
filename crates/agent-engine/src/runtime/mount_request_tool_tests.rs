use super::*;

#[test]
fn request_mount_schema_accepts_only_logical_intent() {
    let definition = request_mount_tool_definition();
    assert_eq!(definition.name, "request_mount");
    assert_eq!(definition.parameters["type"], "object");
    assert_eq!(definition.parameters["additionalProperties"], false);
    assert!(
        definition.parameters["properties"]
            .get("host_path")
            .is_none()
    );
    assert_eq!(
        definition.parameters["properties"]["label"]["type"],
        "string"
    );
    assert_eq!(
        definition.parameters["required"],
        json!(["namespace_path", "access", "reason"])
    );
}

#[test]
fn parse_mount_request_normalizes_logical_document() {
    let request = parse_mount_request(&json!({
        "namespace_path": "/mnt/project",
        "access": "read_only",
        "reason": "  Read project docs  ",
        "label": "  Project  "
    }))
    .expect("valid logical mount request");

    assert_eq!(request.namespace_path, "/mnt/project");
    assert_eq!(request.access, MountRequestAccess::ReadOnly);
    assert_eq!(request.reason, "Read project docs");
    assert_eq!(request.label.as_deref(), Some("Project"));
    assert_eq!(
        request.payload(),
        json!({
            "namespace_path": "/mnt/project",
            "access": "read_only",
            "reason": "Read project docs",
            "label": "Project"
        })
    );
}

#[test]
fn parse_mount_request_rejects_invalid_or_host_owned_fields() {
    let cases = [
        (
            json!({
                "namespace_path": "/proc/project",
                "access": "read_only",
                "reason": "Read docs"
            }),
            "namespace_path",
        ),
        (
            json!({
                "namespace_path": "/mnt/../project",
                "access": "read_only",
                "reason": "Read docs"
            }),
            "namespace_path",
        ),
        (
            json!({
                "namespace_path": "/mnt/llm",
                "access": "read_only",
                "reason": "Read docs"
            }),
            "namespace_path",
        ),
        (
            json!({
                "namespace_path": "/mnt/host-mount",
                "access": "read_only",
                "reason": "Read docs"
            }),
            "namespace_path",
        ),
        (
            json!({
                "namespace_path": "/mnt/project",
                "access": "admin",
                "reason": "Read docs"
            }),
            "access",
        ),
        (
            json!({
                "namespace_path": "/mnt/project",
                "access": "read_only",
                "reason": "   "
            }),
            "reason",
        ),
        (
            json!({
                "namespace_path": "/mnt/project",
                "access": "read_only",
                "reason": "Read docs",
                "label": "   "
            }),
            "label",
        ),
        (
            json!({
                "namespace_path": "/mnt/project",
                "host_path": "/Users/example/project",
                "access": "read_only",
                "reason": "Read docs"
            }),
            "unsupported fields",
        ),
    ];

    for (arguments, expected) in cases {
        let error = parse_mount_request(&arguments).expect_err("request must be rejected");
        assert!(error.contains(expected), "expected {expected} in {error}");
    }
}

#[test]
fn durable_mount_request_arguments_keep_only_valid_logical_values() {
    let raw_host_path = "/Users/example/private-project";
    let rejected = durable_mount_request_arguments(&json!({
        "namespace_path": "/mnt/project",
        "host_path": raw_host_path,
        "access": "read_only",
        "reason": "Read docs"
    }));
    assert_eq!(rejected, json!({"invalid_request": true}));
    assert!(!rejected.to_string().contains(raw_host_path));

    let accepted = durable_mount_request_arguments(&json!({
        "namespace_path": "/mnt/project",
        "access": "read_only",
        "reason": "  Read docs  "
    }));
    assert_eq!(
        accepted,
        json!({
            "namespace_path": "/mnt/project",
            "access": "read_only",
            "reason": "Read docs",
            "label": null
        })
    );
}

#[tokio::test]
async fn policy_allow_commits_one_service_request_and_yields_authorization_wait() {
    let mut state = create_test_transition_state();
    state.runtime_config.policy_engine = crate::policy::PolicyEngine::allow_all();
    let tool_call = NormalizedToolCall {
        id: "call_mount".to_string(),
        name: "request_mount".to_string(),
        arguments: json!({
            "namespace_path": "/mnt/project",
            "access": "read_write",
            "reason": "Need to edit project files",
            "label": "Project"
        }),
    };
    let mut events = Vec::new();
    let mut emit = |event: Event| {
        events.push(event);
        async {}
    };

    let outcome = dispatch_virtual_tool_call_for_test(&mut state, &tool_call, &mut emit)
        .await
        .unwrap();
    assert!(matches!(outcome, VirtualToolOutcome::PauseTurn));

    let pending = state
        .machine
        .pending_host_mount("request-1")
        .expect("Machine owns the opaque service wait");
    assert_eq!(pending.tool_call_id, "call_mount");
    assert_eq!(pending.namespace_path, "/mnt/project");
    assert_eq!(pending.request_events_offset, 0);
    assert!(state.machine.pending_confirmation().is_none());

    let shell = Shell::new(state.environment.root_transport());
    let request: serde_json::Value = serde_json::from_slice(
        &shell
            .cat("/mnt/host-mount/requests/request-1/request")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(request, tool_call.arguments);
    assert_eq!(
        shell
            .cat("/mnt/host-mount/requests/request-1/status")
            .await
            .unwrap(),
        b"pending\n"
    );
    assert!(events.iter().any(|event| matches!(
        event,
        Event::Yield { request_id, kind: alan_agent_protocol::YieldKind::Custom(kind), payload }
            if request_id == "request-1"
                && kind == "authorization_wait"
                && payload["details"]["request_reference"] == "request-1"
                && !payload.to_string().contains("host_path")
    )));
}

#[tokio::test]
async fn raw_host_path_is_rejected_without_service_request_or_yield() {
    let mut state = create_test_transition_state();
    let tool_call = NormalizedToolCall {
        id: "call_mount".to_string(),
        name: "request_mount".to_string(),
        arguments: json!({
            "namespace_path": "/mnt/project",
            "host_path": "/Users/example/project",
            "access": "read_only",
            "reason": "Need files"
        }),
    };
    let mut events = Vec::new();
    let mut emit = |event: Event| {
        events.push(event);
        async {}
    };

    let outcome = dispatch_virtual_tool_call_for_test(&mut state, &tool_call, &mut emit)
        .await
        .unwrap();
    assert!(matches!(
        outcome,
        VirtualToolOutcome::Continue {
            refresh_context: true
        }
    ));
    assert!(!state.machine.has_pending_interaction());
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::Yield { .. }))
    );
    let shell = Shell::new(state.environment.root_transport());
    assert_eq!(
        shell.ls("/mnt/host-mount/requests").await.unwrap(),
        vec!["clone".to_string()]
    );
    let result = tool_result_text_for_call(&state, "call_mount");
    assert!(!result.contains("/Users/example/project"));
    assert!(!result.contains("host_path"));
}

#[tokio::test]
async fn policy_deny_does_not_create_service_request() {
    let mut state = create_test_transition_state();
    state.runtime_config.policy_engine = crate::policy::PolicyEngine::deny_all();
    let tool_call = NormalizedToolCall {
        id: "call_mount".to_string(),
        name: "request_mount".to_string(),
        arguments: json!({
            "namespace_path": "/mnt/project",
            "access": "read_only",
            "reason": "Need files"
        }),
    };
    let mut events = Vec::new();
    let mut emit = |event: Event| {
        events.push(event);
        async {}
    };

    let outcome = dispatch_virtual_tool_call_for_test(&mut state, &tool_call, &mut emit)
        .await
        .unwrap();
    assert!(matches!(
        outcome,
        VirtualToolOutcome::Continue {
            refresh_context: false
        }
    ));
    assert!(!state.machine.has_pending_interaction());
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::Yield { .. }))
    );
    let shell = Shell::new(state.environment.root_transport());
    assert_eq!(
        shell.ls("/mnt/host-mount/requests").await.unwrap(),
        vec!["clone".to_string()]
    );
}

#[test]
fn parse_mount_request_accepts_catalog_repo_targets_and_rejects_catalog_index_paths() {
    for valid in [
        "/mnt/catalog/repos/developer-alpha",
        "/mnt/catalog/repos/developer-alpha/src",
        "/mnt/workstation/Developer/alpha",
    ] {
        let parsed = parse_mount_request(&json!({
            "namespace_path": valid,
            "access": "read_only",
            "reason": "Inspect sibling repo"
        }))
        .expect("logical catalog/workstation target should parse");
        assert_eq!(parsed.namespace_path, valid);
    }

    for invalid in [
        "/mnt/catalog",
        "/mnt/catalog/repos",
        "/mnt/catalog/summary.json",
        "/mnt/catalog/fileservers.json",
        "/mnt/catalog/repos/developer-alpha/../beta",
    ] {
        assert!(
            parse_mount_request(&json!({
                "namespace_path": invalid,
                "access": "read_only",
                "reason": "Inspect sibling repo"
            }))
            .is_err(),
            "reserved or invalid catalog path {invalid} must be rejected"
        );
    }
}

#[tokio::test]
async fn jit_ro_lease_settles_immediately_without_human_yield() {
    let mut state = create_test_transition_state();
    state.runtime_config.policy_engine = crate::policy::PolicyEngine::allow_all();
    let agentfs = Arc::new(AgentFs::new());
    let mut namespace = Namespace::new();
    namespace.mount(
        "/agent/1",
        InProcessTransport::new(agentfs),
        Access::ReadWrite,
    );
    namespace.mount(
        "/mnt/host-mount",
        InProcessTransport::new(
            crate::runtime::test_host_mount::TestHostMountFs::with_jit_ro_lease(
                "/mnt/catalog/repos/developer-alpha",
                "/mnt/workstation/Developer/alpha",
            ),
        ),
        Access::ReadWrite,
    );
    let root = InProcessTransport::new(Arc::new(MountFs::new(namespace)));
    state.environment =
        NamespaceRuntimeEnvironment::new(root, "/agent/1", "default").with_namespace_cwd("/");

    let tool_call = NormalizedToolCall {
        id: "call_jit_lease".to_string(),
        name: "request_mount".to_string(),
        arguments: json!({
            "namespace_path": "/mnt/catalog/repos/developer-alpha",
            "access": "read_only",
            "reason": "Inspect sibling repository types",
            "label": "alpha"
        }),
    };
    let mut events = Vec::new();
    let mut emit = |event: Event| {
        events.push(event);
        async {}
    };

    let outcome = dispatch_virtual_tool_call_for_test(&mut state, &tool_call, &mut emit)
        .await
        .unwrap();
    assert!(matches!(
        outcome,
        VirtualToolOutcome::Continue {
            refresh_context: true
        }
    ));
    assert!(!state.machine.has_pending_interaction());
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::Yield { .. })),
        "eligible JIT RO Lease must not emit a human Yield"
    );
    let result: serde_json::Value =
        serde_json::from_str(&tool_result_text_for_call(&state, "call_jit_lease")).unwrap();
    assert_eq!(result["status"], "approved");
    assert_eq!(result["approved"], true);
    assert_eq!(result["grant_reference"], "request-1");
    assert_eq!(result["provenance"], "jit-ro-lease");
    assert_eq!(result["namespace_path"], "/mnt/workstation/Developer/alpha");
    assert_eq!(
        result["requested_target"],
        "/mnt/catalog/repos/developer-alpha"
    );
    assert_eq!(result["access"], "read_only");
    assert!(!result.to_string().contains("host_path"));
}

#[test]
fn request_mount_rejects_all_canonical_reserved_namespace_roots() {
    for root in [
        "catalog",
        "connections",
        "desktop",
        "host-mount",
        "llm",
        "mem",
        "metrics",
        "package",
        "route",
        "service-manager",
        "term",
        "work",
    ] {
        for candidate in [format!("/mnt/{root}"), format!("/mnt/{root}/sub")] {
            let err = parse_mount_request(&json!({
                "namespace_path": candidate,
                "access": "read_only",
                "reason": "reserved root contract check"
            }))
            .unwrap_err();
            assert!(
                err.contains("reserved mount root"),
                "expected reserved root rejection for {candidate}, got: {err}"
            );
        }
    }
    // Logical `/mnt/catalog/repos/<id>` remains allowed for JIT workstation resolution.
    assert!(
        parse_mount_request(&json!({
            "namespace_path": "/mnt/catalog/repos/demo",
            "access": "read_only",
            "reason": "sibling repo lookup"
        }))
        .is_ok()
    );
}
