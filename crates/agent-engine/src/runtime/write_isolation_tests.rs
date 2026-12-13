use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

use super::*;

fn init_test_git_repo(dir: &Path) {
    for args in [
        vec!["init"],
        vec!["config", "user.email", "test@example.com"],
        vec!["config", "user.name", "Test User"],
    ] {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(&args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out);
    }
    fs::write(dir.join("README.md"), "initial\n").unwrap();
    for args in [vec!["add", "README.md"], vec!["commit", "-m", "init"]] {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(&args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out);
    }
}

#[tokio::test]
async fn shared_write_queue_serializes_waiters_in_strict_fifo_order() {
    let queue = SharedWriteQueueRegistry::new();
    let cancel = CancellationToken::new();
    let order = Arc::new(Mutex::new(Vec::new()));

    let first = queue
        .acquire_grants_fifo(&["repo-grant".to_string()], "writer-1", &cancel)
        .await
        .unwrap();
    assert!(queue.is_grant_busy("repo-grant"));
    assert_eq!(
        queue.active_writer("repo-grant").as_deref(),
        Some("writer-1")
    );

    let mut handles = Vec::new();
    for idx in 2..=4 {
        let q = queue.clone();
        let c = cancel.clone();
        let o = Arc::clone(&order);
        handles.push(tokio::spawn(async move {
            let guard = q
                .acquire_grants_fifo(&["repo-grant".to_string()], &format!("writer-{idx}"), &c)
                .await
                .unwrap();
            o.lock().unwrap().push(idx);
            tokio::time::sleep(Duration::from_millis(10)).await;
            drop(guard);
        }));
        // Ensure deterministic FIFO registration order across tasks.
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    drop(first);
    for handle in handles {
        handle.await.unwrap();
    }
    assert_eq!(*order.lock().unwrap(), vec![2, 3, 4]);
    assert!(!queue.is_grant_busy("repo-grant"));
}

#[tokio::test]
async fn cancelled_waiter_does_not_starve_subsequent_fifo_waiters() {
    let queue = SharedWriteQueueRegistry::new();
    let hold_cancel = CancellationToken::new();
    let waiter2_cancel = CancellationToken::new();
    let waiter3_cancel = CancellationToken::new();

    let first = queue
        .acquire_grants_fifo(&["repo".to_string()], "writer-1", &hold_cancel)
        .await
        .unwrap();

    let q2 = queue.clone();
    let c2 = waiter2_cancel.clone();
    let h2 = tokio::spawn(async move {
        q2.acquire_grants_fifo(&["repo".to_string()], "writer-2", &c2)
            .await
    });
    tokio::time::sleep(Duration::from_millis(15)).await;

    let q3 = queue.clone();
    let c3 = waiter3_cancel.clone();
    let h3 = tokio::spawn(async move {
        q3.acquire_grants_fifo(&["repo".to_string()], "writer-3", &c3)
            .await
    });
    tokio::time::sleep(Duration::from_millis(15)).await;

    waiter2_cancel.cancel();
    assert!(h2.await.unwrap().is_err());

    drop(first);
    let g3 = tokio::time::timeout(Duration::from_secs(2), h3)
        .await
        .expect("waiter 3 must wake after cancelled waiter 2")
        .unwrap()
        .unwrap();
    drop(g3);
    assert!(!queue.is_grant_busy("repo"));
}

#[test]
fn resolve_effective_write_mode_tiers_and_escalates_on_contention() {
    let queue = SharedWriteQueueRegistry::new();
    let rw_mount = SpawnHostMount {
        grant: "repo-rw".to_string(),
        target: PathBuf::from("/mnt/repo"),
        access: SpawnMountAccess::ReadWrite,
    };
    let ro_mount = SpawnHostMount {
        grant: "repo-ro".to_string(),
        target: PathBuf::from("/mnt/repo"),
        access: SpawnMountAccess::ReadOnly,
    };

    assert_eq!(
        resolve_effective_write_mode(true, None, false, std::slice::from_ref(&ro_mount), &queue)
            .unwrap(),
        WorkstreamWriteMode::ReadOnly
    );
    assert!(
        resolve_effective_write_mode(
            true,
            Some(WorkstreamWriteMode::SharedQueue),
            false,
            std::slice::from_ref(&ro_mount),
            &queue,
        )
        .is_err()
    );
    assert_eq!(
        resolve_effective_write_mode(false, None, false, std::slice::from_ref(&rw_mount), &queue)
            .unwrap(),
        WorkstreamWriteMode::SharedQueue
    );

    // Simulate active shared_queue holder and request long-running contention escalation.
    {
        let mut guard = queue.queues.lock().unwrap();
        guard.insert(
            "repo-rw".to_string(),
            GrantQueueState {
                active_owner: Some("active-writer".to_string()),
                waiters: VecDeque::new(),
            },
        );
    }
    assert_eq!(
        resolve_effective_write_mode(false, None, true, &[rw_mount], &queue).unwrap(),
        WorkstreamWriteMode::Worktree
    );
}

#[test]
fn git_handoff_rejects_gitlink_creation_updates_and_removal() {
    let source = TempDir::new().unwrap();
    let repo = source.path();
    init_test_git_repo(repo);
    fs::create_dir(repo.join("dep")).unwrap();
    let stage_link = || {
        let id = run_git(repo, &["rev-parse", "HEAD"]).unwrap();
        run_git(
            repo,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{},dep", id.trim()),
            ],
        )
        .unwrap();
    };
    stage_link();
    assert!(git_patch::Patch::capture(repo, "HEAD").is_err());
    run_git(repo, &["commit", "-m", "add link"]).unwrap();
    assert!(
        git_patch::Patch::capture(repo, "HEAD")
            .unwrap()
            .paths
            .is_empty()
    );
    stage_link();
    assert!(git_patch::Patch::capture(repo, "HEAD").is_err());
    run_git(repo, &["config", "diff.ignoreSubmodules", "all"]).unwrap();
    assert!(git_patch::Patch::capture(repo, "HEAD").is_err());
    run_git(repo, &["update-index", "--force-remove", "dep"]).unwrap();
    assert!(git_patch::Patch::capture(repo, "HEAD").is_err());
}

