use super::*;
use alan_service_manager::FileserverGrantDir;
use clap::Parser;

async fn run_q(service: &Arc<PackageService>, action: QAction) -> Result<String> {
    run_with_service(service, QArgs { action }).await
}

async fn install_q(
    service: &Arc<PackageService>,
    name: Option<&str>,
    catalog_only: bool,
    path: &Path,
) -> Result<String> {
    run_q(
        service,
        QAction::Install {
            name: name.map(str::to_string),
            catalog_only,
            path: path.to_path_buf(),
        },
    )
    .await
}

async fn enable_q(
    service: &Arc<PackageService>,
    package_id: &str,
    access: Option<FileserverAccessArg>,
    allow_network: bool,
) -> Result<String> {
    run_q(
        service,
        QAction::Enable {
            package_id: package_id.to_string(),
            access,
            allow_network,
            grant_dirs: Vec::new(),
            allow_local_unix_sockets: false,
            mcp2fs: false,
            allow_calls: false,
            skills_only: false,
        },
    )
    .await
}

#[tokio::test]
async fn cli_q_install_list_sync_upgrade_and_uninstall_round_trip() {
    let service = PackageService::ephemeral().unwrap();
    let pkg_dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(pkg_dir.path().join("bin")).unwrap();
    std::fs::write(
        pkg_dir.path().join("alan-package.toml"),
        r#"
kind = "tool"
description = "CLI q test tool"

[tool]
name = "cli_probe"
description = "Probe tool"
entrypoint = "bin/probe.sh"
parameters = { type = "object" }
"#,
    )
    .unwrap();
    std::fs::write(
        pkg_dir.path().join("bin/probe.sh"),
        "#!/bin/sh\necho '{\"ok\":true}'\n",
    )
    .unwrap();

    let installed = install_q(&service, Some("cli-probe-pack"), false, pkg_dir.path())
        .await
        .unwrap();
    assert!(
        installed.starts_with("installed cli-probe-pack"),
        "{installed}"
    );

    let listing = run_q(&service, QAction::List { json: false })
        .await
        .unwrap();
    assert!(listing.contains("cli-probe-pack"), "{listing}");
    assert!(listing.contains("export=tool"), "{listing}");

    std::fs::write(
        pkg_dir.path().join("bin/probe.sh"),
        "#!/bin/sh\necho '{\"v\":2}'\n",
    )
    .unwrap();
    let synced = run_q(
        &service,
        QAction::Sync {
            name: Some("cli-probe-pack".to_string()),
            path: Some(pkg_dir.path().to_path_buf()),
        },
    )
    .await
    .unwrap();
    assert!(synced.starts_with("upgraded cli-probe-pack"), "{synced}");

    let uninstalled = run_q(
        &service,
        QAction::Uninstall {
            package_id: "cli-probe-pack".to_string(),
        },
    )
    .await
    .unwrap();
    assert!(uninstalled.starts_with("uninstalled"), "{uninstalled}");
}

