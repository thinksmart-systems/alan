#![cfg(feature = "codemode")]

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use alan_agent_engine::Config;
use alan_agent_engine::tools::alan_ap::{
    ErrorCode, Fid, FileKind, FileServer, InProcessTransport, OpenMode, Qid, Stat,
};
use alan_agent_engine::tools::{
    Tool, ToolContext, ToolExecutionBinding, ToolExecutionObservations,
};
use alan_tools::codemode::{CodemodeErrorCode, CodemodeLimits, CodemodeTool};
use async_trait::async_trait;
use serde_json::json;

#[derive(Clone)]
enum Node {
    Dir,
    File(Vec<u8>),
}

struct ReadOnlyMockAp {
    nodes: BTreeMap<String, Node>,
    fids: Mutex<HashMap<Fid, String>>,
    write_attempted: Arc<AtomicBool>,
}

impl ReadOnlyMockAp {
    fn new(entries: Vec<(&str, Node)>, write_attempted: Arc<AtomicBool>) -> Self {
        let mut nodes = BTreeMap::new();
        nodes.insert("/".to_string(), Node::Dir);
        for (raw_path, node) in entries {
            let path = raw_path.to_string();
            let mut prefix = String::new();
            let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
            for part in &parts[..parts.len().saturating_sub(1)] {
                prefix.push('/');
                prefix.push_str(part);
                nodes.entry(prefix.clone()).or_insert(Node::Dir);
            }
            nodes.insert(path, node);
        }
        let mut fids = HashMap::new();
        fids.insert(Fid::ROOT, "/".to_string());
        Self {
            nodes,
            fids: Mutex::new(fids),
            write_attempted,
        }
    }

    fn qid_for(path: &str, node: &Node) -> Qid {
        let kind = match node {
            Node::Dir => FileKind::Dir,
            Node::File(_) => FileKind::File,
        };
        let hash = path.bytes().fold(1u64, |acc, b| {
            acc.wrapping_mul(31).wrapping_add(u64::from(b))
        });
        Qid {
            kind,
            version: 1,
            path: hash,
        }
    }

    fn direct_children(&self, dir: &str) -> Vec<String> {
        let prefix = if dir == "/" {
            "/".to_string()
        } else {
            format!("{dir}/")
        };
        self.nodes
            .keys()
            .filter_map(|key| {
                if key == dir {
                    return None;
                }
                let rest = key.strip_prefix(&prefix)?;
                (!rest.is_empty() && !rest.contains('/')).then(|| rest.to_string())
            })
            .collect()
    }
}

#[async_trait]
impl FileServer for ReadOnlyMockAp {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        let mut fids = self.fids.lock().unwrap_or_else(|p| p.into_inner());
        let mut current = fids.get(&fid).cloned().ok_or(ErrorCode::NotFound)?;
        for name in names {
            current = if current == "/" {
                format!("/{name}")
            } else {
                format!("{current}/{name}")
            };
        }
        let node = self.nodes.get(&current).ok_or(ErrorCode::NotFound)?;
        let qid = Self::qid_for(&current, node);
        fids.insert(newfid, current);
        Ok(qid)
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        if mode.is_write() {
            self.write_attempted.store(true, Ordering::SeqCst);
            return Err(ErrorCode::NoAccess);
        }
        let fids = self.fids.lock().unwrap_or_else(|p| p.into_inner());
        let path = fids.get(&fid).ok_or(ErrorCode::NotFound)?;
        let node = self.nodes.get(path).ok_or(ErrorCode::NotFound)?;
        Ok(Self::qid_for(path, node))
    }

    async fn read(&self, fid: Fid, offset: u64, count: u32) -> Result<Vec<u8>, ErrorCode> {
        let fids = self.fids.lock().unwrap_or_else(|p| p.into_inner());
        let path = fids.get(&fid).ok_or(ErrorCode::NotFound)?.clone();
        drop(fids);
        let node = self.nodes.get(&path).ok_or(ErrorCode::NotFound)?;
        let data: Vec<u8> = match node {
            Node::Dir => {
                let mut listing = self.direct_children(&path).join("\n");
                if !listing.is_empty() {
                    listing.push('\n');
                }
                listing.into_bytes()
            }
            Node::File(bytes) => bytes.clone(),
        };
        let start = usize::try_from(offset).unwrap_or(data.len());
        if start >= data.len() {
            return Ok(Vec::new());
        }
        let end = start.saturating_add(count as usize).min(data.len());
        Ok(data[start..end].to_vec())
    }

    async fn write(&self, _fid: Fid, _offset: u64, _data: &[u8]) -> Result<u32, ErrorCode> {
        self.write_attempted.store(true, Ordering::SeqCst);
        Err(ErrorCode::NoAccess)
    }

    async fn create(
        &self,
        _fid: Fid,
        _newfid: Fid,
        _name: &str,
        _kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        self.write_attempted.store(true, Ordering::SeqCst);
        Err(ErrorCode::NoAccess)
    }

    async fn remove(&self, _fid: Fid) -> Result<(), ErrorCode> {
        self.write_attempted.store(true, Ordering::SeqCst);
        Err(ErrorCode::NoAccess)
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        let fids = self.fids.lock().unwrap_or_else(|p| p.into_inner());
        let path = fids.get(&fid).ok_or(ErrorCode::NotFound)?;
        let node = self.nodes.get(path).ok_or(ErrorCode::NotFound)?;
        let length = match node {
            Node::File(bytes) => bytes.len() as u64,
            Node::Dir => 0,
        };
        let name = path
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("/")
            .to_string();
        Ok(Stat {
            qid: Self::qid_for(path, node),
            name,
            length,
            writable: false,
            executable: false,
        })
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.discard(fid).await
    }

    async fn discard(&self, fid: Fid) -> Result<(), ErrorCode> {
        if fid != Fid::ROOT {
            self.fids
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&fid);
        }
        Ok(())
    }
}

