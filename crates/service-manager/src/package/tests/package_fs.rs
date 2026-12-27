//! Behavior-driven tests for the hierarchical `/mnt/package` `aP` FileServer tree
//! (`/ctl`, `/events`, `/lock`, `/taps/`, `/installed/<pkg>/{manifest.json,provenance.json,binding.json,status,man/...,ctl}`)
//! and opaque Host `CredentialProbe` secret-readiness checks.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use alan_ap::{ErrorCode, Fid, FileKind, InProcessTransport, OpenMode};
use alan_shell::Shell;

use super::*;

#[derive(Debug)]
struct MockCredentialProbe {
    present_ids: Arc<Mutex<BTreeSet<String>>>,
}

impl CredentialProbe for MockCredentialProbe {
    fn has_credential(&self, credential_id: &str) -> bool {
        self.present_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(credential_id)
    }
}

fn secret_bearing_v2_snapshot(version: &str) -> PackageSnapshot {
    PackageSnapshot {
        source_name: "vault-suite".to_string(),
        entries: vec![
            PackageSnapshotEntry {
                path: "alan-package.toml".to_string(),
                bytes: format!(
                    r#"schema_version = 2
version = "{version}"
description = "Secret-checked package suite"

[manuals]
paths = ["SKILL.md"]

[[services]]
id = "vault-svc"
protocol = "ap"
entrypoint = "bin/vault.sh"
allow_network = true
network_domains = ["vault.example.com"]

[services.transport]
type = "stdio"
command = "bin/vault.sh"

[[services.required_secrets]]
credential_id = "vault_token"
env = "VAULT_TOKEN"
"#
                )
                .into_bytes(),
                executable: false,
            },
            PackageSnapshotEntry {
                path: "SKILL.md".to_string(),
                bytes: b"---\nname: vault-suite\ndescription: Use /mnt/vault-svc safely.\n---\n\n# Vault Guide\nNever print tokens.\n".to_vec(),
                executable: false,
            },
            PackageSnapshotEntry {
                path: "bin/vault.sh".to_string(),
                bytes: b"#!/bin/sh\nnpx -y vault-bridge\n".to_vec(),
                executable: true,
            },
        ],
    }
}

