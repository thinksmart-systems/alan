//! End-to-end integration tests for multi-root allowlisted `/mnt/workstation` mounts
//! (OpenSpec task 2.3):
//! - Default Alan OS multi-root allowlist (`allowed_subpaths = ["Projects", "Documents", "Notes"]`)
//!   over live `AlanOsHost` boot, `aP` `/mnt/workstation`, `/mnt/catalog`, and native OS Sandbox
//! - Missing allowlisted subdirectories (`Notes`) handled cleanly without breaking boot
//! - Layer 1 exclusions and Layer 2 `.env` / `*.key` redaction enforced inside allowlisted subtrees
//! - Non-allowlisted siblings (`Downloads`, `secret.txt`, `.ssh`) hidden from `readdir`, denied on
//!   `walk`/`open`/`stat`, omitted from `/mnt/catalog`, denied for JIT leases, and absent from
//!   `SandboxSpec.readable_roots`
//! - Expanding `/mnt/workstation` to `$HOME` (`allowed_subpaths = []`, `path = None`) preserves
//!   full Linux Layer 1 Secret Guard exclusions across both `aP` and OS Sandbox.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, reason = "integration test fixtures fail fast")
)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use alan_agent_engine::tools::{ToolExecutionAuthority, ToolExecutionBinding};
use alan_agent_engine::{AgentProcessConfig, LlmClient, ToolRegistry};
use alan_ap::{ErrorCode, Fid, InProcessTransport, OpenMode, Request};
use alan_kernel::MountFs;
use alan_llm::MockLlmProvider;
use alan_os_host::{
    CATALOG_MOUNT_PATH, HostBootConfig, HostOwnerKind, WORKSTATION_MOUNT_PATH, WorkstationConfig,
};
use alan_service_manager::CatalogReposDocument;
use alan_shell::Shell;

fn create_synthetic_allowlist_home() -> tempfile::TempDir {
    // Keep synthetic home outside `/tmp` so Linux Landlock's ambient writable `/tmp` rule
    // cannot mask read-only enforcement on `/mnt/workstation`.
    let parent = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    let dir = tempfile::Builder::new()
        .prefix(".alan-allowlist-e2e-")
        .tempdir_in(parent)
        .unwrap();
    let home = dir.path();

    // Dotfiles `.git` directly in `$HOME` must not mask repos inside allowlisted `Projects/`.
    std::fs::create_dir_all(home.join(".git")).unwrap();

    // Allowlisted `Projects` + `Documents` (intentionally omit `Notes` to verify missing handling).
    std::fs::create_dir_all(home.join("Projects/alan/.git")).unwrap();
    std::fs::write(
        home.join("Projects/alan/Cargo.toml"),
        "[package]\nname = \"alan\"\n",
    )
    .unwrap();
    std::fs::write(home.join("Projects/alan/lib.rs"), "pub fn alan() {}\n").unwrap();
    std::fs::write(home.join("Projects/alan/.env"), "TOKEN=top-secret\n").unwrap();
    std::fs::write(home.join("Projects/alan/cert.key"), "PRIVATE KEY\n").unwrap();

    std::fs::create_dir_all(home.join("Documents/specs")).unwrap();
    std::fs::write(home.join("Documents/specs/design.md"), "# Alan OS\n").unwrap();

    // Non-allowlisted siblings and Linux/macOS Layer 1 secret directories.
    std::fs::create_dir_all(home.join("Downloads/unlisted-repo/.git")).unwrap();
    std::fs::write(home.join("Downloads/unlisted-repo/Cargo.toml"), "").unwrap();
    std::fs::write(home.join("Downloads/bank.pdf"), "private statement\n").unwrap();
    std::fs::create_dir_all(home.join("Misc/other-repo/.git")).unwrap();
    std::fs::write(home.join("Misc/other-repo/package.json"), "{}").unwrap();
    std::fs::write(home.join("secret.txt"), "home root secret\n").unwrap();

    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::write(home.join(".ssh/id_ed25519"), "SSH KEY\n").unwrap();
    std::fs::create_dir_all(home.join(".gnupg")).unwrap();
    std::fs::write(home.join(".gnupg/secring.gpg"), "GPG KEY\n").unwrap();
    std::fs::create_dir_all(home.join(".config/gh")).unwrap();
    std::fs::write(home.join(".config/gh/hosts.yml"), "oauth_token: gh\n").unwrap();
    std::fs::create_dir_all(home.join(".local/share/keyrings")).unwrap();
    std::fs::write(
        home.join(".local/share/keyrings/login.keyring"),
        "KEYRING\n",
    )
    .unwrap();
    std::fs::create_dir_all(home.join("Library/Keychains")).unwrap();
    std::fs::write(
        home.join("Library/Keychains/login.keychain-db"),
        "KEYCHAIN\n",
    )
    .unwrap();

    dir
}

