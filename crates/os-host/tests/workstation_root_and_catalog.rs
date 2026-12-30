//! Behavior-driven integration tests for Phase A PR A2 (ADR-0073):
//! - Default `/mnt/workstation` read-only root for `Personal` Root on canonical Workstation Host
//!   boot under the Two-Layer Secret Guard (Layer 1 hidden/denied/non-escalatable; Layer 2
//!   visible in `readdir` + `SecretRedacted` on `open`/`read`)
//! - Narrowing, `extra_denylist`, and disabling via Host config (`WorkstationConfig`)
//! - Strict default invisibility for `--isolated`, `--ephemeral`, test ephemeral boots, and
//!   Sandboxed Workstreams
//! - `Personal` Root writes confined to Personal Memory and scratch while `/mnt/workstation`
//!   rejects mutations fail-closed over both `aP` and native OS confinement
//! - Read-only `/mnt/catalog` FileServer exposing logical repositories, mounted FileServers,
//!   installed services, and active Workstreams with zero raw Host OS paths and PR A3 target
//!   resolution

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, reason = "integration test fixtures fail fast")
)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use alan_agent_engine::tools::{ToolExecutionAuthority, ToolExecutionBinding};
use alan_agent_engine::{AgentProcessConfig, LlmClient, ToolRegistry};
use alan_agent_protocol::ToolCapability;
use alan_ap::{ErrorCode, Fid, FileKind, InProcessTransport, OpenMode, Request};
use alan_hostfs::{HostDirAccess, HostDirFs};
use alan_kernel::{Access, MountFs};
use alan_llm::MockLlmProvider;
use alan_os_host::{
    AlanOsHost, CATALOG_MOUNT_PATH, HostBootConfig, HostCommandPlane, HostEndpointPaths,
    HostMountAccess, HostOwnerKind, LocalAttachment, OpenSessionRequest, WORKSTATION_GRANT_ID,
    WORKSTATION_MOUNT_PATH, WorkstationConfig, WorkstationReadRootConfig,
};
use alan_service_manager::{
    CatalogFileserversDocument, CatalogReposDocument, CatalogRepositoryEntry,
    CatalogServicesDocument, CatalogSummary, CatalogWorkstreamsDocument, SessionLaunchOptions,
};
use alan_shell::Shell;
use tokio_util::sync::CancellationToken;

