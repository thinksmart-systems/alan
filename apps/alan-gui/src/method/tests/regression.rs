//! Regression: helper calls from TypeScript and typed Rust must fit the
//! desktop's 128-row bound while runaway work stays bounded.
use serde_json::{Value, json};
use std::process::Command;
#[cfg(target_os = "macos")]
use std::{
    path::PathBuf,
    process::Child,
    time::{Duration, Instant},
};

const TOOL: &str = env!("CARGO_BIN_EXE_personal-method");

fn ask(request: Value) -> Value {
    let out = Command::new(TOOL)
        .arg(request.to_string())
        .output()
        .unwrap();
    let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        out.status.success(),
        reply.get("error_code").is_none(),
        "{reply}"
    );
    reply
}

#[cfg(target_os = "macos")]
struct Workshop {
    child: Child,
    dir: PathBuf,
    _tmp: tempfile::TempDir,
}

#[cfg(target_os = "macos")]
impl Workshop {
    fn start() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("work");
        let child = Command::new(TOOL)
            .arg("--workshop")
            .arg(&dir)
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !dir.join("ready").is_file() {
            assert!(Instant::now() < deadline, "workshop did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        Self {
            child,
            dir,
            _tmp: tmp,
        }
    }

    fn ask(&self, request: Value) -> Value {
        let out = Command::new(TOOL)
            .current_dir(&self.dir)
            .arg(request.to_string())
            .output()
            .unwrap();
        let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            out.status.success(),
            reply.get("error_code").is_none(),
            "{reply}"
        );
        reply
    }

    fn ask_raw(&self, request: Value) -> Value {
        let out = Command::new(TOOL)
            .current_dir(&self.dir)
            .arg(request.to_string())
            .output()
            .unwrap();
        serde_json::from_slice(&out.stdout).unwrap()
    }
}

