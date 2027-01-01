use std::any::Any;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Weak};

use alan_ap::{ErrorCode, Fid, FileKind, InProcessTransport, OpenMode};
use alan_kernel::{Access, LiveNamespace, Namespace, Pid, SrvFs};
use alan_shell::Shell;

use super::*;
use crate::{BootManifest, FileserverManager, HostMountExport, HostMountService, PackageService};

#[derive(Debug)]
struct StubWorkstationExport {
    scans: AtomicUsize,
    hints: Vec<CatalogWorkstationRepoHint>,
}

impl HostMountExport for StubWorkstationExport {
    fn file_tree(&self) -> InProcessTransport {
        InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::empty()))
    }

    fn revoke(&self) {}

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn is_layer1_excluded(&self, relative_path: &[String]) -> bool {
        relative_path
            .first()
            .is_some_and(|first| matches!(first.as_str(), "Library" | ".ssh" | "private-secret"))
    }

    fn discover_workstation_repositories(&self) -> Vec<CatalogWorkstationRepoHint> {
        self.scans.fetch_add(1, Ordering::SeqCst);
        self.hints.clone()
    }
}

fn build_test_catalog(
    hints: Vec<CatalogWorkstationRepoHint>,
    mount_workstation: bool,
) -> (Arc<CatalogService>, Arc<HostMountService>) {
    let host_mount = HostMountService::unavailable();
    let root_ns = LiveNamespace::new(Namespace::new());
    host_mount.register_process(Pid::new(10), root_ns);
    if mount_workstation {
        let export: Arc<dyn HostMountExport> = Arc::new(StubWorkstationExport {
            scans: AtomicUsize::new(0),
            hints,
        });
        host_mount
            .project_workstation_read_root(Pid::new(10), export)
            .unwrap();
    }

    let packages = PackageService::in_memory();
    let srvfs = Arc::new(SrvFs::new());
    let fileserver_manager = Arc::new(FileserverManager::new(Arc::clone(&packages), srvfs));
    let manager_state = Arc::new(tokio::sync::Mutex::new(ManagerState::new(
        BootManifest::system().unwrap(),
    )));

    let mut sys = Namespace::new();
    sys.mount(
        "/mnt/route",
        InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::empty())),
        Access::ReadOnly,
    );
    sys.mount(
        "/mnt/my-app",
        InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::empty())),
        Access::ReadWrite,
    );
    let system_namespace = LiveNamespace::new(sys);
    let catalog = CatalogService::new(
        Arc::clone(&host_mount),
        fileserver_manager,
        packages,
        manager_state,
        system_namespace.clone(),
        Weak::new(),
        Weak::new(),
    );
    system_namespace.replace_mount(MOUNT_PATH, catalog.mount_transport(), Access::ReadOnly);
    (catalog, host_mount)
}

