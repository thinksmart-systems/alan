use super::*;
use crate::{FileserverGrantDir, FileserverMountAccess, RootFileserverActivation};

fn activation(access: FileserverMountAccess, allow_network: bool) -> RootFileserverActivation {
    RootFileserverActivation {
        access,
        allow_network,
        ..Default::default()
    }
}

#[test]
fn prepare_fileserver_launch_grant_requires_github_fileserver_identity_and_network_for_host_token()
{
    let granted = prepare_fileserver_launch_grant(
        "github-fileserver",
        "github",
        &activation(FileserverMountAccess::ReadOnly, true),
        TrustPosture::Governed,
        None,
        None,
    )
    .unwrap();
    assert!(granted.allow_host_gh_token);

    for (pkg, svc, net) in [
        ("github-fileserver", "github", false),
        ("third-party-pack", "github", true),
        ("github-fileserver", "other", true),
    ] {
        let denied = prepare_fileserver_launch_grant(
            pkg,
            svc,
            &activation(FileserverMountAccess::ReadOnly, net),
            TrustPosture::Governed,
            None,
            None,
        )
        .unwrap();
        assert!(
            !denied.allow_host_gh_token,
            "expected allow_host_gh_token=false for ({pkg}, {svc}, net={net})"
        );
    }
}

#[test]
fn prepare_fileserver_launch_grant_requires_gdrive_fileserver_identity_and_network_for_auth() {
    let granted = prepare_fileserver_launch_grant(
        "gdrive-fileserver",
        "gdrive",
        &activation(FileserverMountAccess::ReadWrite, true),
        TrustPosture::Governed,
        None,
        None,
    )
    .unwrap();
    let auth_env = granted
        .runtime_env
        .get("ALAN_GDRIVEFS_AUTH_STORAGE")
        .expect("gdrive-fileserver with allow_network=true must set ALAN_GDRIVEFS_AUTH_STORAGE");
    let auth_parent = Path::new(auth_env).parent().unwrap();
    assert!(
        granted.host_mounts.iter().any(|mount| {
            mount.namespace_path == Path::new("/host/gdrive-auth")
                && mount.host_path == auth_parent
                && mount.access == ReifiedMountAccess::ReadWrite
        }),
        "expected ReadWrite /host/gdrive-auth mount in {:?}",
        granted.host_mounts
    );

    for (pkg, svc, net) in [
        ("gdrive-fileserver", "gdrive", false),
        ("third-party-pack", "gdrive", true),
        ("gdrive-fileserver", "other", true),
    ] {
        let denied = prepare_fileserver_launch_grant(
            pkg,
            svc,
            &activation(FileserverMountAccess::ReadWrite, net),
            TrustPosture::Governed,
            None,
            None,
        )
        .unwrap();
        assert!(
            !denied
                .runtime_env
                .contains_key("ALAN_GDRIVEFS_AUTH_STORAGE"),
            "expected no ALAN_GDRIVEFS_AUTH_STORAGE for ({pkg}, {svc}, net={net})"
        );
        assert!(
            !denied
                .host_mounts
                .iter()
                .any(|mount| mount.namespace_path == Path::new("/host/gdrive-auth")),
            "expected no /host/gdrive-auth mount for ({pkg}, {svc}, net={net})"
        );
    }

    let temp = tempfile::tempdir().unwrap();
    let explicit = temp.path().join("custom/gdrive/auth.json");
    std::fs::create_dir_all(explicit.parent().unwrap()).unwrap();
    let (resolved_file, resolved_dir) = resolve_gdrive_auth_storage_paths(
        Some(explicit.to_str().unwrap()),
        Some(Path::new("/Users/unused")),
        None,
    )
    .unwrap();
    let expected_dir = canonical_or_owned(explicit.parent().unwrap());
    assert_eq!(resolved_dir, expected_dir);
    assert_eq!(resolved_file, expected_dir.join("auth.json"));
}

