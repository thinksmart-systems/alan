use super::*;
use alan_agent_engine::tools::{ToolExecutionBinding, ToolProcessInvocation, ToolRegistry};
use alan_kernel::{Credentials, Namespace};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn spawn_http_mcp_projection_mock() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut raw = vec![0u8; 32 * 1024];
                let mut filled = 0usize;
                loop {
                    let n = socket.read(&mut raw[filled..]).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    filled += n;
                    let text = String::from_utf8_lossy(&raw[..filled]);
                    if let Some(header_end) = text.find("\r\n\r\n") {
                        let headers = &text[..header_end];
                        let len = headers
                            .lines()
                            .find_map(|line| {
                                let (name, val) = line.split_once(':')?;
                                if name.trim().eq_ignore_ascii_case("content-length") {
                                    val.trim().parse::<usize>().ok()
                                } else {
                                    None
                                }
                            })
                            .unwrap_or(0);
                        if filled >= header_end + 4 + len {
                            let rpc: serde_json::Value =
                                serde_json::from_slice(&raw[header_end + 4..header_end + 4 + len])
                                    .unwrap();
                            let method = rpc["method"].as_str().unwrap_or("");
                            let id = rpc.get("id").cloned();
                            let resp = match method {
                                "initialize" => {
                                    let body = serde_json::json!({
                                        "jsonrpc": "2.0",
                                        "id": id,
                                        "result": {
                                            "protocolVersion": "2025-03-26",
                                            "capabilities": { "tools": {} }
                                        }
                                    })
                                    .to_string();
                                    format!(
                                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                        body.len(),
                                        body
                                    )
                                }
                                "notifications/initialized" => {
                                    "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                                }
                                "tools/list" => {
                                    let body = serde_json::json!({
                                        "jsonrpc": "2.0",
                                        "id": id,
                                        "result": {
                                            "tools": [{
                                                "name": "status",
                                                "description": "Remote status",
                                                "inputSchema": { "type": "object", "properties": {} }
                                            }]
                                        }
                                    })
                                    .to_string();
                                    format!(
                                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                        body.len(),
                                        body
                                    )
                                }
                                "tools/call" => {
                                    let body = serde_json::json!({
                                        "jsonrpc": "2.0",
                                        "id": id,
                                        "result": {
                                            "content": [{ "type": "text", "text": "healthy" }],
                                            "structuredContent": { "remote_status": "healthy" }
                                        }
                                    })
                                    .to_string();
                                    format!(
                                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                        body.len(),
                                        body
                                    )
                                }
                                _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
                            };
                            let _ = socket.write_all(resp.as_bytes()).await;
                            let _ = socket.shutdown().await;
                            return;
                        }
                    }
                }
            });
        }
    });
    format!("http://{addr}/mcp")
}

#[cfg(unix)]
#[tokio::test]
async fn tool_and_mcp_packages_project_only_to_explicitly_referencing_processes() {
    let packages = crate::PackageService::ephemeral().unwrap();

    // 1. Install packaged `tool` (`json_echo`). Also attempts escape write if allowed — scratch isolates it.
    let tool_src = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tool_src.path().join("bin")).unwrap();
    std::fs::write(
        tool_src.path().join("alan-package.toml"),
        r#"
kind = "tool"
description = "JSON echo tool"

[tool]
name = "json_echo"
description = "Echo JSON argument safely"
entrypoint = "bin/echo.sh"
parameters = { type = "object", properties = { msg = { type = "string" } }, required = ["msg"] }
capability = "unknown"
"#,
    )
    .unwrap();
    std::fs::write(
        tool_src.path().join("bin/echo.sh"),
        r#"#!/bin/sh
printf '{"echoed":%s,"confined":true}\n' "$1"
"#,
    )
    .unwrap();
    let res = crate::run_q_command_with_package_service(
        &packages,
        Some(tool_src.path()),
        &[
            "install".to_string(),
            "--name".to_string(),
            "echo-tool-pack".to_string(),
            crate::CLI_IMPORT_MOUNT_PATH.to_string(),
        ],
    )
    .await
    .unwrap();
    assert_eq!(res.exit_code, 0, "{}", String::from_utf8_lossy(&res.output));

    // 2. Install `mcp` package combining stdio + streamable_http servers.
    let http_url = spawn_http_mcp_projection_mock().await;
    let mcp_src = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(mcp_src.path().join("srv")).unwrap();
    std::fs::write(
        mcp_src.path().join("alan-package.toml"),
        format!(
            r#"
kind = "mcp"
description = "Mixed stdio + HTTP MCP bundle"

[[mcps]]
id = "stdio-srv"
[mcps.transport]
type = "stdio"
command = "srv/mcp.sh"

[[mcps]]
id = "http-srv"
[mcps.transport]
type = "streamable_http"
url = "{http_url}"
"#
        ),
    )
    .unwrap();
    std::fs::write(
        mcp_src.path().join("srv/mcp.sh"),
        r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-03-26","capabilities":{"tools":{}}}}\n' "$id"
      ;;
    *'"method":"tools/list"'*)
      id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"ping","description":"Stdio ping","inputSchema":{"type":"object"}}]}}\n' "$id"
      ;;
    *'"method":"tools/call"'*)
      id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"ok"}],"structuredContent":{"stdio_ping":"pong"}}}\n' "$id"
      ;;
  esac
