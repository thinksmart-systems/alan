#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::print_stderr,
        reason = "test fixtures fail fast and log Linux guest kernel diagnostics"
    )
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use alan_agent_engine::runtime::executable_arena::{
    ArenaContrastRecord, ArenaProbeDimension, ArenaProbeProfile, ArenaVerdictKind,
};
use alan_agent_engine::tools::SandboxBackendKind;
use alan_agent_engine::{
    ArenaContenderRequest, ArenaMode, ArenaSpawnFn, ArenaSubagentOutput, ArenaVerifierRequest,
    BranchFsApClient, DEFAULT_ARENA_CONTENDER_MOUNT_TARGET, ExecutableArenaError,
    ExecutableArenaRequest, IsolatedWorkspaceRequest, LlmClient, ToolRegistry,
    WorkspaceIsolationPort, WorkspaceSyncStatus,
};
use alan_agent_protocol::{SpawnHandle, SpawnMountAccess};
use alan_ap::InProcessTransport;
use alan_branchfs::contains_raw_host_path;
use alan_kernel::{Access, LiveNamespace, MountFs, Namespace, Pid};
use alan_llm::MockLlmProvider;
use alan_os_host::{
    AlanOsHost, CowHostRuntime, CowWorkspaceConfig, CowWorkspaceManager, HostBootConfig,
    HostCommandPlane, HostEndpointPaths, LocalAttachment, SystemStorePaths, host_mounts,
};
use alan_service_manager::{HostMountAccess, HostMountService};
use alan_shell::Shell;
use serde_json::json;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

