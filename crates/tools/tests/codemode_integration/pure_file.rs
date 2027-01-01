use super::*;
use serde_json::json;

fn file_context(cwd: &str) -> ToolContext {
    let opened_special = Arc::new(AtomicBool::new(false));
    let backing_file_bytes_read = Arc::new(AtomicUsize::new(0));
    let server = MockApServer::new(
        vec![
            (
                "/mnt/grants/me/transform.ts",
                Node::File(b"(xs: number[]): number[] => xs.filter(x => x > 1)".to_vec()),
            ),
            (
                "/mnt/grants/me/probe.ts",
                Node::File(
                    b"() => ({ alan: typeof globalThis.alan, date: typeof globalThis.Date, random: typeof globalThis.Math.random, performance: typeof globalThis.performance, console: typeof globalThis.console })"
                        .to_vec(),
                ),
            ),
            (
                "/mnt/grants/me/impure.ts",
                Node::File(b"(x: any) => alan.ns.read('config.json')".to_vec()),
            ),
            (
                "/mnt/grants/me/clock.ts",
                Node::File(b"(x: any) => globalThis.Date.now()".to_vec()),
            ),
            (
                "/mnt/grants/me/async.ts",
                Node::File(b"async x => x".to_vec()),
            ),
            (
                "/mnt/grants/me/big.ts",
                Node::File(b"() => 'x'.repeat(20000)".to_vec()),
            ),
            (
                "/mnt/grants/me/null.ts",
                Node::File(b"() => null".to_vec()),
            ),
        ],
        opened_special,
        backing_file_bytes_read,
    );
    let transport = InProcessTransport::new(Arc::new(server));
    let binding = ToolExecutionBinding::awaiting_host_projection(
        PathBuf::from(cwd),
        PathBuf::from("<temp>/scratch"),
    );
    ToolContext::from_binding(binding, Arc::new(Config::default()))
        .with_namespace(42, transport)
        .with_observations(Arc::new(Mutex::new(ToolExecutionObservations::default())))
}

#[tokio::test]
async fn pure_function_file_runs_once_without_namespace_and_reuses_check_command_source() {
    let ctx = file_context("/mnt/grants/me");
    let tool = worker_tool();

    let legacy = tool
        .execute(json!({"file":"transform.js","input":[]}), &ctx)
        .await
        .unwrap();
    assert_eq!(
        legacy["error_code"],
        CodemodeErrorCode::InvalidArgs.as_str()
    );
    assert!(ctx.observed_read_paths().is_empty());
    let result = tool
        .execute(json!({"file": "transform.ts", "input": [1, 2, 3]}), &ctx)
        .await
        .unwrap();
    assert_eq!(result["success"], true, "{result}");
    assert_eq!(result["value"], json!([2, 3]));
    assert_eq!(result["stats"]["ap_calls"], 0);
    assert_eq!(result["stats"]["bytes_read"], 0);
    assert!(
        ctx.observed_read_paths()
            .contains(&"/mnt/grants/me/transform.ts".to_string())
    );

    let probe = tool
        .execute(json!({"file": "probe.ts", "input": null}), &ctx)
        .await
        .unwrap();
    assert_eq!(probe["success"], true, "{probe}");
    assert_eq!(
        probe["value"],
        json!({
            "alan": "undefined",
            "date": "undefined",
            "random": "undefined",
            "performance": "undefined",
            "console": "undefined"
        })
    );

    for (file, input, expected) in [
        ("impure.ts", json!(null), CodemodeErrorCode::TypeError),
        ("clock.ts", json!(null), CodemodeErrorCode::JsRuntimeError),
        ("async.ts", json!(1), CodemodeErrorCode::JsSyntaxError),
    ] {
        let denied = tool
            .execute(json!({"file": file, "input": input}), &ctx)
            .await
            .unwrap();
        assert_eq!(denied["success"], false, "{file}: {denied}");
        assert_eq!(denied["error_code"], expected.as_str(), "{file}: {denied}");
    }

    let escape = tool
        .execute(json!({"file": "../outside.ts", "input": 1}), &ctx)
        .await
        .unwrap();
    assert_eq!(escape["success"], false, "{escape}");
    assert_eq!(escape["error_code"], CodemodeErrorCode::PathDenied.as_str());
}

#[tokio::test]
async fn pure_file_mode_requires_a_project_grant_before_namespace_access() {
    let tool = worker_tool();
    for cwd in ["/", "/mnt/grants"] {
        let ctx = file_context(cwd);
        let denied = tool
            .execute(json!({"file": "transform.ts", "input": [1, 2, 3]}), &ctx)
            .await
            .unwrap();
        assert_eq!(denied["success"], false, "{cwd}: {denied}");
        assert_eq!(
            denied["error_code"],
            CodemodeErrorCode::PathDenied.as_str(),
            "{cwd}: {denied}"
        );
        assert!(
            denied["message"]
                .as_str()
                .is_some_and(|m| m.contains("Open a project grant before running a file")),
            "{cwd}: expected project grant gate, got {denied}"
        );
        assert!(
            ctx.observed_read_paths().is_empty(),
            "{cwd}: namespace must not be read"
        );
    }
}

