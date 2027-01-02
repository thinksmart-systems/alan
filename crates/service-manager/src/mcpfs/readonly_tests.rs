use super::*;
use crate::{
    FileserverMountAccess, LocalEntryService, PackageCommand, PackageService, PackageSnapshot,
    PackageSnapshotEntry, ProcessLaunchContext, RootActivationOptions, RootBindingMode,
};
use alan_agent_engine::runtime::mcp::{McpHttpTransportConfig, McpTransportKind};
use alan_agent_engine::runtime::{HookDecision, ToolPolicyHook};
use alan_agent_engine::tools::{CancellationToken, CodemodeMcpError, CodemodeMcpPolicyGate};
use alan_agent_protocol::ToolCapability;
use alan_kernel::{LiveNamespace, Namespace, ProcFs};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

#[derive(Default)]
struct ReadOnlyFixture {
    connections: AtomicU32,
    lists: AtomicU32,
    calls: AtomicU32,
    fail_call: AtomicBool,
    taint_recorded_before_first_io: AtomicBool,
    taint_flag: Arc<AtomicBool>,
}

impl ReadOnlyFixture {
    async fn serve(self: &Arc<Self>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let state = Arc::clone(self);
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let mut stream = BufReader::new(socket);
                let mut len = 0;
                loop {
                    let mut line = String::new();
                    if stream.read_line(&mut line).await.unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; len];
                stream.read_exact(&mut body).await.unwrap();
                let req: Value = serde_json::from_slice(&body).unwrap();
                if state.connections.load(Ordering::SeqCst) == 0 && req["method"] == "initialize" {
                    state
                        .taint_recorded_before_first_io
                        .store(state.taint_flag.load(Ordering::SeqCst), Ordering::SeqCst);
                }
                let response_body = match state.respond(&req) {
                    Ok(res) => json!({"jsonrpc":"2.0","id":req["id"],"result":res}).to_string(),
                    Err((code, msg)) => {
                        json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":code,"message":msg}})
                            .to_string()
                    }
                };
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    response_body.len(),
                    response_body
                );
                let _ = stream.write_all(reply.as_bytes()).await;
            }
        });
        url
    }

    fn respond(&self, req: &Value) -> Result<Value, (i64, &'static str)> {
        match req["method"].as_str().unwrap_or("") {
            "initialize" => {
                self.connections.fetch_add(1, Ordering::SeqCst);
                Ok(json!({
                    "protocolVersion": "2025-03-26",
                    "capabilities": { "tools": {} }
                }))
            }
            "notifications/initialized" => Ok(json!({})),
            "tools/list" => {
                self.lists.fetch_add(1, Ordering::SeqCst);
                Ok(json!({
                    "tools": [{
                        "name": "search",
                        "description": "Search docs",
                        "annotations": { "readOnlyHint": true },
                        "inputSchema": {
                            "type": "object",
                            "required": ["query"],
                            "properties": { "query": { "type": "string" } },
                            "additionalProperties": false
                        }
                    }]
                }))
            }
            "tools/call" => {
                self.calls.fetch_add(1, Ordering::SeqCst);
                if self.fail_call.load(Ordering::SeqCst) {
                    return Err((-32000, "synthetic upstream failure"));
                }
                let q = req["params"]["arguments"]["query"]
                    .as_str()
                    .unwrap_or_default();
                Ok(json!({
                    "content": [{ "type": "text", "text": format!("hit:{q}") }],
                    "structuredContent": { "query": q },
                    "isError": false
                }))
            }
            _ => Ok(json!({})),
        }
    }
}

