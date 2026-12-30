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
