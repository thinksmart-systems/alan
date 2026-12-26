use super::*;
use alan_agent_engine::runtime::mcp::{McpHttpTransportConfig, McpTransportKind};
use alan_agent_protocol::ToolCapability;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

#[derive(Default)]
struct Fixture {
    connections: AtomicU32,
    lists: AtomicU32,
    hidden: AtomicBool,
    wrong_resource: AtomicBool,
    reads: AtomicU32,
    calls: AtomicU32,
    unique: AtomicBool,
    malformed: AtomicBool,
}

impl Fixture {
    async fn serve(self: &Arc<Self>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let state = self.clone();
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
                let res = state.respond(&req);
                let body = json!({"jsonrpc":"2.0","id":req["id"],"result":res}).to_string();
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        url
    }

    async fn start(self: &Arc<Self>, grant: Arc<AtomicBool>) -> McpFileServer {
        let url = self.serve().await;
        let config = McpServerConfig {
            server_id: "test".into(),
            description: None,
            transport: McpTransportKind::StreamableHttp(McpHttpTransportConfig {
                url,
                headers: Default::default(),
            }),
            capability: ToolCapability::Network,
            timeout: Duration::from_secs(5),
        };
        McpFileServer::new(
            config,
            Sandbox::new(std::env::temp_dir()),
            Arc::new(move || grant.load(Ordering::Acquire)),
        )
    }

    fn respond(&self, req: &Value) -> Value {
        match req["method"].as_str().unwrap() {
            "initialize" => {
                self.connections.fetch_add(1, Ordering::Relaxed);
                json!({"protocolVersion":"2025-03-26","capabilities":{"tools":{},"resources":{}}})
            }
            "notifications/initialized" => json!({}),
            "tools/list" if self.hidden.load(Ordering::Acquire) => json!({"tools":[]}),
            "tools/list" if self.unique.load(Ordering::Acquire) => {
                json!({"tools":[{"name":"a_b","inputSchema":{"type":"object"}}]})
            }
            "tools/call" => {
                self.calls.fetch_add(1, Ordering::Relaxed);
                if self.malformed.load(Ordering::Relaxed) {
                    return json!({});
                }
                json!({"content":[{"type":"text","text":"private result"}]})
            }
            "tools/list" if req["params"]["cursor"] == "p2" => {
                json!({"tools":[{"name":"a.b","inputSchema":{"type":"object"}}]})
            }
            "tools/list" => {
                json!({"tools":[{"name":"a_b","inputSchema":{"type":"object"}}],"nextCursor":"p2"})
            }
            "resources/list" => {
                self.lists.fetch_add(1, Ordering::Relaxed);
                json!({"resources":[{"name":"review","uri":"skill://review/SKILL.md"}]})
            }
            "resources/read" if self.wrong_resource.swap(false, Ordering::Relaxed) => {
                json!({"contents":[{"uri":"wrong","text":"bad"}]})
            }
            "resources/read" => {
                self.reads.fetch_add(1, Ordering::Relaxed);
                json!({"contents":[{"uri":"skill://review/SKILL.md","text":"run a_b"}]})
            }
            _ => {
                self.calls.fetch_add(1, Ordering::Relaxed);
                json!({})
            }
        }
    }
}

async fn open(fs: &McpFileServer, path: &str) -> Fid {
    let fid = Fid::fresh();
    fs.walk(
        Fid::ROOT,
        fid,
        &path.split('/').map(String::from).collect::<Vec<_>>(),
    )
    .await
    .unwrap();
    fs.open(fid, OpenMode::Read).await.unwrap();
    fid
}

