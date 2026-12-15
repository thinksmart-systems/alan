#[tokio::test]
async fn mcp_file_approval_is_process_local_single_use_and_revalidates() {
    use crate::runtime::{HookDecision, ToolPolicyHook, mcp::McpEffect};
    struct Policy(bool);
    impl ToolPolicyHook for Policy {
        fn evaluate(
            &self,
            name: &str,
            arguments: &Value,
            capability: ToolCapability,
        ) -> HookDecision {
            assert_eq!(name, "mcp_demo_query");
            assert_eq!(arguments, &json!({"command":"cd .."}));
            assert_eq!(capability, ToolCapability::Network);
            if self.0 {
                HookDecision::Deny("disabled".into())
            } else {
                HookDecision::Escalate("check operation".into())
            }
        }
    }
    struct Effect {
        arguments: Value,
        calls: Arc<AtomicUsize>,
        checks: Arc<AtomicUsize>,
        revoked: bool,
    }
    #[async_trait::async_trait]
    impl McpEffect for Effect {
        fn server(&self) -> &str {
            "demo"
        }
        fn tool(&self) -> &str {
            "query"
        }
        fn arguments(&self) -> &Value {
            &self.arguments
        }
        fn capability(&self) -> ToolCapability {
            ToolCapability::Network
        }
        async fn validate(&self) -> anyhow::Result<()> {
            let attempts = self.checks.fetch_add(1, Ordering::SeqCst);
            anyhow::ensure!(!self.revoked || attempts == 0, "revoked");
            Ok(())
        }
        async fn dispatch(self: Box<Self>) -> anyhow::Result<bool> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        }
    }

    for choice in ["deny", "reject", "approve", "revoke"] {
        let (mut state, _) = create_namespace_test_state_and_shell_with_bin(false).await;
        state.runtime_config.tool_policy_hook = Some(Arc::new(Policy(choice == "deny")));
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let calls = Arc::new(AtomicUsize::new(0));
        let checks = Arc::new(AtomicUsize::new(0));
        let inbox = state.environment.mcp_inbox();
        inbox
            .submit(
                &tx,
                Box::new(Effect {
                    arguments: json!({"command":"cd .."}),
                    calls: calls.clone(),
                    checks: checks.clone(),
                    revoked: choice == "revoke",
                }),
            )
            .unwrap();
        let input = rx.recv().await.unwrap();
        assert!(!serde_json::to_string(&input).unwrap().contains("cd .."));
        let mut emit = |_: Event| async {};
        let cancel = CancellationToken::new();
        let (mut other, _) = create_namespace_test_state_and_shell().await;
        assert!(
            handle_submission_with_cancel(&mut other, input.clone(), &mut emit, &cancel)
                .await
                .is_err()
        );
        handle_submission_with_cancel(&mut state, input.clone(), &mut emit, &cancel)
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(checks.load(Ordering::SeqCst), 1);
        if choice != "deny" {
            let request_id = state
                .machine
                .pending_request_ids()
                .into_iter()
                .next()
                .expect("approval");
            assert!(
                inbox
                    .take(&input.id, "mcp_demo_query", &json!({"command":"other"}))
                    .is_err()
            );
            state.machine.finish_submission();
            let invalid = Submission::new(Op::Resume {
                request_id: request_id.clone(),
                content: vec![alan_agent_protocol::ContentPart::structured(
                    json!({"choice":"allow_session"}),
                )],
            });
            assert!(
                handle_submission_with_cancel(&mut state, invalid, &mut emit, &cancel)
                    .await
                    .is_err()
            );
            assert_eq!(calls.load(Ordering::SeqCst), 0);
            state.machine.finish_submission();
            let answer = if choice == "revoke" {
                "approve"
            } else {
                choice
            };
            let resumed = handle_submission_with_cancel(
                &mut state,
                Submission::new(Op::Resume {
                    request_id,
                    content: vec![alan_agent_protocol::ContentPart::structured(
                        json!({"choice":answer}),
                    )],
                }),
                &mut emit,
                &cancel,
            )
            .await;
            if choice == "revoke" {
                assert!(resumed.unwrap_err().to_string().contains("revoked"));
                assert!(
                    state.machine.tool_payload_by_call_id(&input.id).is_some(),
                    "failed approval replay must close the assistant tool call on the Tape"
                );
            } else {
                resumed.unwrap();
            }
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            usize::from(choice == "approve")
        );
        assert!(!state.machine.has_pending_interaction());
        assert!(
            inbox
                .take(&input.id, "mcp_demo_query", &json!({"command":"cd .."}))
                .is_err()
        );
        assert!(
            handle_submission_with_cancel(&mut state, input, &mut emit, &cancel)
                .await
                .is_err()
        );
    }
}
