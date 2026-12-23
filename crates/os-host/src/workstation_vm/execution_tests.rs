//! Focused behavior tests for VM-routed attached execution, persistent guest rootfs,
//! suspend/resume online snapshots, and byte-length framed Linux guest exec.

use std::fs;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use alan_agent_engine::{AgentProcessConfig, LlmClient, ToolCall, ToolRegistry, TrustPosture};
use alan_llm::{GenerationResponse, MockLlmProvider};
use alan_shell::Shell;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use super::substrate_linux::{
    GUEST_READY_MARKER, LIBKRUN_GUEST_AGENT_LOOP_SH, encode_guest_exec_wire_line,
    read_framed_guest_exec_response,
};
use super::*;
use crate::boot::HostBootConfig;
use crate::cow_workspaces::{CowWorkspaceConfig, CowWorkspaceManager};
use crate::paths::SystemStorePaths;

fn mock_text_response(content: &str) -> GenerationResponse {
    GenerationResponse {
        content: content.to_string(),
        thinking: None,
        thinking_signature: None,
        redacted_thinking: Vec::new(),
        tool_calls: Vec::new(),
        usage: None,
        finish_reason: None,
        provider_response_id: None,
        provider_response_status: None,
        warnings: Vec::new(),
    }
}

fn mock_bash_call(id: &str, args: serde_json::Value) -> GenerationResponse {
    let mut r = mock_text_response("");
    r.tool_calls.push(ToolCall {
        id: Some(id.to_string()),
        name: "bash".to_string(),
        arguments: args,
    });
    r
}

async fn wait_for_turn_idle(events: &mut alan_shell::Tail, phase: &str) {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut pending = String::new();
        let mut saw_running = false;
        loop {
            pending.push_str(&String::from_utf8(events.read(4096).await.unwrap()).unwrap());
            while let Some(newline) = pending.find('\n') {
                let line = pending[..newline].to_string();
                pending.drain(..=newline);
                let event: serde_json::Value = serde_json::from_str(&line).unwrap();
                let state = event
                    .get("snapshot")
                    .and_then(|s| s.get("state"))
                    .and_then(serde_json::Value::as_str);
                saw_running |= state == Some("running");
                if saw_running && state == Some("idle") {
                    return;
                }
            }
        }
    })
    .await
    .unwrap_or_else(|err| panic!("Workstation Root Agent {phase} turn did not reach idle: {err}"));
}

#[tokio::test]
async fn attached_workstation_root_agent_routes_bash_execution_through_vm_backend() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let store = SystemStorePaths::from_root(&dir.path().join("System Store")).unwrap();
    let substrate = Arc::new(SimulatedVmSubstrate::new());
    let manager = WorkstationVmManager::with_substrate(store.clone(), substrate.clone());

    let provider = MockLlmProvider::new().with_responses(vec![
        mock_bash_call(
            "call-vm-write",
            json!({ "command": "write agent-vm.txt ran-inside-vm", "isolation": "sandbox" }),
        ),
        mock_bash_call(
            "call-vm-bad-cwd",
            json!({ "command": "pwd", "cwd": "/etc" }),
        ),
        mock_text_response("vm commands completed"),
    ]);

    let provider_for_boot = provider.clone();
    let store_for_boot = store.clone();
    let runtime_dir = dir.path().join("rt-exec");
    let vm = manager
        .boot(
            WorkstationBootConfig::named("exec-box")
                .with_disk_size_bytes(MIN_DISK_SIZE_BYTES)
                .with_runtime_dir(&runtime_dir)
                .with_host_boot_factory(move || {
                    let (cow_manager, _) = CowWorkspaceManager::new(CowWorkspaceConfig::new(
                        store_for_boot.clone(),
                        "vm-exec-test",
                    )?)?;
                    let mut tools = ToolRegistry::new();
                    // Start with native BashTool registered to prove WorkstationApEndpoint overrides it.
                    tools.register(alan_tools::BashTool::new());
                    let process = AgentProcessConfig {
                        trust_posture: TrustPosture::ConfinedTrusted,
                        ..Default::default()
                    };
                    Ok(HostBootConfig::ephemeral(
                        process,
                        LlmClient::new(provider_for_boot.clone()),
                        tools,
                    )
                    .with_cow_workspace_manager(cow_manager))
                }),
        )
        .await
        .unwrap();

    // Attach through the unified LocalAttachment aP surface (`alan attach --workstation`).
    let attached = vm.attach().await.unwrap();
    let shell = Shell::new(attached.root);
    let mut events = shell.tail("/agent/root/machine/ui/events").await.unwrap();

    let submission = "alan-input-v1\n{\"version\":1,\"submission_id\":\"11111111-1111-4111-8111-111111111111\",\"intent\":\"agent\",\"mode\":\"follow_up\",\"body\":\"write file inside workstation vm\"}";
    shell
        .write("/agent/root/io/input", submission.as_bytes())
        .await
        .unwrap();
    wait_for_turn_idle(&mut events, "vm bash execution").await;

    // Prove the command actually executed inside the VM substrate (not host-native BashTool).
    let commands = substrate.recorded_commands();
    assert!(
        commands
            .iter()
            .any(|cmd| cmd == "write agent-vm.txt ran-inside-vm"),
        "expected VM substrate to execute attached bash call; recorded={commands:?}"
    );
    // Out-of-VM host cwd `/etc` must fail closed before reaching the substrate.
    assert!(
        !commands.iter().any(|cmd| cmd.contains("/etc")),
        "out-of-VM cwd `/etc` must fail closed before reaching VM substrate; recorded={commands:?}"
    );
    assert_eq!(
        shell.cat("/mnt/personal/agent-vm.txt").await.unwrap(),
        b"ran-inside-vm"
    );
    assert_eq!(
        shell.cat("/srv/workstation/placement").await.unwrap(),
        b"local_vm\n"
    );
    let recorded = format!("{:?}", provider.recorded_requests());
    assert!(
        recorded.contains("wrote agent-vm.txt"),
        "expected VM bash tool stdout in tool results: {recorded}"
    );
    assert!(
        recorded.contains("outside the Local VM Workstation mounts"),
        "expected fail-closed out-of-VM cwd error in tool results: {recorded}"
    );

    let _ = events.close().await;
    drop(shell);
    vm.stop().await.unwrap();
}

