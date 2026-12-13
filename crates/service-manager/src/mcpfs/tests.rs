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
    hidden: AtomicBool,
    reads: AtomicU32,
    calls: AtomicU32,
}

impl Fixture {
    async fn start(self: &Arc<Self>, grant: Arc<AtomicBool>) -> McpFileServer {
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
            "tools/list" if req["params"]["cursor"] == "p2" => {
                json!({"tools":[{"name":"a.b","inputSchema":{"type":"object"}}]})
            }
            "tools/list" => {
                json!({"tools":[{"name":"a_b","inputSchema":{"type":"object"}}],"nextCursor":"p2"})
            }
            "resources/list" => {
                json!({"resources":[{"name":"review","uri":"skill://review/SKILL.md"}]})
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
    assert_eq!(fs.read(list, 3, 4).await.unwrap(), b"\na_b");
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
