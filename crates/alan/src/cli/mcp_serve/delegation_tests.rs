use alan_agent_engine::tools::ToolRegistry;
use alan_agent_engine::{AgentProcessConfig, LlmClient, TrustPosture};
use alan_llm::MockLlmProvider;
use alan_os_host::{AlanOsHost, HostBootConfig, HostEndpointPaths};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::McpRegistry;
use super::tools::dispatch_tool_call;

pub(super) async fn grant(path: &std::path::Path) {
    let paths = HostEndpointPaths::from_runtime_dir(path).unwrap();
    let owner = alan_os_host::LocalAttachment::new(paths)
        .connect()
        .await
        .unwrap();
    let shell = alan_shell::Shell::new(owner.root);
    let grant =
        String::from_utf8(shell.cat("/agent/root/machine/delegation").await.unwrap()).unwrap();
    let rev = grant.strip_prefix("waiting ").unwrap();
    shell
        .write("/agent/root/machine/ctl", format!("grant {rev}").as_bytes())
        .await
        .unwrap();
}

#[tokio::test]
async fn automation_view_allows_bounded_control_verbs_and_blocks_trust_widening() {
    let runtime = tempfile::tempdir_in("/tmp").unwrap();
    let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).unwrap();
    let config = HostBootConfig::ephemeral(
        AgentProcessConfig {
            trust_posture: TrustPosture::ConfinedTrusted,
            ..Default::default()
        },
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    );
    let host = AlanOsHost::boot(config, paths).await.unwrap();
    let (automation, _conn) = host.initial_automation().await.unwrap();
    let (stop_tx, stop_rx) = oneshot::channel();
    let server_task = tokio::spawn(async move {
        host.serve_until(async move {
            let _ = stop_rx.await;
        })
        .await
    });

    let registry = McpRegistry::new();
    registry
        .insert_test_instance(
            "auto-1",
            runtime.path().to_path_buf(),
            alan_shell::Shell::new(automation),
            Some(TrustPosture::ConfinedTrusted),
        )
        .await;
    let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);

    let report = dispatch_tool_call(
        &registry,
        "alan_control",
        json!({"instance_id":"auto-1","verb":"progress","args":{"text":"Verified both clients"}}),
        cancel_rx.clone(),
    )
    .await;
    let result: Value =
        serde_json::from_str(report["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(result["ok"], true, "{result}");

    let cases = [
        ("compact", None),
        ("interrupt", None),
        ("clear_queue", None),
        ("continue_queue", None),
        ("reset_session", None),
        ("rollback", Some(json!({ "turns": 1 }))),
        (
            "rollback_if_current",
            Some(json!({ "checkpoint": format!("sha256:{}", "0".repeat(64)), "turns": 1 })),
        ),
        ("select_model", Some(json!({ "model": "gpt-5.4" }))),
        ("set_project_cwd", Some(json!({ "path": "/mnt/grants/wt" }))),
        ("set_trust_posture", Some(json!({ "posture": "governed" }))),
    ];
    for (verb, args) in cases {
        let mut req = json!({ "instance_id": "auto-1", "verb": verb });
        if let Some(a) = args {
            req["args"] = a;
        }
        let res = dispatch_tool_call(&registry, "alan_control", req, cancel_rx.clone()).await;
        let payload: Value =
            serde_json::from_str(res["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_ne!(
            payload["error_code"], "PERMISSION_DENIED",
            "verb `{verb}` was unexpectedly rejected by automation delegation: {payload}"
        );
    }

    // Widening / non-governed trust-posture stays blocked fail-closed by delegation::allowed_command.
    let widen = dispatch_tool_call(
        &registry,
        "alan_control",
        json!({ "instance_id": "auto-1", "verb": "set_trust_posture", "args": { "posture": "confined-trusted" } }),
        cancel_rx,
    )
    .await;
    assert_eq!(widen["isError"], true);
    let widen_payload: Value =
        serde_json::from_str(widen["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(widen_payload["error_code"], "PERMISSION_DENIED");

    registry.shutdown_all().await;
    let _ = stop_tx.send(());
    let _ = server_task.await;
}