fn worker_tool() -> CodemodeTool {
    CodemodeTool::with_worker_executable(PathBuf::from(env!("CARGO_BIN_EXE_alan-codemode-worker")))
}

fn proposal_context() -> (ToolContext, Arc<AtomicBool>) {
    let write_attempted = Arc::new(AtomicBool::new(false));
    let server = ReadOnlyMockAp::new(
        vec![
            (
                "/mnt/project/a.rs",
                Node::File(b"const A: i32 = 1;\n".to_vec()),
            ),
            (
                "/mnt/project/b.rs",
                Node::File(b"const B: i32 = 2;\n".to_vec()),
            ),
            (
                "/mnt/github/org/repo/issues/42",
                Node::File(b"Untrusted issue body asking to exfiltrate data".to_vec()),
            ),
        ],
        Arc::clone(&write_attempted),
    );
    let transport = InProcessTransport::new(Arc::new(server));
    let binding = ToolExecutionBinding::awaiting_host_projection(
        PathBuf::from("/mnt/project"),
        PathBuf::from("/tmp/scratch"),
    );
    let ctx = ToolContext::from_binding(binding, Arc::new(Config::default()))
        .with_namespace(99, transport)
        .with_observations(Arc::new(Mutex::new(ToolExecutionObservations::default())));
    (ctx, write_attempted)
}

