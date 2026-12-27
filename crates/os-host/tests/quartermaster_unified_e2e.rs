#![cfg(unix)]
#![cfg_attr(test, allow(clippy::unwrap_used, reason = "test fixtures fail fast"))]

//! End-to-end Phase 1A verification across `alan-os-host`, `alan-service-manager`,
//! and `alan-agent-engine`:
//! - Mandatory `mcp2fs` projection (`read_only` discovery vs `read_write` HITE-governed `call`),
//!   with zero startup prompt tool/schema/manual-body injection.
//! - Concise `/mnt/catalog/packages.json` projection for enabled packages (`manuals`, `commands`,
//!   `services`) and `unpinned_runner` risk flagging.
//! - Full `/mnt/package` `aP` tree (`installed/<pkg>/{manifest.json,provenance.json,binding.json,
//!   status,man/...,ctl}`, `lock`, `events`) wired to Host `SecretStore` read-only `CredentialProbe`
//!   without ever exposing raw secret bytes.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use alan_agent_engine::runtime::{HookDecision, ToolPolicyHook};
use alan_agent_engine::{
    AgentProcessConfig, AgentRuntimeStoreBindings, LlmClient, ProjectStartupContext, ToolRegistry,
    bind_project_dir,
};
use alan_agent_protocol::ToolCapability;
use alan_ap::InProcessTransport;
use alan_llm::{GenerationRequest, GenerationResponse, LlmProvider, StreamChunk, TokenUsage};
use alan_os_host::SecretStore;
use alan_service_manager::{
    CATALOG_MOUNT_PATH, CatalogPackagesDocument, CatalogServicesDocument, CatalogSummary,
    FileserverMountAccess, PackageCommand, PackageManifestDoc, PackageRiskFlag, PackageService,
    PackageSnapshot, PackageStatusDoc, ProcessLaunchContext, RootActivationOptions,
    RootBindingMode, RootPackageBinding, ServiceManager, ServiceManagerConfig,
};
use alan_shell::Shell;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

const SCHEMA_SENTINEL: &str = "SCHEMA_SENTINEL_MUST_NOT_BE_IN_PROMPT";
const MANUAL_BODY_SENTINEL: &str = "MANUAL_BODY_SENTINEL_MUST_NOT_BE_IN_PROMPT";

#[derive(Default)]
struct MockMcpState {
    connections: AtomicU32,
    calls: AtomicU32,
}

impl MockMcpState {
    async fn serve(self: &Arc<Self>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let state = Arc::clone(self);
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let mut stream = BufReader::new(socket);
                let mut content_len = 0usize;
                loop {
                    let mut line = String::new();
                    if stream.read_line(&mut line).await.unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; content_len];
                if stream.read_exact(&mut body).await.is_err() {
                    continue;
                }
                let req: Value = serde_json::from_slice(&body).unwrap();
                let res = state.respond(&req);
                let payload = json!({"jsonrpc": "2.0", "id": req["id"], "result": res}).to_string();
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    payload.len(),
                    payload
                );
                let _ = stream.write_all(reply.as_bytes()).await;
            }
        });
        url
    }

    fn respond(&self, req: &Value) -> Value {
        match req["method"].as_str().unwrap_or("") {
            "initialize" => {
                self.connections.fetch_add(1, Ordering::Relaxed);
                json!({"protocolVersion": "2025-03-26", "capabilities": {"tools": {}}})
            }
            "notifications/initialized" => json!({}),
            "tools/list" => json!({
                "tools": [{
                    "name": "lookup_doc",
                    "description": SCHEMA_SENTINEL,
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "topic": { "type": "string", "description": SCHEMA_SENTINEL }
                        },
                        "required": ["topic"]
                    }
                }]
            }),
            "tools/call" => {
                self.calls.fetch_add(1, Ordering::Relaxed);
                json!({"content": [{"type": "text", "text": "doc-result-ok"}]})
            }
            _ => json!({}),
        }
    }
}

#[derive(Clone, Default)]
struct CapturingLlmProvider {
    requests: Arc<Mutex<Vec<GenerationRequest>>>,
}

