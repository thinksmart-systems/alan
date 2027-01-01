use super::*;

#[tokio::test]
async fn dynamic_arguments_are_checked_before_broker_io() {
    let (ctx, _) = test_context();
    let result = worker_tool()
        .execute(
            json!({"code": r#"
        const bad: any = 7;
        let caught = 0;
        try { await alan.ns.read(bad); } catch { caught++; }
        try { await alan.ns.grep("x", bad); } catch { caught++; }
        try { await alan.propose(bad); } catch { caught++; }
        return caught;
    "#}),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(result["value"], 3, "{result}");
    assert_eq!(result["stats"]["ap_calls"], 0);
    assert!(ctx.observed_read_paths().is_empty());
}

#[tokio::test]
async fn depth_limits_apply_across_both_sides_of_an_await() {
    let (ctx, _) = test_context();
    let script = json!({"code":r#"
        function f(n:number):number {return n===0 ? 0 : 1+f(n-1);}
        const x=f(6);
        await alan.ns.stat("config.json");
        return x+f(78);
    "#});
    for (bytes, expected) in [(64 << 10, false), (128 << 10, true)] {
        let tool = worker_tool().with_limits(CodemodeLimits {
            stack_bytes: bytes,
            ..CodemodeLimits::default()
        });
        let r = tool.execute(script.clone(), &ctx).await.unwrap();
        assert_eq!(r["success"], expected, "{r}");
        assert_eq!(r["stats"]["ap_calls"], 1);
        if expected {
            assert_eq!(r["value"], 84);
        } else {
            assert_eq!(r["error_code"], CodemodeErrorCode::JsRuntimeError.as_str());
        }
    }
}

#[tokio::test]
async fn idle_unresolved_promise_respects_deadline() {
    let (ctx, _) = test_context();
    let r = worker_tool()
        .execute(
            json!({"code":"return await new Promise<number>(() => {});","timeout_ms":1100}),
            &ctx,
        )
        .await
        .unwrap();
    assert_eq!(r["error_code"], CodemodeErrorCode::Timeout.as_str(), "{r}");
}

#[tokio::test]
async fn typed_tuples_materialize_dynamic_results_before_numeric_work() {
    let (ctx, _) = test_context();
    let script = r#"
        async function values(s: string): Promise<any> { return JSON.parse(s); }
        const [left, right]: [number[], number[]] = await Promise.all([
            values("[10,4,7]"), values("[3,1]")
        ]);
        const sum = (xs: number[]) => xs.reduce((x, y) => x + y, 0);
        return [left[0], right[0], sum(left) - sum(right)];
    "#;
    let r = worker_tool()
        .execute(json!({"code": script}), &ctx)
        .await
        .unwrap();
    assert_eq!(r["value"], json!([10, 3, 17]), "{r}");
}

#[tokio::test]
async fn script_diagnostics_retain_the_reason_without_choosing_a_host_error_code() {
    let (ctx, _) = test_context();
    let r = worker_tool()
        .execute(
            json!({"code":r#"
                const err: any = new Error("Missing required column");
                err.code = "CODEMODE_TIMEOUT";
                throw err;
            "#}),
            &ctx,
        )
        .await
        .unwrap();
    assert_err_code(&r, CodemodeErrorCode::JsRuntimeError);
    assert!(
        r["message"]
            .as_str()
            .unwrap()
            .contains("Missing required column"),
        "{r}"
    );
}