#[tokio::test]
async fn persistent_guest_rootfs_survives_reboot_and_snapshot_rollback() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let store = SystemStorePaths::from_root(&dir.path().join("System Store")).unwrap();
    let substrate = Arc::new(SimulatedVmSubstrate::new());
    let manager = WorkstationVmManager::with_substrate(store.clone(), substrate.clone());

    let boot_cfg = |rt: &Path| {
        let store_clone = store.clone();
        WorkstationBootConfig::named("rootfs-box")
            .with_disk_size_bytes(MIN_DISK_SIZE_BYTES)
            .with_runtime_dir(rt)
            .with_host_boot_factory(move || {
                let (cow_manager, _) = CowWorkspaceManager::new(CowWorkspaceConfig::new(
                    store_clone.clone(),
                    "vm-rootfs-test",
                )?)?;
                Ok(HostBootConfig::ephemeral(
                    AgentProcessConfig::default(),
                    LlmClient::new(MockLlmProvider::new()),
                    ToolRegistry::new(),
                )
                .with_cow_workspace_manager(cow_manager))
            })
    };

    let rt1 = dir.path().join("rt1");
    let vm = manager.boot(boot_cfg(&rt1)).await.unwrap();
    let layout = manager.disk_layout("rootfs-box").unwrap();
    assert!(layout.rootfs_dir.starts_with(&layout.disk_dir));

    // Install a guest tool outside `/personal` (inside persistent `disk/data/rootfs/`).
    let out = vm
        .exec_in_vm("write-rootfs usr/local/bin/mytool v1-installed")
        .await
        .unwrap();
    assert_eq!(out.exit_code, 0);

    // Stop and reboot the workstation: guest rootfs files MUST persist across reboots.
    vm.stop().await.unwrap();
    let rt2 = dir.path().join("rt2");
    let mut vm = manager.boot(boot_cfg(&rt2)).await.unwrap();
    let after_reboot = vm
        .exec_in_vm("read-rootfs usr/local/bin/mytool")
        .await
        .unwrap();
    assert_eq!(after_reboot.stdout, "v1-installed");

    // Snapshot captures `disk/data/rootfs/`; destructive overwrite rolls back cleanly.
    vm.snapshot("rootfs-v1", Some("with mytool v1".to_string()))
        .await
        .unwrap();
    vm.exec_in_vm("write-rootfs usr/local/bin/mytool v2-broken")
        .await
        .unwrap();
    assert_eq!(
        vm.exec_in_vm("read-rootfs usr/local/bin/mytool")
            .await
            .unwrap()
            .stdout,
        "v2-broken"
    );

    vm.rollback("rootfs-v1").await.unwrap();
    assert_eq!(
        vm.exec_in_vm("read-rootfs usr/local/bin/mytool")
            .await
            .unwrap()
            .stdout,
        "v1-installed"
    );
    vm.stop().await.unwrap();
}