#[tokio::test]
async fn cli_q_install_list_and_inspect_displays_fileserver_package() {
    let service = PackageService::ephemeral().unwrap();
    let pkg_dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(pkg_dir.path().join("bin")).unwrap();
    std::fs::write(
        pkg_dir.path().join("alan-package.toml"),
        r#"
schema_version = 1
kind = "fileserver"
version = "0.1.0"
description = "Demo fileserver plugin"

[fileserver]
id = "demo-fs"
entrypoint = "bin/demo-fs"
allow_network = true
network_domains = ["api.github.com"]
timeout_secs = 20
max_message_bytes = 65536

[fileserver.transport]
type = "stdio"
args = ["--serve"]
"#,
    )
    .unwrap();
    std::fs::write(pkg_dir.path().join("bin/demo-fs"), "#!/bin/sh\nexit 0\n").unwrap();

    let installed = install_q(&service, Some("demo-fileserver"), false, pkg_dir.path())
        .await
        .unwrap();
    assert!(
        installed.starts_with("installed demo-fileserver"),
        "{installed}"
    );

    let listing = run_q(&service, QAction::List { json: false })
        .await
        .unwrap();
    assert!(listing.contains("demo-fileserver"), "{listing}");
    assert!(listing.contains("export=fileserver"), "{listing}");
    assert!(
        listing.contains("fileserver=demo-fs(stdio)"),
        "expected fileserver summary in listing: {listing}"
    );

    let inspected = run_q(
        &service,
        QAction::Inspect {
            package_id: "demo-fileserver".to_string(),
            json: false,
        },
    )
    .await
    .unwrap();
    assert!(inspected.contains("export_kind: fileserver"), "{inspected}");
    assert!(inspected.contains("service_id: demo-fs"), "{inspected}");
    assert!(
        inspected.contains("srv_handle: /srv/demo-fs"),
        "{inspected}"
    );
    assert!(
        inspected.contains("mount_path: /mnt/demo-fs"),
        "{inspected}"
    );
    assert!(inspected.contains("transport: stdio"), "{inspected}");
    assert!(
        inspected.contains("network_domains: api.github.com"),
        "{inspected}"
    );
}