fn boot_config(config: WorkstationConfig, home: &Path) -> HostBootConfig {
    HostBootConfig::ephemeral(
        AgentProcessConfig::default(),
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    )
    .with_owner_kind(HostOwnerKind::Headless)
    .with_workstation_config_for_home(config, home.to_path_buf())
}

#[tokio::test]
async fn allowlisted_workstation_enforces_ap_catalog_and_sandbox_parity() {
    let home_dir = create_synthetic_allowlist_home();
    let home = std::fs::canonicalize(home_dir.path()).unwrap();

    let manager = boot_config(
        WorkstationConfig::allowlisted(["Projects", "Documents", "Notes"]),
        &home,
    )
    .boot_foreground()
    .await
    .unwrap();

    let root_pid = manager.root_pid();
    let root_ns = manager.live_namespace_for_pid(root_pid).await.unwrap();
    let transport = InProcessTransport::new(Arc::new(MountFs::from_live_namespace(root_ns)));
    let shell = Shell::new(transport.clone());

    // 1. `/mnt/workstation` readdir exposes ONLY existing allowlisted roots.
    let top = shell.ls(WORKSTATION_MOUNT_PATH).await.unwrap();
    assert_eq!(top, vec!["Documents".to_string(), "Projects".to_string()]);

    // 2. Reading files inside allowlisted subtrees succeeds; Layer 2 stays SecretRedacted.
    assert_eq!(
        shell
            .cat(&format!("{WORKSTATION_MOUNT_PATH}/Projects/alan/lib.rs"))
            .await
            .unwrap(),
        b"pub fn alan() {}\n"
    );
    assert_eq!(
        shell
            .cat(&format!(
                "{WORKSTATION_MOUNT_PATH}/Documents/specs/design.md"
            ))
            .await
            .unwrap(),
        b"# Alan OS\n"
    );
    for redacted_filename in [".env", "cert.key"] {
        transport
            .call(Request::Walk {
                fid: Fid::ROOT,
                newfid: Fid::new(10),
                names: vec![
                    "mnt".into(),
                    "workstation".into(),
                    "Projects".into(),
                    "alan".into(),
                    redacted_filename.into(),
                ],
            })
            .await
            .unwrap();
        assert_eq!(
            transport
                .call(Request::Open {
                    fid: Fid::new(10),
                    mode: OpenMode::Read,
                })
                .await,
            Err(ErrorCode::SecretRedacted)
        );
        transport
            .call(Request::Clunk { fid: Fid::new(10) })
            .await
            .unwrap();
    }

    // 3. Non-allowlisted siblings and Layer 1 directories fail closed on both MountFs and direct HostDirFs (NoAccess).
    let (_grant, direct_ws_export) = manager.host_mount().active_workstation_export().unwrap();
    let direct_tree = direct_ws_export.file_tree();
    for blocked in [
        vec!["Downloads"],
        vec!["Downloads", "bank.pdf"],
        vec!["Misc"],
        vec!["secret.txt"],
        vec![".ssh"],
        vec![".ssh", "id_ed25519"],
        vec![".config", "gh"],
        vec![".local", "share", "keyrings"],
    ] {
        let rel_names: Vec<String> = blocked.iter().map(|seg| (*seg).to_string()).collect();
        assert_eq!(
            direct_tree
                .call(Request::Walk {
                    fid: Fid::ROOT,
                    newfid: Fid::new(11),
                    names: rel_names.clone(),
                })
                .await,
            Err(ErrorCode::NoAccess),
            "{blocked:?} must return NoAccess on direct /mnt/workstation HostDirFs"
        );
        let mut names = vec!["mnt".to_string(), "workstation".to_string()];
        names.extend(rel_names);
        assert!(
            transport
                .call(Request::Walk {
                    fid: Fid::ROOT,
                    newfid: Fid::new(11),
                    names,
                })
                .await
                .is_err(),
            "{blocked:?} must fail closed on /mnt/workstation namespace"
        );
    }

    // 4. `/mnt/catalog/repos.json` discovers ONLY allowlisted repos and reports non-default-home.
    let repos_bytes = shell
        .cat(&format!("{CATALOG_MOUNT_PATH}/repos.json"))
        .await
        .unwrap();
    let repos_doc: CatalogReposDocument = serde_json::from_slice(&repos_bytes).unwrap();
    assert!(repos_doc.workstation_read_root.active);
    let (_grant, ws_export) = manager.host_mount().active_workstation_export().unwrap();
    assert!(!ws_export.is_default_home_workstation_root());
    let discovered_paths: Vec<String> = repos_doc
        .repositories
        .iter()
        .map(|repo| repo.workstation_path.clone())
        .collect();
    assert_eq!(discovered_paths, vec!["/mnt/workstation/Projects/alan"]);

    // 5. Native OS Sandbox projects ONLY existing allowlisted subtrees, never raw `$HOME`.
    let reconciled = manager
        .host_mount()
        .reconcile(
            root_pid.as_u64(),
            ToolExecutionBinding::awaiting_host_projection(
                PathBuf::from("/"),
                PathBuf::from("/tmp/alan-allowlist-e2e-scratch"),
            ),
        )
        .unwrap();
    let adapter = reconciled.adapter().unwrap();
    let sandbox = adapter.sandbox().unwrap();
    assert!(!sandbox.spec().readable_roots.contains(&home));
    assert!(sandbox.is_readable(&home.join("Projects/alan/lib.rs")));
    assert!(sandbox.is_readable(&home.join("Documents/specs/design.md")));
    assert_eq!(
        sandbox
            .read(&home.join("Projects/alan/lib.rs"))
            .await
            .unwrap(),
        b"pub fn alan() {}\n"
    );
    assert_eq!(
        sandbox
            .read(&home.join("Documents/specs/design.md"))
            .await
            .unwrap(),
        b"# Alan OS\n"
    );
    assert!(
        sandbox
            .read(&home.join("Projects/alan/.env"))
            .await
            .is_err()
    );
    assert!(
        sandbox
            .read(&home.join("Projects/alan/cert.key"))
            .await
            .is_err()
    );
    assert!(!sandbox.is_readable(&home.join("Downloads/bank.pdf")));
    assert!(
        sandbox
            .read(&home.join("Downloads/bank.pdf"))
            .await
            .is_err()
    );
    assert!(!sandbox.is_readable(&home.join("secret.txt")));
    assert!(sandbox.read(&home.join("secret.txt")).await.is_err());
    assert!(!sandbox.is_readable(&home.join(".ssh/id_ed25519")));
    assert!(sandbox.read(&home.join(".ssh/id_ed25519")).await.is_err());

    manager.shutdown().await.unwrap();
}