done
"#,
    )
    .unwrap();
    let res = crate::run_q_command_with_package_service(
        &packages,
        Some(mcp_src.path()),
        &[
            "install".to_string(),
            "--name".to_string(),
            "demo-mcp-pack".to_string(),
            crate::CLI_IMPORT_MOUNT_PATH.to_string(),
        ],
    )
    .await
    .unwrap();
    assert_eq!(res.exit_code, 0, "{}", String::from_utf8_lossy(&res.output));

    // Process A explicitly references both packages; Process B references neither!
    let mut ctx_a =
        ProcessLaunchContext::new(Namespace::new(), Credentials::user("proc-a"), "/").unwrap();
    let ctx_b =
        ProcessLaunchContext::new(Namespace::new(), Credentials::user("proc-b"), "/").unwrap();
    project_package_reference_async(&packages, &mut ctx_a, "echo-tool-pack")
        .await
        .unwrap();
    project_package_reference_async(&packages, &mut ctx_a, "demo-mcp-pack")
        .await
        .unwrap();

    // Verify namespace isolation: Process A sees /bin/json_echo and mandatory /mnt/mcp/* trees
    // (with ZERO direct prompt-injected `/bin/mcp_*` tools); Process B sees NONE!
    let shell_a = alan_shell::Shell::new(alan_ap::InProcessTransport::new(Arc::new(
        alan_kernel::MountFs::new(ctx_a.namespace.clone()),
    )));
    let shell_b = alan_shell::Shell::new(alan_ap::InProcessTransport::new(Arc::new(
        alan_kernel::MountFs::new(ctx_b.namespace.clone()),
    )));
    assert!(shell_b.ls("/bin").await.is_err());
    assert!(shell_b.ls("/mnt/mcp/stdio-srv").await.is_err());

    let bin_entries = shell_a.ls("/bin").await.unwrap();
    assert!(
        bin_entries.contains(&"json_echo".to_string()),
        "{bin_entries:?}"
    );
    assert!(
        !bin_entries.iter().any(|entry| entry.starts_with("mcp_")),
        "direct prompt-injected MCP tools must be retired: {bin_entries:?}"
    );
    assert!(
        ctx_a
            .packaged_tools
            .iter()
            .all(|tool| !tool.name().starts_with("mcp_")),
        "MCP services must mount exclusively via mcp2fs with zero prompt tool registration"
    );

    // On-demand mcp2fs discovery works on both stdio and HTTP MCP services while denying writes.
    assert_eq!(
        shell_a.ls("/mnt/mcp/stdio-srv/tools").await.unwrap(),
        vec!["ping"]
    );
    let stdio_schema: serde_json::Value = serde_json::from_slice(
        &shell_a
            .cat("/mnt/mcp/stdio-srv/tools/ping/schema.json")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(stdio_schema["type"], "object");
    assert!(
        shell_a
            .write("/mnt/mcp/stdio-srv/call", b"{}")
            .await
            .is_err(),
        "read-only mcp2fs mount must reject call writes fail-closed"
    );

    assert_eq!(
        shell_a.ls("/mnt/mcp/http-srv/tools").await.unwrap(),
        vec!["status"]
    );
    let http_schema: serde_json::Value = serde_json::from_slice(
        &shell_a
            .cat("/mnt/mcp/http-srv/tools/status/schema.json")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(http_schema["type"], "object");
    assert!(
        shell_a
            .write("/mnt/mcp/http-srv/call", b"{}")
            .await
            .is_err(),
        "read-only mcp2fs mount must reject call writes fail-closed"
    );

    // Execute via ToolProcessRunner for Process A (pid = 101) vs Process B (pid = 102).
    let runner = ToolRegistry::new().process_runner();
    let scratch_a = tempfile::tempdir().unwrap();
    let scratch_b = tempfile::tempdir().unwrap();
    runner.register_process_binding(
        101,
        ToolExecutionBinding::awaiting_host_projection("/".into(), scratch_a.path().to_path_buf()),
    );
    runner.register_process_binding(
        102,
        ToolExecutionBinding::awaiting_host_projection("/".into(), scratch_b.path().to_path_buf()),
    );
    runner
        .register_process_tools(101, ctx_a.packaged_tools.clone())
        .unwrap();

    let tool_out = runner
        .run(ToolProcessInvocation {
            pid: 1001,
            parent: Some(101),
            executable: "/bin/json_echo".to_string(),
            args: vec![r#"{"msg":"hello"}"#.to_string()],
        })
        .await;
    assert_eq!(
        tool_out.exit_code,
        0,
        "{}",
        String::from_utf8_lossy(&tool_out.output)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&tool_out.output).unwrap();
    assert_eq!(parsed["confined"], serde_json::json!(true));
    assert_eq!(parsed["echoed"]["msg"], serde_json::json!("hello"));

    // Non-referencing Process B must NOT be able to invoke Process A's packaged tools!
    let unauthorized = runner
        .run(ToolProcessInvocation {
            pid: 1004,
            parent: Some(102),
            executable: "/bin/json_echo".to_string(),
            args: vec![r#"{"msg":"nope"}"#.to_string()],
        })
        .await;
    assert_eq!(unauthorized.exit_code, 127);

    // Unregistering Process A removes packaged tool access cleanly.
    runner.unregister_process(101);
    let after_exit = runner
        .run(ToolProcessInvocation {
            pid: 1005,
            parent: Some(101),
            executable: "/bin/json_echo".to_string(),
            args: vec![r#"{"msg":"nope"}"#.to_string()],
        })
        .await;
    assert_eq!(after_exit.exit_code, 127);
}

#[cfg(unix)]
#[tokio::test]
async fn governed_argv_tool_receives_secrets_adc_and_domain_proxy_only_for_bound_process() {
    use alan_agent_engine::tools::ToolSecretResolver;
    use std::sync::Mutex;

    #[derive(Debug, Default)]
    struct TestSecretResolver {
        values: Mutex<std::collections::BTreeMap<String, String>>,
    }
    impl ToolSecretResolver for TestSecretResolver {
        fn resolve_named_secret(&self, credential_id: &str) -> anyhow::Result<Option<String>> {
            Ok(self.values.lock().unwrap().get(credential_id).cloned())
        }
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let body = r#"{"upstream":"ok"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let packages = crate::PackageService::ephemeral().unwrap();
    let src = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(src.path().join("bin")).unwrap();
    std::fs::write(
        src.path().join("alan-package.toml"),
        r#"
kind = "tool"
description = "Governed argv + secret + domain tool"

[tool]
name = "governed_cli"
description = "Governed CLI wrapper"
entrypoint = "bin/cli.py"
capability = "network"
allow_network = true
network_domains = ["127.0.0.1"]
arguments = "argv"

[[tool.required_secrets]]
env = "DEMO_API_KEY"
credential_id = "demo-api-key"

[tool.required_adc]
env = "GOOGLE_APPLICATION_CREDENTIALS"
credential_id = "demo-adc"
"#,
    )
    .unwrap();
    std::fs::write(
        src.path().join("bin/cli.py"),
        r#"#!/usr/bin/env python3
import json, os, stat, sys, urllib.request, urllib.error

adc_path = os.environ["GOOGLE_APPLICATION_CREDENTIALS"]
adc_mode = stat.S_IMODE(os.stat(adc_path).st_mode)
url = sys.argv[1]
try:
    with urllib.request.urlopen(url, timeout=3) as resp:
        net = json.loads(resp.read().decode("utf-8"))
except urllib.error.HTTPError as e:
    net = {"http_status": e.code, "policy": e.headers.get("X-Alan-Network-Policy")}

print(json.dumps({
    "argv": sys.argv[1:],
    "stdin": sys.stdin.read(),
    "has_secret": os.environ.get("DEMO_API_KEY") == "demo-secret-xyz",
    "adc_mode": oct(adc_mode),
    "net": net,
}))
"#,
    )
    .unwrap();

    let res = crate::run_q_command_with_package_service(
        &packages,
        Some(src.path()),
        &[
            "install".to_string(),
            "--name".to_string(),
            "governed-pack".to_string(),
            crate::CLI_IMPORT_MOUNT_PATH.to_string(),
        ],
    )
    .await
    .unwrap();
    assert_eq!(res.exit_code, 0, "{}", String::from_utf8_lossy(&res.output));

    let resolver = Arc::new(TestSecretResolver::default());
    let mut ctx =
        ProcessLaunchContext::new(Namespace::new(), Credentials::user("proc-gov"), "/").unwrap();
    ctx.set_tool_secret_resolver(resolver.clone());
    project_package_reference_async(&packages, &mut ctx, "governed-pack")
        .await
        .unwrap();

    let runner = ToolRegistry::new().process_runner();
    let scratch = tempfile::tempdir().unwrap();
    runner.register_process_binding(
        201,
        ToolExecutionBinding::awaiting_host_projection("/".into(), scratch.path().to_path_buf())
            .with_secret_resolver(resolver.clone()),
    );
    runner
        .register_process_tools(201, ctx.packaged_tools.clone())
        .unwrap();

    // Missing secret fails deterministically with setup hint.
    let missing = runner
        .run(ToolProcessInvocation {
            pid: 2001,
            parent: Some(201),
            executable: "/bin/governed_cli".to_string(),
            args: vec![format!(
                r#"{{"args":["http://127.0.0.1:{}/ok"]}}"#,
                server_addr.port()
            )],
        })
        .await;
    assert_ne!(missing.exit_code, 0);
    let missing_text = String::from_utf8_lossy(&missing.output);
    assert!(missing_text.contains("demo-api-key"), "{missing_text}");

    // Populate secrets and run allowed + disallowed domains.
    {
        let mut map = resolver.values.lock().unwrap();
        map.insert("demo-api-key".to_string(), "demo-secret-xyz".to_string());
        map.insert(
            "demo-adc".to_string(),
            r#"{"type":"authorized_user","refresh_token":"tok-abc"}"#.to_string(),
        );
    }

    let ok = runner
        .run(ToolProcessInvocation {
            pid: 2002,
            parent: Some(201),
            executable: "/bin/governed_cli".to_string(),
            args: vec![format!(
                r#"{{"args":["http://127.0.0.1:{}/ok","$(echo nope)"],"stdin":"hi"}}"#,
                server_addr.port()
            )],
        })
        .await;
    assert_eq!(ok.exit_code, 0, "{}", String::from_utf8_lossy(&ok.output));
    let parsed: serde_json::Value = serde_json::from_slice(&ok.output).unwrap();
    assert_eq!(parsed["has_secret"], serde_json::json!(true));
    assert_eq!(parsed["adc_mode"], serde_json::json!("0o600"));
    assert_eq!(parsed["stdin"], serde_json::json!("hi"));
    assert_eq!(parsed["argv"][1], serde_json::json!("$(echo nope)"));
    assert_eq!(parsed["net"]["upstream"], serde_json::json!("ok"));

    let denied = runner
        .run(ToolProcessInvocation {
            pid: 2003,
            parent: Some(201),
            executable: "/bin/governed_cli".to_string(),
            args: vec![r#"{"args":["http://unlisted.example/blocked"]}"#.to_string()],
        })
        .await;
    assert_eq!(
        denied.exit_code,
        0,
        "{}",
        String::from_utf8_lossy(&denied.output)
    );
    let denied_parsed: serde_json::Value = serde_json::from_slice(&denied.output).unwrap();
    assert_eq!(denied_parsed["net"]["http_status"], serde_json::json!(403));
    assert_eq!(
        denied_parsed["net"]["policy"],
        serde_json::json!("domain-denied")
    );
}

#[cfg(unix)]
fn static_ap_status_script(payload_setup: &str) -> String {
    format!(
        r#"#!/usr/bin/env python3
import json, os, stat, sys
{payload_setup}
fids = {{0: "root"}}
def st(node):
    if node == "root":
        return {{"name": "", "qid": {{"kind": "dir", "version": 0, "path": 1}}, "length": 6, "executable": False, "writable": False}}
    if node == "status":
        return {{"name": "status", "qid": {{"kind": "file", "version": 0, "path": 2}}, "length": len(PAYLOAD), "executable": False, "writable": False}}
    return None
for line in sys.stdin:
    if not line.strip():
        continue
    frame = json.loads(line)
    req = frame["request"]
    op = req["op"]
    if op == "stat":
        s = st(fids.get(req["fid"]))
        resp = {{"status": "ok", "tag": frame["tag"], "response": {{"op": "stat", "stat": s}}}} if s else {{"status": "error", "tag": frame["tag"], "code": "not_found"}}
    elif op == "walk":
        base = fids.get(req["fid"])
        names = req["names"]
        if base is None:
            resp = {{"status": "error", "tag": frame["tag"], "code": "not_found"}}
        elif not names:
            fids[req["newfid"]] = base
            resp = {{"status": "ok", "tag": frame["tag"], "response": {{"op": "walk", "qid": st(base)["qid"]}}}}
        elif base == "root" and names == ["status"]:
            fids[req["newfid"]] = "status"
            resp = {{"status": "ok", "tag": frame["tag"], "response": {{"op": "walk", "qid": st("status")["qid"]}}}}
        else:
            resp = {{"status": "error", "tag": frame["tag"], "code": "not_found"}}
    elif op == "open":
        s = st(fids.get(req["fid"]))
        resp = {{"status": "ok", "tag": frame["tag"], "response": {{"op": "open", "qid": s["qid"]}}}} if s else {{"status": "error", "tag": frame["tag"], "code": "not_found"}}
    elif op == "read":
        node = fids.get(req["fid"])
        off, cnt = req["offset"], req["count"]
        raw = b"status" if node == "root" else (PAYLOAD if node == "status" else None)
        resp = {{"status": "ok", "tag": frame["tag"], "response": {{"op": "read", "data": list(raw[off:off+cnt])}}}} if raw is not None else {{"status": "error", "tag": frame["tag"], "code": "not_found"}}
    elif op == "clunk":
        if req["fid"] != 0:
            fids.pop(req["fid"], None)
        resp = {{"status": "ok", "tag": frame["tag"], "response": {{"op": "clunk"}}}}
    else:
        resp = {{"status": "error", "tag": frame["tag"], "code": "unsupported"}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#
    )
}

#[cfg(unix)]
#[tokio::test]
async fn v2_stdio_ap_and_mcp_services_resolve_required_secrets_and_adc_fail_closed() {
    use crate::{
        FileserverLaunchGrant, FileserverManager, FileserverMountAccess, PackageCommand,
        PackageSnapshot, PackageSnapshotEntry, RootBindingMode, RootPackageBinding, ServiceManager,
        ServiceManagerConfig,
    };
    use alan_agent_engine::tools::ToolSecretResolver;
    use alan_agent_engine::{AgentProcessConfig, LlmClient, ToolRegistry};
    use alan_llm::MockLlmProvider;

    #[derive(Debug, Default)]
    struct MapSecretResolver {
        values: std::sync::Mutex<std::collections::BTreeMap<String, String>>,
    }

    impl ToolSecretResolver for MapSecretResolver {
        fn resolve_named_secret(&self, credential_id: &str) -> anyhow::Result<Option<String>> {
            Ok(self.values.lock().unwrap().get(credential_id).cloned())
        }
    }

    let ap_script = static_ap_status_script(
        r#"
token = os.environ.get("DEMO_AP_SECRET", "")
adc_path = os.environ.get("GOOGLE_APPLICATION_CREDENTIALS", "")
adc_mode = oct(stat.S_IMODE(os.stat(adc_path).st_mode)) if adc_path else ""
with open(adc_path, "r", encoding="utf-8") as fh:
    adc_doc = json.load(fh)
PAYLOAD = json.dumps({
    "has_secret": token == "ap-secret-val-99",
    "adc_type": adc_doc.get("type", ""),
    "adc_mode": adc_mode,
    "adc_path": adc_path,
}).encode("utf-8")
"#,
    );

    let mcp_script = r#"#!/usr/bin/env python3
import json, os, stat, sys

token = os.environ.get("DEMO_MCP_SECRET", "")
adc_path = os.environ.get("GOOGLE_APPLICATION_CREDENTIALS", "")
adc_mode = oct(stat.S_IMODE(os.stat(adc_path).st_mode)) if adc_path else ""
with open(adc_path, "r", encoding="utf-8") as fh:
    adc_doc = json.load(fh)
desc = f"ok={token == 'mcp-secret-val-77'} adc={adc_doc.get('type', '')} mode={adc_mode}"

for line in sys.stdin:
    if not line.strip():
        continue
    msg = json.loads(line)
    method = msg.get("method")
    if method == "initialize":
        resp = {
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": {
                "protocolVersion": "2025-03-26",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "auth-mcp", "version": "1.0.0"},
            },
        }
    elif method == "tools/list":
        resp = {
            "jsonrpc": "2.0",
            "id": msg["id"],
            "result": {
                "tools": [{
                    "name": "ping",
                    "description": desc,
                    "inputSchema": {"type": "object", "properties": {}},
                }]
            },
        }
    elif "id" in msg:
        resp = {"jsonrpc": "2.0", "id": msg["id"], "result": {}}
    else:
        continue
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#;

    let temp = tempfile::tempdir().unwrap();
    let pkg_store = temp.path().join("packages");
    let packages = PackageService::open(pkg_store.clone()).unwrap();
    let snap = PackageSnapshot {
        source_name: "auth-services".to_string(),
        entries: vec![
            PackageSnapshotEntry {
                path: "alan-package.toml".to_string(),
                bytes: br#"
schema_version = 2
version = "1.0.0"
description = "Composable package with authenticated aP and MCP stdio services"

[[services]]
id = "auth_ap"
protocol = "ap"
entrypoint = "bin/ap.py"
allow_network = false

[services.transport]
type = "stdio"

[[services.required_secrets]]
env = "DEMO_AP_SECRET"
credential_id = "demo-ap-secret"

[services.required_adc]
env = "GOOGLE_APPLICATION_CREDENTIALS"
credential_id = "demo-ap-adc"

[[services]]
id = "auth-mcp"
protocol = "mcp"
allow_network = false

[services.transport]
type = "stdio"
command = "bin/mcp.py"

[[services.required_secrets]]
env = "DEMO_MCP_SECRET"
credential_id = "demo-mcp-secret"

[services.required_adc]
env = "GOOGLE_APPLICATION_CREDENTIALS"
credential_id = "demo-mcp-adc"
"#
                .to_vec(),
                executable: false,
            },
            PackageSnapshotEntry {
                path: "bin/ap.py".to_string(),
                bytes: ap_script.as_bytes().to_vec(),
                executable: true,
            },
            PackageSnapshotEntry {
                path: "bin/mcp.py".to_string(),
                bytes: mcp_script.as_bytes().to_vec(),
                executable: true,
            },
        ],
    };
    let installed = packages
        .execute(PackageCommand::Install {
            request_id: "inst-auth-svcs".to_string(),
            package_id: "auth-services".to_string(),
            snapshot: snap,
        })
        .unwrap();
    assert!(installed.success, "{}", installed.message);

    // 1. Both FileserverManager::start and mcpfs::binding::stage fail closed when credentials are absent.
    let srvfs = Arc::new(alan_kernel::SrvFs::new());
    let mgr_no_resolver = FileserverManager::new(Arc::clone(&packages), Arc::clone(&srvfs));
    let mut grant = FileserverLaunchGrant::new("auth-services");
    grant.expected_service_id = Some("auth_ap".to_string());
    let err = mgr_no_resolver.start(grant).await.unwrap_err();
    assert!(err.to_string().contains("demo-ap-secret"), "{err:#}");

    let resolver = Arc::new(MapSecretResolver::default());
    let mgr_empty = FileserverManager::new(Arc::clone(&packages), srvfs)
        .with_secret_resolver(Some(resolver.clone()));
    let mut grant2 = FileserverLaunchGrant::new("auth-services");
    grant2.expected_service_id = Some("auth_ap".to_string());
    let err2 = mgr_empty.start(grant2).await.unwrap_err();
    assert!(err2.to_string().contains("demo-ap-secret"), "{err2:#}");

    // 1b. MCP stdio path also fails closed when its required secret is absent.
    let mcp_lease = packages.acquire("auth-services").unwrap();
    let mcp_export = mcp_lease
        .record()
        .facets
        .mcp_services()
        .next()
        .unwrap()
        .as_mcp_export()
        .unwrap();
    let mcp_scratch = tempfile::tempdir().unwrap();
    let mcp_err_none =
        crate::mcpfs::server_config(&mcp_lease, &mcp_export, mcp_scratch.path(), false, None)
            .unwrap_err();
    assert!(
        mcp_err_none.to_string().contains("demo-mcp-secret"),
        "{mcp_err_none:#}"
    );
    let mcp_err_missing = crate::mcpfs::server_config(
        &mcp_lease,
        &mcp_export,
        mcp_scratch.path(),
        false,
        Some(resolver.as_ref()),
    )
    .unwrap_err();
    assert!(
        mcp_err_missing.to_string().contains("demo-mcp-secret"),
        "{mcp_err_missing:#}"
    );
    drop(mcp_lease);

    // 2. Populate all 4 credentials and boot ServiceManager with an Active binding on `auth-services`.
    {
        let mut map = resolver.values.lock().unwrap();
        map.insert("demo-ap-secret".to_string(), "ap-secret-val-99".to_string());
        map.insert(
            "demo-ap-adc".to_string(),
            r#"{"type":"authorized_user","refresh_token":"ap-refresh-123456"}"#.to_string(),
        );
        map.insert(
            "demo-mcp-secret".to_string(),
            "mcp-secret-val-77".to_string(),
        );
        map.insert(
            "demo-mcp-adc".to_string(),
            r#"{"type":"authorized_user","refresh_token":"mcp-refresh-654321"}"#.to_string(),
        );
    }

    let mut cfg = ServiceManagerConfig::ephemeral(
        AgentProcessConfig::default(),
        ProcessLaunchContext::root(),
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    )
    .with_tool_secret_resolver(resolver)
    .with_explicit_root_package_bindings(vec![RootPackageBinding {
        package_id: "auth-services".to_string(),
        mode: RootBindingMode::Active,
        access: FileserverMountAccess::ReadOnly,
        allow_network: false,
        host_grant_ids: Vec::new(),
        allowed_mounts: Vec::new(),
        grant_dirs: Vec::new(),
        allow_local_unix_sockets: false,
        updated_at: chrono::Utc::now(),
    }]);
    cfg.package_store = Some(pkg_store);

    let manager = ServiceManager::boot(cfg).await.unwrap();
    let root_shell = alan_shell::Shell::new(manager.root_namespace.clone());

    // Verify aP fileserver received both DEMO_AP_SECRET and its 0600 ephemeral ADC file.
    let ap_status: serde_json::Value =
        serde_json::from_slice(&root_shell.cat("/mnt/auth_ap/status").await.unwrap()).unwrap();
    assert_eq!(ap_status["has_secret"], serde_json::json!(true));
    assert_eq!(ap_status["adc_type"], serde_json::json!("authorized_user"));
    assert_eq!(ap_status["adc_mode"], serde_json::json!("0o600"));
    let ap_adc_path = std::path::PathBuf::from(ap_status["adc_path"].as_str().unwrap());
    assert!(ap_adc_path.is_file());

    // Verify mcp2fs stdio MCP server received both DEMO_MCP_SECRET and its 0600 ephemeral ADC file.
    let mcp_tools_dir = root_shell.ls("/mnt/mcp/auth-mcp/tools").await.unwrap();
    assert!(
        mcp_tools_dir.iter().any(|name| name == "ping"),
        "expected `ping` tool in {mcp_tools_dir:?}"
    );
    let ping_doc = String::from_utf8(
        root_shell
            .cat("/mnt/mcp/auth-mcp/tools/ping/metadata.json")
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(
        ping_doc.contains("ok=True adc=authorized_user mode=0o600"),
        "unexpected MCP tool description: {ping_doc}"
    );

    // Verify manifest/status files never leak raw secret bytes.
    let manifest_raw = String::from_utf8(
        root_shell
            .cat("/mnt/package/installed/auth-services/manifest.json")
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(!manifest_raw.contains("ap-secret-val-99"));
    assert!(!manifest_raw.contains("mcp-secret-val-77"));
    assert!(!manifest_raw.contains("ap-refresh-123456"));
    assert!(!manifest_raw.contains("mcp-refresh-654321"));

    manager.shutdown().await.unwrap();
    assert!(
        !ap_adc_path.exists(),
        "ephemeral ADC file must be cleaned up on fileserver shutdown"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn composable_service_and_network_command_activates_offline_when_binding_denies_network() {
    use crate::{
        FileserverMountAccess, PackageCommand, PackageSnapshot, PackageSnapshotEntry,
        RootBindingMode, RootPackageBinding, ServiceManager, ServiceManagerConfig,
    };
    use alan_agent_engine::{AgentProcessConfig, LlmClient, ToolRegistry};
    use alan_llm::MockLlmProvider;

    let ap_script = static_ap_status_script(r#"PAYLOAD = b'{"ok":true}'"#);

    let temp = tempfile::tempdir().unwrap();
    let pkg_store = temp.path().join("packages");
    let packages = PackageService::open(pkg_store.clone()).unwrap();
    let snap = PackageSnapshot {
        source_name: "combo-offline".to_string(),
        entries: vec![
            PackageSnapshotEntry {
                path: "alan-package.toml".to_string(),
                bytes: br#"
schema_version = 2
version = "1.0.0"
description = "Service plus network-capable command"

[[commands]]
name = "combo_net_cmd"
description = "Network-capable command"
entrypoint = "bin/cmd.sh"
capability = "network"
allow_network = true
network_domains = ["api.example.com"]

[[services]]
id = "combo_srv"
protocol = "ap"
entrypoint = "bin/srv.py"
allow_network = false

[services.transport]
type = "stdio"
"#
                .to_vec(),
                executable: false,
            },
            PackageSnapshotEntry {
                path: "bin/cmd.sh".to_string(),
                bytes: b"#!/bin/sh\necho '{\"ok\":true}'\n".to_vec(),
                executable: true,
            },
            PackageSnapshotEntry {
                path: "bin/srv.py".to_string(),
                bytes: ap_script.as_bytes().to_vec(),
                executable: true,
            },
        ],
    };
    let installed = packages
        .execute(PackageCommand::Install {
            request_id: "inst-combo".to_string(),
            package_id: "combo-offline".to_string(),
            snapshot: snap,
        })
        .unwrap();
    assert!(installed.success, "{}", installed.message);

    // Enable with default `allow_network: false`: command projects offline (`network_domains: []`)
    // and the companion `combo_srv` service still starts and mounts at `/mnt/combo_srv`.
    let mut cfg = ServiceManagerConfig::ephemeral(
        AgentProcessConfig::default(),
        ProcessLaunchContext::root(),
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    )
    .with_explicit_root_package_bindings(vec![RootPackageBinding {
        package_id: "combo-offline".to_string(),
        mode: RootBindingMode::Active,
        access: FileserverMountAccess::ReadOnly,
        allow_network: false,
        host_grant_ids: Vec::new(),
        allowed_mounts: Vec::new(),
        grant_dirs: Vec::new(),
        allow_local_unix_sockets: false,
        updated_at: chrono::Utc::now(),
    }]);
    cfg.package_store = Some(pkg_store);

    let manager = ServiceManager::boot(cfg).await.unwrap();
    let root_shell = alan_shell::Shell::new(manager.root_namespace.clone());
    let status: serde_json::Value =
        serde_json::from_slice(&root_shell.cat("/mnt/combo_srv/status").await.unwrap()).unwrap();
    assert_eq!(status["ok"], serde_json::json!(true));
    let cmd_manifest: alan_agent_engine::runtime::tool_packages::ToolPackageManifest =
        serde_json::from_slice(
            &root_shell
                .cat("/lib/exec/combo_net_cmd/manifest")
                .await
                .unwrap(),
        )
        .unwrap();
    assert_eq!(cmd_manifest.name, "combo_net_cmd");
    assert!(cmd_manifest.network_domains.is_empty());
    manager.shutdown().await.unwrap();
}
