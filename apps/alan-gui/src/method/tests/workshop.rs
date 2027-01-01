//! Actual json_first_arg executable. These refusals require no compiler.
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::symlink,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

const TOOL: &str = env!("CARGO_BIN_EXE_personal-method");

fn request(dir: &Path) -> Value {
    let input = json!({"op":"build","input":3,"program":{"run":"sample",
        "definitions":{"sample":{"input":"int","output":"int","body":"it"}}}});
    let result = Command::new(TOOL)
        .current_dir(dir)
        .arg(input.to_string())
        .output()
        .unwrap();
    let answer: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(result.status.success(), answer.get("error_code").is_none());
    answer
}

#[test]
fn only_the_owners_new_directory_can_accept_requests_and_a_closed_session_cannot_replay() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("work");
    let start = || {
        Command::new(TOOL)
            .arg("--workshop")
            .arg(&dir)
            .spawn()
            .unwrap()
    };
    assert_eq!(request(tmp.path())["error_code"], "workshop");
    let mut owner = start();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !dir.join("ready").is_file() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let second = start().wait().unwrap();
    let result = request(&dir);
    let again = request(&dir);
    owner.kill().unwrap();
    owner.wait().unwrap();
    assert!(!second.success());
    assert_eq!(result["result"], 3);
    assert_eq!(result, again);
    assert_eq!(request(&dir)["error_code"], "workshop");
    symlink(dir.join("ready"), tmp.path().join("ready")).unwrap();
    assert_eq!(request(tmp.path())["error_code"], "workshop");
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 2);
}

#[test]
fn checked_typescript_command_runs_the_same_source_as_a_one_off() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("work");
    let mut owner = Command::new(TOOL)
        .arg("--workshop")
        .arg(&dir)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !dir.join("ready").is_file() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    // Same source as codemode's one-off `transform.ts` test.
    let input = json!({
        "op": "build",
        "input": [1, 2, 3],
        "program": {
            "run": "transform",
            "definitions": {
                "transform": {
                    "input": "list",
                    "output": "list",
                    "body": {"typescript": "xs => xs.filter(x => x > 1)"}
                }
            },
            "examples": [{"run": "transform", "input": [1, 2, 3], "want": [2, 3]}]
        }
    });
    let result = Command::new(TOOL)
        .current_dir(&dir)
        .arg(input.to_string())
        .output()
        .unwrap();
    owner.kill().unwrap();
    owner.wait().unwrap();
    let answer: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(
        result.status.success(),
        answer.get("error_code").is_none(),
        "{answer}"
    );
    assert_eq!(answer["result"], json!([2, 3]), "{answer}");
}

#[test]
#[cfg(target_os = "macos")]
fn package_client_discovers_locally_and_runs_typescript_only_with_an_owner() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("work");
    let ask = |cwd: &std::path::Path, data: Value| {
        let output = Command::new(env!("CARGO_BIN_EXE_personal-method-client"))
            .arg(data.to_string())
            .current_dir(cwd)
            .output()
            .unwrap();
        let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(output.status.success(), reply.get("error_code").is_none());
        reply
    };
    let manual = ask(tmp.path(), json!({"op":"discover"}));
    let trial = json!({"op":"evaluate","program":manual["program"],"input":{"ready":true}});
    assert_eq!(ask(tmp.path(), trial.clone())["error_code"], "workshop");
    let mut owner = Command::new(TOOL)
        .arg("--workshop")
        .arg(&dir)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !dir.join("ready").is_file() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let answer = ask(&dir, trial.clone());
    owner.kill().unwrap();
    owner.wait().unwrap();
    assert_eq!(answer["result"], true, "{answer}");
    assert_eq!(ask(&dir, trial)["error_code"], "workshop");
}
