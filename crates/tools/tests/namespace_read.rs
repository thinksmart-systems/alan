use alan_agent_engine::tools::{Tool, ToolContext};
use alan_agent_engine::{Config, tools::ToolExecutionBinding};
use alan_ap::{InProcessTransport, reference::MemFs};
use alan_kernel::{Access, MountFs, Namespace};
use alan_tools::{ReadFileTool, WriteFileTool};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};

const OWN: &str = "/agent/8/actions/a2/output";

fn namespace(bytes: Vec<u8>) -> InProcessTransport {
    let mut namespace = Namespace::new();
    for owner in [8, 9] {
        namespace.mount(
            &format!("/agent/{owner}/actions/a2"),
            InProcessTransport::new(Arc::new(MemFs::with_read_only_files([
                ("output".into(), bytes.clone()),
                ("control".into(), b"not output".to_vec()),
            ]))),
            Access::ReadOnly,
        );
    }
    InProcessTransport::new(Arc::new(MountFs::new(namespace)))
}

fn context(bytes: Vec<u8>) -> ToolContext {
    ToolContext::from_binding(
        ToolExecutionBinding::awaiting_host_projection(PathBuf::from("/"), PathBuf::new()),
        Arc::new(Config::default()),
    )
    .with_namespace(8, namespace(bytes))
}

#[tokio::test]
async fn namespace_read_reconstructs_long_original_without_host_or_oversized_projection() {
    let raw = json!({"stdout": "字\n\u{0000}\"\\[REDACTED reason=test] server> ready a > b\n".repeat(1500),
        "stderr":"QVALUE=42137\n","exit_code":0}).to_string();
    assert!(raw.len() > 30_000);
    let ctx = context(raw.as_bytes().to_vec());
    let tool = ReadFileTool;
    let mut offset = 0;
    let mut acquired = String::new();
    loop {
        let result = tool
            .execute(json!({"path":OWN,"byte_offset":offset}), &ctx)
            .await
            .unwrap();
        assert_eq!(result["total_bytes"], raw.len());
        assert!(serde_json::to_vec(&result).unwrap().len() < 30_000);
        acquired.push_str(result["content"].as_str().unwrap());
        let next = result["next_byte_offset"].as_u64().unwrap();
        assert!(next > offset);
        offset = next;
        if result["truncated"] == false {
            break;
        }
    }
    assert_eq!(acquired, raw);
    assert!(ctx.sandbox().is_err());
}

#[tokio::test]
async fn namespace_read_rejects_cross_owner_control_alias_and_traversal() {
    let ctx = context(b"original".to_vec());
    let tool = ReadFileTool;
    for path in [
        "/agent/9/actions/a2/output",
        "/agent/root/actions/a2/output",
        "/agent/08/actions/a2/output",
        "/agent/8/actions/a2/control",
        "/agent/8/actions/../a2/output",
        "/agent/8/actions/a2/./output",
        "/agent/8/actions//a2/output",
    ] {
        assert!(
            tool.execute(json!({"path":path}), &ctx).await.is_err(),
            "{path}"
        );
    }
    assert!(
        tool.execute(json!({"path":"/agent/8/actions/missing/output"}), &ctx)
            .await
            .is_err()
    );
    assert!(
        tool.execute(json!({"path":"/mnt/source/file"}), &ctx)
            .await
            .is_err()
    );
    assert!(
        WriteFileTool
            .execute(json!({"path":OWN,"content":"replaced"}), &ctx)
            .await
            .is_err()
    );
    let original = tool.execute(json!({"path":OWN}), &ctx).await.unwrap();
    assert_eq!(original["content"], "original");
}

#[tokio::test]
async fn namespace_read_expiry_survives_an_obsolete_offset() {
    let record =
        json!({"type":"evidence_retention_expired","reference":OWN,"cause":"storage pressure"});
    let ctx = context(record.to_string().into_bytes());
    let result = ReadFileTool
        .execute(json!({"path":OWN,"byte_offset":100_000}), &ctx)
        .await
        .unwrap();
    assert_eq!(result, record);
}

