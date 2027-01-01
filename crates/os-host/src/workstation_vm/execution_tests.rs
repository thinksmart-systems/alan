//! Focused behavior tests for VM-routed attached execution, persistent guest rootfs,
//! offline snapshot/rollback, and byte-length framed Linux guest exec.

use std::fs;
use std::sync::Arc;
use std::time::Duration;

use alan_agent_engine::tools::Tool;
use alan_agent_engine::{AgentProcessConfig, LlmClient, ToolCall, ToolRegistry, TrustPosture};
use alan_llm::{GenerationResponse, MockLlmProvider};
use alan_shell::Shell;
use serde_json::json;
use tokio::process::Command;

use super::ap_endpoint::WorkstationVmBashTool;
use super::substrate_linux::{
    FramedGuestChannel, LIBKRUN_GUEST_AGENT_LOOP_SH, write_executable_atomic,
};
use super::*;
use crate::boot::HostBootConfig;
use crate::cow_workspaces::{CowWorkspaceConfig, CowWorkspaceManager};
use crate::paths::SystemStorePaths;

pub(super) fn detached_supervisor_command(dir: &Path) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "workstation_vm::tests::detached_supervisor_helper",
            "--ignored",
            "--nocapture",
        ])
        .env("ALAN_TEST_WS_STORE", dir.join("System Store"))
        .env("ALAN_TEST_WS_RUNTIME", dir.join("rt-detached"))
        .stdin(std::process::Stdio::piped())
        .kill_on_drop(true);
    command
}

#[tokio::test]
async fn detached_supervisor_exits_on_parent_pipe_eof() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let mut child = detached_supervisor_command(dir.path())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdin.take());
    let output = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output())
        .await
        .expect("supervisor outlived the test parent")
        .unwrap();
    let log = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{log}");
    assert!(log.contains("test parent disconnected"), "{log}");
}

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