fn install_stdio_mcp_package(
    service: &Arc<PackageService>,
    package_name: &str,
    server_id: &str,
    capability: Option<&str>,
) {
    let script = concat!(
        include_str!("../../tests/fixtures/stdio.cjs"),
        r#"
serve(async ({ method, id, params }) => {
  if (id === undefined) return;
  let result = {};
  if (method === 'initialize') {
    result = { protocolVersion: '2025-03-26', capabilities: { tools: {} }, serverInfo: { name: 'docs', version: '1.0.0' } };
  } else if (method === 'tools/list') {
    result = {
      tools: [{
        name: 'search',
        description: 'Search docs',
        annotations: { readOnlyHint: true },
        inputSchema: {
          type: 'object',
          required: ['query'],
          properties: { query: { type: 'string' } },
          additionalProperties: false
        }
      }]
    };
  } else if (method === 'tools/call') {
    const q = (params && params.arguments && params.arguments.query) || '';
    result = {
      content: [{ type: 'text', text: `hit:${q}` }],
      structuredContent: { query: q },
      isError: false
    };
  }
  return { jsonrpc: '2.0', id, result };
});
"#
    );
    let cap_line = capability
        .map(|cap| format!("capability = \"{cap}\"\n"))
        .unwrap_or_default();
    let manifest = format!(
        r#"schema_version = 2

[[services]]
id = "{server_id}"
protocol = "mcp"
{cap_line}allow_network = false

[services.transport]
type = "stdio"
command = "bin/server.cjs"
"#
    );
    let res = service
        .execute(PackageCommand::Install {
            request_id: format!("inst-{package_name}"),
            package_id: package_name.to_string(),
            snapshot: PackageSnapshot {
                source_name: package_name.to_string(),
                entries: vec![
                    PackageSnapshotEntry {
                        path: "alan-package.toml".to_string(),
                        bytes: manifest.into_bytes(),
                        executable: false,
                    },
                    PackageSnapshotEntry {
                        path: "bin/server.cjs".to_string(),
                        bytes: script.as_bytes().to_vec(),
                        executable: true,
                    },
                ],
            },
        })
        .unwrap();
    assert!(res.success, "{package_name}: {}", res.message);
}

async fn install_http_mcp_package(
    fixture: &Arc<ReadOnlyFixture>,
    service: &Arc<PackageService>,
    package_name: &str,
    server_id: &str,
    capability_line: Option<&str>,
) {
    let url = fixture.serve().await;
    let dir = tempfile::tempdir().unwrap();
    let cap = capability_line
        .map(|c| format!("capability = \"{c}\"\n"))
        .unwrap_or_default();
    std::fs::write(
        dir.path().join("alan-package.toml"),
        format!(
            r#"kind = "mcp"
description = "HTTP MCP test"
[[mcps]]
id = "{server_id}"
{cap}[mcps.transport]
type = "streamable_http"
url = "{url}"
"#
        ),
    )
    .unwrap();

    let result = crate::run_q_command_with_package_service(
        service,
        Some(dir.path()),
        &[
            "install".into(),
            "--name".into(),
            package_name.into(),
            crate::CLI_IMPORT_MOUNT_PATH.into(),
        ],
    )
    .await
    .unwrap();
    assert_eq!(result.exit_code, 0, "{result:?}");
}

struct EscalateHook;

impl ToolPolicyHook for EscalateHook {
    fn evaluate(&self, _name: &str, _args: &Value, _cap: ToolCapability) -> HookDecision {
        HookDecision::Escalate("policy requires human Yield for read MCP".to_string())
    }
}

struct TestPolicyGate {
    hook: Option<Arc<dyn ToolPolicyHook>>,
    reject_reason: Option<String>,
}

impl TestPolicyGate {
    fn allow() -> Self {
        Self {
            hook: None,
            reject_reason: None,
        }
    }

    fn reject(reason: impl Into<String>) -> Self {
        Self {
            hook: None,
            reject_reason: Some(reason.into()),
        }
    }

    fn with_hook(hook: Arc<dyn ToolPolicyHook>) -> Self {
        Self {
            hook: Some(hook),
            reject_reason: None,
        }
    }
}

impl CodemodeMcpPolicyGate for TestPolicyGate {
    fn authorize_read_only_mcp(
        &self,
        canonical_tool_name: &str,
        arguments: &Value,
        _current_cwd: Option<&Path>,
    ) -> Result<(), String> {
        if let Some(reason) = &self.reject_reason {
            return Err(reason.clone());
        }
        if let Some(hook) = &self.hook {
            match hook.evaluate(canonical_tool_name, arguments, ToolCapability::Read) {
                HookDecision::Continue | HookDecision::Allow => {}
                HookDecision::Deny(reason) | HookDecision::Escalate(reason) => return Err(reason),
            }
        }
        Ok(())
    }
}

