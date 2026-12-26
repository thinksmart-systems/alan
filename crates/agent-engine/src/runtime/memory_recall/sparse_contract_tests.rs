use std::fs;
use std::path::PathBuf;

use alan_llm::{GenerationResponse, ReasoningEffort};
use serde_json::Value;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

use super::{
    RecallCandidate, build_memory_routing_request, build_sparse_generation_routing_request,
    decode_sparse_generation_routing_response, resolve_turn_recall_bundle,
};
use crate::config::{MemoryConfig, MemoryRoutingMode};
use crate::runtime::transition::{NamespaceDecisionConnection, NamespaceOperationCleanup};
use crate::tape::ContentPart;

fn unbound_system1() -> NamespaceDecisionConnection {
    let ns = alan_kernel::Namespace::new();
    let root = alan_ap::InProcessTransport::new(std::sync::Arc::new(alan_kernel::MountFs::new(ns)));
    NamespaceDecisionConnection::from_role(root, "system1", NamespaceOperationCleanup::default())
}

#[test]
fn sparse_routing_request_satisfies_openai_strict_and_anthropic_output_config_contracts() {
    fn assert_strict_schema_tree(node: &Value) {
        if let Some(obj) = node.as_object() {
            for forbidden in [
                "maxItems",
                "minItems",
                "minimum",
                "maximum",
                "exclusiveMinimum",
                "exclusiveMaximum",
                "multipleOf",
            ] {
                assert!(
                    !obj.contains_key(forbidden),
                    "unsupported structured-output keyword `{forbidden}` in schema: {node}"
                );
            }
            if obj.get("type").and_then(Value::as_str) == Some("object") {
                assert_eq!(obj.get("additionalProperties"), Some(&Value::Bool(false)));
                let props = obj["properties"].as_object().expect("properties");
                let req = obj["required"].as_array().expect("required");
                for key in props.keys() {
                    assert!(req.iter().any(|v| v.as_str() == Some(key.as_str())));
                }
            }
            obj.values().for_each(assert_strict_schema_tree);
        } else if let Some(arr) = node.as_array() {
            arr.iter().for_each(assert_strict_schema_tree);
        }
    }

    let candidates = vec![RecallCandidate {
        id: "c0".into(),
        full_path: PathBuf::from("/memory/topics/rust.md"),
        relative_path: "topics/rust.md".into(),
        kind: "topic",
        bm25_rank: Some(0),
        recency: 100,
        preview: "Use cargo fmt and clippy".into(),
    }];
    let decision = build_memory_routing_request("fix cargo build", &candidates, &[]);
    let gen_req = build_sparse_generation_routing_request(&decision).expect("build sparse request");
    assert!(gen_req.tools.is_empty());
    assert_eq!(gen_req.reasoning.effort, Some(ReasoningEffort::Low));
    assert_eq!(gen_req.max_tokens, Some(2048));
    let schema = gen_req.response_schema.as_ref().expect("response_schema");
    assert_eq!(schema["type"], "object");
    assert_strict_schema_tree(schema);

    // Rust decoder enforces score bounds even without schema minimum/maximum.
    let bad = GenerationResponse {
        content: r#"{"selected":[{"id":"c0","score":1.5}]}"#.into(),
        thinking: None,
        thinking_signature: None,
        redacted_thinking: Vec::new(),
        tool_calls: Vec::new(),
        usage: None,
        finish_reason: Some("stop".into()),
        provider_response_id: None,
        provider_response_status: None,
        warnings: Vec::new(),
    };
    assert!(decode_sparse_generation_routing_response("openai", "gpt-5", &decision, bad).is_err());
}

#[tokio::test]
async fn active_mode_skips_baseline_bundle_while_shadow_preserves_it() {
    let temp = TempDir::new().unwrap();
    let memory_dir = temp.path().join("memory-store");
    crate::prompts::ensure_memory_store_layout_at(&memory_dir).unwrap();
    fs::write(
        memory_dir.join("topics/deploy.md"),
        "# Deploy\nUse staging cluster before production.\n",
    )
    .unwrap();
    let user_input = [ContentPart::text("Check staging deploy steps")];
    let cancel = CancellationToken::new();
    let unbound = unbound_system1();

    let shadow_cfg = MemoryConfig {
        enabled: true,
        store_dir: Some(memory_dir.clone()),
        routing_mode: MemoryRoutingMode::Shadow,
        ..Default::default()
    };
    let (shadow_bundle, _) = resolve_turn_recall_bundle(
        &shadow_cfg,
        Some(&user_input),
        &[],
        None,
        None,
        Some(&unbound),
        &cancel,
    )
    .await;
    assert!(
        shadow_bundle
            .as_deref()
            .is_some_and(|b| b.contains("staging cluster"))
    );

    let active_cfg = MemoryConfig {
        enabled: true,
        store_dir: Some(memory_dir),
        routing_mode: MemoryRoutingMode::Active,
        ..Default::default()
    };
    let (active_bundle, active_event) = resolve_turn_recall_bundle(
        &active_cfg,
        Some(&user_input),
        &[],
        None,
        None,
        Some(&unbound),
        &cancel,
    )
    .await;
    assert!(active_bundle.is_none());
    assert_eq!(
        active_event
            .as_ref()
            .and_then(|v| v["fallback_reason"].as_str()),
        Some("system1_unbound")
    );
}