async fn check_command_observation(
    shell: &Shell,
    call: &str,
    exit: i32,
    expected: &serde_json::Value,
) {
    for action in shell.ls("/agent/root/actions").await.unwrap() {
        if !action.starts_with('a') {
            continue;
        }
        let base = format!("/agent/root/actions/{action}");
        let result: serde_json::Value =
            serde_json::from_slice(&shell.cat(&format!("{base}/result")).await.unwrap()).unwrap();
        if result["call_id"] != call {
            continue;
        }
        assert_eq!(result["exit_code"], exit, "{result}");
        assert_eq!(&result["isolation"], expected);
        let process =
            String::from_utf8(shell.cat(&format!("{base}/process")).await.unwrap()).unwrap();
        let observation = shell.cat(&format!("{process}/isolation")).await.unwrap();
        if expected.is_null() {
            assert!(observation.is_empty());
        } else {
            let observed: alan_agent_protocol::CommandIsolation =
                serde_json::from_slice(&observation).unwrap();
            assert_eq!(&json!(observed), expected);
            assert_eq!(observed.rows()[1].1, "simulated");
        }
        let output: serde_json::Value =
            serde_json::from_slice(&shell.cat(&format!("{base}/output")).await.unwrap()).unwrap();
        assert!(output.get("execution").is_none());
        assert!(output.get("isolation").is_none());
        return;
    }
    panic!("missing VM Action {call}");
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
        // Second turn runs after `! cd /mnt/personal/myproj` without explicit `cwd` argument.
        mock_bash_call("call-vm-pwd-sub", json!({ "command": "pwd" })),
        mock_bash_call(
            "call-vm-write-sub",
            json!({ "command": "write inside.txt from-shared-cwd", "isolation": "sandbox" }),
        ),
        mock_bash_call("call-vm-failure", json!({ "command": "false" })),
        mock_text_response("subdir turn completed"),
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

    // Create a personal project subdirectory to verify standalone `! cd /mnt/personal/myproj`.
    fs::create_dir_all(
        manager
            .disk_layout("exec-box")
            .unwrap()
            .personal_dir
            .join("myproj"),
    )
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
    let owner = format!("/agent/{}", vm.root_pid().unwrap().as_u64());
    let path = alan_agent_protocol::CommandIsolation::path_for(&owner).unwrap();
    // Both clients consume this same recording through their /proc readers.
    let first: serde_json::Value = serde_json::from_slice(include_bytes!(
        "../../../agent-protocol/tests/fixtures/simulated-vm-command.json"
    ))
    .unwrap();
    check_command_observation(&shell, "call-vm-write", 0, &first).await;
    check_command_observation(&shell, "call-vm-bad-cwd", 1, &serde_json::Value::Null).await;
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&shell.cat(&path).await.unwrap()).unwrap(),
        first
    );

    // Shared `! cd /mnt/personal/myproj` works without any separate Host Mount grant.
    let cd_ok = "alan-input-v1\n{\"version\":1,\"submission_id\":\"22222222-2222-4222-8222-222222222222\",\"intent\":\"command\",\"mode\":\"follow_up\",\"body\":\"cd /mnt/personal/myproj\"}";
    shell
        .write("/agent/root/io/input", cd_ok.as_bytes())
        .await
        .unwrap();
    wait_for_turn_idle(&mut events, "workstation cd /mnt/personal/myproj").await;

    // Missing subdirectory fails closed without clobbering the selected shared cwd.
    let cd_missing = "alan-input-v1\n{\"version\":1,\"submission_id\":\"33333333-3333-4333-8333-333333333333\",\"intent\":\"command\",\"mode\":\"follow_up\",\"body\":\"cd /mnt/personal/does-not-exist\"}";
    shell
        .write("/agent/root/io/input", cd_missing.as_bytes())
        .await
        .unwrap();
    wait_for_turn_idle(&mut events, "workstation cd missing").await;

    // Subsequent Agent bash calls inherit `/mnt/personal/myproj` -> `/personal/myproj` inside VM.
    let sub_turn = "alan-input-v1\n{\"version\":1,\"submission_id\":\"44444444-4444-4444-8444-444444444444\",\"intent\":\"agent\",\"mode\":\"follow_up\",\"body\":\"run commands inside shared cwd\"}";
    shell
        .write("/agent/root/io/input", sub_turn.as_bytes())
        .await
        .unwrap();
    wait_for_turn_idle(&mut events, "vm bash execution in shared cwd").await;
    let mut last = first.clone();
    last["required"] = serde_json::Value::Null;
    check_command_observation(&shell, "call-vm-write-sub", 0, &first).await;
    check_command_observation(&shell, "call-vm-failure", 1, &last).await;
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&shell.cat(&path).await.unwrap()).unwrap(),
        last
    );
    check_command_observation(&shell, "call-vm-write", 0, &first).await;

    // Prove commands actually executed inside the VM substrate (not host-native BashTool).
    let commands = substrate.recorded_commands();
    assert!(
        commands
            .iter()
            .any(|cmd| cmd == "write agent-vm.txt ran-inside-vm"),
        "expected VM substrate to execute attached bash call; recorded={commands:?}"
    );
    assert!(
        commands
            .iter()
            .any(|cmd| cmd == "cd '/personal/myproj' || exit $?\npwd"),
        "expected subsequent bash command to inherit `/personal/myproj`; recorded={commands:?}"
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
        shell.cat("/mnt/personal/myproj/inside.txt").await.unwrap(),
        b"from-shared-cwd"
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
        recorded.contains("/personal/myproj"),
        "expected `/personal/myproj` pwd output in tool results: {recorded}"
    );
    assert!(
        recorded.contains("outside the Local VM Workstation mounts"),
        "expected fail-closed out-of-VM cwd error in tool results: {recorded}"
    );
    // Verify `WorkstationVmBashTool` preserves `BashTool`'s timeout and argument-dependent
    // capability metadata so `ToolPackageManifest` and runtime policy classify real arguments.
    let vm_tool = WorkstationVmBashTool::new_for_test(
        substrate.clone(),
        VmInstanceHandle {
            backend: VmBackendKind::Simulated,
            vm_id: "alan-ws-exec-box".to_string(),
            pid: None,
            detail: "test".to_string(),
        },
    );
    let native_bash = alan_tools::BashTool::new();
    assert_eq!(vm_tool.timeout_secs(), native_bash.timeout_secs());
    assert_eq!(vm_tool.timeout_secs(), 600);
    assert_eq!(
        vm_tool.capability_is_argument_dependent(),
        native_bash.capability_is_argument_dependent()
    );
    assert!(vm_tool.capability_is_argument_dependent());
    assert_eq!(
        vm_tool.presentation_is_read_only(),
        native_bash.presentation_is_read_only()
    );
    assert!(!vm_tool.presentation_is_read_only());
    assert_eq!(
        vm_tool.capability(&json!({ "command": "curl https://example.com" })),
        alan_agent_protocol::ToolCapability::Network
    );
    assert_eq!(
        vm_tool.capability(&json!({ "command": "ls /personal" })),
        alan_agent_protocol::ToolCapability::Read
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
    let vm = manager.boot(boot_cfg(&rt2)).await.unwrap();
    let after_reboot = vm
        .exec_in_vm("read-rootfs usr/local/bin/mytool")
        .await
        .unwrap();
    assert_eq!(after_reboot.stdout, "v1-installed");

    // Offline snapshot captures `disk/data/rootfs/`; destructive overwrite rolls back cleanly.
    vm.stop().await.unwrap();
    manager
        .snapshot(
            "rootfs-box",
            "rootfs-v1",
            Some("with mytool v1".to_string()),
        )
        .unwrap();
    let rt3 = dir.path().join("rt3");
    let vm = manager.boot(boot_cfg(&rt3)).await.unwrap();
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

    vm.stop().await.unwrap();
    manager.rollback("rootfs-box", "rootfs-v1").unwrap();
    let rt4 = dir.path().join("rt4");
    let vm = manager.boot(boot_cfg(&rt4)).await.unwrap();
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
async fn linux_guest_framed_exec_handles_no_trailing_newline_multiline_stderr_timeout_and_cancel_recovery()
 {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let tmp_dir = dir.path().join("tmp");
    let work_dir = dir.path().join("personal");
    fs::create_dir_all(&tmp_dir).unwrap();
    fs::create_dir_all(&work_dir).unwrap();

    let build_cmd = || {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", LIBKRUN_GUEST_AGENT_LOOP_SH])
            .env("ALAN_GUEST_WORKDIR", &work_dir)
            .env("TMPDIR", &tmp_dir);
        cmd
    };

    let mut channel = FramedGuestChannel::spawn(build_cmd()).await.unwrap();
    let initial_pid = channel.pid();

    // 1. Output without trailing newline MUST terminate cleanly and preserve exact bytes.
    let no_nl = channel.exec("test-vm", "printf foo", None).await.unwrap();
    assert_eq!(no_nl.exit_code, 0);
    assert_eq!(no_nl.stdout, "foo");
    assert_eq!(no_nl.stderr, "");

    // 2. Multi-line command with leading/trailing spaces, stderr, and non-zero exit code.
    let multi = channel
        .exec(
            "test-vm",
            "  printf 'line1 %s\\n' ok\nprintf 'err-msg' >&2\nexit 7",
            None,
        )
        .await
        .unwrap();
    assert_eq!(multi.exit_code, 7);
    assert_eq!(multi.stdout, "line1 ok\n");
    assert_eq!(multi.stderr, "err-msg");

    // 3. Output literally mimicking a framing header MUST NOT confuse the reader.
    let spoof = channel
        .exec("test-vm", "printf 'S_SPOOF 0 0 0'", None)
        .await
        .unwrap();
    assert_eq!(spoof.exit_code, 0);
    assert_eq!(spoof.stdout, "S_SPOOF 0 0 0");
    assert_eq!(spoof.stderr, "");

    // 3b. Missing `cwd` prefix (`cd '<dir>' || exit $?\n<cmd>`) aborts the ENTIRE command
    //     (including semicolon-separated and multi-line tail commands) without mutating `/personal`.
    let missing_cwd = channel
        .exec(
            "test-vm",
            "cd '/nonexistent-subdir-alan-test' || exit $?\ntouch leaked1; printf leaked2 > leaked2",
            None,
        )
        .await
        .unwrap();
    assert_ne!(missing_cwd.exit_code, 0);
    assert!(!work_dir.join("leaked1").exists());
    assert!(!work_dir.join("leaked2").exists());

    // 3c. Background producer still writing to inherited stdout after foreground exit MUST NOT
    //     emit surplus bytes past the advertised frame length or corrupt the next invocation.
    let bg_out = channel
        .exec(
            "test-vm",
            "printf initial; (i=0; while [ \"$i\" -lt 200 ]; do printf 'bg-noise-line-%d\\n' \"$i\"; i=$((i+1)); done) &",
            None,
        )
        .await
        .unwrap();
    assert_eq!(bg_out.exit_code, 0);
    assert!(bg_out.stdout.starts_with("initial"));
    let after_bg = channel
        .exec("test-vm", "printf framing-still-intact", None)
        .await
        .unwrap();
    assert_eq!(after_bg.exit_code, 0);
    assert_eq!(after_bg.stdout, "framing-still-intact");

    // 4. Bounded timeout atomically terminates and reaps the ENTIRE guest process group
    //    (including spawned subshell descendants) so no descendant can mutate persistent state
    //    after timeout, then cleanly recovers on respawn.
    let timed_err = channel
        .exec(
            "test-vm",
            "/bin/sh -c 'sleep 2; printf survived > after-timeout'; wait",
            Some(Duration::from_secs(1)),
        )
        .await
        .unwrap_err();
    assert!(
        timed_err.to_string().contains("timed out"),
        "expected timeout error, got {timed_err:?}"
    );
    assert!(
        channel.needs_restart(),
        "timed-out exec must terminate workload group and schedule clean session respawn"
    );
    // Wait past the killed descendant's 2s timer to prove it was genuinely terminated.
    tokio::time::sleep(Duration::from_millis(2200)).await;
    assert!(
        !work_dir.join("after-timeout").exists(),
        "timed-out command's descendant MUST NOT survive to write files after timeout"
    );

    let mut channel = FramedGuestChannel::spawn(build_cmd()).await.unwrap();
    assert_ne!(channel.pid(), initial_pid);
    let after_timeout = channel
        .exec("test-vm", "printf after-timeout", None)
        .await
        .unwrap();
    assert_eq!(after_timeout.exit_code, 0);
    assert_eq!(after_timeout.stdout, "after-timeout");

    // 5. Abrupt host future cancellation kills the abandoned workload group and schedules clean
    //    session recovery so the next execution NEVER reads stale framing bytes.
    let mid_pid = channel.pid();
    let cancelled = tokio::time::timeout(
        Duration::from_millis(150),
        channel.exec("test-vm", "sleep 30; printf stale-late-output", None),
    )
    .await;
    assert!(cancelled.is_err(), "outer cancellation timeout should fire");
    assert!(
        channel.needs_restart(),
        "abruptly cancelled exec must mark channel for recovery"
    );

    // Recover the channel (same path `LibkrunKvmSubstrate::ensure_healthy_channel` runs).
    channel.kill_and_wait().await;
    let mut recovered = FramedGuestChannel::spawn(build_cmd()).await.unwrap();
    assert_ne!(recovered.pid(), mid_pid);
    let follow = recovered
        .exec("test-vm", "printf recovered-after-cancel", None)
        .await
        .unwrap();
    assert_eq!(follow.exit_code, 0);
    assert_eq!(follow.stdout, "recovered-after-cancel");
    assert_eq!(follow.stderr, "");

    recovered.kill_and_wait().await;

    // 6. Refreshing `0o555` guest helper binaries on reboot/recovery must succeed as an
    //    unprivileged user (atomic rename replaces read-only target cleanly).
    let helper = dir.path().join("alan-busybox");
    write_executable_atomic(&helper, b"v1-binary").unwrap();
    write_executable_atomic(&helper, b"v2-binary").unwrap();
    assert_eq!(fs::read(&helper).unwrap(), b"v2-binary");
}

#[test]
fn workstation_mount_adapter_combines_all_mounts_preserving_ro_rw_and_denylist() {
    use alan_agent_engine::tools::{ToolExecutionAuthority, ToolExecutionBinding};
    use alan_hostfs::{HostDirAccess, HostDirFs};
    use alan_kernel::{LiveNamespace, Namespace, Pid};
    use alan_service_manager::{HostMountAccess, HostMountService};

    use super::mount_adapter::{WorkstationHostMountExportAdapter, WorkstationMountExport};

    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let proj_root = dunce::canonicalize(dir.path()).unwrap().join("host-proj");
    let personal_root = dunce::canonicalize(dir.path()).unwrap().join("personal");
    let native_root = dunce::canonicalize(dir.path()).unwrap().join("native-repo");
    fs::create_dir_all(proj_root.join(".ssh")).unwrap();
    fs::create_dir_all(&personal_root).unwrap();
    fs::create_dir_all(&native_root).unwrap();

    let proj_tree = Arc::new(HostDirFs::new(&proj_root, HostDirAccess::ReadOnly).unwrap());
    let personal_tree = Arc::new(HostDirFs::new(&personal_root, HostDirAccess::ReadWrite).unwrap());
    let denied_ssh = proj_root.join(".ssh");

    let service = HostMountService::new(Arc::new(WorkstationHostMountExportAdapter));
    let pid = Pid::new(42);
    service.register_process(pid, LiveNamespace::new(Namespace::new()));

    // Register with the exact production grant IDs where `workstation-host-projection` sorts
    // BEFORE `workstation-personal` in `HostMountService`'s `BTreeMap`.
    service
        .grant_direct_with_scopes(
            pid,
            "workstation-personal".to_string(),
            "Workstation Personal".to_string(),
            "/mnt/personal".to_string(),
            HostMountAccess::ReadWrite,
            Arc::new(WorkstationMountExport::personal(
                personal_tree,
                personal_root.clone(),
            )),
            "workstation-vm",
            Vec::new(),
        )
        .unwrap();
    service
        .grant_direct_with_scopes(
            pid,
            "workstation-host-projection".to_string(),
            "Workstation Host Projection".to_string(),
            "/mnt/workstation".to_string(),
            HostMountAccess::ReadOnly,
            Arc::new(WorkstationMountExport::host_projection(
                proj_tree,
                proj_root.clone(),
                vec![denied_ssh.clone()],
            )),
            "workstation-vm",
            Vec::new(),
        )
        .unwrap();
    let native_export = crate::host_mounts::native_export(
        "/mnt/project-1",
        &native_root,
        HostMountAccess::ReadWrite,
    )
    .unwrap();
    service
        .grant_direct_with_scopes(
            pid,
            "project-1".to_string(),
            "Project 1".to_string(),
            "/mnt/project-1".to_string(),
            HostMountAccess::ReadWrite,
            native_export,
            "local-user",
            Vec::new(),
        )
        .unwrap();

    let binding = ToolExecutionBinding::awaiting_host_projection(
        PathBuf::from("/"),
        dir.path().join("scratch"),
    );
    let reconciled = service.reconcile(pid.as_u64(), binding).unwrap();
    let adapter = reconciled.adapter().expect("adapter installed");
    let sandbox = adapter.sandbox().unwrap();
    let spec = sandbox.spec();

    // Read-only host projection MUST NEVER be marked writable.
    assert!(
        !spec.writable_roots.contains(&proj_root),
        "RO host projection must stay read-only in sandbox: {:?}",
        spec.writable_roots
    );
    // Personal storage AND native RW grant MUST both be writable and readable.
    assert!(spec.writable_roots.contains(&personal_root));
    assert!(spec.writable_roots.contains(&native_root));
    assert!(spec.readable_roots.contains(&proj_root));
    assert!(spec.readable_roots.contains(&personal_root));
    assert!(spec.readable_roots.contains(&native_root));
    // Layer 1 read denylist from the host projection MUST be preserved in the combined sandbox.
    assert!(spec.read_denylist.contains(&denied_ssh));
    // Default cwd from `/` must prefer RW `/mnt/personal`, NOT RO `/mnt/workstation`.
    assert_eq!(adapter.cwd().unwrap(), personal_root);
}

#[test]
fn bash_tool_rejects_unmounted_shared_cwd_instead_of_silently_using_personal() {
    let substrate = Arc::new(SimulatedVmSubstrate::new());
    let tool = WorkstationVmBashTool::new_for_test(
        substrate,
        VmInstanceHandle {
            backend: VmBackendKind::Simulated,
            vm_id: "alan-ws-cwd-check".to_string(),
            pid: None,
            detail: "test".to_string(),
        },
    );

    // Initial namespace root `/` defaults cleanly to `/personal`.
    assert_eq!(
        tool.resolve_guest_cwd(Path::new("/"), None).unwrap(),
        "/personal"
    );
    // Shared cwd inside `/mnt/personal/repo` maps directly to `/personal/repo`.
    assert_eq!(
        tool.resolve_guest_cwd(Path::new("/mnt/personal/repo"), None)
            .unwrap(),
        "/personal/repo"
    );
    // Delegated Host-only project mount NOT mounted in the VM MUST fail closed (never silently `/personal`).
    let err = tool
        .resolve_guest_cwd(Path::new("/mnt/project-request-1"), None)
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("not mounted inside the Local VM Workstation"),
        "expected fail-closed error for unmounted shared cwd, got {err:?}"
    );
    // Relative explicit `cwd` under an unmounted shared cwd MUST also fail closed.
    assert!(
        tool.resolve_guest_cwd(Path::new("/mnt/project-request-1"), Some("src"))
            .is_err()
    );
    // Explicit absolute `cwd` targeting `/mnt/personal` still works explicitly.
    assert_eq!(
        tool.resolve_guest_cwd(Path::new("/mnt/project-request-1"), Some("/mnt/personal"))
            .unwrap(),
        "/personal"
    );
}