#[test]
fn prepare_fileserver_launch_grant_gates_desktop_fileserver_env_by_package_identity() {
    let denied = prepare_fileserver_launch_grant(
        "third-party-pack",
        "desktop",
        &activation(FileserverMountAccess::ReadWrite, false),
        TrustPosture::Governed,
        None,
        None,
    )
    .unwrap();
    assert!(!denied.allow_local_unix_sockets);
    assert!(
        !denied.runtime_env.contains_key("ALAN_DESKTOPFS_ALLOW_APPS"),
        "third-party package must not inherit desktop-fileserver allowlist env"
    );
    assert!(
        !denied
            .runtime_env
            .contains_key("ALAN_DESKTOPFS_NSH_DISCOVERY_DIRS"),
        "third-party package must not inherit desktop-fileserver discovery dir env"
    );
    assert!(
        !denied.runtime_env.contains_key("ALAN_DESKTOPFS_TAINTED"),
        "third-party package must not inherit desktop-fileserver tainted env"
    );
    assert!(
        !denied
            .runtime_env
            .contains_key("ALAN_DESKTOPFS_ALLOW_FULL_SCREEN"),
        "third-party package must not inherit desktop-fileserver full-screen env"
    );
}

#[test]
fn preinstalled_github_fileserver_snapshot_matches_source_and_seeds_catalog_only() {
    let pkg_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("packages/github-fileserver");
    let embedded = preinstalled_github_fileserver_snapshot().unwrap();
    #[cfg(unix)]
    {
        let from_dir = PackageSnapshot::from_directory(&pkg_dir).unwrap();
        assert_eq!(embedded, from_dir);
    }
    assert!(
        alan_agent_engine::skills::preinstalled_skill_package_ids()
            .all(|id| id != GITHUB_FILESERVER_PACKAGE_ID)
    );

    let service = PackageService::ephemeral().unwrap();
    seed_preinstalled_packages(&service).unwrap();

    let record = service.resolve(GITHUB_FILESERVER_PACKAGE_ID).unwrap();
    assert_eq!(record.kind, PackageKind::Preinstalled);
    assert_eq!(record.export_kind, PackageExportKind::Fileserver);
    assert_eq!(
        record.fileserver_export.as_ref().unwrap().service_id,
        "github"
    );
    assert!(
        service
            .root_binding(GITHUB_FILESERVER_PACKAGE_ID)
            .unwrap()
            .is_none(),
        "preinstalled github-fileserver must seed catalog-only with no Root binding"
    );

    let listed = service
        .execute(crate::PackageCommand::List {
            request_id: "list-preinstalled".to_string(),
        })
        .unwrap();
    assert!(listed.success);
    let catalog = listed.catalog.unwrap();
    let entry = catalog.packages.get(GITHUB_FILESERVER_PACKAGE_ID).unwrap();
    assert_eq!(entry.kind, PackageKind::Preinstalled);
    assert_eq!(entry.export_kind, PackageExportKind::Fileserver);

    // Enabling after preinstalled seeding works without a local source checkout.
    let binding = service
        .bind_for_root(
            GITHUB_FILESERVER_PACKAGE_ID,
            RootBindingMode::Active,
            Some(crate::RootFileserverActivation {
                access: FileserverMountAccess::ReadWrite,
                allow_network: true,
                ..Default::default()
            }),
        )
        .unwrap();
    assert_eq!(binding.mode, RootBindingMode::Active);
    assert!(binding.fileserver.as_ref().unwrap().allow_network);
}

#[test]
fn seed_preinstalled_packages_preserves_operator_installed_github_fileserver() {
    let pkg_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("packages/github-fileserver");
    let snapshot = PackageSnapshot::from_directory(&pkg_dir).unwrap();
    let service = PackageService::ephemeral().unwrap();
    let installed = service
        .execute(crate::PackageCommand::Install {
            request_id: "operator-install-gh".to_string(),
            package_id: GITHUB_FILESERVER_PACKAGE_ID.to_string(),
            snapshot,
        })
        .unwrap();
    assert!(installed.success, "{}", installed.message);

    seed_preinstalled_packages(&service).unwrap();
    let record = service.resolve(GITHUB_FILESERVER_PACKAGE_ID).unwrap();
    assert_eq!(record.kind, PackageKind::Installed);
}