fn init_temp_git_repo(repo_dir: &Path) {
    fs::create_dir_all(repo_dir.join("src")).unwrap();
    fs::write(
        repo_dir.join("src/lib.rs"),
        "pub fn val() -> i32 {\n    1\n}\n",
    )
    .unwrap();
    fs::write(repo_dir.join("README.md"), "e2e test repo\n").unwrap();

    for args in [
        vec!["init"],
        vec!["config", "user.name", "Alan Test"],
        vec!["config", "user.email", "alan@example.com"],
        vec!["add", "."],
        vec!["commit", "-m", "initial"],
    ] {
        let output = Command::new("git")
            .args(&args)
            .current_dir(repo_dir)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    // Include an uncommitted local edit that the CoW clone must preserve while keeping Host isolated.
    fs::write(repo_dir.join("DIRTY.txt"), "local uncommitted edit\n").unwrap();
}

fn platform_os_sandbox_backend() -> SandboxBackendKind {
    #[cfg(target_os = "macos")]
    {
        SandboxBackendKind::Seatbelt
    }
    #[cfg(target_os = "linux")]
    {
        SandboxBackendKind::LinuxReifiedNamespace
    }
}

#[tokio::test]
async fn cow_manager_binds_branchfs_and_executable_arena_end_to_end() {
    let temp = tempfile::tempdir().unwrap();
    let host_repo = temp.path().join("project");
    init_temp_git_repo(&host_repo);
    let canonical_repo = fs::canonicalize(&host_repo).unwrap();
    let repo_str = canonical_repo.to_string_lossy().to_string();

    let system_store = SystemStorePaths::from_root(&temp.path().join("System Store")).unwrap();
    let (cow_manager, gc_report) = CowWorkspaceManager::new(
        CowWorkspaceConfig::new(system_store.clone(), "e2e-instance").unwrap(),
    )
    .unwrap();
    assert_eq!(gc_report.swept_workspaces, 0);

    let host_mount = HostMountService::new(Arc::new(host_mounts::NativeHostMountExportAdapter));
    let parent_pid = Pid::new(42);
    let parent_live_ns = LiveNamespace::new(Namespace::new());
    host_mount.register_process(parent_pid, parent_live_ns.clone());
    let req_id = host_mount
        .request_project_mount(parent_pid, HostMountAccess::ReadWrite)
        .unwrap();
    let source_grant = host_mounts::approve_host_mount(
        &host_mount,
        &req_id,
        &canonical_repo,
        "test-approval",
        "local-user",
    )
    .unwrap();

    let runtime = CowHostRuntime::new(cow_manager.clone());
    runtime.attach_host_mount(host_mount.clone());
    runtime.ensure_base_branch().await.unwrap();
    runtime
        .branch_adapter()
        .set_default_source_grant(Some(source_grant.id.clone()));

    let mut root_ns = Namespace::new();
    root_ns.mount(
        "/mnt/branch",
        InProcessTransport::new(runtime.branch_fs().clone()),
        Access::ReadWrite,
    );
    let branch_transport = InProcessTransport::new(Arc::new(MountFs::new(root_ns)));
    let branch_client = BranchFsApClient::at_namespace_mount(branch_transport);

    let arena_request = ExecutableArenaRequest {
        mode: ArenaMode::Executable,
        problem_statement: "Update val() to return 42 cleanly.".to_string(),
        acceptance_criteria: "src/lib.rs returns 42 and uncommitted DIRTY.txt stays intact."
            .to_string(),
        source_grant: Some(source_grant.id.clone()),
        base_branch_id: "base".to_string(),
        workstream: Some("fix-val".to_string()),
        rollout_ref: Some("rollout-e2e-1".to_string()),
        why: Some("Verify executable alan-arena end-to-end CoW lifecycle".to_string()),
        network_denied: true,
        max_contenders: 4,
        probe_profile: None,
        contenders: vec![
            ArenaContenderRequest {
                candidate_id: "cand-alpha".to_string(),
                role: "arena-contender-1".to_string(),
                model: Some("model-a".to_string()),
                task: "Set val() to 42 in src/lib.rs".to_string(),
                timeout_secs: Some(60),
                dimension: None,
            },
            ArenaContenderRequest {
                candidate_id: "cand-beta".to_string(),
                role: "arena-contender-2".to_string(),
                model: Some("model-b".to_string()),
                task: "Set val() to 99 in src/lib.rs".to_string(),
                timeout_secs: Some(60),
                dimension: None,
            },
        ],
        verifier: ArenaVerifierRequest::default(),
        read_only_mounts: Vec::new(),
    };

    // 1. Fail-closed gate: HostMountPathGuard MUST refuse before creating any CoW clone.
    let noop_spawn: ArenaSpawnFn =
        Arc::new(|_, _| Box::pin(async { Ok(ArenaSubagentOutput::completed("unexpected")) }));
    let blocked_coord = runtime
        .arena_coordinator(host_mount.clone(), parent_pid)
        .with_sandbox_backend(SandboxBackendKind::HostMountPathGuard);
    let err = blocked_coord
        .run_bakeoff(&arena_request, noop_spawn, &CancellationToken::new())
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        ExecutableArenaError::UnsafeSandboxBackend {
            backend: "host_mount_path_guard"
        }
    ));
    assert_eq!(cow_manager.active_count(), 0);

    // 2. Full executable bakeoff behind OS-enforced sandbox backend.
    let coordinator = runtime
        .arena_coordinator(host_mount.clone(), parent_pid)
        .with_sandbox_backend(platform_os_sandbox_backend());
    let next_child_pid = Arc::new(AtomicU64::new(100));
    let hm_for_spawn = host_mount.clone();
    let repo_str_for_spawn = repo_str.clone();
    let source_grant_id = source_grant.id.clone();

    let spawn_fn: ArenaSpawnFn = Arc::new(move |spec, _cancel| {
        let hm = hm_for_spawn.clone();
        let next_pid = next_child_pid.clone();
        let repo_str = repo_str_for_spawn.clone();
        let source_grant_id = source_grant_id.clone();
        Box::pin(async move {
            let role = match &spec.target {
                alan_agent_protocol::SpawnTarget::AdHocSubagent { role } => role.clone(),
                _ => String::new(),
            };
            assert_eq!(spec.handles, vec![SpawnHandle::ApprovalScope]);
            assert!(
                !spec.launch.task.contains(&repo_str),
                "raw Host path leaked into subagent task: {}",
                spec.launch.task
            );
            assert!(
                !contains_raw_host_path(&spec.launch.task),
                "raw Host path pattern leaked into subagent task: {}",
                spec.launch.task
            );

            let child_pid = Pid::new(next_pid.fetch_add(1, Ordering::Relaxed));
            let child_ns = LiveNamespace::new(Namespace::new());
            hm.register_child_process(parent_pid, child_pid, child_ns.clone(), &spec.host_mounts)
                .unwrap();
            let shell = Shell::new(InProcessTransport::new(Arc::new(
                MountFs::from_live_namespace(child_ns),
            )));

            if role == "arena-verifier" {
                assert!(spec.runtime_overrides.read_only);
                assert_eq!(spec.host_mounts.len(), 2);
                assert!(
                    spec.host_mounts
                        .iter()
                        .all(|m| m.access == SpawnMountAccess::ReadOnly)
                );

                // Read-only view sees candidate mutations directly via delegated HostMountService.
                let alpha_src = String::from_utf8(
                    shell
                        .cat("/mnt/arena-candidates/cand-alpha/src/lib.rs")
                        .await
                        .unwrap(),
                )
                .unwrap();
                let beta_src = String::from_utf8(
                    shell
                        .cat("/mnt/arena-candidates/cand-beta/src/lib.rs")
                        .await
                        .unwrap(),
                )
                .unwrap();
                assert!(alpha_src.contains("42"));
                assert!(beta_src.contains("99"));

                // Verifier write must fail even if attempted on its ReadOnly mount.
                assert!(
                    shell
                        .write("/mnt/arena-candidates/cand-alpha/src/lib.rs", b"tamper")
                        .await
                        .is_err()
                );

                hm.unregister_process(child_pid);
                Ok(
                    ArenaSubagentOutput::completed("verified").with_structured_output(json!({
                        "scores": [
                            {"candidate": "Contender A", "score": 0.98, "summary": "val() == 42"},
                            {"candidate": "Contender B", "score": 0.40, "summary": "val() == 99"}
                        ],
                        "winner": "Contender A",
                        "rationale": "Contender A satisfies src/lib.rs == 42"
                    })),
                )
            } else {
                assert!(!spec.runtime_overrides.read_only);
                assert_eq!(spec.host_mounts.len(), 1);
                assert_eq!(spec.host_mounts[0].access, SpawnMountAccess::ReadWrite);
                assert_ne!(spec.host_mounts[0].grant, source_grant_id);
                assert_eq!(
                    spec.host_mounts[0].target,
                    PathBuf::from(DEFAULT_ARENA_CONTENDER_MOUNT_TARGET)
                );

                // Verify uncommitted DIRTY.txt is cloned under NativeCow and `.git/HEAD` cannot be written.
                #[cfg(target_os = "macos")]
                {
                    let dirty =
                        String::from_utf8(shell.cat("/mnt/work/DIRTY.txt").await.unwrap()).unwrap();
                    assert_eq!(dirty, "local uncommitted edit\n");
                }
                #[cfg(not(target_os = "macos"))]
                if let Ok(bytes) = shell.cat("/mnt/work/DIRTY.txt").await {
                    assert_eq!(
                        String::from_utf8(bytes).unwrap(),
                        "local uncommitted edit\n"
                    );
                }
                assert!(
                    shell
                        .write("/mnt/work/.git/HEAD", b"corrupt")
                        .await
                        .is_err()
                );

                let new_val = if spec.launch.task.contains("cand-alpha") {
                    42
                } else {
                    99
                };
                shell
                    .write(
                        "/mnt/work/src/lib.rs",
                        format!("pub fn val() -> i32 {{\n    {new_val}\n}}\n").as_bytes(),
                    )
                    .await
                    .unwrap();

                hm.unregister_process(child_pid);
                Ok(ArenaSubagentOutput::completed(format!(
                    "Updated src/lib.rs to {new_val}"
                )))
            }
        })
    });

    let result = coordinator
        .run_bakeoff(&arena_request, spawn_fn, &CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(result.mode, ArenaMode::Executable);
    assert_eq!(result.verdict, ArenaVerdictKind::SelectCandidate);
    assert!(!result.kept_base);
    assert_eq!(result.selected_candidate_id.as_deref(), Some("cand-alpha"));
    let winner_ws_ref = result.selected_workspace_ref.clone().unwrap();
    assert_eq!(result.purged_losers, vec!["cand-beta".to_string()]);
    assert_eq!(cow_manager.active_count(), 1);

    // Inspect /mnt/branch records via aP: opaque workspace_ref, zero raw Host paths.
    let winner_branch = branch_client.read_branch("cand-alpha").await.unwrap();
    assert_eq!(
        winner_branch.workspace_ref.as_deref(),
        Some(winner_ws_ref.as_str())
    );
    assert!(
        winner_branch
            .diff_summary
            .as_deref()
            .is_some_and(|s| s.contains("src/lib.rs"))
    );
    assert!(!contains_raw_host_path(
        winner_branch.diff_summary.as_deref().unwrap()
    ));
    assert!(branch_client.read_branch("cand-beta").await.is_err());

    let selected_doc = branch_client.read_selected().await.unwrap();
    let selected_text = serde_json::to_string(&selected_doc).unwrap();
    assert!(!selected_text.contains(&repo_str));
    assert!(!contains_raw_host_path(&selected_text));

    let events_text = branch_client.read_events().await.unwrap();
    assert!(!events_text.contains(&repo_str));
    assert!(!contains_raw_host_path(&events_text));

    // Host project files remain completely untouched.
    assert_eq!(
        fs::read_to_string(canonical_repo.join("src/lib.rs")).unwrap(),
        "pub fn val() -> i32 {\n    1\n}\n"
    );

    // 3. Exit flush writes unified .patch + scorecard summary and deletes physical clone.
    let flush_report = runtime.flush_on_exit(Some(&host_mount)).await.unwrap();
    assert_eq!(cow_manager.active_count(), 0);
    assert!(flush_report.flushed_workspaces.is_empty());

    let evidence_dir = system_store.cow_workspace_evidence().unwrap();
    let patch_path = evidence_dir.join(format!("{winner_ws_ref}.patch"));
    let summary_path = evidence_dir.join(format!("{winner_ws_ref}.summary.json"));
    assert!(patch_path.is_file(), "expected flushed winner patch");
    assert!(summary_path.is_file(), "expected flushed winner summary");

    let patch_text = fs::read_to_string(&patch_path).unwrap();
    assert!(
        patch_text.contains("Alan-Workstream: fix-val"),
        "{patch_text}"
    );
    assert!(
        patch_text.contains("Alan-Rollout: rollout-e2e-1"),
        "{patch_text}"
    );
    assert!(
        patch_text.contains("Alan-Why: Verify executable alan-arena end-to-end CoW lifecycle"),
        "{patch_text}"
    );
    assert!(patch_text.contains("+    42"), "{patch_text}");

    // 4. Contrastive k=1 (INV vs DOM) probe returning KEEP_BASE purges all clones & writes zero patches.
    let probe_request = ExecutableArenaRequest {
        mode: ArenaMode::Executable,
        problem_statement: "Keep base when contenders regress val()".to_string(),
        acceptance_criteria: "Must improve on baseline without breaking checks".to_string(),
        source_grant: Some(source_grant.id.clone()),
        base_branch_id: "base".to_string(),
        workstream: Some("probe-keep-base".to_string()),
        rollout_ref: Some("rollout-e2e-keep-base".to_string()),
        why: Some("Verify KEEP_BASE purges all CoW clones".to_string()),
        network_denied: true,
        max_contenders: 4,
        probe_profile: Some(
            ArenaProbeProfile::default_k1().with_baseline_summary("Baseline val() returns 1"),
        ),
        contenders: Vec::new(),
        verifier: ArenaVerifierRequest::default(),
        read_only_mounts: Vec::new(),
    };
    let keep_base_spawn: ArenaSpawnFn = Arc::new(|spec, _cancel| {
        Box::pin(async move {
            let role = match &spec.target {
                alan_agent_protocol::SpawnTarget::AdHocSubagent { role } => role.as_str(),
                _ => "",
            };
            if role == "arena-verifier" {
                Ok(
                    ArenaSubagentOutput::completed("keep_base").with_structured_output(json!({
                        "scores": [
                            {"candidate": "Contender A", "score": 0.2, "summary": "regressed"},
                            {"candidate": "Contender B", "score": 0.3, "summary": "incomplete"}
                        ],
                        "verdict": "keep_base",
                        "winner": null,
                        "rationale": "Neither INV nor DOM beat base; keep base."
                    })),
                )
            } else {
                Ok(ArenaSubagentOutput::completed(format!(
                    "probe output from {role}"
                )))
            }
        })
    });
    let probe_res = coordinator
        .run_bakeoff(&probe_request, keep_base_spawn, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(probe_res.verdict, ArenaVerdictKind::KeepBase);
    assert!(probe_res.kept_base);
    assert!(probe_res.selected_candidate_id.is_none());
    assert_eq!(probe_res.purged_losers, vec!["probe-inv", "probe-dom"]);
    assert_eq!(cow_manager.active_count(), 0);
    assert_eq!(coordinator.exit_registry().pending_count(), 0);
    assert!(branch_client.read_branch("probe-inv").await.is_err());
    assert!(branch_client.read_branch("probe-dom").await.is_err());
    let contrast = probe_res.contrast_record.as_ref().unwrap();
    assert_eq!(
        contrast.contenders[0].dimension,
        Some(ArenaProbeDimension::Inv)
    );
    assert_eq!(
        contrast.contenders[1].dimension,
        Some(ArenaProbeDimension::Dom)
    );
    let evidence_text = contrast.to_rollout_evidence_text().unwrap();
    assert!(!contains_raw_host_path(&evidence_text));
    assert!(!evidence_text.contains(&repo_str));
    assert_eq!(
        ArenaContrastRecord::extract_from_rollout_text(&evidence_text),
        vec![contrast.clone()]
    );
}

#[tokio::test]
async fn alan_os_host_boots_mounts_branchfs_and_flushes_cow_on_shutdown() {
    let temp = tempfile::tempdir().unwrap();
    let host_repo = temp.path().join("repo");
    init_temp_git_repo(&host_repo);
    let canonical_repo = fs::canonicalize(&host_repo).unwrap();

    let system_store = SystemStorePaths::from_root(&temp.path().join("System Store")).unwrap();
    let (cow_manager, _) = CowWorkspaceManager::new(
        CowWorkspaceConfig::new(system_store.clone(), "host-e2e").unwrap(),
    )
    .unwrap();

    let boot_config = HostBootConfig::ephemeral(
        Default::default(),
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    )
    .with_cow_workspace_manager(cow_manager.clone());
    boot_config
        .cow_runtime()
        .unwrap()
        .branch_adapter()
        .set_default_host_root(Some(canonical_repo.clone()));

    let runtime_dir = temp.path().join("runtime");
    fs::create_dir_all(&runtime_dir).unwrap();
    let paths = HostEndpointPaths::from_runtime_dir(&runtime_dir).unwrap();
    let host = AlanOsHost::boot(boot_config, paths.clone()).await.unwrap();

    let (tx, rx) = oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        host.serve_until(async move {
            let _ = rx.await;
        })
        .await
    });

    let attachment = LocalAttachment::new(paths).connect().await.unwrap();
    let shell = Shell::new(attachment.root.clone());

    // `/mnt/branch` is live inside the booted Host namespace and triggers CoW creation via `ctl`.
    let entries = shell.ls("/mnt/branch").await.unwrap();
    assert!(entries.iter().any(|e| e == "ctl"));

    shell
        .write(
            "/mnt/branch/ctl",
            br#"{"op":"fork","id":"cand-host","from":"base","delta":"host e2e branch"}"#,
        )
        .await
        .unwrap();
    assert_eq!(cow_manager.active_count(), 1);

    let record_raw =
        String::from_utf8(shell.cat("/mnt/branch/branches/cand-host").await.unwrap()).unwrap();
    let record: serde_json::Value = serde_json::from_str(&record_raw).unwrap();
    let ws_ref = record["workspace_ref"].as_str().unwrap().to_string();
    assert!(!contains_raw_host_path(&record_raw));

    shell
        .write(
            "/mnt/branch/ctl",
            br#"{"op":"score","id":"cand-host","score":0.91,"summary":"host branch ready"}"#,
        )
        .await
        .unwrap();
    shell
        .write("/mnt/branch/ctl", br#"{"op":"select","id":"cand-host"}"#)
        .await
        .unwrap();

    let _ = tx.send(());
    server.await.unwrap().unwrap();

    // Host exit must purge the active CoW clone and persist evidence.
    assert_eq!(cow_manager.active_count(), 0);
    let evidence_dir = system_store.cow_workspace_evidence().unwrap();
    assert!(
        evidence_dir.join(format!("{ws_ref}.patch")).is_file(),
        "expected Host shutdown to flush selected /mnt/branch workspace evidence"
    );
}

