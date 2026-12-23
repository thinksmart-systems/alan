//! Behavior-driven integration tests for the Dual-Volume Persistent Local VM Workstation
//! backend (ADR-0073 Phase B / `add-local-vm-workstation-and-browser` Tasks 1.1–1.4).

use std::fs;
use std::io::Read;
use std::sync::Arc;

use alan_agent_engine::tools::SandboxSpec;
use alan_ap::{
    ErrorCode, Fid, FileKind, ImportedFileServer, InProcessTransport, OpenMode, Request,
};
use alan_shell::Shell;
use tokio::io::BufReader;
use tokio::net::UnixStream;

use super::*;
use crate::cow_workspaces::{CowWorkspaceError, IntentProvenance};
use crate::local::LocalAttachment;
use crate::paths::SystemStorePaths;

fn test_store_and_manager() -> (tempfile::TempDir, SystemStorePaths, WorkstationVmManager) {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let store = SystemStorePaths::from_root(&dir.path().join("System Store")).unwrap();
    let manager =
        WorkstationVmManager::with_substrate(store.clone(), Arc::new(SimulatedVmSubstrate::new()));
    (dir, store, manager)
}

#[tokio::test]
async fn snapshot_destructive_write_and_rollback_restores_vm_while_host_files_stay_untouched() {
    let (dir, store, manager) = test_store_and_manager();
    let host_outside = dir.path().join("primary-mac-docs");
    fs::create_dir_all(&host_outside).unwrap();
    let host_file = host_outside.join("important.txt");
    fs::write(&host_file, "primary-mac-untouched\n").unwrap();

    let runtime_dir = dir.path().join("rt-rollback");
    let config = WorkstationBootConfig::named("dev-box")
        .with_disk_size_bytes(MIN_DISK_SIZE_BYTES)
        .with_runtime_dir(&runtime_dir);

    let mut vm = manager.boot(config.clone()).await.unwrap();
    let initial = vm.status().unwrap();
    assert_eq!(initial.state, WorkstationLifecycleState::Running);
    assert_eq!(initial.placement, WorkstationPlacement::LocalVm);
    assert_eq!(initial.disk_logical_bytes, MIN_DISK_SIZE_BYTES);
    // Private disk must live inside System Store/workstations/<name>/, never inside a host project.
    assert!(initial.disk_dir.starts_with(store.workstations().unwrap()));
    assert!(!initial.disk_dir.starts_with(&host_outside));
    // Sparse image starts with minimal physical allocation compared to 64 MiB logical size.
    assert!(initial.disk_allocated_bytes < MIN_DISK_SIZE_BYTES);

    // Seed persistent files inside the VM personal space and disk image header.
    vm.exec_in_vm("write notes.txt baseline-notes")
        .await
        .unwrap();
    vm.exec_in_vm("write-disk-header BASELINE_V1")
        .await
        .unwrap();

    // Also verify unified aP attachment works identically to Local Host-Native (`LocalAttachment`).
    let attached = vm.attach().await.unwrap();
    let shell = Shell::new(attached.root.clone());
    assert_eq!(
        shell.cat("/mnt/personal/notes.txt").await.unwrap(),
        b"baseline-notes"
    );
    let ws_meta: serde_json::Value =
        serde_json::from_slice(&shell.cat("/srv/workstation/status.json").await.unwrap()).unwrap();
    assert_eq!(ws_meta["placement"], "local_vm");
    assert_eq!(ws_meta["name"], "dev-box");
    assert_eq!(ws_meta["host_projection_enabled"], false);
    // Host projection is disabled by default: `/mnt/workstation` must not exist.
    assert!(shell.ls("/mnt/workstation").await.is_err());
    drop(shell);
    drop(attached);

    // Take snapshot before destructive operation.
    let snap = vm
        .snapshot("clean-base", Some("before destructive experiment".into()))
        .await
        .unwrap();
    assert_eq!(snap.id, "clean-base");
    assert_eq!(snap.personal_file_count, 1);

    // Offline rollback / reset while VM is running must fail closed on lock.
    assert!(manager.rollback("dev-box", "clean-base").is_err());
    assert!(manager.reset("dev-box", false, None).await.is_err());

    // Run destructive operations inside the VM personal space and private disk.
    vm.exec_in_vm("wipe-personal").await.unwrap();
    vm.exec_in_vm("write broken.txt corrupted-state")
        .await
        .unwrap();
    vm.exec_in_vm("write-disk-header CORRUPTED_V2")
        .await
        .unwrap();
    assert!(vm.exec_in_vm("read notes.txt").await.is_err());
    assert_eq!(
        vm.exec_in_vm("read broken.txt").await.unwrap().stdout,
        "corrupted-state"
    );

    // Roll back the running VM to `clean-base`.
    let after_rollback = vm.rollback("clean-base").await.unwrap();
    assert_eq!(after_rollback.state, WorkstationLifecycleState::Running);
    assert_eq!(after_rollback.last_snapshot.as_deref(), Some("clean-base"));

    // Personal space and disk image header are restored cleanly.
    assert_eq!(
        vm.exec_in_vm("read notes.txt").await.unwrap().stdout,
        "baseline-notes"
    );
    assert!(vm.exec_in_vm("read broken.txt").await.is_err());
    let mut header = [0u8; 11];
    fs::File::open(&vm.disk_layout().image_path)
        .unwrap()
        .read_exact(&mut header)
        .unwrap();
    assert_eq!(&header, b"BASELINE_V1");

    // Re-attach over LocalAttachment after rollback confirms unified aP surface is live again.
    let reattached = LocalAttachment::new(vm.endpoint_paths().unwrap().clone())
        .connect()
        .await
        .unwrap();
    assert_eq!(
        Shell::new(reattached.root)
            .cat("/mnt/personal/notes.txt")
            .await
            .unwrap(),
        b"baseline-notes"
    );

    // Stop cleanly, then verify offline reset wipes dirty state while keeping host files untouched.
    let stopped = vm.stop().await.unwrap();
    assert_eq!(stopped.state, WorkstationLifecycleState::Stopped);

    let after_reset = manager.reset("dev-box", true, None).await.unwrap();
    assert_eq!(after_reset.personal_file_count, 0);
    assert!(after_reset.snapshots.is_empty());
    assert_eq!(
        fs::read_to_string(&host_file).unwrap(),
        "primary-mac-untouched\n"
    );
}

