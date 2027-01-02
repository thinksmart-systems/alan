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
        use std::os::unix::fs::MetadataExt;
        let pack = |record: &WorkspaceRecord| record.base_blob_path.metadata().unwrap().ino();
        assert_eq!(pack(&parent), pack(&child));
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
        let prov = IntentProvenance::new("work", "rollout", "apply").unwrap();
        let preview = manager
            .prepare_handoff(&child.workspace_ref, &prov)
            .unwrap();
        manager
            .sync_expected(&child.workspace_ref, &prov, &preview.patch_file_name)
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
        let pid = Pid::new(42);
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
        // Cancellation releases only the private pin. Both contenders still
        // need their original baseline for an eventual delivery or recovery.
        let pack = fs::read(&first.base_blob_path).unwrap();
        let (started, ready) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let _input = input;
            started.send(()).unwrap();
            std::future::pending::<()>().await;
        });
        ready.await.unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        for contender in [&first, &second] {
            assert_eq!(fs::read(&contender.base_blob_path).unwrap(), pack);
        }
        let instance = manager.state.lock().unwrap().instance_dir.clone();
        assert_eq!(
            fs::read_dir(instance)
                .unwrap()
                .flatten()
                .filter(|e| e.path().is_dir())
                .count(),
            2
        );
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

#[test]
fn arena_input_obeys_non_git_sibling_policy_and_cleans_up() {
    let temp = tempfile::tempdir().unwrap();
    let host = temp.path().join("project");
    fs::create_dir(&host).unwrap();
    fs::write(host.join("file"), "snapshot").unwrap();
    let store = SystemStorePaths::from_root(&temp.path().join("store")).unwrap();
    let policy = CloneFallbackPolicy::ForceCrossVolumeFallback;
    let config = CowWorkspaceConfig::new(store.clone(), "strict").unwrap();
    let strict = CowWorkspaceManager::new(config).unwrap().0;
    assert!(
        strict
            .pin_input(host.clone(), "grant".into(), Pid::new(1), policy)
            .is_err()
    );
    assert_eq!(fs::read(host.join("file")).unwrap(), b"snapshot");
    for entry in fs::read_dir(store.instance_workspaces("strict").unwrap()).unwrap() {
        assert!(!entry.unwrap().path().is_dir(), "failed pin left a clone");
    }
    assert!(!temp.path().join(".alan-cow-workspaces").exists());
    #[cfg(target_os = "macos")]
    {
        let mut config = CowWorkspaceConfig::new(store, "enabled").unwrap();
        config.allow_sibling_project_volume_staging = true;
        let manager = CowWorkspaceManager::new(config).unwrap().0;
        let input = manager
            .pin_input(host.clone(), "grant".into(), Pid::new(1), policy)
            .unwrap();
        assert_eq!(manager.active_count(), 0);
        let tree = input.record.tree_path.clone();
        assert!(
            tree.canonicalize().unwrap().starts_with(
                temp.path()
                    .join(".alan-cow-workspaces")
                    .canonicalize()
                    .unwrap()
            )
        );
        fs::write(host.join("file"), "later").unwrap();
        assert_eq!(fs::read(tree.join("file")).unwrap(), b"snapshot");
        drop(input);
        assert!(!tree.parent().unwrap().exists());
    }
}