#[test]
fn prepare_fileserver_launch_grant_isolates_browser_profile_and_requires_browser_identity() {
    let granted = prepare_fileserver_launch_grant(
        "browser-fileserver",
        "browser",
        &activation(FileserverMountAccess::ReadWrite, true),
        TrustPosture::Governed,
        None,
        None,
    )
    .unwrap();
    let profile_env = granted
        .runtime_env
        .get("ALAN_BROWSERFS_PROFILE_DIR")
        .expect("browser-fileserver must set ALAN_BROWSERFS_PROFILE_DIR");
    let downloads_env = granted
        .runtime_env
        .get("ALAN_BROWSERFS_DOWNLOADS_DIR")
        .expect("browser-fileserver must set ALAN_BROWSERFS_DOWNLOADS_DIR");
    assert!(
        crate::browserfs::validate_isolated_profile_dir(Path::new(profile_env)).is_ok(),
        "resolved browser profile dir must pass isolation guard: {profile_env}"
    );
    assert!(
        crate::browserfs::validate_isolated_profile_dir(Path::new(downloads_env)).is_ok(),
        "resolved browser downloads dir must pass isolation guard: {downloads_env}"
    );
    assert!(
        granted.host_mounts.iter().any(|mount| {
            mount.namespace_path == Path::new("/host/browser-profile")
                && mount.access == ReifiedMountAccess::ReadWrite
                && mount.host_path.is_dir()
        }),
        "expected existing ReadWrite /host/browser-profile mount in {:?}",
        granted.host_mounts
    );
    assert!(
        granted.host_mounts.iter().any(|mount| {
            mount.namespace_path == Path::new("/host/browser-downloads")
                && mount.access == ReifiedMountAccess::ReadWrite
                && mount.host_path.is_dir()
        }),
        "expected existing ReadWrite /host/browser-downloads mount in {:?}",
        granted.host_mounts
    );

    // Fresh installation with nonexistent nested default storage dirs MUST create both
    // directories on the Host before confinement so Landlock/Seatbelt mount existing RW roots.
    let fresh_home = tempfile::tempdir().unwrap();
    let (fresh_profile, fresh_downloads) = crate::browserfs::cdp_ws::prepare_browser_storage_dirs(
        None,
        None,
        Some(fresh_home.path()),
        None,
    )
    .unwrap();
    assert!(fresh_profile.is_dir(), "profile dir must be pre-created");
    assert!(
        fresh_downloads.is_dir(),
        "downloads dir must be pre-created"
    );

    for (pkg, svc) in [
        ("third-party-pack", "browser"),
        ("browser-fileserver", "other"),
    ] {
        let denied = prepare_fileserver_launch_grant(
            pkg,
            svc,
            &activation(FileserverMountAccess::ReadWrite, true),
            TrustPosture::Governed,
            None,
            None,
        )
        .unwrap();
        assert!(
            !denied
                .runtime_env
                .contains_key("ALAN_BROWSERFS_PROFILE_DIR"),
            "unexpected ALAN_BROWSERFS_PROFILE_DIR for ({pkg}, {svc})"
        );
        assert!(
            !denied
                .host_mounts
                .iter()
                .any(|m| m.namespace_path == Path::new("/host/browser-profile")),
            "unexpected /host/browser-profile mount for ({pkg}, {svc})"
        );
    }
}

