use super::*;

#[test]
fn prepare_fileserver_launch_grant_requires_github_fileserver_identity_and_network_for_host_token()
{
    let granted = prepare_fileserver_launch_grant(
        "github-fileserver",
        "github",
        FileserverMountAccess::ReadOnly,
        true,
        TrustPosture::Governed,
        None,
        None,
    );
    assert!(granted.allow_host_gh_token);

    for (pkg, svc, net) in [
        ("github-fileserver", "github", false),
        ("third-party-pack", "github", true),
        ("github-fileserver", "other", true),
    ] {
        let denied = prepare_fileserver_launch_grant(
            pkg,
            svc,
            FileserverMountAccess::ReadOnly,
            net,
            TrustPosture::Governed,
            None,
            None,
        );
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
        FileserverMountAccess::ReadWrite,
        true,
        TrustPosture::Governed,
        None,
        None,
    );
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
            FileserverMountAccess::ReadWrite,
            net,
            TrustPosture::Governed,
            None,
            None,
        );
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
        FileserverMountAccess::ReadWrite,
        false,
        TrustPosture::Governed,
        None,
        None,
    );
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
                host_grant_ids: Vec::new(),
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
        FileserverMountAccess::ReadWrite,
        true,
        TrustPosture::Governed,
        None,
        None,
    );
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
            FileserverMountAccess::ReadWrite,
            true,
            TrustPosture::Governed,
            None,
            None,
        );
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