#[tokio::test]
async fn mcpfs_read_only_port_enforces_capability_delegation_policy_and_revocation() {
    let home = tempfile::tempdir().unwrap();
    let service = PackageService::open(home.path().join("packages")).unwrap();

    let net_fixture = Arc::new(ReadOnlyFixture::default());

    // Local confined stdio MCP packages can declare `read`, `write`, or omit capability (`Unknown`);
    // streamable_http packages declare `network`.
    install_stdio_mcp_package(&service, "pkg-docs", "docs", Some("read"));
    install_stdio_mcp_package(&service, "pkg-write", "writer", Some("write"));
    install_http_mcp_package(&net_fixture, &service, "pkg-net", "net", Some("network")).await;
    install_stdio_mcp_package(&service, "pkg-unk", "unk", None);

    for pkg in ["pkg-docs", "pkg-write", "pkg-net", "pkg-unk"] {
        service
            .bind_for_root(
                pkg,
                RootBindingMode::Active,
                Some(RootActivationOptions {
                    access: FileserverMountAccess::ReadOnly,
                    allow_network: false,
                    ..Default::default()
                }),
            )
            .unwrap();
    }

    let mut context = ProcessLaunchContext::root();
    let mut namespace = Namespace::new();
    let login = LocalEntryService::new(ProcFs::new(), LiveNamespace::new(Namespace::new()));
    for pkg in ["pkg-docs", "pkg-write", "pkg-net", "pkg-unk"] {
        let grant = service.root_binding(pkg).unwrap().unwrap();
        binding::stage(&service, &grant, &namespace, &login, &mut context).unwrap();
    }
    for mount_path in [
        "/mnt/mcp/docs",
        "/mnt/mcp/writer",
        "/mnt/mcp/net",
        "/mnt/mcp/unk",
    ] {
        context
            .mcp_mounts
            .get_mut(mount_path)
            .unwrap()
            .mount(&mut namespace, mount_path)
            .unwrap();
    }

    let allow_policy: Arc<dyn CodemodeMcpPolicyGate> = Arc::new(TestPolicyGate::allow());
    let port = binding::read_only_port(&context.mcp_mounts, Arc::clone(&allow_policy));
    let cancel = CancellationToken::new();

    // 1. Write, Network, and Unknown capabilities ALL fail closed with NotReadOnly even when the
    //    remote tool advertises `annotations.readOnlyHint == true`, with zero remote I/O.
    for (server_id, expected_cap, fixture) in [
        ("writer", ToolCapability::Write, None),
        ("net", ToolCapability::Network, Some(&net_fixture)),
        ("unk", ToolCapability::Unknown, None),
    ] {
        let taint_called = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&taint_called);
        let err = port
            .call_read_only(
                server_id,
                "search",
                json!({ "query": "test" }),
                None,
                &cancel,
                &move || flag.store(true, Ordering::SeqCst),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(
                err,
                CodemodeMcpError::NotReadOnly { capability, .. } if capability == expected_cap
            ),
            "{server_id}: expected NotReadOnly({expected_cap:?}), got {err:?}"
        );
        if let Some(fx) = fixture {
            assert_eq!(fx.connections.load(Ordering::SeqCst), 0);
            assert_eq!(fx.calls.load(Ordering::SeqCst), 0);
        }
        assert!(!taint_called.load(Ordering::SeqCst));
    }

    // 2. Yield-requiring policy (policy escalation or ToolPolicyHook::Escalate) fails closed
    //    with ApprovalRequired and zero remote I/O.
    for escalate_policy in [
        Arc::new(TestPolicyGate::reject("require human Yield for docs MCP"))
            as Arc<dyn CodemodeMcpPolicyGate>,
        Arc::new(TestPolicyGate::with_hook(Arc::new(EscalateHook)))
            as Arc<dyn CodemodeMcpPolicyGate>,
    ] {
        let escalate_port = binding::read_only_port(&context.mcp_mounts, escalate_policy);
        let taint_called = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&taint_called);
        let approval_err = escalate_port
            .call_read_only(
                "docs",
                "search",
                json!({ "query": "secret" }),
                None,
                &cancel,
                &move || flag.store(true, Ordering::SeqCst),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(approval_err, CodemodeMcpError::ApprovalRequired { .. }),
            "expected ApprovalRequired, got {approval_err:?}"
        );
        assert!(!taint_called.load(Ordering::SeqCst));
    }

    // 3. Authorized ToolCapability::Read succeeds on a ReadOnly mount and records taint.
    let taint_called = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&taint_called);
    let out = port
        .call_read_only(
            "docs",
            "search",
            json!({ "query": "alan9" }),
            None,
            &cancel,
            &move || flag.store(true, Ordering::SeqCst),
        )
        .await
        .expect("read-only stdio MCP call should succeed");
    assert_eq!(out["content"][0]["text"], "hit:alan9");
    assert_eq!(out["structuredContent"]["query"], "alan9");
    assert_eq!(out["isError"], false);
    assert!(taint_called.load(Ordering::SeqCst));

    // 4. Delegated child with `/mnt/mcp/docs` mounted can also run read-only MCP queries.
    let mut child_ctx = context.child();
    let _child_ns = binding::delegated(&mut child_ctx, &namespace, &["/mnt/mcp/docs".into()])
        .expect("delegate docs mount");
    let child_port = binding::read_only_port(&child_ctx.mcp_mounts, Arc::clone(&allow_policy));
    let child_out = child_port
        .call_read_only(
            "docs",
            "search",
            json!({ "query": "child" }),
            None,
            &cancel,
            &|| {},
        )
        .await
        .expect("delegated child read-only MCP call should succeed");
    assert_eq!(child_out["content"][0]["text"], "hit:child");

    // 5. Invalid schema arguments fail closed with InvalidArgs.
    let bad_schema = port
        .call_read_only("docs", "search", json!({}), None, &cancel, &|| {})
        .await
        .unwrap_err();
    assert!(
        matches!(bad_schema, CodemodeMcpError::InvalidArgs { .. }),
        "expected InvalidArgs, got {bad_schema:?}"
    );

    // 6. Revoking the root package grant immediately fails closed with NotMounted.
    service
        .bind_for_root("pkg-docs", RootBindingMode::Catalog, None)
        .unwrap();
    let revoked_err = port
        .call_read_only(
            "docs",
            "search",
            json!({ "query": "revoked" }),
            None,
            &cancel,
            &|| {},
        )
        .await
        .unwrap_err();
    assert!(
        matches!(revoked_err, CodemodeMcpError::NotMounted { .. }),
        "expected NotMounted after grant revocation, got {revoked_err:?}"
    );
}

