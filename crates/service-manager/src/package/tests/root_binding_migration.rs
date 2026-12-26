//! Behavior-driven tests for three-state `RootBindingMode` (`Catalog`, `Manuals`, `Active`),
//! fail-closed authority validation, and deterministic one-way migration of legacy
//! `schema_version = 1` `root-bindings.json` stores.

use super::*;

fn service_snapshot(name: &str, protocol: &str, allow_network: bool) -> PackageSnapshot {
    let manifest = if protocol == "ap" {
        format!(
            r#"schema_version = 2

[[services]]
id = "{name}"
protocol = "ap"
entrypoint = "bin/run.sh"
allow_network = {allow_network}

[services.transport]
type = "stdio"
command = "bin/run.sh"
"#
        )
    } else {
        format!(
            r#"schema_version = 2

[[services]]
id = "{name}"
protocol = "mcp"
allow_network = {allow_network}

[services.transport]
type = "stdio"
command = "bin/run.sh"
"#
        )
    };
    PackageSnapshot {
        source_name: name.to_string(),
        entries: vec![
            PackageSnapshotEntry {
                path: "alan-package.toml".to_string(),
                bytes: manifest.into_bytes(),
                executable: false,
            },
            PackageSnapshotEntry {
                path: "bin/run.sh".to_string(),
                bytes: b"#!/bin/sh\nexit 0\n".to_vec(),
                executable: true,
            },
        ],
    }
}

#[test]
fn legacy_v1_root_bindings_migrate_deterministically_without_broadening_authority() {
    let dir = tempfile::tempdir().unwrap();
    let store_root = dir.path().join("packages");
    let service = PackageService::open(store_root.clone()).unwrap();

    // Install packages representing all 5 legacy v1 binding scenarios.
    for (id, snapshot) in [
        ("legacy-skills", native_snapshot("legacy-skills", "Body.")),
        (
            "legacy-mcp-ro",
            service_snapshot("legacy-mcp-ro", "mcp", false),
        ),
        (
            "legacy-mcp-rw",
            service_snapshot("legacy-mcp-rw", "mcp", false),
        ),
        (
            "legacy-mcp-active",
            service_snapshot("legacy-mcp-active", "mcp", false),
        ),
        ("legacy-fs-rw", service_snapshot("legacy-fs-rw", "ap", true)),
    ] {
        let res = service
            .execute(PackageCommand::Install {
                request_id: format!("inst-{id}"),
                package_id: id.to_string(),
                snapshot,
            })
            .unwrap();
        assert!(res.success, "{id}: {}", res.message);
    }
    drop(service);

    // Overwrite `root-bindings.json` with a legacy schema_version = 1 payload.
    let ts = "2026-04-01T12:00:00Z";
    let legacy_json = serde_json::json!({
        "schema_version": 1,
        "bindings": {
            "legacy-skills": {
                "package_id": "legacy-skills",
                "mode": "skills_only",
                "updated_at": ts
            },
            "legacy-mcp-ro": {
                "package_id": "legacy-mcp-ro",
                "mode": "mcp2fs",
                "updated_at": ts
            },
            "legacy-mcp-rw": {
                "package_id": "legacy-mcp-rw",
                "mode": "mcp2fs_calls",
                "updated_at": ts
            },
            "legacy-mcp-active": {
                "package_id": "legacy-mcp-active",
                "mode": "active",
                "updated_at": ts
            },
            "legacy-fs-rw": {
                "package_id": "legacy-fs-rw",
                "mode": "active",
                "fileserver": {
                    "access": "read_write",
                    "allow_network": true,
                    "host_grant_ids": ["grant-alpha"]
                },
                "updated_at": ts
            }
        }
    });
    let bindings_file = store_root.join("root-bindings.json");
    let raw_v1 = serde_json::to_vec_pretty(&legacy_json).unwrap();
    fs::write(&bindings_file, &raw_v1).unwrap();

    // Read-only `load_root_bindings_from_store` returns migrated v2 entries WITHOUT modifying disk.
    let preview = PackageService::load_root_bindings_from_store(&store_root).unwrap();
    let on_disk_before_open = fs::read(&bindings_file).unwrap();
    assert_eq!(
        on_disk_before_open, raw_v1,
        "load_root_bindings_from_store must remain strictly read-only"
    );
    assert_eq!(preview.len(), 5);

    // Opening PackageService migrates v1 -> v2 on disk once and serves exact least-privilege modes.
    let reopened = PackageService::open(store_root).unwrap();

    let skills = reopened.root_binding("legacy-skills").unwrap().unwrap();
    assert_eq!(skills.mode, RootBindingMode::Manuals);
    assert_eq!(skills.access, FileserverMountAccess::ReadOnly);
    assert!(!skills.allow_network);

    let mcp_ro = reopened.root_binding("legacy-mcp-ro").unwrap().unwrap();
    assert_eq!(mcp_ro.mode, RootBindingMode::Active);
    assert_eq!(mcp_ro.access, FileserverMountAccess::ReadOnly);
    assert!(!mcp_ro.allow_network);

    let mcp_rw = reopened.root_binding("legacy-mcp-rw").unwrap().unwrap();
    assert_eq!(mcp_rw.mode, RootBindingMode::Active);
    assert_eq!(mcp_rw.access, FileserverMountAccess::ReadWrite);
    assert!(!mcp_rw.allow_network);

    // Legacy MCP `active` without fileserver sub-object MUST stay conservative ReadOnly + no network.
    let mcp_active = reopened.root_binding("legacy-mcp-active").unwrap().unwrap();
    assert_eq!(mcp_active.mode, RootBindingMode::Active);
    assert_eq!(mcp_active.access, FileserverMountAccess::ReadOnly);
    assert!(!mcp_active.allow_network);

    // Legacy fileserver `active` preserves explicit access, network, and host_grant_ids.
    let fs_rw = reopened.root_binding("legacy-fs-rw").unwrap().unwrap();
    assert_eq!(fs_rw.mode, RootBindingMode::Active);
    assert_eq!(fs_rw.access, FileserverMountAccess::ReadWrite);
    assert!(fs_rw.allow_network);
    assert_eq!(fs_rw.host_grant_ids, vec!["grant-alpha"]);

    // Verify persisted file on disk is now schema_version = 2.
    let persisted: serde_json::Value =
        serde_json::from_slice(&fs::read(&bindings_file).unwrap()).unwrap();
    assert_eq!(persisted["schema_version"], 2);
    assert_eq!(persisted["bindings"]["legacy-skills"]["mode"], "manuals");
    assert_eq!(persisted["bindings"]["legacy-mcp-ro"]["mode"], "active");
    assert_eq!(
        persisted["bindings"]["legacy-mcp-ro"]["access"],
        "read_only"
    );
    assert_eq!(
        persisted["bindings"]["legacy-mcp-rw"]["access"],
        "read_write"
    );
    assert_eq!(
        persisted["bindings"]["legacy-mcp-active"]["access"],
        "read_only"
    );
}