#[test]
fn git_handoff_ignores_zero_context_preference() {
    let source = TempDir::new().unwrap();
    let host = TempDir::new().unwrap();
    for dir in [source.path(), host.path()] {
        init_test_git_repo(dir);
        fs::write(dir.join("README.md"), "one\ntwo\nthree\n").unwrap();
        run_git(dir, &["add", "README.md"]).unwrap();
        run_git(dir, &["commit", "-m", "three lines"]).unwrap();
    }
    run_git(source.path(), &["config", "diff.context", "0"]).unwrap();
    let updated = "one\nchanged\nthree\n";
    fs::write(source.path().join("README.md"), updated).unwrap();
    let patch = git_patch::Patch::capture(source.path(), "HEAD").unwrap();
    patch.apply(host.path()).unwrap();
    assert_eq!(
        fs::read_to_string(host.path().join("README.md")).unwrap(),
        updated
    );
}

#[test]
fn git_handoff_never_reads_stdin_for_a_file_named_dash() {
    let source = TempDir::new().unwrap();
    let host = TempDir::new().unwrap();
    init_test_git_repo(source.path());
    init_test_git_repo(host.path());
    let payload = b"literal dash";
    fs::write(source.path().join("-"), payload).unwrap();
    assert!(git_patch::Patch::capture(source.path(), "HEAD").is_err());
    run_git(source.path(), &["add", "--", "-"]).unwrap();
    let patch = git_patch::Patch::capture(source.path(), "HEAD").unwrap();
    assert_eq!(patch.paths, ["-"]);
    patch.apply(host.path()).unwrap();
    assert_eq!(fs::read(host.path().join("-")).unwrap(), payload);
}