#[tokio::test]
async fn online_snapshot_suspends_guest_throughout_clone_and_resumes_on_error() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let store = SystemStorePaths::from_root(&dir.path().join("System Store")).unwrap();
    let substrate = Arc::new(SimulatedVmSubstrate::new());
    let manager = WorkstationVmManager::with_substrate(store.clone(), substrate.clone());

    let store_clone = store.clone();
    let runtime_dir = dir.path().join("rt-snap-suspend");
    let vm = manager
        .boot(
            WorkstationBootConfig::named("suspend-box")
                .with_disk_size_bytes(MIN_DISK_SIZE_BYTES)
                .with_runtime_dir(&runtime_dir)
                .with_host_boot_factory(move || {
                    let (cow_manager, _) = CowWorkspaceManager::new(CowWorkspaceConfig::new(
                        store_clone.clone(),
                        "vm-suspend-test",
                    )?)?;
                    Ok(HostBootConfig::ephemeral(
                        AgentProcessConfig::default(),
                        LlmClient::new(MockLlmProvider::new()),
                        ToolRegistry::new(),
                    )
                    .with_cow_workspace_manager(cow_manager))
                }),
        )
        .await
        .unwrap();

    // Verify guest mutations fail closed while suspended directly.
    let vm_id = "alan-ws-suspend-box";
    let handle = VmInstanceHandle {
        backend: VmBackendKind::Simulated,
        vm_id: vm_id.to_string(),
        pid: Some(std::process::id()),
        detail: "test".to_string(),
    };
    substrate.suspend_for_snapshot(&handle).await.unwrap();
    assert!(substrate.is_suspended(vm_id));
    assert!(
        vm.exec_in_vm("write blocked.txt nope").await.is_err(),
        "guest mutations must be rejected while suspended for snapshot"
    );
    substrate.resume_after_snapshot(&handle).await.unwrap();
    assert!(!substrate.is_suspended(vm_id));

    // Online snapshot suspends before cloning and resumes afterward.
    let before = substrate.suspend_resume_counts();
    vm.snapshot("snap-1", None).await.unwrap();
    let after_ok = substrate.suspend_resume_counts();
    assert_eq!(after_ok, (before.0 + 1, before.1 + 1));
    assert!(!substrate.is_suspended(vm_id));

    // Failing online snapshot (duplicate snapshot ID) MUST still resume the VM cleanly.
    let dup_err = vm.snapshot("snap-1", None).await.unwrap_err();
    assert!(dup_err.to_string().contains("already exists"));
    let after_err = substrate.suspend_resume_counts();
    assert_eq!(after_err, (after_ok.0 + 1, after_ok.1 + 1));
    assert!(!substrate.is_suspended(vm_id));

    // VM remains usable immediately after a failed online snapshot.
    let out = vm.exec_in_vm("echo still-alive").await.unwrap();
    assert_eq!(out.stdout, "still-alive\n");
    vm.stop().await.unwrap();
}

#[tokio::test]
async fn linux_guest_framed_exec_handles_no_trailing_newline_multiline_stderr_and_sentinel_output()
{
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let tmp_dir = dir.path().join("tmp");
    let work_dir = dir.path().join("personal");
    fs::create_dir_all(&tmp_dir).unwrap();
    fs::create_dir_all(&work_dir).unwrap();

    let mut child = Command::new("/bin/sh")
        .args(["-c", LIBKRUN_GUEST_AGENT_LOOP_SH])
        .env("ALAN_GUEST_WORKDIR", &work_dir)
        .env("TMPDIR", &tmp_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    let mut ready = String::new();
    tokio::time::timeout(Duration::from_secs(5), stdout.read_line(&mut ready))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ready.trim(), GUEST_READY_MARKER);

    async fn run_framed(
        stdin: &mut tokio::process::ChildStdin,
        stdout: &mut BufReader<tokio::process::ChildStdout>,
        sentinel: &str,
        cmd: &str,
    ) -> VmExecOutput {
        let wire = encode_guest_exec_wire_line(sentinel, cmd).unwrap();
        stdin.write_all(wire.as_bytes()).await.unwrap();
        stdin.flush().await.unwrap();
        tokio::time::timeout(
            Duration::from_secs(5),
            read_framed_guest_exec_response(stdout, sentinel),
        )
        .await
        .expect("framed guest command timed out")
        .unwrap()
    }

    // 1. Output without trailing newline MUST terminate cleanly and preserve exact bytes.
    let no_nl = run_framed(&mut stdin, &mut stdout, "S_NONL", "printf foo").await;
    assert_eq!(no_nl.exit_code, 0);
    assert_eq!(no_nl.stdout, "foo");
    assert_eq!(no_nl.stderr, "");

    // 2. Multi-line command with leading/trailing spaces, stderr, and non-zero exit code.
    let multi = run_framed(
        &mut stdin,
        &mut stdout,
        "S_MULTI",
        "  printf 'line1 %s\\n' ok\nprintf 'err-msg' >&2\nexit 7",
    )
    .await;
    assert_eq!(multi.exit_code, 7);
    assert_eq!(multi.stdout, "line1 ok\n");
    assert_eq!(multi.stderr, "err-msg");

    // 3. Output literally mimicking the sentinel framing header MUST NOT confuse the reader.
    let spoof = run_framed(&mut stdin, &mut stdout, "S_SPOOF", "printf 'S_SPOOF 0 0 0'").await;
    assert_eq!(spoof.exit_code, 0);
    assert_eq!(spoof.stdout, "S_SPOOF 0 0 0");
    assert_eq!(spoof.stderr, "");

    // 4. Subsequent command after non-zero exit code and spoofed output still executes cleanly.
    let follow = run_framed(&mut stdin, &mut stdout, "S_AFTER", "printf ok").await;
    assert_eq!(follow.exit_code, 0);
    assert_eq!(follow.stdout, "ok");
    assert_eq!(follow.stderr, "");

    drop(stdin);
    let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(status.success(), "guest loop exited with {status}");
}