#[tokio::test]
async fn optional_host_projection_enforces_two_layer_secret_guard_and_read_only_across_vm_ap() {
    let (dir, _store, manager) = test_store_and_manager();

    // Build a synthetic host `$HOME` containing ordinary files, Layer 1 exclusions, and Layer 2 secrets.
    let home = dir.path().join("host-home");
    fs::create_dir_all(home.join("Library/Keychains")).unwrap();
    fs::write(home.join("Library/Keychains/login.keychain"), "KEYCHAIN").unwrap();
    fs::create_dir_all(home.join("Library/Application Support/Alan/Host Store")).unwrap();
    fs::write(
        home.join("Library/Application Support/Alan/Host Store/auth.json"),
        "HOST_AUTH_SECRET",
    )
    .unwrap();
    fs::create_dir_all(home.join(".ssh")).unwrap();
    fs::write(home.join(".ssh/id_ed25519"), "SSH_PRIVATE_KEY").unwrap();
    fs::create_dir_all(home.join(".aws")).unwrap();
    fs::write(home.join(".aws/credentials"), "AWS_SECRET").unwrap();
    fs::create_dir_all(home.join(".cargo")).unwrap();
    fs::write(home.join(".cargo/credentials.toml"), "CARGO_TOKEN").unwrap();
    fs::write(home.join(".cargo/config.toml"), "[net]\noffline = true\n").unwrap();
    fs::create_dir_all(home.join("repo")).unwrap();
    fs::write(home.join("repo/README.md"), "# Host Repo\n").unwrap();
    fs::write(home.join("repo/.env"), "API_SECRET=top-secret\n").unwrap();
    fs::write(home.join("repo/.env.example"), "API_SECRET=placeholder\n").unwrap();
    fs::write(home.join("repo/private.key"), "PRIVATE_KEY_MATERIAL\n").unwrap();
    fs::write(home.join("repo/gcp-credentials.json"), "{\"key\":1}\n").unwrap();
    std::os::unix::fs::symlink(home.join(".ssh"), home.join("ssh_alias")).unwrap();
    std::os::unix::fs::symlink(
        home.join(".ssh/id_ed25519"),
        home.join("repo/escape_to_ssh"),
    )
    .unwrap();

    let denylist = SandboxSpec::sensitive_read_denylist_for_home(&home);

    // Attempting to project Layer 1 excluded directories directly (or via symlink) MUST fail closed.
    for forbidden in [
        home.join("Library"),
        home.join(".ssh"),
        home.join(".aws"),
        home.join("ssh_alias"),
    ] {
        let bad_cfg = WorkstationBootConfig::named("bad-proj")
            .with_disk_size_bytes(MIN_DISK_SIZE_BYTES)
            .with_runtime_dir(dir.path().join("rt-bad"))
            .with_host_projection(
                HostProjectionConfig::read_only(&forbidden).with_denylist(denylist.clone()),
            );
        assert!(
            manager.boot(bad_cfg).await.is_err(),
            "Layer 1 path {} must never be exportable to a VM Workstation",
            forbidden.display()
        );
    }

    // Boot VM Workstation with guarded read-only projection of synthetic `$HOME`.
    let runtime_dir = dir.path().join("rt-proj");
    let vm = manager
        .boot(
            WorkstationBootConfig::named("guarded-box")
                .with_disk_size_bytes(MIN_DISK_SIZE_BYTES)
                .with_runtime_dir(&runtime_dir)
                .with_host_projection(
                    HostProjectionConfig::read_only(&home).with_denylist(denylist),
                ),
        )
        .await
        .unwrap();

    let proj_sock = vm
        .projection_socket()
        .expect("projection socket must be published when enabled")
        .to_path_buf();

    // Connect across the real VM aP projection Unix socket (simulating Guest FUSE / vsock client).
    let stream = UnixStream::connect(&proj_sock).await.unwrap();
    let (read, write) = stream.into_split();
    let vm_ap = InProcessTransport::new(Arc::new(ImportedFileServer::new(
        BufReader::new(read),
        write,
    )));
    let vm_shell = Shell::new(vm_ap.clone());

    // Ordinary files and `.env.example` are readable read-only.
    assert_eq!(
        vm_shell
            .cat("/mnt/workstation/repo/README.md")
            .await
            .unwrap(),
        b"# Host Repo\n"
    );
    assert_eq!(
        vm_shell
            .cat("/mnt/workstation/repo/.env.example")
            .await
            .unwrap(),
        b"API_SECRET=placeholder\n"
    );
    assert_eq!(
        vm_shell
            .cat("/mnt/workstation/.cargo/config.toml")
            .await
            .unwrap(),
        b"[net]\noffline = true\n"
    );

    // Layer 1 entries are omitted from readdir AND denied on walk.
    let home_entries = vm_shell.ls("/mnt/workstation").await.unwrap();
    assert!(home_entries.contains(&"repo".to_string()));
    assert!(home_entries.contains(&".cargo".to_string()));
    assert!(!home_entries.contains(&"Library".to_string()));
    assert!(!home_entries.contains(&".ssh".to_string()));
    assert!(!home_entries.contains(&".aws".to_string()));

    let cargo_entries = vm_shell.ls("/mnt/workstation/.cargo").await.unwrap();
    assert!(cargo_entries.contains(&"config.toml".to_string()));
    assert!(!cargo_entries.contains(&"credentials.toml".to_string()));

    for denied in [
        vec!["mnt", "workstation", "Library"],
        vec![
            "mnt",
            "workstation",
            "Library",
            "Keychains",
            "login.keychain",
        ],
        vec!["mnt", "workstation", ".ssh", "id_ed25519"],
        vec!["mnt", "workstation", ".aws", "credentials"],
        vec!["mnt", "workstation", ".cargo", "credentials.toml"],
    ] {
        let err = vm_ap
            .call(Request::Walk {
                fid: Fid::ROOT,
                newfid: Fid::new(10),
                names: denied.iter().map(|s| (*s).to_string()).collect(),
            })
            .await
            .unwrap_err();
        assert!(
            matches!(err, ErrorCode::NoAccess | ErrorCode::NotFound),
            "Layer 1 walk on {denied:?} must fail closed (got {err:?})"
        );
    }

    // Symlink inside an ordinary repo pointing at a Layer 1 secret MUST fail closed.
    assert!(
        vm_shell
            .cat("/mnt/workstation/repo/escape_to_ssh")
            .await
            .is_err(),
        "symlink escape to ~/.ssh/id_ed25519 must fail closed across VM aP boundary"
    );

    // Layer 2 secret files are visible in readdir, but open fails closed with `SecretRedacted`.
    let repo_entries = vm_shell.ls("/mnt/workstation/repo").await.unwrap();
    assert!(repo_entries.contains(&".env".to_string()));
    assert!(repo_entries.contains(&"private.key".to_string()));
    assert!(repo_entries.contains(&"gcp-credentials.json".to_string()));

    for (fid_id, secret_name) in [
        (20, ".env"),
        (21, "private.key"),
        (22, "gcp-credentials.json"),
    ] {
        let fid = Fid::new(fid_id);
        vm_ap
            .call(Request::Walk {
                fid: Fid::ROOT,
                newfid: fid,
                names: vec![
                    "mnt".into(),
                    "workstation".into(),
                    "repo".into(),
                    secret_name.into(),
                ],
            })
            .await
            .unwrap();
        assert_eq!(
            vm_ap
                .call(Request::Open {
                    fid,
                    mode: OpenMode::Read,
                })
                .await,
            Err(ErrorCode::SecretRedacted),
            "Layer 2 file `{secret_name}` must fail with SecretRedacted across VM aP boundary"
        );
        vm_ap.call(Request::Clunk { fid }).await.unwrap();
    }

    // Direct writes, creates, and removals against the host projection MUST fail closed.
    assert_eq!(
        vm_shell
            .write("/mnt/workstation/repo/README.md", b"mutated from vm")
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    let repo_fid = Fid::new(30);
    vm_ap
        .call(Request::Walk {
            fid: Fid::ROOT,
            newfid: repo_fid,
            names: vec!["mnt".into(), "workstation".into(), "repo".into()],
        })
        .await
        .unwrap();
    assert_eq!(
        vm_ap
            .call(Request::Create {
                fid: repo_fid,
                newfid: Fid::new(31),
                name: "pwn.txt".into(),
                kind: FileKind::File,
            })
            .await,
        Err(ErrorCode::NoAccess)
    );
    vm_ap.call(Request::Clunk { fid: repo_fid }).await.unwrap();
    let rm_fid = Fid::new(32);
    vm_ap
        .call(Request::Walk {
            fid: Fid::ROOT,
            newfid: rm_fid,
            names: vec![
                "mnt".into(),
                "workstation".into(),
                "repo".into(),
                "README.md".into(),
            ],
        })
        .await
        .unwrap();
    assert_eq!(
        vm_ap.call(Request::Remove { fid: rm_fid }).await,
        Err(ErrorCode::NoAccess)
    );
    let _ = vm_ap.call(Request::Clunk { fid: rm_fid }).await;
    assert_eq!(
        fs::read_to_string(home.join("repo/README.md")).unwrap(),
        "# Host Repo\n"
    );
    assert!(!home.join("repo/pwn.txt").exists());

    // Unified LocalAttachment also projects the same read-only guarded `/mnt/workstation`.
    let attached = vm.attach().await.unwrap();
    let attached_shell = Shell::new(attached.root);
    assert_eq!(
        attached_shell
            .cat("/mnt/workstation/repo/README.md")
            .await
            .unwrap(),
        b"# Host Repo\n"
    );
    assert_eq!(
        attached_shell
            .cat("/mnt/workstation/repo/.env")
            .await
            .unwrap_err(),
        ErrorCode::SecretRedacted
    );
    drop(attached_shell);

    // Stopping the VM revokes the projection immediately so retained clients fail closed.
    vm.stop().await.unwrap();
    assert!(
        vm_shell
            .cat("/mnt/workstation/repo/README.md")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn vm_workstream_host_repo_edits_stay_isolated_until_explicit_reviewed_promotion() {
    let (dir, _store, manager) = test_store_and_manager();
    let host_repo = dir.path().join("host-repo");
    fs::create_dir_all(host_repo.join("src")).unwrap();
    fs::write(
        host_repo.join("src/lib.rs"),
        "pub fn answer() -> u32 { 41 }\n",
    )
    .unwrap();

    let promo = manager
        .repo_promotion("dev-box")
        .unwrap()
        .with_denylist(SandboxSpec::sensitive_read_denylist_for_home(dir.path()));

    // Stage an isolated CoW copy strictly inside System Store/workspaces/.
    let staged = promo.stage_repo_copy(&host_repo).unwrap();
    assert!(
        staged
            .workstream_tree_path
            .starts_with(manager.system_store().workspaces().unwrap())
    );

    // Simulate VM Workstream modifying the checked-out repository copy.
    fs::write(
        staged.workstream_tree_path.join("src/lib.rs"),
        "pub fn answer() -> u32 { 42 }\n",
    )
    .unwrap();

    // Source host repository MUST remain untouched before review & promotion.
    assert_eq!(
        fs::read_to_string(host_repo.join("src/lib.rs")).unwrap(),
        "pub fn answer() -> u32 { 41 }\n"
    );

    // Freeze reviewable patch handoff.
    let provenance = IntentProvenance::new(
        "vm-workstream-fix",
        "rollout-vm-001",
        "Fix answer() return value from Local VM Workstream",
    )
    .unwrap();
    let handoff = promo
        .prepare_reviewed_handoff(&staged.workspace_ref, &provenance)
        .unwrap();
    assert!(
        handoff
            .reviewed_patch_ref
            .starts_with(REVIEWED_PATCH_URI_PREFIX)
    );
    assert!(
        handoff
            .patch_text
            .contains("+pub fn answer() -> u32 { 42 }")
    );
    // Preparing handoff still leaves source host repository untouched.
    assert_eq!(
        fs::read_to_string(host_repo.join("src/lib.rs")).unwrap(),
        "pub fn answer() -> u32 { 41 }\n"
    );

    // Wrong patch reference fails closed.
    assert!(
        promo
            .promote_reviewed_handoff(
                &staged.workspace_ref,
                "evidence://patches/wrong.patch",
                &provenance,
                || Ok(()),
            )
            .is_err()
    );
    // Revoked write authority fails closed.
    assert!(
        promo
            .promote_reviewed_handoff(
                &staged.workspace_ref,
                &handoff.reviewed_patch_ref,
                &provenance,
                || anyhow::bail!("write grant revoked"),
            )
            .is_err()
    );
    assert_eq!(
        fs::read_to_string(host_repo.join("src/lib.rs")).unwrap(),
        "pub fn answer() -> u32 { 41 }\n"
    );

    // Explicit Host operator promotion of the exact reviewed patch applies cleanly.
    let sync = promo
        .promote_reviewed_handoff(
            &staged.workspace_ref,
            &handoff.reviewed_patch_ref,
            &provenance,
            || Ok(()),
        )
        .unwrap();
    assert_eq!(sync.applied_paths, vec!["src/lib.rs".to_string()]);
    assert_eq!(
        fs::read_to_string(host_repo.join("src/lib.rs")).unwrap(),
        "pub fn answer() -> u32 { 42 }\n"
    );
    promo.discard_repo_copy(&staged.workspace_ref).unwrap();

    // Verify concurrent conflicting host edit aborts promotion fail-closed.
    let conflict_staged = promo.stage_repo_copy(&host_repo).unwrap();
    fs::write(
        conflict_staged.workstream_tree_path.join("src/lib.rs"),
        "pub fn answer() -> u32 { 100 }\n",
    )
    .unwrap();
    let conflict_prov = IntentProvenance::new(
        "vm-workstream-conflict",
        "rollout-vm-002",
        "Competing update",
    )
    .unwrap();
    let conflict_handoff = promo
        .prepare_reviewed_handoff(&conflict_staged.workspace_ref, &conflict_prov)
        .unwrap();
    // Concurrent edit directly on Host invalidates clean 3-way promotion.
    fs::write(
        host_repo.join("src/lib.rs"),
        "pub fn answer() -> u32 { 99 }\n",
    )
    .unwrap();
    let err = promo
        .promote_reviewed_handoff(
            &conflict_staged.workspace_ref,
            &conflict_handoff.reviewed_patch_ref,
            &conflict_prov,
            || Ok(()),
        )
        .unwrap_err();
    assert!(
        matches!(err, CowWorkspaceError::SyncConflict { .. }),
        "expected SyncConflict, got {err:?}"
    );
    assert_eq!(
        fs::read_to_string(host_repo.join("src/lib.rs")).unwrap(),
        "pub fn answer() -> u32 { 99 }\n"
    );
    promo
        .discard_repo_copy(&conflict_staged.workspace_ref)
        .unwrap();
}

#[tokio::test]
async fn unavailable_platform_substrate_fails_closed_without_host_native_downgrade() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let store = SystemStorePaths::from_root(&dir.path().join("System Store")).unwrap();
    let manager = WorkstationVmManager::with_substrate(
        store,
        Arc::new(UnavailableVmSubstrate::new(
            "no qualified VM hypervisor available",
        )),
    );
    let probe = manager.probe_backend();
    assert!(!probe.available);
    let err = manager
        .boot(WorkstationBootConfig::named("fail-closed"))
        .await
        .err()
        .expect("boot must fail closed when no VM hypervisor is available");
    assert!(
        err.to_string()
            .contains("no qualified VM hypervisor available"),
        "unexpected error: {err}"
    );

    // Live platform substrate probe must succeed without panicking on any CI host.
    let platform = detect_platform_substrate().probe();
    assert!(!platform.detail.is_empty());
}

#[test]
fn sparse_copy_preserves_data_extents_and_sparsity_without_materializing_holes() {
    use std::io::{Seek, SeekFrom, Write};
    use std::os::unix::fs::MetadataExt;

    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let src = dir.path().join("src.img");
    let dst = dir.path().join("dst.img");
    let logical_len = 64 * 1024 * 1024u64; // 64 MiB sparse image
    {
        let mut f = fs::File::create(&src).unwrap();
        f.set_len(logical_len).unwrap();
        f.seek(SeekFrom::Start(0)).unwrap();
        f.write_all(b"HEADER_EXTENT").unwrap();
        f.seek(SeekFrom::Start(32 * 1024 * 1024)).unwrap();
        f.write_all(b"MIDDLE_EXTENT").unwrap();
        f.sync_all().unwrap();
    }

    disk::copy_sparse_file(&src, &dst, 0o600).unwrap();

    let dst_meta = fs::metadata(&dst).unwrap();
    assert_eq!(dst_meta.len(), logical_len);
    assert!(
        dst_meta.blocks().saturating_mul(512) < logical_len / 4,
        "sparse copy unexpectedly materialized holes: allocated={} logical={}",
        dst_meta.blocks().saturating_mul(512),
        logical_len
    );

    let mut f = fs::File::open(&dst).unwrap();
    let mut head = [0u8; 13];
    f.read_exact(&mut head).unwrap();
    assert_eq!(&head, b"HEADER_EXTENT");
    f.seek(SeekFrom::Start(32 * 1024 * 1024)).unwrap();
    let mut mid = [0u8; 13];
    f.read_exact(&mut mid).unwrap();
    assert_eq!(&mid, b"MIDDLE_EXTENT");
}
