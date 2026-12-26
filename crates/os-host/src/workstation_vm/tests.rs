//! Behavior-driven integration tests for the Dual-Volume Persistent Local VM Workstation
//! backend (ADR-0073 Phase B / `add-local-vm-workstation-and-browser` Tasks 1.1–1.4).

use std::fs;
use std::io::Read;
use std::sync::Arc;

use alan_agent_engine::tools::SandboxSpec;
use alan_agent_engine::{AgentProcessConfig, LlmClient, ToolRegistry};
use alan_ap::{
    ErrorCode, Fid, FileKind, ImportedFileServer, InProcessTransport, OpenMode, Request, Response,
};
use alan_llm::MockLlmProvider;
use alan_service_manager::HostMountAccess;
use alan_shell::Shell;
use tokio::io::BufReader;
use tokio::net::{UnixListener, UnixStream};

use super::*;
use crate::boot::HostBootConfig;
use crate::cow_workspaces::{
    CowWorkspaceConfig, CowWorkspaceError, CowWorkspaceManager, CreateWorkspaceOptions,
    IntentProvenance,
};
use crate::local::{HostCommandPlane, LocalAttachment};
use crate::paths::SystemStorePaths;

fn test_store_and_manager() -> (
    tempfile::TempDir,
    SystemStorePaths,
    Arc<SimulatedVmSubstrate>,
    WorkstationVmManager,
) {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let store = SystemStorePaths::from_root(&dir.path().join("System Store")).unwrap();
    let substrate = Arc::new(SimulatedVmSubstrate::new());
    let manager = WorkstationVmManager::with_substrate(store.clone(), substrate.clone());
    (dir, store, substrate, manager)
}

fn ephemeral_host_config(store: SystemStorePaths, instance: &str) -> HostBootConfig {
    let (cow_manager, _) =
        CowWorkspaceManager::new(CowWorkspaceConfig::new(store, instance).unwrap()).unwrap();
    HostBootConfig::ephemeral(
        AgentProcessConfig::default(),
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    )
    .with_cow_workspace_manager(cow_manager)
}

fn test_boot_config(
    name: &str,
    store: &SystemStorePaths,
    runtime_dir: &Path,
) -> WorkstationBootConfig {
    let store_clone = store.clone();
    let instance = format!("test-vm-{name}");
    WorkstationBootConfig::named(name)
        .with_disk_size_bytes(MIN_DISK_SIZE_BYTES)
        .with_runtime_dir(runtime_dir)
        .with_host_boot_factory(move || Ok(ephemeral_host_config(store_clone.clone(), &instance)))
}

