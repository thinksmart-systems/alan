use super::tests::{approve, binding, service};
use super::*;
use alan_agent_engine::tools::ToolExecutionAuthority;
use alan_kernel::{LiveNamespace, Namespace, Pid};

#[tokio::test]
async fn shell_projects_only_selected_and_same_process_read_only_grants() {
    let project = tempfile::tempdir().unwrap();
    let dependency = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let foreign = tempfile::tempdir().unwrap();
    let service = service();
    for pid in [7, 8] {
        service.register_process(Pid::new(pid), LiveNamespace::new(Namespace::new()));
    }
    let readonly = approve(
        &service,
        7,
        "/mnt/dependency",
        HostMountAccess::ReadOnly,
        dependency.path(),
    )
    .await;
    approve(
        &service,
        7,
        "/mnt/project",
        HostMountAccess::ReadWrite,
        project.path(),
    )
    .await;
    approve(
        &service,
        7,
        "/mnt/other",
        HostMountAccess::ReadWrite,
        other.path(),
    )
    .await;
    approve(
        &service,
        8,
        "/mnt/foreign",
        HostMountAccess::ReadOnly,
        foreign.path(),
    )
    .await;
    let mut current = service.reconcile(7, binding("/mnt/project")).unwrap();
    let adapter = current.adapter().unwrap();
    assert_eq!(
        adapter.cwd().unwrap(),
        std::fs::canonicalize(project.path()).unwrap()
    );
    let shell = adapter.shell_sandbox().unwrap();
    assert!(shell.is_readable(project.path()));
    assert!(shell.is_writable(project.path()));
    assert!(shell.is_readable(dependency.path()));
    assert!(!shell.is_writable(dependency.path()));
    for root in [other.path(), foreign.path()] {
        assert!(!shell.is_readable(root));
        assert!(!shell.is_writable(root));
    }
    assert!(adapter.sandbox().unwrap().is_writable(other.path()));
    service
        .revoke(&readonly.id, "candidate read-only dependency test")
        .unwrap();
    current = service.reconcile(7, current).unwrap();
    let shell = current.adapter().unwrap().shell_sandbox().unwrap();
    assert!(shell.is_writable(project.path()));
    assert!(!shell.is_readable(dependency.path()));
    assert!(!shell.is_readable(other.path()));
    assert!(!shell.is_readable(foreign.path()));
}

#[tokio::test]
async fn missing_cwd_never_selects_another_writable_grant() {
    let other = tempfile::tempdir().unwrap();
    let service = service();
    service.register_process(Pid::new(7), LiveNamespace::new(Namespace::new()));
    approve(
        &service,
        7,
        "/mnt/other",
        HostMountAccess::ReadWrite,
        other.path(),
    )
    .await;
    let missing = service.reconcile(7, binding("/mnt/missing"));
    if let Ok(binding) = &missing {
        eprintln!(
            "missing cwd unexpectedly selected {}; other writable: {}",
            binding.namespace_cwd.display(),
            binding
                .adapter()
                .unwrap()
                .shell_sandbox()
                .unwrap()
                .is_writable(other.path())
        );
    }
    assert!(missing.is_err());
    assert!(service.reconcile(7, binding("/mnt/other")).is_ok());
}

#[tokio::test]
async fn retargeted_backing_root_does_not_move_grant_authority() {
    for access in [HostMountAccess::ReadOnly, HostMountAccess::ReadWrite] {
        let parent = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let dependency = parent.path().join("dependency");
        let original = parent.path().join("original");
        std::fs::create_dir(&dependency).unwrap();
        let service = service();
        service.register_process(Pid::new(7), LiveNamespace::new(Namespace::new()));
        approve(
            &service,
            7,
            "/mnt/project",
            HostMountAccess::ReadWrite,
            project.path(),
        )
        .await;
        approve(&service, 7, "/mnt/dependency", access, &dependency).await;
        let current = service.reconcile(7, binding("/mnt/project")).unwrap();
        std::fs::rename(&dependency, &original).unwrap();
        std::os::unix::fs::symlink(outside.path(), &dependency).unwrap();
        let error = service.reconcile(7, current.clone()).unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("/mnt/dependency"), "{message}");
        assert!(!message.contains(&parent.path().display().to_string()));
        assert!(!message.contains(&outside.path().display().to_string()));
        std::fs::remove_file(&dependency).unwrap();
        assert!(service.reconcile(7, current.clone()).is_err());
        std::fs::write(&dependency, "not a directory").unwrap();
        assert!(service.reconcile(7, current.clone()).is_err());
        std::fs::remove_file(&dependency).unwrap();
        std::fs::create_dir(&dependency).unwrap();
        let replaced = service.reconcile(7, current.clone());
        if replaced.is_ok() {
            eprintln!(
                "same-path replacement directory accepted despite retained original file tree"
            );
        }
        assert!(replaced.is_err());
        std::fs::remove_dir(&dependency).unwrap();
        std::fs::rename(&original, &dependency).unwrap();
        assert!(service.reconcile(7, current).is_ok());
    }
}

