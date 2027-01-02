//! Regression tests for P9.4 adversarial review findings: separate channel
//! manifests, fail-closed grant liveness, hardened dead-PID orphan GC,
//! production `WorkspaceIsolationPort` + `CowHostRuntime::flush_on_exit`
//! wiring, canonical `refs/heads/` checks, and ADR-0050 error sanitization.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use alan_agent_engine::{
    IsolatedSourceMode, IsolatedWorkspaceRequest, WorkspaceIsolationPort, WorkspaceSyncStatus,
};
use alan_branchfs::validate_no_raw_host_path;
use alan_kernel::{LiveNamespace, Namespace, Pid};
use alan_service_manager::{HostMountAccess, HostMountService};

use super::gc::WORKSPACE_META_FILE;
use super::tests::{git_commit_all, init_git_repo};
use super::*;
use crate::host_mounts::{NativeHostMountExportAdapter, approve_host_mount};
use crate::paths::SystemStorePaths;

fn git_head_oid(dir: &Path) -> String {
    let out = Command::new("git")
        .env("LC_ALL", "C")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    assert!(out.status.success());
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn manager_with_config(
    temp: &Path,
    instance_id: &str,
    configure: impl FnOnce(&mut CowWorkspaceConfig),
) -> (CowWorkspaceManager, GcReport) {
    let system_store = SystemStorePaths::from_root(&temp.join("System Store")).unwrap();
    let mut cfg = CowWorkspaceConfig::new(system_store, instance_id).unwrap();
    configure(&mut cfg);
    CowWorkspaceManager::new(cfg).unwrap()
}

#[test]
fn separate_sync_and_branch_manifests_prevent_data_loss_when_exported_branch_is_deleted() {
    let temp = tempfile::tempdir().unwrap();
    let host_repo = temp.path().join("repo");
    fs::create_dir_all(&host_repo).unwrap();
    fs::write(host_repo.join("main.rs"), "v0\n").unwrap();
    init_git_repo(&host_repo);
    git_commit_all(&host_repo, "base");

    let (mgr, _) = manager_with_config(temp.path(), "inst-split-manifest", |_| {});
    let ws = mgr
        .create_workspace(&host_repo, CreateWorkspaceOptions::default())
        .unwrap();
    let tree = mgr.workspace_tree_path(&ws.workspace_ref).unwrap();

    // Step 1: Sync v1 to Host.
    fs::write(tree.join("main.rs"), "v1\n").unwrap();
    let prov = IntentProvenance::new("ws-split", "rollout-1", "Sync v1").unwrap();
    let preview = mgr.prepare_handoff(&ws.workspace_ref, &prov).unwrap();
    mgr.sync_expected(&ws.workspace_ref, &prov, &preview.patch_file_name)
        .unwrap();

    // Step 2: Edit v2 in workspace and export to branch feat/v2.
    fs::write(tree.join("main.rs"), "v2\n").unwrap();
    let prov2 = IntentProvenance::new("ws-split", "rollout-2", "Branch v2").unwrap();
    let exported = mgr
        .export_to_git_branch(&ws.workspace_ref, "feat/v2", &prov2)
        .unwrap();
    assert_eq!(exported.branch_name, "feat/v2");

    // Step 3: Delete feat/v2 on Host -> reclaim MUST fail closed and preserve v2!
    let del = Command::new("git")
        .env("LC_ALL", "C")
        .arg("-C")
        .arg(&host_repo)
        .args(["branch", "-D", "feat/v2"])
        .output()
        .unwrap();
    assert!(del.status.success());

    assert!(matches!(
        mgr.reclaim_workspace_if_safe(&ws.workspace_ref, None, "test", ReclaimPolicy::default()),
        Err(CowWorkspaceError::UnsafeReclamation(_))
    ));
    assert_eq!(fs::read_to_string(tree.join("main.rs")).unwrap(), "v2\n");
}

#[test]
fn reclaim_fails_closed_when_projected_grants_cannot_be_verified_inactive() {
    let temp = tempfile::tempdir().unwrap();
    let host_repo = temp.path().join("repo");
    fs::create_dir_all(&host_repo).unwrap();
    fs::write(host_repo.join("a.txt"), "ok\n").unwrap();

    let (mgr, _) = manager_with_config(temp.path(), "inst-grant-verify", |_| {});
    let ws = mgr
        .create_workspace(&host_repo, CreateWorkspaceOptions::default())
        .unwrap();
    let owner_service = HostMountService::new(Arc::new(NativeHostMountExportAdapter));
    let other_service = HostMountService::new(Arc::new(NativeHostMountExportAdapter));
    owner_service.register_process(Pid::new(9), LiveNamespace::new(Namespace::new()));
    let grant = mgr
        .project_into_process(
            &ws.workspace_ref,
            &owner_service,
            Pid::new(9),
            "/mnt/work",
            HostMountAccess::ReadWrite,
        )
        .unwrap();

    // Missing HostMountService or unrelated HostMountService must fail closed.
    assert!(matches!(
        mgr.reclaim_workspace_if_safe(&ws.workspace_ref, None, "gc", ReclaimPolicy::default()),
        Err(CowWorkspaceError::UnsafeReclamation(_))
    ));
    assert!(matches!(
        mgr.reclaim_workspace_if_safe(
            &ws.workspace_ref,
            Some(&other_service),
            "gc",
            ReclaimPolicy::default()
        ),
        Err(CowWorkspaceError::UnsafeReclamation(_))
    ));

    owner_service.revoke(&grant.id, "done").unwrap();
    mgr.reclaim_workspace_if_safe(
        &ws.workspace_ref,
        Some(&owner_service),
        "gc",
        ReclaimPolicy::default(),
    )
    .unwrap();
}

#[test]
fn startup_orphan_gc_retains_post_sync_edits_unapplied_journals_and_corrupt_metadata() {
    let temp = tempfile::tempdir().unwrap();
    let host_repo = temp.path().join("repo");
    fs::create_dir_all(&host_repo).unwrap();
    fs::write(host_repo.join("main.rs"), "v0\n").unwrap();
    init_git_repo(&host_repo);
    git_commit_all(&host_repo, "base");

    let (dead_mgr, _) = manager_with_config(temp.path(), "inst-dead-hardened", |_| {});

    // 1. Synced workspace with a late edit after applied_to_host=true.
    let ws_late = dead_mgr
        .create_workspace(&host_repo, CreateWorkspaceOptions::default())
        .unwrap();
    let late_tree = dead_mgr
        .workspace_tree_path(&ws_late.workspace_ref)
        .unwrap();
    fs::write(late_tree.join("main.rs"), "v1\n").unwrap();
    let prov = IntentProvenance::new("ws-gc", "r1", "Sync v1").unwrap();
    let p = dead_mgr
        .prepare_handoff(&ws_late.workspace_ref, &prov)
        .unwrap();
    dead_mgr
        .sync_expected(&ws_late.workspace_ref, &prov, &p.patch_file_name)
        .unwrap();
    fs::write(late_tree.join("main.rs"), "v2-unapplied\n").unwrap();

    // 2. Clean workspace with corrupt metadata.json.
    let ws_corrupt_meta = dead_mgr
        .create_workspace(&host_repo, CreateWorkspaceOptions::default())
        .unwrap();
    let dead_inst = temp
        .path()
        .join("System Store/workspaces/inst-dead-hardened");
    fs::write(
        dead_inst
            .join(ws_corrupt_meta.workspace_ref.as_str())
            .join(WORKSPACE_META_FILE),
        b"{not valid json",
    )
    .unwrap();

    // 3. Clean workspace with metadata.json present but missing base_manifest.json.
    let ws_missing_base = dead_mgr
        .create_workspace(&host_repo, CreateWorkspaceOptions::default())
        .unwrap();
    fs::remove_file(
        dead_inst
            .join(ws_missing_base.workspace_ref.as_str())
            .join(BASE_MANIFEST_FILE),
    )
    .unwrap();

    // 4. Synced workspace with an unapplied sync journal left over from a crashed second sync.
    let ws_journal = dead_mgr
        .create_workspace(&host_repo, CreateWorkspaceOptions::default())
        .unwrap();
    let j_tree = dead_mgr
        .workspace_tree_path(&ws_journal.workspace_ref)
        .unwrap();
    fs::write(j_tree.join("extra.rs"), "ok\n").unwrap();
    let p2 = dead_mgr
        .prepare_handoff(&ws_journal.workspace_ref, &prov)
        .unwrap();
    dead_mgr
        .sync_expected(&ws_journal.workspace_ref, &prov, &p2.patch_file_name)
        .unwrap();
    let store = SystemStorePaths::from_root(&temp.path().join("System Store")).unwrap();
    let jpath = journal::path(&store, &ws_journal.workspace_ref).unwrap();
    let mut intent = journal::read(&jpath).unwrap().unwrap();
    intent.applied = false;
    intent.save(&jpath).unwrap();

    drop(dead_mgr);
    fs::write(
        dead_inst.join("instance.json"),
        serde_json::to_vec(&serde_json::json!({
            "instance_id": "inst-dead-hardened",
            "pid": 999_999_997u32,
            "created_at_ms": 1u64
        }))
        .unwrap(),
    )
    .unwrap();

    let (_fresh, gc) = manager_with_config(temp.path(), "inst-fresh", |_| {});
    assert_eq!(gc.retained_unsafe_workspaces, 4);
    assert_eq!(
        fs::read_to_string(late_tree.join("main.rs")).unwrap(),
        "v2-unapplied\n"
    );
    assert!(
        dead_inst
            .join(ws_corrupt_meta.workspace_ref.as_str())
            .is_dir()
    );
    assert!(
        dead_inst
            .join(ws_missing_base.workspace_ref.as_str())
            .is_dir()
    );
    assert!(j_tree.is_dir());
}

#[test]
fn git_base_handles_refs_heads_prefix_rejects_leading_dash_and_requires_git_head() {
    let temp = tempfile::tempdir().unwrap();
    let host_repo = temp.path().join("repo");
    fs::create_dir_all(&host_repo).unwrap();
    fs::write(host_repo.join("f.txt"), "one\n").unwrap();
    init_git_repo(&host_repo);
    git_commit_all(&host_repo, "c1");
    let head_oid = git_head_oid(&host_repo);
    let current_branch = String::from_utf8_lossy(
        &Command::new("git")
            .env("LC_ALL", "C")
            .arg("-C")
            .arg(&host_repo)
            .args(["symbolic-ref", "--short", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .trim()
    .to_string();

    // Create sibling branch `other` at the exact same commit C1 and switch to it.
    assert!(
        Command::new("git")
            .env("LC_ALL", "C")
            .arg("-C")
            .arg(&host_repo)
            .args(["checkout", "-b", "other"])
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(git_head_oid(&host_repo), head_oid);

    let (mgr, _) = manager_with_config(temp.path(), "inst-git-edge", |_| {});

    // Canonical `refs/heads/<original>` must fail when `other` is checked out at same OID!
    assert!(matches!(
        mgr.create_workspace(
            &host_repo,
            CreateWorkspaceOptions {
                source_mode: SourceIsolationMode::CleanGitBase {
                    expected_rev: Some(format!("refs/heads/{current_branch}")),
                    require_clean_host_tree: false,
                },
                ..Default::default()
            },
        ),
        Err(CowWorkspaceError::BaseRevisionMismatch { .. })
    ));

    // Leading-dash expected_rev must fail closed.
    assert!(matches!(
        mgr.create_workspace(
            &host_repo,
            CreateWorkspaceOptions {
                source_mode: SourceIsolationMode::CleanGitBase {
                    expected_rev: Some("--help".into()),
                    require_clean_host_tree: false,
                },
                ..Default::default()
            },
        ),
        Err(CowWorkspaceError::InvalidInput(_))
    ));

    // Leading-dash branch name in export_to_git_branch must fail closed.
    let ws = mgr
        .create_workspace(&host_repo, CreateWorkspaceOptions::default())
        .unwrap();
    let tree = mgr.workspace_tree_path(&ws.workspace_ref).unwrap();
    fs::write(tree.join("f.txt"), "two\n").unwrap();
    let prov = IntentProvenance::new("ws-dash", "r-dash", "Test").unwrap();
    assert!(matches!(
        mgr.export_to_git_branch(&ws.workspace_ref, "-f", &prov),
        Err(CowWorkspaceError::InvalidInput(_))
    ));

    // Relative non-existent path in check_disk_space falls back to "." instead of ENOENT.
    assert!(git_base::check_disk_space(Path::new("nonexistent-rel-disk-probe"), 1).is_ok());

    // Wrapped ENOSPC inside anyhow::Error classifies as InsufficientDiskSpace.
    let wrapped = anyhow::Error::new(std::io::Error::from_raw_os_error(libc::ENOSPC))
        .context("write temp base manifest");
    assert!(matches!(
        git_base::classify_anyhow_error(wrapped, 8192),
        CowWorkspaceError::InsufficientDiskSpace {
            available_bytes: 0,
            required_bytes: 8192
        }
    ));

    // Unborn-HEAD repo cannot export a branch even if a commit is later added to Host.
    let unborn = temp.path().join("unborn");
    fs::create_dir_all(&unborn).unwrap();
    fs::write(unborn.join("a.txt"), "init\n").unwrap();
    init_git_repo(&unborn);
    let unborn_ws = mgr
        .create_workspace(&unborn, CreateWorkspaceOptions::default())
        .unwrap();
    let unborn_tree = mgr.workspace_tree_path(&unborn_ws.workspace_ref).unwrap();
    fs::write(unborn_tree.join("a.txt"), "edited\n").unwrap();
    git_commit_all(&unborn, "late commit");
    assert!(matches!(
        mgr.export_to_git_branch(&unborn_ws.workspace_ref, "feat/late", &prov),
        Err(CowWorkspaceError::UnbornGitHead)
    ));
}

#[tokio::test]
async fn production_port_and_host_exit_enforce_clean_base_no_commit_and_safe_reclaim() {
    let temp = tempfile::tempdir().unwrap();
    let host_repo = temp.path().join("repo");
    fs::create_dir_all(&host_repo).unwrap();
    fs::write(host_repo.join("lib.rs"), "pub fn v() -> u32 { 1 }\n").unwrap();
    init_git_repo(&host_repo);
    git_commit_all(&host_repo, "base");
    fs::write(host_repo.join("user_wip.txt"), "keep me\n").unwrap();

    let (mgr, _) = manager_with_config(temp.path(), "inst-port-wiring", |_| {});
    let runtime = CowHostRuntime::new(mgr.clone());
    let host_mount = HostMountService::new(Arc::new(NativeHostMountExportAdapter));
    let root_pid = Pid::new(1);
    host_mount.register_process(root_pid, LiveNamespace::new(Namespace::new()));
    let root_pid_atomic = Arc::new(std::sync::atomic::AtomicU64::new(root_pid.as_u64()));
    runtime.attach_host_mount_and_root_pid(host_mount.clone(), root_pid_atomic);

    let req = host_mount
        .request_project_mount(root_pid, HostMountAccess::ReadWrite)
        .unwrap();
    let source_grant = approve_host_mount(&host_mount, &req, &host_repo, "repo", "user").unwrap();
    let adapter = runtime.isolation_adapter();

    // 1. CleanGitBase + allow_commit=false propagate end-to-end through WorkspaceIsolationPort.
    let alloc = adapter
        .allocate_workspace(IsolatedWorkspaceRequest {
            workstream_name: "ws-clean-port".into(),
            source_grant_id: source_grant.id.clone(),
            source_namespace_path: PathBuf::from(&source_grant.namespace_path),
            rollout_ref: Some("rollout-port-1".into()),
            why: "Clean base without commit".into(),
            source_mode: IsolatedSourceMode::CleanGitBase {
                expected_rev: None,
                require_clean_host_tree: false,
            },
            allow_commit: false,
        })
        .await
        .unwrap();
    let ws_ref = WorkspaceRef::parse(&alloc.workspace_ref).unwrap();
    let summary = mgr.get_workspace(&ws_ref).unwrap();
    assert_eq!(summary.backing_kind, WorkspaceBacking::GitWorktree);
    assert!(!summary.source_was_dirty);
    assert!(!summary.allow_commit);
    let tree = mgr.workspace_tree_path(&ws_ref).unwrap();
    assert!(!tree.join("user_wip.txt").exists());

    // Live child process holding projection blocks discard_workspace!
    let child_pid = Pid::new(77);
    host_mount
        .register_child_process(
            root_pid,
            child_pid,
            LiveNamespace::new(Namespace::new()),
            std::slice::from_ref(&alloc.narrowed_grant),
        )
        .unwrap();
    let active_err = adapter
        .discard_workspace(&alloc.workspace_ref)
        .await
        .unwrap_err();
    assert!(validate_no_raw_host_path(&active_err.to_string()).is_ok());
    assert!(tree.exists());
    host_mount.unregister_process(child_pid);

    // Unflushed dirty edit blocks discard_workspace fail-closed!
    fs::write(tree.join("lib.rs"), "pub fn v() -> u32 { 2 }\n").unwrap();
    let dirty_err = adapter
        .discard_workspace(&alloc.workspace_ref)
        .await
        .unwrap_err();
    assert!(dirty_err.to_string().contains("unapplied edit"));
    assert!(tree.exists());

    // 2. Allocate a second workspace that hits SyncConflict; Host exit must RETAIN it
    // while flushing the non-conflicted dirty workspace into System Store patch evidence!
    let alloc_conflict = adapter
        .allocate_workspace(IsolatedWorkspaceRequest {
            workstream_name: "ws-conflict-exit".into(),
            source_grant_id: source_grant.id.clone(),
            source_namespace_path: PathBuf::from(&source_grant.namespace_path),
            rollout_ref: Some("rollout-port-2".into()),
            why: "Conflict on exit".into(),
            source_mode: IsolatedSourceMode::WorkingTreeSnapshot,
            allow_commit: true,
        })
        .await
        .unwrap();
    let conflict_ref = WorkspaceRef::parse(&alloc_conflict.workspace_ref).unwrap();
    let conflict_tree = mgr.workspace_tree_path(&conflict_ref).unwrap();
    fs::write(conflict_tree.join("lib.rs"), "pub fn v() -> u32 { 88 }\n").unwrap();
    fs::write(host_repo.join("lib.rs"), "pub fn v() -> u32 { 99 }\n").unwrap();
    let preview = adapter
        .collect_handoff(
            &alloc_conflict,
            "ws-conflict-exit",
            Some("rollout-port-2"),
            "Conflict on exit",
        )
        .await
        .unwrap();
    let conflicted = adapter.sync_back(&alloc_conflict, &preview).await.unwrap();
    assert_eq!(conflicted.sync_status, WorkspaceSyncStatus::ConflictAborted);

    let exit_report = runtime.flush_on_exit(Some(&host_mount)).await.unwrap();
    // Non-conflicted dirty workspace was flushed to evidence and reclaimed.
    assert_eq!(exit_report.flushed_workspaces.len(), 1);
    assert_eq!(exit_report.flushed_workspaces[0].workspace_ref, ws_ref);
    assert!(!tree.exists());
    // Conflicted workspace was RETAINED on disk (not discarded on exit!).
    assert!(conflict_tree.exists());
    assert_eq!(
        fs::read_to_string(conflict_tree.join("lib.rs")).unwrap(),
        "pub fn v() -> u32 { 88 }\n"
    );
}

#[test]
fn round2_hardening_covers_flushed_patch_binding_gitignore_branch_nested_dirty_and_sibling_gc() {
    let temp = tempfile::tempdir().unwrap();
    let host_repo = temp.path().join("repo");
    fs::create_dir_all(&host_repo).unwrap();
    fs::write(host_repo.join(".gitignore"), "*.local\n").unwrap();
    fs::write(host_repo.join("main.rs"), "v0\n").unwrap();
    init_git_repo(&host_repo);
    git_commit_all(&host_repo, "base");

    let (mgr, _) = manager_with_config(temp.path(), "inst-r2", |_| {});
    let evidence_dir = temp
        .path()
        .join("System Store/services/agent-runtime/rollouts/cow-evidence");

    // 1. [P2-2] Flushed manifest is bound to its exact patch_file_name; deleting v2 patch blocks reclaim.
    let ws1 = mgr
        .create_workspace(&host_repo, CreateWorkspaceOptions::default())
        .unwrap();
    let tree1 = mgr.workspace_tree_path(&ws1.workspace_ref).unwrap();
    fs::write(tree1.join("main.rs"), "v1\n").unwrap();
    let prov = IntentProvenance::new("ws-r2", "r1", "Patch binding").unwrap();
    let _p1 = mgr.prepare_handoff(&ws1.workspace_ref, &prov).unwrap();
    fs::write(tree1.join("main.rs"), "v2\n").unwrap();
    let p2 = mgr
        .deliver(&ws1.workspace_ref, &prov, None, true)
        .unwrap()
        .unwrap();
    fs::remove_file(evidence_dir.join(&p2.patch_file_name)).unwrap();
    assert!(matches!(
        mgr.reclaim_workspace_if_safe(
            &ws1.workspace_ref,
            None,
            "gc",
            ReclaimPolicy {
                allow_flushed_evidence: true,
                ..Default::default()
            }
        ),
        Err(CowWorkspaceError::UnsafeReclamation(_))
    ));

    // 2. [P2-3] Gitignored-only edit cannot create an empty branch commit, and mixed edit retains gitignored file.
    let ws2 = mgr
        .create_workspace(
            &host_repo,
            CreateWorkspaceOptions {
                source_mode: SourceIsolationMode::CleanGitBase {
                    expected_rev: None,
                    require_clean_host_tree: false,
                },
                ..Default::default()
            },
        )
        .unwrap();
    let tree2 = mgr.workspace_tree_path(&ws2.workspace_ref).unwrap();
    fs::write(tree2.join("notes.local"), "secret scratch\n").unwrap();
    assert!(matches!(
        mgr.export_to_git_branch(&ws2.workspace_ref, "feat/empty-ignored", &prov),
        Err(CowWorkspaceError::NoChangesToExport)
    ));
    // Add a tracked change alongside the gitignored file -> branch exports tracked change,
    // but reclaim MUST still withhold deletion so `notes.local` is not silently destroyed!
    fs::write(tree2.join("main.rs"), "v-tracked\n").unwrap();
    let exported = mgr
        .export_to_git_branch(&ws2.workspace_ref, "feat/mixed-ignored", &prov)
        .unwrap();
    assert_eq!(exported.diff_summary.files_modified, 1);
    assert_eq!(exported.diff_summary.files_added, 0);
    assert!(matches!(
        mgr.reclaim_workspace_if_safe(&ws2.workspace_ref, None, "gc", ReclaimPolicy::default()),
        Err(CowWorkspaceError::UnsafeReclamation(_))
    ));
    assert!(tree2.join("notes.local").exists());

    // 3. [P2-6] Nested fork inherits parent's `source_was_dirty` and `source_git_head` even after Host cleans/advances.
    fs::write(host_repo.join("main.rs"), "dirty-host\n").unwrap();
    let parent_rec = mgr
        .prepare_workspace(&host_repo, CreateWorkspaceOptions::default(), None)
        .unwrap();
    assert!(parent_rec.source_was_dirty);
    // Clean Host back to committed state before creating nested child from dirty parent.
    fs::write(host_repo.join("main.rs"), "v0\n").unwrap();
    let child_summary = mgr
        .create_from(
            &host_repo,
            CreateWorkspaceOptions::default(),
            Some(&parent_rec),
        )
        .unwrap();
    assert!(child_summary.source_was_dirty);
    assert_eq!(child_summary.source_git_head, parent_rec.source_git_head);
    let _ = fs::remove_dir_all(&parent_rec.workspace_dir);

    // 4. [P2-4] Startup GC retains SiblingVolumeCow metadata when external sibling tree_path is unmounted/absent.
    let dead_inst = temp
        .path()
        .join("System Store/workspaces/inst-dead-sibling");
    let dead_ws_dir = dead_inst.join("cow-ws-sibling");
    fs::create_dir_all(&dead_ws_dir).unwrap();
    fs::write(
        dead_inst.join("instance.json"),
        serde_json::to_vec(&serde_json::json!({
            "instance_id": "inst-dead-sibling",
            "pid": 999_999_996u32,
            "created_at_ms": 1u64
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        dead_ws_dir.join(BASE_MANIFEST_FILE),
        serde_json::to_vec(&super::manifest::TreeManifest::default()).unwrap(),
    )
    .unwrap();
    let missing_sibling = temp.path().join("unmounted-volume/ws/tree");
    fs::write(
        dead_ws_dir.join(WORKSPACE_META_FILE),
        serde_json::to_vec(&super::gc::WorkspaceMetadata {
            workspace_ref: "cow-ws-sibling".into(),
            backing_kind: WorkspaceBacking::SiblingVolumeCow,
            host_root: host_repo,
            tree_path: missing_sibling,
            sibling_root: Some(temp.path().join("unmounted-volume/ws")),
            source_is_git: false,
            source_git_head: None,
            source_was_dirty: false,
            created_at_ms: 1,
            applied_to_host: false,
            projected_grant_id: None,
            projected_namespace_path: None,
            excludes: vec![],
        })
        .unwrap(),
    )
    .unwrap();
    let (_fresh, gc) = manager_with_config(temp.path(), "inst-after-sibling", |_| {});
    assert_eq!(gc.retained_unsafe_workspaces, 1);
    assert!(dead_ws_dir.join(WORKSPACE_META_FILE).is_file());
}

#[test]
fn round3_hardening_covers_rename_reclaim_branch_refs_dir_to_file_whitespace_rev_and_adr0050() {
    let temp = tempfile::tempdir().unwrap();
    let host_repo = temp.path().join("repo-r3");
    fs::create_dir_all(&host_repo).unwrap();
    init_git_repo(&host_repo);
    fs::create_dir_all(host_repo.join("dir_swap")).unwrap();
    fs::write(
        host_repo.join("old_name.rs"),
        "pub fn stable() -> u32 { 42 }\n",
    )
    .unwrap();
    fs::write(host_repo.join("dir_swap/inner.txt"), "nested\n").unwrap();
    git_commit_all(&host_repo, "add rename and dir_swap");
    let (manager, _) = manager_with_config(temp.path(), "inst-r3", |_| {});
    let prov = |why: &str| IntentProvenance {
        workstream: "p9-4-r3".into(),
        rollout_ref: "rollout-r3".into(),
        why: why.into(),
    };

    // [P1-1] ADR-0050: `/mnt/` and `/srv/` raw host paths inside `CowWorkspaceError::Other`
    // and branch/arena adapters must never leak past `sanitize_port_error` or `map_cow_err_to_branch`.
    for raw in [
        "/mnt/data/private-client/secret",
        "/srv/work/customer/repo",
        "/Users/alice/private/repo",
    ] {
        let port_err = super::adapters::handoff::sanitize_port_error(CowWorkspaceError::Other(
            anyhow::anyhow!("read directory {raw}"),
        ));
        assert!(
            !port_err.to_string().contains(raw),
            "port error leaked raw path: {port_err}"
        );
        let branch_err = super::adapters::handoff::map_cow_err_to_branch(CowWorkspaceError::Other(
            anyhow::anyhow!("git worktree failed at {raw}"),
        ));
        assert!(
            !format!("{branch_err:?}").contains(raw),
            "branch error leaked raw path: {branch_err:?}"
        );
    }

    // [P2-4] & [P3-4] Whitespace-only `expected_rev` fails closed with `InvalidInput`,
    // and `heads/<other>` branch mismatch fails closed with `BaseRevisionMismatch`.
    let ws_err = manager.create_workspace(
        &host_repo,
        CreateWorkspaceOptions {
            source_mode: SourceIsolationMode::CleanGitBase {
                expected_rev: Some("   ".into()),
                require_clean_host_tree: false,
            },
            ..Default::default()
        },
    );
    assert!(matches!(ws_err, Err(CowWorkspaceError::InvalidInput(_))));
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&host_repo)
            .args(["branch", "alt-head"])
            .status()
            .unwrap()
            .success()
    );
    let head_branch_err = manager.create_workspace(
        &host_repo,
        CreateWorkspaceOptions {
            source_mode: SourceIsolationMode::CleanGitBase {
                expected_rev: Some("heads/alt-head".into()),
                require_clean_host_tree: false,
            },
            ..Default::default()
        },
    );
    assert!(matches!(
        head_branch_err,
        Err(CowWorkspaceError::BaseRevisionMismatch { .. })
    ));

    // [P2-1], [P2-2], [P3-3] Rename (`old_name.rs` -> `new_name.rs`) + directory-to-file
    // replacement (`dir_swap/inner.txt` -> file `dir_swap`) must reject `refs/...`/`@`,
    // report deletions accurately, and allow safe reclamation.
    let ws = manager
        .create_workspace(
            &host_repo,
            CreateWorkspaceOptions {
                source_mode: SourceIsolationMode::CleanGitBase {
                    expected_rev: None,
                    require_clean_host_tree: false,
                },
                ..Default::default()
            },
        )
        .unwrap();
    let tree = manager.workspace_tree_path(&ws.workspace_ref).unwrap();
    fs::rename(tree.join("old_name.rs"), tree.join("new_name.rs")).unwrap();
    fs::remove_dir_all(tree.join("dir_swap")).unwrap();
    fs::write(tree.join("dir_swap"), "now a file\n").unwrap();

    for bad_branch in ["refs/heads/main", "refs/tags/v1", "@", "@{-1}", "HEAD"] {
        let err = manager
            .export_to_git_branch(&ws.workspace_ref, bad_branch, &prov("bad-ref"))
            .unwrap_err();
        assert!(
            matches!(err, CowWorkspaceError::InvalidInput(_)),
            "{bad_branch} -> {err:?}"
        );
    }

    let report = manager
        .export_to_git_branch(
            &ws.workspace_ref,
            "feat/rename-and-dir-swap",
            &prov("rename-ok"),
        )
        .unwrap();
    assert_eq!(report.diff_summary.files_deleted, 2);
    assert_eq!(report.diff_summary.files_added, 2);
    manager
        .reclaim_workspace_if_safe(
            &ws.workspace_ref,
            None,
            "test-reclaim-rename",
            ReclaimPolicy::default(),
        )
        .unwrap();
    assert!(manager.workspace_tree_path(&ws.workspace_ref).is_none());

    // [P2-1 R5] Nested fork must monotonically inherit parent's `allow_commit: false`.
    let no_commit_parent = manager
        .prepare_workspace(
            &host_repo,
            CreateWorkspaceOptions {
                allow_commit: false,
                ..Default::default()
            },
            None,
        )
        .unwrap();
    fs::write(
        no_commit_parent.tree_path.join("unsubmitted.txt"),
        "keep uncommitted\n",
    )
    .unwrap();
    let child = manager
        .create_from(
            &host_repo,
            CreateWorkspaceOptions {
                allow_commit: true,
                ..Default::default()
            },
            Some(&no_commit_parent),
        )
        .unwrap();
    let bypass = manager.export_to_git_branch(
        &child.workspace_ref,
        "feat/bypass-no-commit",
        &prov("must-block"),
    );
    assert!(matches!(bypass, Err(CowWorkspaceError::CommitProhibited)));
    manager
        .discard_workspace(&child.workspace_ref, None, "cleanup-child")
        .unwrap();
    let _ = fs::remove_dir_all(&no_commit_parent.workspace_dir);

    // [P2-1 R4] `CowHostRuntime::flush_on_exit(None)` must revoke active projected grants
    // when `HostMountService` was attached via `attach_host_mount` (branch/arena path).
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let host_mount = HostMountService::new(Arc::new(NativeHostMountExportAdapter));
        host_mount.register_process(Pid::new(42), LiveNamespace::new(Namespace::new()));
        let runtime = CowHostRuntime::new(manager);
        runtime.attach_host_mount(host_mount.clone());
        let ws2 = runtime
            .manager()
            .create_workspace(&host_repo, CreateWorkspaceOptions::default())
            .unwrap();
        let grant = runtime
            .manager()
            .project_into_process(
                &ws2.workspace_ref,
                &host_mount,
                Pid::new(42),
                "/mnt/cow-exit-r4",
                HostMountAccess::ReadWrite,
            )
            .unwrap();
        assert!(host_mount.grant_record(&grant.id).unwrap().active);
        runtime.flush_on_exit(None).await.unwrap();
        assert!(!host_mount.grant_record(&grant.id).unwrap().active);
        assert!(
            runtime
                .manager()
                .workspace_tree_path(&ws2.workspace_ref)
                .is_none()
        );
    });
}