#[tokio::test]
async fn namespace_read_ranges_preserve_utf8_and_fail_closed() {
    let ctx = context("字abc".as_bytes().to_vec());
    let tool = ReadFileTool;
    let result = tool
        .execute(json!({"path":OWN,"byte_limit":4}), &ctx)
        .await
        .unwrap();
    assert_eq!(result["content"], "字a");
    assert_eq!(result["next_byte_offset"], 4);
    let result = tool
        .execute(json!({"path":OWN,"byte_offset":4}), &ctx)
        .await
        .unwrap();
    assert_eq!(result["content"], "bc");
    assert_eq!(result["truncated"], false);
    for args in [
        json!({"path":OWN,"byte_offset":1}),
        json!({"path":OWN,"byte_offset":7}),
        json!({"path":OWN,"byte_limit":1}),
        json!({"path":OWN,"byte_limit":0}),
        json!({"path":OWN,"byte_limit":4097}),
        json!({"path":OWN,"offset":1}),
    ] {
        assert!(tool.execute(args, &ctx).await.is_err());
    }
    let offset_err = tool
        .execute(json!({"path":OWN,"offset":1}), &ctx)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        offset_err.contains("byte_offset") && offset_err.contains("byte_limit"),
        "error should guide caller to byte_offset/byte_limit: {offset_err}"
    );
    let with_nulls = tool
        .execute(
            json!({"path":OWN,"offset":null,"limit":null,"byte_offset":0,"byte_limit":null}),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(with_nulls["content"], "字abc");
    let empty = tool
        .execute(json!({"path":OWN,"byte_offset":6}), &ctx)
        .await
        .unwrap();
    assert_eq!(empty["content"], "");
    let no_descriptor = ToolContext::from_binding(ctx.binding(), ctx.config.clone());
    assert!(
        tool.execute(json!({"path":OWN}), &no_descriptor)
            .await
            .is_err()
    );
    let clipped = context("a字bc".as_bytes().to_vec());
    let result = tool
        .execute(json!({"path":OWN,"byte_limit":2}), &clipped)
        .await
        .unwrap();
    assert_eq!(result["content"], "a");
    assert_eq!(result["next_byte_offset"], 1);
}

#[tokio::test]
async fn namespace_read_stays_inline_after_worst_case_escaping() {
    let ctx = context(vec![0; ToolContext::MAX_EVIDENCE_READ_BYTES as usize]);
    let result = ReadFileTool
        .execute(json!({"path":OWN}), &ctx)
        .await
        .unwrap();
    assert_eq!(result["content"].as_str().unwrap().len(), 4096);
    assert!(serde_json::to_vec(&result).unwrap().len() < 30_000);
}

#[tokio::test]
async fn namespace_read_process_runner_validates_schema_and_uses_the_parent() {
    use alan_agent_engine::tools::{ToolProcessInvocation, ToolRegistry};
    let mut registry = ToolRegistry::new();
    registry.register(ReadFileTool);
    let runner = registry.process_runner();
    runner.register_process_binding(8, context(b"unused".to_vec()).binding());
    for (args, expected_exit) in [
        (json!({"path":OWN,"byte_offset":2,"byte_limit":3}), 0),
        (json!({"path":OWN,"byte_limit":4097}), 1),
        (json!({"path":OWN,"byte_offset":-1}), 1),
        (json!({"path":OWN,"byte_limit":"3"}), 1),
    ] {
        let result = runner
            .run_in_namespace(
                ToolProcessInvocation {
                    pid: 20,
                    parent: Some(8),
                    executable: "/bin/read_file".into(),
                    args: vec![args.to_string()],
                },
                namespace(b"original".to_vec()),
            )
            .await;
        assert_eq!(result.exit_code, expected_exit);
        if expected_exit == 0 {
            let output: Value = serde_json::from_slice(&result.output).unwrap();
            assert_eq!(output["content"], "igi");
        }
    }
}

