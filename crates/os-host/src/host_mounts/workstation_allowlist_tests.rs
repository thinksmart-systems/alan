use std::path::{Path, PathBuf};
use std::sync::Arc;

use alan_agent_engine::tools::{ToolExecutionAuthority, ToolExecutionBinding};
use alan_ap::{ErrorCode, Fid, InProcessTransport, OpenMode, Request};
use alan_hostfs::{HostDirAccess, HostDirFs};
use alan_kernel::{LiveNamespace, Namespace, Pid};
use alan_service_manager::{HostMountAccess, HostMountService};

use crate::host_mounts::workstation::{
    WorkstationConfig, WorkstationReadRootConfig, export_workstation_read_root,
    resolve_workstation_read_root,
};
use crate::host_mounts::{NativeHostMountExportAdapter, approve_host_mount};
use crate::workstation_vm::{WorkstationHostMountExportAdapter, WorkstationMountExport};

fn create_test_home() -> (tempfile::TempDir, PathBuf) {
    // Keep synthetic home outside `/tmp` so Linux Landlock's ambient `/tmp` rule cannot mask checks.
    let parent = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    let temp = tempfile::Builder::new()
        .prefix(".alan-allowlist-unit-")
        .tempdir_in(parent)
        .unwrap();
    let canonical_home = std::fs::canonicalize(temp.path()).unwrap();
    (temp, canonical_home)
}

#[test]
fn workstation_config_allowlisted_roundtrips_toml_exact_schema() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("workstation.toml");

    // Exact schema expected by Slice 6b default Alan OS `/etc/skel` `workstation.toml`.
    let raw = r#"
[read_root]
enabled = true
allowed_subpaths = ["Projects", "Documents", "Notes"]
"#;
    std::fs::write(&path, raw).unwrap();
    let loaded = WorkstationConfig::load_from_path(&path).unwrap();
    assert_eq!(
        loaded,
        WorkstationConfig::allowlisted(["Projects", "Documents", "Notes"])
    );
    assert!(loaded.read_root.enabled);
    assert!(loaded.read_root.path.is_none());
    assert_eq!(
        loaded.read_root.allowed_subpaths,
        vec![
            PathBuf::from("Projects"),
            PathBuf::from("Documents"),
            PathBuf::from("Notes"),
        ]
    );

    // Save + reload round-trip preserves allowed_subpaths cleanly.
    loaded.save_to_path(&path).unwrap();
    assert_eq!(WorkstationConfig::load_from_path(&path).unwrap(), loaded);
}

#[test]
fn resolve_allowed_subpaths_rejects_malformed_layer1_symlinks_and_files() {
    let (_temp, home) = create_test_home();
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.join("Projects/work")).unwrap();
    std::fs::create_dir_all(home.join("Downloads")).unwrap();
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::create_dir_all(home.join("Library/Keychains")).unwrap();
    std::fs::create_dir_all(home.join(".config/gh")).unwrap();
    std::fs::create_dir_all(home.join(".config/systemd")).unwrap();
    std::fs::create_dir_all(home.join(".local/share/keyrings")).unwrap();
    std::fs::write(home.join("plain-file.txt"), "not a dir\n").unwrap();
    std::os::unix::fs::symlink(outside.path(), home.join("escape-link")).unwrap();
    std::os::unix::fs::symlink(home.join(".ssh"), home.join("ssh-link")).unwrap();
    std::os::unix::fs::symlink(home.join("Downloads"), home.join("downloads-link")).unwrap();

    for invalid in [
        "",
        "/",
        "/etc",
        "~",
        "~/Projects",
        ".",
        "..",
        "./Projects",
        "Projects/.",
        "Projects/../Downloads",
        "Projects//work",
        "Projects/",
        "Projects\\work",
        "Projects\0work",
        "Projects\nwork",
        ".ssh",
        "Library",
        "Library/Keychains",
        ".config/gh",
        ".local/share/keyrings",
        ".config/systemd",
        "escape-link",
        "escape-link/missing-child",
        "ssh-link",
        "ssh-link/missing-child",
        "downloads-link",
        "plain-file.txt",
        "plain-file.txt/sub",
    ] {
        let cfg = WorkstationReadRootConfig {
            enabled: true,
            path: None,
            allowed_subpaths: vec![PathBuf::from(invalid)],
            extra_denylist: vec![PathBuf::from(".config/systemd")],
        };
        assert!(
            resolve_workstation_read_root(&cfg, Some(&home), &[]).is_err(),
            "allowed_subpaths entry `{invalid:?}` must fail closed"
        );
    }

    // Forbidden entry alongside valid broader entry MUST still fail closed before collapsing.
    let sneaky_nested = WorkstationReadRootConfig {
        enabled: true,
        path: None,
        allowed_subpaths: vec![PathBuf::from("Projects"), PathBuf::from("Projects/../.ssh")],
        extra_denylist: Vec::new(),
    };
    assert!(resolve_workstation_read_root(&sneaky_nested, Some(&home), &[]).is_err());
}