#[tokio::test]
async fn cli_q_install_auto_attaches_companion_skills_and_enable_disable_controls_runtime() {
    let service = PackageService::ephemeral().unwrap();
    let pkg_dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(pkg_dir.path().join("bin")).unwrap();
    std::fs::create_dir_all(pkg_dir.path().join("skills/guide")).unwrap();
    std::fs::write(
        pkg_dir.path().join("alan-package.toml"),
        r#"
schema_version = 1
kind = "fileserver"
version = "0.1.0"
[fileserver]
id = "guidefs"
entrypoint = "bin/guidefs"
allow_network = true
[fileserver.transport]
type = "stdio"
"#,
    )
    .unwrap();
    std::fs::write(pkg_dir.path().join("bin/guidefs"), "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::write(
        pkg_dir.path().join("skills/guide/SKILL.md"),
        "---\nname: guide\ndescription: Guide companion skill.\n---\nSetup guide.\n",
    )
    .unwrap();

    // 1. Default `alan q install` attaches Companion Skills (`SkillsOnly`) while keeping runtime inactive.
    let installed = install_q(&service, Some("guide-pack"), false, pkg_dir.path())
        .await
        .unwrap();
    assert!(
        installed.contains("root_skills: attached (guide)"),
        "{installed}"
    );
    assert!(installed.contains("runtime: inactive"), "{installed}");
    assert_eq!(
        service.root_binding("guide-pack").unwrap().unwrap().mode,
        RootBindingMode::SkillsOnly
    );

    let inspected = run_q(
        &service,
        QAction::Inspect {
            package_id: "guide-pack".to_string(),
            json: false,
        },
    )
    .await
    .unwrap();
    assert!(
        inspected.contains("root_binding: skills_only"),
        "{inspected}"
    );
    assert!(inspected.contains("companion_skills: guide"), "{inspected}");

    // 2. `enable` without escalation defaults to `ReadOnly` and `allow_network = false`.
    let enabled_ro = enable_q(&service, "guide-pack", None, false).await.unwrap();
    assert!(enabled_ro.contains("access=read_only"), "{enabled_ro}");
    assert!(enabled_ro.contains("allow_network=false"), "{enabled_ro}");

    // 3. Explicit `enable --access rw --allow-network` updates binding cleanly.
    let enabled_rw = enable_q(
        &service,
        "guide-pack",
        Some(FileserverAccessArg::ReadWrite),
        true,
    )
    .await
    .unwrap();
    assert!(enabled_rw.contains("access=read_write"), "{enabled_rw}");
    assert!(enabled_rw.contains("allow_network=true"), "{enabled_rw}");
    let list_rw = run_q(&service, QAction::List { json: false })
        .await
        .unwrap();
    assert!(list_rw.contains("root=active(rw,net)"), "{list_rw}");
    assert!(list_rw.contains("companion_skills=guide"), "{list_rw}");

    // 4. `disable --keep-skills` downgrades back to `skills_only`; `disable` removes binding.
    let kept = run_q(
        &service,
        QAction::Disable {
            package_id: "guide-pack".to_string(),
            keep_skills: true,
        },
    )
    .await
    .unwrap();
    assert!(kept.contains("skills_only"), "{kept}");
    assert_eq!(
        service.root_binding("guide-pack").unwrap().unwrap().mode,
        RootBindingMode::SkillsOnly
    );

    run_q(
        &service,
        QAction::Disable {
            package_id: "guide-pack".to_string(),
            keep_skills: false,
        },
    )
    .await
    .unwrap();
    assert!(service.root_binding("guide-pack").unwrap().is_none());

    // 5. `--catalog-only` skips auto-attaching Root binding.
    let cat_dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(cat_dir.path().join("bin")).unwrap();
    std::fs::create_dir_all(cat_dir.path().join("skills/helper")).unwrap();
    std::fs::write(
        cat_dir.path().join("alan-package.toml"),
        r#"
kind = "tool"
[tool]
name = "cat_tool"
description = "Cat"
entrypoint = "bin/t.sh"
parameters = { type = "object" }
"#,
    )
    .unwrap();
    std::fs::write(cat_dir.path().join("bin/t.sh"), "#!/bin/sh\necho '{}'\n").unwrap();
    std::fs::write(
        cat_dir.path().join("skills/helper/SKILL.md"),
        "---\nname: helper\ndescription: Helper.\n---\nBody.\n",
    )
    .unwrap();
    let cat_out = install_q(&service, Some("cat-pack"), true, cat_dir.path())
        .await
        .unwrap();
    assert!(cat_out.contains("catalog-only"), "{cat_out}");
    assert!(service.root_binding("cat-pack").unwrap().is_none());

    // Reinstalling the same or `--catalog-only` package preserves existing Active binding.
    let repo_packages =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../service-manager/packages");
    let gh_pkg = repo_packages.join("github-fileserver");
    install_q(&service, None, false, &gh_pkg).await.unwrap();
    enable_q(
        &service,
        "github-fileserver",
        Some(FileserverAccessArg::ReadWrite),
        true,
    )
    .await
    .unwrap();
    for catalog_only in [false, true] {
        let reinstall = install_q(&service, None, catalog_only, &gh_pkg)
            .await
            .unwrap();
        assert!(
            reinstall.contains("preserved (active(rw,net))"),
            "{reinstall}"
        );
        let preserved = service.root_binding("github-fileserver").unwrap().unwrap();
        assert_eq!(preserved.mode, RootBindingMode::Active);
        let fs = preserved.fileserver.unwrap();
        assert_eq!(fs.access, FileserverMountAccess::ReadWrite);
        assert!(fs.allow_network);
    }

    // Non-network tool `--allow-network` fails cleanly.
    assert!(enable_q(&service, "cat-pack", None, true).await.is_err());
}

#[derive(Parser)]
struct TestQCli {
    #[command(flatten)]
    q: QArgs,
}

