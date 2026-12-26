use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use alan_service_manager::{
    CredentialProbe, FileserverGrantDir, FileserverMountAccess, PackageRiskFlag, PackageService,
    RootBindingMode,
};
use anyhow::Result;
use clap::Parser;
use serde_json::{Value, json};

use super::*;

#[derive(Parser)]
struct QCli {
    #[command(flatten)]
    q: QArgs,
}

#[derive(Debug, Default)]
struct TestCredentialProbe(Mutex<BTreeSet<String>>);

impl TestCredentialProbe {
    fn set(&self, id: &str) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_string());
    }
}

impl CredentialProbe for TestCredentialProbe {
    fn has_credential(&self, credential_id: &str) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(credential_id)
    }
}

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
            allow_network: false,
            expected_tree_sha256: None,
            json: false,
            source: path.to_string_lossy().into_owned(),
        },
    )
    .await
}

async fn enable_q(
    service: &Arc<PackageService>,
    package_id: &str,
    access: Option<ServiceAccessArg>,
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
            manuals_only: false,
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
schema_version = 2
description = "CLI q test tool"

[[commands]]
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
    assert!(listing.contains("facets=commands"), "{listing}");
    assert!(listing.contains("commands=cli_probe"), "{listing}");

    std::fs::write(
        pkg_dir.path().join("bin/probe.sh"),
        "#!/bin/sh\necho '{\"v\":2}'\n",
    )
    .unwrap();
    let synced = run_q(
        &service,
        QAction::Sync {
            name: Some("cli-probe-pack".to_string()),
            locked: false,
            lock_file: None,
            json: false,
            path: Some(pkg_dir.path().to_path_buf()),
        },
    )
    .await
    .unwrap();
    assert!(synced.starts_with("upgraded cli-probe-pack"), "{synced}");

    // Unlocked `alan q sync --json` emits structured JSON both with and without `<path>`.
    std::fs::write(
        pkg_dir.path().join("bin/probe.sh"),
        "#!/bin/sh\necho '{\"v\":3}'\n",
    )
    .unwrap();
    let synced_path_json = run_q(
        &service,
        QAction::Sync {
            name: Some("cli-probe-pack".to_string()),
            locked: false,
            lock_file: None,
            json: true,
            path: Some(pkg_dir.path().to_path_buf()),
        },
    )
    .await
    .unwrap();
    let parsed_path: Value = serde_json::from_str(&synced_path_json).unwrap();
    assert_eq!(parsed_path["action"], "sync");
    assert_eq!(parsed_path["locked"], false);
    assert_eq!(parsed_path["package"]["id"], "cli-probe-pack");

    let synced_catalog_json = run_q(
        &service,
        QAction::Sync {
            name: None,
            locked: false,
            lock_file: None,
            json: true,
            path: None,
        },
    )
    .await
    .unwrap();
    let parsed_catalog: Value = serde_json::from_str(&synced_catalog_json).unwrap();
    assert_eq!(parsed_catalog["action"], "sync");
    assert_eq!(parsed_catalog["locked"], false);
    assert!(parsed_catalog["catalog"]["packages"]["cli-probe-pack"].is_object());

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
async fn cli_q_handles_composable_v2_package_and_secret_readiness_without_leaking_secrets() {
    let service = PackageService::ephemeral().unwrap();
    let probe = Arc::new(TestCredentialProbe::default());
    service.set_credential_probe(probe.clone());

    let pkg_dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(pkg_dir.path().join("bin")).unwrap();
    std::fs::create_dir_all(pkg_dir.path().join("skills/guide")).unwrap();
    std::fs::write(
        pkg_dir.path().join("alan-package.toml"),
        r#"
schema_version = 2
version = "0.2.0"
description = "Composable demo package"

[manuals]
paths = ["skills/guide"]

[[commands]]
name = "demo_cli"
description = "Demo CLI helper"
entrypoint = "bin/demo-cli"
arguments = "argv"
allow_network = true
network_domains = ["api.example.com"]
required_secrets = [{ env = "DEMO_API_TOKEN", credential_id = "demo-api-token" }]

[[services]]
id = "demo-fs"
protocol = "ap"
entrypoint = "bin/demo-fs"
allow_network = true
network_domains = ["api.example.com"]
timeout_secs = 20
max_message_bytes = 65536

[services.transport]
type = "stdio"
args = ["--serve"]
"#,
    )
    .unwrap();
    std::fs::write(
        pkg_dir.path().join("bin/demo-cli"),
        "#!/bin/sh\necho '{}'\n",
    )
    .unwrap();
    std::fs::write(pkg_dir.path().join("bin/demo-fs"), "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::write(
        pkg_dir.path().join("skills/guide/SKILL.md"),
        "---\nname: guide\ndescription: Composable guide manual.\n---\nDetailed manual.\n",
    )
    .unwrap();

    // 1. Install auto-attaches read-only `manuals` and keeps runtime inactive.
    let installed = install_q(&service, Some("demo-pack"), false, pkg_dir.path())
        .await
        .unwrap();
    assert!(
        installed.contains("root_manuals: attached (guide)"),
        "{installed}"
    );
    assert!(installed.contains("runtime: inactive"), "{installed}");
    assert_eq!(
        service.root_binding("demo-pack").unwrap().unwrap().mode,
        RootBindingMode::Manuals
    );

    // 2. Inspect shows facets + secret readiness (`present=false`, then `present=true`).
    let before = run_q(
        &service,
        QAction::Inspect {
            package_id: "demo-pack".to_string(),
            json: false,
        },
    )
    .await
    .unwrap();
    assert!(
        before.contains("facets: manuals, commands, fileserver"),
        "{before}"
    );
    assert!(before.contains("root_binding: manuals"), "{before}");
    assert!(before.contains("service_id: demo-fs"), "{before}");
    assert!(before.contains("srv_handle: /srv/demo-fs"), "{before}");
    assert!(before.contains("mount_path: /mnt/demo-fs"), "{before}");
    assert!(
        before.contains("demo-api-token (env=DEMO_API_TOKEN, kind=secret, present=false)"),
        "{before}"
    );

    probe.set("demo-api-token");
    let after = run_q(
        &service,
        QAction::Inspect {
            package_id: "demo-pack".to_string(),
            json: true,
        },
    )
    .await
    .unwrap();
    let parsed: Value = serde_json::from_str(&after).unwrap();
    assert_eq!(
        parsed["status"]["secrets"][0]["credential_id"],
        "demo-api-token"
    );
    assert_eq!(parsed["status"]["secrets"][0]["present"], true);

    // 3. Enable defaults to read_only + allow_network=false, then upgrades cleanly to rw+net.
    let enabled_ro = enable_q(&service, "demo-pack", None, false).await.unwrap();
    assert!(enabled_ro.contains("access=read_only"), "{enabled_ro}");
    assert!(enabled_ro.contains("allow_network=false"), "{enabled_ro}");

    let enabled_rw = enable_q(
        &service,
        "demo-pack",
        Some(ServiceAccessArg::ReadWrite),
        true,
    )
    .await
    .unwrap();
    assert!(enabled_rw.contains("access=read_write"), "{enabled_rw}");
    assert!(enabled_rw.contains("allow_network=true"), "{enabled_rw}");

    let list_out = run_q(&service, QAction::List { json: false })
        .await
        .unwrap();
    assert!(list_out.contains("root=active(rw,net)"), "{list_out}");
    assert!(
        list_out.contains("facets=manuals,commands,fileserver"),
        "{list_out}"
    );

    // 4. `disable --keep-manuals` downgrades back to `manuals`; `disable` removes binding.
    let kept = run_q(
        &service,
        QAction::Disable {
            package_id: "demo-pack".to_string(),
            keep_manuals: true,
        },
    )
    .await
    .unwrap();
    assert!(
        kept.contains("downgraded `demo-pack` to `manuals`"),
        "{kept}"
    );
    assert_eq!(
        service.root_binding("demo-pack").unwrap().unwrap().mode,
        RootBindingMode::Manuals
    );

    run_q(
        &service,
        QAction::Disable {
            package_id: "demo-pack".to_string(),
            keep_manuals: false,
        },
    )
    .await
    .unwrap();
    assert!(service.root_binding("demo-pack").unwrap().is_none());
}

#[tokio::test]
async fn cli_q_retires_mcp2fs_flags_accepts_uniform_access_and_surfaces_unpinned_runner() {
    // `--mcp2fs` and `--allow-calls` special cases are completely retired.
    assert!(QCli::try_parse_from(["q", "enable", "example", "--mcp2fs"]).is_err());
    assert!(QCli::try_parse_from(["q", "enable", "example", "--allow-calls"]).is_err());

    // `--manuals-only` works alongside legacy `--skills-only` alias, and `--keep-manuals` / `--keep-skills`.
    assert!(matches!(
        QCli::try_parse_from(["q", "enable", "example", "--manuals-only"])
            .unwrap()
            .q
            .action,
        QAction::Enable {
            manuals_only: true,
            ..
        }
    ));
    assert!(matches!(
        QCli::try_parse_from(["q", "enable", "example", "--skills-only"])
            .unwrap()
            .q
            .action,
        QAction::Enable {
            manuals_only: true,
            ..
        }
    ));
    assert!(matches!(
        QCli::try_parse_from(["q", "disable", "example", "--keep-manuals"])
            .unwrap()
            .q
            .action,
        QAction::Disable {
            keep_manuals: true,
            ..
        }
    ));
    assert!(matches!(
        QCli::try_parse_from(["q", "disable", "example", "--keep-skills"])
            .unwrap()
            .q
            .action,
        QAction::Disable {
            keep_manuals: true,
            ..
        }
    ));

    // Importing `mcp.json` with `npx -y` flags `unpinned_runner` and uses uniform `--access ro|rw`.
    let packages = PackageService::ephemeral().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let mcp_json_path = temp.path().join("mcp.json");
    std::fs::write(
        &mcp_json_path,
        r#"{
  "mcpServers": {
    "demo-npx": {
      "command": "npx",
      "args": ["-y", "@example/mcp-server"]
    }
  }
}"#,
    )
    .unwrap();

    let installed = install_q(&packages, None, false, &mcp_json_path)
        .await
        .unwrap();
    assert!(installed.contains("installed demo-npx"), "{installed}");
    assert!(installed.contains("unpinned_runner"), "{installed}");
    assert!(packages.root_binding("demo-npx").unwrap().is_none());

    let record = packages.resolve("demo-npx").unwrap();
    assert!(record.has_risk(PackageRiskFlag::UnpinnedRunner));

    // Uniform `q enable demo-npx` activates read-only `/mnt/mcp/demo-npx`.
    let ro_out = enable_q(&packages, "demo-npx", None, false).await.unwrap();
    assert!(ro_out.contains("/mnt/mcp/demo-npx"), "{ro_out}");
    assert!(ro_out.contains("access=read_only"), "{ro_out}");
    assert!(ro_out.contains("risk=unpinned_runner"), "{ro_out}");

    let binding_ro = packages.root_binding("demo-npx").unwrap().unwrap();
    assert_eq!(binding_ro.mode, RootBindingMode::Active);
    assert_eq!(binding_ro.access, FileserverMountAccess::ReadOnly);

    // Uniform `q enable demo-npx --access rw` upgrades to read-write `/mnt/mcp/demo-npx`.
    let rw_action = QCli::try_parse_from(["q", "enable", "demo-npx", "--access", "rw"])
        .unwrap()
        .q
        .action;
    let rw_out = run_q(&packages, rw_action).await.unwrap();
    assert!(rw_out.contains("access=read_write"), "{rw_out}");
    let binding_rw = packages.root_binding("demo-npx").unwrap().unwrap();
    assert_eq!(binding_rw.mode, RootBindingMode::Active);
    assert_eq!(binding_rw.access, FileserverMountAccess::ReadWrite);

    let list_json = run_q(&packages, QAction::List { json: true })
        .await
        .unwrap();
    let parsed: Vec<Value> = serde_json::from_str(&list_json).unwrap();
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0]["id"], "demo-npx");
    assert_eq!(parsed[0]["facets"], json!(["mcp_bridge"]));
    assert_eq!(parsed[0]["risk_flags"], json!(["unpinned_runner"]));
    assert_eq!(parsed[0]["root_binding"], "active(rw)");
    assert_eq!(parsed[0]["services"][0]["mount_path"], "/mnt/mcp/demo-npx");

    let inspect_text = run_q(
        &packages,
        QAction::Inspect {
            package_id: "demo-npx".to_string(),
            json: false,
        },
    )
    .await
    .unwrap();
    assert!(
        inspect_text.contains("risk_flags: unpinned_runner"),
        "{inspect_text}"
    );
    assert!(
        inspect_text.contains("mount_path: /mnt/mcp/demo-npx"),
        "{inspect_text}"
    );
}