#[tokio::test]
async fn snapshot_destructive_write_and_rollback_restores_vm_while_host_files_stay_untouched() {
    let (dir, store, substrate, manager) = test_store_and_manager();
    let host_outside = dir.path().join("primary-mac-docs");
    fs::create_dir_all(&host_outside).unwrap();
    let host_file = host_outside.join("important.txt");
    fs::write(&host_file, "primary-mac-untouched\n").unwrap();

    let runtime_dir = dir.path().join("rt-rollback");
    let boot = || test_boot_config("dev-box", &store, &runtime_dir);

    let vm = manager.boot(boot()).await.unwrap();
    let initial = vm.status().unwrap();
    assert_eq!(initial.state, WorkstationLifecycleState::Running);
    assert_eq!(initial.placement, WorkstationPlacement::LocalVm);
    assert_eq!(initial.disk_image_logical_bytes, MIN_DISK_SIZE_BYTES);
    // Private disk must live inside System Store/workstations/<name>/, never inside a host project.
    assert!(initial.disk_dir.starts_with(store.workstations().unwrap()));
    assert!(!initial.disk_dir.starts_with(&host_outside));
    assert!(initial.disk_image_allocated_bytes < MIN_DISK_SIZE_BYTES);

    // Seed persistent files inside the VM personal space and disk image header.
    vm.exec_in_vm("write notes.txt baseline-notes")
        .await
        .unwrap();
    vm.exec_in_vm("write-disk-header BASELINE_V1")
        .await
        .unwrap();

    let seeded = vm.status().unwrap();
    assert_eq!(seeded.personal_file_count, 1);
    assert_eq!(seeded.personal_data_bytes, b"baseline-notes".len() as u64);

    // Unified aP attachment connects to a REAL AlanOsHost with Root Agent PID, AgentFS, and /mnt/personal.
    let attached = vm.attach().await.unwrap();
    let shell = Shell::new(attached.root.clone());
    assert_eq!(
        shell.cat("/mnt/personal/notes.txt").await.unwrap(),
        b"baseline-notes"
    );
    let root_pid_bytes = shell
        .cat("/mnt/service-manager/units/root-agent/pid")
        .await
        .unwrap();
    let root_pid_str = String::from_utf8(root_pid_bytes).unwrap();
    assert_eq!(
        root_pid_str.trim().parse::<u64>().unwrap(),
        vm.root_pid().unwrap().as_u64()
    );
    // AgentActorView::Client denies engine-owned writes such as `/agent/root/io/output`.
    assert_eq!(
        shell
            .write("/agent/root/io/output", b"spoof")
            .await
            .unwrap_err(),
        ErrorCode::NoAccess
    );
    let ws_meta: serde_json::Value =
        serde_json::from_slice(&shell.cat("/srv/workstation/status.json").await.unwrap()).unwrap();
    assert_eq!(ws_meta["placement"], "local_vm");
    assert_eq!(ws_meta["name"], "dev-box");
    assert_eq!(ws_meta["host_projection_enabled"], false);
    // Host projection is disabled by default: `/mnt/workstation` must not exist.
    assert!(shell.ls("/mnt/workstation").await.is_err());
    drop((shell, attached));

    // Offline snapshot / rollback / reset while VM is running must fail closed on lock.
    assert!(manager.snapshot("dev-box", "clean-base", None).is_err());
    assert!(manager.rollback("dev-box", "clean-base").is_err());
    assert!(manager.reset("dev-box", false, None).await.is_err());

    // Stop VM, take an offline CoW snapshot, then reboot for destructive operations.
    vm.stop().await.unwrap();
    let note = Some("before destructive experiment".into());
    let snap = manager.snapshot("dev-box", "clean-base", note).unwrap();
    assert_eq!(snap.id, "clean-base");
    assert_eq!(snap.personal_file_count, 1);
    assert_eq!(snap.personal_data_bytes, b"baseline-notes".len() as u64);

    let vm = manager.boot(boot()).await.unwrap();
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

    // Stop VM, roll back offline to `clean-base`, and reboot onto the restored disk.
    vm.stop().await.unwrap();
    let after_rollback = manager.rollback("dev-box", "clean-base").unwrap();
    assert_eq!(after_rollback.state, WorkstationLifecycleState::Stopped);
    assert_eq!(after_rollback.last_snapshot.as_deref(), Some("clean-base"));

    let vm = manager.boot(boot()).await.unwrap();
    assert_eq!(
        vm.status().unwrap().state,
        WorkstationLifecycleState::Running
    );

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

    // Re-attach over LocalAttachment after rollback confirms unified AlanOsHost aP surface is live again.
    let reattached = LocalAttachment::new(vm.endpoint_paths().unwrap().clone())
        .connect()
        .await
        .unwrap();
    let reattached_shell = Shell::new(reattached.root);
    assert_eq!(
        reattached_shell
            .cat("/mnt/personal/notes.txt")
            .await
            .unwrap(),
        b"baseline-notes"
    );
    assert!(
        reattached_shell
            .cat("/mnt/service-manager/units/root-agent/pid")
            .await
            .is_ok()
    );

    // Stop cleanly, then verify offline reset wipes dirty state while keeping host files untouched.
    let stopped = vm.stop().await.unwrap();
    assert_eq!(stopped.state, WorkstationLifecycleState::Stopped);
    assert_eq!(substrate.active_count(), 0);

    let after_reset = manager.reset("dev-box", true, None).await.unwrap();
    assert_eq!(after_reset.personal_file_count, 0);
    assert_eq!(after_reset.personal_data_bytes, 0);
    assert!(after_reset.snapshots.is_empty());
    assert_eq!(
        fs::read_to_string(&host_file).unwrap(),
        "primary-mac-untouched\n"
    );
}

