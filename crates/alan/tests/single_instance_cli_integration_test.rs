#![cfg_attr(test, allow(clippy::unwrap_used, reason = "test fixtures fail fast"))]

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};

use alan_os_host::{HostEndpointPaths, HostReadiness};
use serde_json::Value;

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn test_alan_command(home: &Path, runtime_dir: Option<&Path>) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_alan"));
    cmd.env("HOME", home)
        .env("XDG_DATA_HOME", home.join("data"))
        .env("TMPDIR", home)
        .env("ALAN_NO_UPDATE_CHECK", "1")
        .env_remove("ALAN_INSTALL_CHANNEL")
        .env_remove("ALAN_CONFIG_PATH")
        .env_remove("ALAN_NO_RESUME");
    if let Some(dir) = runtime_dir {
        cmd.env("ALAN_INSTANCE_RUNTIME_DIR", dir);
    } else {
        cmd.env_remove("ALAN_INSTANCE_RUNTIME_DIR");
    }
    cmd
}

#[test]
fn rpc_attach_first_fails_closed_with_host_not_running_when_offline() {
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let home = tmp.path().join("home");
    let offline_rt = tmp.path().join("offline-rt");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&offline_rt).unwrap();

    let out = test_alan_command(&home, Some(&offline_rt))
        .arg("rpc")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success(), "expected non-zero exit: {out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let line = stdout.lines().next().expect("expected JSONL error frame");
    let frame: Value = serde_json::from_str(line).expect("valid JSONL error frame");
    assert_eq!(frame["success"], false);
    assert_eq!(frame["error_code"], "HOST_NOT_RUNNING");
    assert!(
        frame["remediation"]
            .as_str()
            .is_some_and(|r| r.contains("alan host serve") && r.contains("--isolated")),
        "expected remediation in frame: {frame}"
    );
}

#[test]
fn rpc_default_attaches_to_live_host_and_exiting_leaves_host_running() {
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let home = tmp.path().join("home");
    let rt = tmp.path().join("rt");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&rt).unwrap();

    let mut host = ChildGuard(
        test_alan_command(&home, Some(&rt))
            .args(["host", "serve", "--no-auto-mount", "--ephemeral"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );

    let mut host_stdout = BufReader::new(host.0.stdout.take().unwrap());
    let mut ready_line = String::new();
    host_stdout.read_line(&mut ready_line).unwrap();
    let host_ready: Value = serde_json::from_str(ready_line.trim()).unwrap();
    assert_eq!(host_ready["type"], "instance_ready");
    let host_boot_id = host_ready["boot_id"].as_str().unwrap().to_string();

    // `alan rpc` without --isolated attaches to the live host and exits cleanly on stdin EOF.
    let rpc_out = test_alan_command(&home, Some(&rt))
        .arg("rpc")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        rpc_out.status.success(),
        "attach-first rpc failed: stderr={}",
        String::from_utf8_lossy(&rpc_out.stderr)
    );
    let rpc_stdout = String::from_utf8_lossy(&rpc_out.stdout);
    let rpc_ready: Value = serde_json::from_str(rpc_stdout.lines().next().unwrap()).unwrap();
    assert_eq!(rpc_ready["type"], "instance_ready");
    assert_eq!(rpc_ready["mode"], "attach");
    assert_eq!(rpc_ready["boot_id"], host_boot_id);

    // The live host must still be running after the non-owning RPC client exits.
    let paths = HostEndpointPaths::resolve(Some(&rt)).unwrap();
    let live = paths
        .probe_live_host()
        .unwrap()
        .expect("canonical host must stay live after attached rpc exits");
    assert_eq!(live.readiness, HostReadiness::Ready);
    assert_eq!(live.boot_id.to_string(), host_boot_id);
    assert!(host.0.try_wait().unwrap().is_none());

    // Closing host stdin shuts down the host cleanly.
    drop(host.0.stdin.take());
    let status = host.0.wait().unwrap();
    assert!(status.success(), "host serve exited with {status:?}");
}
