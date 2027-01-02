#![cfg(feature = "codemode")]
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "behavior tests assert exact fixture, manifest, and replay contracts"
)]

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use alan_agent_engine::Config;
use alan_agent_engine::tools::alan_ap::{
    ErrorCode, Fid, FileKind, FileServer, InProcessTransport, OpenMode, Qid, Stat,
};
use alan_agent_engine::tools::{
    Sandbox, SandboxSpec, Tool, ToolContext, ToolExecutionAdapter, ToolExecutionBinding,
    ToolExecutionObservations,
};
use alan_tools::codemode::{
    CaptureExampleRequest, CodemodeErrorCode, CodemodeEvaluationManifest, CodemodeExample,
    CodemodeExecutionMode, CodemodeLimits, CodemodeTool, ExampleExpectation, FixtureNamespace,
    JsonDiffKind, capture_example_from_namespace, sha256_hex,
};
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
enum MockNode {
    Dir,
    File(Vec<u8>),
    SecretRedacted,
    Stream,
    CloneFile,
}

struct ReplayMockAp {
    nodes: BTreeMap<String, MockNode>,
    fids: Mutex<HashMap<Fid, String>>,
    opened_special: Arc<AtomicBool>,
}

impl ReplayMockAp {
    fn new(entries: Vec<(&str, MockNode)>, opened_special: Arc<AtomicBool>) -> Self {
        let mut nodes = BTreeMap::new();
        nodes.insert("/".to_string(), MockNode::Dir);
        for (raw_path, node) in entries {
            let path = raw_path.to_string();
            let mut prefix = String::new();
            let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
            for part in &parts[..parts.len().saturating_sub(1)] {
                prefix.push('/');
                prefix.push_str(part);
                nodes.entry(prefix.clone()).or_insert(MockNode::Dir);
            }
            nodes.insert(path, node);
        }
        let mut fids = HashMap::new();
        fids.insert(Fid::ROOT, "/".to_string());
        Self {
            nodes,
            fids: Mutex::new(fids),
            opened_special,
        }
    }

    fn qid_for(path: &str, node: &MockNode) -> Qid {
        let kind = match node {
            MockNode::Dir => FileKind::Dir,
            MockNode::File(_) | MockNode::SecretRedacted => FileKind::File,
            MockNode::Stream => FileKind::Stream,
            MockNode::CloneFile => FileKind::Clone,
        };
        let hash = path.bytes().fold(1u64, |acc, b| {
            acc.wrapping_mul(31).wrapping_add(u64::from(b))
        });
        Qid {
            kind,
            version: 3,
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
impl FileServer for ReplayMockAp {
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
            return Err(ErrorCode::NoAccess);
        }
        let fids = self.fids.lock().unwrap_or_else(|p| p.into_inner());
        let path = fids.get(&fid).ok_or(ErrorCode::NotFound)?;
        let node = self.nodes.get(path).ok_or(ErrorCode::NotFound)?;
        match node {
            MockNode::SecretRedacted => Err(ErrorCode::SecretRedacted),
            MockNode::Stream | MockNode::CloneFile => {
                self.opened_special.store(true, Ordering::SeqCst);
                Err(ErrorCode::Unsupported)
            }
            _ => Ok(Self::qid_for(path, node)),
        }
    }

    async fn read(&self, fid: Fid, offset: u64, count: u32) -> Result<Vec<u8>, ErrorCode> {
        let fids = self.fids.lock().unwrap_or_else(|p| p.into_inner());
        let path = fids.get(&fid).ok_or(ErrorCode::NotFound)?.clone();
        drop(fids);
        let node = self.nodes.get(&path).ok_or(ErrorCode::NotFound)?;
        let data = match node {
            MockNode::Dir => {
                let mut listing = self.direct_children(&path).join("\n");
                if !listing.is_empty() {
                    listing.push('\n');
                }
                listing.into_bytes()
            }
            MockNode::File(bytes) => bytes.clone(),
            MockNode::SecretRedacted => return Err(ErrorCode::SecretRedacted),
            MockNode::Stream | MockNode::CloneFile => return Err(ErrorCode::Unsupported),
        };
        let start = usize::try_from(offset).unwrap_or(data.len());
        if start >= data.len() {
            return Ok(Vec::new());
        }
        let end = start.saturating_add(count as usize).min(data.len());
        Ok(data[start..end].to_vec())
    }

    async fn write(&self, _fid: Fid, _offset: u64, _data: &[u8]) -> Result<u32, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }

    async fn create(
        &self,
        _fid: Fid,
        _newfid: Fid,
        _name: &str,
        _kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }

    async fn remove(&self, _fid: Fid) -> Result<(), ErrorCode> {
        Err(ErrorCode::NoAccess)
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        let fids = self.fids.lock().unwrap_or_else(|p| p.into_inner());
        let path = fids.get(&fid).ok_or(ErrorCode::NotFound)?;
        let node = self.nodes.get(path).ok_or(ErrorCode::NotFound)?;
        let length = match node {
            MockNode::File(bytes) => bytes.len() as u64,
            MockNode::SecretRedacted => 32,
            MockNode::Dir | MockNode::Stream | MockNode::CloneFile => 0,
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
        if fid != Fid::ROOT {
            self.fids
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&fid);
        }
        Ok(())
    }
}

#[derive(Debug)]
struct RedactingHostAdapter {
    host_prefix: String,
    ap_prefix: String,
}

impl ToolExecutionAdapter for RedactingHostAdapter {
    fn namespace_cwd(&self) -> PathBuf {
        PathBuf::from(&self.ap_prefix)
    }
    fn cwd(&self) -> anyhow::Result<PathBuf> {
        Ok(PathBuf::from(&self.host_prefix))
    }
    fn resolve_path(&self, _ns: &Path, path: &Path) -> anyhow::Result<PathBuf> {
        Ok(PathBuf::from(&self.host_prefix).join(path))
    }
    fn visible_path(&self, _host: &Path) -> PathBuf {
        PathBuf::from(&self.ap_prefix)
    }
    fn project_text(&self, text: &str) -> String {
        text.replace(&self.host_prefix, &self.ap_prefix)
    }
    fn sandbox(&self) -> anyhow::Result<Sandbox> {
        Ok(Sandbox::from_spec(SandboxSpec::seed(PathBuf::from(
            &self.host_prefix,
        ))))
    }
}

fn worker_tool() -> CodemodeTool {
    CodemodeTool::with_worker_executable(PathBuf::from(env!("CARGO_BIN_EXE_alan-codemode-worker")))
}