#[test]
fn resolve_allowed_subpaths_dedups_collapses_descendants_and_tolerates_missing_dirs() {
    let (_temp, home) = create_test_home();
    std::fs::create_dir_all(home.join("Projects/nested")).unwrap();
    std::fs::create_dir_all(home.join("Documents")).unwrap();
    // Intentionally do NOT create `Notes` yet.

    let cfg = WorkstationReadRootConfig {
        enabled: true,
        path: None,
        allowed_subpaths: vec![
            PathBuf::from("Projects"),
            PathBuf::from("Documents"),
            PathBuf::from("Projects/nested"),
            PathBuf::from("Projects"),
            PathBuf::from("Notes"),
        ],
        extra_denylist: Vec::new(),
    };
    let resolved = resolve_workstation_read_root(&cfg, Some(&home), &[])
        .unwrap()
        .unwrap();
    assert!(!resolved.is_default_home_root);
    assert_eq!(
        resolved.allowed_subpaths,
        vec![
            vec!["Projects".to_string()],
            vec!["Documents".to_string()],
            vec!["Notes".to_string()],
        ]
    );
}

#[tokio::test]
async fn allowlisted_workstation_never_projects_raw_home_into_sandbox_or_tool_adapter() {
    let (_temp, home) = create_test_home();
    let projects = home.join("Projects");
    let repo = projects.join("my-repo");
    let documents = home.join("Documents");
    let downloads = home.join("Downloads");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&documents).unwrap();
    std::fs::create_dir_all(&downloads).unwrap();
    std::fs::write(repo.join("lib.rs"), "pub fn ok() {}\n").unwrap();
    std::fs::write(documents.join("plan.md"), "plan\n").unwrap();
    std::fs::write(downloads.join("leak.txt"), "secret download\n").unwrap();
    std::fs::write(home.join("secret.txt"), "top-level secret\n").unwrap();
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::write(home.join(".ssh/id_ed25519"), "SSH KEY\n").unwrap();
    // Intentionally omit `Notes` to confirm missing allowlisted subdirs never break reconcile.

    let resolved = resolve_workstation_read_root(
        &WorkstationConfig::allowlisted(["Projects", "Documents", "Notes"]).read_root,
        Some(&home),
        &[],
    )
    .unwrap()
    .unwrap();
    let ws_export = export_workstation_read_root(&resolved).unwrap();
    assert!(!ws_export.is_default_home_workstation_root());

    let service = HostMountService::new(Arc::new(NativeHostMountExportAdapter));
    let ns = LiveNamespace::new(Namespace::new());
    service.register_process(Pid::new(1), ns);
    service
        .project_workstation_read_root(Pid::new(1), ws_export)
        .unwrap();

    // 1. Reconciling at `/` succeeds and projects ONLY existing allowlisted subtrees, never `$HOME`.
    let root_binding = service
        .reconcile(
            1,
            ToolExecutionBinding::awaiting_host_projection(
                PathBuf::from("/"),
                PathBuf::from("/tmp/alan-allowlist-scratch"),
            ),
        )
        .unwrap();
    let adapter = root_binding.adapter().unwrap();
    let sandbox = adapter.sandbox().unwrap();
    assert!(
        !sandbox.spec().readable_roots.contains(&home),
        "allowlisted workstation MUST NEVER put raw $HOME into SandboxSpec.readable_roots: {:?}",
        sandbox.spec().readable_roots
    );
    assert!(sandbox.spec().readable_roots.contains(&projects));
    assert!(sandbox.spec().readable_roots.contains(&documents));
    assert!(sandbox.spec().writable_roots.is_empty());

    assert!(sandbox.is_readable(&repo.join("lib.rs")));
    assert!(sandbox.is_readable(&documents.join("plan.md")));
    assert!(!sandbox.is_writable(&repo.join("lib.rs")));
    assert!(!sandbox.is_readable(&downloads.join("leak.txt")));
    assert!(!sandbox.is_readable(&home.join("secret.txt")));
    assert!(!sandbox.is_readable(&home.join(".ssh/id_ed25519")));

    // 2. Path resolution, directory resolution, and visible_path respect exact allowlist parity.
    assert_eq!(
        adapter
            .resolve_path(
                Path::new("/"),
                Path::new("/mnt/workstation/Projects/my-repo/lib.rs")
            )
            .unwrap(),
        repo.join("lib.rs")
    );
    assert!(
        adapter
            .resolve_path(
                Path::new("/"),
                Path::new("/mnt/workstation/Downloads/leak.txt")
            )
            .is_err()
    );
    assert!(
        adapter
            .resolve_path(Path::new("/"), Path::new("/mnt/workstation/secret.txt"))
            .is_err()
    );
    assert!(
        adapter
            .resolve_path(Path::new("/"), Path::new("/mnt/workstation/Notes/todo.md"))
            .is_err()
    );
    assert_eq!(
        adapter
            .resolve_directory(Path::new("/"), Path::new("/mnt/workstation/Projects"))
            .unwrap(),
        PathBuf::from("/mnt/workstation/Projects")
    );
    assert_eq!(
        adapter
            .resolve_directory(Path::new("/"), &documents)
            .unwrap(),
        PathBuf::from("/mnt/workstation/Documents")
    );
    assert!(
        adapter
            .resolve_directory(Path::new("/"), Path::new("/mnt/workstation/Downloads"))
            .is_err()
    );
    assert!(
        adapter
            .resolve_directory(Path::new("/"), &downloads)
            .is_err()
    );
    assert!(adapter.resolve_directory(Path::new("/"), &home).is_err());
    assert_eq!(
        adapter.visible_path(&repo.join("lib.rs")),
        PathBuf::from("/mnt/workstation/Projects/my-repo/lib.rs")
    );
    assert_eq!(
        adapter.visible_path(&downloads.join("leak.txt")),
        PathBuf::from("<unmapped-host-path>")
    );

    // 3. Shell sandbox inside `/mnt/workstation/Projects` stays confined to Projects (RO).
    let (ws_cwd, ws_shell) = adapter
        .shell_execution_at(Path::new("/"), Path::new("/mnt/workstation/Projects"))
        .unwrap();
    assert_eq!(ws_cwd, projects);
    assert!(ws_shell.is_readable(&repo.join("lib.rs")));
    assert!(!ws_shell.is_writable(&repo.join("lib.rs")));
    assert!(!ws_shell.is_readable(&downloads.join("leak.txt")));
    assert!(!ws_shell.is_readable(&home.join("secret.txt")));
    assert!(!ws_shell.spec().readable_roots.contains(&home));

    // 4. Coexisting RW project grant nested under `$HOME/Projects/my-repo` passes non-overlap validation.
    let req_transport = InProcessTransport::new(service.file_server_for_process(1));
    req_transport
        .call(Request::Walk {
            fid: Fid::ROOT,
            newfid: Fid::new(1),
            names: vec!["requests".into(), "clone".into()],
        })
        .await
        .unwrap();
    req_transport
        .call(Request::Open {
            fid: Fid::new(1),
            mode: OpenMode::ReadWrite,
        })
        .await
        .unwrap();
    let alan_ap::Response::Read { data } = req_transport
        .call(Request::Read {
            fid: Fid::new(1),
            offset: 0,
            count: 128,
        })
        .await
        .unwrap()
    else {
        panic!("expected request id");
    };
    let req_id = String::from_utf8(data).unwrap();
    let body = serde_json::to_vec(&serde_json::json!({
        "namespace_path": "/mnt/project",
        "access": HostMountAccess::ReadWrite,
        "reason": "allowlist sibling overlap check",
    }))
    .unwrap();
    req_transport
        .call(Request::Write {
            fid: Fid::new(1),
            offset: 0,
            data: body,
        })
        .await
        .unwrap();
    req_transport
        .call(Request::Clunk { fid: Fid::new(1) })
        .await
        .unwrap();
    approve_host_mount(&service, &req_id, &repo, "test", "test").unwrap();

    let project_binding = service
        .reconcile(
            1,
            ToolExecutionBinding::awaiting_host_projection(
                PathBuf::from("/mnt/project"),
                PathBuf::from("/tmp/alan-allowlist-scratch"),
            ),
        )
        .unwrap();
    let project_adapter = project_binding.adapter().unwrap();
    assert!(
        project_adapter
            .sandbox()
            .unwrap()
            .is_writable(&repo.join("lib.rs"))
    );
    assert!(
        !project_adapter
            .sandbox()
            .unwrap()
            .spec()
            .readable_roots
            .contains(&home)
    );
    assert!(
        !project_adapter
            .shell_sandbox()
            .unwrap()
            .is_readable(&documents.join("plan.md"))
    );
}