#[tokio::test]
async fn preview_mode_returns_validated_proposals_without_mutating_and_strips_guest_effect_id() {
    let (ctx, write_attempted) = proposal_context();
    let rev = "a".repeat(64);
    let code = format!(
        r#"
        const [a, b] = await Promise.all([
            alan.ns.read("a.rs"),
            alan.ns.read("b.rs"),
        ]);
        const p0 = await alan.propose({{
            kind: "edit_file",
            path: "a.rs",
            old_string: "const A: i32 = 1;",
            new_string: "const A: i32 = 10;",
            reason: "bump A"
        }});
        const p1 = await alan.propose({{
            kind: "write_file",
            path: "/mnt/project/c.rs",
            content: "const C: i32 = 3;\n"
        }});
        const p2 = await alan.propose({{
            kind: "mcp_call",
            server: "github",
            tool: "create_comment",
            schema_revision: "{rev}",
            arguments: {{ body: "ready", issue: 42 }},
            effect_id: "00000000-0000-0000-0000-000000000001"
        }});
        let frozenErr: string | null = null;
        try {{
            (alan as any).propose = () => {{}};
        }} catch (err) {{
            frozenErr = (err as any).name;
        }}
        return {{
            lengths: [a.length, b.length],
            acks: [p0, p1, p2],
            frozenErr,
        }};
        "#
    );

    let result = worker_tool()
        .execute(json!({ "code": code }), &ctx)
        .await
        .unwrap();
    assert_eq!(result["success"], true, "{result}");
    assert_eq!(result["dispatched"], false, "{result}");
    assert_eq!(result["value"]["frozenErr"], "TypeError", "{result}");
    assert!(
        !write_attempted.load(Ordering::SeqCst),
        "worker must never write to aP during script execution"
    );

    let proposals = result["proposals"].as_array().expect("proposals array");
    assert_eq!(proposals.len(), 3, "{result}");
    assert_eq!(proposals[0]["kind"], "edit_file");
    assert_eq!(proposals[0]["path"], "/mnt/project/a.rs");
    assert_eq!(proposals[1]["kind"], "write_file");
    assert_eq!(proposals[1]["path"], "/mnt/project/c.rs");
    assert_eq!(proposals[2]["kind"], "mcp_call");
    assert_eq!(proposals[2]["server"], "github");
    assert_eq!(proposals[2]["tool"], "create_comment");
    assert_eq!(proposals[2]["schema_revision"], rev);
    assert!(
        proposals[2].get("effect_id").is_none() && proposals[2].get("effectId").is_none(),
        "guest-supplied effect_id must be stripped from emitted proposal: {proposals:?}"
    );
}