#[tokio::test]
async fn cli_q_preserves_active_binding_on_reinstall_and_honors_catalog_only() {
    let service = PackageService::ephemeral().unwrap();
    let repo_packages =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../service-manager/packages");
    let gh_pkg = repo_packages.join("github-fileserver");
    install_q(&service, None, false, &gh_pkg).await.unwrap();
    enable_q(
        &service,
        "github-fileserver",
        Some(ServiceAccessArg::ReadWrite),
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
        assert_eq!(preserved.access, FileserverMountAccess::ReadWrite);
        assert!(preserved.allow_network);
    }

    // Enabling preserves pre-existing host_grant_ids and allowed_mounts on the binding.
    service
        .bind_for_root(
            "github-fileserver",
            RootBindingMode::Active,
            Some(alan_service_manager::RootActivationOptions {
                access: FileserverMountAccess::ReadOnly,
                allow_network: false,
                host_grant_ids: vec!["repo-grant".to_string()],
                allowed_mounts: vec!["/mnt/github".to_string()],
                ..Default::default()
            }),
        )
        .unwrap();
    enable_q(
        &service,
        "github-fileserver",
        Some(ServiceAccessArg::ReadWrite),
        true,
    )
    .await
    .unwrap();
    let updated = service.root_binding("github-fileserver").unwrap().unwrap();
    assert_eq!(updated.host_grant_ids, vec!["repo-grant".to_string()]);
    assert_eq!(updated.allowed_mounts, vec!["/mnt/github".to_string()]);

    // `--catalog-only` skips auto-attaching Root binding.
    let cat_dir = tempfile::tempdir().unwrap();
    std::fs::write(
        cat_dir.path().join("SKILL.md"),
        "---\nname: bare-manual\ndescription: Bare manual package.\n---\nBody.\n",
    )
    .unwrap();
    let cat_out = install_q(&service, Some("bare-manual"), true, cat_dir.path())
        .await
        .unwrap();
    assert!(cat_out.contains("catalog-only"), "{cat_out}");
    assert!(service.root_binding("bare-manual").unwrap().is_none());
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
    let ro_dir = {
        let p = data_root.path().join("ro-data");
        std::fs::create_dir_all(&p).unwrap();
        std::fs::canonicalize(p).unwrap()
    };
    let rw_dir = {
        let p = data_root.path().join("rw-data");
        std::fs::create_dir_all(&p).unwrap();
        std::fs::canonicalize(p).unwrap()
    };

    // Parse repeatable `--grant-dir` and `--allow-local-unix-sockets` via Clap.
    let parsed = QCli::try_parse_from([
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
    assert_eq!(binding.access, FileserverMountAccess::ReadWrite);
    assert!(binding.allow_local_unix_sockets);
    assert_eq!(
        binding.grant_dirs,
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
        inspected.contains("root_allow_local_unix_sockets: true"),
        "{inspected}"
    );
    assert!(
        inspected.contains(&format!(
            "root_grant_dirs: {}:ro, {}:rw",
            ro_dir.display(),
            rw_dir.display()
        )),
        "{inspected}"
    );

    // Sensitive paths (`~`, `/`, `/etc`, `~/Library`, `~/.ssh`) must fail closed at `q enable`.
    for bad in ["~", "/", "/etc"] {
        let err = run_q(
            &service,
            QAction::Enable {
                package_id: "slowpage-fileserver".to_string(),
                access: Some(ServiceAccessArg::ReadOnly),
                allow_network: false,
                grant_dirs: vec![format!("{bad}:ro")],
                allow_local_unix_sockets: false,
                manuals_only: false,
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
                            access: Some(ServiceAccessArg::ReadOnly),
                            allow_network: false,
                            grant_dirs: vec![candidate.display().to_string()],
                            allow_local_unix_sockets: false,
                            manuals_only: false,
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

#[tokio::test]
async fn cli_q_reimporting_bound_mcp_json_holds_capability_expansion_for_approval() {
    let service = PackageService::ephemeral().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let mcp_path = temp.path().join("mcp.json");

    // 1. Install offline stdio MCP server and activate it.
    std::fs::write(
        &mcp_path,
        r#"{
  "mcpServers": {
    "demo-mcp": {
      "command": "/bin/sh",
      "args": ["-c", "exit 0"]
    }
  }
}"#,
    )
    .unwrap();
    let installed = install_q(&service, None, false, &mcp_path).await.unwrap();
    assert!(installed.contains("installed demo-mcp"), "{installed}");
    enable_q(&service, "demo-mcp", None, false).await.unwrap();
    let rev_before = service.resolve("demo-mcp").unwrap().revision;

    // 2. Re-importing an updated mcp.json that widens network capabilities must HOLD for approval.
    std::fs::write(
        &mcp_path,
        r#"{
  "mcpServers": {
    "demo-mcp": {
      "url": "https://mcp.example.test/sse"
    }
  }
}"#,
    )
    .unwrap();
    let reimport = install_q(&service, None, false, &mcp_path).await.unwrap();
    assert!(
        reimport.contains("UPGRADE HELD"),
        "expected UPGRADE HELD in re-import output:\n{reimport}"
    );
    assert!(
        reimport.contains("alan q approve"),
        "expected approve hint in re-import output:\n{reimport}"
    );

    // Installed revision and Active binding remain untouched while held.
    let current = service.resolve("demo-mcp").unwrap();
    assert_eq!(current.revision, rev_before);
    assert_eq!(
        service.root_binding("demo-mcp").unwrap().unwrap().mode,
        RootBindingMode::Active
    );

    // `inspect` reports `upgrade_held: true` with the staged review id.
    let status = service.package_status_doc("demo-mcp").unwrap();
    assert!(status.upgrade_held);
    let staged_id = status.pending_upgrade_id.expect("pending staged review id");
    let inspected = run_q(
        &service,
        QAction::Inspect {
            package_id: "demo-mcp".to_string(),
            json: false,
        },
    )
    .await
    .unwrap();
    assert!(
        inspected.contains(&format!(
            "upgrade_held: true (pending_upgrade_id={staged_id})"
        )),
        "{inspected}"
    );

    // 3. Explicit approval commits the expanded revision cleanly while preserving `mcp_json` source_kind & Active binding.
    let approved = run_q(
        &service,
        QAction::Approve {
            staged_id,
            expected_tree_sha256: None,
            json: false,
        },
    )
    .await
    .unwrap();
    assert!(approved.contains("demo-mcp"), "{approved}");
    let updated = service.resolve("demo-mcp").unwrap();
    assert_ne!(updated.revision, rev_before);
    assert_eq!(updated.source_kind, "mcp_json");
    assert_eq!(
        service.root_binding("demo-mcp").unwrap().unwrap().mode,
        RootBindingMode::Active
    );
}

#[tokio::test]
async fn cli_q_install_mcp_json_allow_network_opt_in_requires_separate_enable_grant() {
    let service = PackageService::ephemeral().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let mcp_path = temp.path().join("mcp.json");
    std::fs::write(
        &mcp_path,
        r#"{
  "mcpServers": {
    "net-stdio-mcp": {
      "command": "npx",
      "args": ["-y", "@example/net-mcp"]
    }
  }
}"#,
    )
    .unwrap();

    // 1. `alan q install ./mcp.json --allow-network` declares network capability in Catalog state.
    let parsed = QCli::try_parse_from([
        "q",
        "install",
        mcp_path.to_str().unwrap(),
        "--allow-network",
    ])
    .unwrap();
    let installed = run_with_service(&service, parsed.q).await.unwrap();
    assert!(installed.contains("installed net-stdio-mcp"), "{installed}");
    assert!(service.root_binding("net-stdio-mcp").unwrap().is_none());
    let record = service.resolve("net-stdio-mcp").unwrap();
    assert!(record.facets.allows_network());

    // 2. Enabling without `--allow-network` keeps network off until explicitly granted.
    let ro_out = enable_q(&service, "net-stdio-mcp", None, false)
        .await
        .unwrap();
    assert!(ro_out.contains("allow_network=false"), "{ro_out}");
    assert!(
        !service
            .root_binding("net-stdio-mcp")
            .unwrap()
            .unwrap()
            .allow_network
    );

    // 3. Explicit `alan q enable net-stdio-mcp --allow-network` now succeeds.
    let net_out = enable_q(&service, "net-stdio-mcp", None, true)
        .await
        .unwrap();
    assert!(net_out.contains("allow_network=true"), "{net_out}");
    assert!(
        service
            .root_binding("net-stdio-mcp")
            .unwrap()
            .unwrap()
            .allow_network
    );

    // 4. Passing `--allow-network` for a local directory package fails closed.
    let dir_pkg = temp.path().join("dir-pkg");
    std::fs::create_dir_all(&dir_pkg).unwrap();
    let err = run_q(
        &service,
        QAction::Install {
            name: None,
            catalog_only: false,
            allow_network: true,
            expected_tree_sha256: None,
            json: false,
            source: dir_pkg.to_string_lossy().into_owned(),
        },
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("mcp.json"), "{err}");
}

#[tokio::test]
async fn cli_q_sync_local_holds_capability_expansion_in_text_and_json_modes() {
    let service = PackageService::ephemeral().unwrap();
    let pkg_dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(pkg_dir.path().join("bin")).unwrap();
    std::fs::write(
        pkg_dir.path().join("alan-package.toml"),
        r#"
schema_version = 2
description = "Offline command pack"

[[commands]]
name = "sync_probe"
description = "Offline probe"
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

    install_q(&service, Some("sync-hold-pack"), false, pkg_dir.path())
        .await
        .unwrap();
    enable_q(&service, "sync-hold-pack", None, false)
        .await
        .unwrap();
    let rev_before = service.resolve("sync-hold-pack").unwrap().revision;

    // Expand manifest with a second command + outbound network domain.
    std::fs::write(
        pkg_dir.path().join("alan-package.toml"),
        r#"
schema_version = 2
description = "Expanded command pack"

[[commands]]
name = "sync_probe"
description = "Offline probe"
entrypoint = "bin/probe.sh"
parameters = { type = "object" }

[[commands]]
name = "sync_net"
description = "Network probe"
entrypoint = "bin/probe.sh"
allow_network = true
network_domains = ["api.example.com"]
parameters = { type = "object" }
"#,
    )
    .unwrap();

    let text_out = run_q(
        &service,
        QAction::Sync {
            name: Some("sync-hold-pack".to_string()),
            locked: false,
            lock_file: None,
            json: false,
            path: Some(pkg_dir.path().to_path_buf()),
        },
    )
    .await
    .unwrap();
    assert!(text_out.contains("UPGRADE HELD"), "{text_out}");
    assert!(text_out.contains("alan q approve"), "{text_out}");
    assert_eq!(
        service.resolve("sync-hold-pack").unwrap().revision,
        rev_before
    );

    let json_out = run_q(
        &service,
        QAction::Sync {
            name: Some("sync-hold-pack".to_string()),
            locked: false,
            lock_file: None,
            json: true,
            path: Some(pkg_dir.path().to_path_buf()),
        },
    )
    .await
    .unwrap();
    let parsed: Value = serde_json::from_str(&json_out).unwrap();
    assert_eq!(parsed["action"], "upgrade_held");
    assert_eq!(parsed["locked"], false);
    assert_eq!(parsed["staged_review"]["package_id"], "sync-hold-pack");
    let staged_id = parsed["staged_id"].as_str().unwrap().to_string();
    assert!(staged_id.starts_with("stg-"), "{staged_id}");

    run_q(
        &service,
        QAction::Approve {
            staged_id,
            expected_tree_sha256: None,
            json: false,
        },
    )
    .await
    .unwrap();
    assert_ne!(
        service.resolve("sync-hold-pack").unwrap().revision,
        rev_before
    );
    assert_eq!(
        service
            .root_binding("sync-hold-pack")
            .unwrap()
            .unwrap()
            .mode,
        RootBindingMode::Active
    );
}