#[tokio::test]
async fn optional_host_projection_enforces_two_layer_secret_guard_and_read_only_across_vm_ap() {
    let (dir, store, _substrate, manager) = test_store_and_manager();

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
        let bad_cfg = test_boot_config("bad-proj", &store, &dir.path().join("rt-bad"))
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
            test_boot_config("guarded-box", &store, &runtime_dir).with_host_projection(
                HostProjectionConfig::read_only(&home).with_denylist(denylist.clone()),
            ),
        )
        .await
        .unwrap();

    let proj_sock = vm
        .projection_socket()
        .expect("projection socket must be published when enabled")
        .to_path_buf();

    // Connect across the real VM aP projection Unix socket (HostListen / libkrun vsock mode).
    let stream = UnixStream::connect(&proj_sock).await.unwrap();
    let (read, write) = stream.into_split();
    let vm_ap = InProcessTransport::new(Arc::new(ImportedFileServer::new(
        BufReader::new(read),
        write,
    )));
    let vm_shell = Shell::new(vm_ap.clone());

    // Verify both `/mnt` and `/agent/self` walk and stat as directories (required by `alan-guest-mount`).
    for (fid_id, names) in [
        (5, vec!["mnt".to_string()]),
        (6, vec!["agent".to_string(), "self".to_string()]),
    ] {
        let fid = Fid::new(fid_id);
        vm_ap
            .call(Request::Walk {
                fid: Fid::ROOT,
                newfid: fid,
                names: names.clone(),
            })
            .await
            .unwrap();
        let Response::Stat { stat } = vm_ap.call(Request::Stat { fid }).await.unwrap() else {
            panic!("expected Stat for {names:?}");
        };
        assert_eq!(stat.qid.kind, FileKind::Dir, "{names:?} must be Dir");
        vm_ap.call(Request::Clunk { fid }).await.unwrap();
    }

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

    for (fid_id, filename) in [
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
                    filename.into(),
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
            "Layer 2 file `{filename}` must fail with SecretRedacted across VM aP boundary"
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

    // Also verify `ProjectionBridgeMode::HostConnect` (`apple/container --publish-socket` direction):
    // GuardedHostProjection must NOT pre-bind the socket, and must connect out once the proxy listener binds.
    let connect_sock = dir.path().join("apple-publish.sock");
    let connect_proj = GuardedHostProjection::start(
        &HostProjectionConfig::read_only(&home).with_denylist(denylist),
        connect_sock.clone(),
        ProjectionBridgeMode::HostConnect,
    )
    .unwrap();
    assert!(
        !connect_sock.exists(),
        "HostConnect mode must leave socket unbound for apple/container --publish-socket"
    );
    // Simulate apple/container binding the host proxy socket and forwarding the guest aP client.
    let proxy_listener = UnixListener::bind(&connect_sock).unwrap();
    let (proxy_stream, _) = proxy_listener.accept().await.unwrap();
    let (r, w) = proxy_stream.into_split();
    let guest_ap = InProcessTransport::new(Arc::new(ImportedFileServer::new(BufReader::new(r), w)));
    let guest_shell = Shell::new(guest_ap);
    assert_eq!(
        guest_shell
            .cat("/mnt/workstation/repo/README.md")
            .await
            .unwrap(),
        b"# Host Repo\n"
    );
    assert_eq!(
        guest_shell
            .cat("/mnt/workstation/repo/.env")
            .await
            .unwrap_err(),
        ErrorCode::SecretRedacted
    );
    connect_proj.revoke_and_stop().await;
}

fn init_git_repo(repo: &Path) {
    for args in [
        &["init"][..],
        &["config", "user.name", "Alan Test"],
        &["config", "user.email", "alan@example.com"],
        &["add", "."],
        &["commit", "-m", "initial"],
    ] {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {:?}",
            out.stderr
        );
    }
}

