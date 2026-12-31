//! Regression: helper calls from JavaScript and typed Rust must fit the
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
fn js_helper_program() -> Value {
    json!({
        "run": "transform",
        "definitions": {
            "step": {"input":"int","output":"int","body":{"javascript":"x => x + 1"}},
            "transform": {"input":"list","output":"list","body":{
                "javascript":"(xs, call) => xs.map(x => call('step', x))",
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
                "javascript":"(xs, call) => xs.map(x => call('step', x))",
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
fn runaway_js_program() -> Value {
    json!({
        "run": "transform",
        "definitions": {
            "step": {"input":"int","output":"int","body":{"javascript":"x => x + 1"}},
            "transform": {"input":"list","output":"list","body":{
                "javascript":"(xs, call) => Array(xs[0]).fill(1).map(x => call('step', x))",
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
fn javascript_helpers_compose_within_desktop_rows() {
    let workshop = Workshop::start();
    for n in [63, 64, 65, 128] {
        let input: Vec<i64> = (0..n).collect();
        let want: Vec<i64> = (1..=n).collect();
        let reply = workshop.ask(json!({"op":"build","program":js_helper_program(),"input":input}));
        assert_eq!(reply["result"], json!(want), "js n={n} {reply}");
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
fn nested_js_helper_program() -> Value {
    json!({
        "run": "transform",
        "definitions": {
            "leaf": {"input":"int","output":"int","body":{"javascript":"x => x + 1"}},
            "step": {"input":"int","output":"int","body":{
                "javascript":"(x, call) => { let s = x; for (let i = 0; i < 4; i++) s = call('leaf', s); return s; }",
                "imports":{"leaf":"leaf"}
            }},
            "transform": {"input":"list","output":"list","body":{
                "javascript":"(xs, call) => xs.map(x => call('step', x))",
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
fn javascript_helpers_waiting_on_nested_calls_are_not_interrupted() {
    let workshop = Workshop::start();
    // A small multi-level workload exercises nested IPC without timing throughput.
    let n = 8;
    let input: Vec<i64> = (0..n).collect();
    let want: Vec<i64> = (0..n).map(|x| x + 4).collect();
    let reply = workshop.ask(json!({
        "op":"build",
        "program":nested_js_helper_program(),
        "input":input
    }));
    assert_eq!(reply["result"], json!(want), "{reply}");
}

#[cfg(target_os = "macos")]
#[test]
fn runaway_javascript_helper_calls_stay_bounded() {
    let workshop = Workshop::start();
    let reply = workshop.ask_raw(json!({
        "op":"evaluate",
        "program":runaway_js_program(),
        "input":[100000]
    }));
    assert_eq!(reply["error_code"], "limit", "{reply}");
}