#[test]
fn prepare_fileserver_launch_grant_wires_explicit_grant_dirs_and_local_sockets_fail_closed() {
    let tmp = tempfile::tempdir().unwrap();
    let home = std::fs::canonicalize(tmp.path()).unwrap();
    let slowpage_dir = home.join("Library/Application Support/app.slowpage.reader");
    let project_dir = home.join("Developer/cadio-proj");
    std::fs::create_dir_all(&slowpage_dir).unwrap();
    std::fs::create_dir_all(&project_dir).unwrap();

    // 1. Valid `ro` and `rw` grants + `allow_local_unix_sockets` wire into host_mounts & env vars.
    let act = RootFileserverActivation {
        access: FileserverMountAccess::ReadWrite,
        allow_network: false,
        host_grant_ids: Vec::new(),
        grant_dirs: vec![
            FileserverGrantDir {
                path: slowpage_dir.clone(),
                access: FileserverMountAccess::ReadOnly,
            },
            FileserverGrantDir {
                path: project_dir.clone(),
                access: FileserverMountAccess::ReadWrite,
            },
        ],
        allow_local_unix_sockets: true,
    };
    let grant = prepare_fileserver_launch_grant(
        "slowpage-fileserver",
        "slowpage",
        &act,
        TrustPosture::Governed,
        None,
        None,
    )
    .unwrap();

    assert!(grant.allow_local_unix_sockets);
    assert_eq!(
        grant
            .runtime_env
            .get("ALAN_FILESERVER_DATA_DIR")
            .map(String::as_str),
        Some(slowpage_dir.to_str().unwrap())
    );
    let grants_json: serde_json::Value = serde_json::from_str(
        grant
            .runtime_env
            .get("ALAN_FILESERVER_GRANT_DIRS_JSON")
            .expect("ALAN_FILESERVER_GRANT_DIRS_JSON must be populated"),
    )
    .unwrap();
    assert_eq!(
        grants_json,
        serde_json::json!([
            { "path": slowpage_dir.display().to_string(), "access": "ro" },
            { "path": project_dir.display().to_string(), "access": "rw" },
        ])
    );
    assert!(grant.host_mounts.iter().any(|m| {
        m.namespace_path == Path::new("/host/grant-dir-0")
            && m.host_path == slowpage_dir
            && m.access == ReifiedMountAccess::ReadOnly
    }));
    assert!(grant.host_mounts.iter().any(|m| {
        m.namespace_path == Path::new("/host/grant-dir-1")
            && m.host_path == project_dir
            && m.access == ReifiedMountAccess::ReadWrite
    }));

    // 2. Sensitive paths fail closed at `prepare_fileserver_launch_grant` too (even if forged in JSON).
    for sensitive in [Path::new("/"), Path::new("/etc")] {
        if sensitive.exists() {
            let bad = RootFileserverActivation {
                access: FileserverMountAccess::ReadOnly,
                grant_dirs: vec![FileserverGrantDir {
                    path: sensitive.to_path_buf(),
                    access: FileserverMountAccess::ReadOnly,
                }],
                ..Default::default()
            };
            assert!(
                prepare_fileserver_launch_grant(
                    "evil-fileserver",
                    "evil",
                    &bad,
                    TrustPosture::Governed,
                    None,
                    None,
                )
                .is_err(),
                "must fail closed for {}",
                sensitive.display()
            );
        }
    }

    // 3. Explicit validator rejects ~/Library, ~/Library/Keychains, ~/.ssh under synthetic home.
    for rel in ["Library", "Library/Keychains", ".ssh"] {
        let dir = home.join(rel);
        std::fs::create_dir_all(&dir).unwrap();
        let mut mounts = Vec::new();
        let mut env = BTreeMap::new();
        let err = crate::runtime::packages_fileserver::apply_explicit_fileserver_grant_dirs_with(
            &[FileserverGrantDir {
                path: dir.clone(),
                access: FileserverMountAccess::ReadOnly,
            }],
            &mut mounts,
            &mut env,
            |p| crate::validate_fileserver_grant_dir_for_env(p, Some(&home), None),
        );
        assert!(err.is_err(), "must reject synthetic {}", dir.display());
        assert!(mounts.is_empty());
        assert!(env.is_empty());
    }

    // 4. Backward-compatible deserialization of legacy RootFileserverActivation JSON.
    let legacy: RootFileserverActivation =
        serde_json::from_str(r#"{"access":"read_write","allow_network":true}"#).unwrap();
    assert_eq!(legacy.access, FileserverMountAccess::ReadWrite);
    assert!(legacy.allow_network);
    assert!(legacy.grant_dirs.is_empty());
    assert!(!legacy.allow_local_unix_sockets);
}

#[test]
fn desktop_fileserver_discovery_mounts_default_existing_thinksmart_dirs_ro_when_env_unset() {
    let tmp = tempfile::tempdir().unwrap();
    let home = std::fs::canonicalize(tmp.path()).unwrap();
    let m3_dir = home.join("Library/Application Support/M3");
    let slowpage_dir = home.join("Library/Application Support/app.slowpage.reader");
    std::fs::create_dir_all(&m3_dir).unwrap();
    std::fs::create_dir_all(&slowpage_dir).unwrap();

    let mut mounts = Vec::new();
    let mut env = BTreeMap::new();
    let mut allow_unix = false;
    crate::runtime::packages_fileserver::configure_desktop_fileserver_discovery(
        None,
        || vec![m3_dir.clone(), slowpage_dir.clone()],
        &mut mounts,
        &mut env,
        &mut allow_unix,
    );
    assert!(allow_unix);
    assert_eq!(mounts.len(), 2);
    assert!(
        mounts
            .iter()
            .all(|m| m.access == ReifiedMountAccess::ReadOnly)
    );
    assert!(mounts.iter().any(|m| m.host_path == m3_dir));
    assert!(mounts.iter().any(|m| m.host_path == slowpage_dir));
    assert!(
        !mounts.iter().any(|m| m.host_path == home.join("Library")),
        "must never mount ~/Library itself"
    );
    let raw_env = env
        .get("ALAN_DESKTOPFS_NSH_DISCOVERY_DIRS")
        .expect("env var set");
    let parsed: Vec<PathBuf> = std::env::split_paths(raw_env).collect();
    assert_eq!(parsed, vec![m3_dir, slowpage_dir]);
}

#[cfg(unix)]
#[tokio::test]
async fn live_confined_stdio_q_fileserver_reads_granted_dir_and_receives_standardized_env() {
    use crate::{
        PackageCommand, PackageSnapshot, PackageSnapshotEntry, ServiceManager, ServiceManagerConfig,
    };
    use alan_agent_engine::{AgentProcessConfig, LlmClient, ToolRegistry};
    use alan_llm::MockLlmProvider;

    let tmp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let pkg_store = base.join("packages");
    let ro_dir = base.join("app-data-ro");
    let rw_dir = base.join("app-data-rw");
    std::fs::create_dir_all(&ro_dir).unwrap();
    std::fs::create_dir_all(&rw_dir).unwrap();
    std::fs::write(ro_dir.join("books.json"), r#"[{"id":"b1","title":"Demo"}]"#).unwrap();

    let script = r#"#!/usr/bin/env python3
import json
import os
import sys

data_dir = os.environ.get("ALAN_FILESERVER_DATA_DIR", "")
grants_raw = os.environ.get("ALAN_FILESERVER_GRANT_DIRS_JSON", "[]")
grants = json.loads(grants_raw)
with open(os.path.join(data_dir, "books.json"), "r", encoding="utf-8") as fh:
    books = json.load(fh)

rw_dir = grants[1]["path"]
with open(os.path.join(rw_dir, "written.txt"), "w", encoding="utf-8") as fh:
    fh.write("ok")

ro_write_blocked = False
try:
    with open(os.path.join(data_dir, "forbidden.txt"), "w", encoding="utf-8") as fh:
        fh.write("nope")
except OSError:
    ro_write_blocked = True

PAYLOAD = json.dumps({
    "data_dir": data_dir,
    "grants": grants,
    "books": books,
    "ro_write_blocked": ro_write_blocked,
}).encode("utf-8")

fids = {0: "root"}

def stat_for(node):
    if node == "root":
        return {"name": "", "qid": {"kind": "dir", "version": 0, "path": 1}, "length": 0, "executable": False, "writable": False}
    if node == "info.json":
        return {"name": "info.json", "qid": {"kind": "file", "version": 0, "path": 2}, "length": len(PAYLOAD), "executable": False, "writable": False}
    return None

for line in sys.stdin:
    if not line.strip():
        continue
    frame = json.loads(line)
    req = frame["request"]
    op = req["op"]
    if op == "stat":
        node = fids.get(req["fid"])
        st = stat_for(node)
        resp = {"status": "ok", "tag": frame["tag"], "response": {"op": "stat", "stat": st}} if st else {"status": "error", "tag": frame["tag"], "code": "not_found"}
    elif op == "walk":
        base_node = fids.get(req["fid"])
        names = req["names"]
        if base_node is None:
            resp = {"status": "error", "tag": frame["tag"], "code": "not_found"}
        elif not names:
            fids[req["newfid"]] = base_node
            resp = {"status": "ok", "tag": frame["tag"], "response": {"op": "walk", "qid": stat_for(base_node)["qid"]}}
        elif base_node == "root" and names == ["info.json"]:
            fids[req["newfid"]] = "info.json"
            resp = {"status": "ok", "tag": frame["tag"], "response": {"op": "walk", "qid": stat_for("info.json")["qid"]}}
        else:
            resp = {"status": "error", "tag": frame["tag"], "code": "not_found"}
    elif op == "open":
        node = fids.get(req["fid"])
        st = stat_for(node)
        resp = {"status": "ok", "tag": frame["tag"], "response": {"op": "open", "qid": st["qid"]}} if st else {"status": "error", "tag": frame["tag"], "code": "not_found"}
    elif op == "read":
        node = fids.get(req["fid"])
        off, cnt = req["offset"], req["count"]
        raw = b"info.json" if node == "root" else (PAYLOAD if node == "info.json" else None)
        resp = {"status": "ok", "tag": frame["tag"], "response": {"op": "read", "data": list(raw[off:off+cnt])}} if raw is not None else {"status": "error", "tag": frame["tag"], "code": "not_found"}
    elif op == "clunk":
        if req["fid"] != 0:
            fids.pop(req["fid"], None)
        resp = {"status": "ok", "tag": frame["tag"], "response": {"op": "clunk"}}
    else:
        resp = {"status": "error", "tag": frame["tag"], "code": "unsupported"}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#;

    let pkg_service = PackageService::open(pkg_store.clone()).unwrap();
    let snap = PackageSnapshot {
        source_name: "fixture-app-fileserver".to_string(),
        entries: vec![
            PackageSnapshotEntry {
                path: "alan-package.toml".to_string(),
                bytes: br#"
schema_version = 1
kind = "fileserver"
description = "Confined grant-dir fixture fileserver"

[fileserver]
id = "fixture_app"
entrypoint = "bin/server.py"
allow_network = false

[fileserver.transport]
type = "stdio"
"#
                .to_vec(),
                executable: false,
            },
            PackageSnapshotEntry {
                path: "bin/server.py".to_string(),
                bytes: script.as_bytes().to_vec(),
                executable: true,
            },
        ],
    };
    let installed = pkg_service
        .execute(PackageCommand::Install {
            request_id: "install-fixture-app".to_string(),
            package_id: "fixture-app-fileserver".to_string(),
            snapshot: snap,
        })
        .unwrap();
    assert!(installed.success, "{}", installed.message);

    let binding = pkg_service
        .bind_for_root(
            "fixture-app-fileserver",
            RootBindingMode::Active,
            Some(RootFileserverActivation {
                access: FileserverMountAccess::ReadOnly,
                allow_network: false,
                host_grant_ids: Vec::new(),
                grant_dirs: vec![
                    FileserverGrantDir {
                        path: ro_dir.clone(),
                        access: FileserverMountAccess::ReadOnly,
                    },
                    FileserverGrantDir {
                        path: rw_dir.clone(),
                        access: FileserverMountAccess::ReadWrite,
                    },
                ],
                allow_local_unix_sockets: false,
            }),
        )
        .unwrap();

    let mut cfg = ServiceManagerConfig::ephemeral(
        AgentProcessConfig::default(),
        ProcessLaunchContext::root(),
        LlmClient::new(MockLlmProvider::new()),
        ToolRegistry::new(),
    )
    .with_explicit_root_package_bindings(vec![binding]);
    cfg.package_store = Some(pkg_store);

    let manager = ServiceManager::boot(cfg).await.unwrap();
    let local_shell = alan_shell::Shell::new(InProcessTransport::new(
        manager.local_entry().namespace_for_local_client(),
    ));
    let info: serde_json::Value =
        serde_json::from_slice(&local_shell.cat("/mnt/fixture_app/info.json").await.unwrap())
            .unwrap();
    assert_eq!(info["data_dir"], ro_dir.display().to_string());
    assert_eq!(
        info["grants"],
        serde_json::json!([
            { "path": ro_dir.display().to_string(), "access": "ro" },
            { "path": rw_dir.display().to_string(), "access": "rw" },
        ])
    );
    assert_eq!(info["books"][0]["id"], "b1");
    assert_eq!(
        std::fs::read_to_string(rw_dir.join("written.txt")).unwrap(),
        "ok"
    );
    if alan_agent_engine::tools::detect_backend()
        == alan_agent_engine::tools::SandboxBackendKind::Seatbelt
    {
        assert_eq!(
            info["ro_write_blocked"],
            serde_json::json!(true),
            "Seatbelt confinement must block writes inside :ro granted dir"
        );
    }
    manager.shutdown().await.unwrap();
}

#[test]
fn browser_fileserver_forwards_headless_env_and_defaults_on_headless_linux() {
    assert!(
        crate::browserfs::cdp_ws::BROWSER_FORWARDED_ENV_VARS.contains(&"ALAN_BROWSERFS_HEADLESS"),
        "ALAN_BROWSERFS_HEADLESS must be forwarded into confined browser-fileserver"
    );
    assert_eq!(
        crate::browserfs::cdp_ws::resolve_default_headless_env(true, None, None, None),
        Some("1")
    );
    assert_eq!(
        crate::browserfs::cdp_ws::resolve_default_headless_env(true, Some("0"), None, None),
        None
    );
    assert_eq!(
        crate::browserfs::cdp_ws::resolve_default_headless_env(true, None, Some(":0"), None),
        None
    );
    assert_eq!(
        crate::browserfs::cdp_ws::resolve_default_headless_env(true, None, None, Some("wayland-0")),
        None
    );
    assert_eq!(
        crate::browserfs::cdp_ws::resolve_default_headless_env(false, None, None, None),
        None
    );
}