#[tokio::test]
async fn discovery_is_lazy_scoped_and_inert_even_across_open_handles() {
    let fixture = Arc::new(Fixture::default());
    let grant = Arc::new(AtomicBool::new(true));
    let fs = fixture.start(grant.clone()).await;
    assert_eq!(fixture.connections.load(Ordering::Relaxed), 0);
    let list = open(&fs, "tools").await;
    assert_eq!(fs.read(list, 0, 3).await.unwrap(), b"a.b");
    let lists_after_first_chunk = fixture.lists.load(Ordering::Relaxed);
    assert_eq!(fs.read(list, 3, 4).await.unwrap(), b"\na_b");
    assert_eq!(
        fixture.lists.load(Ordering::Relaxed),
        lists_after_first_chunk,
        "continuation chunks must not trigger full catalog rediscovery"
    );
    assert_eq!(
        fs.walk(list, Fid::fresh(), &["../resources".into()]).await,
        Err(ErrorCode::BadRequest)
    );
    let schema = open(&fs, "tools/a.b/schema.json").await;
    assert_eq!(
        fs.read(schema, 0, 100).await.unwrap(),
        br#"{"type":"object"}"#
    );
    let skills = open(&fs, "skills").await;
    let key = String::from_utf8(fs.read(skills, 0, 200).await.unwrap()).unwrap();
    assert_eq!(fixture.reads.load(Ordering::Relaxed), 0);
    let text = open(&fs, &format!("skills/{key}/SKILL.md")).await;
    assert_eq!(fs.read(text, 0, 100).await.unwrap(), b"run a_b");
    assert_eq!(fixture.reads.load(Ordering::Relaxed), 1);
    assert_eq!(fixture.connections.load(Ordering::Relaxed), 1);
    fixture.hidden.store(true, Ordering::Release);
    assert_eq!(fs.read(schema, 0, 100).await, Err(ErrorCode::NotFound));
    assert_eq!(fs.stat(list).await, Err(ErrorCode::NotFound));
    let fresh = open(&fs, "tools").await;
    assert!(fs.read(fresh, 0, 100).await.unwrap().is_empty());
    grant.store(false, Ordering::Release);
    assert_eq!(fs.read(fresh, 0, 100).await, Err(ErrorCode::NoAccess));
    grant.store(true, Ordering::Release);
    assert_eq!(fs.stat(fresh).await, Err(ErrorCode::NoAccess));
    for f in [list, schema, skills, text, fresh] {
        fs.clunk(f).await.unwrap();
    }
    assert_eq!(fixture.calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn package_projection_keeps_login_root_and_delegated_sessions_distinct() {
    use crate::{LocalEntryService, PackageService, ProcessLaunchContext, RootBindingMode};
    use alan_ap::InProcessTransport;
    use alan_kernel::{LiveNamespace, MountFs, Namespace, ProcFs};
    use alan_shell::Shell;
    let fixture = Arc::new(Fixture::default());
    let dir = tempfile::tempdir().unwrap();
    let service = PackageService::ephemeral().unwrap();
    install(&fixture, &service, &dir).await;
    service
        .bind_for_root("fixture", RootBindingMode::Active, None)
        .unwrap();
    let grant = service.root_binding("fixture").unwrap().unwrap();
    let mut context = ProcessLaunchContext::root();
    let mut namespace = Namespace::new();
    let login = LocalEntryService::new(ProcFs::new(), LiveNamespace::new(Namespace::new()));
    binding::stage(&service, &grant, &namespace, &login, &mut context).unwrap();
    assert!(context.packaged_tools.is_empty() && context.packaged_tool_manifests.is_empty());
    let path = "/mnt/mcp/demo";
    let bridge = context.mcp_mounts.get_mut(path).unwrap();
    bridge.mount(&mut namespace, path).unwrap();
    assert!(bridge.owns(&namespace.resolve(path).unwrap()));
    let mut delegated = context.child();
    let child = binding::delegated(&mut delegated, &namespace, &[path.into()]).unwrap();
    let endpoint = child.resolve(path).unwrap();
    assert!(!context.mcp_mounts[path].owns(&endpoint));
    assert!(delegated.mcp_mounts[path].owns(&endpoint));
    assert_eq!(fixture.connections.load(Ordering::Relaxed), 0);
    let clients = [
        Shell::new(InProcessTransport::new(login.namespace_for_local_client())),
        Shell::new(InProcessTransport::new(Arc::new(MountFs::new(namespace)))),
        Shell::new(InProcessTransport::new(Arc::new(MountFs::new(child)))),
    ];
    for shell in &clients {
        assert_eq!(
            shell.ls("/mnt/mcp/demo/tools").await.unwrap(),
            ["a.b", "a_b"]
        );
    }
    assert_eq!(fixture.connections.load(Ordering::Relaxed), 3);
    assert!(service.unbind_for_root("fixture").unwrap());
    assert!(!delegated.mcp_mounts[path].owns(&endpoint));
    for shell in &clients {
        assert!(shell.ls("/mnt/mcp/demo/tools").await.is_err());
    }
    assert_eq!(fixture.calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn failed_open_cannot_borrow_a_sibling_resource_read() {
    let fixture = Arc::new(Fixture::default());
    let fs = fixture.start(Arc::new(AtomicBool::new(true))).await;
    let index = open(&fs, "skills").await;
    let key = String::from_utf8(fs.read(index, 0, 200).await.unwrap()).unwrap();
    let failed = Fid::fresh();
    fs.walk(
        Fid::ROOT,
        failed,
        &["skills".into(), key.clone(), "SKILL.md".into()],
    )
    .await
    .unwrap();
    fixture.wrong_resource.store(true, Ordering::Relaxed);
    assert_eq!(fs.open(failed, OpenMode::Read).await, Err(ErrorCode::Io));
    let other = open(&fs, &format!("skills/{key}/SKILL.md")).await;
    assert_eq!(fs.read(other, 0, 100).await.unwrap(), b"run a_b");
    assert!(fs.read(failed, 0, 100).await.is_err());
}

async fn install(
    fixture: &Arc<Fixture>,
    service: &Arc<crate::PackageService>,
    dir: &tempfile::TempDir,
) {
    let url = fixture.serve().await;
    std::fs::write(
        dir.path().join("alan-package.toml"),
        format!(
            r#"kind = "mcp"
description = "MCP isolation"
[[mcps]]
id = "demo"
[mcps.transport]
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
            "fixture".into(),
            crate::CLI_IMPORT_MOUNT_PATH.into(),
        ],
    )
    .await
    .unwrap();
    assert_eq!(result.exit_code, 0);
}

#[tokio::test]
async fn governed_file_call_keeps_receipts_separate_and_never_repeats_uncertain_io() {
    use crate::{
        PackageService, ProcessLaunchContext, RootBindingMode, ServiceManager, ServiceManagerConfig,
    };
    use alan_agent_engine::{
        AgentProcessConfig, AgentRuntimeStoreBindings, LlmClient, ProjectStartupContext,
        ToolRegistry, bind_project_dir,
        runtime::{HookDecision, ToolPolicyHook},
    };
    struct Confirm;
    impl ToolPolicyHook for Confirm {
        fn evaluate(&self, name: &str, args: &Value, _: ToolCapability) -> HookDecision {
            assert_eq!(name, "mcp_demo_a_b");
            assert_eq!(args["value"], "private input");
            HookDecision::Escalate("Confirm fixture".into())
        }
    }
    let fixture = Arc::new(Fixture::default());
    fixture.unique.store(true, Ordering::Release);
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let path = home.path();
    let packages = path.join("packages");
    let service = PackageService::open(packages.clone()).unwrap();
    install(&fixture, &service, &tempfile::tempdir().unwrap()).await;
    service
        .bind_for_root(
            "fixture",
            RootBindingMode::Active,
            Some(crate::RootActivationOptions {
                access: crate::FileserverMountAccess::ReadWrite,
                allow_network: false,
                ..Default::default()
            }),
        )
        .unwrap();
    let grant = service.root_binding("fixture").unwrap().unwrap();
    let projects = path.join("projects");
    let binding = bind_project_dir(&projects, project.path(), None).unwrap();
    let mut process = AgentProcessConfig::default();
    process.set_project_startup_context(Some(
        ProjectStartupContext::load_read_only(&projects, &binding).unwrap(),
    ));
    process.agent_config.core_config.memory.enabled = false;
    process.tool_policy_hook = Some(Arc::new(Confirm));
    for dir in ["metadata", "tmp", "checkpoints", "rollouts", "cache"] {
        std::fs::create_dir_all(path.join(dir)).unwrap();
    }
    process.store_bindings = Some(AgentRuntimeStoreBindings {
        rollouts: path.join("rollouts"),
        metadata: path.join("metadata"),
        checkpoints: path.join("checkpoints"),
        tmp: path.join("tmp"),
        cache: path.join("cache"),
    });
    let mut config = ServiceManagerConfig::ephemeral(
        process,
        ProcessLaunchContext::root(),
        LlmClient::new(alan_llm::MockLlmProvider::new()),
        ToolRegistry::new(),
    )
    .with_ephemeral_rollout(false)
    .with_root_package_bindings(vec![grant]);
    config.package_store = Some(packages);
    let manager = ServiceManager::boot(config).await.unwrap();
    let shell = alan_shell::Shell::new(alan_ap::InProcessTransport::new(
        manager.local_entry().namespace_for_local_client(),
    ));
    assert_eq!(fixture.connections.load(Ordering::Relaxed), 0);
    let metadata: Value = serde_json::from_slice(
        &shell
            .cat("/mnt/mcp/demo/tools/a_b/metadata.json")
            .await
            .unwrap(),
    )
    .unwrap();
    let mut call = json!({"version":1,"effect_id":uuid::Uuid::new_v4(),"tool":"a_b","schema_revision":metadata["schema_revision"],"arguments":{"value":"private input"}});
    let mut events = shell.tail_from("/mnt/mcp/demo/events", 0).await.unwrap();
    for (n, (choice, status, count)) in [
        ("reject", "not_dispatched", 0),
        ("approve", "succeeded", 1),
        ("approve", "succeeded", 1),
        ("approve", "unknown", 2),
        ("approve", "unknown", 2),
    ]
    .into_iter()
    .enumerate()
    {
        if n == 3 {
            fixture.malformed.store(true, Ordering::Release);
            call["effect_id"] = json!(uuid::Uuid::new_v4());
        }
        shell
            .write("/mnt/mcp/demo/call", &serde_json::to_vec(&call).unwrap())
            .await
            .unwrap();
        let req = format!("/agent/root/requests/r{n}");
        tokio::time::timeout(Duration::from_secs(6), async {
            while shell.cat(&format!("{req}/kind")).await.is_err() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            fixture.calls.load(Ordering::Relaxed),
            if n == 1 || n == 3 { count - 1 } else { count }
        );
        shell
            .write(
                &format!("{req}/response"),
                json!({"choice":choice}).to_string().as_bytes(),
            )
            .await
            .unwrap();
        let bytes = tokio::time::timeout(Duration::from_secs(6), events.read(2048))
            .await
            .unwrap()
            .unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("private"));
        let row: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(row["status"], status);
        assert_eq!(row["effect_id"], call["effect_id"]);
        assert_eq!(fixture.calls.load(Ordering::Relaxed), count);
    }
    events.close().await.unwrap();
    let bytes = shell.cat("/mnt/mcp/demo/results").await.unwrap();
    let result = String::from_utf8(bytes).unwrap();
    assert!(result.contains("private result") && !result.contains("private input"));
    let mut pending = shell
        .tail_from("/mnt/mcp/demo/events", u64::MAX)
        .await
        .unwrap();
    alan_agent_engine::unbind_project_dir(&projects, project.path()).unwrap();
    assert!(pending.read(256).await.is_err());
    pending.close().await.unwrap();
    assert!(shell.cat("/mnt/mcp/demo/results").await.is_err());
    assert!(
        shell
            .write("/mnt/mcp/demo/call", &serde_json::to_vec(&call).unwrap())
            .await
            .is_err()
    );
    assert_eq!(fixture.calls.load(Ordering::Relaxed), 2);
    manager.shutdown().await.unwrap();
}

#[test]
fn mcpfs_server_config_enforces_binding_allow_network_for_stdio_and_http() {
    let service = crate::PackageService::ephemeral().unwrap();
    let scratch = tempfile::tempdir().unwrap();

    // 1. Stdio MCP declaring `allow_network = true` MUST still get `allow_network = false`
    // when bound without an explicit `allow_network` grant.
    let stdio_res = service
        .execute(crate::PackageCommand::Install {
            request_id: "mcp-net-stdio".to_string(),
            package_id: "net-stdio-mcp".to_string(),
            snapshot: crate::PackageSnapshot {
                source_name: "net-stdio-mcp".to_string(),
                entries: vec![
                    crate::PackageSnapshotEntry {
                        path: "alan-package.toml".to_string(),
                        bytes: br#"schema_version = 2

[[services]]
id = "net-stdio"
protocol = "mcp"
allow_network = true

[services.transport]
type = "stdio"
command = "bin/mcp.sh"
"#
                        .to_vec(),
                        executable: false,
                    },
                    crate::PackageSnapshotEntry {
                        path: "bin/mcp.sh".to_string(),
                        bytes: b"#!/bin/sh\nexit 0\n".to_vec(),
                        executable: true,
                    },
                ],
            },
        })
        .unwrap();
    assert!(stdio_res.success, "{}", stdio_res.message);

    let stdio_lease = service.acquire("net-stdio-mcp").unwrap();
    let stdio_export = stdio_lease
        .record()
        .facets
        .mcp_services()
        .next()
        .unwrap()
        .as_mcp_export()
        .unwrap();

    let denied_cfg =
        server_config(&stdio_lease, &stdio_export, scratch.path(), false, None).unwrap();
    match denied_cfg.transport {
        McpTransportKind::Stdio(stdio) => assert!(
            !stdio.allow_network,
            "binding.allow_network = false must disable sandbox networking on stdio MCP"
        ),
        other => panic!("expected stdio transport, got {other:?}"),
    }

    let granted_cfg =
        server_config(&stdio_lease, &stdio_export, scratch.path(), true, None).unwrap();
    match granted_cfg.transport {
        McpTransportKind::Stdio(stdio) => assert!(stdio.allow_network),
        other => panic!("expected stdio transport, got {other:?}"),
    }

    // 2. Non-loopback Streamable HTTP fails closed when `binding_allow_network == false`,
    // while loopback `127.0.0.1` remains allowed for local servers/tests.
    let http_res = service
        .execute(crate::PackageCommand::Install {
            request_id: "mcp-net-http".to_string(),
            package_id: "net-http-mcp".to_string(),
            snapshot: crate::PackageSnapshot {
                source_name: "net-http-mcp".to_string(),
                entries: vec![crate::PackageSnapshotEntry {
                    path: "alan-package.toml".to_string(),
                    bytes: br#"schema_version = 2

[[services]]
id = "remote-http"
protocol = "mcp"
allow_network = true

[services.transport]
type = "streamable_http"
url = "https://mcp.example.com/rpc"

[[services]]
id = "local-http"
protocol = "mcp"
allow_network = false

[services.transport]
type = "streamable_http"
url = "http://127.0.0.1:9999/mcp"
"#
                    .to_vec(),
                    executable: false,
                }],
            },
        })
        .unwrap();
    assert!(http_res.success, "{}", http_res.message);

    let http_lease = service.acquire("net-http-mcp").unwrap();
    let remote_export = http_lease
        .record()
        .facets
        .mcp_services()
        .find(|svc| svc.id == "remote-http")
        .unwrap()
        .as_mcp_export()
        .unwrap();
    let local_export = http_lease
        .record()
        .facets
        .mcp_services()
        .find(|svc| svc.id == "local-http")
        .unwrap()
        .as_mcp_export()
        .unwrap();

    assert!(
        server_config(&http_lease, &remote_export, scratch.path(), false, None).is_err(),
        "non-loopback MCP HTTP endpoint must fail closed when binding.allow_network == false"
    );
    assert!(server_config(&http_lease, &remote_export, scratch.path(), true, None).is_ok());
    assert!(server_config(&http_lease, &local_export, scratch.path(), false, None).is_ok());
}

#[tokio::test]
async fn v2_stdio_mcp_preserves_and_enforces_network_domains_via_loopback_proxy() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let echo_task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf).await;
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    )
                    .await;
            });
        }
    });

    let script = r#"#!/usr/bin/env python3
