//! P9.4 qualification tests on real Git repositories: dirty CoW vs clean Git
//! base, aliased/nested grants, changed destination, prohibited commits,
//! disk-exhaustion rollback, and fail-closed safe reclamation.

use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use alan_agent_engine::{SharedWriteQueueRegistry, WorkspaceIsolationPort};
use alan_kernel::{LiveNamespace, Namespace, Pid};
use alan_service_manager::{HostMountAccess, HostMountService};
use tokio_util::sync::CancellationToken;

use super::tests::{git_commit_all, init_git_repo};
use super::*;
use crate::host_mounts::{NativeHostMountExportAdapter, approve_host_mount};
use crate::paths::SystemStorePaths;

fn git_head_oid(dir: &Path) -> String {
    let out = Command::new("git")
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
fn dirty_cow_snapshot_cannot_export_clean_branch_while_clean_git_base_isolates_and_preserves_branch()
 {
    let temp = tempfile::tempdir().unwrap();
    let host_repo = temp.path().join("repo");
    fs::create_dir_all(host_repo.join("src")).unwrap();
    fs::write(host_repo.join("src/lib.rs"), "pub fn v() -> u32 { 1 }\n").unwrap();
    init_git_repo(&host_repo);
    git_commit_all(&host_repo, "base commit");
    let base_oid = git_head_oid(&host_repo);

    // Live user has uncommitted local edits that must never leak into a clean branch or be lost.
    fs::write(host_repo.join("wip_user.txt"), "unsaved local work\n").unwrap();

    let (mgr, _) = manager_with_config(temp.path(), "inst-clean-base", |_| {});

    // 1. Default WorkingTreeSnapshot records `source_was_dirty == true` and refuses clean branch export.
    let dirty_ws = mgr
        .create_workspace(&host_repo, CreateWorkspaceOptions::default())
        .unwrap();
    assert!(dirty_ws.source_was_dirty);
    assert_eq!(dirty_ws.source_git_head.as_deref(), Some(base_oid.as_str()));
    let dirty_tree = mgr.workspace_tree_path(&dirty_ws.workspace_ref).unwrap();
    fs::write(dirty_tree.join("src/lib.rs"), "pub fn v() -> u32 { 2 }\n").unwrap();
    let prov = IntentProvenance::new("ws-clean", "rollout-1", "Clean bugfix").unwrap();
    assert!(matches!(
        mgr.export_to_git_branch(&dirty_ws.workspace_ref, "feat/from-dirty", &prov),
        Err(CowWorkspaceError::DirtySourceForCleanBranch)
    ));

    // 2. CleanGitBase with `require_clean_host_tree: true` refuses dirty host tree fail-closed.
    assert!(matches!(
        mgr.create_workspace(
            &host_repo,
            CreateWorkspaceOptions {
                source_mode: SourceIsolationMode::CleanGitBase {
                    expected_rev: Some(base_oid.clone()),
                    require_clean_host_tree: true,
                },
                ..Default::default()
            },
        ),
        Err(CowWorkspaceError::DirtySourceTree)
    ));

    // 3. CleanGitBase with mismatched commit/branch fails closed with BaseRevisionMismatch.
    assert!(matches!(
        mgr.create_workspace(
            &host_repo,
            CreateWorkspaceOptions {
                source_mode: SourceIsolationMode::CleanGitBase {
                    expected_rev: Some("nonexistent-branch".into()),
                    require_clean_host_tree: false,
                },
                ..Default::default()
            },
        ),
        Err(CowWorkspaceError::BaseRevisionMismatch { .. })
    ));

    // 4. CleanGitBase at verified HEAD creates a clean detached worktree excluding `wip_user.txt`.
    let clean_ws = mgr
        .create_workspace(
            &host_repo,
            CreateWorkspaceOptions {
                source_mode: SourceIsolationMode::CleanGitBase {
                    expected_rev: Some(base_oid),
                    require_clean_host_tree: false,
                },
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(clean_ws.backing_kind, WorkspaceBacking::GitWorktree);
    assert!(!clean_ws.source_was_dirty);
    let clean_tree = mgr.workspace_tree_path(&clean_ws.workspace_ref).unwrap();
    assert!(!clean_tree.join("wip_user.txt").exists());
    fs::write(clean_tree.join("src/lib.rs"), "pub fn v() -> u32 { 42 }\n").unwrap();

    // Unapplied dirty workspace refuses safe reclamation before export.
    assert!(matches!(
        mgr.reclaim_workspace_if_safe(
            &clean_ws.workspace_ref,
            None,
            "test",
            ReclaimPolicy::default()
        ),
        Err(CowWorkspaceError::UnsafeReclamation(_))
    ));

    let exported = mgr
        .export_to_git_branch(&clean_ws.workspace_ref, "feat/clean-fix", &prov)
        .unwrap();
    assert_eq!(exported.branch_name, "feat/clean-fix");

    // Reclaiming the clean worktree succeeds AFTER verified branch export and preserves the Git branch + user WIP!
    mgr.reclaim_workspace_if_safe(
        &clean_ws.workspace_ref,
        None,
        "test",
        ReclaimPolicy::default(),
    )
    .unwrap();
    assert!(!clean_tree.exists());
    assert_eq!(
        fs::read_to_string(host_repo.join("wip_user.txt")).unwrap(),
        "unsaved local work\n"
    );
    let branch_oid = Command::new("git")
        .arg("-C")
        .arg(&host_repo)
        .args(["rev-parse", "--verify", "refs/heads/feat/clean-fix"])
        .output()
        .unwrap();
    assert!(branch_oid.status.success());
    assert_eq!(
        String::from_utf8_lossy(&branch_oid.stdout).trim(),
        exported.commit_oid
    );
}

#[test]
fn changed_destination_blocks_branch_export_and_conflict_blocks_reclaim_while_preserving_patch() {
    let temp = tempfile::tempdir().unwrap();
    let host_repo = temp.path().join("repo");
    fs::create_dir_all(&host_repo).unwrap();
    fs::write(host_repo.join("app.rs"), "fn f() -> u32 { 1 }\n").unwrap();
    init_git_repo(&host_repo);
    git_commit_all(&host_repo, "c1");

    let (mgr, _) = manager_with_config(temp.path(), "inst-drift", |_| {});
    let ws = mgr
        .create_workspace(&host_repo, CreateWorkspaceOptions::default())
        .unwrap();
    let tree = mgr.workspace_tree_path(&ws.workspace_ref).unwrap();
    fs::write(tree.join("app.rs"), "fn f() -> u32 { 2 }\n").unwrap();

    // Advance destination HEAD to a new commit on the same file.
    fs::write(host_repo.join("app.rs"), "fn f() -> u32 { 99 }\n").unwrap();
    git_commit_all(&host_repo, "c2");

    let prov = IntentProvenance::new("ws-drift", "rollout-2", "Fix f").unwrap();
    assert!(matches!(
        mgr.export_to_git_branch(&ws.workspace_ref, "feat/drifted", &prov),
        Err(CowWorkspaceError::BaseRevisionMismatch { .. })
    ));

    // Sync-back aborts on conflict, preserves unified patch, and blocks unsafe cleanup.
    let handoff = mgr.prepare_handoff(&ws.workspace_ref, &prov).unwrap();
    assert!(matches!(
        mgr.sync_expected(&ws.workspace_ref, &prov, &handoff.patch_file_name),
        Err(CowWorkspaceError::SyncConflict { .. })
    ));
    assert_eq!(
        fs::read_to_string(host_repo.join("app.rs")).unwrap(),
        "fn f() -> u32 { 99 }\n"
    );
    assert!(matches!(
        mgr.reclaim_workspace_if_safe(&ws.workspace_ref, None, "test", ReclaimPolicy::default()),
        Err(CowWorkspaceError::UnsafeReclamation(_))
    ));
    assert!(tree.exists());
    let patch = mgr.export_patch(&ws.workspace_ref, &prov).unwrap();
    assert!(patch.patch_text.contains("+fn f() -> u32 { 2 }"));
}

#[test]
fn prohibit_commit_keeps_unsubmitted_work_and_blocks_git_branch_creation() {
    let temp = tempfile::tempdir().unwrap();
    let host_repo = temp.path().join("repo");
    fs::create_dir_all(&host_repo).unwrap();
    fs::write(host_repo.join("notes.md"), "before\n").unwrap();
    init_git_repo(&host_repo);
    git_commit_all(&host_repo, "init");

    let (mgr, _) = manager_with_config(temp.path(), "inst-nocommit", |_| {});
    let ws = mgr
        .create_workspace(
            &host_repo,
            CreateWorkspaceOptions {
                allow_commit: false,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(!ws.allow_commit);
    let tree = mgr.workspace_tree_path(&ws.workspace_ref).unwrap();
    fs::write(tree.join("notes.md"), "after local repair\n").unwrap();

    let prov = IntentProvenance::new("ws-local", "rollout-3", "Local repair only").unwrap();
    assert!(matches!(
        mgr.export_to_git_branch(&ws.workspace_ref, "feat/forbidden", &prov),
        Err(CowWorkspaceError::CommitProhibited)
    ));
    // Verify no branch was created, patch is available, and unsubmitted edits resist reclamation.
    let branches = Command::new("git")
        .arg("-C")
        .arg(&host_repo)
        .args(["branch", "--list", "feat/forbidden"])
        .output()
        .unwrap();
    assert!(branches.stdout.is_empty());
    let patch = mgr.export_patch(&ws.workspace_ref, &prov).unwrap();
    assert!(patch.patch_text.contains("+after local repair"));
    assert!(matches!(
        mgr.reclaim_workspace_if_safe(&ws.workspace_ref, None, "test", ReclaimPolicy::default()),
        Err(CowWorkspaceError::UnsafeReclamation(_))
    ));
}

#[test]
fn disk_exhaustion_fails_closed_and_rolls_back_without_harming_host() {
    let temp = tempfile::tempdir().unwrap();
    let host_repo = temp.path().join("repo");
    fs::create_dir_all(&host_repo).unwrap();
    fs::write(host_repo.join("important.txt"), "keep intact\n").unwrap();
    init_git_repo(&host_repo);
    git_commit_all(&host_repo, "init");

    let (mgr, _) = manager_with_config(temp.path(), "inst-enospc", |cfg| {
        cfg.min_free_disk_bytes = u64::MAX;
    });
    let err = mgr
        .create_workspace(&host_repo, CreateWorkspaceOptions::default())
        .unwrap_err();
    assert!(matches!(
        err,
        CowWorkspaceError::InsufficientDiskSpace {
            required_bytes: u64::MAX,
            ..
        }
    ));
    assert_eq!(mgr.active_count(), 0);
    assert_eq!(
        fs::read_to_string(host_repo.join("important.txt")).unwrap(),
        "keep intact\n"
    );
    let enospc = git_base::classify_io_error(std::io::Error::from_raw_os_error(libc::ENOSPC), 4096);
    assert!(matches!(
        enospc,
        CowWorkspaceError::InsufficientDiskSpace {
            available_bytes: 0,
            required_bytes: 4096
        }
    ));
}

#[test]
fn safe_reclamation_protects_active_grants_late_edits_and_dirty_dead_orphans() {
    let temp = tempfile::tempdir().unwrap();
    let host_repo = temp.path().join("repo");
    fs::create_dir_all(&host_repo).unwrap();
    fs::write(host_repo.join("main.rs"), "fn main() {}\n").unwrap();
    init_git_repo(&host_repo);
    git_commit_all(&host_repo, "init");

    let (mgr, _) = manager_with_config(temp.path(), "inst-reclaim", |_| {});
    let ws = mgr
        .create_workspace(&host_repo, CreateWorkspaceOptions::default())
        .unwrap();
    let service = HostMountService::new(Arc::new(NativeHostMountExportAdapter));
    service.register_process(Pid::new(42), LiveNamespace::new(Namespace::new()));
    let grant = mgr
        .project_into_process(
            &ws.workspace_ref,
            &service,
            Pid::new(42),
            "/mnt/work",
            HostMountAccess::ReadWrite,
        )
        .unwrap();

    // Active projected grant blocks safe reclamation even when tree is clean.
    assert!(matches!(
        mgr.reclaim_workspace_if_safe(
            &ws.workspace_ref,
            Some(&service),
            "test",
            ReclaimPolicy::default()
        ),
        Err(CowWorkspaceError::UnsafeReclamation(_))
    ));
    service.revoke(&grant.id, "done").unwrap();

    // Sync edit to host cleanly -> safe reclamation succeeds when no late edits exist.
    let ws_clean = mgr
        .create_workspace(&host_repo, CreateWorkspaceOptions::default())
        .unwrap();
    let clean_tree = mgr.workspace_tree_path(&ws_clean.workspace_ref).unwrap();
    fs::write(clean_tree.join("clean.rs"), "pub fn clean() {}\n").unwrap();
    let clean_prov = IntentProvenance::new("ws-rec-clean", "rollout-4a", "Sync clean").unwrap();
    let clean_preview = mgr
        .prepare_handoff(&ws_clean.workspace_ref, &clean_prov)
        .unwrap();
    mgr.sync_expected(
        &ws_clean.workspace_ref,
        &clean_prov,
        &clean_preview.patch_file_name,
    )
    .unwrap();
    mgr.reclaim_workspace_if_safe(
        &ws_clean.workspace_ref,
        Some(&service),
        "test",
        ReclaimPolicy::default(),
    )
    .unwrap();
    assert!(!clean_tree.exists());

    // Sync edit to host, then make a late edit in workspace -> late edit blocks reclamation
    // even when allow_flushed_evidence=true (because earlier patch is stale).
    let tree = mgr.workspace_tree_path(&ws.workspace_ref).unwrap();
    fs::write(tree.join("main.rs"), "fn main() { /* v1 */ }\n").unwrap();
    let prov = IntentProvenance::new("ws-rec", "rollout-4", "Sync v1").unwrap();
    let preview = mgr.prepare_handoff(&ws.workspace_ref, &prov).unwrap();
    mgr.sync_expected(&ws.workspace_ref, &prov, &preview.patch_file_name)
        .unwrap();
    fs::write(tree.join("main.rs"), "fn main() { /* late edit */ }\n").unwrap();
    assert!(matches!(
        mgr.reclaim_workspace_if_safe(
            &ws.workspace_ref,
            Some(&service),
            "test",
            ReclaimPolicy::default()
        ),
        Err(CowWorkspaceError::UnsafeReclamation(_))
    ));
    assert!(matches!(
        mgr.reclaim_workspace_if_safe(
            &ws.workspace_ref,
            Some(&service),
            "test",
            ReclaimPolicy {
                allow_flushed_evidence: true,
                ..Default::default()
            }
        ),
        Err(CowWorkspaceError::UnsafeReclamation(_))
    ));

    // Flush fresh patch evidence covering the late edit -> now safe reclamation with
    // allow_flushed_evidence=true succeeds while preserving the late edit in the patch.
    let preview2 = mgr.prepare_handoff(&ws.workspace_ref, &prov).unwrap();
    let patch_text = fs::read_to_string(
        temp.path()
            .join("System Store/services/agent-runtime/rollouts/cow-evidence")
            .join(&preview2.patch_file_name),
    )
    .unwrap();
    assert!(patch_text.contains("/* late edit */"));
    mgr.reclaim_workspace_if_safe(
        &ws.workspace_ref,
        Some(&service),
        "test",
        ReclaimPolicy {
            allow_flushed_evidence: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!tree.exists());

    // Dead-PID orphan with unapplied dirty edits must be retained by startup GC!
    let (dead_mgr, _) = manager_with_config(temp.path(), "inst-dead-dirty", |_| {});
    let orphan = dead_mgr
        .create_workspace(&host_repo, CreateWorkspaceOptions::default())
        .unwrap();
    let orphan_tree = dead_mgr.workspace_tree_path(&orphan.workspace_ref).unwrap();
    fs::write(
        orphan_tree.join("main.rs"),
        "fn main() { /* crashed edit */ }\n",
    )
    .unwrap();
    // Rewrite instance.json with a dead PID and start a fresh manager to run startup GC.
    let dead_inst_dir = temp.path().join("System Store/workspaces/inst-dead-dirty");
    fs::write(
        dead_inst_dir.join("instance.json"),
        serde_json::to_vec(&serde_json::json!({
            "instance_id": "inst-dead-dirty",
            "pid": 999_999_998u32,
            "created_at_ms": 1u64
        }))
        .unwrap(),
    )
    .unwrap();
    let (_fresh_mgr, gc_report) = manager_with_config(temp.path(), "inst-next", |_| {});
    assert_eq!(gc_report.retained_unsafe_workspaces, 1);
    assert!(orphan_tree.exists());
    assert_eq!(
        fs::read_to_string(orphan_tree.join("main.rs")).unwrap(),
        "fn main() { /* crashed edit */ }\n"
    );
}

#[tokio::test]
async fn aliased_and_nested_host_grants_serialize_via_opaque_resources_without_path_leaks() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let nested = repo.join("crates/sub");
    let sibling = temp.path().join("other");
    let alias = temp.path().join("repo-alias");
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir_all(&sibling).unwrap();
    std::os::unix::fs::symlink(&repo, &alias).unwrap();

    let (mgr, _) = manager_with_config(temp.path(), "inst-alias", |_| {});
    let service = HostMountService::new(Arc::new(NativeHostMountExportAdapter));
    let pid = Pid::new(7);
    service.register_process(pid, LiveNamespace::new(Namespace::new()));

    let approve = |dir: &Path| {
        let req = service
            .request_project_mount(pid, HostMountAccess::ReadWrite)
            .unwrap();
        approve_host_mount(&service, &req, dir, "test", "user")
            .unwrap()
            .id
    };
    let g_root = approve(&repo);
    let g_alias = approve(&alias);
    let g_nested = approve(&nested);
    let g_sibling = approve(&sibling);

    let adapter = CowWorkspaceIsolationAdapter::with_host_mount_and_pid(mgr, service, pid);
    let r_root = adapter.resolve_write_resource(&g_root).unwrap();
    let r_alias = adapter.resolve_write_resource(&g_alias).unwrap();
    let r_nested = adapter.resolve_write_resource(&g_nested).unwrap();
    let r_sibling = adapter.resolve_write_resource(&g_sibling).unwrap();

    let serialized = serde_json::to_string(&(&r_root, &r_nested)).unwrap();
    assert!(!serialized.contains(repo.to_string_lossy().as_ref()));
    assert!(!serialized.contains("crates"));

    assert_eq!(r_root, r_alias);
    assert!(r_root.overlaps(&r_alias));
    assert!(r_root.overlaps(&r_nested));
    assert!(r_nested.overlaps(&r_root));
    assert!(!r_root.overlaps(&r_sibling));

    let queue = SharedWriteQueueRegistry::new();
    let cancel = CancellationToken::new();
    let hold_root = queue
        .acquire_resources_fifo(std::slice::from_ref(&r_root), "root-writer", &cancel)
        .await
        .unwrap();

    // Disjoint sibling acquires immediately while aliased/nested wait.
    let hold_sibling = tokio::time::timeout(
        Duration::from_millis(200),
        queue.acquire_resources_fifo(&[r_sibling], "sibling-writer", &cancel),
    )
    .await
    .expect("disjoint sibling should run concurrently")
    .unwrap();
    drop(hold_sibling);

    assert!(queue.is_resource_busy(&r_alias));
    assert!(queue.is_resource_busy(&r_nested));
    drop(hold_root);
    assert!(!queue.is_resource_busy(&r_alias));
}
