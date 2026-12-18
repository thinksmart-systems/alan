use super::tests::{git_commit_all, init_git_repo};
use super::*;
use crate::paths::SystemStorePaths;
use alan_ap::{Fid, FileServer, OpenMode};
use alan_branchfs::BranchFs;

fn setup(
    dir: &Path,
) -> (
    CowWorkspaceManager,
    WorkspaceRecord,
    SystemStorePaths,
    IntentProvenance,
) {
    let host = dir.join("project");
    fs::create_dir(&host).unwrap();
    init_git_repo(&host);
    for name in ["a", "b", "c"] {
        fs::write(host.join(name), "old").unwrap();
    }
    git_commit_all(&host, "base");
    let store = SystemStorePaths::from_root(&dir.join("store")).unwrap();
    let config = CowWorkspaceConfig::new(store.clone(), "before").unwrap();
    let manager = CowWorkspaceManager::new(config).unwrap().0;
    let id = manager
        .create_workspace(&host, Default::default())
        .unwrap()
        .workspace_ref;
    let record = manager.state.lock().unwrap().workspaces[&id].clone();
    for name in ["a", "b", "c"] {
        fs::write(record.tree_path.join(name), "intended").unwrap();
    }
    let prov = IntentProvenance::new("work", "rollout", "apply").unwrap();
    manager.deliver(&id, &prov, None, false).unwrap();
    (manager, record, store, prov)
}

#[test]
fn interrupted_publication_preserves_late_edits_and_is_inspectable_after_restart() {
    let temp = tempfile::tempdir().unwrap();
    let (manager, record, store, prov) = setup(temp.path());
    let id = &record.workspace_ref;
    let host = &record.host_root;
    let patch = manager.prepared_handoff(id).unwrap().patch_file_name;
    let result = perform_sync_back(
        &record,
        &store,
        &prov,
        &patch,
        || Ok(()),
        |index| {
            if index == 1 {
                assert!(journal::path(&store, id)?.is_file());
                fs::write(host.join("b"), "editor")?;
                fs::write(record.tree_path.join("c"), "late candidate")?;
            }
            Ok(())
        },
    );
    assert!(result.is_err());
    assert_eq!(fs::read(host.join("b")).unwrap(), b"editor");
    assert_eq!(fs::read(host.join("c")).unwrap(), b"old");
    manager.discard_workspace(id, None, "test").unwrap();
    drop(manager);
    let restarted = CowWorkspaceManager::new(CowWorkspaceConfig::new(store, "after").unwrap())
        .unwrap()
        .0;
    let report = restarted.inspect_sync(id, host).unwrap().unwrap();
    assert!(!report.applied);
    assert_eq!(report.intended, ["a"]);
    assert_eq!(report.unexpected, ["b"]);
    assert_eq!(report.original, ["c"]);
    assert!(restarted.inspect_sync(id, temp.path()).is_err());
    assert_eq!(restarted.inspect_sync(id, host).unwrap().unwrap(), report);
    assert_eq!(fs::read(host.join("b")).unwrap(), b"editor");
}

#[tokio::test]
async fn stale_handoff_is_refused_and_branch_status_is_read_only() {
    let temp = tempfile::tempdir().unwrap();
    let (manager, record, _store, prov) = setup(temp.path());
    let id = &record.workspace_ref;
    let port = Arc::new(CowBranchWorkspaceAdapter::new(manager.clone()));
    let branches = BranchFs::with_workspace_port(port);
    branches
        .install_base_branch("base", [b"base"])
        .await
        .unwrap();
    branches
        .walk(Fid::ROOT, Fid::new(1), &["ctl".into()])
        .await
        .unwrap();
    branches.open(Fid::new(1), OpenMode::Write).await.unwrap();
    let command = serde_json::json!({"op":"fork","id":"candidate","from":"base","delta":"edit","workspace_ref":id,"backing_kind":"native_cow"});
    branches
        .write(Fid::new(1), 0, command.to_string().as_bytes())
        .await
        .unwrap();
    branches.clunk(Fid::new(1)).await.unwrap();
    branches
        .walk(
            Fid::ROOT,
            Fid::new(2),
            &["branches".into(), "candidate".into()],
        )
        .await
        .unwrap();
    let original = branches.open(Fid::new(2), OpenMode::Read).await.unwrap();
    fs::write(record.tree_path.join("a"), "changed after review").unwrap();
    let old = manager.prepared_handoff(id).unwrap().patch_file_name;
    assert!(manager.sync_expected(id, &prov, &old).is_err());
    let bytes = branches.read(Fid::new(2), 0, 4096).await.unwrap();
    let branch: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(branch["delivery"], "recovery_required");
    assert!(!String::from_utf8_lossy(&bytes).contains(&*temp.path().to_string_lossy()));
    assert_ne!(branches.stat(Fid::new(2)).await.unwrap().qid, original);
    assert_eq!(fs::read(record.host_root.join("a")).unwrap(), b"old");
    let new = manager.prepare_handoff(id, &prov).unwrap();
    assert!(manager.sync_expected(id, &prov, &old).is_err());
    assert_eq!(fs::read(record.host_root.join("a")).unwrap(), b"old");
    manager
        .sync_expected(id, &prov, &new.patch_file_name)
        .unwrap();
    let report = manager
        .inspect_sync(id, &record.host_root)
        .unwrap()
        .unwrap();
    assert!(report.applied);
    assert_eq!(report.intended, ["a", "b", "c"]);
    assert_eq!(
        branches.branch("candidate").await.unwrap().delivery,
        Some(DeliveryStatus::Applied)
    );
}

#[test]
fn competing_publishers_cannot_both_replace_the_same_host_version() {
    let temp = tempfile::tempdir().unwrap();
    let (manager, first, store, prov) = setup(temp.path());
    let other = CowWorkspaceManager::new(CowWorkspaceConfig::new(store, "peer").unwrap())
        .unwrap()
        .0;
    let second = other
        .create_workspace(&first.host_root, Default::default())
        .unwrap()
        .workspace_ref;
    let second_tree = other.state.lock().unwrap().workspaces[&second]
        .tree_path
        .clone();
    fs::write(second_tree.join("a"), "peer").unwrap();
    let left_patch = manager
        .prepare_handoff(&first.workspace_ref, &prov)
        .unwrap()
        .patch_file_name;
    let right_patch = other
        .prepare_handoff(&second, &prov)
        .unwrap()
        .patch_file_name;
    let barrier = std::sync::Barrier::new(2);
    let (left, right) = std::thread::scope(|scope| {
        let task = scope.spawn(|| {
            barrier.wait();
            manager.sync_expected(&first.workspace_ref, &prov, &left_patch)
        });
        barrier.wait();
        let right = other.sync_expected(&second, &prov, &right_patch);
        (task.join().unwrap(), right)
    });
    let (winner, conflict) = match (left, right) {
        (Ok(_), Err(err)) => ("intended", err),
        (Err(err), Ok(_)) => ("peer", err),
        _ => panic!("expected exactly one successful sync"),
    };
    assert!(matches!(conflict, CowWorkspaceError::SyncConflict { .. }));
    assert_eq!(
        fs::read_to_string(first.host_root.join("a")).unwrap(),
        winner
    );
}