fn create_synthetic_workstation_home() -> tempfile::TempDir {
    // Keep synthetic Workstation home outside `/tmp` so Linux Landlock's ambient writable
    // `/tmp` rule cannot mask read-only enforcement on `/mnt/workstation`.
    let parent = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    let dir = tempfile::Builder::new()
        .prefix(".alan-workstation-test-")
        .tempdir_in(parent)
        .unwrap();
    let home = dir.path();

    // Ordinary files and repositories
    std::fs::create_dir_all(home.join("Developer/alpha/.git")).unwrap();
    std::fs::write(
        home.join("Developer/alpha/Cargo.toml"),
        "[package]\nname = \"alpha\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(home.join("Developer/alpha/src")).unwrap();
    std::fs::write(home.join("Developer/alpha/src/lib.rs"), "pub fn ok() {}\n").unwrap();
    std::fs::write(
        home.join("Developer/alpha/.env"),
        "API_SECRET=super-secret\n",
    )
    .unwrap();
    std::fs::write(
        home.join("Developer/alpha/.env.example"),
        "API_SECRET=placeholder\n",
    )
    .unwrap();
    std::fs::write(home.join("Developer/alpha/private.key"), "PRIVATE KEY\n").unwrap();

    std::fs::create_dir_all(home.join("Developer/beta")).unwrap();
    std::fs::write(
        home.join("Developer/beta/package.json"),
        "{\"name\":\"beta\"}\n",
    )
    .unwrap();
    std::fs::write(home.join("Developer/beta/index.js"), "export default 1;\n").unwrap();

    std::fs::create_dir_all(home.join("Developer/library/.git")).unwrap();
    std::fs::write(
        home.join("Developer/library/Cargo.toml"),
        "[package]\nname = \"library\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();

    std::fs::create_dir_all(home.join("Developer/secret-vault/.git")).unwrap();
    std::fs::write(home.join("Developer/secret-vault/secret.txt"), "VAULT\n").unwrap();

    std::fs::create_dir_all(home.join("notes")).unwrap();
    std::fs::write(home.join("notes/journal.md"), "# Today\n").unwrap();

    // Layer 1 structural exclusions
    std::fs::create_dir_all(home.join("Library/Keychains")).unwrap();
    std::fs::write(home.join("Library/Keychains/login.keychain"), "KEYCHAIN").unwrap();
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::write(home.join(".ssh/id_ed25519"), "SSH_PRIVATE_KEY").unwrap();
    std::fs::create_dir_all(home.join(".cargo")).unwrap();
    std::fs::write(home.join(".cargo/credentials.toml"), "CARGO_TOKEN=secret").unwrap();
    std::fs::write(home.join(".cargo/credentials.bak"), "CARGO_BACKUP=secret").unwrap();
    std::fs::write(home.join(".cargo/config.toml"), "[net]\noffline = true\n").unwrap();

    dir
}

fn workstation_boot_config(
    owner_kind: HostOwnerKind,
    config: WorkstationConfig,
    home_dir: &Path,
) -> HostBootConfig {
    HostBootConfig::ephemeral(
        AgentProcessConfig::default(),
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    )
    .with_owner_kind(owner_kind)
    .with_workstation_config_for_home(config, home_dir.to_path_buf())
}

fn assert_no_raw_host_path(text: &str, home_dir: &Path, label: &str) {
    let raw = home_dir.to_string_lossy();
    assert!(
        !text.contains(raw.as_ref()),
        "{label} leaked raw host path `{raw}`: {text}"
    );
    if let Ok(canonical) = std::fs::canonicalize(home_dir) {
        let canon = canonical.to_string_lossy();
        assert!(
            !text.contains(canon.as_ref()),
            "{label} leaked canonical host path `{canon}`: {text}"
        );
    }
}

#[tokio::test]
async fn canonical_workstation_boot_mounts_read_only_root_with_secret_guard_and_memory_writes() {
    let home_dir = create_synthetic_workstation_home();
    let home = home_dir.path();
    let personal_memory_dir = tempfile::tempdir_in("/tmp").unwrap();
    let memory_fs =
        Arc::new(HostDirFs::new(personal_memory_dir.path(), HostDirAccess::ReadWrite).unwrap());
    let manager = workstation_boot_config(HostOwnerKind::Cli, WorkstationConfig::default(), home)
        .with_namespace_mount("/memory", memory_fs, Access::ReadWrite)
        .boot_foreground()
        .await
        .unwrap();

    let root_pid = manager.root_pid();
    let root_live = manager.live_namespace_for_pid(root_pid).await.unwrap();
    let root_transport = InProcessTransport::new(Arc::new(MountFs::from_live_namespace(root_live)));
    let root_shell = Shell::new(root_transport.clone());

    // 1. `/mnt/workstation` is mounted read-only on Personal Root with Layer 1 omitted from readdir.
    let top_entries = root_shell.ls(WORKSTATION_MOUNT_PATH).await.unwrap();
    assert!(top_entries.iter().any(|entry| entry == "Developer"));
    assert!(top_entries.iter().any(|entry| entry == "notes"));
    assert!(top_entries.iter().any(|entry| entry == ".cargo"));
    assert!(!top_entries.iter().any(|entry| entry == "Library"));
    assert!(!top_entries.iter().any(|entry| entry == ".ssh"));

    let cargo_entries = root_shell
        .ls(&format!("{WORKSTATION_MOUNT_PATH}/.cargo"))
        .await
        .unwrap();
    assert!(cargo_entries.iter().any(|entry| entry == "config.toml"));
    assert!(
        !cargo_entries
            .iter()
            .any(|entry| entry.starts_with("credentials"))
    );

    // Layer 1 paths fail closed on walk.
    for forbidden in [
        vec!["mnt", "workstation", "Library"],
        vec!["mnt", "workstation", "Library", "Keychains"],
        vec!["mnt", "workstation", ".ssh", "id_ed25519"],
        vec!["mnt", "workstation", ".cargo", "credentials.toml"],
        vec!["mnt", "workstation", ".cargo", "credentials.bak"],
    ] {
        assert!(
            root_transport
                .call(Request::Walk {
                    fid: Fid::ROOT,
                    newfid: Fid::new(10),
                    names: forbidden.iter().map(|s| (*s).to_string()).collect(),
                })
                .await
                .is_err(),
            "Layer 1 path {forbidden:?} must fail closed"
        );
    }

    // 2. Layer 2 files stay visible in readdir while failing open/read as SecretRedacted.
    let alpha_entries = root_shell
        .ls(&format!("{WORKSTATION_MOUNT_PATH}/Developer/alpha"))
        .await
        .unwrap();
    assert!(alpha_entries.iter().any(|entry| entry == ".env"));
    assert!(alpha_entries.iter().any(|entry| entry == ".env.example"));
    assert!(alpha_entries.iter().any(|entry| entry == "private.key"));

    assert_eq!(
        root_shell
            .cat(&format!(
                "{WORKSTATION_MOUNT_PATH}/Developer/alpha/.env.example"
            ))
            .await
            .unwrap(),
        b"API_SECRET=placeholder\n"
    );
    assert_eq!(
        root_shell
            .cat(&format!("{WORKSTATION_MOUNT_PATH}/notes/journal.md"))
            .await
            .unwrap(),
        b"# Today\n"
    );

    for (fid_id, redacted_filename) in [(20, ".env"), (21, "private.key")] {
        let fid = Fid::new(fid_id);
        root_transport
            .call(Request::Walk {
                fid: Fid::ROOT,
                newfid: fid,
                names: vec![
                    "mnt".into(),
                    "workstation".into(),
                    "Developer".into(),
                    "alpha".into(),
                    redacted_filename.into(),
                ],
            })
            .await
            .unwrap();
        assert_eq!(
            root_transport
                .call(Request::Open {
                    fid,
                    mode: OpenMode::Read,
                })
                .await,
            Err(ErrorCode::SecretRedacted),
            "Layer 2 file {redacted_filename} must fail with SecretRedacted"
        );
        root_transport.call(Request::Clunk { fid }).await.unwrap();
    }

    // 3. Mutations under `/mnt/workstation` fail closed over aP.
    let write_fid = Fid::new(30);
    root_transport
        .call(Request::Walk {
            fid: Fid::ROOT,
            newfid: write_fid,
            names: vec![
                "mnt".into(),
                "workstation".into(),
                "notes".into(),
                "journal.md".into(),
            ],
        })
        .await
        .unwrap();
    assert_eq!(
        root_transport
            .call(Request::Open {
                fid: write_fid,
                mode: OpenMode::Write,
            })
            .await,
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(
        root_transport
            .call(Request::Open {
                fid: write_fid,
                mode: OpenMode::ReadWrite,
            })
            .await,
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(
        root_transport
            .call(Request::Remove { fid: write_fid })
            .await,
        Err(ErrorCode::NoAccess)
    );
    let _ = root_transport.call(Request::Clunk { fid: write_fid }).await;

    let dir_fid = Fid::new(31);
    root_transport
        .call(Request::Walk {
            fid: Fid::ROOT,
            newfid: dir_fid,
            names: vec!["mnt".into(), "workstation".into(), "notes".into()],
        })
        .await
        .unwrap();
    assert_eq!(
        root_transport
            .call(Request::Create {
                fid: dir_fid,
                newfid: Fid::new(32),
                name: "tamper.md".into(),
                kind: FileKind::File,
            })
            .await,
        Err(ErrorCode::NoAccess)
    );
    root_transport
        .call(Request::Clunk { fid: dir_fid })
        .await
        .unwrap();
    assert!(!home.join("notes/tamper.md").exists());

    // 4. Personal Memory (`/memory`) remains writable on Personal Root.
    let mem_dir = Fid::new(40);
    let mem_file = Fid::new(41);
    root_transport
        .call(Request::Walk {
            fid: Fid::ROOT,
            newfid: mem_dir,
            names: vec!["memory".into()],
        })
        .await
        .unwrap();
    root_transport
        .call(Request::Create {
            fid: mem_dir,
            newfid: mem_file,
            name: "personal-note.md".into(),
            kind: FileKind::File,
        })
        .await
        .unwrap();
    root_transport
        .call(Request::Open {
            fid: mem_file,
            mode: OpenMode::Write,
        })
        .await
        .unwrap();
    root_transport
        .call(Request::Write {
            fid: mem_file,
            offset: 0,
            data: b"remember this\n".to_vec(),
        })
        .await
        .unwrap();
    root_transport
        .call(Request::Clunk { fid: mem_file })
        .await
        .unwrap();
    root_transport
        .call(Request::Clunk { fid: mem_dir })
        .await
        .unwrap();
    assert_eq!(
        root_shell.cat("/memory/personal-note.md").await.unwrap(),
        b"remember this\n"
    );
    assert_eq!(
        std::fs::read(personal_memory_dir.path().join("personal-note.md")).unwrap(),
        b"remember this\n"
    );

    // 5. Native Sandbox / OS confinement enforces read-only + Secret Guard on `/mnt/workstation`,
    //    while scratch outside `/mnt/workstation` remains writable.
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let binding = ToolExecutionBinding::awaiting_host_projection(
        PathBuf::from("/"),
        scratch.path().to_path_buf(),
    );
    let reconciled = manager
        .host_mount()
        .reconcile(root_pid.as_u64(), binding)
        .unwrap();
    let adapter = reconciled.adapter().unwrap();
    let sandbox = adapter.sandbox().unwrap();
    assert!(sandbox.is_readable(&home.join("notes/journal.md")));
    assert!(!sandbox.is_writable(&home.join("notes/journal.md")));
    assert!(
        sandbox
            .write(&home.join("notes/blocked.md"), b"no")
            .await
            .is_err()
    );
    assert!(
        sandbox
            .read(&home.join("Developer/alpha/.env"))
            .await
            .unwrap_err()
            .to_string()
            .contains("secret-redacted")
    );
    assert!(
        sandbox
            .read(&home.join("Library/Keychains/login.keychain"))
            .await
            .is_err()
    );
    assert!(sandbox.read(&home.join(".ssh/id_ed25519")).await.is_err());

    // Live OS-sandboxed shell execution inside `/mnt/workstation/notes` reads ordinary files
    // cleanly while rejecting writes and Secret Guard reads fail-closed.
    let (shell_cwd, shell_sandbox) = adapter
        .shell_execution_at(Path::new("/"), Path::new("/mnt/workstation/notes"))
        .unwrap();
    let read_res = shell_sandbox
        .exec_with_timeout_and_capability(
            "cat journal.md",
            &shell_cwd,
            None,
            Some(ToolCapability::Read),
        )
        .await
        .unwrap();
    assert_eq!(read_res.exit_code, 0);
    assert_eq!(read_res.stdout, "# Today\n");

    for write_cmd in [
        "touch blocked-by-os.txt",
        "echo blocked > blocked-by-os.txt",
    ] {
        let write_attempt = shell_sandbox
            .exec_with_timeout_and_capability(
                write_cmd,
                &shell_cwd,
                None,
                Some(ToolCapability::Read),
            )
            .await;
        assert!(
            write_attempt.is_err() || write_attempt.as_ref().is_ok_and(|res| res.exit_code != 0),
            "OS sandbox must block `{write_cmd}` under /mnt/workstation: {write_attempt:?}"
        );
        assert!(!home.join("notes/blocked-by-os.txt").exists());
    }

    for blocked_cmd in [
        "cat ../Library/Keychains/login.keychain",
        "cat ../.ssh/id_ed25519",
        "cat ../Developer/alpha/.env",
    ] {
        let attempt = shell_sandbox
            .exec_with_timeout_and_capability(
                blocked_cmd,
                &shell_cwd,
                None,
                Some(ToolCapability::Read),
            )
            .await;
        assert!(
            attempt.is_err() || attempt.as_ref().is_ok_and(|res| res.exit_code != 0),
            "OS sandbox must block `{blocked_cmd}`: {attempt:?}"
        );
    }

    // Scratch ($TMPDIR + reconciled scratch_dir) stays writable inside OS confinement while
    // `/mnt/workstation` stays read-only.
    let scratch_write = shell_sandbox
        .exec_with_timeout_and_capability("mktemp", &shell_cwd, None, Some(ToolCapability::Read))
        .await
        .unwrap();
    assert_eq!(
        scratch_write.exit_code, 0,
        "stderr: {}",
        scratch_write.stderr
    );
    let created_scratch_file = PathBuf::from(scratch_write.stdout.trim());
    assert!(
        created_scratch_file.is_file(),
        "mktemp inside OS sandbox must create a scratch file: {}",
        created_scratch_file.display()
    );
    let _ = std::fs::remove_file(&created_scratch_file);
    assert_eq!(reconciled.scratch_dir, scratch.path());
    std::fs::write(reconciled.scratch_dir.join("note.txt"), "scratch ok\n").unwrap();
    assert_eq!(
        std::fs::read_to_string(reconciled.scratch_dir.join("note.txt")).unwrap(),
        "scratch ok\n"
    );

    // 6. Grant record never leaks raw Host OS paths.
    let grant_record_bytes = root_shell
        .cat(&format!(
            "/mnt/host-mount/grants/{WORKSTATION_GRANT_ID}/record"
        ))
        .await
        .unwrap();
    let grant_record_text = String::from_utf8(grant_record_bytes).unwrap();
    assert_no_raw_host_path(&grant_record_text, home, "workstation grant record");
    assert!(grant_record_text.contains("\"/mnt/workstation\""));
    assert!(grant_record_text.contains("\"read_only\""));

    // 7. An explicit nested ReadWrite project grant inside `$HOME` coexists cleanly without
    //    making sibling workstation paths writable.
    let req_id = manager
        .host_mount()
        .request_project_mount(root_pid, HostMountAccess::ReadWrite)
        .unwrap();
    alan_os_host::host_mounts::approve_host_mount(
        &manager.host_mount(),
        &req_id,
        &home.join("Developer/alpha"),
        "explicit-test",
        "local-user",
    )
    .unwrap();
    let combined = manager
        .host_mount()
        .reconcile(
            root_pid.as_u64(),
            ToolExecutionBinding::awaiting_host_projection(
                PathBuf::from("/"),
                scratch.path().to_path_buf(),
            ),
        )
        .unwrap();
    let combined_sandbox = combined.adapter().unwrap().sandbox().unwrap();
    assert!(combined_sandbox.is_writable(&home.join("Developer/alpha/src/lib.rs")));
    assert!(!combined_sandbox.is_writable(&home.join("Developer/beta/index.js")));
    assert!(!combined_sandbox.is_writable(&home.join("notes/journal.md")));

    manager.shutdown().await.unwrap();
}

#[tokio::test]
async fn workstation_read_root_supports_narrowing_extra_denylist_and_disabling() {
    let home_dir = create_synthetic_workstation_home();
    let home = home_dir.path();

    // Narrow to `~/Developer` and add `secret-vault` to `extra_denylist`.
    let narrowed_cfg = WorkstationConfig {
        read_root: WorkstationReadRootConfig {
            enabled: true,
            path: Some(PathBuf::from("~/Developer")),
            allowed_subpaths: Vec::new(),
            extra_denylist: vec![PathBuf::from("secret-vault")],
        },
    };
    let narrowed_manager = workstation_boot_config(HostOwnerKind::Headless, narrowed_cfg, home)
        .boot_foreground()
        .await
        .unwrap();
    let root_ns = narrowed_manager
        .live_namespace_for_pid(narrowed_manager.root_pid())
        .await
        .unwrap();
    let root_shell = Shell::new(InProcessTransport::new(Arc::new(
        MountFs::from_live_namespace(root_ns),
    )));

    let entries = root_shell.ls(WORKSTATION_MOUNT_PATH).await.unwrap();
    assert!(entries.iter().any(|entry| entry == "alpha"));
    assert!(entries.iter().any(|entry| entry == "beta"));
    assert!(entries.iter().any(|entry| entry == "library"));
    assert!(!entries.iter().any(|entry| entry == "notes"));
    assert!(!entries.iter().any(|entry| entry == "secret-vault"));

    let repos_bytes = root_shell
        .cat(&format!("{CATALOG_MOUNT_PATH}/repos.json"))
        .await
        .unwrap();
    let repos_text = String::from_utf8(repos_bytes.clone()).unwrap();
    assert_no_raw_host_path(&repos_text, home, "narrowed /mnt/catalog/repos.json");
    let repos_doc: CatalogReposDocument = serde_json::from_slice(&repos_bytes).unwrap();
    assert!(repos_doc.workstation_read_root.active);
    let ids: Vec<&str> = repos_doc
        .repositories
        .iter()
        .map(|repo| repo.id.as_str())
        .collect();
    assert_eq!(ids, vec!["alpha", "beta", "library"]);
    let narrowed_catalog = narrowed_manager.catalog();
    let resolved_library = narrowed_catalog
        .resolve_workstation_target("/mnt/catalog/repos/library")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        resolved_library.workstation_path,
        "/mnt/workstation/library"
    );
    assert_eq!(
        narrowed_catalog
            .resolve_workstation_target("/mnt/workstation/library")
            .await
            .unwrap()
            .unwrap()
            .relative_path,
        vec!["library"]
    );
    assert_eq!(
        narrowed_catalog
            .resolve_workstation_target("/mnt/workstation/secret-vault")
            .await,
        Err(ErrorCode::NoAccess)
    );
    narrowed_manager.shutdown().await.unwrap();

    // Disable `/mnt/workstation` completely.
    let disabled_manager =
        workstation_boot_config(HostOwnerKind::Cli, WorkstationConfig::disabled(), home)
            .boot_foreground()
            .await
            .unwrap();
    let disabled_root_ns = disabled_manager
        .live_namespace_for_pid(disabled_manager.root_pid())
        .await
        .unwrap();
    let disabled_shell = Shell::new(InProcessTransport::new(Arc::new(
        MountFs::from_live_namespace(disabled_root_ns),
    )));
    assert!(disabled_shell.ls(WORKSTATION_MOUNT_PATH).await.is_err());
    let repos_doc: CatalogReposDocument = serde_json::from_slice(
        &disabled_shell
            .cat(&format!("{CATALOG_MOUNT_PATH}/repos.json"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(!repos_doc.workstation_read_root.active);
    assert!(repos_doc.repositories.is_empty());
    disabled_manager.shutdown().await.unwrap();
}

#[tokio::test]
async fn isolated_ephemeral_and_sandboxed_workstreams_keep_host_files_invisible_by_default() {
    let home_dir = create_synthetic_workstation_home();
    let home = home_dir.path();

    // 1. `--isolated` (`HostOwnerKind::Isolated`) keeps Host files invisible.
    let isolated =
        workstation_boot_config(HostOwnerKind::Isolated, WorkstationConfig::default(), home)
            .boot_foreground()
            .await
            .unwrap();
    let isolated_root = isolated
        .live_namespace_for_pid(isolated.root_pid())
        .await
        .unwrap();
    let isolated_shell = Shell::new(InProcessTransport::new(Arc::new(
        MountFs::from_live_namespace(isolated_root),
    )));
    assert!(isolated_shell.ls(WORKSTATION_MOUNT_PATH).await.is_err());
    assert!(isolated.host_mount().active_workstation_export().is_none());
    isolated.shutdown().await.unwrap();

    // 2. `--ephemeral` (`ephemeral_rollout = true`) keeps Host files invisible.
    let ephemeral = workstation_boot_config(HostOwnerKind::Cli, WorkstationConfig::default(), home)
        .with_ephemeral_rollout(true)
        .boot_foreground()
        .await
        .unwrap();
    let ephemeral_root = ephemeral
        .live_namespace_for_pid(ephemeral.root_pid())
        .await
        .unwrap();
    let ephemeral_shell = Shell::new(InProcessTransport::new(Arc::new(
        MountFs::from_live_namespace(ephemeral_root),
    )));
    assert!(ephemeral_shell.ls(WORKSTATION_MOUNT_PATH).await.is_err());
    assert!(ephemeral.host_mount().active_workstation_export().is_none());
    ephemeral.shutdown().await.unwrap();

    // 3. Default test `HostBootConfig::ephemeral` keeps Host files invisible.
    let test_ephemeral = HostBootConfig::ephemeral(
        AgentProcessConfig::default(),
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    )
    .boot_foreground()
    .await
    .unwrap();
    let test_root = test_ephemeral
        .live_namespace_for_pid(test_ephemeral.root_pid())
        .await
        .unwrap();
    let test_shell = Shell::new(InProcessTransport::new(Arc::new(
        MountFs::from_live_namespace(test_root),
    )));
    assert!(test_shell.ls(WORKSTATION_MOUNT_PATH).await.is_err());
    test_ephemeral.shutdown().await.unwrap();

    // 4. On a canonical Workstation Host, Sandboxed Workstreams (opened session + child session)
    //    do NOT inherit `/mnt/workstation`, while CAN read `/mnt/catalog` read-only.
    let canonical = workstation_boot_config(HostOwnerKind::Cli, WorkstationConfig::default(), home)
        .boot_foreground()
        .await
        .unwrap();
    let ws = canonical
        .open_session(SessionLaunchOptions::default())
        .await
        .unwrap();
    let child_ws = canonical
        .spawn_child_session(canonical.root_pid(), SessionLaunchOptions::default())
        .await
        .unwrap();

    for (label, pid) in [
        ("opened_workstream", ws.pid),
        ("child_workstream", child_ws.pid),
    ] {
        let ns = canonical.live_namespace_for_pid(pid).await.unwrap();
        let shell = Shell::new(InProcessTransport::new(Arc::new(
            MountFs::from_live_namespace(ns),
        )));
        assert!(
            shell.ls(WORKSTATION_MOUNT_PATH).await.is_err(),
            "{label} must not see /mnt/workstation by default"
        );
        assert!(
            canonical
                .host_mount()
                .active_mounts_for_process(pid)
                .is_empty(),
            "{label} must have no ambient host mounts"
        );
        // Sandboxed Workstream can still discover sibling repos through read-only `/mnt/catalog`.
        let repos_bytes = shell
            .cat(&format!("{CATALOG_MOUNT_PATH}/repos.json"))
            .await
            .unwrap();
        let repos_text = String::from_utf8(repos_bytes.clone()).unwrap();
        assert_no_raw_host_path(&repos_text, home, label);
        let repos_doc: CatalogReposDocument = serde_json::from_slice(&repos_bytes).unwrap();
        assert!(
            repos_doc
                .repositories
                .iter()
                .any(|repo| repo.id == "developer-alpha")
        );
    }

    ws.close().await.unwrap();
    child_ws.close().await.unwrap();
    canonical.shutdown().await.unwrap();
}

#[tokio::test]
async fn catalog_exposes_logical_metadata_without_raw_paths_and_resolves_targets() {
    let home_dir = create_synthetic_workstation_home();
    let home = home_dir.path();
    let run_dir = tempfile::tempdir_in("/tmp").unwrap();
    let paths = HostEndpointPaths::from_endpoint_dir(&run_dir.path().join("run")).unwrap();

    let boot = workstation_boot_config(HostOwnerKind::Cli, WorkstationConfig::default(), home)
        .with_namespace_mount(
            "/mnt/demo-app",
            Arc::new(alan_ap::reference::MemFs::with_read_only_file(
                "hello",
                b"ok\n".to_vec(),
            )),
            Access::ReadOnly,
        );
    let host = AlanOsHost::boot(boot, paths.clone()).await.unwrap();
    let catalog_service = host.catalog_service();
    let root_pid = host.root_pid().as_u64();

    let shutdown = CancellationToken::new();
    let shutdown_req = shutdown.clone();
    let server =
        tokio::spawn(async move { host.serve_until(shutdown_req.cancelled_owned()).await });

    let command_plane = HostCommandPlane::new(paths.clone());
    let workstream = command_plane
        .open_session(OpenSessionRequest::default())
        .await
        .unwrap();

    let attachment = LocalAttachment::new(paths.clone()).connect().await.unwrap();
    let shell = Shell::new(attachment.root.clone());

    // Read every `/mnt/catalog` document over `aP` and verify zero raw Host paths.
    let summary_bytes = shell
        .cat(&format!("{CATALOG_MOUNT_PATH}/summary.json"))
        .await
        .unwrap();
    let summary_text = String::from_utf8(summary_bytes.clone()).unwrap();
    assert_no_raw_host_path(&summary_text, home, "/mnt/catalog/summary.json");
    let summary: CatalogSummary = serde_json::from_slice(&summary_bytes).unwrap();
    assert!(summary.workstation_read_root.active);
    assert!(
        summary
            .repositories
            .iter()
            .any(|repo| repo.id == "developer-alpha"
                && repo.workstation_path == "/mnt/workstation/Developer/alpha"
                && repo.markers.contains(&"cargo".to_string())
                && repo.markers.contains(&"git".to_string()))
    );
    assert!(
        summary
            .repositories
            .iter()
            .any(|repo| repo.id == "developer-beta"
                && repo.workstation_path == "/mnt/workstation/Developer/beta")
    );

    let single_repo: CatalogRepositoryEntry = serde_json::from_slice(
        &shell
            .cat(&format!("{CATALOG_MOUNT_PATH}/repos/developer-alpha"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        single_repo.catalog_path,
        "/mnt/catalog/repos/developer-alpha"
    );

    let fileservers_bytes = shell
        .cat(&format!("{CATALOG_MOUNT_PATH}/fileservers.json"))
        .await
        .unwrap();
    assert_no_raw_host_path(
        &String::from_utf8(fileservers_bytes.clone()).unwrap(),
        home,
        "/mnt/catalog/fileservers.json",
    );
    let fileservers_doc: CatalogFileserversDocument =
        serde_json::from_slice(&fileservers_bytes).unwrap();
    assert!(
        fileservers_doc
            .fileservers
            .iter()
            .any(|entry| entry.mount_path == "/mnt/catalog")
    );
    assert!(
        fileservers_doc
            .fileservers
            .iter()
            .any(|entry| entry.mount_path == "/mnt/demo-app")
    );

    let services_bytes = shell
        .cat(&format!("{CATALOG_MOUNT_PATH}/services.json"))
        .await
        .unwrap();
    assert_no_raw_host_path(
        &String::from_utf8(services_bytes.clone()).unwrap(),
        home,
        "/mnt/catalog/services.json",
    );
    let services_doc: CatalogServicesDocument = serde_json::from_slice(&services_bytes).unwrap();
    assert!(
        services_doc
            .boot_units
            .iter()
            .any(|unit| unit.name == "root-agent")
    );
    assert!(!services_doc.installed_packages.is_empty());

    let workstreams_bytes = shell
        .cat(&format!("{CATALOG_MOUNT_PATH}/workstreams.json"))
        .await
        .unwrap();
    assert_no_raw_host_path(
        &String::from_utf8(workstreams_bytes.clone()).unwrap(),
        home,
        "/mnt/catalog/workstreams.json",
    );
    let workstreams_doc: CatalogWorkstreamsDocument =
        serde_json::from_slice(&workstreams_bytes).unwrap();
    let root_ws = workstreams_doc
        .workstreams
        .iter()
        .find(|entry| entry.pid == root_pid)
        .expect("Personal Root present in /mnt/catalog/workstreams.json");
    assert!(root_ws.is_root);
    assert!(
        root_ws
            .mounts
            .iter()
            .any(|mount| mount == WORKSTATION_MOUNT_PATH)
    );
    let opened_ws = workstreams_doc
        .workstreams
        .iter()
        .find(|entry| entry.pid == workstream.pid)
        .expect("opened Workstream present in /mnt/catalog/workstreams.json");
    assert!(!opened_ws.is_root);
    assert!(opened_ws.mounts.is_empty());

    // PR A3 target resolution translates logical catalog paths cleanly and fails closed on Layer 1.
    let resolved = catalog_service
        .resolve_workstation_target("/mnt/catalog/repos/developer-alpha/src")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        resolved.workstation_path,
        "/mnt/workstation/Developer/alpha/src"
    );
    assert_eq!(resolved.relative_path, vec!["Developer", "alpha", "src"]);
    assert_eq!(resolved.catalog_repo_id.as_deref(), Some("developer-alpha"));
    assert_eq!(
        catalog_service
            .resolve_workstation_target("/mnt/workstation/Library/Keychains")
            .await,
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(
        catalog_service
            .resolve_workstation_target("/mnt/workstation/.ssh/id_ed25519")
            .await,
        Err(ErrorCode::NoAccess)
    );

    // `/mnt/catalog` rejects writes fail-closed.
    assert!(
        shell
            .write(&format!("{CATALOG_MOUNT_PATH}/summary.json"), b"tamper")
            .await
            .is_err()
    );

    // Revoking `workstation` grant immediately disables catalog repository listing and resolution.
    command_plane
        .revoke_host_mount(WORKSTATION_GRANT_ID)
        .await
        .unwrap();
    let repos_after: CatalogReposDocument = serde_json::from_slice(
        &shell
            .cat(&format!("{CATALOG_MOUNT_PATH}/repos.json"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(!repos_after.workstation_read_root.active);
    assert!(repos_after.repositories.is_empty());
    assert_eq!(
        catalog_service
            .resolve_workstation_target("/mnt/catalog/repos/developer-alpha")
            .await,
        Ok(None)
    );

    command_plane.close_session(workstream.pid).await.unwrap();
    shutdown.cancel();
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn workstation_read_root_reprojects_on_root_reset_and_respects_explicit_revocation() {
    let home_dir = create_synthetic_workstation_home();
    let home = home_dir.path();
    let manager = workstation_boot_config(HostOwnerKind::Cli, WorkstationConfig::default(), home)
        .boot_foreground()
        .await
        .unwrap();

    // Reset Root -> replacement Root PID still receives `/mnt/workstation` read-only.
    let new_root_pid = manager
        .reset_session(SessionLaunchOptions::default())
        .await
        .unwrap();
    let new_root_ns = manager.live_namespace_for_pid(new_root_pid).await.unwrap();
    let shell = Shell::new(InProcessTransport::new(Arc::new(
        MountFs::from_live_namespace(new_root_ns),
    )));
    assert_eq!(
        shell
            .cat(&format!("{WORKSTATION_MOUNT_PATH}/notes/journal.md"))
            .await
            .unwrap(),
        b"# Today\n"
    );

    // Explicit user revocation persists across a subsequent Root reset.
    manager
        .host_mount()
        .revoke(WORKSTATION_GRANT_ID, "local-user")
        .unwrap();
    let post_revoke_pid = manager
        .reset_session(SessionLaunchOptions::default())
        .await
        .unwrap();
    let post_revoke_ns = manager
        .live_namespace_for_pid(post_revoke_pid)
        .await
        .unwrap();
    let post_revoke_shell = Shell::new(InProcessTransport::new(Arc::new(
        MountFs::from_live_namespace(post_revoke_ns),
    )));
    assert!(post_revoke_shell.ls(WORKSTATION_MOUNT_PATH).await.is_err());

    manager.shutdown().await.unwrap();
}