#[tokio::test]
async fn mcpfs_call_read_only_records_taint_before_first_remote_io_even_on_remote_error() {
    let fixture = Arc::new(ReadOnlyFixture::default());
    let url = fixture.serve().await;
    let grant = Arc::new(AtomicBool::new(true));
    let server = McpFileServer::new(
        McpServerConfig {
            server_id: "docs".into(),
            description: None,
            transport: McpTransportKind::StreamableHttp(McpHttpTransportConfig {
                url,
                headers: Default::default(),
            }),
            capability: ToolCapability::Read,
            timeout: Duration::from_secs(5),
        },
        Sandbox::new(std::env::temp_dir()),
        Arc::new({
            let grant = Arc::clone(&grant);
            move || grant.load(Ordering::Acquire)
        }),
    );
    let allow_policy = TestPolicyGate::allow();
    let cancel = CancellationToken::new();

    // 1. before_remote_io fires strictly BEFORE the first HTTP `initialize` request hits the server.
    let taint_flag = Arc::clone(&fixture.taint_flag);
    let out = server
        .call_read_only(
            "search",
            json!({ "query": "order" }),
            &allow_policy,
            None,
            &cancel,
            &move || taint_flag.store(true, Ordering::SeqCst),
        )
        .await
        .expect("read-only call succeeds");
    assert_eq!(out["content"][0]["text"], "hit:order");
    assert!(
        fixture
            .taint_recorded_before_first_io
            .load(Ordering::SeqCst),
        "before_remote_io MUST fire before the first remote MCP HTTP request"
    );
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 1);

    // 2. Invalid schema arguments fail BEFORE tools/call (zero additional tools/call RPCs).
    let bad = server
        .call_read_only("search", json!({}), &allow_policy, None, &cancel, &|| {})
        .await
        .unwrap_err();
    assert!(matches!(bad, CodemodeMcpError::InvalidArgs { .. }));
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 1);

    // 3. Remote tools/call error still recorded taint via before_remote_io before RPC.
    fixture.fail_call.store(true, Ordering::SeqCst);
    let err_taint = Arc::new(AtomicBool::new(false));
    let err_flag = Arc::clone(&err_taint);
    let remote_err = server
        .call_read_only(
            "search",
            json!({ "query": "boom" }),
            &allow_policy,
            None,
            &cancel,
            &move || err_flag.store(true, Ordering::SeqCst),
        )
        .await
        .unwrap_err();
    assert!(matches!(remote_err, CodemodeMcpError::RemoteFailed { .. }));
    assert!(err_taint.load(Ordering::SeqCst));
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 2);
}
