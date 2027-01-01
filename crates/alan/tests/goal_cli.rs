#![allow(clippy::unwrap_used, reason = "integration fixtures fail fast")]

use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn new_process_rechecks_bytes_and_rejects_stale_evidence() {
    // Keep the isolated canonical Host socket within sockaddr_un on macOS.
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let project = dir.path().join("work");
    std::fs::create_dir(&project).unwrap();
    let invoke = |args: &[&str], input: Value, ok: bool| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_alan"))
            .args(args)
            .current_dir(dir.path())
            .env_clear()
            .env("HOME", dir.path())
            .env("XDG_DATA_HOME", dir.path().join("xdg"))
            .env("XDG_RUNTIME_DIR", dir.path())
            .env("PATH", "/usr/bin:/bin")
            .env("ALAN_NO_UPDATE_CHECK", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if !input.is_null() {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.to_string().as_bytes())
                .unwrap();
        }
        let output = child.wait_with_output().unwrap();
        assert_eq!(
            output.status.success(),
            ok,
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        if ok && args[0] == "goal" {
            serde_json::from_slice(&output.stdout).unwrap()
        } else {
            Value::Null
        }
    };
    invoke(
        &[
            "host",
            "grant",
            "save",
            "demo",
            project.to_str().unwrap(),
            "--access",
            "read-write",
        ],
        Value::Null,
        true,
    );
    let spec = json!({"objective":"Update preferences","artifacts":[{"path":"prefs.json","checks":[
        {"kind":"object_keys","pointer":"","allowed":["ui"],"required":["ui"]},
        {"kind":"json_equals","pointer":"/ui/zoom","value":125}
    ]}]});
    let mut invalid = spec.clone();
    invalid["artifacts"][0]["path"] = json!("../outside");
    invoke(&["goal", "create", "demo"], invalid, false);
    let goal = invoke(&["goal", "create", "demo"], spec.clone(), true);
    let id = goal["id"].as_str().unwrap();
    let check = || invoke(&["goal", "check", id, "1"], Value::Null, true)["last_check"].clone();
    assert_eq!(check()["accepted"], false);
    let file = project.join("prefs.json");
    std::fs::write(&file, r#"{"ui":{},"zoom":125}"#).unwrap();
    assert_eq!(check()["accepted"], false);
    std::fs::write(&file, r#"{"ui":{"zoom":125}}"#).unwrap();
    let receipt = check();
    assert_eq!(receipt["accepted"], true, "{receipt}");
    assert_eq!(
        invoke(&["goal", "show", id], Value::Null, true)["last_check"],
        receipt
    );
    std::fs::write(&file, r#"{"ui":{"zoom":120}}"#).unwrap();
    assert_eq!(check()["accepted"], false);
    let updated = invoke(&["goal", "revise", id, "1"], spec.clone(), true);
    assert_eq!(updated["revision"], 2);
    assert!(updated["last_check"].is_null());
    invoke(&["goal", "revise", id, "1"], spec, false);
    invoke(&["goal", "check", id, "1"], Value::Null, false);
    invoke(&["host", "grant", "revoke", "demo"], Value::Null, true);
    invoke(&["goal", "check", id, "2"], Value::Null, false);
}