#[tokio::test]
async fn interrupted_pure_file_request_is_cancelled_before_namespace_access() {
    let ctx = file_context("/mnt/grants/me");
    let cancel = CancellationToken::new();
    cancel.cancel();
    let interrupted = worker_tool()
        .execute_with_cancel(
            json!({"file": "transform.ts", "input": [1, 2, 3]}),
            &ctx,
            cancel,
        )
        .await
        .unwrap();
    assert_eq!(interrupted["success"], false, "{interrupted}");
    assert_eq!(
        interrupted["error_code"],
        CodemodeErrorCode::Cancelled.as_str(),
        "{interrupted}"
    );
    assert!(
        interrupted["message"]
            .as_str()
            .is_some_and(|m| m.contains("cancelled before launch")),
        "expected pre-launch cancellation, got {interrupted}"
    );
    assert!(
        ctx.observed_read_paths().is_empty(),
        "cancelled request must not read the namespace"
    );
}

#[tokio::test]
async fn pure_file_output_is_bounded_and_truncated() {
    let ctx = file_context("/mnt/grants/me");
    let result = worker_tool()
        .execute(
            json!({"file": "big.ts", "input": null, "max_output_bytes": 1024}),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(result["success"], true, "{result}");
    assert_eq!(result["truncated"], true, "{result}");
    let value = result["value"].as_str().expect("truncated string preview");
    assert!(value.len() <= 1024, "bounded output: {}", value.len());
    assert!(value.ends_with("..."), "truncation suffix: {value}");
}

#[tokio::test]
async fn keep_command_refuses_inline_failed_truncated_and_unrepresentable_runs() {
    let ctx = file_context("/mnt/grants/me");
    let tool = worker_tool();

    // Inline code is never a portable command.
    let inline = tool
        .execute(json!({"code": "return 1;", "keep_command": true}), &ctx)
        .await
        .unwrap();
    assert_eq!(inline["success"], false, "{inline}");
    assert_eq!(
        inline["error_code"],
        CodemodeErrorCode::InvalidArgs.as_str(),
        "{inline}"
    );
    assert!(inline.get("command").is_none(), "{inline}");

    // A failed run keeps nothing.
    let failed = tool
        .execute(
            json!({"file": "impure.ts", "input": null, "keep_command": true}),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(failed["success"], false, "{failed}");
    assert!(failed.get("command").is_none(), "{failed}");

    // A truncated result cannot be a command example.
    let truncated = tool
        .execute(
            json!({"file": "big.ts", "input": null, "max_output_bytes": 1024, "keep_command": true}),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(truncated["success"], false, "{truncated}");
    assert_eq!(
        truncated["error_code"],
        CodemodeErrorCode::InvalidArgs.as_str(),
        "{truncated}"
    );
    assert!(truncated.get("command").is_none(), "{truncated}");
    assert!(
        !truncated.to_string().contains("'x'.repeat"),
        "refusal must not echo source: {truncated}"
    );

    // A null result cannot cross the pure worker's value boundary, so no
    // command is kept and the source is never echoed.
    let null = tool
        .execute(
            json!({"file": "null.ts", "input": null, "keep_command": true}),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(null["success"], false, "{null}");
    assert_eq!(
        null["error_code"],
        CodemodeErrorCode::JsRuntimeError.as_str(),
        "{null}"
    );
    assert_eq!(null["message"], "TypeScript evaluation failed", "{null}");
    assert!(null.get("command").is_none(), "{null}");
    assert!(null.get("proposal").is_none(), "{null}");
    assert!(
        !null.to_string().contains("() => null"),
        "refusal must not echo source: {null}"
    );
}

#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn keep_command_refuses_on_platforms_without_macos_command_checking() {
    let ctx = file_context("/mnt/grants/me");
    let result = worker_tool()
        .execute(
            json!({"file": "transform.ts", "input": [1, 2, 3], "keep_command": true}),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(result["success"], false, "{result}");
    assert_eq!(
        result["error_code"],
        CodemodeErrorCode::InvalidArgs.as_str(),
        "{result}"
    );
    assert!(result.get("command").is_none(), "{result}");
    assert!(result.get("proposal").is_none(), "{result}");
    assert_eq!(result["logs"], json!([]), "{result}");
    assert!(
        result["message"]
            .as_str()
            .is_some_and(|m| m.contains("requires macOS command checking")),
        "{result}"
    );
    assert!(
        !result.to_string().contains("xs.filter"),
        "refusal must not echo source: {result}"
    );
}

#[tokio::test]
async fn types_are_checked_before_even_the_first_read() {
    let (ctx, _, bytes) = test_context_with_metrics();
    let out = worker_tool()
        .execute(
            json!({"code": "await alan.ns.read('config.json');\nreturn await alan.ns.read(42);"}),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(
        out["error_code"],
        CodemodeErrorCode::TypeError.as_str(),
        "{out}"
    );
    assert_eq!(out["stats"]["ap_calls"], 0);
    assert_eq!(bytes.load(Ordering::SeqCst), 0);
    assert!(ctx.observed_read_paths().is_empty());
    assert!(
        out["message"]
            .as_str()
            .is_some_and(|m| m.contains("NSHS2001") && m.contains("2:")),
        "{out}"
    );
}