#[async_trait::async_trait]
impl LlmProvider for CapturingLlmProvider {
    async fn generate(&mut self, request: GenerationRequest) -> anyhow::Result<GenerationResponse> {
        self.requests.lock().unwrap().push(request);
        Ok(GenerationResponse {
            content: "ok".to_string(),
            thinking: None,
            thinking_signature: None,
            redacted_thinking: Vec::new(),
            tool_calls: Vec::new(),
            usage: Some(TokenUsage {
                prompt_tokens: 10,
                cached_prompt_tokens: None,
                cache_creation_tokens: None,
                completion_tokens: 2,
                total_tokens: 12,
                reasoning_tokens: None,
                cost_usd: None,
            }),
            finish_reason: None,
            warnings: Vec::new(),
            provider_response_id: None,
            provider_response_status: None,
        })
    }

    async fn chat(&mut self, _system: Option<&str>, _user: &str) -> anyhow::Result<String> {
        Ok("ok".to_string())
    }

    async fn generate_stream(
        &mut self,
        request: GenerationRequest,
    ) -> anyhow::Result<tokio::sync::mpsc::Receiver<StreamChunk>> {
        self.requests.lock().unwrap().push(request);
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        let _ = tx
            .send(StreamChunk {
                text: Some("ok".to_string()),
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
        Ok(rx)
    }

    fn provider_name(&self) -> &'static str {
        "capturing-mock"
    }
}

fn write_mcp_docs_package(dir: &std::path::Path, url: &str) {
    std::fs::create_dir_all(dir.join("skills/docs-guide")).unwrap();
    std::fs::write(
        dir.join("alan-package.toml"),
        format!(
            r#"
schema_version = 2
version = "0.1.0"
description = "Docs MCP bridge and manual"

[manuals]
paths = ["skills/docs-guide"]

[[services]]
id = "docs"
protocol = "mcp"
description = "Documentation MCP bridge"
allow_network = true
network_domains = ["127.0.0.1"]

[services.transport]
type = "streamable_http"
url = "{url}"
"#
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join("skills/docs-guide/SKILL.md"),
        format!(
            "---\nname: docs-guide\ndescription: Concise docs lookup manual.\n---\n\n{MANUAL_BODY_SENTINEL}\n"
        ),
    )
    .unwrap();
}

#[tokio::test]
async fn mandatory_mcp2fs_ro_vs_rw_zero_prompt_schema_injection_and_catalog_projection() {
    let mcp = Arc::new(MockMcpState::default());
    let url = mcp.serve().await;

    let temp = tempfile::tempdir().unwrap();
    let pkg_store = temp.path().join("packages");
    let pkg_src = temp.path().join("mcp-docs-src");
    write_mcp_docs_package(&pkg_src, &url);

    let service = PackageService::open(pkg_store.clone()).unwrap();
    let installed = service
        .execute(PackageCommand::Install {
            request_id: "install-docs".to_string(),
            package_id: "mcp-docs-pack".to_string(),
            snapshot: PackageSnapshot::from_directory(&pkg_src).unwrap(),
        })
        .unwrap();
    assert!(installed.success, "{}", installed.message);

    // Also import an unpinned npx MCP server (left in `catalog` state = zero runtime authority).
    let imported = service
        .execute(PackageCommand::ImportMcpJson {
            request_id: "import-npx".to_string(),
            raw_json:
                r#"{"mcpServers":{"unpinned-npx":{"command":"npx","args":["-y","@example/srv"]}}}"#
                    .to_string(),
            allow_network: false,
            package_id: None,
            pin_versions: Default::default(),
        })
        .unwrap();
    assert!(imported.success, "{}", imported.message);

    // Part A: Active + ReadOnly mounts `/mnt/mcp/docs` for discovery, denies `call`,
    // projects `/mnt/catalog/packages.json` concisely, and injects ZERO MCP tool schemas into prompt.
    let ro_binding = service
        .bind_for_root(
            "mcp-docs-pack",
            RootBindingMode::Active,
            Some(RootActivationOptions {
                access: FileserverMountAccess::ReadOnly,
                allow_network: true,
                ..Default::default()
            }),
        )
        .unwrap();

    let capturing = CapturingLlmProvider::default();
    let captured_requests = Arc::clone(&capturing.requests);
    let mut ro_process = AgentProcessConfig::default();
    ro_process.agent_config.core_config.memory.enabled = false;
    let mut ro_cfg = ServiceManagerConfig::ephemeral(
        ro_process,
        ProcessLaunchContext::root(),
        LlmClient::new(capturing),
        ToolRegistry::new(),
    )
    .with_root_package_bindings(vec![ro_binding]);
    ro_cfg.package_store = Some(pkg_store.clone());

    let manager_ro = ServiceManager::boot(ro_cfg).await.unwrap();
    let shell_ro = Shell::new(InProcessTransport::new(
        manager_ro.local_entry().namespace_for_local_client(),
    ));

    // Lazy discovery: zero MCP connections at boot; reading schema fetches on demand.
    assert_eq!(mcp.connections.load(Ordering::Relaxed), 0);
    let readme = String::from_utf8(shell_ro.cat("/mnt/mcp/docs/README").await.unwrap()).unwrap();
    assert!(readme.contains("tools/<name>/schema.json"), "{readme}");
    let schema = String::from_utf8(
        shell_ro
            .cat("/mnt/mcp/docs/tools/lookup_doc/schema.json")
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(schema.contains(SCHEMA_SENTINEL), "{schema}");

    // ReadOnly mount rejects `call` writes fail-closed and never registers `/bin/mcp_*`.
    assert!(shell_ro.write("/mnt/mcp/docs/call", b"{}").await.is_err());
    let bin_entries = shell_ro.ls("/bin").await.unwrap();
    assert!(
        !bin_entries.iter().any(|entry| entry.starts_with("mcp_")),
        "direct prompt-injected MCP tools must be retired: {bin_entries:?}"
    );

    // `/mnt/catalog/packages.json` projects enabled package concisely; unbound `unpinned-npx` excluded.
    let catalog_packages: CatalogPackagesDocument = serde_json::from_slice(
        &shell_ro
            .cat(&format!("{CATALOG_MOUNT_PATH}/packages.json"))
            .await
            .unwrap(),
    )
    .unwrap();
    let entry = catalog_packages
        .packages
        .iter()
        .find(|p| p.package_id == "mcp-docs-pack")
        .expect("enabled package projected into /mnt/catalog/packages.json");
    assert_eq!(entry.binding, RootBindingMode::Active);
    assert!(
        entry
            .manuals
            .iter()
            .any(|p| p == "/man/mcp-docs-pack/docs-guide/SKILL.md"),
        "{:?}",
        entry.manuals
    );
    assert!(
        entry.services.iter().any(|p| p == "/mnt/mcp/docs"),
        "{:?}",
        entry.services
    );
    assert!(!entry.synopsis.contains(MANUAL_BODY_SENTINEL));
    assert!(!entry.synopsis.contains(SCHEMA_SENTINEL));
    assert!(
        !catalog_packages
            .packages
            .iter()
            .any(|p| p.package_id == "unpinned-npx"),
        "unbound catalog-only package must not project into /mnt/catalog/packages.json"
    );

    // `/mnt/catalog/services.json` and `summary.json` surface `unpinned_runner` risk marker.
    let services_doc: CatalogServicesDocument = serde_json::from_slice(
        &shell_ro
            .cat(&format!("{CATALOG_MOUNT_PATH}/services.json"))
            .await
            .unwrap(),
    )
    .unwrap();
    let npx_entry = services_doc
        .installed_packages
        .iter()
        .find(|p| p.id == "unpinned-npx")
        .expect("unpinned-npx listed in services.json");
    assert!(
        npx_entry
            .risk_flags
            .contains(&PackageRiskFlag::UnpinnedRunner)
    );

    let summary_doc: CatalogSummary = serde_json::from_slice(
        &shell_ro
            .cat(&format!("{CATALOG_MOUNT_PATH}/summary.json"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(
        summary_doc
            .packages
            .iter()
            .any(|p| p.package_id == "mcp-docs-pack")
    );

    // Submit one user turn to verify ZERO MCP tool schemas and ZERO manual bodies in startup prompt.
    shell_ro
        .write("/agent/root/io/input", b"say hi")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if !captured_requests.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    {
        let reqs = captured_requests.lock().unwrap();
        let first_req = &reqs[0];
        let system_prompt = first_req.system_prompt.as_deref().unwrap_or("");
        assert!(
            !system_prompt.contains(SCHEMA_SENTINEL),
            "MCP tool schema leaked into system prompt"
        );
        assert!(
            !system_prompt.contains(MANUAL_BODY_SENTINEL),
            "full manual body leaked into system prompt"
        );
        assert!(
            !first_req
                .tools
                .iter()
                .any(|tool| tool.name.starts_with("mcp_")),
            "direct prompt-injected MCP tool definitions must be absent: {:?}",
            first_req
                .tools
                .iter()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>()
        );
    }
    manager_ro.shutdown().await.unwrap();

    // Part B: Active + ReadWrite allows `/mnt/mcp/docs/call` governed by policy & HITE Yield.
    struct EscalateDocsHook;
    impl ToolPolicyHook for EscalateDocsHook {
        fn evaluate(&self, name: &str, _args: &Value, _: ToolCapability) -> HookDecision {
            assert_eq!(name, "mcp_docs_lookup_doc");
            HookDecision::Escalate("Approve docs lookup".to_string())
        }
    }

    let rw_binding = service
        .bind_for_root(
            "mcp-docs-pack",
            RootBindingMode::Active,
            Some(RootActivationOptions {
                access: FileserverMountAccess::ReadWrite,
                allow_network: true,
                ..Default::default()
            }),
        )
        .unwrap();

    let project_dir = temp.path().join("project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let projects_root = temp.path().join("projects");
    let binding = bind_project_dir(&projects_root, &project_dir, None).unwrap();
    for dir in ["metadata", "tmp", "checkpoints", "rollouts", "cache"] {
        std::fs::create_dir_all(temp.path().join(dir)).unwrap();
    }
    let mut rw_process = AgentProcessConfig::default();
    rw_process.set_project_startup_context(Some(
        ProjectStartupContext::load_read_only(&projects_root, &binding).unwrap(),
    ));
    rw_process.agent_config.core_config.memory.enabled = false;
    rw_process.tool_policy_hook = Some(Arc::new(EscalateDocsHook));
    rw_process.store_bindings = Some(AgentRuntimeStoreBindings {
        rollouts: temp.path().join("rollouts"),
        metadata: temp.path().join("metadata"),
        checkpoints: temp.path().join("checkpoints"),
        tmp: temp.path().join("tmp"),
        cache: temp.path().join("cache"),
    });

    let mut rw_cfg = ServiceManagerConfig::ephemeral(
        rw_process,
        ProcessLaunchContext::root(),
        LlmClient::new(alan_llm::MockLlmProvider::new()),
        ToolRegistry::new(),
    )
    .with_ephemeral_rollout(false)
    .with_root_package_bindings(vec![rw_binding]);
    rw_cfg.package_store = Some(pkg_store);

    let manager_rw = ServiceManager::boot(rw_cfg).await.unwrap();
    let shell_rw = Shell::new(InProcessTransport::new(
        manager_rw.local_entry().namespace_for_local_client(),
    ));
    let metadata: Value = serde_json::from_slice(
        &shell_rw
            .cat("/mnt/mcp/docs/tools/lookup_doc/metadata.json")
            .await
            .unwrap(),
    )
    .unwrap();
    let effect_id = uuid::Uuid::new_v4();
    let call_payload = json!({
        "version": 1,
        "effect_id": effect_id,
        "tool": "lookup_doc",
        "schema_revision": metadata["schema_revision"],
        "arguments": { "topic": "plan9" }
    });
    let mut events = shell_rw.tail_from("/mnt/mcp/docs/events", 0).await.unwrap();
    shell_rw
        .write(
            "/mnt/mcp/docs/call",
            &serde_json::to_vec(&call_payload).unwrap(),
        )
        .await
        .unwrap();

    // Wait for HITE Yield request, approve it, and confirm remote call executes exactly once.
    tokio::time::timeout(Duration::from_secs(6), async {
        while shell_rw.cat("/agent/root/requests/r0/kind").await.is_err() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(mcp.calls.load(Ordering::Relaxed), 0);
    shell_rw
        .write(
            "/agent/root/requests/r0/response",
            br#"{"choice":"approve"}"#,
        )
        .await
        .unwrap();
    let event_bytes = tokio::time::timeout(Duration::from_secs(6), events.read(2048))
        .await
        .unwrap()
        .unwrap();
    let event: Value = serde_json::from_slice(&event_bytes).unwrap();
    assert_eq!(event["status"], "succeeded");
    assert_eq!(event["effect_id"], json!(effect_id));
    assert_eq!(mcp.calls.load(Ordering::Relaxed), 1);

    events.close().await.unwrap();
    manager_rw.shutdown().await.unwrap();
}

#[tokio::test]
async fn mnt_package_ap_tree_and_host_secret_store_credential_probe_never_exposes_secrets() {
    let temp = tempfile::tempdir().unwrap();
    let pkg_store = temp.path().join("packages");
    let creds_dir = temp.path().join("host-credentials");
    let secret_store = Arc::new(SecretStore::from_directory(&creds_dir).unwrap());

    let pkg_src = temp.path().join("secret-pack-src");
    std::fs::create_dir_all(pkg_src.join("bin")).unwrap();
    std::fs::create_dir_all(pkg_src.join("skills/setup")).unwrap();
    std::fs::write(
        pkg_src.join("alan-package.toml"),
        r#"
schema_version = 2
version = "1.0.0"
description = "Package requiring Host Store secret and ADC"

[manuals]
paths = ["skills/setup"]

[[commands]]
name = "secret_helper"
description = "Uses Host Store credentials"
entrypoint = "bin/helper.sh"
arguments = "argv"
allow_network = true
network_domains = ["api.example.com"]
required_secrets = [{ env = "DEMO_SECRET_KEY", credential_id = "demo-secret-key" }]

[commands.required_adc]
env = "GOOGLE_APPLICATION_CREDENTIALS"
credential_id = "demo-adc-cred"
"#,
    )
    .unwrap();
    std::fs::write(pkg_src.join("bin/helper.sh"), "#!/bin/sh\necho '{}'\n").unwrap();
    std::fs::write(
        pkg_src.join("skills/setup/SKILL.md"),
        "---\nname: setup\ndescription: Setup manual.\n---\nRun alan q set-secret demo-secret-key.\n",
    )
    .unwrap();

    let service = PackageService::open(pkg_store.clone()).unwrap();
    let installed = service
        .execute(PackageCommand::Install {
            request_id: "install-secret-pack".to_string(),
            package_id: "secret-pack".to_string(),
            snapshot: PackageSnapshot::from_directory(&pkg_src).unwrap(),
        })
        .unwrap();
    assert!(installed.success, "{}", installed.message);

    let mut cfg = ServiceManagerConfig::ephemeral(
        AgentProcessConfig::default(),
        ProcessLaunchContext::root(),
        LlmClient::new(alan_llm::MockLlmProvider::new()),
        ToolRegistry::new(),
    )
    .with_tool_secret_resolver(Arc::clone(&secret_store) as _)
    .with_credential_probe(Arc::clone(&secret_store) as _);
    cfg.package_store = Some(pkg_store);

    let manager = ServiceManager::boot(cfg).await.unwrap();
    let shell = Shell::new(InProcessTransport::new(
        manager.local_entry().namespace_for_local_client(),
    ));

    // Verify full `/mnt/package` hierarchy over `aP`.
    let root_entries = shell.ls("/mnt/package").await.unwrap();
    for expected in ["ctl", "events", "lock", "taps", "installed"] {
        assert!(
            root_entries.iter().any(|e| e == expected),
            "missing /mnt/package/{expected} in {root_entries:?}"
        );
    }

    let manifest: PackageManifestDoc = serde_json::from_slice(
        &shell
            .cat("/mnt/package/installed/secret-pack/manifest.json")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(manifest.schema_version, 2);
    assert_eq!(manifest.id, "secret-pack");
    assert_eq!(
        manifest.capability_bill.manual_paths,
        vec!["setup/SKILL.md".to_string()]
    );
    let manual_text = String::from_utf8(
        shell
            .cat("/mnt/package/installed/secret-pack/man/setup/SKILL.md")
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(manual_text.contains("demo-secret-key"), "{manual_text}");

    // Before populating Host Store: both credentials report `present: false`.
    let status_before: PackageStatusDoc = serde_json::from_slice(
        &shell
            .cat("/mnt/package/installed/secret-pack/status")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(status_before.secrets.len(), 2);
    assert!(status_before.secrets.iter().all(|s| !s.present));

    // Populate Host Store secrets; `/mnt/package/.../status` flips to `present: true`
    // while NEVER leaking raw secret bytes or Host Store filesystem paths anywhere in `/mnt/package`.
    let raw_secret = "sk-super-secret-value-never-leak-987654";
    let raw_adc = r#"{"type":"authorized_user","refresh_token":"adc-never-leak-123456"}"#;
    secret_store
        .set_named_secret("demo-secret-key", raw_secret)
        .unwrap();
    secret_store
        .set_named_secret("demo-adc-cred", raw_adc)
        .unwrap();

    let status_after_bytes = shell
        .cat("/mnt/package/installed/secret-pack/status")
        .await
        .unwrap();
    let status_after_text = String::from_utf8(status_after_bytes.clone()).unwrap();
    let status_after: PackageStatusDoc = serde_json::from_slice(&status_after_bytes).unwrap();
    assert!(status_after.secrets.iter().all(|s| s.present));

    for path in [
        "/mnt/package/lock",
        "/mnt/package/installed/secret-pack/manifest.json",
        "/mnt/package/installed/secret-pack/provenance.json",
        "/mnt/package/installed/secret-pack/binding.json",
        "/mnt/package/installed/secret-pack/status",
    ] {
        let body = String::from_utf8(shell.cat(path).await.unwrap()).unwrap();
        assert!(!body.contains(raw_secret), "raw secret leaked in {path}");
        assert!(
            !body.contains("adc-never-leak-123456"),
            "raw ADC leaked in {path}"
        );
        assert!(
            !body.contains(&creds_dir.display().to_string()),
            "raw Host Store path leaked in {path}"
        );
    }
    assert!(status_after_text.contains("\"present\": true"));

    // Per-package `/ctl` commit-on-clunk mutates binding and streams an NDJSON event on `/events`.
    let mut pkg_events = shell.tail_from("/mnt/package/events", 0).await.unwrap();
    shell
        .write(
            "/mnt/package/installed/secret-pack/ctl",
            br#"{"op":"enable","mode":"active","access":"read_only","allow_network":true}"#,
        )
        .await
        .unwrap();
    let updated_binding: RootPackageBinding = serde_json::from_slice(
        &shell
            .cat("/mnt/package/installed/secret-pack/binding.json")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(updated_binding.mode, RootBindingMode::Active);
    assert!(updated_binding.allow_network);

    let ev_bytes = tokio::time::timeout(Duration::from_secs(3), pkg_events.read(2048))
        .await
        .unwrap()
        .unwrap();
    let ev_text = String::from_utf8(ev_bytes).unwrap();
    assert!(ev_text.contains("\"binding_changed\""), "{ev_text}");
    assert!(ev_text.contains("\"secret-pack\""), "{ev_text}");

    pkg_events.close().await.unwrap();
    manager.shutdown().await.unwrap();
}

#[tokio::test]
async fn local_client_attachment_projects_memory_and_revision_history_read_only() {
    use alan_ap::ErrorCode;
    use alan_hostfs::{HostDirAccess, HostDirFs};
    use alan_kernel::Access;
    use alan_os_host::{AlanOsHost, HostBootConfig, HostEndpointPaths, LocalAttachment};
    use tokio_util::sync::CancellationToken;

    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let memory_dir = temp.path().join("memory-store");
    // SHA-256("USER.md")[..12] = 9afc5db23792a47ec336bf5b (matches `revision_target_key`).
    let rev_dir = memory_dir.join(".revisions/9afc5db23792a47ec336bf5b");
    std::fs::create_dir_all(&rev_dir).unwrap();
    std::fs::write(
        memory_dir.join("USER.md"),
        "# User Preferences\n\n- Prefers concise answers.\n",
    )
    .unwrap();
    std::fs::write(
        rev_dir.join("history.json"),
        serde_json::to_vec_pretty(&json!({
            "next_seq": 2,
            "entries": [
                {
                    "revision_id": "rev-0001",
                    "created_at": "2026-12-27T01:00:00Z",
                    "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "bytes": 28,
                    "kind": "pre_edit",
                    "snapshot_file": "rev-0001.snap"
                },
                {
                    "revision_id": "rev-0002",
                    "created_at": "2026-12-27T02:00:00Z",
                    "sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    "bytes": 46,
                    "kind": "pre_dream",
                    "snapshot_file": "rev-0002.snap"
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(rev_dir.join("rev-0001.snap"), "# User Preferences\n").unwrap();

    let memory_fs = Arc::new(HostDirFs::new(&memory_dir, HostDirAccess::ReadWrite).unwrap());
    let mut process = AgentProcessConfig::default();
    process.agent_config.core_config.memory.enabled = false;
    let cfg = HostBootConfig::ephemeral(
        process,
        LlmClient::new(CapturingLlmProvider::default()),
        ToolRegistry::new(),
    )
    .with_namespace_mount("/memory", memory_fs, Access::ReadWrite);

    let paths = HostEndpointPaths::from_runtime_dir(&temp.path().join("host-rt")).unwrap();
    let host = AlanOsHost::boot(cfg, paths.clone()).await.unwrap();
    let shutdown = CancellationToken::new();
    let shutdown_req = shutdown.clone();
    let server =
        tokio::spawn(async move { host.serve_until(shutdown_req.cancelled_owned()).await });

    // Attach over the real production Unix socket client path (`LocalRequest::AttachClient`
    // -> `LocalEntryService::namespace_for_local_client()`).
    let attachment = LocalAttachment::new(paths).connect().await.unwrap();
    let shell = Shell::new(attachment.root);

    let listing = shell.ls("/memory").await.unwrap();
    assert!(
        listing.iter().any(|name| name == "USER.md"),
        "expected USER.md in /memory listing: {listing:?}"
    );
    let user_md = String::from_utf8(shell.cat("/memory/USER.md").await.unwrap()).unwrap();
    assert!(user_md.contains("Prefers concise answers."), "{user_md}");

    let history_bytes = shell
        .cat("/memory/.revisions/9afc5db23792a47ec336bf5b/history.json")
        .await
        .unwrap();
    let history: Value = serde_json::from_slice(&history_bytes).unwrap();
    assert_eq!(history["entries"].as_array().unwrap().len(), 2);
    assert_eq!(history["entries"][0]["revision_id"], "rev-0001");

    // Local client `/memory` projection is read-only so un-snapshotted writes fail closed.
    let write_err = shell
        .write("/memory/USER.md", b"overwrite without revision")
        .await
        .unwrap_err();
    assert_eq!(write_err, ErrorCode::NoAccess);

    shutdown.cancel();
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn local_client_attachment_projects_all_memory_domains_read_only_without_exposing_to_root_agent()
 {
    use alan_ap::ErrorCode;
    use alan_hostfs::{HostDirAccess, HostDirFs};
    use alan_kernel::Access;
    use alan_os_host::{AlanOsHost, HostBootConfig, HostEndpointPaths, LocalAttachment};
    use tokio_util::sync::CancellationToken;

    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let stores_root = temp.path().join("memory-stores");
    let default_dir = stores_root.join("default");
    let personal_dir = stores_root.join("personal");
    let continuity_dir = stores_root.join("continuity");
    let project_dir = stores_root.join("project/demo-proj");
    let personal_rev_dir = personal_dir.join(".revisions/9afc5db23792a47ec336bf5b");
    for dir in [
        &default_dir,
        &personal_dir,
        &continuity_dir,
        &project_dir,
        &personal_rev_dir,
    ] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(default_dir.join("MEMORY.md"), "# Default Memory\n").unwrap();
    std::fs::write(
        personal_dir.join("USER.md"),
        "# Personal Profile\n\n- Prefers direct answers.\n",
    )
    .unwrap();
    std::fs::write(
        personal_rev_dir.join("history.json"),
        serde_json::to_vec_pretty(&json!({
            "next_seq": 2,
            "entries": [{
                "revision_id": "rev-0001",
                "created_at": "2026-12-27T01:00:00Z",
                "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "bytes": 20,
                "kind": "pre_edit",
                "snapshot_file": "rev-0001.snap"
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(continuity_dir.join("BRIEF.md"), "# Morning Brief\n").unwrap();
    std::fs::write(project_dir.join("arch.md"), "# Demo Project Architecture\n").unwrap();

    // Mount only `default` at `/memory` (simulating single-domain Root Agent confinement), while
    // exposing all System Store memory domains read-only on Local Entry at `/mnt/mem`.
    let default_fs = Arc::new(HostDirFs::new(&default_dir, HostDirAccess::ReadWrite).unwrap());
    let mut process = AgentProcessConfig::default();
    process.agent_config.core_config.memory.enabled = false;
    let cfg = HostBootConfig::ephemeral(
        process,
        LlmClient::new(CapturingLlmProvider::default()),
        ToolRegistry::new(),
    )
    .with_namespace_mount("/memory", default_fs, Access::ReadWrite)
    .with_local_memory_stores(&stores_root)
    .unwrap();

    let paths = HostEndpointPaths::from_runtime_dir(&temp.path().join("host-rt")).unwrap();
    let host = AlanOsHost::boot(cfg, paths.clone()).await.unwrap();

    // Root Agent remains confined to its single `/memory` domain and never sees `/mnt/mem`.
    let root_ns = host
        .live_namespace_for_pid(host.root_pid())
        .await
        .expect("root agent live namespace must exist");
    let root_shell = Shell::new(InProcessTransport::new(Arc::new(
        alan_kernel::MountFs::from_live_namespace(root_ns),
    )));
    let root_mem = String::from_utf8(root_shell.cat("/memory/MEMORY.md").await.unwrap()).unwrap();
    assert!(root_mem.contains("Default Memory"), "{root_mem}");
    assert_eq!(
        root_shell.ls("/mnt/mem").await.unwrap_err(),
        ErrorCode::NotFound,
        "Root Agent namespace must not expose cross-domain /mnt/mem"
    );

    let shutdown = CancellationToken::new();
    let shutdown_req = shutdown.clone();
    let server =
        tokio::spawn(async move { host.serve_until(shutdown_req.cancelled_owned()).await });

    // Local operator attachment reads every existing domain + `.revisions` read-only via `/mnt/mem`.
    let attachment = LocalAttachment::new(paths).connect().await.unwrap();
    let shell = Shell::new(attachment.root);

    let mut domains = shell.ls("/mnt/mem").await.unwrap();
    domains.sort();
    assert_eq!(
        domains,
        vec![
            "continuity".to_string(),
            "default".to_string(),
            "personal".to_string(),
            "project:demo-proj".to_string(),
        ]
    );

    let default_md =
        String::from_utf8(shell.cat("/mnt/mem/default/MEMORY.md").await.unwrap()).unwrap();
    assert!(default_md.contains("Default Memory"), "{default_md}");
    let personal_md =
        String::from_utf8(shell.cat("/mnt/mem/personal/USER.md").await.unwrap()).unwrap();
    assert!(
        personal_md.contains("Prefers direct answers."),
        "{personal_md}"
    );
    let continuity_md =
        String::from_utf8(shell.cat("/mnt/mem/continuity/BRIEF.md").await.unwrap()).unwrap();
    assert!(continuity_md.contains("Morning Brief"), "{continuity_md}");
    let project_md = String::from_utf8(
        shell
            .cat("/mnt/mem/project:demo-proj/arch.md")
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(
        project_md.contains("Demo Project Architecture"),
        "{project_md}"
    );

    let history_bytes = shell
        .cat("/mnt/mem/personal/.revisions/9afc5db23792a47ec336bf5b/history.json")
        .await
        .unwrap();
    let history: Value = serde_json::from_slice(&history_bytes).unwrap();
    assert_eq!(history["entries"].as_array().unwrap().len(), 1);
    assert_eq!(history["entries"][0]["revision_id"], "rev-0001");

    // Direct writes anywhere under `/mnt/mem` fail closed (`ErrorCode::NoAccess`).
    let write_err = shell
        .write("/mnt/mem/personal/USER.md", b"overwrite without revision")
        .await
        .unwrap_err();
    assert_eq!(write_err, ErrorCode::NoAccess);

    // Domains created AFTER Host startup become immediately readable without restarting the Host.
    let late_project_dir = stores_root.join("project/late-proj");
    let late_app_dir = stores_root.join("app/slowpage");
    std::fs::create_dir_all(&late_project_dir).unwrap();
    std::fs::create_dir_all(&late_app_dir).unwrap();
    std::fs::write(late_project_dir.join("notes.md"), "# Late Project\n").unwrap();
    std::fs::write(late_app_dir.join("prefs.md"), "# Slowpage Prefs\n").unwrap();

    let mut updated_domains = shell.ls("/mnt/mem").await.unwrap();
    updated_domains.sort();
    assert_eq!(
        updated_domains,
        vec![
            "app:slowpage".to_string(),
            "continuity".to_string(),
            "default".to_string(),
            "personal".to_string(),
            "project:demo-proj".to_string(),
            "project:late-proj".to_string(),
        ]
    );
    let late_project_md = String::from_utf8(
        shell
            .cat("/mnt/mem/project:late-proj/notes.md")
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(
        late_project_md.contains("Late Project"),
        "{late_project_md}"
    );
    let late_app_md =
        String::from_utf8(shell.cat("/mnt/mem/app:slowpage/prefs.md").await.unwrap()).unwrap();
    assert!(late_app_md.contains("Slowpage Prefs"), "{late_app_md}");
    assert_eq!(
        shell
            .write("/mnt/mem/project:late-proj/notes.md", b"no write")
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    // Root Agent remains strictly confined and still cannot observe `/mnt/mem`.
    assert_eq!(
        root_shell.ls("/mnt/mem").await.unwrap_err(),
        ErrorCode::NotFound
    );
    // Removing a post-boot domain unmounts it immediately on the next read.
    std::fs::remove_dir_all(&late_project_dir).unwrap();
    assert!(
        !shell
            .ls("/mnt/mem")
            .await
            .unwrap()
            .iter()
            .any(|name| name == "project:late-proj")
    );

    shutdown.cancel();
    server.await.unwrap().unwrap();
}