#[tokio::test]
async fn native_export_enforces_protected_subpath_writes_and_allows_project_edits() {
    use alan_ap::{ErrorCode, Fid, FileKind, OpenMode, Request, Response};

    let project = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(project.path().join(".git/hooks")).unwrap();
    std::fs::write(project.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(project.path().join(".git/config"), "[core]\n").unwrap();
    std::fs::write(project.path().join(".git/hooks/pre-commit"), "#!/bin/sh\n").unwrap();
    std::fs::create_dir_all(project.path().join(".alan")).unwrap();
    std::fs::write(project.path().join(".alan/settings.toml"), "mode = 1\n").unwrap();
    std::fs::create_dir_all(project.path().join(".agents")).unwrap();
    std::fs::write(project.path().join(".agents/skill.md"), "# skill\n").unwrap();
    std::fs::create_dir_all(project.path().join("src")).unwrap();
    std::fs::write(project.path().join("src/main.rs"), "fn main() {}\n").unwrap();

    let export = native_export("/mnt/project", project.path(), HostMountAccess::ReadWrite).unwrap();
    let tree = export.file_tree();

    // .git/HEAD stays readable.
    tree.call(Request::Walk {
        fid: Fid::ROOT,
        newfid: Fid::new(1),
        names: vec![".git".to_string(), "HEAD".to_string()],
    })
    .await
    .unwrap();
    tree.call(Request::Open {
        fid: Fid::new(1),
        mode: OpenMode::Read,
    })
    .await
    .unwrap();
    let Response::Read { data } = tree
        .call(Request::Read {
            fid: Fid::new(1),
            offset: 0,
            count: 64,
        })
        .await
        .unwrap()
    else {
        panic!("expected Read response");
    };
    assert_eq!(data, b"ref: refs/heads/main\n");
    tree.call(Request::Clunk { fid: Fid::new(1) })
        .await
        .unwrap();

    // Protected subpaths are non-writable and reject Open(Write).
    for (idx, path) in [
        vec![".git".to_string(), "config".to_string()],
        vec![
            ".git".to_string(),
            "hooks".to_string(),
            "pre-commit".to_string(),
        ],
        vec![".alan".to_string(), "settings.toml".to_string()],
        vec![".agents".to_string(), "skill.md".to_string()],
    ]
    .into_iter()
    .enumerate()
    {
        let fid = Fid::new(10 + idx as u64);
        tree.call(Request::Walk {
            fid: Fid::ROOT,
            newfid: fid,
            names: path,
        })
        .await
        .unwrap();
        let Response::Stat { stat } = tree.call(Request::Stat { fid }).await.unwrap() else {
            panic!("expected Stat response");
        };
        assert!(!stat.writable);
        assert_eq!(
            tree.call(Request::Open {
                fid,
                mode: OpenMode::Write,
            })
            .await
            .unwrap_err(),
            ErrorCode::NoAccess
        );
        tree.call(Request::Clunk { fid }).await.unwrap();
    }

    // Creating a new hook inside .git/hooks fails with NoAccess.
    tree.call(Request::Walk {
        fid: Fid::ROOT,
        newfid: Fid::new(20),
        names: vec![".git".to_string(), "hooks".to_string()],
    })
    .await
    .unwrap();
    assert_eq!(
        tree.call(Request::Create {
            fid: Fid::new(20),
            newfid: Fid::new(21),
            name: "post-checkout".to_string(),
            kind: FileKind::File,
        })
        .await
        .unwrap_err(),
        ErrorCode::NoAccess
    );
    tree.call(Request::Clunk { fid: Fid::new(20) })
        .await
        .unwrap();

    // Ordinary project files remain writable.
    tree.call(Request::Walk {
        fid: Fid::ROOT,
        newfid: Fid::new(30),
        names: vec!["src".to_string(), "main.rs".to_string()],
    })
    .await
    .unwrap();
    let Response::Stat { stat } = tree
        .call(Request::Stat { fid: Fid::new(30) })
        .await
        .unwrap()
    else {
        panic!("expected Stat response");
    };
    assert!(stat.writable);
    tree.call(Request::Open {
        fid: Fid::new(30),
        mode: OpenMode::Write,
    })
    .await
    .unwrap();
    tree.call(Request::Write {
        fid: Fid::new(30),
        offset: 0,
        data: b"fn main() { println!(\"ok\"); }\n".to_vec(),
    })
    .await
    .unwrap();
    tree.call(Request::Clunk { fid: Fid::new(30) })
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(project.path().join("src/main.rs")).unwrap(),
        "fn main() { println!(\"ok\"); }\n"
    );
}

