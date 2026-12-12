use super::tests::{git_commit_all, init_git_repo};
use super::*;
use crate::{SystemStorePaths, host_mounts};
use alan_agent_engine::{ArenaWorkspaceCreateRequest, ArenaWorkspacePort};
use alan_branchfs::{BranchWorkspaceCreateRequest, BranchWorkspacePort};
use alan_kernel::{LiveNamespace, Namespace};

fn project(temp: &Path) -> (CowWorkspaceManager, PathBuf) {
    let host = temp.join("project");
    fs::create_dir(&host).unwrap();
    init_git_repo(&host);
    fs::write(host.join("file"), "committed").unwrap();
    fs::write(host.join("removed"), "committed").unwrap();
    git_commit_all(&host, "base");
    fs::remove_file(host.join("removed")).unwrap();
    fs::write(host.join("file"), "dirty").unwrap();
    fs::write(host.join("new"), "untracked").unwrap();
    let store = SystemStorePaths::from_root(&temp.join("store")).unwrap();
    let config = CowWorkspaceConfig::new(store, "test").unwrap();
    (
        CowWorkspaceManager::new(config).unwrap().0,
        host.canonicalize().unwrap(),
    )
}

#[tokio::test]
async fn nested_fork_delivers_inherited_and_local_edits_to_original_host() {
    for policy in [
        CloneFallbackPolicy::Auto,
        CloneFallbackPolicy::ForceCrossVolumeFallback,
    ] {
        let temp = tempfile::tempdir().unwrap();
        let (manager, host) = project(temp.path());
        let port = CowBranchWorkspaceAdapter::new(manager.clone())
            .with_default_host_root(&host)
            .with_fallback_policy(policy);
        let parent = port
            .create_workspace(&BranchWorkspaceCreateRequest {
                branch_id: "p".into(),
                from_branch_id: "base".into(),
                from_workspace_ref: None,
            })
            .await
            .unwrap();
        let parent = manager.parent_input(&parent.workspace_ref).unwrap();
        fs::write(parent.tree_path.join("file"), "parent").unwrap();
        let child = port
            .create_workspace(&BranchWorkspaceCreateRequest {
                branch_id: "c".into(),
                from_branch_id: "p".into(),
                from_workspace_ref: Some(parent.workspace_ref.to_string()),
            })
            .await
            .unwrap();
        let child = manager.parent_input(&child.workspace_ref).unwrap();
        assert_eq!(fs::read(child.tree_path.join("file")).unwrap(), b"parent");
        fs::write(child.tree_path.join("new"), "child").unwrap();
        assert_eq!(
            fs::read(parent.tree_path.join("new")).unwrap(),
            b"untracked"
        );
        assert_eq!(fs::read(host.join("file")).unwrap(), b"dirty");
        manager
            .discard_workspace(&parent.workspace_ref, None, "test")
            .unwrap();
        manager
            .sync_back(
                &child.workspace_ref,
                &IntentProvenance::new("work", "rollout", "apply").unwrap(),
            )
            .unwrap();
        assert_eq!(fs::read(host.join("file")).unwrap(), b"parent");
        assert_eq!(fs::read(host.join("new")).unwrap(), b"child");
        manager
            .discard_workspace(&child.workspace_ref, None, "test")
            .unwrap();
    }
}

#[tokio::test]
async fn scoped_input_survives_host_edits_and_rechecks_grant() {
    for policy in [
        CloneFallbackPolicy::Auto,
        CloneFallbackPolicy::ForceCrossVolumeFallback,
    ] {
        let temp = tempfile::tempdir().unwrap();
        let (manager, host) = project(temp.path());
        let service = HostMountService::new(Arc::new(host_mounts::NativeHostMountExportAdapter));
        let pid = Pid(42);
        service.register_process(pid, LiveNamespace::new(Namespace::new()));
        let request = service
            .request_project_mount(pid, HostMountAccess::ReadWrite)
            .unwrap();
        let grant =
            host_mounts::approve_host_mount(&service, &request, &host, "test", "user").unwrap();
        let port = Arc::new(
            CowArenaWorkspaceAdapter::new(manager.clone(), service.clone(), pid)
                .with_fallback_policy(policy),
        );
        let input = port.pin_input(&grant.id).await.unwrap();
        let mut req = ArenaWorkspaceCreateRequest {
            candidate_id: "a".into(),
            source_grant: grant.id.clone(),
            workstream: None,
            rollout_ref: None,
            why: None,
        };
        let a = input.create_contender_workspace(&req).await.unwrap();
        let first = manager.parent_input(&a.workspace_ref).unwrap();
        fs::write(first.tree_path.join("file"), "first").unwrap();
        fs::write(host.join("file"), "later").unwrap();
        git_commit_all(&host, "intervening commit");
        req.candidate_id = "b".into();
        let b = input.create_contender_workspace(&req).await.unwrap();
        let second = manager.parent_input(&b.workspace_ref).unwrap();
        assert_eq!(fs::read(second.tree_path.join("file")).unwrap(), b"dirty");
        assert_eq!(
            fs::read(second.tree_path.join("new")).unwrap(),
            b"untracked"
        );
        assert!(!second.tree_path.join("removed").exists());
        let head = |tree: &Path| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(tree)
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap();
            assert!(out.status.success());
            String::from_utf8(out.stdout).unwrap()
        };
        assert_eq!(head(&first.tree_path), head(&second.tree_path));
        assert_ne!(head(&second.tree_path), head(&host));
        service.revoke(&grant.id, "test").unwrap();
        assert!(input.create_contender_workspace(&req).await.is_err());
        let branch = CowBranchWorkspaceAdapter::new(manager.clone())
            .with_host_mount(service.clone())
            .with_default_source_grant(&grant.id);
        let nested = BranchWorkspaceCreateRequest {
            branch_id: "c".into(),
            from_branch_id: "a".into(),
            from_workspace_ref: Some(a.workspace_ref),
        };
        assert!(branch.create_workspace(&nested).await.is_err());
        drop(input);
        let instance = manager.state.lock().unwrap().instance_dir.clone();
        assert!(!fs::read_dir(instance).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("arena-")
        }));
        manager
            .flush_all_on_exit(Some(&service), None, "test")
            .unwrap();
    }
}

#[tokio::test]
async fn nested_fork_requires_current_source_authority() {
    let temp = tempfile::tempdir().unwrap();
    let (manager, host) = project(temp.path());
    let parent = manager.create_workspace(&host, Default::default()).unwrap();
    let port = CowBranchWorkspaceAdapter::new(manager.clone()).with_default_host_root(&host);
    let fork = BranchWorkspaceCreateRequest {
        branch_id: "c".into(),
        from_branch_id: "p".into(),
        from_workspace_ref: Some(parent.workspace_ref.to_string()),
    };
    port.set_default_host_root(None);
    assert!(port.create_workspace(&fork).await.is_err());
    port.set_default_host_root(Some(temp.path().to_path_buf()));
    assert!(port.create_workspace(&fork).await.is_err());
    assert_eq!(manager.active_count(), 1);
}