fn git(tree: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(tree)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?} {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn linked_project(root: &Path) -> (CowWorkspaceManager, PathBuf) {
    let (manager, main) = project(root);
    git(&main, &["worktree", "add", "--detach", "../linked", "HEAD"]);
    let linked = root.join("linked").canonicalize().unwrap();
    git(
        &linked,
        &[
            "commit",
            "--allow-empty",
            "--no-gpg-sign",
            "-m",
            "linked tip",
        ],
    );
    fs::write(linked.join("file"), "dirty").unwrap();
    fs::remove_file(linked.join("removed")).unwrap();
    fs::write(linked.join("new"), "untracked").unwrap();
    for cache in ["target", "node_modules", ".venv"] {
        fs::create_dir(linked.join(cache)).unwrap();
        fs::write(linked.join(cache).join("warm"), "cached").unwrap();
    }
    (manager, linked)
}

#[test]
fn linked_checkout_preserves_full_input_with_an_independent_head_and_index() {
    for fallback_policy in [
        CloneFallbackPolicy::Auto,
        CloneFallbackPolicy::ForceCrossVolumeFallback,
    ] {
        let temp = tempfile::tempdir().unwrap();
        let (manager, host) = linked_project(temp.path());
        let registry = || git(&host, &["worktree", "list", "--porcelain"]);
        let before = registry();
        let index =
            || fs::read(host.join(git(&host, &["rev-parse", "--git-path", "index"]))).unwrap();
        let old_index = index();
        let head = git(&host, &["rev-parse", "HEAD"]);
        let summary = manager
            .create_workspace(
                &host,
                CreateWorkspaceOptions {
                    fallback_policy,
                    ..Default::default()
                },
            )
            .unwrap();
        let tree = manager
            .parent_input(summary.workspace_ref.as_str())
            .unwrap()
            .tree_path;
        #[cfg(target_os = "macos")]
        if fallback_policy == CloneFallbackPolicy::Auto {
            assert_eq!(summary.backing_kind, WorkspaceBacking::NativeCow);
        }
        if summary.backing_kind == WorkspaceBacking::NativeCow {
            assert!(tree.join(".git").is_dir());
            assert_eq!(registry(), before);
            assert!(git(&tree, &["remote"]).is_empty());
        }
        assert_eq!(git(&tree, &["rev-parse", "HEAD"]), head);
        assert_eq!(fs::read(tree.join("file")).unwrap(), b"dirty");
        assert_eq!(fs::read(tree.join("new")).unwrap(), b"untracked");
        assert!(!tree.join("removed").exists());
        for cache in ["target", "node_modules", ".venv"] {
            let path = tree.join(cache).join("warm");
            assert_eq!(fs::read(&path).unwrap(), b"cached");
            fs::write(path, "updated").unwrap();
        }
        fs::write(tree.join("file"), "child").unwrap();
        git(&tree, &["add", "file"]);
        git(&tree, &["commit", "--no-gpg-sign", "-m", "child"]);
        assert_eq!(git(&tree, &["show", "HEAD:file"]), "child");
        assert_eq!(git(&host, &["rev-parse", "HEAD"]), head);
        assert_eq!(index(), old_index);
        assert_eq!(fs::read(host.join("file")).unwrap(), b"dirty");
        let id = &summary.workspace_ref;
        let prov = IntentProvenance::new("work", "rollout", "apply").unwrap();
        let preview = manager.prepare_handoff(id, &prov).unwrap();
        manager
            .sync_expected(id, &prov, &preview.patch_file_name)
            .unwrap();
        assert_eq!(fs::read(host.join("file")).unwrap(), b"child");
        assert_eq!(fs::read(host.join("target/warm")).unwrap(), b"cached");
        manager.discard_workspace(id, None, "test").unwrap();
        assert_eq!(registry(), before);
        assert_eq!(index(), old_index);
    }
}

#[test]
fn nested_fallback_keeps_private_commits_after_the_parent_retires() {
    let temp = tempfile::tempdir().unwrap();
    let (manager, host) = linked_project(temp.path());
    let registry = || git(&host, &["worktree", "list", "--porcelain"]);
    let before = registry();
    let tip = git(&host, &["rev-parse", "HEAD"]);
    let parent = manager.create_workspace(&host, Default::default()).unwrap();
    #[cfg(target_os = "macos")]
    assert_eq!(parent.backing_kind, WorkspaceBacking::NativeCow);
    let parent = manager.parent_input(parent.workspace_ref.as_str()).unwrap();
    git(&parent.tree_path, &["add", "file"]);
    git(
        &parent.tree_path,
        &["commit", "--no-gpg-sign", "-m", "parent"],
    );
    let commit = git(&parent.tree_path, &["rev-parse", "HEAD"]);
    assert_ne!(commit, tip);
    fs::write(parent.tree_path.join("file"), "unstaged").unwrap();
    let child = manager
        .create_from(
            &host,
            CreateWorkspaceOptions {
                fallback_policy: CloneFallbackPolicy::ForceCrossVolumeFallback,
                ..Default::default()
            },
            Some(&parent),
        )
        .unwrap();
    manager
        .discard_workspace(&parent.workspace_ref, None, "test")
        .unwrap();
    let tree = manager.workspace_tree_path(&child.workspace_ref).unwrap();
    assert_eq!(git(&tree, &["rev-parse", "HEAD"]), commit);
    assert_eq!(git(&tree, &["show", "HEAD:file"]), "dirty");
    assert_eq!(git(&tree, &["show", ":file"]), "dirty");
    assert_eq!(fs::read(tree.join("file")).unwrap(), b"unstaged");
    assert_eq!(fs::read(tree.join("new")).unwrap(), b"untracked");
    assert!(!tree.join("removed").exists());
    assert_eq!(git(&host, &["rev-parse", "HEAD"]), tip);
    let prov = IntentProvenance::new("work", "rollout", "apply").unwrap();
    let preview = manager
        .prepare_handoff(&child.workspace_ref, &prov)
        .unwrap();
    manager
        .sync_expected(&child.workspace_ref, &prov, &preview.patch_file_name)
        .unwrap();
    assert_eq!(fs::read(host.join("file")).unwrap(), b"unstaged");
    assert_eq!(git(&host, &["rev-parse", "HEAD"]), tip);
    manager
        .discard_workspace(&child.workspace_ref, None, "test")
        .unwrap();
    assert_eq!(registry(), before);
}

#[test]
fn matching_size_and_mtime_do_not_establish_content_identity() {
    let temp = tempfile::tempdir().unwrap();
    let (manager, host) = project(temp.path());
    let id = manager
        .create_workspace(&host, Default::default())
        .unwrap()
        .workspace_ref;
    let tree = manager.parent_input(id.as_str()).unwrap().tree_path;
    let replace = |dir: &Path, content: &str| {
        let path = dir.join("file");
        let meta = path.metadata().unwrap();
        let time = meta.modified().unwrap();
        assert_eq!(meta.len(), content.len() as u64);
        fs::write(&path, content).unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(time)
            .unwrap();
        assert_eq!(path.metadata().unwrap().modified().unwrap(), time);
    };
    replace(&tree, "first");
    let prov = IntentProvenance::new("work", "rollout", "apply").unwrap();
    let old = manager.prepare_handoff(&id, &prov).unwrap();
    replace(&tree, "later");
    assert!(
        manager
            .sync_expected(&id, &prov, &old.patch_file_name)
            .is_err()
    );
    assert_eq!(fs::read(host.join("file")).unwrap(), b"dirty");
    let new = manager.prepare_handoff(&id, &prov).unwrap();
    replace(&host, "other");
    assert!(matches!(
        manager.sync_expected(&id, &prov, &new.patch_file_name),
        Err(CowWorkspaceError::SyncConflict { .. })
    ));
    assert_eq!(fs::read(host.join("file")).unwrap(), b"other");
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code, reason = "test-only Darwin process I/O counters")]
fn process_disk_writes() -> u64 {
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v2>::uninit();
    // SAFETY: the output buffer matches RUSAGE_INFO_V2 and is read only on success.
    let result = unsafe {
        libc::proc_pid_rusage(
            libc::getpid(),
            libc::RUSAGE_INFO_V2,
            info.as_mut_ptr().cast(),
        )
    };
    assert_eq!(result, 0);
    // SAFETY: proc_pid_rusage succeeded for the matching buffer type.
    unsafe { info.assume_init().ri_diskio_byteswritten }
}