#[cfg(target_os = "macos")]
impl Drop for Workshop {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn legacy_program() -> Value {
    json!({
        "run": "transform",
        "definitions": {
            "step": {"input":"int","output":"int","body":"it"},
            "transform": {"input":"list","output":"list","body":{"map":{"call":"step"}}}
        },
        "examples": [
            {"run":"step","input":1,"want":1},
            {"run":"transform","input":[1],"want":[1]}
        ]
    })
}

#[test]
fn legacy_maps_preserve_exact_output_for_large_lists() {
    for n in [63, 64, 65, 128, 1024, 2000] {
        let input: Vec<i64> = (0..n).collect();
        let reply = ask(json!({
            "op":"evaluate",
            "program":legacy_program(),
            "input":input
        }));
        assert_eq!(reply["result"], json!(input), "n={n} {reply}");
    }
}

#[cfg(target_os = "macos")]
fn ts_helper_program() -> Value {
    json!({
        "run": "transform",
        "definitions": {
            "step": {"input":"int","output":"int","body":{"typescript":"x => x + 1"}},
            "transform": {"input":"list","output":"list","body":{
                "typescript":"(xs, call) => xs.map(x => call('step', x))",
                "imports":{"step":"step"}
            }}
        },
        "examples": [
            {"run":"step","input":1,"want":2},
            {"run":"transform","input":[1],"want":[2]}
        ]
    })
}

#[cfg(target_os = "macos")]
fn rust_helper_program() -> Value {
    json!({
        "run": "transform",
        "definitions": {
            "step": {"input":"int","output":"int","body":{"rust_fn":"fn apply(x: i64) -> i64 { x + 1 }"}},
            "transform": {"input":"list","output":"list","body":{
                "typescript":"(xs, call) => xs.map(x => call('step', x))",
                "imports":{"step":"step"}
            }}
        },
        "examples": [
            {"run":"step","input":1,"want":2},
            {"run":"transform","input":[1],"want":[2]}
        ]
    })
}

#[cfg(target_os = "macos")]
fn runaway_ts_program() -> Value {
    json!({
        "run": "transform",
        "definitions": {
            "step": {"input":"int","output":"int","body":{"typescript":"x => x + 1"}},
            "transform": {"input":"list","output":"list","body":{
                "typescript":"(xs, call) => Array(xs[0]).fill(1).map(x => call('step', x))",
                "imports":{"step":"step"}
            }}
        },
        "examples": [
            {"run":"step","input":1,"want":2},
            {"run":"transform","input":[1],"want":[2]}
        ]
    })
}

#[cfg(target_os = "macos")]
#[test]
fn typescript_helpers_compose_within_desktop_rows() {
    let workshop = Workshop::start();
    for n in [63, 64, 65, 128] {
        let input: Vec<i64> = (0..n).collect();
        let want: Vec<i64> = (1..=n).collect();
        let reply = workshop.ask(json!({"op":"build","program":ts_helper_program(),"input":input}));
        assert_eq!(reply["result"], json!(want), "ts n={n} {reply}");
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs rustup stable with wasm32-unknown-unknown and a real macOS sandbox"]
fn typed_rust_helpers_compose_within_desktop_rows() {
    let workshop = Workshop::start();
    for n in [63, 64, 65, 128] {
        let input: Vec<i64> = (0..n).collect();
        let want: Vec<i64> = (1..=n).collect();
        let reply =
            workshop.ask(json!({"op":"build","program":rust_helper_program(),"input":input}));
        assert_eq!(reply["result"], json!(want), "rust n={n} {reply}");
    }
}

#[cfg(target_os = "macos")]
fn nested_ts_helper_program() -> Value {
    json!({
        "run": "transform",
        "definitions": {
            "leaf": {"input":"int","output":"int","body":{"typescript":"x => x + 1"}},
            "step": {"input":"int","output":"int","body":{
                "typescript":"(x, call) => { let s = x; for (let i = 0; i < 4; i++) s = call('leaf', s); return s; }",
                "imports":{"leaf":"leaf"}
            }},
            "transform": {"input":"list","output":"list","body":{
                "typescript":"(xs, call) => xs.map(x => call('step', x))",
                "imports":{"step":"step"}
            }}
        },
        "examples": [
            {"run":"leaf","input":1,"want":2},
            {"run":"step","input":1,"want":5},
            {"run":"transform","input":[1],"want":[5]}
        ]
    })
}

#[cfg(target_os = "macos")]
#[test]
fn typescript_helpers_waiting_on_nested_calls_are_not_interrupted() {
    let workshop = Workshop::start();
    // A small multi-level workload exercises nested IPC without timing throughput.
    let n = 8;
    let input: Vec<i64> = (0..n).collect();
    let want: Vec<i64> = (0..n).map(|x| x + 4).collect();
    let reply = workshop.ask(json!({
        "op":"build",
        "program":nested_ts_helper_program(),
        "input":input
    }));
    assert_eq!(reply["result"], json!(want), "{reply}");
}

#[cfg(target_os = "macos")]
#[test]
fn runaway_typescript_helper_calls_stay_bounded() {
    let workshop = Workshop::start();
    let reply = workshop.ask_raw(json!({
        "op":"evaluate",
        "program":runaway_ts_program(),
        "input":[100000]
    }));
    assert_eq!(reply["error_code"], "limit", "{reply}");
}

#[test]
fn a_new_command_cannot_opt_back_into_javascript() {
    let doc = ask(json!({"op":"discover"}));
    assert!(doc.get("javascript").is_none());
    assert!(doc["typescript"].is_string(), "{doc}");
    let mut program = doc["program"].clone();
    program["definitions"]["ready"]["body"] = json!({"javascript":"x=>x.ready"});
    let rejected = ask(json!({"op":"evaluate","program":program,"input":{"ready":true}}));
    assert_eq!(rejected["error_code"], "format", "{rejected}");
    assert!(
        rejected["remediation"]
            .as_str()
            .unwrap()
            .contains("typescript")
    );
}

#[cfg(target_os = "macos")]
#[test]
fn report_the_location_of_a_nested_script_error_without_the_source() {
    let mut p = ts_helper_program();
    p["definitions"]["step"]["body"]["typescript"] =
        json!("(x:number) => {\n const private_marker: string = x; return x; }");
    let rejected = ask(json!({"op":"evaluate","program":p,"input":[4]}));
    assert_eq!(rejected["error_code"], "typescript", "{rejected}");
    assert_eq!(rejected["definition"], "step");
    assert_eq!(rejected["line"], 2);
    assert!(rejected["column"].as_u64().unwrap() > 1);
    assert!(!rejected.to_string().contains("private_marker"));
}

#[cfg(target_os = "macos")]
#[test]
fn discovery_examples_run_unchanged_and_compose() {
    let manual = ask(json!({"op":"discover"}));
    let program = manual["program"].clone();
    let row = json!({"ready":true});
    let direct = ask(json!({"op":"evaluate","program":program,"input":row}));
    assert_eq!(direct["result"], true, "{direct}");

    let workshop = Workshop::start();
    let mut request = manual["example_request"].clone();
    request["program"]["examples"]
        .as_array_mut()
        .unwrap()
        .remove(0);
    let missing = workshop.ask(request);
    assert_eq!(missing["error_code"], "ts_example");
    assert_eq!(missing["definition"], "ready");
    assert!(
        missing["remediation"]
            .as_str()
            .unwrap()
            .contains("program.examples")
    );
    let result = workshop.ask(manual["example_request"].clone());
    assert_eq!(result["result"], json!([row]), "{result}");
}

#[cfg(target_os = "macos")]
#[test]
fn the_entry_receives_one_input_even_when_that_value_is_nested() {
    let manual = ask(json!({"op":"discover"}));
    let wrong = ask(json!({
        "op":"evaluate", "program":manual["program"], "input":[{"ready":true}]
    }));
    assert_eq!(wrong["error_code"], "type", "{wrong}");
    assert_eq!(wrong["boundary"], "input");
    assert_eq!(wrong["expected_kind"], "record");
    assert_eq!(wrong["received_kind"], "list");
    assert!(
        wrong["remediation"]
            .as_str()
            .unwrap()
            .contains("program.examples")
    );
    let program = json!({
        "definitions":{"count":{"input":"list","output":"int","body":{"typescript":"xs => xs.length"}}},
        "examples":[{"run":"count","input":[[1,2,3]],"want":1}],
        "run":"count"
    });
    let ok = ask(json!({"op":"evaluate","program":program,"input":[[1],[2,3]]}));
    assert_eq!(ok["result"], 2, "{ok}");
}