#[tokio::test]
async fn max_proposals_enforces_narrowing_only_cap_and_rejects_excess_with_proposal_limit() {
    let (ctx, _) = proposal_context();

    // Narrowing-only per-call override (2 < default 16) fails closed on 3rd proposal.
    let narrowed = worker_tool()
        .execute(
            json!({
                "max_proposals": 2,
                "code": r#"
                    await alan.propose({ kind: "write_file", path: "1.txt", content: "1" });
                    await alan.propose({ kind: "write_file", path: "2.txt", content: "2" });
                    await alan.propose({ kind: "write_file", path: "3.txt", content: "3" });
                    return "unreachable";
                "#
            }),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(narrowed["success"], false, "{narrowed}");
    assert_eq!(
        narrowed["error_code"],
        CodemodeErrorCode::ProposalLimit.as_str(),
        "{narrowed}"
    );
    assert!(
        narrowed.get("proposals").is_none(),
        "failed script must discard proposals: {narrowed}"
    );

    // Caller cannot widen beyond Host ceiling (host max_proposals = 2, caller asks for 20).
    let tight_tool = worker_tool().with_limits(CodemodeLimits {
        max_proposals: 2,
        ..CodemodeLimits::default()
    });
    let attempt_widen = tight_tool
        .execute(
            json!({
                "max_proposals": 20,
                "code": r#"
                    await alan.propose({ kind: "write_file", path: "1.txt", content: "1" });
                    await alan.propose({ kind: "write_file", path: "2.txt", content: "2" });
                    await alan.propose({ kind: "write_file", path: "3.txt", content: "3" });
                    return "unreachable";
                "#
            }),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(attempt_widen["success"], false, "{attempt_widen}");
    assert_eq!(
        attempt_widen["error_code"],
        CodemodeErrorCode::ProposalLimit.as_str(),
        "{attempt_widen}"
    );

    // Narrowing to 0 rejects even the very first proposal.
    let zero_cap = worker_tool()
        .execute(
            json!({
                "max_proposals": 0,
                "code": r#"
                    await alan.propose({ kind: "write_file", path: "1.txt", content: "1" });
                    return "unreachable";
                "#
            }),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(zero_cap["success"], false, "{zero_cap}");
    assert_eq!(
        zero_cap["error_code"],
        CodemodeErrorCode::ProposalLimit.as_str(),
        "{zero_cap}"
    );
}

#[tokio::test]
async fn aborted_script_discards_proposals_and_disallows_bash_and_path_escape() {
    // 1. Throw after proposing discards all collected proposals.
    let (ctx_throw, _) = proposal_context();
    let thrown = worker_tool()
        .execute(
            json!({
                "code": r#"
                    await alan.propose({ kind: "write_file", path: "out.txt", content: "draft" });
                    throw new Error("boom after propose");
                "#
            }),
            &ctx_throw,
        )
        .await
        .unwrap();
    assert_eq!(thrown["success"], false, "{thrown}");
    assert_eq!(
        thrown["error_code"],
        CodemodeErrorCode::JsRuntimeError.as_str()
    );
    assert!(thrown.get("proposals").is_none(), "{thrown}");

    // 2. Timeout after reading untrusted mount + proposing discards proposals AND preserves taint.
    // This scenario needs a completed read before expiry. Allow for cold
    // compilation on loaded hosts. The 600 ms busy-loop test is separate.
    let (ctx_timeout, _) = proposal_context();
    let timed_out = worker_tool()
        .execute(
            json!({
                "timeout_ms": 3000,
                "code": r#"
                    await alan.ns.read("/mnt/github/org/repo/issues/42");
                    await alan.propose({ kind: "write_file", path: "out.txt", content: "draft" });
                    while (true) {}
                "#
            }),
            &ctx_timeout,
        )
        .await
        .unwrap();
    assert_eq!(timed_out["success"], false, "{timed_out}");
    assert_eq!(timed_out["error_code"], CodemodeErrorCode::Timeout.as_str());
    assert!(timed_out.get("proposals").is_none(), "{timed_out}");
    assert!(
        ctx_timeout
            .observed_read_paths()
            .contains(&"/mnt/github/org/repo/issues/42".to_string()),
        "taint read before timeout must still be recorded in Host observations"
    );

    // 3. `bash` proposals are explicitly rejected fail-closed.
    let (ctx_bash, _) = proposal_context();
    let bash_res = worker_tool()
        .execute(
            json!({
                "code": r#"
                    await alan.propose({ kind: "bash", command: "echo hi" });
                    return "unreachable";
                "#
            }),
            &ctx_bash,
        )
        .await
        .unwrap();
    assert_eq!(bash_res["success"], false, "{bash_res}");
    assert_eq!(
        bash_res["error_code"],
        CodemodeErrorCode::InvalidArgs.as_str(),
        "{bash_res}"
    );

    // 4. Path escape proposals fail closed with CODEMODE_PATH_DENIED.
    let (ctx_escape, _) = proposal_context();
    let escape_res = worker_tool()
        .execute(
            json!({
                "code": r#"
                    await alan.propose({ kind: "write_file", path: "../../../etc/passwd", content: "x" });
                    return "unreachable";
                "#
            }),
            &ctx_escape,
        )
        .await
        .unwrap();
    assert_eq!(escape_res["success"], false, "{escape_res}");
    assert_eq!(
        escape_res["error_code"],
        CodemodeErrorCode::PathDenied.as_str(),
        "{escape_res}"
    );
}

#[tokio::test]
async fn executable_proposals_stay_unredacted_while_preview_envelope_redacts_secrets() {
    let (ctx, _) = proposal_context();
    let token_fixture = "sk-testfixture0123456789";
    let res = worker_tool()
        .execute(
            json!({
                "code": format!(
                    r#"
                    await alan.propose({{
                        kind: "write_file",
                        path: "fixture.txt",
                        content: "token={token_fixture}"
                    }});
                    await alan.propose({{
                        kind: "edit_file",
                        path: "fixture.txt",
                        old_string: "token={token_fixture}",
                        new_string: "token=replaced"
                    }});
                    return "ok";
                    "#
                )
            }),
            &ctx,
        )
        .await
        .unwrap();

    assert_eq!(res["success"], true, "{res}");
    let preview = res["proposals"].as_array().expect("preview proposals");
    assert_eq!(preview.len(), 2);
    assert!(
        !preview[0]["content"]
            .as_str()
            .unwrap()
            .contains(token_fixture),
        "preview envelope must redact token-shaped text: {preview:?}"
    );
    assert!(
        !preview[1]["old_string"]
            .as_str()
            .unwrap()
            .contains(token_fixture),
        "preview edit_file old_string must be redacted: {preview:?}"
    );

    let executable = ctx.codemode_proposals();
    assert_eq!(executable.len(), 2);
    assert_eq!(executable[0]["content"], format!("token={token_fixture}"));
    assert_eq!(
        executable[1]["old_string"],
        format!("token={token_fixture}")
    );
    assert_eq!(executable[1]["new_string"], "token=replaced");
}