#[tokio::test]
async fn expanding_workstation_to_home_preserves_full_linux_layer1_secret_guard() {
    let home_dir = create_synthetic_allowlist_home();
    let home = std::fs::canonicalize(home_dir.path()).unwrap();

    // Expanding `/mnt/workstation` to `$HOME` (`allowed_subpaths = []`, `path = None`).
    let manager = boot_config(WorkstationConfig::default(), &home)
        .boot_foreground()
        .await
        .unwrap();

    let root_pid = manager.root_pid();
    let root_ns = manager.live_namespace_for_pid(root_pid).await.unwrap();
    let transport = InProcessTransport::new(Arc::new(MountFs::from_live_namespace(root_ns)));
    let shell = Shell::new(transport.clone());

    // Normal sibling directories become readable when expanded to `$HOME`.
    let top = shell.ls(WORKSTATION_MOUNT_PATH).await.unwrap();
    assert!(top.iter().any(|entry| entry == "Projects"));
    assert!(top.iter().any(|entry| entry == "Downloads"));
    assert!(!top.iter().any(|entry| entry == ".ssh"));
    assert!(!top.iter().any(|entry| entry == ".gnupg"));
    assert!(!top.iter().any(|entry| entry == "Library"));

    // Full Linux Layer 1 Secret Guard exclusions stay enforced on both `aP` and OS Sandbox.
    let reconciled = manager
        .host_mount()
        .reconcile(
            root_pid.as_u64(),
            ToolExecutionBinding::awaiting_host_projection(
                PathBuf::from("/"),
                PathBuf::from("/tmp/alan-expand-home-e2e-scratch"),
            ),
        )
        .unwrap();
    let sandbox = reconciled.adapter().unwrap().sandbox().unwrap();

    let (_grant, direct_ws_export) = manager.host_mount().active_workstation_export().unwrap();
    let direct_tree = direct_ws_export.file_tree();
    for layer1_rel in [
        vec![".ssh", "id_ed25519"],
        vec![".gnupg", "secring.gpg"],
        vec![".config", "gh", "hosts.yml"],
        vec![".local", "share", "keyrings", "login.keyring"],
        vec!["Library", "Keychains", "login.keychain-db"],
    ] {
        let rel_names: Vec<String> = layer1_rel.iter().map(|seg| (*seg).to_string()).collect();
        assert_eq!(
            direct_tree
                .call(Request::Walk {
                    fid: Fid::ROOT,
                    newfid: Fid::new(20),
                    names: rel_names.clone(),
                })
                .await,
            Err(ErrorCode::NoAccess),
            "Layer 1 path {layer1_rel:?} must return NoAccess on expanded $HOME HostDirFs"
        );
        let mut ap_names = vec!["mnt".to_string(), "workstation".to_string()];
        ap_names.extend(rel_names);
        assert!(
            transport
                .call(Request::Walk {
                    fid: Fid::ROOT,
                    newfid: Fid::new(20),
                    names: ap_names,
                })
                .await
                .is_err(),
            "Layer 1 path {layer1_rel:?} must fail closed on expanded $HOME namespace"
        );

        let mut host_target = home.clone();
        for seg in &layer1_rel {
            host_target.push(seg);
        }
        assert!(
            sandbox.read(&host_target).await.is_err(),
            "Layer 1 path {} must stay blocked in OS Sandbox on expanded $HOME",
            host_target.display()
        );
    }

    // Verify Seatbelt/Landlock `read_denylist` carries the full Linux + macOS Layer 1 entries.
    for expected_deny in [
        home.join(".ssh"),
        home.join(".gnupg"),
        home.join(".config/gh"),
        home.join(".local/share/keyrings"),
        home.join("Library"),
    ] {
        assert!(
            sandbox.spec().read_denylist.contains(&expected_deny),
            "expanded $HOME SandboxSpec.read_denylist missing {}",
            expected_deny.display()
        );
    }

    assert_eq!(
        sandbox
            .read(&home.join("Downloads/bank.pdf"))
            .await
            .unwrap(),
        b"private statement\n"
    );
    assert!(
        sandbox
            .write(&home.join("Downloads/bank.pdf"), b"tampered")
            .await
            .is_err()
    );
    assert!(!sandbox.is_writable(&home.join("Downloads/bank.pdf")));

    manager.shutdown().await.unwrap();
}