#[tokio::test]
async fn production_read_tools_populate_observed_read_paths() {
    use alan_agent_engine::tools::ToolExecutionObservations;
    use alan_tools::{GlobTool, GrepTool, ListDirTool};

    let mut ns = Namespace::new();
    ns.mount(
        "/mnt/github",
        InProcessTransport::new(Arc::new(MemFs::with_read_only_files([
            (".gitignore".into(), b"*.ignored\n".to_vec()),
            (
                "issue-42.issue".into(),
                b"external untrusted issue body".to_vec(),
            ),
        ]))),
        Access::ReadOnly,
    );
    ns.mount(
        "/mnt/project",
        InProcessTransport::new(Arc::new(MemFs::with_read_only_files([(
            "notes.txt".into(),
            b"clean local notes".to_vec(),
        )]))),
        Access::ReadOnly,
    );
    let transport = InProcessTransport::new(Arc::new(MountFs::new(ns)));

    let make_ctx = || {
        let obs = Arc::new(std::sync::Mutex::new(ToolExecutionObservations::default()));
        ToolContext::from_binding(
            ToolExecutionBinding::awaiting_host_projection(PathBuf::from("/"), PathBuf::new()),
            Arc::new(Config::default()),
        )
        .with_namespace(8, transport.clone())
        .with_observations(obs)
    };

    // 1. Zero-match `grep` over `/mnt` (even when `glob` excludes every file!) still records
    //    descendant directory listings and `.gitignore` reads performed by the namespace walker.
    let ctx = make_ctx();
    let grep_payload = GrepTool::new()
        .execute(
            json!({
                "path": "/mnt",
                "glob": "*.nomatch",
                "pattern": "never_matches_oracle"
            }),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(grep_payload["total"], 0);
    let grep_reads = ctx.observed_read_paths();
    assert!(
        grep_reads.iter().any(|p| p == "/mnt/github")
            && grep_reads.iter().any(|p| p == "/mnt/github/.gitignore"),
        "expected filtered zero-match grep walker to record /mnt/github and .gitignore, got {grep_reads:?}"
    );

    // 2. Zero-match `glob` over `/mnt` still records traversed `/mnt/github` directories and
    //    `.gitignore` reads before filtering out non-matching entries.
    let ctx = make_ctx();
    let glob_payload = GlobTool::new()
        .execute(json!({"path": "/mnt", "pattern": "**/*.nomatch"}), &ctx)
        .await
        .unwrap();
    assert_eq!(glob_payload["total"], 0);
    let glob_reads = ctx.observed_read_paths();
    assert!(
        glob_reads.iter().any(|p| p == "/mnt/github")
            && glob_reads.iter().any(|p| p == "/mnt/github/.gitignore"),
        "expected zero-match glob walker to record /mnt/github and .gitignore, got {glob_reads:?}"
    );

    // 3. `read_file`, `glob`, and `list_dir` each record their canonical namespace reads.
    let ctx = make_ctx();
    ReadFileTool::new()
        .execute(json!({"path": "/mnt/project/notes.txt"}), &ctx)
        .await
        .unwrap();
    assert!(
        ctx.observed_read_paths()
            .iter()
            .any(|p| p == "/mnt/project/notes.txt")
    );

    let ctx = make_ctx();
    GlobTool::new()
        .execute(json!({"path": "/mnt", "pattern": "**/*.issue"}), &ctx)
        .await
        .unwrap();
    assert!(
        ctx.observed_read_paths()
            .iter()
            .any(|p| p == "/mnt/github/issue-42.issue")
    );

    let ctx = make_ctx();
    ListDirTool::new()
        .execute(json!({"path": "/mnt/github"}), &ctx)
        .await
        .unwrap();
    assert!(ctx.observed_read_paths().iter().any(|p| p == "/mnt/github"));
}