#[tokio::test]
async fn m83_cow_workspace_isolation_port_handles_clean_sync_and_fail_closed_conflict() {
    check_promotion(None).await;
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[tokio::test]
#[ignore = "requires Apple container with kernel and pinned Rust guest"]
async fn apple_guest_text_requires_reviewed_host_promotion() {
    check_promotion(Some("microvm")).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires KVM, libkrun, embedded guest binaries and a CoW volume"]
async fn linux_kvm_requires_reviewed_host_promotion() {
    // libtest cannot dispatch VMM children. Use the production entry point.
    alan_os_host::krun::set_child_executable(Path::new(env!("CARGO_BIN_EXE_alan-os-host")))
        .unwrap();
    check_promotion(Some("microvm")).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires rootless crun, FUSE, inaccessible KVM and a CoW volume"]
async fn linux_oci_requires_reviewed_host_promotion() {
    check_promotion(Some("oci")).await;
}

async fn check_promotion(guest: Option<&str>) {
    use alan_agent_engine::{
        Config,
        tools::{Tool, ToolContext, ToolExecutionAuthority, ToolExecutionBinding},
    };
    let temp = tempfile::tempdir().unwrap();
    let host_repo = temp.path().join("project");
    init_temp_git_repo(&host_repo);
    let canonical_repo = fs::canonicalize(&host_repo).unwrap();

    let system_store = SystemStorePaths::from_root(&temp.path().join("System Store")).unwrap();
    let (cow_manager, _) = CowWorkspaceManager::new(
        CowWorkspaceConfig::new(system_store.clone(), "m83-cow-e2e").unwrap(),
    )
    .unwrap();

    let config = HostBootConfig::ephemeral(
        Default::default(),
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    )
    .with_cow_workspace_manager(cow_manager.clone());
    let paths = HostEndpointPaths::from_runtime_dir(&temp.path().join("runtime")).unwrap();
    let host = AlanOsHost::boot(config, paths.clone()).await.unwrap();
    let host_mount = host.host_mount_service();
    let parent_pid = host.root_pid();
    let adapter = host.cow_runtime().unwrap().isolation_adapter().clone();
    let control = HostCommandPlane::new(paths);
    let stop = CancellationToken::new();
    let done = stop.clone();
    let server = tokio::spawn(host.serve_until(done.cancelled_owned()));
    let req_id = host_mount
        .request_project_mount(parent_pid, HostMountAccess::ReadWrite)
        .unwrap();
    let source_grant = host_mounts::approve_host_mount(
        &host_mount,
        &req_id,
        &canonical_repo,
        "test-approval",
        "local-user",
    )
    .unwrap();

    // 1. Allocate isolated workspace for `write_mode = "cow_workspace"`, mutate via narrowed child mount, sync_back cleanly.
    let alloc1 = adapter
        .allocate_workspace(IsolatedWorkspaceRequest {
            workstream_name: "ws-clean".to_string(),
            source_grant_id: source_grant.id.clone(),
            source_namespace_path: PathBuf::from(&source_grant.namespace_path),
            rollout_ref: Some("rollout-m83-1".to_string()),
            why: "Clean M8.3 CoW sync-back".to_string(),
        })
        .await
        .unwrap();
    assert_ne!(alloc1.narrowed_grant.grant, source_grant.id);
    assert_eq!(
        alloc1.narrowed_grant.target,
        PathBuf::from(&source_grant.namespace_path)
    );
    assert!(!contains_raw_host_path(&alloc1.workspace_ref));

    let child1_pid = Pid::new(101);
    let child1_ns = LiveNamespace::new(Namespace::new());
    host_mount
        .register_child_process(
            parent_pid,
            child1_pid,
            child1_ns.clone(),
            std::slice::from_ref(&alloc1.narrowed_grant),
        )
        .unwrap();
    let binding = ToolExecutionBinding::awaiting_host_projection(
        alloc1.narrowed_grant.target.clone(),
        temp.path().join("scratch"),
    )
    .with_workspace_isolation(Some(adapter.clone()));
    let ctx = ToolContext::from_binding(
        host_mount.reconcile(child1_pid.as_u64(), binding).unwrap(),
        Arc::new(Config::default()),
    )
    .with_namespace(
        child1_pid.as_u64(),
        InProcessTransport::new(Arc::new(MountFs::from_live_namespace(child1_ns.clone()))),
    );
    let original = "pub fn val() -> i32 {\n    1\n}\n";
    let expected = original.replace("    1", "    77");
    let proposal = if let Some(isolation) = guest {
        #[cfg(target_os = "linux")]
        {
            if isolation == "oci" {
                let mut restricted = ctx.clone();
                restricted.isolation = Some(alan_agent_protocol::ExecutionIsolation::Microvm);
                let denied = alan_tools::BashTool
                    .execute(
                        json!({"command":"exit 0","isolation":"oci","inputs":[]}),
                        &restricted,
                    )
                    .await
                    .unwrap_err();
                assert!(denied.to_string().contains("accessible KVM"), "{denied}");
            }
            let check = alan_tools::BashTool
                .execute(
                    json!({
                        "command":r#"set -e
                    test -z "$ALAN_HOST_ONLY"
                    test ! -e .git
                    test ! -e /run/alan/ap.sock
                    test "$(wc -l < /proc/net/route)" -eq 1
                    if test -d /sys/class/net; then
                        grep -q virtiofs /proc/mounts
                    else
                        grep -q '^Seccomp:[[:space:]]*2$' /proc/self/status
                        for ns in user mnt pid net; do readlink /proc/self/ns/$ns; done
                    fi
                    for cache in "$CARGO_HOME" "$npm_config_store_dir" "$PIP_CACHE_DIR"; do
                      touch "$cache/poison"
                    done
                    uname -r
                    exit 33"#,
                        "isolation":isolation, "inputs":["src/lib.rs"]
                    }),
                    &ctx,
                )
                .await
                .unwrap();
            assert_eq!(check["exit_code"], 33, "{check}");
            let mut report = check["stdout"].as_str().unwrap().lines();
            if isolation == "oci" {
                for ns in ["user", "mnt", "pid", "net"] {
                    let host = fs::read_link(format!("/proc/self/ns/{ns}")).unwrap();
                    let child = report.next().unwrap();
                    assert!(child.starts_with(ns));
                    assert_ne!(child, host.to_str().unwrap());
                }
            }
            let release = report.next().unwrap();
            let host = fs::read_to_string("/proc/sys/kernel/osrelease").unwrap();
            assert_eq!(release == host.trim(), isolation == "oci");
            eprintln!("{isolation} guest kernel {release}");
        }
        let result = alan_tools::BashTool
            .execute(
                json!({
                    "command":"test -z \"$(find .cache -name poison)\" && sed -i 's/    1/    77/' src/lib.rs && cat src/lib.rs",
                    "isolation":isolation, "inputs":["src/lib.rs"]
                }),
                &ctx,
            )
            .await
            .unwrap();
        assert_eq!(result["exit_code"], 0, "{result}");
        assert_eq!(result["execution"]["required"], isolation);
        assert_eq!(
            result["execution"]["actual"],
            if isolation == "oci" {
                "rootless-oci"
            } else if cfg!(target_os = "linux") {
                "linux-kvm"
            } else {
                "apple-microvm"
            }
        );
        result["stdout"].as_str().unwrap().to_owned()
    } else {
        expected.clone()
    };
    assert_eq!(proposal, expected);
    // The guest chooses neither the path nor the authority for staging.
    alan_tools::EditFileTool
        .execute(
            json!({
                "path":"src/lib.rs", "old_string":original, "new_string":proposal,
            }),
            &ctx,
        )
        .await
        .unwrap();
    #[cfg(target_os = "linux")]
    if let Some(isolation) = guest {
        child1_ns.mount(
            "/mnt/metrics",
            InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::with_read_only_file(
                "summary",
                "workstream-101",
            ))),
            Access::ReadOnly,
        );
        host_mount
            .bind_guest_services(child1_pid, &["/mnt/metrics".into()])
            .unwrap();
        let check = |command: &str| {
            alan_tools::BashTool.execute(
                json!({
                    "command":command,"isolation":isolation,"inputs":["src/lib.rs"]
                }),
                &ctx,
            )
        };
        let instance = system_store.instance_workspaces("m83-cow-e2e").unwrap();
        let tree = || {
            fs::read_dir(&instance)
                .unwrap()
                .flatten()
                .map(|e| e.path().join("rootfs/workspace"))
                .find(|p| p.exists())
        };
        assert!(tree().is_none());
        let wait = |flag: &'static str| {
            let tree = &tree;
            tokio::time::timeout(std::time::Duration::from_secs(30), async move {
                loop {
                    match tree() {
                        Some(path) if !flag.is_empty() && path.join(flag).is_file() => {
                            return Some(path);
                        }
                        None if flag.is_empty() => return None,
                        _ => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
                    }
                }
            })
        };
        let mut cancelled = check("cat /agent/self/pid && touch ready && sleep 90");
        tokio::select! {
            result = &mut cancelled => panic!("exited before cancellation: {result:?}"),
            ready = wait("ready") => {ready.unwrap();}
        }
        drop(cancelled);
        wait("").await.unwrap();

        let mut pending = check(
            r#"
            set -e
            test "$(cat /agent/self/pid)" = 101
            test "$(ls /mnt)" = metrics
            test "$(cat /mnt/metrics/summary)" = workstream-101
            test ! -e /agent/root && test ! -e /run/alan/ap.sock || exit 2
            if (echo forged >/mnt/metrics/summary); then exit 3; fi
            exec 3</mnt/metrics/summary
            touch opened
            while ! test -f revoked; do sleep 0.1; done
            if cat <&3; then exit 4; fi
            echo revoked
        "#,
        );
        let path = tokio::select! {
            result = &mut pending => panic!("exited before revocation: {result:?}"),
            opened = wait("opened") => opened.unwrap().unwrap(),
        };
        child1_ns.unmount("/mnt/metrics");
        fs::write(path.join("revoked"), b"ok").unwrap();
        let result = pending.await.unwrap();
        assert_eq!(result["exit_code"], 0, "{result}");
        assert_eq!(result["stdout"], "revoked\n");
        let services = result["execution"]["services"].as_array().unwrap();
        assert_eq!(services.len(), 2);
        for path in ["/agent/self", "/mnt/metrics"] {
            assert!(services.contains(&json!(path)));
        }
        assert!(tree().is_none());
        assert!(check("touch denied").await.is_err());
    }
    host_mount.unregister_process(child1_pid);

    let handoff = adapter
        .collect_handoff(
            &alloc1,
            "ws-clean",
            Some("rollout-m83-1"),
            "Clean sync-back",
        )
        .await
        .unwrap();
    assert_eq!(handoff.sync_status, WorkspaceSyncStatus::PendingMerge);
    assert_eq!(handoff.changed_files, vec!["src/lib.rs".to_string()]);
    assert!(handoff.patch_evidence_ref.is_some());

    let fresh = adapter
        .collect_handoff(
            &alloc1,
            "ws-clean",
            Some("rollout-m83-1"),
            "Clean sync-back",
        )
        .await
        .unwrap();
    assert_ne!(fresh.patch_evidence_ref, handoff.patch_evidence_ref);
    assert!(adapter.sync_back(&alloc1, &handoff).await.is_err());
    let promote = |h: &alan_agent_engine::WorkspaceMergeHandoff| {
        control.promote_workspace(
            h.workspace_ref.clone(),
            h.patch_evidence_ref.clone().unwrap(),
        )
    };
    assert!(promote(&handoff).await.is_err());
    assert!(
        !fs::read_to_string(canonical_repo.join("src/lib.rs"))
            .unwrap()
            .contains("77")
    );
    let reviewed = fresh
        .patch_evidence_ref
        .as_deref()
        .unwrap()
        .strip_prefix("evidence://patches/")
        .unwrap();
    let patch = fs::read_to_string(
        system_store
            .cow_workspace_evidence()
            .unwrap()
            .join(reviewed),
    )
    .unwrap();
    assert!(patch.contains("+    77"), "{patch}");
    if guest.is_some() {
        promote(&fresh).await.unwrap();
    } else {
        let synced = adapter.sync_back(&alloc1, &fresh).await.unwrap();
        assert_eq!(synced.sync_status, WorkspaceSyncStatus::SyncedBack);
    }
    assert_eq!(
        fs::read_to_string(canonical_repo.join("src/lib.rs")).unwrap(),
        "pub fn val() -> i32 {\n    77\n}\n"
    );
    adapter
        .discard_workspace(&alloc1.workspace_ref)
        .await
        .unwrap();
    assert_eq!(cow_manager.active_count(), 0);

    // 2. Concurrent Host edit triggers fail-closed 3-way SyncConflict while preserving patch evidence.
    let alloc2 = adapter
        .allocate_workspace(IsolatedWorkspaceRequest {
            workstream_name: "ws-conflict".to_string(),
            source_grant_id: source_grant.id.clone(),
            source_namespace_path: PathBuf::from(&source_grant.namespace_path),
            rollout_ref: Some("rollout-m83-2".to_string()),
            why: "Verify fail-closed 3-way conflict check".to_string(),
        })
        .await
        .unwrap();
    let child2_pid = Pid::new(102);
    let child2_ns = LiveNamespace::new(Namespace::new());
    host_mount
        .register_child_process(
            parent_pid,
            child2_pid,
            child2_ns.clone(),
            std::slice::from_ref(&alloc2.narrowed_grant),
        )
        .unwrap();
    let child2_shell = Shell::new(InProcessTransport::new(Arc::new(
        MountFs::from_live_namespace(child2_ns),
    )));
    child2_shell
        .write(
            &format!("{}/src/lib.rs", source_grant.namespace_path),
            b"pub fn val() -> i32 {\n    88\n}\n",
        )
        .await
        .unwrap();
    host_mount.unregister_process(child2_pid);

    // Concurrent Host mutation on the same file.
    fs::write(
        canonical_repo.join("src/lib.rs"),
        "pub fn val() -> i32 {\n    999\n}\n",
    )
    .unwrap();

    let preview = adapter
        .collect_handoff(
            &alloc2,
            "ws-conflict",
            Some("rollout-m83-2"),
            "Verify fail-closed 3-way conflict check",
        )
        .await
        .unwrap();
    assert!(
        promote(&preview)
            .await
            .unwrap_err()
            .to_string()
            .contains("conflict")
    );
    let conflicted = adapter.sync_back(&alloc2, &preview).await.unwrap();
    assert_eq!(conflicted.sync_status, WorkspaceSyncStatus::ConflictAborted);
    assert_eq!(conflicted.conflicts.len(), 1);
    assert_eq!(conflicted.conflicts[0].path, "src/lib.rs");
    assert!(conflicted.patch_evidence_ref.is_some());
    assert_eq!(
        fs::read_to_string(canonical_repo.join("src/lib.rs")).unwrap(),
        "pub fn val() -> i32 {\n    999\n}\n"
    );

    // Existing evidence does not confer authority after revocation.
    host_mount.revoke(&source_grant.id, "test").unwrap();
    assert!(
        promote(&preview)
            .await
            .unwrap_err()
            .to_string()
            .contains("source grant is not writable")
    );
    let err = adapter.sync_back(&alloc2, &preview).await.unwrap_err();
    assert!(err.to_string().contains("source grant is not writable"));
    assert_eq!(
        fs::read_to_string(canonical_repo.join("src/lib.rs")).unwrap(),
        "pub fn val() -> i32 {\n    999\n}\n"
    );

    adapter
        .discard_workspace(&alloc2.workspace_ref)
        .await
        .unwrap();
    assert_eq!(cow_manager.active_count(), 0);
    stop.cancel();
    server.await.unwrap().unwrap();
}