#[tokio::test]
async fn cli_q_enable_fileserver_persists_grant_dirs_local_sockets_and_rejects_sensitive_paths() {
    let service = PackageService::ephemeral().unwrap();
    let pkg_dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(pkg_dir.path().join("bin")).unwrap();
    std::fs::write(
        pkg_dir.path().join("alan-package.toml"),
        r#"
schema_version = 1
kind = "fileserver"
version = "0.1.0"
[fileserver]
id = "slowpage"
entrypoint = "bin/slowpagefs"
allow_network = false
[fileserver.transport]
type = "stdio"
"#,
    )
    .unwrap();
    std::fs::write(pkg_dir.path().join("bin/slowpagefs"), "#!/bin/sh\nexit 0\n").unwrap();
    install_q(&service, Some("slowpage-fileserver"), false, pkg_dir.path())
        .await
        .unwrap();

    let data_root = tempfile::tempdir().unwrap();
    let ro_dir = std::fs::canonicalize(data_root.path().join("ro-data"))
        .ok()
        .unwrap_or_else(|| {
            let p = data_root.path().join("ro-data");
            std::fs::create_dir_all(&p).unwrap();
            std::fs::canonicalize(p).unwrap()
        });
    let rw_dir = {
        let p = data_root.path().join("rw-data");
        std::fs::create_dir_all(&p).unwrap();
        std::fs::canonicalize(p).unwrap()
    };

    // Parse repeatable `--grant-dir` and `--allow-local-unix-sockets` via Clap.
    let parsed = TestQCli::try_parse_from([
        "q",
        "enable",
        "slowpage-fileserver",
        "--access",
        "rw",
        "--grant-dir",
        &format!("{}:ro", ro_dir.display()),
        "--grant-dir",
        &format!("{}:rw", rw_dir.display()),
        "--allow-local-unix-sockets",
    ])
    .unwrap();
    let out = run_with_service(&service, parsed.q).await.unwrap();
    assert!(out.contains("grant_dirs=2"), "{out}");
    assert!(out.contains("allow_local_unix_sockets=true"), "{out}");

    let binding = service
        .root_binding("slowpage-fileserver")
        .unwrap()
        .unwrap();
    let fs = binding.fileserver.unwrap();
    assert_eq!(fs.access, FileserverMountAccess::ReadWrite);
    assert!(fs.allow_local_unix_sockets);
    assert_eq!(
        fs.grant_dirs,
        vec![
            FileserverGrantDir {
                path: ro_dir.clone(),
                access: FileserverMountAccess::ReadOnly,
            },
            FileserverGrantDir {
                path: rw_dir.clone(),
                access: FileserverMountAccess::ReadWrite,
            },
        ]
    );

    let inspected = run_q(
        &service,
        QAction::Inspect {
            package_id: "slowpage-fileserver".to_string(),
            json: false,
        },
    )
    .await
    .unwrap();
    assert!(
        inspected.contains("root_fileserver_allow_local_unix_sockets: true"),
        "{inspected}"
    );
    assert!(
        inspected.contains(&format!("{}:ro", ro_dir.display())),
        "{inspected}"
    );
    assert!(
        inspected.contains(&format!("{}:rw", rw_dir.display())),
        "{inspected}"
    );

    // Sensitive paths (`~`, `/`, `/etc`, `~/Library`, `~/.ssh`) must fail closed at `q enable`.
    for bad in ["~", "/", "/etc"] {
        let err = run_q(
            &service,
            QAction::Enable {
                package_id: "slowpage-fileserver".to_string(),
                access: Some(FileserverAccessArg::ReadOnly),
                allow_network: false,
                grant_dirs: vec![format!("{bad}:ro")],
                allow_local_unix_sockets: false,
                mcp2fs: false,
                allow_calls: false,
                skills_only: false,
            },
        )
        .await
        .unwrap_err();
        assert!(
            err.to_string().contains("invalid `--grant-dir`"),
            "expected fail-closed grant-dir error for `{bad}`: {err:#}"
        );
    }
    if let Some(home) = dirs::home_dir() {
        for rel in ["Library", "Library/Keychains", ".ssh"] {
            let candidate = home.join(rel);
            if candidate.exists() {
                assert!(
                    run_q(
                        &service,
                        QAction::Enable {
                            package_id: "slowpage-fileserver".to_string(),
                            access: Some(FileserverAccessArg::ReadOnly),
                            allow_network: false,
                            grant_dirs: vec![candidate.display().to_string()],
                            allow_local_unix_sockets: false,
                            mcp2fs: false,
                            allow_calls: false,
                            skills_only: false,
                        },
                    )
                    .await
                    .is_err(),
                    "must reject sensitive path {}",
                    candidate.display()
                );
            }
        }
    }
}