#[test]
fn all_missing_allowlisted_subpaths_reconcile_cleanly_at_root_with_zero_readable_roots() {
    let (_temp, home) = create_test_home();
    std::fs::write(home.join("secret.txt"), "do not expose\n").unwrap();

    let resolved = resolve_workstation_read_root(
        &WorkstationConfig::allowlisted(["Projects", "Documents", "Notes"]).read_root,
        Some(&home),
        &[],
    )
    .unwrap()
    .unwrap();
    let ws_export = export_workstation_read_root(&resolved).unwrap();

    let service = HostMountService::new(Arc::new(NativeHostMountExportAdapter));
    service.register_process(Pid::new(1), LiveNamespace::new(Namespace::new()));
    service
        .project_workstation_read_root(Pid::new(1), ws_export)
        .unwrap();

    let reconciled = service
        .reconcile(
            1,
            ToolExecutionBinding::awaiting_host_projection(
                PathBuf::from("/"),
                PathBuf::from("/tmp/alan-allowlist-empty-scratch"),
            ),
        )
        .unwrap();
    let adapter = reconciled.adapter().unwrap();
    assert!(adapter.cwd().is_err());
    assert!(adapter.sandbox().is_err());
    assert!(adapter.shell_sandbox().is_err());
    assert!(
        adapter
            .resolve_path(Path::new("/"), Path::new("/mnt/workstation/secret.txt"))
            .is_err()
    );
    assert!(
        adapter
            .resolve_directory(Path::new("/"), Path::new("/mnt/workstation/Projects"))
            .is_err()
    );
    assert_eq!(
        adapter.visible_path(&home.join("secret.txt")),
        PathBuf::from("<unmapped-host-path>")
    );

    // Once the user creates `~/Notes`, subsequent reconcile projects `/mnt/workstation/Notes` cleanly.
    std::fs::create_dir_all(home.join("Notes")).unwrap();
    let after_create = service
        .reconcile(
            1,
            ToolExecutionBinding::awaiting_host_projection(
                PathBuf::from("/"),
                PathBuf::from("/tmp/alan-allowlist-empty-scratch"),
            ),
        )
        .unwrap();
    let after_sandbox = after_create.adapter().unwrap().sandbox().unwrap();
    assert!(!after_sandbox.spec().readable_roots.contains(&home));
    assert!(after_sandbox.is_readable(&home.join("Notes")));
    assert!(!after_sandbox.is_readable(&home.join("secret.txt")));
}