#[tokio::test]
async fn shell_execution_at_resolves_subdirectory_or_sibling_mount_with_single_grant_isolation() {
    let project = tempfile::tempdir().unwrap();
    let sub = project.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    let other = tempfile::tempdir().unwrap();
    let dependency = tempfile::tempdir().unwrap();

    let service = service();
    service.register_process(Pid::new(7), LiveNamespace::new(Namespace::new()));
    approve(
        &service,
        7,
        "/mnt/dependency",
        HostMountAccess::ReadOnly,
        dependency.path(),
    )
    .await;
    approve(
        &service,
        7,
        "/mnt/project",
        HostMountAccess::ReadWrite,
        project.path(),
    )
    .await;
    approve(
        &service,
        7,
        "/mnt/other",
        HostMountAccess::ReadWrite,
        other.path(),
    )
    .await;

    // Even when namespace_cwd is `/`, cwd() surfaces available mounts and shell_execution_at
    // resolves an explicit mount directory with strict single-RW-mount sandbox isolation.
    let root_binding = service.reconcile(7, binding("/")).unwrap();
    let root_adapter = root_binding.adapter().unwrap();
    let root_err = root_adapter.cwd().unwrap_err().to_string();
    assert!(
        root_err.contains("outside delegated Host Mounts"),
        "{root_err}"
    );
    assert!(root_err.contains("/mnt/project"), "{root_err}");

    let (other_host, other_sandbox) = root_adapter
        .shell_execution_at(&root_binding.namespace_cwd, Path::new("/mnt/other"))
        .unwrap();
    assert_eq!(other_host, std::fs::canonicalize(other.path()).unwrap());
    assert!(other_sandbox.is_writable(other.path()));
    assert!(!other_sandbox.is_writable(project.path()));
    assert!(!other_sandbox.is_readable(project.path()));
    assert!(other_sandbox.is_readable(dependency.path()));

    // Relative cwd inside /mnt/project resolves /mnt/project/sub while excluding /mnt/other.
    let proj_binding = service.reconcile(7, binding("/mnt/project")).unwrap();
    let (sub_host, sub_sandbox) = proj_binding
        .adapter()
        .unwrap()
        .shell_execution_at(&proj_binding.namespace_cwd, Path::new("sub"))
        .unwrap();
    assert_eq!(sub_host, std::fs::canonicalize(&sub).unwrap());
    assert!(sub_sandbox.is_writable(&sub));
    assert!(!sub_sandbox.is_writable(other.path()));

    // `/` and relative escapes fail closed.
    assert!(
        proj_binding
            .adapter()
            .unwrap()
            .shell_execution_at(&proj_binding.namespace_cwd, Path::new("/"))
            .is_err()
    );
    assert!(
        proj_binding
            .adapter()
            .unwrap()
            .shell_execution_at(&proj_binding.namespace_cwd, Path::new("../other"))
            .is_err()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn active_package_scripts_execute_read_only_in_seatbelt_without_workspace_copy() {
    use alan_agent_engine::Config;
    use alan_agent_engine::tools::{Tool, ToolContext};
    use alan_service_manager::PackageScriptProjection;
    use alan_tools::BashTool;
    use std::os::unix::fs::PermissionsExt;

    let fixture = tempfile::tempdir().unwrap();
    let project = fixture.path().join("project");
    // Landlock permits ambient /tmp; keep the package store fixture outside /tmp so
    // Linux Landlock enforces read-only confinement just like macOS Seatbelt.
    let pkg_store = tempfile::Builder::new()
        .prefix(".alan-pkg-scripts-test-")
        .tempdir_in(std::env::var_os("HOME").unwrap())
        .unwrap();
    let active_scripts = pkg_store.path().join("active-audit/skills/audit/scripts");
    let dormant_scripts = pkg_store.path().join("catalog-only/skills/dormant/scripts");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&active_scripts).unwrap();
    std::fs::create_dir_all(&dormant_scripts).unwrap();
    std::fs::write(project.join("data.txt"), "reconciled-42\n").unwrap();

    let exec_script = active_scripts.join("check_out.py");
    std::fs::write(
        &exec_script,
        "#!/usr/bin/env python3\nimport pathlib, sys\nprint('OK:' + pathlib.Path(sys.argv[1]).read_text().strip())\nprint('FILE:' + __file__)\n",
    )
    .unwrap();
    std::fs::set_permissions(&exec_script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let helper_script = active_scripts.join("helper.py");
    std::fs::write(&helper_script, "print('HELPER_OK')\n").unwrap();
    std::fs::set_permissions(&helper_script, std::fs::Permissions::from_mode(0o644)).unwrap();

    let dormant_script = dormant_scripts.join("dormant_tool.py");
    std::fs::write(
        &dormant_script,
        "#!/usr/bin/env python3\nprint('DORMANT')\n",
    )
    .unwrap();
    std::fs::set_permissions(&dormant_script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let canonical_active_scripts = std::fs::canonicalize(&active_scripts).unwrap();
    let canonical_dormant_scripts = std::fs::canonicalize(&dormant_scripts).unwrap();

    let service = service();
    service.register_process(Pid::new(7), LiveNamespace::new(Namespace::new()));
    approve(
        &service,
        7,
        "/mnt/project",
        HostMountAccess::ReadWrite,
        &project,
    )
    .await;
    // Project ONLY the active package's `scripts/`; catalog-only package stays unprojected.
    service.set_process_package_scripts(
        Pid::new(7),
        vec![PackageScriptProjection::new(
            PathBuf::from("/lib/pkg/active-audit/skills/audit/scripts"),
            canonical_active_scripts.clone(),
        )],
    );

    let current = service.reconcile(7, binding("/mnt/project")).unwrap();
    let adapter = current.adapter().unwrap();
    let shell = adapter.shell_sandbox().unwrap();
    assert!(shell.is_readable(&canonical_active_scripts));
    assert!(!shell.is_writable(&canonical_active_scripts));
    assert!(!shell.is_readable(&canonical_dormant_scripts));
    assert!(!shell.is_writable(&canonical_dormant_scripts));

    // Active package scripts MUST NOT appear in `/mnt/host-mount` grant records or presentation scope.
    assert_eq!(
        service.project_knowledge_roots(7),
        vec![PathBuf::from("/mnt/project")]
    );
    let scope = service.presentation_scope(7).unwrap();
    assert!(!scope.contains("active-audit"), "{scope}");
    assert!(
        !scope.contains(canonical_active_scripts.to_str().unwrap()),
        "{scope}"
    );

    let config = Arc::new(Config::default());
    let context = ToolContext::from_binding(current, config);

    // 1. Executable package script runs directly from `/mnt/project` without copying into workspace.
    let run = BashTool::new()
        .execute(
            serde_json::json!({ "command": "check_out.py data.txt" }),
            &context,
        )
        .await
        .unwrap();
    assert_eq!(run["exit_code"], 0, "{run}");
    if cfg!(target_os = "macos") {
        assert_eq!(run["execution"]["actual"], "seatbelt", "{run}");
    }
    let stdout = run["stdout"].as_str().unwrap();
    assert!(stdout.contains("OK:reconciled-42"), "{stdout}");
    assert!(
        stdout.contains("FILE:/lib/pkg/active-audit/skills/audit/scripts/check_out.py"),
        "expected projected namespace path, got: {stdout}"
    );
    assert!(
        !stdout.contains(canonical_active_scripts.to_str().unwrap()),
        "raw host backing path leaked into stdout: {stdout}"
    );
    assert!(
        !project.join("check_out.py").exists(),
        "script must execute without copying into workspace"
    );

    // 2. Non-executable helper script runs via `$ALAN_PACKAGE_SCRIPTS`.
    let helper_run = BashTool::new()
        .execute(
            serde_json::json!({
                "command": "python3 \"${ALAN_PACKAGE_SCRIPTS%%:*}/helper.py\""
            }),
            &context,
        )
        .await
        .unwrap();
    assert_eq!(helper_run["exit_code"], 0, "{helper_run}");
    assert!(
        helper_run["stdout"].as_str().unwrap().contains("HELPER_OK"),
        "{helper_run}"
    );

    // 3. Writing into projected `scripts/` is denied by the OS sandbox.
    let mutate = BashTool::new()
        .execute(
            serde_json::json!({
                "command": "python3 -c 'import os; open(os.path.join(os.environ[\"ALAN_PACKAGE_SCRIPTS\"].split(\":\")[0], \"mutated.txt\"), \"w\").write(\"x\")'"
            }),
            &context,
        )
        .await
        .unwrap();
    assert_ne!(
        mutate["exit_code"], 0,
        "writing to projected scripts/ must fail: {mutate}"
    );
    assert!(
        !canonical_active_scripts.join("mutated.txt").exists(),
        "projected scripts/ directory must remain strictly read-only"
    );

    // 4. Unactivated catalog package script is NOT on PATH.
    let dormant = BashTool::new()
        .execute(
            serde_json::json!({ "command": "command -v dormant_tool.py" }),
            &context,
        )
        .await
        .unwrap();
    assert_ne!(
        dormant["exit_code"], 0,
        "unactivated catalog package script must not be projected: {dormant}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn package_scripts_reject_symlink_escapes_and_path_traversal() {
    use alan_service_manager::PackageScriptProjection;

    let fixture = tempfile::tempdir().unwrap();
    let project = fixture.path().join("project");
    let outside = fixture.path().join("outside-secret");
    let pkg_scripts = fixture.path().join("pkg/skills/audit/scripts");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&pkg_scripts).unwrap();
    std::fs::write(outside.join("secret.py"), "print('SECRET')\n").unwrap();

    let service = service();
    service.register_process(Pid::new(7), LiveNamespace::new(Namespace::new()));
    approve(
        &service,
        7,
        "/mnt/project",
        HostMountAccess::ReadWrite,
        &project,
    )
    .await;

    // 1. Symlinked file inside `scripts/` escaping outside the package scripts root is rejected.
    let escaping_file = pkg_scripts.join("escape.py");
    std::os::unix::fs::symlink(outside.join("secret.py"), &escaping_file).unwrap();
    service.set_process_package_scripts(
        Pid::new(7),
        vec![PackageScriptProjection::new(
            PathBuf::from("/lib/pkg/evil/skills/audit/scripts"),
            std::fs::canonicalize(&pkg_scripts).unwrap(),
        )],
    );
    let err = service
        .reconcile(7, binding("/mnt/project"))
        .unwrap_err()
        .to_string();
    assert!(err.contains("escapes package root"), "{err}");
    std::fs::remove_file(&escaping_file).unwrap();

    // 2. Symlinked `scripts` directory pointing outside the package root is rejected.
    let symlinked_scripts_dir = fixture.path().join("pkg/skills/symlinked/scripts");
    std::fs::create_dir_all(symlinked_scripts_dir.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&outside, &symlinked_scripts_dir).unwrap();
    service.set_process_package_scripts(
        Pid::new(7),
        vec![PackageScriptProjection::new(
            PathBuf::from("/lib/pkg/evil/skills/symlinked/scripts"),
            symlinked_scripts_dir,
        )],
    );
    let err = service
        .reconcile(7, binding("/mnt/project"))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("resolved outside its pinned backing root"),
        "{err}"
    );

    // 3. Namespace path traversal and non-`/lib/pkg/.../scripts` targets are rejected.
    for bad_ns in [
        "/lib/pkg/evil/../other/scripts",
        "/mnt/project/scripts",
        "/lib/pkg/evil/skills/audit",
    ] {
        service.set_process_package_scripts(
            Pid::new(7),
            vec![PackageScriptProjection::new(
                PathBuf::from(bad_ns),
                std::fs::canonicalize(&pkg_scripts).unwrap(),
            )],
        );
        assert!(
            service.reconcile(7, binding("/mnt/project")).is_err(),
            "expected invalid namespace `{bad_ns}` to be rejected"
        );
    }

    // 4. Reciprocal sibling directory symlink cycle (`a/to_b -> ../b`, `b/to_a -> ../a`) is rejected without hanging.
    let dir_a = pkg_scripts.join("a");
    let dir_b = pkg_scripts.join("b");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    std::os::unix::fs::symlink(Path::new("../b"), dir_a.join("to_b")).unwrap();
    std::os::unix::fs::symlink(Path::new("../a"), dir_b.join("to_a")).unwrap();
    service.set_process_package_scripts(
        Pid::new(7),
        vec![PackageScriptProjection::new(
            PathBuf::from("/lib/pkg/evil/skills/audit/scripts"),
            std::fs::canonicalize(&pkg_scripts).unwrap(),
        )],
    );
    let err = service
        .reconcile(7, binding("/mnt/project"))
        .unwrap_err()
        .to_string();
    assert!(err.contains("cyclic symlink"), "{err}");
}

#[tokio::test]
async fn narrow_project_shell_sandbox_omits_workstation_read_root_while_hostdirfs_keeps_access() {
    use super::workstation::{
        WorkstationReadRootConfig, export_workstation_read_root, resolve_workstation_read_root,
    };
    use alan_ap::{Fid, InProcessTransport, OpenMode, Request};
    use alan_kernel::MountFs;

    let home = tempfile::tempdir().unwrap();
    let canonical_home = std::fs::canonicalize(home.path()).unwrap();
    let project = canonical_home.join("Developer/alpha");
    let notes = canonical_home.join("notes");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::write(project.join("lib.rs"), "pub fn ok() {}\n").unwrap();
    std::fs::write(notes.join("journal.md"), "personal note\n").unwrap();

    let resolved = resolve_workstation_read_root(
        &WorkstationReadRootConfig::default(),
        Some(&canonical_home),
        &[],
    )
    .unwrap()
    .unwrap();
    let ws_export = export_workstation_read_root(&resolved).unwrap();

    let service = service();
    let ns = LiveNamespace::new(Namespace::new());
    service.register_process(Pid::new(1), ns.clone());
    service
        .project_workstation_read_root(Pid::new(1), ws_export)
        .unwrap();
    approve(
        &service,
        1,
        "/mnt/project",
        HostMountAccess::ReadWrite,
        &project,
    )
    .await;

    let reconciled = service.reconcile(1, binding("/mnt/project")).unwrap();
    let adapter = reconciled.adapter().unwrap();

    // 1. Shell sandbox for `/mnt/project` omits `$HOME` (`/mnt/workstation`) from readable_roots.
    let (_cwd, project_shell) = adapter
        .shell_execution_at(Path::new("/"), Path::new("/mnt/project"))
        .unwrap();
    assert!(project_shell.is_writable(&project));
    assert!(
        !project_shell
            .spec()
            .readable_roots
            .contains(&canonical_home),
        "project shell sandbox must not include workstation_read_root: {:?}",
        project_shell.spec().readable_roots
    );

    // 2. Shell sandbox whose selected cwd IS `/mnt/workstation/notes` still includes it.
    let (_ws_cwd, ws_shell) = adapter
        .shell_execution_at(Path::new("/"), Path::new("/mnt/workstation/notes"))
        .unwrap();
    assert!(ws_shell.is_readable(&notes.join("journal.md")));
    assert!(!ws_shell.is_writable(&notes.join("journal.md")));

    // 3. Personal Root still reads `/mnt/workstation` through `HostDirFs` and `adapter.sandbox()`.
    assert!(
        adapter
            .sandbox()
            .unwrap()
            .is_readable(&notes.join("journal.md"))
    );
    let root = InProcessTransport::new(Arc::new(MountFs::from_live_namespace(ns)));
    root.call(Request::Walk {
        fid: Fid::ROOT,
        newfid: Fid::new(1),
        names: vec![
            "mnt".into(),
            "workstation".into(),
            "notes".into(),
            "journal.md".into(),
        ],
    })
    .await
    .unwrap();
    root.call(Request::Open {
        fid: Fid::new(1),
        mode: OpenMode::Read,
    })
    .await
    .unwrap();
    root.call(Request::Clunk { fid: Fid::new(1) })
        .await
        .unwrap();
}
