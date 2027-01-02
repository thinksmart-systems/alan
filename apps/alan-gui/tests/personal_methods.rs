use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Stdio},
};

fn ask(request: Value) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_alan-gui"))
        .args(["--methods", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(request.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.success(), reply.get("error_code").is_none());
    reply
}

fn base() -> Value {
    json!({"definitions":{
        "high":{"input":"record","output":"bool","body":{"gt":[{"field":"n"},{"value":4}]}},
        "kept":{"input":"list","output":"list","body":{"filter":{"call":"high"}}},
        "report":{"input":"list","output":"list","body":{"pipe":[{"call":"kept"},{"group":{"field":"tag"}},
            {"map":{"record":{"key":{"field":"key"},"size":{"pipe":[{"field":"items"},"count"]}}}}]}}
    },"run":"report","examples":[{"run":"high","input":{"n":6},"want":true}]})
}

#[test]
fn another_process_can_reuse_a_proposal_and_detect_a_change_three_calls_away() {
    assert_eq!(ask(json!({"op":"discover"}))["effect"], "pure");
    let p = base();
    let before = ask(json!({"op":"inspect","program":p}));
    let mut q = before["program"].clone();
    q["definitions"]["high"]["body"]["gt"][1]["value"] = json!(2);
    let input = json!([{"tag":"B","n":7},{"tag":"A","n":3},{"tag":"B","n":5}]);
    let mut request =
        json!({"op":"propose","base":p,"if_revision":before["revision"],"program":q,"input":input});
    let reply = ask(request.clone());
    assert_eq!(reply["before"], json!([{"key":"B","size":2}]));
    assert_eq!(
        reply["result"],
        json!([{"key":"A","size":1},{"key":"B","size":2}])
    );
    let saved = &reply["proposal"];
    let after = ask(json!({"op":"inspect","program":saved}));
    assert_ne!(
        before["catalog"]["report"]["revision"],
        after["catalog"]["report"]["revision"]
    );
    assert_eq!(
        ask(json!({"op":"evaluate","program":saved,"input":input}))["result"],
        reply["result"]
    );
    request["if_revision"] = after["revision"].clone();
    assert_eq!(ask(request)["error_code"], "stale");
}

#[test]
fn reject_unknown_facts_bad_graphs_and_excess_work_without_partial_results() {
    for (body, code) in [
        (json!({"field":"absent"}), "missing_field"),
        (json!({"call":"high"}), "cycle"),
        (json!({"call":"absent"}), "missing_method"),
        (json!("count"), "type"),
        (json!({"value":false}), "example"),
        (json!({"exec":"anything"}), "format"),
    ] {
        let mut program = base();
        program["definitions"]["high"]["body"] = body;
        let reply = ask(json!({"op":"evaluate","program":program,"input":[]}));
        assert_eq!(reply["error_code"], code, "{reply}");
        assert!(reply.get("result").is_none());
    }
    let mut p = base();
    p["definitions"]["report"]["body"] =
        json!({"pipe":vec![json!({"map":{"record":{"a":"it","b":"it"}}});18]});
    assert_eq!(
        ask(json!({"op":"evaluate","program":p,"input":[1]}))["error_code"],
        "limit"
    );
}

fn unit(source: &str) -> Value {
    json!({"op":"build","program":{"definitions":{
        "unit":{"input":"int","output":"int","body":{"rust":source}},
        "pair":{"input":"int","output":"int","body":{"pipe":[{"call":"unit"},{"call":"unit"}]}}},
        "examples":[{"run":"unit","input":8,"want":9}],"run":"pair"},"input":10})
}

#[test]
fn ordinary_inspection_and_evaluation_never_compile_rust() {
    let mut request = unit("this isn't Rust");
    request["op"] = json!("evaluate");
    assert_eq!(ask(request.clone())["error_code"], "unbuilt");
    request["program"]["definitions"]["unit"]["body"] = json!({"pipe":[{"rust":"fn main(){}"}]});
    assert_eq!(ask(request.clone())["error_code"], "rust_definition");
    request["program"]["builds"] = json!({});
    assert_eq!(ask(request)["error_code"], "format");
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs rustup stable with wasm32-unknown-unknown and a real macOS sandbox"]
fn confined_builds_compose_and_refuse_bad_candidates() {
    // The host always supplies valid JSON. Exercise a malformed byte directly
    // in the compiled guest to ensure it returns the sentinel without a trap.
    let malformed = unit(
        r#"fn apply(s:&str)->String{
        let bad = [0xff_u8];
        if invoke(bad.as_ptr(),1) != 0 { return String::new() }
        (s.parse::<i64>().unwrap()+1).to_string()
    }"#,
    );
    assert_eq!(ask(malformed)["result"], 12);
    let request = unit("fn apply(s:&str)->String{(s.parse::<i64>().unwrap()+1).to_string()}");
    let result = ask(request.clone());
    assert_eq!(result["result"], 12, "{result}");
    let receipt = &result["catalog"]["unit"]["build"];
    assert_eq!(receipt["sha256"].as_str().unwrap().len(), 64);
    assert_eq!(ask(request)["catalog"]["unit"]["build"], *receipt);
    let outside = tempfile::NamedTempFile::new().unwrap();
    let read = format!(
        "fn apply(_:&str)->String{{include_str!({:?}).to_owned()}}",
        outside.path()
    );
    let denied = ask(unit(&read));
    assert_eq!(denied["error_code"], "build", "{denied}");
    // The public tool identifies the failing definition and sanitized OS denial
    // without exposing raw host filesystem or temporary directory paths.
    assert_eq!(denied["definition"], "unit");
    assert!(
        denied["message"]
            .as_str()
            .is_some_and(|m| m.contains("Operation not permitted")),
        "{denied}"
    );
    assert!(!denied.to_string().contains("/private/tmp"), "{denied}");
    assert!(
        !denied
            .to_string()
            .contains(outside.path().to_str().unwrap())
    );
    for (expr, code) in [
        ("loop {}", "trap"),
        ("\"3\".into()", "example"),
        ("\"true\".into()", "type"),
        ("\"a\".repeat(33000)", "limit"),
        ("\"a\".repeat(8_000_000)", "trap"),
        ("std::fs::read_to_string(\"/etc/hosts\").unwrap()", "trap"),
    ] {
        let r = ask(unit(&format!("fn apply(_:&str)->String{{{expr}}}")));
        assert_eq!(r["error_code"], code, "{r}");
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs the real confined wasm32 compiler"]
fn typed_functions_use_exact_values_and_reject_shape_changes() {
    let mut p = json!({"definitions":{
        "reverse":{"input":"list","output":"list","body":{"rust_fn":"fn apply(mut xs: Vec<i64>) -> Vec<i64> { xs.reverse(); xs }"}},
        "wrap":{"input":"list","output":"list","body":{"call":"reverse"}}
    },"run":"wrap","examples":[{"run":"reverse","input":[1,2],"want":[2,1]}]});
    let r = ask(json!({"op":"build","program":p,"input":[i64::MIN,0,i64::MAX]}));
    assert_eq!(r["result"], json!([i64::MAX, 0, i64::MIN]), "{r}");
    assert_eq!(r["proposal"], p);
    assert_eq!(
        ask(json!({"op":"build","program":p,"input":[true]}))["error_code"],
        "type"
    );
    p["definitions"]["reverse"]["body"]["rust_fn"] = json!("fn apply(x: Value) -> Value { x }");
    p["examples"][0]["want"] = json!([1, 2]);
    let xs = json!([{"text":"🌙\n","x":[true,-1]},false]);
    let r = ask(json!({"op":"build","program":p,"input":xs}));
    assert_eq!(r["result"], xs, "{r}");
    p["definitions"]["reverse"]["body"]["rust"] =
        json!("fn apply(_: &str) -> String { String::new() }");
    assert_eq!(
        ask(json!({"op":"build","program":p,"input":[]}))["error_code"],
        "format"
    );
}

#[cfg(target_os = "macos")]
fn typescript(code: &str) -> Value {
    json!({"op":"evaluate","input":4,"program":{"run":"next",
      "definitions":{"next":{"input":"int","output":"int","body":{"typescript":code}}},
      "examples":[{"run":"next","input":1,"want":2}]}})
}

#[cfg(target_os = "macos")]
#[test]
fn offline_functions_have_fresh_globals_precise_numbers_and_no_ambient_inputs() {
    let mut request = typescript("x => (globalThis.n = (globalThis.n || 0) + 1) + x");
    assert_eq!(ask(request.clone())["result"], 5);
    request["input"] = json!(i64::MAX);
    assert_eq!(ask(request)["error_code"], "precision");
    for code in [
        "x => Date.now()",
        "x => Math.random()",
        "x => alan.read('file')",
        "x => eval('1')",
        "x => { while(true) {} }",
        "x => 2 ** 53",
        "async x => x",
        "x => x.missing",
    ] {
        let r = ask(typescript(code));
        assert_eq!(r["error_code"], "typescript", "{code} {r}");
    }
    assert_eq!(
        ask(typescript("(x,c) => c('other',x)"))["error_code"],
        "missing_method"
    );
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires sandboxed wasm32 compiler"]
fn offline_typescript_and_rust_agree_and_compose_on_new_inputs() {
    let mut r = typescript("(x, call) => call('twice', x) / 2 + 1");
    r["op"] = json!("build");
    let p = &mut r["program"];
    p["definitions"]["next"]["body"]["imports"] = json!({"twice":"double"});
    p["definitions"]["double"] =
        json!({"input":"int","output":"int","body":{"rust_fn":"fn apply(x:i64)->i64 { x*2 }"}});

    p["definitions"]["compare"] = json!({"input":"list","output":"list","body":{
        "typescript":"(xs, call) => xs.map(x => [call('f',x),x+1])","imports":{"f":"next"}}});
    p["examples"] = json!([{"run":"next","input":1,"want":2},{"run":"double","input":-1,"want":-2},{"run":"compare","input":[1],"want":[[2,2]]}]);
    p["run"] = json!("compare");
    r["input"] = json!([-20, -9, 0, 3, 40]);
    let out = ask(r.clone());
    assert_eq!(
        out["result"],
        json!([[-19, -19], [-8, -8], [1, 1], [4, 4], [41, 41]]),
        "{out}"
    );
    r["program"]["definitions"]["next"]["body"]["imports"] = json!({"twice":"compare"});
    assert_eq!(ask(r)["error_code"], "cycle");
}

#[test]
fn modules_bind_private_calls_before_joining_even_if_names_overlap() {
    let module = |n| {
        json!({"definitions":{
        "local":{"input":"int","output":"int","body":{"value":n}},
        "main":{"input":"int","output":"int","body":{"call":"local"}}
    },"run":"main","examples":[{"run":"main","input":1,"want":n}]})
    };
    let mut r = json!({"op":"build","modules":{"a":module(3),"b":module(9)},"input":1,
        "program":{"definitions":{"sum":{"input":"int","output":"record",
             "body":{"record":{"first":{"call":"a"},"second":{"call":"b"}}}}},"run":"sum"}});
    let out = ask(r.clone());
    assert_eq!(out["result"], json!({"first":3,"second":9}));
    assert_eq!(out["catalog"]["b"]["calls"], json!(["b/local"]));
    assert_eq!(
        ask(json!({"op":"evaluate","program":out["proposal"],"input":8}))["result"],
        out["result"]
    );
    r["modules"]["b"]["definitions"]["main"]["body"]["call"] = json!("a");
    assert_eq!(ask(r.clone())["error_code"], "missing_method");
    r["modules"]["b"] = module(9);
    r["modules"]["a/local"] = module(0);
    assert_eq!(ask(r)["error_code"], "collision");
}