#[tokio::test]
async fn git_worktree_isolation_port_narrows_grant_checks_3way_conflicts_and_syncs_cleanly() {
    let temp = TempDir::new().unwrap();
    let host_repo = temp.path().join("host-repo");
    fs::create_dir_all(&host_repo).unwrap();
    init_test_git_repo(&host_repo);

    let port =
        GitWorktreeIsolationPort::new(temp.path().join("staging"), temp.path().join("evidence"));
    port.register_grant("proj-rw", &host_repo, "/mnt/proj");

    let alloc = port
        .allocate_workspace(IsolatedWorkspaceRequest {
            workstream_name: "feature-a".to_string(),
            source_grant_id: "proj-rw".to_string(),
            source_namespace_path: PathBuf::from("/mnt/proj"),
            rollout_ref: Some("rollout://r1".to_string()),
            why: "Implement feature A".to_string(),
        })
        .await
        .unwrap();

    assert_eq!(alloc.backing, IsolatedWorkspaceBacking::GitWorktree);
    assert!(alloc.workspace_ref.starts_with("wt-"));
    assert_eq!(alloc.narrowed_grant.access, SpawnMountAccess::ReadWrite);
    assert!(
        !alloc
            .narrowed_grant
            .target
            .to_string_lossy()
            .contains(&temp.path().to_string_lossy().to_string())
    );

    let wt_host_path = port.host_worktree_path(&alloc.workspace_ref).unwrap();
    fs::write(wt_host_path.join("README.md"), "updated in worktree\n").unwrap();

    let binary = [0, 0xff, 7, 0];
    fs::write(wt_host_path.join("new file.bin"), binary).unwrap();
    let preview = port
        .collect_handoff(
            &alloc,
            "feature-a",
            Some("rollout://r1"),
            "Implement feature A",
        )
        .await
        .unwrap();
    assert!(preview.changed_files.contains(&"new file.bin".to_owned()));
    fs::write(wt_host_path.join("new file.bin"), b"no newline").unwrap();
    let second = port
        .collect_handoff(
            &alloc,
            "feature-a",
            Some("rollout://r1"),
            "Implement feature A",
        )
        .await
        .unwrap();
    assert_ne!(preview.patch_evidence_ref, second.patch_evidence_ref);
    assert!(port.sync_back(&alloc, &preview).await.is_err());
    assert!(!host_repo.join("new file.bin").exists());
    fs::write(wt_host_path.join("new file.bin"), binary).unwrap();

    // Primary Host repo remains untouched while child edits worktree.
    assert_eq!(
        fs::read_to_string(host_repo.join("README.md")).unwrap(),
        "initial\n"
    );

    assert!(
        port.sync_back(&alloc, &preview).await.is_err(),
        "superseded preview"
    );
    let preview = port
        .collect_handoff(
            &alloc,
            "feature-a",
            Some("rollout://r1"),
            "Implement feature A",
        )
        .await
        .unwrap();
    port.register_grant("proj-rw", &host_repo, "/mnt/other");
    assert!(port.sync_back(&alloc, &preview).await.is_err());
    assert!(!host_repo.join("new file.bin").exists());
    port.register_grant("proj-rw", &host_repo, "/mnt/proj");
    // Concurrent Host edit causes fail-closed 3-way conflict abort without overwriting Host.
    fs::write(host_repo.join("README.md"), "concurrent host edit\n").unwrap();
    let conflicted = port.sync_back(&alloc, &preview).await.unwrap();
    assert_eq!(conflicted.sync_status, WorkspaceSyncStatus::ConflictAborted);
    assert_eq!(conflicted.conflicts.len(), 1);
    assert!(!host_repo.join("new file.bin").exists());
    assert_eq!(conflicted.conflicts[0].path, "README.md");
    assert!(conflicted.patch_evidence_ref.is_some());
    assert_eq!(
        fs::read_to_string(host_repo.join("README.md")).unwrap(),
        "concurrent host edit\n"
    );

    // Restore Host file to clean base -> sync_back succeeds cleanly.
    fs::write(host_repo.join("README.md"), "initial\n").unwrap();
    let synced = port.sync_back(&alloc, &preview).await.unwrap();
    assert_eq!(synced.sync_status, WorkspaceSyncStatus::SyncedBack);
    assert!(synced.conflicts.is_empty());
    assert_eq!(fs::read(host_repo.join("new file.bin")).unwrap(), binary);
    assert_eq!(
        fs::read_to_string(host_repo.join("README.md")).unwrap(),
        "updated in worktree\n"
    );

    port.discard_workspace(&alloc.workspace_ref).await.unwrap();
    assert!(!wt_host_path.exists());
}