#[test]
fn root_binding_enforces_fail_closed_authority_guards() {
    let service = PackageService::ephemeral().unwrap();

    // Install a manual-only package and an offline service package.
    service
        .execute(PackageCommand::Install {
            request_id: "inst-manual".to_string(),
            package_id: "only-manual".to_string(),
            snapshot: native_snapshot("only-manual", "Manual text."),
        })
        .unwrap();
    service
        .execute(PackageCommand::Install {
            request_id: "inst-offline-svc".to_string(),
            package_id: "offline-svc".to_string(),
            snapshot: service_snapshot("offline-svc", "ap", false),
        })
        .unwrap();
    service
        .execute(PackageCommand::Install {
            request_id: "inst-online-svc".to_string(),
            package_id: "online-svc".to_string(),
            snapshot: service_snapshot("online-svc", "ap", true),
        })
        .unwrap();

    // Manuals mode rejects runtime escalations.
    let err = service
        .bind_for_root(
            "only-manual",
            RootBindingMode::Manuals,
            Some(RootActivationOptions {
                access: FileserverMountAccess::ReadWrite,
                ..Default::default()
            }),
        )
        .unwrap_err();
    assert!(err.to_string().contains("must not grant runtime access"));

    // Active mode rejects `read_write` on a package with no `services` facet.
    let err = service
        .bind_for_root(
            "only-manual",
            RootBindingMode::Active,
            Some(RootActivationOptions {
                access: FileserverMountAccess::ReadWrite,
                ..Default::default()
            }),
        )
        .unwrap_err();
    assert!(err.to_string().contains("services"));

    // Active mode rejects `allow_network = true` when no facet declares `allow_network = true`.
    let err = service
        .bind_for_root(
            "offline-svc",
            RootBindingMode::Active,
            Some(RootActivationOptions {
                allow_network: true,
                ..Default::default()
            }),
        )
        .unwrap_err();
    assert!(err.to_string().contains("allow_network"));

    // Active mode rejects invalid `allowed_mounts` path traversal.
    let err = service
        .bind_for_root(
            "online-svc",
            RootBindingMode::Active,
            Some(RootActivationOptions {
                allowed_mounts: vec!["/mnt/../etc".to_string()],
                ..Default::default()
            }),
        )
        .unwrap_err();
    assert!(err.to_string().contains("allowed_mounts"));

    // Active mode succeeds when declared in manifest and all grants are valid.
    let binding = service
        .bind_for_root(
            "online-svc",
            RootBindingMode::Active,
            Some(RootActivationOptions {
                access: FileserverMountAccess::ReadWrite,
                allow_network: true,
                host_grant_ids: vec!["grant-1".to_string()],
                allowed_mounts: vec!["/mnt/online-svc".to_string()],
                ..Default::default()
            }),
        )
        .unwrap();
    assert_eq!(binding.mode, RootBindingMode::Active);
    assert_eq!(binding.access, FileserverMountAccess::ReadWrite);
    assert!(binding.allow_network);
    assert_eq!(binding.host_grant_ids, vec!["grant-1"]);
    assert_eq!(binding.allowed_mounts, vec!["/mnt/online-svc"]);
}