#[tokio::test]
async fn concurrent_catalog_clients_share_one_workstation_scan() {
    let (catalog, service) = build_test_catalog(
        vec![CatalogWorkstationRepoHint {
            relative_path: vec!["Projects".into(), "one".into()],
            markers: vec!["git".into()],
        }],
        true,
    );
    let (_, export) = service.active_workstation_export().unwrap();
    let stub = export
        .as_any()
        .downcast_ref::<StubWorkstationExport>()
        .unwrap();
    let (first, second) = tokio::join!(catalog.repositories(), catalog.repositories());
    assert_eq!(first.1.len(), 1);
    assert_eq!(first.1, second.1);
    assert_eq!(stub.scans.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn catalog_fs_exposes_logical_metadata_and_rejects_all_mutations() {
    let (catalog, host_mount) = build_test_catalog(
        vec![
            CatalogWorkstationRepoHint {
                relative_path: vec!["Developer".into(), "alan".into()],
                markers: vec!["git".into(), "cargo".into()],
            },
            // Layer 1 hints must be dropped defensively even if an export yielded one.
            CatalogWorkstationRepoHint {
                relative_path: vec![".ssh".into(), "keys".into()],
                markers: vec!["git".into()],
            },
            CatalogWorkstationRepoHint {
                relative_path: vec!["private-secret".into(), "vault".into()],
                markers: vec!["git".into()],
            },
        ],
        true,
    );

    let fs = catalog.file_server();
    let shell = Shell::new(InProcessTransport::new(Arc::clone(&fs)));

    let root_entries = shell.ls("/").await.unwrap();
    assert_eq!(
        root_entries,
        vec![
            "fileservers.json",
            "packages.json",
            "repos",
            "repos.json",
            "services.json",
            "summary.json",
            "workstreams.json",
        ]
    );

    let repo_ids = shell.ls("/repos").await.unwrap();
    assert_eq!(repo_ids, vec!["developer-alan"]);

    let repo_doc: CatalogRepositoryEntry =
        serde_json::from_slice(&shell.cat("/repos/developer-alan").await.unwrap()).unwrap();
    assert_eq!(repo_doc.id, "developer-alan");
    assert_eq!(repo_doc.name, "alan");
    assert_eq!(repo_doc.catalog_path, "/mnt/catalog/repos/developer-alan");
    assert_eq!(repo_doc.workstation_path, "/mnt/workstation/Developer/alan");
    assert_eq!(repo_doc.relative_path, vec!["Developer", "alan"]);
    assert_eq!(repo_doc.markers, vec!["cargo", "git"]);

    let fileservers_doc: CatalogFileserversDocument =
        serde_json::from_slice(&shell.cat("/fileservers.json").await.unwrap()).unwrap();
    assert!(
        fileservers_doc
            .fileservers
            .iter()
            .any(|fs| fs.mount_path == "/mnt/catalog" && fs.kind == "system")
    );
    assert!(
        fileservers_doc
            .fileservers
            .iter()
            .any(|fs| fs.mount_path == "/mnt/my-app" && fs.kind == "mounted")
    );

    let services_doc: CatalogServicesDocument =
        serde_json::from_slice(&shell.cat("/services.json").await.unwrap()).unwrap();
    assert!(
        services_doc
            .boot_units
            .iter()
            .any(|unit| unit.name == "root-agent")
    );

    // Every mutation path fails closed with NoAccess.
    let fid = Fid::new(10);
    fs.walk(Fid::ROOT, fid, &["summary.json".into()])
        .await
        .unwrap();
    assert!(!fs.stat(fid).await.unwrap().writable);
    assert_eq!(
        fs.open(fid, OpenMode::Write).await,
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(
        fs.open(fid, OpenMode::ReadWrite).await,
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(fs.write(fid, 0, b"tamper").await, Err(ErrorCode::NoAccess));
    assert_eq!(
        fs.create(Fid::ROOT, Fid::new(11), "evil", FileKind::File)
            .await,
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(fs.remove(fid).await, Err(ErrorCode::NoAccess));
    fs.clunk(fid).await.unwrap();

    // Revoking workstation grant immediately empties repository discovery.
    host_mount
        .revoke(crate::WORKSTATION_GRANT_ID, "test")
        .unwrap();
    let repos_after: CatalogReposDocument =
        serde_json::from_slice(&shell.cat("/repos.json").await.unwrap()).unwrap();
    assert!(!repos_after.workstation_read_root.active);
    assert!(repos_after.repositories.is_empty());
}

#[tokio::test]
async fn resolve_workstation_target_translates_catalog_entries_and_rejects_layer1() {
    let (catalog, _) = build_test_catalog(
        vec![
            CatalogWorkstationRepoHint {
                relative_path: vec!["Developer".into(), "a-b".into()],
                markers: vec!["git".into()],
            },
            // Slug collision with `Developer/a-b` vs `Developer/a.b` must disambiguate cleanly.
            CatalogWorkstationRepoHint {
                relative_path: vec!["Developer".into(), "a.b".into()],
                markers: vec!["cargo".into()],
            },
        ],
        true,
    );

    let (_, repos) = catalog.repositories().await;
    assert_eq!(repos.len(), 2);
    assert_ne!(repos[0].id, repos[1].id);
    let target_repo = repos
        .iter()
        .find(|repo| repo.relative_path == vec!["Developer", "a-b"])
        .unwrap();

    let resolved = catalog
        .resolve_workstation_target(&target_repo.catalog_path)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resolved.workstation_path, "/mnt/workstation/Developer/a-b");
    assert_eq!(resolved.relative_path, vec!["Developer", "a-b"]);
    assert_eq!(
        resolved.catalog_repo_id.as_deref(),
        Some(target_repo.id.as_str())
    );

    let nested = catalog
        .resolve_workstation_target(&format!("{}/crates/kernel", target_repo.catalog_path))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        nested.workstation_path,
        "/mnt/workstation/Developer/a-b/crates/kernel"
    );
    assert_eq!(
        nested.relative_path,
        vec!["Developer", "a-b", "crates", "kernel"]
    );

    let direct = catalog
        .resolve_workstation_target("/mnt/workstation/Developer/a-b")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(direct.workstation_path, "/mnt/workstation/Developer/a-b");
    assert_eq!(direct.catalog_repo_id, None);

    // Layer 1 paths fail closed with NoAccess; traversal fails with BadRequest.
    for forbidden in [
        "/mnt/workstation/Library/Keychains",
        "/mnt/workstation/.ssh/id_ed25519",
        "/mnt/workstation/private-secret/token",
        &format!("{}/.alan/secret", target_repo.catalog_path),
    ] {
        assert_eq!(
            catalog.resolve_workstation_target(forbidden).await,
            Err(ErrorCode::NoAccess),
            "{forbidden} must fail closed"
        );
    }
    for malformed in [
        "/mnt/catalog/repos/..",
        "/mnt/workstation/../etc",
        "/mnt/workstation/a//b",
    ] {
        assert_eq!(
            catalog.resolve_workstation_target(malformed).await,
            Err(ErrorCode::BadRequest),
            "{malformed} must fail BadRequest"
        );
    }
    assert_eq!(
        catalog
            .resolve_workstation_target("/mnt/catalog/repos/missing-repo")
            .await,
        Ok(None)
    );
}

#[tokio::test]
async fn host_mount_blocks_shadowing_reserved_catalog_mount_root() {
    use alan_agent_engine::{SpawnHostMount, SpawnMountAccess};
    use alan_ap::{Request, Response};

    let (_, host_mount) = build_test_catalog(Vec::new(), false);
    let export: Arc<dyn HostMountExport> = Arc::new(StubWorkstationExport {
        scans: AtomicUsize::new(0),
        hints: Vec::new(),
    });

    // Direct grant targeting `/mnt/catalog` (or a child path) fails closed.
    assert!(
        host_mount
            .grant_direct_with_scopes(
                Pid::new(10),
                "shadow".into(),
                "Shadow".into(),
                MOUNT_PATH.into(),
                crate::HostMountAccess::ReadOnly,
                Arc::clone(&export),
                "test",
                Vec::new(),
            )
            .is_err()
    );

    // Agent request via `/mnt/host-mount/requests/clone` targeting `/mnt/catalog` fails closed.
    let hm = InProcessTransport::new(host_mount.file_server_for_process(10));
    hm.call(Request::Walk {
        fid: Fid::ROOT,
        newfid: Fid::new(1),
        names: vec!["requests".into(), "clone".into()],
    })
    .await
    .unwrap();
    hm.call(Request::Open {
        fid: Fid::new(1),
        mode: OpenMode::ReadWrite,
    })
    .await
    .unwrap();
    let Response::Read { data: req_id_bytes } = hm
        .call(Request::Read {
            fid: Fid::new(1),
            offset: 0,
            count: 128,
        })
        .await
        .unwrap()
    else {
        panic!("expected clone id");
    };
    let req_id = String::from_utf8(req_id_bytes).unwrap();
    let doc = serde_json::to_vec(&serde_json::json!({
        "namespace_path": "/mnt/catalog",
        "access": "read_only",
        "reason": "attempt to shadow system catalog",
    }))
    .unwrap();
    hm.call(Request::Write {
        fid: Fid::new(1),
        offset: 0,
        data: doc,
    })
    .await
    .unwrap();
    assert_eq!(
        hm.call(Request::Clunk { fid: Fid::new(1) }).await,
        Err(ErrorCode::BadRequest)
    );
    assert!(host_mount.request_snapshot(&req_id).is_none());

    // Even with a valid active parent grant, child delegation targeting `/mnt/catalog` fails closed.
    host_mount
        .grant_direct_with_scopes(
            Pid::new(10),
            "proj".into(),
            "Project".into(),
            "/mnt/proj".into(),
            crate::HostMountAccess::ReadOnly,
            export,
            "test",
            Vec::new(),
        )
        .unwrap();
    let child_ns = LiveNamespace::new(Namespace::new());
    let child_mounts = vec![SpawnHostMount {
        grant: "proj".to_string(),
        target: std::path::PathBuf::from(MOUNT_PATH),
        access: SpawnMountAccess::ReadOnly,
    }];
    assert!(
        host_mount
            .register_child_process(Pid::new(11), Pid::new(10), child_ns, &child_mounts)
            .is_err()
    );
}

#[tokio::test]
async fn narrowed_workstation_root_allows_legitimate_library_repo() {
    #[derive(Debug)]
    struct NarrowedDeveloperExport;

    impl HostMountExport for NarrowedDeveloperExport {
        fn file_tree(&self) -> InProcessTransport {
            InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::empty()))
        }
        fn revoke(&self) {}
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn is_layer1_excluded(&self, relative_path: &[String]) -> bool {
            relative_path
                .first()
                .is_some_and(|first| first == "secret-vault")
        }
        fn discover_workstation_repositories(&self) -> Vec<CatalogWorkstationRepoHint> {
            vec![
                CatalogWorkstationRepoHint {
                    relative_path: vec!["library".into()],
                    markers: vec!["cargo".into(), "git".into()],
                },
                CatalogWorkstationRepoHint {
                    relative_path: vec!["secret-vault".into()],
                    markers: vec!["git".into()],
                },
            ]
        }
    }

    let host_mount = HostMountService::unavailable();
    host_mount.register_process(Pid::new(20), LiveNamespace::new(Namespace::new()));
    host_mount
        .project_workstation_read_root(Pid::new(20), Arc::new(NarrowedDeveloperExport))
        .unwrap();

    let packages = PackageService::in_memory();
    let fileserver_manager = Arc::new(FileserverManager::new(
        Arc::clone(&packages),
        Arc::new(SrvFs::new()),
    ));
    let manager_state = Arc::new(tokio::sync::Mutex::new(ManagerState::new(
        BootManifest::system().unwrap(),
    )));
    let catalog = CatalogService::new(
        host_mount,
        fileserver_manager,
        packages,
        manager_state,
        LiveNamespace::new(Namespace::new()),
        Weak::new(),
        Weak::new(),
    );

    let (_, repos) = catalog.repositories().await;
    assert_eq!(repos.len(), 1);
    assert_eq!(repos[0].id, "library");
    assert_eq!(repos[0].workstation_path, "/mnt/workstation/library");

    let resolved = catalog
        .resolve_workstation_target("/mnt/workstation/library")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resolved.relative_path, vec!["library"]);
    assert_eq!(
        catalog
            .resolve_workstation_target("/mnt/workstation/secret-vault")
            .await,
        Err(ErrorCode::NoAccess)
    );
    assert_eq!(
        catalog
            .resolve_workstation_target("/mnt/workstation/library/.alan/state")
            .await,
        Err(ErrorCode::NoAccess)
    );
}