#[test]
fn workstation_vm_combined_adapter_never_exposes_raw_home_for_allowlisted_export() {
    let (_temp, home) = create_test_home();
    let projects = home.join("Projects");
    let downloads = home.join("Downloads");
    std::fs::create_dir_all(&projects).unwrap();
    std::fs::create_dir_all(&downloads).unwrap();
    let personal_dir = tempfile::tempdir().unwrap();
    let personal_tree =
        Arc::new(HostDirFs::new(personal_dir.path(), HostDirAccess::ReadWrite).unwrap());
    let personal_export: Arc<dyn alan_service_manager::HostMountExport> =
        Arc::new(WorkstationMountExport::personal(
            personal_tree,
            std::fs::canonicalize(personal_dir.path()).unwrap(),
        ));

    let resolved = resolve_workstation_read_root(
        &WorkstationConfig::allowlisted(["Projects", "Notes"]).read_root,
        Some(&home),
        &[],
    )
    .unwrap()
    .unwrap();
    let ws_export = export_workstation_read_root(&resolved).unwrap();

    let service = HostMountService::new(Arc::new(WorkstationHostMountExportAdapter));
    service.register_process(Pid::new(1), LiveNamespace::new(Namespace::new()));
    service
        .grant_direct_with_scopes(
            Pid::new(1),
            "personal".to_string(),
            "Personal".to_string(),
            "/mnt/personal".to_string(),
            HostMountAccess::ReadWrite,
            personal_export,
            "test-vm-personal",
            Vec::new(),
        )
        .unwrap();
    service
        .project_workstation_read_root(Pid::new(1), ws_export)
        .unwrap();

    let reconciled = service
        .reconcile(
            1,
            ToolExecutionBinding::awaiting_host_projection(
                PathBuf::from("/mnt/personal"),
                PathBuf::from("/tmp/alan-allowlist-vm-scratch"),
            ),
        )
        .unwrap();
    let sandbox = reconciled.adapter().unwrap().sandbox().unwrap();
    assert!(!sandbox.spec().readable_roots.contains(&home));
    assert!(sandbox.spec().readable_roots.contains(&projects));
    assert!(sandbox.is_readable(&projects));
    assert!(!sandbox.is_readable(&downloads));
}