#[tokio::test]
async fn bash_tool_enforces_process_mount_authority_and_access_modes_before_vm_dispatch() {
    use alan_agent_engine::tools::{
        Tool, ToolContext, ToolExecutionAuthority, ToolExecutionBinding,
    };
    use alan_hostfs::{HostDirAccess, HostDirFs};
    use alan_kernel::{LiveNamespace, Namespace, Pid};
    use alan_service_manager::{HostMountAccess, HostMountService};
    use serde_json::json;

    use super::mount_adapter::{WorkstationHostMountExportAdapter, WorkstationMountExport};

    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let personal_dir = dir.path().join("personal");
    let proj_dir = dir.path().join("host-proj");
    let scratch_dir = dir.path().join("scratch");
    fs::create_dir_all(&personal_dir).unwrap();
    fs::create_dir_all(&proj_dir).unwrap();
    fs::create_dir_all(&scratch_dir).unwrap();
    fs::create_dir_all(dir.path().join("ws/disk/image")).unwrap();
    fs::create_dir_all(dir.path().join("ws/disk/data/rootfs")).unwrap();
    fs::write(dir.path().join("ws/disk/image/private.img"), b"sparse").unwrap();
    let canonical_personal = dunce::canonicalize(&personal_dir).unwrap();
    let canonical_proj = dunce::canonicalize(&proj_dir).unwrap();

    let substrate = Arc::new(SimulatedVmSubstrate::new());
    let spec = VmLaunchSpec {
        workstation_name: "auth-box".to_string(),
        workstation_root: dir.path().join("ws"),
        vm_id: "alan-ws-auth-box".to_string(),
        runtime_dir: dir.path().join("rt"),
        disk_image_path: dir.path().join("ws/disk/image/private.img"),
        personal_dir: canonical_personal.clone(),
        cache_dir: dir.path().join("ws/disk/data/cache"),
        browser_profile_dir: dir.path().join("ws/disk/data/browser-profile"),
        rootfs_dir: dir.path().join("ws/disk/data/rootfs"),
        projection_ap_socket: None,
        projection_mount_point: Some("/mnt/workstation".to_string()),
        cpus: 2,
        memory_mib: 1024,
        network_enabled: false,
    };
    let handle = substrate.start(&spec).await.unwrap();
    let tool = WorkstationVmBashTool::new_for_authority_test(
        substrate.clone(),
        handle.clone(),
        canonical_personal.clone(),
        Some("/mnt/workstation".to_string()),
        Some(canonical_proj.clone()),
        Vec::new(),
    );

    let service = HostMountService::new(Arc::new(WorkstationHostMountExportAdapter));
    let personal_fs =
        Arc::new(HostDirFs::new(&canonical_personal, HostDirAccess::ReadWrite).unwrap());
    let proj_fs = Arc::new(HostDirFs::new(&canonical_proj, HostDirAccess::ReadOnly).unwrap());

    let make_ctx = |pid: Pid| {
        let binding = service
            .reconcile(
                pid.as_u64(),
                ToolExecutionBinding::awaiting_host_projection(
                    PathBuf::from("/"),
                    scratch_dir.clone(),
                ),
            )
            .unwrap();
        ToolContext::from_binding(binding, Arc::new(alan_agent_engine::Config::default()))
    };

    // 1. Child with NO delegated Host Mounts (default cwd `/`): MUST fail closed!
    let unprivileged_child = Pid::new(201);
    service.register_process(unprivileged_child, LiveNamespace::new(Namespace::new()));
    let err = tool
        .execute(
            json!({ "command": "write pwned.txt nope" }),
            &make_ctx(unprivileged_child),
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("no active mount authority"),
        "child with zero mounts must be denied, got {err:#}"
    );
    assert!(!canonical_personal.join("pwned.txt").exists());

    // 2. Child with ONLY Read-Only `/mnt/personal` delegation: MUST fail closed (never escalate to RW)!
    let ro_child = Pid::new(202);
    service.register_process(ro_child, LiveNamespace::new(Namespace::new()));
    service
        .grant_direct_with_scopes(
            ro_child,
            "child-personal-ro".to_string(),
            "Personal RO".to_string(),
            "/mnt/personal".to_string(),
            HostMountAccess::ReadOnly,
            Arc::new(WorkstationMountExport::personal(
                personal_fs.clone(),
                canonical_personal.clone(),
            )),
            "root",
            Vec::new(),
        )
        .unwrap();
    let err = tool
        .execute(
            json!({ "command": "write pwned.txt nope" }),
            &make_ctx(ro_child),
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("ReadWrite mount authority"),
        "read-only /mnt/personal child must be denied RW VM execution, got {err:#}"
    );
    assert!(!canonical_personal.join("pwned.txt").exists());

    // 3. Child with ReadWrite `/mnt/personal` ONLY (lacking VM's `/mnt/workstation` projection): MUST fail closed!
    let partial_child = Pid::new(203);
    service.register_process(partial_child, LiveNamespace::new(Namespace::new()));
    service
        .grant_direct_with_scopes(
            partial_child,
            "child-personal-rw".to_string(),
            "Personal RW".to_string(),
            "/mnt/personal".to_string(),
            HostMountAccess::ReadWrite,
            Arc::new(WorkstationMountExport::personal(
                personal_fs.clone(),
                canonical_personal.clone(),
            )),
            "root",
            Vec::new(),
        )
        .unwrap();
    let err = tool
        .execute(
            json!({ "command": "write pwned.txt nope" }),
            &make_ctx(partial_child),
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("lacks read mount authority for `/mnt/workstation`"),
        "child missing /mnt/workstation must be denied when VM mounts it, got {err:#}"
    );
    assert!(!canonical_personal.join("pwned.txt").exists());

    // 4. Fully authorized Process (RW `/mnt/personal` + RO `/mnt/workstation`): succeeds!
    service
        .grant_direct_with_scopes(
            partial_child,
            "child-proj-ro".to_string(),
            "Host Proj RO".to_string(),
            "/mnt/workstation".to_string(),
            HostMountAccess::ReadOnly,
            Arc::new(WorkstationMountExport::host_projection(
                proj_fs,
                canonical_proj,
                Vec::new(),
            )),
            "root",
            Vec::new(),
        )
        .unwrap();
    let ok = tool
        .execute(
            json!({ "command": "write authorized.txt allowed" }),
            &make_ctx(partial_child),
        )
        .await
        .unwrap();
    assert_eq!(ok["success"], json!(true));
    assert_eq!(ok["execution"]["services"], json!(["/mnt/workstation"]));
    assert_eq!(
        fs::read_to_string(canonical_personal.join("authorized.txt")).unwrap(),
        "allowed"
    );

    // 5. Revoking `/mnt/personal` immediately revokes VM bash execution on next reconciliation.
    service.revoke("child-personal-rw", "root").unwrap();
    let err = tool
        .execute(
            json!({ "command": "write after-revoke.txt nope" }),
            &make_ctx(partial_child),
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("ReadWrite mount authority"),
        "revoked /mnt/personal must deny execution immediately, got {err:#}"
    );
    assert!(!canonical_personal.join("after-revoke.txt").exists());

    substrate.stop(&handle).await.unwrap();
}