#[cfg(target_os = "linux")]
fn process_disk_writes() -> u64 {
    fs::read_to_string("/proc/self/io")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("write_bytes: "))
        .unwrap()
        .parse()
        .unwrap()
}

/// Run alone with `--ignored --nocapture --test-threads=1`. Disk counters are
/// process-wide and exclude child Git and Cargo processes. File-copy bytes
/// are logical working-tree payload even when fs::copy can share extents.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
#[ignore = "requires native CoW and an offline Rust toolchain"]
fn linked_workspace_abba() {
    // Keep total cache bytes fixed while separating a large artifact from
    // the per-entry costs of a populated incremental build cache.
    for cache_files in [1, 2048] {
        measure_linked_workspace(cache_files);
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn measure_linked_workspace(cache_files: usize) {
    use CloneFallbackPolicy::{ForceCrossVolumeFallback as A, RequireNativeCow as B};

    fn bytes(dir: &Path) -> u64 {
        fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                let meta = path.symlink_metadata().unwrap();
                if meta.is_dir() {
                    bytes(&path)
                } else if meta.is_file() {
                    meta.len()
                } else {
                    0
                }
            })
            .sum()
    }

    let temp = tempfile::tempdir().unwrap();
    let (manager, host) = linked_project(temp.path());
    fs::create_dir(host.join("src")).unwrap();
    fs::write(
        host.join("Cargo.toml"),
        "[package]\nname='fixture'\nversion='0.1.0'\nedition='2024'\n",
    )
    .unwrap();
    fs::write(host.join("src/lib.rs"), "pub fn fixture() -> u8 { 42 }\n").unwrap();
    fs::write(host.join("input.bin"), vec![7; 1024 * 1024]).unwrap();
    let chunk = vec![9; 32 * 1024 * 1024 / cache_files];
    for index in 0..cache_files {
        fs::write(host.join(format!("target/cache-{index}")), &chunk).unwrap();
    }
    let build = |tree: &Path| {
        let result = std::process::Command::new(env!("CARGO"))
            .current_dir(tree)
            .env("CARGO_HOME", temp.path().join("cargo-home"))
            .args(["check", "--offline", "--target-dir", "target", "--quiet"])
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
    };
    build(&host);
    let input_bytes = bytes(&host) - host.join(".git").metadata().unwrap().len();
    for fallback_policy in [A, B, B, A] {
        let writes = process_disk_writes();
        let start = std::time::Instant::now();
        let summary = manager
            .create_workspace(
                &host,
                CreateWorkspaceOptions {
                    fallback_policy,
                    ..Default::default()
                },
            )
            .unwrap();
        let clone_us = start.elapsed().as_micros();
        let disk = process_disk_writes() - writes;
        let record = manager
            .parent_input(summary.workspace_ref.as_str())
            .unwrap();
        build(&record.tree_path);
        let usable_us = start.elapsed().as_micros();
        let hashed: u64 = record
            .base_manifest
            .entries
            .values()
            .map(|entry| match entry {
                manifest::ManifestEntry::File { size, .. } => *size,
                _ => 0,
            })
            .sum();
        let copied = if summary.backing_kind == WorkspaceBacking::GitWorktree {
            input_bytes
        } else {
            0
        };
        let pack = record.base_blob_path.metadata().unwrap().len();
        let git_entry = record.tree_path.join(".git");
        let git_dir_bytes = if git_entry.is_dir() {
            bytes(&git_entry)
        } else {
            0
        };
        eprintln!(
            "cache_files={cache_files} backend={:?} clone_us={clone_us} usable_us={usable_us} input_bytes={input_bytes} file_copy_bytes={copied} hashed_bytes={hashed} base_pack_bytes={pack} private_git_dir_bytes={git_dir_bytes} process_disk_write_bytes={disk}",
            summary.backing_kind
        );
        manager
            .discard_workspace(&summary.workspace_ref, None, "benchmark")
            .unwrap();
    }
}