#[tokio::test]
async fn jit_lease_derivation_enforces_allowlist_and_blocks_ancestors_siblings_and_symlinks() {
    let (_temp, home) = create_test_home();
    std::fs::create_dir_all(home.join("Projects/work/alpha")).unwrap();
    std::fs::write(home.join("Projects/work/alpha/lib.rs"), "pub fn ok() {}\n").unwrap();
    std::fs::create_dir_all(home.join("Projects/private-sibling")).unwrap();
    std::fs::create_dir_all(home.join("Downloads/repo")).unwrap();
    std::os::unix::fs::symlink(
        home.join("Downloads/repo"),
        home.join("Projects/work/link-to-downloads"),
    )
    .unwrap();

    let resolved = resolve_workstation_read_root(
        &WorkstationConfig::allowlisted(["Projects/work"]).read_root,
        Some(&home),
        &[],
    )
    .unwrap()
    .unwrap();
    let ws_export = export_workstation_read_root(&resolved).unwrap();

    // Empty root, strict ancestor `Projects`, non-allowlisted sibling, and symlink to non-allowlisted
    // directory all fail closed with NoAccess.
    for blocked in [
        Vec::<String>::new(),
        vec!["Projects".into()],
        vec!["Projects".into(), "private-sibling".into()],
        vec!["Downloads".into(), "repo".into()],
        vec!["Projects".into(), "work".into(), "link-to-downloads".into()],
    ] {
        assert_eq!(
            ws_export
                .derive_workstation_read_only_subtree("/mnt/workstation/blocked", &blocked)
                .unwrap_err(),
            ErrorCode::NoAccess,
            "JIT lease derivation for {blocked:?} must fail closed"
        );
    }

    // Covered subtree inside `Projects/work` derives strictly read-only.
    let leased = ws_export
        .derive_workstation_read_only_subtree(
            "/mnt/workstation/Projects/work/alpha",
            &["Projects".into(), "work".into(), "alpha".into()],
        )
        .unwrap();
    let tree = leased.file_tree_for_process(9);
    tree.call(Request::Walk {
        fid: Fid::ROOT,
        newfid: Fid::new(1),
        names: vec!["lib.rs".into()],
    })
    .await
    .unwrap();
    tree.call(Request::Open {
        fid: Fid::new(1),
        mode: OpenMode::Read,
    })
    .await
    .unwrap();
    let alan_ap::Response::Read { data } = tree
        .call(Request::Read {
            fid: Fid::new(1),
            offset: 0,
            count: 64,
        })
        .await
        .unwrap()
    else {
        panic!("expected read response");
    };
    assert_eq!(data, b"pub fn ok() {}\n");
    tree.call(Request::Clunk { fid: Fid::new(1) })
        .await
        .unwrap();
}