#[tokio::test]
async fn package_fs_tree_credential_probe_item_ctl_and_staging_contract() {
    let present_ids = Arc::new(Mutex::new(BTreeSet::new()));
    let service = PackageService::ephemeral().unwrap();
    service.set_credential_probe(Arc::new(MockCredentialProbe {
        present_ids: Arc::clone(&present_ids),
    }));
    let shell = Shell::new(InProcessTransport::new(service.file_server()));

    // 1. Root directory exposes full ADR-0074 hierarchy + legacy compat files.
    let root_entries = shell.ls("/").await.unwrap();
    for expected in [
        "ctl",
        "events",
        "lock",
        "staged",
        "taps",
        "installed",
        "catalog",
        "result",
        "status",
    ] {
        assert!(
            root_entries.contains(&expected.to_string()),
            "missing `{expected}` in {root_entries:?}"
        );
    }
    assert_eq!(shell.ls("/taps").await.unwrap(), vec!["alan-official"]);
    assert!(shell.ls("/staged").await.unwrap().is_empty());

    // 2. Staging previews `staged_manifests` without mutating `/installed` or `/lock`.
    shell
        .write(
            "/ctl",
            &serde_json::to_vec(&PackageCommand::Stage {
                request_id: "req-stage-vault".to_string(),
                package_id: "vault-suite".to_string(),
                snapshot: secret_bearing_v2_snapshot("1.0.0"),
            })
            .unwrap(),
        )
        .await
        .unwrap();
    let results: BTreeMap<String, PackageCommandResult> =
        serde_json::from_slice(&shell.cat("/result").await.unwrap()).unwrap();
    let stage_res = results.get("req-stage-vault").unwrap();
    assert!(stage_res.success);
    assert_eq!(stage_res.staged_manifests.len(), 1);
    assert_eq!(stage_res.staged_manifests[0].id, "vault-suite");
    assert_eq!(
        stage_res.staged_manifests[0].capability_bill.risk_flags,
        vec![PackageRiskFlag::UnpinnedRunner]
    );
    assert!(shell.ls("/installed").await.unwrap().is_empty());

    // 3. Install both `vault-suite` and a bare `SKILL.md` package via `/ctl`.
    shell
        .write(
            "/ctl",
            &serde_json::to_vec(&PackageCommand::Install {
                request_id: "req-inst-vault".to_string(),
                package_id: "vault-suite".to_string(),
                snapshot: secret_bearing_v2_snapshot("1.0.0"),
            })
            .unwrap(),
        )
        .await
        .unwrap();
    shell
        .write(
            "/ctl",
            &serde_json::to_vec(&PackageCommand::Install {
                request_id: "req-inst-bare".to_string(),
                package_id: "bare-guide".to_string(),
                snapshot: PackageSnapshot {
                    source_name: "bare-guide".to_string(),
                    entries: vec![PackageSnapshotEntry {
                        path: "SKILL.md".to_string(),
                        bytes: b"---\nname: bare-guide\ndescription: Bare root manual.\n---\n\nBare body.\n".to_vec(),
                        executable: false,
                    }],
                },
            })
            .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(
        shell.ls("/installed").await.unwrap(),
        vec!["bare-guide", "vault-suite"]
    );

    // 4. `/lock` lists deterministic hashes for both installed packages.
    let lock_doc: PackageLockDoc =
        serde_json::from_slice(&shell.cat("/lock").await.unwrap()).unwrap();
    assert_eq!(lock_doc.schema_version, 1);
    assert_eq!(lock_doc.packages.len(), 2);
    assert!(
        lock_doc
            .packages
            .iter()
            .all(|entry| !entry.revision.is_empty() && !entry.tree_sha256.is_empty())
    );

    // 5. Every `capability_bill.manual_paths` entry opens verbatim under `/installed/<pkg>/man/`.
    for pkg in ["bare-guide", "vault-suite"] {
        let manifest: PackageManifestDoc = serde_json::from_slice(
            &shell
                .cat(&format!("/installed/{pkg}/manifest.json"))
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(!manifest.capability_bill.manual_paths.is_empty());
        for rel in &manifest.capability_bill.manual_paths {
            let body = shell
                .cat(&format!("/installed/{pkg}/man/{rel}"))
                .await
                .unwrap_or_else(|err| panic!("failed reading /installed/{pkg}/man/{rel}: {err:?}"));
            assert!(!body.is_empty());
        }
        let provenance: PackageProvenance = serde_json::from_slice(
            &shell
                .cat(&format!("/installed/{pkg}/provenance.json"))
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(provenance.source_kind, "local");
        assert!(
            provenance
                .source_name
                .as_deref()
                .is_none_or(|name| !name.contains('/'))
        );
    }

    // 6. Opaque `CredentialProbe` reflects secret readiness without ever leaking secret bytes.
    let status_before: PackageStatusDoc =
        serde_json::from_slice(&shell.cat("/installed/vault-suite/status").await.unwrap()).unwrap();
    assert_eq!(status_before.binding_mode, RootBindingMode::Catalog);
    assert_eq!(
        status_before.risk_flags,
        vec![PackageRiskFlag::UnpinnedRunner]
    );
    assert_eq!(status_before.secrets.len(), 1);
    assert_eq!(status_before.secrets[0].credential_id, "vault_token");
    assert_eq!(status_before.secrets[0].env, "VAULT_TOKEN");
    assert!(!status_before.secrets[0].present);

    present_ids
        .lock()
        .unwrap()
        .insert("vault_token".to_string());
    let raw_status_after = shell.cat("/installed/vault-suite/status").await.unwrap();
    let status_after: PackageStatusDoc = serde_json::from_slice(&raw_status_after).unwrap();
    assert!(status_after.secrets[0].present);
    // Secret bytes are never part of the probe or status JSON.
    let status_str = String::from_utf8(raw_status_after).unwrap();
    assert!(!status_str.contains("Application Support"));

    // 7. Per-package `/installed/<pkg>/ctl` enforces commit-on-clunk atomicity and transitions.
    shell
        .write(
            "/installed/vault-suite/ctl",
            &serde_json::to_vec(&PackageItemCommand::Enable {
                request_id: Some("item-enable-manuals".to_string()),
                mode: RootBindingMode::Manuals,
                access: FileserverMountAccess::ReadOnly,
                allow_network: false,
                host_grant_ids: Vec::new(),
                allowed_mounts: Vec::new(),
                grant_dirs: None,
                allow_local_unix_sockets: None,
            })
            .unwrap(),
        )
        .await
        .unwrap();
    let binding: RootPackageBinding = serde_json::from_slice(
        &shell
            .cat("/installed/vault-suite/binding.json")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(binding.mode, RootBindingMode::Manuals);

    // Invalid item ctl command fails clunk atomically without altering `binding.json`.
    assert_eq!(
        shell
            .write(
                "/installed/vault-suite/ctl",
                &serde_json::to_vec(&PackageItemCommand::Enable {
                    request_id: None,
                    mode: RootBindingMode::Catalog,
                    access: FileserverMountAccess::ReadOnly,
                    allow_network: false,
                    host_grant_ids: Vec::new(),
                    allowed_mounts: Vec::new(),
                    grant_dirs: None,
                    allow_local_unix_sockets: None,
                })
                .unwrap(),
            )
            .await,
        Err(ErrorCode::BadRequest)
    );
    let binding_after_err: RootPackageBinding = serde_json::from_slice(
        &shell
            .cat("/installed/vault-suite/binding.json")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(binding_after_err.mode, RootBindingMode::Manuals);

    // Promote to Active with ReadWrite + allow_network, then disable -> Manuals -> Catalog, then uninstall.
    shell
        .write(
            "/installed/vault-suite/ctl",
            &serde_json::to_vec(&PackageItemCommand::SetBinding {
                request_id: None,
                mode: RootBindingMode::Active,
                access: FileserverMountAccess::ReadWrite,
                allow_network: true,
                host_grant_ids: vec!["grant-vault".to_string()],
                allowed_mounts: Vec::new(),
                grant_dirs: None,
                allow_local_unix_sockets: None,
            })
            .unwrap(),
        )
        .await
        .unwrap();
    let active_binding: RootPackageBinding = serde_json::from_slice(
        &shell
            .cat("/installed/vault-suite/binding.json")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(active_binding.mode, RootBindingMode::Active);
    assert_eq!(active_binding.access, FileserverMountAccess::ReadWrite);
    assert!(active_binding.allow_network);

    shell
        .write(
            "/installed/vault-suite/ctl",
            &serde_json::to_vec(&PackageItemCommand::Disable {
                request_id: None,
                keep_manuals: true,
            })
            .unwrap(),
        )
        .await
        .unwrap();
    let demoted: RootPackageBinding = serde_json::from_slice(
        &shell
            .cat("/installed/vault-suite/binding.json")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(demoted.mode, RootBindingMode::Manuals);

    shell
        .write(
            "/installed/vault-suite/ctl",
            &serde_json::to_vec(&PackageItemCommand::Uninstall { request_id: None }).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(shell.ls("/installed").await.unwrap(), vec!["bare-guide"]);
}

#[tokio::test]
async fn package_fs_events_stream_emits_ndjson_lifecycle_events() {
    let service = PackageService::ephemeral().unwrap();
    let fs_server = service.file_server();
    let shell = Shell::new(InProcessTransport::new(Arc::clone(&fs_server)));

    // Open `/events` as a Stream fid and verify FileKind::Stream.
    let ev_fid = Fid::new(77);
    fs_server
        .walk(Fid::ROOT, ev_fid, &["events".to_string()])
        .await
        .unwrap();
    let stat = fs_server.stat(ev_fid).await.unwrap();
    assert_eq!(stat.qid.kind, FileKind::Stream);
    fs_server.open(ev_fid, OpenMode::Read).await.unwrap();

    // Perform install -> bind -> upgrade -> uninstall lifecycle.
    shell
        .write(
            "/ctl",
            &serde_json::to_vec(&PackageCommand::Install {
                request_id: "ev-inst".to_string(),
                package_id: "ev-pkg".to_string(),
                snapshot: native_snapshot("ev-pkg", "v1"),
            })
            .unwrap(),
        )
        .await
        .unwrap();
    shell
        .write(
            "/installed/ev-pkg/ctl",
            &serde_json::to_vec(&PackageItemCommand::Enable {
                request_id: None,
                mode: RootBindingMode::Manuals,
                access: FileserverMountAccess::ReadOnly,
                allow_network: false,
                host_grant_ids: Vec::new(),
                allowed_mounts: Vec::new(),
                grant_dirs: None,
                allow_local_unix_sockets: None,
            })
            .unwrap(),
        )
        .await
        .unwrap();
    shell
        .write(
            "/installed/ev-pkg/ctl",
            &serde_json::to_vec(&PackageItemCommand::Upgrade {
                request_id: None,
                snapshot: native_snapshot("ev-pkg", "v2"),
            })
            .unwrap(),
        )
        .await
        .unwrap();
    shell
        .write(
            "/installed/ev-pkg/ctl",
            &serde_json::to_vec(&PackageItemCommand::Uninstall { request_id: None }).unwrap(),
        )
        .await
        .unwrap();

    // Read NDJSON payload from offset 0.
    let bytes = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        fs_server.read(ev_fid, 0, 64 * 1024),
    )
    .await
    .unwrap()
    .unwrap();
    fs_server.clunk(ev_fid).await.unwrap();

    let events: Vec<PackageEvent> = String::from_utf8(bytes)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<PackageEvent>(line).unwrap())
        .collect();
    let kinds: Vec<PackageEventKind> = events.iter().map(|ev| ev.event).collect();
    assert!(
        kinds.contains(&PackageEventKind::Installed)
            && kinds.contains(&PackageEventKind::BindingChanged)
            && kinds.contains(&PackageEventKind::Upgraded)
            && kinds.contains(&PackageEventKind::Uninstalled),
        "unexpected lifecycle event sequence: {kinds:?}"
    );
    assert!(events.windows(2).all(|pair| pair[0].seq < pair[1].seq));
    assert!(events.iter().all(|ev| ev.package_id == "ev-pkg"));
}

#[tokio::test]
async fn set_binding_preserves_fileserver_grant_dirs_and_local_unix_sockets() {
    let service = PackageService::ephemeral().unwrap();
    let shell = Shell::new(InProcessTransport::new(service.file_server()));

    let install = service
        .execute(PackageCommand::Install {
            request_id: "inst-ap-fs".to_string(),
            package_id: "ap-fs".to_string(),
            snapshot: PackageSnapshot {
                source_name: "ap-fs".to_string(),
                entries: vec![
                    PackageSnapshotEntry {
                        path: "alan-package.toml".to_string(),
                        bytes: br#"schema_version = 2
version = "1.0.0"

[[services]]
id = "apfs"
protocol = "ap"
allow_network = true

[services.transport]
type = "stdio"
command = "bin/apfs"
"#
                        .to_vec(),
                        executable: false,
                    },
                    PackageSnapshotEntry {
                        path: "bin/apfs".to_string(),
                        bytes: b"#!/bin/sh\nexit 0\n".to_vec(),
                        executable: true,
                    },
                ],
            },
        })
        .unwrap();
    assert!(install.success, "{}", install.message);

    let grant_dir_tmp = tempfile::tempdir().unwrap();
    let canonical_grant_dir = std::fs::canonicalize(grant_dir_tmp.path()).unwrap();
    let expected_grant = FileserverGrantDir {
        path: canonical_grant_dir.clone(),
        access: FileserverMountAccess::ReadWrite,
    };

    // 1. Activate with explicit `grant_dirs` and `allow_local_unix_sockets = true`.
    service
        .bind_for_root(
            "ap-fs",
            RootBindingMode::Active,
            Some(RootActivationOptions {
                access: FileserverMountAccess::ReadOnly,
                allow_network: false,
                host_grant_ids: vec!["grant-ap".to_string()],
                allowed_mounts: vec!["/mnt/apfs".to_string()],
                grant_dirs: vec![expected_grant.clone()],
                allow_local_unix_sockets: true,
            }),
        )
        .unwrap();

    // `binding.json` projects both `grant_dirs` and `allow_local_unix_sockets`.
    let projected: RootPackageBinding =
        serde_json::from_slice(&shell.cat("/installed/ap-fs/binding.json").await.unwrap()).unwrap();
    assert_eq!(projected.grant_dirs, vec![expected_grant.clone()]);
    assert!(projected.allow_local_unix_sockets);

    // 2. Partial `SetBinding` JSON omitting `grant_dirs` & `allow_local_unix_sockets` MUST preserve them.
    let partial_cmd = serde_json::json!({
        "op": "set_binding",
        "request_id": "sb-omitted",
        "mode": "active",
        "access": "read_write",
        "allow_network": true,
        "host_grant_ids": ["grant-ap"],
        "allowed_mounts": ["/mnt/apfs"]
    });
    shell
        .write(
            "/installed/ap-fs/ctl",
            &serde_json::to_vec(&partial_cmd).unwrap(),
        )
        .await
        .unwrap();
    let after_omitted: RootPackageBinding =
        serde_json::from_slice(&shell.cat("/installed/ap-fs/binding.json").await.unwrap()).unwrap();
    assert_eq!(after_omitted.mode, RootBindingMode::Active);
    assert_eq!(after_omitted.access, FileserverMountAccess::ReadWrite);
    assert!(after_omitted.allow_network);
    assert_eq!(after_omitted.grant_dirs, vec![expected_grant.clone()]);
    assert!(after_omitted.allow_local_unix_sockets);

    // 3. Explicit `SetBinding` JSON echoing `grant_dirs` & `allow_local_unix_sockets` preserves them too.
    let echoed_cmd = serde_json::json!({
        "op": "set_binding",
        "request_id": "sb-echoed",
        "mode": "active",
        "access": "read_only",
        "allow_network": false,
        "host_grant_ids": ["grant-ap"],
        "allowed_mounts": ["/mnt/apfs"],
        "grant_dirs": [{ "path": canonical_grant_dir, "access": "read_write" }],
        "allow_local_unix_sockets": true
    });
    shell
        .write(
            "/installed/ap-fs/ctl",
            &serde_json::to_vec(&echoed_cmd).unwrap(),
        )
        .await
        .unwrap();
    let after_echoed: RootPackageBinding =
        serde_json::from_slice(&shell.cat("/installed/ap-fs/binding.json").await.unwrap()).unwrap();
    assert_eq!(after_echoed.access, FileserverMountAccess::ReadOnly);
    assert!(!after_echoed.allow_network);
    assert_eq!(after_echoed.grant_dirs, vec![expected_grant.clone()]);
    assert!(after_echoed.allow_local_unix_sockets);

    // 4. Global `PackageCommand::Bind` omitting `grant_dirs` & `allow_local_unix_sockets` preserves them.
    let bind_res = service
        .execute(PackageCommand::Bind {
            request_id: "bind-preserve".to_string(),
            package_id: "ap-fs".to_string(),
            mode: RootBindingMode::Active,
            access: FileserverMountAccess::ReadWrite,
            allow_network: false,
            host_grant_ids: vec!["grant-ap".to_string()],
            allowed_mounts: vec!["/mnt/apfs".to_string()],
            grant_dirs: None,
            allow_local_unix_sockets: None,
        })
        .unwrap();
    assert!(bind_res.success, "{}", bind_res.message);
    let after_bind = service.root_binding("ap-fs").unwrap().unwrap();
    assert_eq!(after_bind.grant_dirs, vec![expected_grant]);
    assert!(after_bind.allow_local_unix_sockets);

    // 5. Explicitly passing `grant_dirs: []` and `allow_local_unix_sockets: false` clears them.
    let clear_cmd = serde_json::json!({
        "op": "set_binding",
        "request_id": "sb-clear",
        "mode": "active",
        "access": "read_only",
        "allow_network": false,
        "host_grant_ids": [],
        "allowed_mounts": [],
        "grant_dirs": [],
        "allow_local_unix_sockets": false
    });
    shell
        .write(
            "/installed/ap-fs/ctl",
            &serde_json::to_vec(&clear_cmd).unwrap(),
        )
        .await
        .unwrap();
    let after_clear: RootPackageBinding =
        serde_json::from_slice(&shell.cat("/installed/ap-fs/binding.json").await.unwrap()).unwrap();
    assert!(after_clear.grant_dirs.is_empty());
    assert!(!after_clear.allow_local_unix_sockets);
}