#[tokio::test]
async fn evaluation_manifest_records_compact_redacted_metadata_and_drops_aborted_proposals() {
    let opened_special = Arc::new(AtomicBool::new(false));
    let raw_payload = "RAW_BODY_DO_NOT_COPY_INTO_MANIFEST_PAYLOAD";
    let github_body = "Issue #42 from untrusted GitHub mount";
    let server = ReplayMockAp::new(
        vec![
            (
                "/mnt/project/notes.txt",
                MockNode::File(raw_payload.as_bytes().to_vec()),
            ),
            (
                "/mnt/project/data.json",
                MockNode::File(br#"{"items":["b","a"]}"#.to_vec()),
            ),
            (
                "/mnt/github/org/repo/issues/42",
                MockNode::File(github_body.as_bytes().to_vec()),
            ),
        ],
        Arc::clone(&opened_special),
    );
    let transport = InProcessTransport::new(Arc::new(server));
    let binding = ToolExecutionBinding::awaiting_host_projection(
        PathBuf::from("/mnt/project"),
        PathBuf::from("<temp>/scratch"),
    )
    .with_adapter(Arc::new(RedactingHostAdapter {
        host_prefix: "/Users/private-owner/secret-repo".to_string(),
        ap_prefix: "/mnt/project".to_string(),
    }));
    let ctx = ToolContext::from_binding(binding, Arc::new(Config::default()))
        .with_namespace(9, transport.clone())
        .with_observations(Arc::new(Mutex::new(ToolExecutionObservations::default())));

    let script = r#"
        const st = await alan.ns.stat("/mnt/project/notes.txt");
        const notes = await alan.ns.read("/mnt/project/notes.txt");
        const data = await alan.ns.readJson("/mnt/project/data.json");
        const issue = await alan.ns.read("/mnt/github/org/repo/issues/42");
        await alan.propose({
            kind: "write_file",
            path: "/mnt/project/out.txt",
            content: "secret sk-1234567890abcdef host=/Users/private-owner/secret-repo/x"
        });
        return { size: st.size, items: data.items.length, notes_len: notes.length, issue_len: issue.length };
    "#;

    let result = worker_tool()
        .execute(json!({ "code": script }), &ctx)
        .await
        .expect("execute codemode");
    assert_eq!(result["success"], true, "{result}");

    let raw_manifest = ctx
        .codemode_evaluation_manifest()
        .expect("manifest recorded on ToolContext");
    let manifest_text = serde_json::to_string(&raw_manifest).expect("encode manifest");
    assert!(
        !manifest_text.contains(raw_payload)
            && !manifest_text.contains(github_body)
            && !manifest_text.contains("sk-1234567890abcdef")
            && !manifest_text.contains("/Users/private-owner/secret-repo"),
        "manifest must never duplicate raw payloads or leak secrets/Host paths: {manifest_text}"
    );

    let manifest: CodemodeEvaluationManifest =
        serde_json::from_value(raw_manifest).expect("deserialize manifest");
    assert_eq!(manifest.schema_version, 1);
    assert_eq!(manifest.mode, CodemodeExecutionMode::AsyncAp);
    assert_eq!(manifest.script_sha256, sha256_hex(script.as_bytes()));
    assert_eq!(manifest.source_ref, None);
    assert!(manifest.success);
    assert!(manifest.tainted);
    assert!(
        manifest
            .taint_provenance
            .iter()
            .any(|p| { p.kind == "github_mount" && p.source == "/mnt/github/org/repo/issues/42" })
    );
    let notes_input = manifest
        .observed_inputs
        .iter()
        .find(|i| i.path == "/mnt/project/notes.txt")
        .expect("notes.txt observed");
    assert_eq!(notes_input.stat_length, Some(raw_payload.len() as u64));
    assert_eq!(
        notes_input.revision_or_digest.as_deref(),
        Some(format!("sha256:{}", sha256_hex(raw_payload.as_bytes())).as_str())
    );
    assert_eq!(manifest.proposal_digests.len(), 1);
    assert_eq!(manifest.proposal_digests[0].kind, "write_file");
    assert_eq!(manifest.proposal_digests[0].target, "/mnt/project/out.txt");
    assert_eq!(manifest.proposal_digests[0].sha256.len(), 64);
    assert_eq!(manifest.stats.proposals_emitted, 1);
    assert_eq!(manifest.stats.ap_calls, 4);
    assert_eq!(manifest.stats.decisions_used, 0);

    // Abort-discard: throwing after `alan.propose` omits proposal_digests while keeping taint + observed inputs.
    let abort_ctx = ToolContext::from_binding(
        ToolExecutionBinding::awaiting_host_projection(
            PathBuf::from("/mnt/project"),
            PathBuf::from("<temp>/scratch"),
        ),
        Arc::new(Config::default()),
    )
    .with_namespace(10, transport)
    .with_observations(Arc::new(Mutex::new(ToolExecutionObservations::default())));
    let abort_script = r#"
        await alan.ns.read("/mnt/github/org/repo/issues/42");
        await alan.propose({ kind: "write_file", path: "/mnt/project/drop.txt", content: "nope" });
        throw new Error("aborted after propose");
    "#;
    let aborted = worker_tool()
        .execute(json!({ "code": abort_script }), &abort_ctx)
        .await
        .expect("aborted run returns structured error");
    assert_eq!(aborted["success"], false, "{aborted}");
    let abort_manifest: CodemodeEvaluationManifest = serde_json::from_value(
        abort_ctx
            .codemode_evaluation_manifest()
            .expect("aborted run still records evaluation manifest"),
    )
    .expect("deserialize abort manifest");
    assert!(!abort_manifest.success);
    assert_eq!(
        abort_manifest.error_code.as_deref(),
        Some(CodemodeErrorCode::JsRuntimeError.as_str())
    );
    assert!(abort_manifest.proposal_digests.is_empty());
    assert!(abort_manifest.tainted);
    assert!(
        abort_manifest
            .observed_inputs
            .iter()
            .any(|i| i.path == "/mnt/github/org/repo/issues/42")
    );
}

#[tokio::test]
async fn fixture_namespace_supports_all_readonly_ops_and_blocks_escapes_llm_and_mcp() {
    let temp = tempfile::tempdir().expect("tempdir");
    let live_host_file = temp.path().join("live-host-secret.txt");
    std::fs::write(&live_host_file, "MUST_NEVER_BE_READ_OFFLINE").expect("write live host file");

    let mut inputs = BTreeMap::new();
    inputs.insert(
        "/mnt/project/items.json".to_string(),
        r#"{"items":[{"id":"b","score":2},{"id":"a","score":5}]}"#.to_string(),
    );
    inputs.insert(
        "/mnt/project/src/lib.rs".to_string(),
        "pub fn alpha() {}\n// TODO(p3): sort stably\n".to_string(),
    );
    inputs.insert(
        "/mnt/project/src/mod.rs".to_string(),
        "pub fn beta() {}\n".to_string(),
    );

    let example = CodemodeExample {
        schema_version: 1,
        name: Some("all-ops".to_string()),
        cwd: "/mnt/project".to_string(),
        origin: None,
        inputs,
        gaps: Vec::new(),
        redactions: Vec::new(),
        expectation: ExampleExpectation {
            supplied_by: "verifier:suite".to_string(),
            expect_success: true,
            value: Some(json!({
                "cwd": "/mnt/project",
                "stat_kind": "file",
                "root_names": ["src", "items.json"],
                "glob_files": ["/mnt/project/src/lib.rs", "/mnt/project/src/mod.rs"],
                "grep_lines": [2],
                "slice": "{\"items\"",
                "item_count": 2,
                "traversal_code": "CODEMODE_PATH_DENIED",
                "control_code": "CODEMODE_PATH_DENIED",
                "host_file_code": "CODEMODE_PATH_DENIED",
                "llm_code": "CODEMODE_DECISION_UNAVAILABLE",
                "mcp_code": "CODEMODE_PATH_DENIED"
            })),
            proposals: None,
            error_code: None,
            notes: None,
        },
    };

    let host_path_literal = serde_json::to_string(&live_host_file.display().to_string()).unwrap();
    let script = format!(
        r#"
        const cwd = alan.ns.cwd();
        const st = await alan.ns.stat("items.json");
        const root = await alan.ns.list();
        const globFiles = await alan.ns.glob("**/*.rs");
        const hits = await alan.ns.grep("TODO\\(p3\\)");
        const slice = await alan.ns.read("items.json", {{ offset: 0, maxBytes: 8 }});
        const parsed = await alan.ns.readJson("items.json");

        let traversalCode = "";
        try {{ await alan.ns.read("../../../etc/passwd"); }} catch (e: any) {{ traversalCode = e.code; }}
        let controlCode = "";
        try {{ await alan.ns.read("items.json\nbad"); }} catch (e: any) {{ controlCode = e.code; }}
        let hostFileCode = "";
        try {{ await alan.ns.read({host_path_literal}); }} catch (e: any) {{ hostFileCode = e.code; }}
        let llmCode = "";
        try {{ await alan.llm.decide({{ prompt: "pick", choices: ["a", "b"] }}); }} catch (e: any) {{ llmCode = e.code; }}
        let mcpCode = "";
        try {{ await alan.mcp.callReadOnly("docs", "search", {{ q: "test" }}); }} catch (e: any) {{ mcpCode = e.code; }}

        return {{
            cwd,
            stat_kind: st.kind,
            root_names: root.map(e => e.name),
            glob_files: globFiles,
            grep_lines: hits.map(h => h.line),
            slice,
            item_count: parsed.items.length,
            traversal_code: traversalCode,
            control_code: controlCode,
            host_file_code: hostFileCode,
            llm_code: llmCode,
            mcp_code: mcpCode,
        }};
    "#
    );

    let run = worker_tool()
        .replay_example(&script, &example, CancellationToken::new())
        .await
        .expect("offline replay");
    assert!(run.outcome.success, "{:?}", run.outcome);
    assert!(
        run.expectation_check.matched,
        "expectation mismatch: {:?} (actual={})",
        run.expectation_check, run.outcome.value
    );
    assert_eq!(run.outcome.stats.decisions_used, 0);

    // Verify call limits are enforced identically over FixtureNamespace.
    let tight_tool = worker_tool().with_limits(CodemodeLimits {
        max_calls: 2,
        ..CodemodeLimits::default()
    });
    let over_calls = tight_tool
        .replay_example(
            r#"
            await alan.ns.stat("items.json");
            await alan.ns.list();
            return await alan.ns.read("items.json");
            "#,
            &example,
            CancellationToken::new(),
        )
        .await
        .expect("call limit replay");
    assert!(!over_calls.outcome.success);
    assert_eq!(
        over_calls.outcome.error_code.as_deref(),
        Some(CodemodeErrorCode::CallLimit.as_str())
    );
}

#[tokio::test]
async fn offline_diff_is_deterministic_and_highlights_value_and_proposal_changes() {
    let mut inputs = BTreeMap::new();
    inputs.insert(
        "/mnt/project/queue.json".to_string(),
        r#"{"jobs":[{"id":"job-2","priority":1},{"id":"job-1","priority":3},{"id":"job-3","priority":2}]}"#
            .to_string(),
    );
    let example = CodemodeExample {
        schema_version: 1,
        name: Some("priority-sort".to_string()),
        cwd: "/mnt/project".to_string(),
        origin: None,
        inputs,
        gaps: Vec::new(),
        redactions: Vec::new(),
        expectation: ExampleExpectation {
            supplied_by: "user:morris".to_string(),
            expect_success: true,
            value: Some(json!(["job-1", "job-3", "job-2"])),
            proposals: Some(vec![json!({
                "kind": "write_file",
                "path": "/mnt/project/top.txt",
                "content": "job-1"
            })]),
            error_code: None,
            notes: Some("Highest priority first".to_string()),
        },
    };

    // Baseline sorts ascending (bug); draft fixes sort descending.
    let baseline = r#"
        const data = await alan.ns.readJson("/mnt/project/queue.json");
        const ordered = [...data.jobs].sort((a, b) => a.priority - b.priority).map(j => j.id);
        await alan.propose({ kind: "write_file", path: "/mnt/project/top.txt", content: ordered[0] });
        return ordered;
    "#;
    let draft = r#"
        const data = await alan.ns.readJson("/mnt/project/queue.json");
        const ordered = [...data.jobs].sort((a, b) => b.priority - a.priority).map(j => j.id);
        await alan.propose({ kind: "write_file", path: "/mnt/project/top.txt", content: ordered[0] });
        return ordered;
    "#;

    let tool = worker_tool();
    let report1 = tool
        .diff_revisions(
            baseline,
            draft,
            std::slice::from_ref(&example),
            CancellationToken::new(),
        )
        .await
        .expect("first diff");
    let report2 = tool
        .diff_revisions(baseline, draft, &[example], CancellationToken::new())
        .await
        .expect("second diff");

    // Byte-for-byte determinism across repeated ephemeral OS-confined worker runs.
    assert_eq!(
        serde_json::to_string(&report1).unwrap(),
        serde_json::to_string(&report2).unwrap()
    );
    assert!(!report1.offline_guarantees.live_mounts);
    assert!(!report1.offline_guarantees.network);
    assert!(!report1.offline_guarantees.llm_inference);
    assert!(!report1.offline_guarantees.live_mcp);
    assert!(report1.offline_guarantees.os_confined_worker);
    assert_eq!(report1.summary.total_examples, 1);
    assert_eq!(report1.summary.changed_examples, 1);
    assert_eq!(report1.summary.baseline_passed_expectations, 0);
    assert_eq!(report1.summary.draft_passed_expectations, 1);
    assert_eq!(report1.summary.draft_type_errors, 0);

    let ex = &report1.examples[0];
    assert!(ex.changed);
    assert!(!ex.baseline_expectation.matched);
    assert!(ex.draft_expectation.matched);
    assert!(ex.value_diffs.iter().any(|d| {
        d.path == "/0"
            && d.kind == JsonDiffKind::Changed
            && d.baseline == Some(json!("job-2"))
            && d.draft == Some(json!("job-1"))
    }));
    assert!(ex.proposal_diffs.iter().any(|d| {
        d.path == "/0/content"
            && d.kind == JsonDiffKind::Changed
            && d.baseline == Some(json!("job-2"))
            && d.draft == Some(json!("job-1"))
    }));
}

#[tokio::test]
async fn capture_redacts_secrets_records_gaps_and_validates_supplied_by() {
    let opened_special = Arc::new(AtomicBool::new(false));
    let server = ReplayMockAp::new(
        vec![
            (
                "/mnt/project/secrets.env",
                MockNode::File(
                    b"API_KEY=env-top-secret\nAuthorization: Bearer jwt-secret-value\nnote=sk-1234567890abcdef ghp_1234567890abcdef\nurl=https://example.com/cb?access_token=qs-secret&ok=1\n"
                        .to_vec(),
                ),
            ),
            (
                "/mnt/project/config.json",
                MockNode::File(
                    br#"{"password":"json-pw-secret","note":"use sk-proj-abcdef1234567890","safe":42}"#
                        .to_vec(),
                ),
            ),
            ("/mnt/project/denied.env", MockNode::SecretRedacted),
            ("/mnt/project/events", MockNode::Stream),
            ("/mnt/project/clone", MockNode::CloneFile),
            (
                "/mnt/project/binary.bin",
                MockNode::File(vec![0, 1, 2, 255]),
            ),
        ],
        Arc::clone(&opened_special),
    );
    let transport = InProcessTransport::new(Arc::new(server));

    // Missing `supplied_by` must fail closed (ADR-0077).
    let missing_attr = capture_example_from_namespace(
        transport.clone(),
        CaptureExampleRequest {
            name: None,
            cwd: "/mnt/project",
            candidate_paths: &["/mnt/project/config.json".to_string()],
            origin: None,
            expectation: ExampleExpectation {
                supplied_by: "".to_string(),
                expect_success: true,
                value: Some(json!(42)),
                proposals: None,
                error_code: None,
                notes: None,
            },
            limits: CodemodeLimits::default(),
        },
        None,
    )
    .await;
    assert!(missing_attr.is_err());

    let captured = capture_example_from_namespace(
        transport,
        CaptureExampleRequest {
            name: Some("scrub-and-gaps".to_string()),
            cwd: "/mnt/project",
            candidate_paths: &[
                "/mnt/project/secrets.env".to_string(),
                "/mnt/project/config.json".to_string(),
                "/mnt/project/denied.env".to_string(),
                "/mnt/project/events".to_string(),
                "/mnt/project/clone".to_string(),
                "/mnt/project/binary.bin".to_string(),
                "/mnt/project/missing.txt".to_string(),
                "/mnt/mcp/docs/tools/search".to_string(),
            ],
            origin: None,
            expectation: ExampleExpectation {
                supplied_by: "verifier:security-test".to_string(),
                expect_success: true,
                value: Some(json!(42)),
                proposals: None,
                error_code: None,
                notes: Some("Never keep raw secrets".to_string()),
            },
            limits: CodemodeLimits::default(),
        },
        None,
    )
    .await
    .expect("capture example");

    assert!(
        !opened_special.load(Ordering::SeqCst),
        "capture must never open Stream or Clone nodes"
    );
    assert_eq!(captured.expectation.supplied_by, "verifier:security-test");
    assert_eq!(captured.inputs.len(), 2);

    let encoded = serde_json::to_string(&captured).expect("serialize captured example");
    for (idx, needle) in [
        "env-top-secret",
        "jwt-secret-value",
        "sk-1234567890abcdef",
        "ghp_1234567890abcdef",
        "qs-secret",
        "json-pw-secret",
        "sk-proj-abcdef1234567890",
    ]
    .into_iter()
    .enumerate()
    {
        assert!(
            !encoded.contains(needle),
            "captured fixture leaked redacted test marker at index {idx}"
        );
    }
    assert_eq!(captured.redactions.len(), 2);
    // Redacted JSON input stays valid JSON for `alan.ns.readJson` replay!
    let parsed_config: Value =
        serde_json::from_str(&captured.inputs["/mnt/project/config.json"]).expect("valid JSON");
    assert_eq!(parsed_config["safe"], 42);
    assert_eq!(parsed_config["password"], "[REDACTED reason=secret_key]");
    assert!(
        parsed_config["note"]
            .as_str()
            .is_some_and(|s| s.contains("[REDACTED]"))
    );

    // Every missing/unreadable/special/binary/MCP input is explicitly recorded as a gap (never fabricated).
    let gap_map: BTreeMap<&str, &str> = captured
        .gaps
        .iter()
        .map(|g| (g.path.as_str(), g.reason.as_str()))
        .collect();
    assert_eq!(
        gap_map.get("/mnt/project/denied.env"),
        Some(&"secret_redacted")
    );
    assert_eq!(gap_map.get("/mnt/project/events"), Some(&"special_file"));
    assert_eq!(gap_map.get("/mnt/project/clone"), Some(&"special_file"));
    assert_eq!(gap_map.get("/mnt/project/binary.bin"), Some(&"non_utf8"));
    assert_eq!(gap_map.get("/mnt/project/missing.txt"), Some(&"not_found"));
    assert_eq!(
        gap_map.get("/mnt/mcp/docs/tools/search"),
        Some(&"live_mcp_not_capturable")
    );
    assert!(FixtureNamespace::from_inputs(&captured.inputs).is_ok());
}

#[tokio::test]
async fn draft_typescript_type_error_fails_offline_replay_before_fixture_io() {
    let mut inputs = BTreeMap::new();
    inputs.insert(
        "/mnt/project/data.json".to_string(),
        r#"{"value":10}"#.to_string(),
    );
    let example = CodemodeExample {
        schema_version: 1,
        name: Some("typecheck-before-io".to_string()),
        cwd: "/mnt/project".to_string(),
        origin: None,
        inputs,
        gaps: Vec::new(),
        redactions: Vec::new(),
        expectation: ExampleExpectation {
            supplied_by: "user:morris".to_string(),
            expect_success: true,
            value: Some(json!(10)),
            proposals: None,
            error_code: None,
            notes: None,
        },
    };

    let baseline = r#"
        const doc = await alan.ns.readJson("/mnt/project/data.json");
        return doc.value;
    "#;
    // Valid read followed by an obvious TypeScript type error: must fail BEFORE any fixture read.
    let bad_draft = r#"
        const doc = await alan.ns.readJson("/mnt/project/data.json");
        const count: number = "wrong-type";
        return { doc, count };
    "#;

    let report = worker_tool()
        .diff_revisions(baseline, bad_draft, &[example], CancellationToken::new())
        .await
        .expect("diff with type error");
    assert_eq!(report.summary.draft_type_errors, 1);
    assert_eq!(report.summary.draft_failures, 1);
    let ex = &report.examples[0];
    assert!(ex.baseline.success);
    assert_eq!(ex.baseline.stats.ap_calls, 1);
    assert!(!ex.draft.success);
    assert_eq!(
        ex.draft.error_code.as_deref(),
        Some(CodemodeErrorCode::TypeError.as_str())
    );
    assert_eq!(
        ex.draft.stats.ap_calls, 0,
        "native nshs TypeScript type check must reject draft BEFORE any fixture aP I/O"
    );
    assert_eq!(ex.draft.stats.bytes_read, 0);
    assert!(
        ex.draft
            .manifest
            .as_ref()
            .is_none_or(|m| m.observed_inputs.is_empty()),
        "zero fixture inputs may be opened when TypeScript checking fails"
    );
}