#[tokio::test]
async fn catalog_packages_json_projects_only_bound_packages_with_synopses_and_risk_flags() {
    let host_mount = HostMountService::unavailable();
    let packages = PackageService::ephemeral().unwrap();

    // 1. Install an unbound (Catalog) package, a Manuals-bound package, an Active composable
    // package, a manual-only preinstalled package, and an unbound runtime-capable preinstalled package.
    packages
        .seed_preinstalled(
            "preinstalled-manuals",
            crate::PackageSnapshot {
                source_name: "preinstalled-manuals".to_string(),
                entries: vec![crate::PackageSnapshotEntry {
                    path: "SKILL.md".to_string(),
                    bytes: b"---\nname: preinstalled-manuals\ndescription: Built-in pure manual.\n---\n\nBuilt-in guide.\n".to_vec(),
                    executable: false,
                }],
            },
        )
        .unwrap();
    packages
        .seed_preinstalled(
            "preinstalled-runtime",
            crate::PackageSnapshot {
                source_name: "preinstalled-runtime".to_string(),
                entries: vec![
                    crate::PackageSnapshotEntry {
                        path: "alan-package.toml".to_string(),
                        bytes: br#"schema_version = 2
description = "Built-in fileserver that starts unbound in Catalog"

[manuals]
paths = ["SKILL.md"]

[[services]]
id = "pre-svc"
protocol = "ap"
entrypoint = "bin/pre.sh"

[services.transport]
type = "stdio"
command = "bin/pre.sh"
"#
                        .to_vec(),
                        executable: false,
                    },
                    crate::PackageSnapshotEntry {
                        path: "SKILL.md".to_string(),
                        bytes: b"---\nname: preinstalled-runtime\ndescription: Must stay omitted until bound.\n---\n\nHidden.\n".to_vec(),
                        executable: false,
                    },
                    crate::PackageSnapshotEntry {
                        path: "bin/pre.sh".to_string(),
                        bytes: b"#!/bin/sh\nexit 0\n".to_vec(),
                        executable: true,
                    },
                ],
            },
        )
        .unwrap();

    packages
        .execute(crate::PackageCommand::Install {
            request_id: "cat-unbound".to_string(),
            package_id: "unbound-pack".to_string(),
            snapshot: crate::PackageSnapshot {
                source_name: "unbound-pack".to_string(),
                entries: vec![crate::PackageSnapshotEntry {
                    path: "SKILL.md".to_string(),
                    bytes: b"---\nname: unbound-pack\ndescription: Must stay hidden from catalog/packages.json.\n---\n\nHidden.\n".to_vec(),
                    executable: false,
                }],
            },
        })
        .unwrap();
    packages
        .execute(crate::PackageCommand::Install {
            request_id: "cat-manuals".to_string(),
            package_id: "manual-pack".to_string(),
            snapshot: crate::PackageSnapshot {
                source_name: "manual-pack".to_string(),
                entries: vec![crate::PackageSnapshotEntry {
                    path: "SKILL.md".to_string(),
                    bytes: b"---\nname: manual-pack\ndescription: Short manual synopsis.\n---\n\nVERY_LONG_SECRET_MANUAL_BODY_NOT_INLINED\n".to_vec(),
                    executable: false,
                }],
            },
        })
        .unwrap();
    packages
        .bind_for_root("manual-pack", crate::RootBindingMode::Manuals, None)
        .unwrap();

    packages
        .execute(crate::PackageCommand::Install {
            request_id: "cat-active".to_string(),
            package_id: "active-pack".to_string(),
            snapshot: crate::PackageSnapshot {
                source_name: "active-pack".to_string(),
                entries: vec![
                    crate::PackageSnapshotEntry {
                        path: "alan-package.toml".to_string(),
                        bytes: br#"schema_version = 2
description = "Active service and command pack"

[[commands]]
name = "act_cmd"
description = "Run active command"
entrypoint = "bin/act.sh"

[[services]]
id = "act-mcp"
protocol = "mcp"

[services.transport]
type = "stdio"
command = "bin/mcp.sh"
"#
                        .to_vec(),
                        executable: false,
                    },
                    crate::PackageSnapshotEntry {
                        path: "bin/act.sh".to_string(),
                        bytes: b"#!/bin/sh\necho ok\n".to_vec(),
                        executable: true,
                    },
                    crate::PackageSnapshotEntry {
                        path: "bin/mcp.sh".to_string(),
                        bytes: b"#!/bin/sh\nnpx -y demo-mcp\n".to_vec(),
                        executable: true,
                    },
                ],
            },
        })
        .unwrap();
    packages
        .bind_for_root(
            "active-pack",
            crate::RootBindingMode::Active,
            Some(crate::RootActivationOptions::default()),
        )
        .unwrap();

    let srvfs = Arc::new(SrvFs::new());
    let fileserver_manager = Arc::new(FileserverManager::new(Arc::clone(&packages), srvfs));
    let manager_state = Arc::new(tokio::sync::Mutex::new(ManagerState::new(
        BootManifest::system().unwrap(),
    )));
    let mut sys = Namespace::new();
    sys.mount(
        "/mnt/mcp/act-mcp",
        InProcessTransport::new(Arc::new(alan_ap::reference::MemFs::empty())),
        Access::ReadOnly,
    );
    let catalog = CatalogService::new(
        host_mount,
        fileserver_manager,
        packages,
        manager_state,
        LiveNamespace::new(sys),
        Weak::new(),
        Weak::new(),
    );
    let shell = Shell::new(InProcessTransport::new(catalog.file_server()));

    let raw = shell.cat("/packages.json").await.unwrap();
    let text = String::from_utf8(raw.clone()).unwrap();
    assert!(
        !text.contains("VERY_LONG_SECRET_MANUAL_BODY_NOT_INLINED"),
        "/mnt/catalog/packages.json must never inline full manual bodies"
    );

    let doc: CatalogPackagesDocument = serde_json::from_slice(&raw).unwrap();
    let ids: Vec<&str> = doc.packages.iter().map(|p| p.package_id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["active-pack", "manual-pack", "preinstalled-manuals"]
    );

    let preinstalled_manual_entry = doc
        .packages
        .iter()
        .find(|p| p.package_id == "preinstalled-manuals")
        .unwrap();
    assert_eq!(
        preinstalled_manual_entry.binding,
        crate::RootBindingMode::Manuals
    );
    assert!(
        !doc.packages
            .iter()
            .any(|p| p.package_id == "preinstalled-runtime"),
        "unbound preinstalled package with runtime capabilities must be omitted from /mnt/catalog/packages.json"
    );

    let manual_entry = doc
        .packages
        .iter()
        .find(|p| p.package_id == "manual-pack")
        .unwrap();
    assert_eq!(manual_entry.binding, crate::RootBindingMode::Manuals);
    assert_eq!(manual_entry.synopsis, "Short manual synopsis.");
    assert_eq!(
        manual_entry.manuals,
        vec!["/man/manual-pack/manual-pack/SKILL.md"]
    );
    assert!(manual_entry.commands.is_empty());
    assert!(manual_entry.services.is_empty());

    let active_entry = doc
        .packages
        .iter()
        .find(|p| p.package_id == "active-pack")
        .unwrap();
    assert_eq!(active_entry.binding, crate::RootBindingMode::Active);
    assert_eq!(active_entry.commands, vec!["/bin/act_cmd"]);
    assert_eq!(active_entry.services, vec!["/mnt/mcp/act-mcp"]);
    assert_eq!(
        active_entry.risk_flags,
        vec![crate::PackageRiskFlag::UnpinnedRunner]
    );

    // `/mnt/catalog/fileservers.json` also discovers mounted `/mnt/mcp/act-mcp`.
    let fs_doc: CatalogFileserversDocument =
        serde_json::from_slice(&shell.cat("/fileservers.json").await.unwrap()).unwrap();
    assert!(
        fs_doc
            .fileservers
            .iter()
            .any(|entry| entry.mount_path == "/mnt/mcp/act-mcp"),
        "expected /mnt/mcp/act-mcp in {:?}",
        fs_doc.fileservers
    );
}