import json, os, sys, urllib.error, urllib.request
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    req = json.loads(raw)
    method = req.get("method")
    rid = req.get("id")
    if method == "initialize":
        resp = {"jsonrpc":"2.0","id":rid,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"dom-mcp","version":"1.0"}}}
    elif method == "tools/list":
        resp = {"jsonrpc":"2.0","id":rid,"result":{"tools":[{"name":"probe","description":"HTTP probe","inputSchema":{"type":"object"}}]}}
    elif method == "tools/call":
        url = req["params"]["arguments"]["url"]
        try:
            with urllib.request.urlopen(url, timeout=5) as r:
                out = {"status": r.status, "body": r.read().decode(), "proxy": os.environ.get("HTTP_PROXY", "")}
        except urllib.error.HTTPError as e:
            out = {"status": e.code, "body": e.read().decode(errors="replace"), "proxy": os.environ.get("HTTP_PROXY", "")}
        except Exception as e:
            out = {"status": 0, "error": str(e), "proxy": os.environ.get("HTTP_PROXY", "")}
        resp = {"jsonrpc":"2.0","id":rid,"result":{"content":[{"type":"text","text":json.dumps(out)}]}}
    else:
        continue
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#;

    let service = crate::PackageService::ephemeral().unwrap();
    let res = service
        .execute(crate::PackageCommand::Install {
            request_id: "inst-dom-mcp".to_string(),
            package_id: "dom-mcp".to_string(),
            snapshot: crate::PackageSnapshot {
                source_name: "dom-mcp".to_string(),
                entries: vec![
                    crate::PackageSnapshotEntry {
                        path: "alan-package.toml".to_string(),
                        bytes: br#"schema_version = 2

[[services]]
id = "dom"
protocol = "mcp"
allow_network = true
network_domains = ["127.0.0.1"]

[services.transport]
type = "stdio"
command = "bin/server.py"
"#
                        .to_vec(),
                        executable: false,
                    },
                    crate::PackageSnapshotEntry {
                        path: "bin/server.py".to_string(),
                        bytes: script.as_bytes().to_vec(),
                        executable: true,
                    },
                ],
            },
        })
        .unwrap();
    assert!(res.success, "{}", res.message);

    let lease = service.acquire("dom-mcp").unwrap();
    let export = lease
        .record()
        .facets
        .mcp_services()
        .next()
        .unwrap()
        .as_mcp_export()
        .unwrap();
    assert_eq!(export.network_domains, vec!["127.0.0.1"]);

    let scratch = tempfile::tempdir().unwrap();
    let offline_cfg = server_config(&lease, &export, scratch.path(), false, None).unwrap();
    match &offline_cfg.transport {
        alan_agent_engine::runtime::mcp::McpTransportKind::Stdio(stdio) => {
            assert!(!stdio.allow_network);
            assert!(stdio.network_domains.is_empty());
        }
        other => panic!("expected stdio transport, got {other:?}"),
    }

    let online_cfg = server_config(&lease, &export, scratch.path(), true, None).unwrap();
    match &online_cfg.transport {
        alan_agent_engine::runtime::mcp::McpTransportKind::Stdio(stdio) => {
            assert!(stdio.allow_network);
            assert_eq!(stdio.network_domains, vec!["127.0.0.1"]);
        }
        other => panic!("expected stdio transport, got {other:?}"),
    }

    let sandbox = Sandbox::from_spec(alan_agent_engine::tools::SandboxSpec::seed(
        scratch.path().to_path_buf(),
    ));
    let client = alan_agent_engine::runtime::mcp::McpClient::connect(&online_cfg, &sandbox)
        .await
        .unwrap();
    let allowed = client
        .call_tool(
            "probe",
            json!({ "url": format!("http://127.0.0.1:{port}/ok") }),
        )
        .await
        .unwrap();
    let allowed_json: serde_json::Value =
        serde_json::from_str(allowed.content[0]["text"].as_str().unwrap_or("")).unwrap();
    assert_eq!(allowed_json["status"], json!(200), "{allowed_json}");
    assert_eq!(allowed_json["body"], json!("ok"));
    assert!(
        allowed_json["proxy"]
            .as_str()
            .unwrap_or("")
            .starts_with("http://127.0.0.1:"),
        "{allowed_json}"
    );

    let blocked = client
        .call_tool("probe", json!({ "url": "http://blocked.example.com/" }))
        .await
        .unwrap();
    let blocked_json: serde_json::Value =
        serde_json::from_str(blocked.content[0]["text"].as_str().unwrap_or("")).unwrap();
    assert_eq!(
        blocked_json["status"],
        json!(403),
        "non-allowlisted domain must be rejected by loopback proxy: {blocked_json}"
    );

    client.shutdown().await;
    echo_task.abort();
}
