use super::hash::sha256_hex;
use super::*;
use crate::paths::SystemStorePaths;
use std::os::unix::fs::symlink;

fn fixture(root: &Path) -> (CowWorkspaceManager, WorkspaceRef, PathBuf, PathBuf) {
    let host = root.join("host");
    fs::create_dir(&host).unwrap();
    fs::write(host.join("large"), "original").unwrap();
    fs::write(host.join("deleted"), "old").unwrap();
    super::tests::init_git_repo(&host);
    super::tests::git_commit_all(&host, "base");
    let store = SystemStorePaths::from_root(&root.join("store")).unwrap();
    let mut config = CowWorkspaceConfig::new(store.clone(), "old").unwrap();
    config.max_base_blob_bytes_per_file = 4;
    let (manager, _) = CowWorkspaceManager::new(config).unwrap();
    let id = manager
        .create_workspace(&host, Default::default())
        .unwrap()
        .workspace_ref;
    let tree = manager.state.lock().unwrap().workspaces[&id]
        .tree_path
        .clone();
    (manager, id, tree, store.cow_workspace_evidence().unwrap())
}

#[test]
fn exit_delivery_recovers_exact_results_without_the_clone_or_original_host() {
    let temp = tempfile::tempdir().unwrap();
    let (manager, id, tree, evidence) = fixture(temp.path());
    fs::write(tree.join("large"), "after").unwrap();
    fs::write(tree.join("binary"), b"\0xyz").unwrap();
    fs::remove_file(tree.join("deleted")).unwrap();
    symlink("large", tree.join("link")).unwrap();
    fs::write(temp.path().join("host/large"), "later Host").unwrap();
    let prov = IntentProvenance::new("work", "rollout", "selected").unwrap();
    let report = manager
        .flush_unapplied_to_evidence(&id, None, &prov, None, "test")
        .unwrap()
        .unwrap();
    assert!(!tree.exists());
    let patch = fs::read_to_string(evidence.join(report.patch_file_name)).unwrap();
    assert!(!patch.contains("later Host"));
    let manifest = evidence.join(
        patch
            .lines()
            .next()
            .unwrap()
            .strip_prefix("Alan-Delivery: ")
            .unwrap(),
    );
    let doc: serde_json::Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    assert_eq!(doc["version"], 1);
    let changes = &doc["changes"];
    assert_eq!(changes["large"]["base"]["sha256"], sha256_hex(b"original"));
    assert_eq!(changes["link"]["result"]["target"], "large");
    assert!(changes["deleted"]["result"].is_null());
    assert_eq!(changes["deleted"]["base"]["size"], 3);
    for (name, expected) in [("binary", &b"\0xyz"[..]), ("large", b"after")] {
        let hash = changes[name]["result"]["sha256"].as_str().unwrap();
        assert_eq!(hash, sha256_hex(expected));
        assert_eq!(
            fs::read(manifest.parent().unwrap().join(hash)).unwrap(),
            expected
        );
    }
}

#[test]
fn failed_delivery_survives_exit_and_dead_instance_gc() {
    let temp = tempfile::tempdir().unwrap();
    let (manager, id, tree, evidence) = fixture(temp.path());
    fs::write(tree.join("unique"), "retain").unwrap();
    fs::create_dir_all(evidence.parent().unwrap()).unwrap();
    fs::write(&evidence, "blocked").unwrap();
    let prov = IntentProvenance::new("work", "rollout", "selected").unwrap();
    assert!(manager.deliver(&id, &prov, None, false).is_err());
    assert!(manager.flush_all_on_exit(None, None, "shutdown").is_err());
    let instance = manager.state.lock().unwrap().instance_dir.clone();
    fs::write(
        instance.join("instance.json"),
        br#"{"instance_id":"old","pid":0,"created_at_ms":1}"#,
    )
    .unwrap();
    let store = SystemStorePaths::from_root(&temp.path().join("store")).unwrap();
    let report = gc_orphaned_instances(instance.parent().unwrap(), "new", &store).unwrap();
    assert!(report.swept_instances.is_empty());
    assert_eq!(fs::read_to_string(tree.join("unique")).unwrap(), "retain");
    fs::remove_file(&evidence).unwrap();
    manager
        .flush_unapplied_to_evidence(&id, None, &prov, None, "retry")
        .unwrap();
    assert!(!tree.exists());
}

#[tokio::test]
async fn retained_arena_winner_cannot_block_selected_branch_recovery() {
    use alan_ap::{Fid, FileServer, OpenMode};
    use alan_branchfs::BranchFs;
    use serde_json::json;
    let temp = tempfile::tempdir().unwrap();
    let (manager, prior, prior_tree, evidence) = fixture(temp.path());
    let selected = manager
        .create_workspace(&temp.path().join("host"), Default::default())
        .unwrap()
        .workspace_ref;
    let selected_tree = manager.state.lock().unwrap().workspaces[&selected]
        .tree_path
        .clone();
    fs::write(prior_tree.join("unique"), "prior").unwrap();
    fs::write(selected_tree.join("unique"), "selected").unwrap();
    let branches =
        BranchFs::with_workspace_port(Arc::new(CowBranchWorkspaceAdapter::new(manager.clone())));
    branches
        .install_base_branch("base", [b"base"])
        .await
        .unwrap();
    for cmd in [
        json!({"op":"fork","id":"prior","from":"base","delta":"one","workspace_ref":prior,"backing_kind":"native_cow"}),
        json!({"op":"fork","id":"winner","from":"base","delta":"two","workspace_ref":selected,"backing_kind":"native_cow"}),
        json!({"op":"score","id":"winner","score":1.0,"summary":"new"}),
        json!({"op":"select","id":"winner"}),
    ] {
        branches
            .walk(Fid::ROOT, Fid::new(1), &["ctl".into()])
            .await
            .unwrap();
        branches.open(Fid::new(1), OpenMode::Write).await.unwrap();
        branches
            .write(Fid::new(1), 0, cmd.to_string().as_bytes())
            .await
            .unwrap();
        branches.clunk(Fid::new(1)).await.unwrap();
    }
    fs::create_dir_all(evidence.parent().unwrap()).unwrap();
    fs::write(&evidence, "blocked").unwrap();
    let prov = IntentProvenance::new("work", "rollout", "prior").unwrap();
    assert!(
        manager
            .flush_unapplied_to_evidence(&prior, None, &prov, None, "arena")
            .is_err()
    );
    assert!(branches.flush_on_exit().await.is_err());
    let instance = manager.state.lock().unwrap().instance_dir.clone();
    fs::write(
        instance.join("instance.json"),
        br#"{"instance_id":"old","pid":0,"created_at_ms":1}"#,
    )
    .unwrap();
    let store = SystemStorePaths::from_root(&temp.path().join("store")).unwrap();
    gc_orphaned_instances(instance.parent().unwrap(), "new", &store).unwrap();
    assert_eq!(fs::read(prior_tree.join("unique")).unwrap(), b"prior");
    assert_eq!(fs::read(selected_tree.join("unique")).unwrap(), b"selected");
}