#[tokio::test]
async fn vm_workstream_host_repo_edits_stay_isolated_until_explicit_reviewed_promotion() {
    let (dir, store, _substrate, manager) = test_store_and_manager();
    let host_repo = dir.path().join("host-repo");
    fs::create_dir_all(host_repo.join("src")).unwrap();
    fs::write(
        host_repo.join("src/lib.rs"),
        "pub fn answer() -> u32 { 41 }\n",
    )
    .unwrap();
    init_git_repo(&host_repo);
    let read_host = || fs::read_to_string(host_repo.join("src/lib.rs")).unwrap();

    // Boot a Local VM Workstation backed by a real AlanOsHost + CowWorkspaceManager so promotion
    // goes directly through Alan's existing HostCommandPlane::promote_workspace contract.
    let (cow_manager, _) =
        CowWorkspaceManager::new(CowWorkspaceConfig::new(store.clone(), "vm-promo-test").unwrap())
            .unwrap();
    let cow_for_boot = cow_manager.clone();
    let runtime_dir = dir.path().join("rt-promo");
    let vm = manager
        .boot(
            WorkstationBootConfig::named("promo-box")
                .with_disk_size_bytes(MIN_DISK_SIZE_BYTES)
                .with_runtime_dir(&runtime_dir)
                .with_host_boot_factory(move || {
                    Ok(HostBootConfig::ephemeral(
                        AgentProcessConfig::default(),
                        LlmClient::new(MockLlmProvider::new()),
                        ToolRegistry::new(),
                    )
                    .with_cow_workspace_manager(cow_for_boot.clone()))
                }),
        )
        .await
        .unwrap();

    // Grant the Workstation Root Agent explicit source write authority on `host_repo`.
    let host_mount = vm.host_mount_service().unwrap();
    let root_pid = vm.root_pid().unwrap();
    let req_id = host_mount
        .request_project_mount(root_pid, HostMountAccess::ReadWrite)
        .unwrap();
    let source_grant = crate::host_mounts::approve_host_mount(
        &host_mount,
        &req_id,
        &host_repo,
        "host-repo",
        "local-user",
    )
    .unwrap();

    // Stage an isolated CoW workspace copy strictly inside System Store/workspaces/.
    let summary = cow_manager
        .create_workspace(&host_repo, CreateWorkspaceOptions::default())
        .unwrap();
    let tree = cow_manager
        .workspace_tree_path(&summary.workspace_ref)
        .unwrap();
    assert!(tree.starts_with(store.workspaces().unwrap()));

    // Simulate VM Workstream modifying the isolated repository copy.
    fs::write(tree.join("src/lib.rs"), "pub fn answer() -> u32 { 42 }\n").unwrap();
    assert_eq!(read_host(), "pub fn answer() -> u32 { 41 }\n");

    // Freeze a reviewable patch handoff without touching the source Host repository.
    let provenance = IntentProvenance::new(
        "vm-workstream-fix",
        "rollout-vm-001",
        "Fix answer() return value from Local VM Workstream",
    )
    .unwrap();
    let evidence = cow_manager
        .prepare_handoff(&summary.workspace_ref, &provenance)
        .unwrap();
    let patch_uri = format!("evidence://patches/{}", evidence.patch_file_name);
    assert_eq!(read_host(), "pub fn answer() -> u32 { 41 }\n");

    // Register source grant mapping on the Host's CoW isolation port via HostCommandPlane test flow:
    // verify wrong patch URI fails closed and source write grant check fails closed if revoked.
    let cp = HostCommandPlane::new(vm.endpoint_paths().unwrap().clone());
    assert!(
        cp.promote_workspace(
            summary.workspace_ref.as_str().to_string(),
            "evidence://patches/wrong.patch".to_string(),
        )
        .await
        .is_err()
    );
    assert_eq!(read_host(), "pub fn answer() -> u32 { 41 }\n");

    // Explicit reviewed promotion rechecking live source write grant applies cleanly.
    let grant_id = source_grant.id.clone();
    let report = cow_manager
        .sync_authorized(
            &summary.workspace_ref,
            &provenance,
            &evidence.patch_file_name,
            || {
                anyhow::ensure!(
                    host_mount.process_can_write_grant(root_pid, &grant_id),
                    "source grant is not writable"
                );
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(report.applied_paths, vec!["src/lib.rs".to_string()]);
    assert_eq!(read_host(), "pub fn answer() -> u32 { 42 }\n");
    cow_manager
        .discard_workspace(&summary.workspace_ref, Some(&host_mount), "test-cleanup")
        .unwrap();

    // Concurrent conflicting Host edit aborts promotion fail-closed with SyncConflict.
    let conflict_ws = cow_manager
        .create_workspace(&host_repo, CreateWorkspaceOptions::default())
        .unwrap();
    let conflict_tree = cow_manager
        .workspace_tree_path(&conflict_ws.workspace_ref)
        .unwrap();
    fs::write(
        conflict_tree.join("src/lib.rs"),
        "pub fn answer() -> u32 { 100 }\n",
    )
    .unwrap();
    let conflict_prov = IntentProvenance::new(
        "vm-workstream-conflict",
        "rollout-vm-002",
        "Competing update",
    )
    .unwrap();
    let conflict_ev = cow_manager
        .prepare_handoff(&conflict_ws.workspace_ref, &conflict_prov)
        .unwrap();
    fs::write(
        host_repo.join("src/lib.rs"),
        "pub fn answer() -> u32 { 99 }\n",
    )
    .unwrap();
    let err = cow_manager
        .sync_authorized(
            &conflict_ws.workspace_ref,
            &conflict_prov,
            &conflict_ev.patch_file_name,
            || Ok(()),
        )
        .unwrap_err();
    assert!(
        matches!(err, CowWorkspaceError::SyncConflict { .. }),
        "expected SyncConflict, got {err:?}"
    );
    assert_eq!(read_host(), "pub fn answer() -> u32 { 99 }\n");
    cow_manager
        .discard_workspace(
            &conflict_ws.workspace_ref,
            Some(&host_mount),
            "test-cleanup",
        )
        .unwrap();

    // Verify revoked write grant also blocks promotion fail-closed.
    let rev_ws = cow_manager
        .create_workspace(&host_repo, CreateWorkspaceOptions::default())
        .unwrap();
    let rev_tree = cow_manager
        .workspace_tree_path(&rev_ws.workspace_ref)
        .unwrap();
    fs::write(
        rev_tree.join("src/lib.rs"),
        "pub fn answer() -> u32 { 101 }\n",
    )
    .unwrap();
    let rev_prov = IntentProvenance::new("vm-revoked", "rollout-vm-003", "Revoked check").unwrap();
    let rev_ev = cow_manager
        .prepare_handoff(&rev_ws.workspace_ref, &rev_prov)
        .unwrap();
    host_mount.revoke(&source_grant.id, "local-user").unwrap();
    assert!(
        cow_manager
            .sync_authorized(
                &rev_ws.workspace_ref,
                &rev_prov,
                &rev_ev.patch_file_name,
                || {
                    anyhow::ensure!(
                        host_mount.process_can_write_grant(root_pid, &grant_id),
                        "source grant is not writable"
                    );
                    Ok(())
                },
            )
            .is_err()
    );
    assert_eq!(read_host(), "pub fn answer() -> u32 { 99 }\n");
    assert!(patch_uri.starts_with("evidence://patches/"));
    cow_manager
        .discard_workspace(&rev_ws.workspace_ref, Some(&host_mount), "test-cleanup")
        .unwrap();
    vm.stop().await.unwrap();
}

#[tokio::test]
async fn dropping_running_workstation_cleans_up_vm_lock_socket_and_state() {
    let (dir, store, substrate, manager) = test_store_and_manager();
    let runtime_dir = dir.path().join("rt-drop");
    let vm = manager
        .boot(test_boot_config("drop-box", &store, &runtime_dir))
        .await
        .unwrap();
    let sock = vm.endpoint_paths().unwrap().socket.clone();
    assert!(sock.exists());
    assert_eq!(substrate.active_count(), 1);
    assert_eq!(
        manager.status("drop-box").unwrap().state,
        WorkstationLifecycleState::Running
    );

    // Dropping without `.stop().await` must clean up the VM handle, socket, lock, and state.json.
    drop(vm);
    assert_eq!(substrate.active_count(), 0);
    assert!(!sock.exists());
    assert!(
        !manager
            .disk_layout("drop-box")
            .unwrap()
            .is_locked()
            .unwrap()
    );
    let st = manager.status("drop-box").unwrap();
    assert_eq!(st.state, WorkstationLifecycleState::Stopped);
    assert!(st.boot_id.is_none());
    assert!(st.endpoint_dir.is_none());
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
    let logical_len = 64 * 1024 * 1024u64;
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

#[tokio::test]
#[ignore = "subprocess helper invoked by detached_supervisor_boot_status_and_sigterm_stop_round_trip"]
async fn detached_supervisor_helper() {
    let store_root = PathBuf::from(std::env::var("ALAN_TEST_WS_STORE").unwrap());
    let runtime_dir = PathBuf::from(std::env::var("ALAN_TEST_WS_RUNTIME").unwrap());
    let store = SystemStorePaths::from_root(&store_root).unwrap();
    let manager =
        WorkstationVmManager::with_substrate(store.clone(), Arc::new(SimulatedVmSubstrate::new()));
    let vm = manager
        .boot(test_boot_config("detached-box", &store, &runtime_dir))
        .await
        .unwrap();
    vm.exec_in_vm("write from-vm.txt persisted-across-stop")
        .await
        .unwrap();
    // Write to stderr after boot to verify file-backed log redirection never triggers SIGPIPE.
    eprintln!("detached workstation ready pid={}", std::process::id());
    let mut term =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
    term.recv().await;
    eprintln!("detached workstation received SIGTERM, stopping cleanly");
    vm.stop().await.unwrap();
}

#[tokio::test]
async fn detached_supervisor_boot_status_and_sigterm_stop_round_trip() {
    use std::os::unix::fs::OpenOptionsExt;
    use std::process::Stdio;
    use std::time::Duration;

    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let store_root = dir.path().join("System Store");
    let runtime_dir = dir.path().join("rt-detached");
    let store = SystemStorePaths::from_root(&store_root).unwrap();
    let manager =
        WorkstationVmManager::with_substrate(store.clone(), Arc::new(SimulatedVmSubstrate::new()));

    let log_path = dir.path().join("supervisor.log");
    let log_file = fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(&log_path)
        .unwrap();
    let log_err = log_file.try_clone().unwrap();

    let exe = std::env::current_exe().unwrap();
    let mut child = tokio::process::Command::new(exe)
        .args([
            "--exact",
            "workstation_vm::tests::detached_supervisor_helper",
            "--ignored",
            "--nocapture",
        ])
        .env("ALAN_TEST_WS_STORE", &store_root)
        .env("ALAN_TEST_WS_RUNTIME", &runtime_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_err))
        .spawn()
        .unwrap();
    let child_pid = child.id().unwrap();

    // Poll until the separate supervisor process reports Running.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(exit) = child.try_wait().unwrap() {
            let log = fs::read_to_string(&log_path).unwrap_or_default();
            panic!("detached supervisor exited prematurely ({exit}): {log}");
        }
        let st = manager.status("detached-box").unwrap();
        if st.state == WorkstationLifecycleState::Running {
            assert_eq!(st.host_pid, Some(child_pid));
            assert!(st.boot_id.is_some());
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for detached workstation supervisor; log={}",
            fs::read_to_string(&log_path).unwrap_or_default()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Attach across processes via unified LocalAttachment and inspect `/mnt/personal` + Root Agent PID.
    let attached = manager.attach("detached-box").await.unwrap();
    let shell = Shell::new(attached.root);
    assert_eq!(
        shell.cat("/mnt/personal/from-vm.txt").await.unwrap(),
        b"persisted-across-stop"
    );
    assert!(
        shell
            .cat("/mnt/service-manager/units/root-agent/pid")
            .await
            .is_ok()
    );
    drop(shell);

    // Stop via WorkstationVmManager::stop (real request_host_stop + SIGTERM).
    let stopped = manager.stop("detached-box").await.unwrap();
    assert_eq!(stopped.state, WorkstationLifecycleState::Stopped);
    assert!(stopped.boot_id.is_none());
    let exit_status = tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(
        exit_status.success(),
        "supervisor exited with {exit_status}"
    );

    // Written personal file persists cleanly on disk after stop.
    assert_eq!(
        fs::read_to_string(
            manager
                .disk_layout("detached-box")
                .unwrap()
                .personal_dir
                .join("from-vm.txt")
        )
        .unwrap(),
        "persisted-across-stop"
    );
    let log = fs::read_to_string(&log_path).unwrap();
    assert!(
        log.contains("received SIGTERM"),
        "missing SIGTERM log: {log}"
    );
}