#[test]
fn discover_workstation_repositories_ignores_markers_in_strict_allowlist_ancestors() {
    let (_temp, home) = create_test_home();
    // Put non-allowlisted markers (`.git`, `package.json`) directly in strict ancestor `Documents/`
    // plus a sibling repo `Documents/private-repo/` outside `Documents/work`.
    std::fs::create_dir_all(home.join("Documents/.git")).unwrap();
    std::fs::write(home.join("Documents/package.json"), "{}").unwrap();
    std::fs::create_dir_all(home.join("Documents/private-repo/.git")).unwrap();
    std::fs::write(home.join("Documents/private-repo/Cargo.toml"), "").unwrap();

    // Put a real allowlisted repository beneath `Documents/work/app`.
    std::fs::create_dir_all(home.join("Documents/work/app/.git")).unwrap();
    std::fs::write(home.join("Documents/work/app/Cargo.toml"), "").unwrap();

    let resolved = resolve_workstation_read_root(
        &WorkstationConfig::allowlisted(["Documents/work"]).read_root,
        Some(&home),
        &[],
    )
    .unwrap()
    .unwrap();
    let ws_export = export_workstation_read_root(&resolved).unwrap();
    let hints = ws_export.discover_workstation_repositories();

    let paths: Vec<Vec<String>> = hints
        .iter()
        .map(|hint| hint.relative_path.clone())
        .collect();
    assert_eq!(
        paths,
        vec![vec![
            "Documents".to_string(),
            "work".to_string(),
            "app".to_string(),
        ]]
    );
    assert_eq!(hints[0].markers, vec!["cargo", "git"]);
}

#[tokio::test]
async fn direct_allowlisted_repo_coexists_with_equal_root_rw_project_grant() {
    let (_temp, home) = create_test_home();
    let repo = home.join("Projects/my-repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("lib.rs"), "pub fn direct() {}\n").unwrap();

    let resolved = resolve_workstation_read_root(
        &WorkstationConfig::allowlisted(["Projects/my-repo"]).read_root,
        Some(&home),
        &[],
    )
    .unwrap()
    .unwrap();
    let ws_export = export_workstation_read_root(&resolved).unwrap();

    let service = HostMountService::new(Arc::new(NativeHostMountExportAdapter));
    let ns = LiveNamespace::new(Namespace::new());
    service.register_process(Pid::new(1), ns.clone());
    service
        .project_workstation_read_root(Pid::new(1), ws_export)
        .unwrap();

    // Request and approve an explicit RW grant for the exact same directory `$HOME/Projects/my-repo`.
    let req_transport = InProcessTransport::new(service.file_server_for_process(1));
    req_transport
        .call(Request::Walk {
            fid: Fid::ROOT,
            newfid: Fid::new(1),
            names: vec!["requests".into(), "clone".into()],
        })
        .await
        .unwrap();
    req_transport
        .call(Request::Open {
            fid: Fid::new(1),
            mode: OpenMode::ReadWrite,
        })
        .await
        .unwrap();
    let alan_ap::Response::Read { data } = req_transport
        .call(Request::Read {
            fid: Fid::new(1),
            offset: 0,
            count: 128,
        })
        .await
        .unwrap()
    else {
        panic!("expected request id");
    };
    let req_id = String::from_utf8(data).unwrap();
    let body = serde_json::to_vec(&serde_json::json!({
        "namespace_path": "/mnt/project",
        "access": HostMountAccess::ReadWrite,
        "reason": "explicit rw grant matching direct allowlisted subpath",
    }))
    .unwrap();
    req_transport
        .call(Request::Write {
            fid: Fid::new(1),
            offset: 0,
            data: body,
        })
        .await
        .unwrap();
    req_transport
        .call(Request::Clunk { fid: Fid::new(1) })
        .await
        .unwrap();
    approve_host_mount(&service, &req_id, &repo, "test", "test").unwrap();

    let binding = service
        .reconcile(
            1,
            ToolExecutionBinding::awaiting_host_projection(
                PathBuf::from("/mnt/project"),
                PathBuf::from("/tmp/alan-equal-root-scratch"),
            ),
        )
        .unwrap();
    let adapter = binding.adapter().unwrap();

    // 1. `/mnt/project` shell is RW while `/mnt/workstation/Projects/my-repo` shell stays RO.
    let (proj_cwd, proj_shell) = adapter
        .shell_execution_at(Path::new("/"), Path::new("/mnt/project"))
        .unwrap();
    assert_eq!(proj_cwd, repo);
    assert!(proj_shell.is_readable(&repo.join("lib.rs")));
    assert!(proj_shell.is_writable(&repo.join("lib.rs")));

    let (ws_cwd, ws_shell) = adapter
        .shell_execution_at(
            Path::new("/"),
            Path::new("/mnt/workstation/Projects/my-repo"),
        )
        .unwrap();
    assert_eq!(ws_cwd, repo);
    assert!(ws_shell.is_readable(&repo.join("lib.rs")));
    assert!(!ws_shell.is_writable(&repo.join("lib.rs")));

    // 2. `/mnt/workstation/Projects/my-repo` stays strictly ReadOnly over aP.
    let ns_transport =
        InProcessTransport::new(Arc::new(alan_kernel::MountFs::from_live_namespace(ns)));
    ns_transport
        .call(Request::Walk {
            fid: Fid::ROOT,
            newfid: Fid::new(2),
            names: vec![
                "mnt".into(),
                "workstation".into(),
                "Projects".into(),
                "my-repo".into(),
                "lib.rs".into(),
            ],
        })
        .await
        .unwrap();
    assert_eq!(
        ns_transport
            .call(Request::Open {
                fid: Fid::new(2),
                mode: OpenMode::Write,
            })
            .await,
        Err(ErrorCode::NoAccess)
    );
    ns_transport
        .call(Request::Open {
            fid: Fid::new(2),
            mode: OpenMode::Read,
        })
        .await
        .unwrap();
    ns_transport
        .call(Request::Clunk { fid: Fid::new(2) })
        .await
        .unwrap();

    // 3. Explicit `/mnt/project` deterministically wins tie-breaks over `/mnt/workstation/...`.
    assert_eq!(
        adapter.visible_path(&repo.join("lib.rs")),
        PathBuf::from("/mnt/project/lib.rs")
    );
    assert_eq!(
        adapter.project_text(&format!("at {}", repo.join("lib.rs").display())),
        "at /mnt/project/lib.rs"
    );
    assert_eq!(
        adapter.resolve_directory(Path::new("/"), &repo).unwrap(),
        PathBuf::from("/mnt/project")
    );

    // 4. Non-workstation RO/RW overlaps on the exact same root still fail closed.
    req_transport
        .call(Request::Walk {
            fid: Fid::ROOT,
            newfid: Fid::new(3),
            names: vec!["requests".into(), "clone".into()],
        })
        .await
        .unwrap();
    req_transport
        .call(Request::Open {
            fid: Fid::new(3),
            mode: OpenMode::ReadWrite,
        })
        .await
        .unwrap();
    let alan_ap::Response::Read { data } = req_transport
        .call(Request::Read {
            fid: Fid::new(3),
            offset: 0,
            count: 128,
        })
        .await
        .unwrap()
    else {
        panic!("expected request id");
    };
    let ro_req_id = String::from_utf8(data).unwrap();
    let ro_body = serde_json::to_vec(&serde_json::json!({
        "namespace_path": "/mnt/ro-alias",
        "access": HostMountAccess::ReadOnly,
        "reason": "non-workstation ro overlap must fail",
    }))
    .unwrap();
    req_transport
        .call(Request::Write {
            fid: Fid::new(3),
            offset: 0,
            data: ro_body,
        })
        .await
        .unwrap();
    req_transport
        .call(Request::Clunk { fid: Fid::new(3) })
        .await
        .unwrap();
    assert!(approve_host_mount(&service, &ro_req_id, &repo, "test", "test").is_err());
}
