#![allow(clippy::unwrap_used, reason = "unit test fixtures fail fast")]

use super::*;

fn create_bundle_with_meta(
    root: &Path,
    bundle_id: &str,
    version: &str,
    bundle_version: Option<&str>,
    build_commit: Option<&str>,
) -> PathBuf {
    let app = root.join("Alan.app");
    let macos = app.join("Contents").join("MacOS");
    let bin = app.join("Contents").join("Resources").join("bin");
    std::fs::create_dir_all(&macos).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(macos.join("Alan"), b"#!/bin/sh\necho gui\n").unwrap();
    std::fs::write(bin.join("alan"), b"#!/bin/sh\necho cli\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(macos.join("Alan"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        std::fs::set_permissions(bin.join("alan"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let bv_entry = bundle_version
        .map(|v| format!("  <key>CFBundleVersion</key>\n  <string>{v}</string>\n"))
        .unwrap_or_default();
    let commit_entry = build_commit
        .map(|c| format!("  <key>AlanBuildCommit</key>\n  <string>{c}</string>\n"))
        .unwrap_or_default();
    let plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n  <key>CFBundleIdentifier</key>\n  <string>{bundle_id}</string>\n  <key>CFBundleShortVersionString</key>\n  <string>{version}</string>\n{bv_entry}{commit_entry}</dict></plist>\n"
    );
    std::fs::write(app.join("Contents").join("Info.plist"), plist).unwrap();
    app
}

fn create_bundle(root: &Path, bundle_id: &str, version: &str) -> PathBuf {
    create_bundle_with_meta(root, bundle_id, version, None, None)
}

#[test]
fn detects_enclosing_app_bundle_for_bundled_cli() {
    let temp = tempfile::tempdir().unwrap();
    let app = create_bundle(temp.path(), ALAN_BUNDLE_ID, "0.2.0");
    let canonical_app = std::fs::canonicalize(&app).unwrap();
    let bundled = app.join("Contents/Resources/bin/alan");
    assert_eq!(
        detect_enclosing_app_bundle(Some(&bundled)),
        Some(canonical_app.clone())
    );

    #[cfg(unix)]
    {
        let local_bin = temp.path().join("local-bin");
        std::fs::create_dir_all(&local_bin).unwrap();
        let linked = local_bin.join("alan");
        std::os::unix::fs::symlink(&bundled, &linked).unwrap();
        assert_eq!(
            detect_enclosing_app_bundle(Some(&linked)),
            Some(canonical_app)
        );
    }

    let standalone = temp.path().join(".local/bin/alan");
    assert_eq!(detect_enclosing_app_bundle(Some(&standalone)), None);
}

#[test]
fn resolves_app_install_dir_by_precedence() {
    let temp = tempfile::tempdir().unwrap();
    let explicit = temp.path().join("explicit-apps");
    let env_dir = temp.path().join("env-apps");
    let home = temp.path().join("home");
    let enclosing = temp.path().join("Custom/Alan.app");
    std::fs::create_dir_all(&explicit).unwrap();
    std::fs::create_dir_all(&env_dir).unwrap();
    std::fs::create_dir_all(&home).unwrap();

    assert_eq!(
        resolve_app_install_dir(
            Some(&explicit),
            Some(env_dir.to_str().unwrap()),
            Some(&enclosing),
            Some(&home)
        )
        .unwrap(),
        std::fs::canonicalize(&explicit).unwrap()
    );
    assert_eq!(
        resolve_app_install_dir(
            None,
            Some(env_dir.to_str().unwrap()),
            Some(&enclosing),
            Some(&home)
        )
        .unwrap(),
        std::fs::canonicalize(&env_dir).unwrap()
    );
    assert_eq!(
        resolve_app_install_dir(None, None, Some(&enclosing), Some(&home)).unwrap(),
        canonicalize_with_existing_ancestor(&temp.path().join("Custom")).unwrap()
    );
}

#[test]
fn validates_zip_listings_and_bundle_ownership_cleanly() {
    let valid = "Alan.app/\nAlan.app/Contents/Info.plist\nAlan.app/Contents/MacOS/Alan\nAlan.app/Contents/Resources/bin/alan\n";
    assert!(validate_app_zip_listing(valid).is_ok());

    let valid_macosx = "__MACOSX/\n__MACOSX/._Alan.app\n__MACOSX/Alan.app/Contents/._Info.plist\nAlan.app/\nAlan.app/Contents/Info.plist\nAlan.app/Contents/MacOS/Alan\nAlan.app/Contents/Resources/bin/alan\n";
    assert!(validate_app_zip_listing(valid_macosx).is_ok());

    for bad in [
        "",
        "/Alan.app/Contents/Info.plist",
        "Alan.app/../../escape",
        "Evil.app/Contents/Info.plist\nAlan.app/Contents/MacOS/Alan\nAlan.app/Contents/Resources/bin/alan\nAlan.app/Contents/Info.plist",
        "__MACOSX/Other.app/._Info.plist\nAlan.app/Contents/Info.plist\nAlan.app/Contents/MacOS/Alan\nAlan.app/Contents/Resources/bin/alan",
        "Alan.app/Contents/Info.plist\nAlan.app/Contents/MacOS/Alan",
    ] {
        assert!(
            validate_app_zip_listing(bad).is_err(),
            "expected err for `{bad}`"
        );
    }

    let temp = tempfile::tempdir().unwrap();
    let app_dir = temp.path().join("Apps");
    std::fs::create_dir_all(&app_dir).unwrap();
    let foreign = create_bundle(&app_dir, "com.example.other", "1.0.0");
    assert!(read_installed_app_info(&foreign, false).is_err());
    assert!(read_installed_app_info(&foreign, true).unwrap().is_none());

    let staged_root = temp.path().join("stage");
    let staged = create_bundle(&staged_root, ALAN_BUNDLE_ID, "0.3.0");
    let installed = atomic_install_app_bundle(&app_dir, &staged, true).unwrap();
    assert_eq!(
        read_installed_app_info(&installed, false)
            .unwrap()
            .unwrap()
            .version,
        "0.3.0"
    );
}

#[cfg(unix)]
#[test]
fn rejects_escaping_symlinks_inside_bundle() {
    let temp = tempfile::tempdir().unwrap();
    let app = create_bundle(temp.path(), ALAN_BUNDLE_ID, "0.2.0");
    std::os::unix::fs::symlink("../../../outside", app.join("Contents/MacOS/escape")).unwrap();
    assert!(verify_no_escaping_symlinks(&app, &app).is_err());
}

#[test]
fn enclosing_bundle_requires_app_artifact_or_explicit_install_dir() {
    let temp = tempfile::tempdir().unwrap();
    let enclosing = temp.path().join("Alan.app");
    let err = resolve_app_update_plan(
        None,
        "0.2.0",
        "aarch64-apple-darwin",
        false,
        false,
        false,
        None,
        None,
        Some(&enclosing),
        Some(temp.path()),
        false,
        false,
        AppVersionContext::default(),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("--install-dir"));

    assert!(
        resolve_app_update_plan(
            None,
            "0.2.0",
            "aarch64-apple-darwin",
            false,
            false,
            false,
            None,
            None,
            None,
            Some(temp.path()),
            false,
            false,
            AppVersionContext::default(),
        )
        .unwrap()
        .is_none()
    );
}

#[test]
fn guards_against_automatic_app_downgrade() {
    let temp = tempfile::tempdir().unwrap();
    let app_dir = temp.path().join("Apps");
    std::fs::create_dir_all(&app_dir).unwrap();
    create_bundle(&app_dir, ALAN_BUNDLE_ID, "0.3.0");

    let artifact = super::super::TargetArtifact {
        asset: "Alan-0.2.0-aarch64-apple-darwin.zip".to_string(),
        url: "https://example.invalid/Alan.zip".to_string(),
        sha256: "a".repeat(64),
        size: 123,
        signed: false,
        notarized: false,
        app: None,
    };

    // Ordinary standalone update leaves newer installed Alan.app untouched.
    let plan = resolve_app_update_plan(
        Some(&artifact),
        "0.2.0",
        "aarch64-apple-darwin",
        false,
        false,
        false,
        Some(&app_dir),
        None,
        None,
        Some(temp.path()),
        false,
        false,
        AppVersionContext::default(),
    )
    .unwrap()
    .unwrap();
    assert!(!plan.needs_install);

    // Explicit --app, explicit --version without --force, or enclosing bundle refuses downgrade.
    for (explicit_app, explicit_version, enclosing) in [
        (true, false, None),
        (false, true, None),
        (false, false, Some(app_dir.join("Alan.app"))),
    ] {
        let err = resolve_app_update_plan(
            Some(&artifact),
            "0.2.0",
            "aarch64-apple-darwin",
            explicit_app,
            false,
            explicit_version,
            Some(&app_dir),
            None,
            enclosing.as_deref(),
            Some(temp.path()),
            false,
            false,
            AppVersionContext::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("refusing to downgrade"), "err was: {err}");
    }

    // Explicit --version + --force or channel switch permits installing older version.
    for (explicit_version, force, is_channel_switch) in [(true, true, false), (false, false, true)]
    {
        let allowed = resolve_app_update_plan(
            Some(&artifact),
            "0.2.0",
            "aarch64-apple-darwin",
            false,
            false,
            explicit_version,
            Some(&app_dir),
            None,
            None,
            Some(temp.path()),
            force,
            is_channel_switch,
            AppVersionContext::default(),
        )
        .unwrap()
        .unwrap();
        assert!(allowed.needs_install);
    }
}

#[test]
fn enclosing_bundle_rejects_conflicting_app_dir() {
    let temp = tempfile::tempdir().unwrap();
    let dir_a = temp.path().join("AppsA");
    let dir_b = temp.path().join("AppsB");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    let enclosing = create_bundle(&dir_a, ALAN_BUNDLE_ID, "0.2.0");
    let artifact = super::super::TargetArtifact {
        asset: "Alan-0.3.0-aarch64-apple-darwin.zip".to_string(),
        url: "https://example.invalid/Alan.zip".to_string(),
        sha256: "a".repeat(64),
        size: 123,
        signed: false,
        notarized: false,
        app: None,
    };
    for (exp, env_v) in [(Some(dir_b.as_path()), None), (None, dir_b.to_str())] {
        let err = resolve_app_update_plan(
            Some(&artifact),
            "0.3.0",
            "aarch64-apple-darwin",
            false,
            false,
            false,
            exp,
            env_v,
            Some(&enclosing),
            Some(temp.path()),
            false,
            false,
            AppVersionContext::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("--app-dir") && err.contains("--install-dir"),
            "{err}"
        );
    }
    let ok = resolve_app_update_plan(
        Some(&artifact),
        "0.3.0",
        "aarch64-apple-darwin",
        false,
        false,
        false,
        Some(&dir_a),
        None,
        Some(&enclosing),
        Some(temp.path()),
        false,
        false,
        AppVersionContext::default(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(ok.app_dir, std::fs::canonicalize(&dir_a).unwrap());
}

#[test]
fn channel_neutral_app_bundle_version_matching_and_beta_updates_work() {
    assert!(app_bundle_version_matches(
        "0.1.15",
        "0.1.15-beta.20261226.400"
    ));
    assert!(app_bundle_version_matches(
        "0.1.15-beta.20261226.400",
        "0.1.15-beta.20261226.400"
    ));
    assert!(app_bundle_version_matches("0.1.15", "0.1.15"));
    assert!(!app_bundle_version_matches(
        "0.1.14",
        "0.1.15-beta.20261226.400"
    ));
    assert!(!app_bundle_version_matches(
        "0.1.15-beta.20261226.400",
        "0.1.15"
    ));

    let temp = tempfile::tempdir().unwrap();
    let app_dir = temp.path().join("Apps");
    std::fs::create_dir_all(&app_dir).unwrap();
    let app = create_bundle_with_meta(
        &app_dir,
        ALAN_BUNDLE_ID,
        "0.1.15",
        Some("400"),
        Some("1111111"),
    );
    let canonical_app = std::fs::canonicalize(&app).unwrap();
    let bundled_cli_sha =
        super::super::archive::sha256_file(&canonical_app.join("Contents/Resources/bin/alan"))
            .unwrap();
    let store = alan_os_host::SystemStorePaths::from_data_dir(&temp.path().join("store")).unwrap();
    super::super::receipt::write_app_install_receipt(
        &store,
        &super::super::receipt::InstallReceipt {
            schema_version: 1,
            version: "0.1.15-beta.20261226.400".to_string(),
            channel: "beta".to_string(),
            tag: Some("beta".to_string()),
            commit: Some("1111111".to_string()),
            archive_sha256: Some("a".repeat(64)),
            binary_sha256: Some(bundled_cli_sha),
            app_bundle_path: Some(canonical_app.display().to_string()),
            cli_path: None,
            installed_at_rfc3339: None,
        },
    )
    .unwrap();

    let beta_artifact = super::super::TargetArtifact {
        asset: "Alan-0.1.15-beta.20261226.401-aarch64-apple-darwin.zip".to_string(),
        url: "https://example.invalid/Alan-beta.zip".to_string(),
        sha256: "b".repeat(64),
        size: 123,
        signed: false,
        notarized: false,
        app: None,
    };

    // 1. Channel-neutral Alan.app (Info.plist=0.1.15) with app receipt updates to newer beta cleanly.
    let plan = resolve_app_update_plan(
        Some(&beta_artifact),
        "0.1.15-beta.20261226.401",
        "aarch64-apple-darwin",
        false,
        false,
        false,
        Some(&app_dir),
        None,
        Some(&canonical_app),
        Some(temp.path()),
        false,
        false,
        AppVersionContext {
            manifest_channel: Some(super::super::ReleaseChannel::Beta),
            manifest_commit: Some("2222222"),
            configured_channel: None,
            selected_channel: Some(super::super::ReleaseChannel::Beta),
            explicit_channel_arg: None,
            enclosing_commit: Some("1111111"),
            enclosing_receipt: None,
            system_store: Some(&store),
        },
    )
    .unwrap()
    .unwrap();
    assert!(plan.needs_install);
    assert!(!plan.matches_candidate);
    assert_eq!(
        plan.current_version.as_deref(),
        Some("0.1.15-beta.20261226.400")
    );

    // 2. Channel-neutral Alan.app WITHOUT any receipt still updates to newer beta (no false downgrade error).
    let plan_no_receipt = resolve_app_update_plan(
        Some(&beta_artifact),
        "0.1.15-beta.20261226.401",
        "aarch64-apple-darwin",
        false,
        false,
        false,
        Some(&app_dir),
        None,
        Some(&canonical_app),
        Some(temp.path()),
        false,
        false,
        AppVersionContext {
            manifest_channel: Some(super::super::ReleaseChannel::Beta),
            manifest_commit: Some("2222222"),
            configured_channel: None,
            selected_channel: Some(super::super::ReleaseChannel::Beta),
            explicit_channel_arg: None,
            enclosing_commit: Some("1111111"),
            enclosing_receipt: None,
            system_store: None,
        },
    )
    .unwrap()
    .unwrap();
    assert!(plan_no_receipt.needs_install);

    // 3. Promoted Stable on exact same commit does not re-download Alan.app.
    let stable_artifact = super::super::TargetArtifact {
        asset: "Alan-0.1.15-aarch64-apple-darwin.zip".to_string(),
        url: "https://example.invalid/Alan-stable.zip".to_string(),
        sha256: "c".repeat(64),
        size: 123,
        signed: false,
        notarized: false,
        app: None,
    };
    let promoted = resolve_app_update_plan(
        Some(&stable_artifact),
        "0.1.15",
        "aarch64-apple-darwin",
        false,
        false,
        false,
        Some(&app_dir),
        None,
        Some(&canonical_app),
        Some(temp.path()),
        false,
        false,
        AppVersionContext {
            manifest_channel: Some(super::super::ReleaseChannel::Stable),
            manifest_commit: Some("1111111"),
            configured_channel: None,
            selected_channel: Some(super::super::ReleaseChannel::Stable),
            explicit_channel_arg: Some(super::super::ReleaseChannel::Stable),
            enclosing_commit: Some("1111111"),
            enclosing_receipt: None,
            system_store: Some(&store),
        },
    )
    .unwrap()
    .unwrap();
    assert!(!promoted.needs_install);
    assert!(promoted.matches_candidate);
}

#[test]
fn force_alone_preserves_app_downgrade_guard() {
    let temp = tempfile::tempdir().unwrap();
    let app_dir = temp.path().join("Apps");
    std::fs::create_dir_all(&app_dir).unwrap();
    let app = create_bundle_with_meta(
        &app_dir,
        ALAN_BUNDLE_ID,
        "0.1.16",
        Some("500"),
        Some("aaaaaaa"),
    );

    let older_artifact = super::super::TargetArtifact {
        asset: "Alan-0.1.15-aarch64-apple-darwin.zip".to_string(),
        url: "https://example.invalid/Alan-0.1.15.zip".to_string(),
        sha256: "a".repeat(64),
        size: 123,
        signed: false,
        notarized: false,
        app: None,
    };

    // Standalone CLI update with `--force` (no `--version`, no channel switch) must NOT
    // downgrade a newer installed Alan.app.
    let passive_force = resolve_app_update_plan(
        Some(&older_artifact),
        "0.1.15",
        "aarch64-apple-darwin",
        false,
        false,
        false,
        Some(&app_dir),
        None,
        None,
        Some(temp.path()),
        true,
        false,
        AppVersionContext {
            manifest_channel: Some(super::super::ReleaseChannel::Stable),
            manifest_commit: Some("bbbbbbb"),
            selected_channel: Some(super::super::ReleaseChannel::Stable),
            ..AppVersionContext::default()
        },
    )
    .unwrap()
    .unwrap();
    assert!(!passive_force.needs_install);
    assert!(!passive_force.matches_candidate);

    // Explicit `--app --force` (or enclosing bundle with `--force`) without `--version` must
    // still refuse to downgrade the newer Alan.app.
    for (explicit_app, enclosing) in [(true, None), (false, Some(app.as_path()))] {
        let err = resolve_app_update_plan(
            Some(&older_artifact),
            "0.1.15",
            "aarch64-apple-darwin",
            explicit_app,
            false,
            false,
            Some(&app_dir),
            None,
            enclosing,
            Some(temp.path()),
            true,
            false,
            AppVersionContext {
                manifest_channel: Some(super::super::ReleaseChannel::Stable),
                manifest_commit: Some("bbbbbbb"),
                selected_channel: Some(super::super::ReleaseChannel::Stable),
                ..AppVersionContext::default()
            },
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("refusing to downgrade"), "err was: {err}");
    }

    // Combining `--version` + `--force` permits the explicit downgrade.
    let explicit_downgrade = resolve_app_update_plan(
        Some(&older_artifact),
        "0.1.15",
        "aarch64-apple-darwin",
        true,
        false,
        true,
        Some(&app_dir),
        None,
        None,
        Some(temp.path()),
        true,
        false,
        AppVersionContext {
            manifest_channel: Some(super::super::ReleaseChannel::Stable),
            manifest_commit: Some("bbbbbbb"),
            ..AppVersionContext::default()
        },
    )
    .unwrap()
    .unwrap();
    assert!(explicit_downgrade.needs_install);

    // Same-version or same-commit `--force` still reinstalls cleanly.
    let same_artifact = super::super::TargetArtifact {
        asset: "Alan-0.1.16-aarch64-apple-darwin.zip".to_string(),
        url: "https://example.invalid/Alan-0.1.16.zip".to_string(),
        sha256: "b".repeat(64),
        size: 123,
        signed: false,
        notarized: false,
        app: None,
    };
    let same_force = resolve_app_update_plan(
        Some(&same_artifact),
        "0.1.16",
        "aarch64-apple-darwin",
        true,
        false,
        false,
        Some(&app_dir),
        None,
        None,
        Some(temp.path()),
        true,
        false,
        AppVersionContext {
            manifest_channel: Some(super::super::ReleaseChannel::Stable),
            manifest_commit: Some("aaaaaaa"),
            selected_channel: Some(super::super::ReleaseChannel::Stable),
            ..AppVersionContext::default()
        },
    )
    .unwrap()
    .unwrap();
    assert!(same_force.needs_install);
    assert!(same_force.matches_candidate);
}

#[test]
fn channel_neutral_app_updates_independently_of_standalone_cli() {
    let temp = tempfile::tempdir().unwrap();
    let app_dir = temp.path().join("Apps");
    std::fs::create_dir_all(&app_dir).unwrap();
    let app = create_bundle_with_meta(
        &app_dir,
        ALAN_BUNDLE_ID,
        "0.1.15",
        Some("400"),
        Some("1111111"),
    );
    let canonical_app = std::fs::canonicalize(&app).unwrap();
    let bundled_cli_sha =
        super::super::archive::sha256_file(&canonical_app.join("Contents/Resources/bin/alan"))
            .unwrap();
    let store = alan_os_host::SystemStorePaths::from_data_dir(&temp.path().join("store")).unwrap();

    // Simulate `--no-app` updating the standalone CLI to beta .401 (overwriting install-receipt.json
    // with app_bundle_path = None), while app-install-receipt.json retains beta .400.
    super::super::receipt::write_app_install_receipt(
        &store,
        &super::super::receipt::InstallReceipt {
            schema_version: 1,
            version: "0.1.15-beta.20261226.400".to_string(),
            channel: "beta".to_string(),
            tag: Some("beta".to_string()),
            commit: Some("1111111".to_string()),
            archive_sha256: Some("a".repeat(64)),
            binary_sha256: Some(bundled_cli_sha),
            app_bundle_path: Some(canonical_app.display().to_string()),
            cli_path: None,
            installed_at_rfc3339: None,
        },
    )
    .unwrap();
    super::super::receipt::write_install_receipt(
        &store,
        &super::super::receipt::InstallReceipt {
            schema_version: 1,
            version: "0.1.15-beta.20261226.401".to_string(),
            channel: "beta".to_string(),
            tag: Some("beta".to_string()),
            commit: Some("2222222".to_string()),
            archive_sha256: Some("b".repeat(64)),
            binary_sha256: Some("c".repeat(64)),
            app_bundle_path: None,
            cli_path: Some("/tmp/bin/alan".to_string()),
            installed_at_rfc3339: None,
        },
    )
    .unwrap();

    let beta_401 = super::super::TargetArtifact {
        asset: "Alan-0.1.15-beta.20261226.401-aarch64-apple-darwin.zip".to_string(),
        url: "https://example.invalid/Alan-beta-401.zip".to_string(),
        sha256: "d".repeat(64),
        size: 123,
        signed: false,
        notarized: false,
        app: None,
    };

    // Standalone CLI is already on commit 2222222 (is_channel_switch = false, enclosing = None),
    // yet `--app --channel beta` resolves app provenance independently and upgrades Alan.app.
    let via_app_receipt = resolve_app_update_plan(
        Some(&beta_401),
        "0.1.15-beta.20261226.401",
        "aarch64-apple-darwin",
        true,
        false,
        false,
        Some(&app_dir),
        None,
        None,
        Some(temp.path()),
        false,
        false,
        AppVersionContext {
            manifest_channel: Some(super::super::ReleaseChannel::Beta),
            manifest_commit: Some("2222222"),
            configured_channel: None,
            selected_channel: Some(super::super::ReleaseChannel::Beta),
            explicit_channel_arg: Some(super::super::ReleaseChannel::Beta),
            enclosing_commit: None,
            enclosing_receipt: None,
            system_store: Some(&store),
        },
    )
    .unwrap()
    .unwrap();
    assert!(via_app_receipt.needs_install);
    assert_eq!(
        via_app_receipt.current_version.as_deref(),
        Some("0.1.15-beta.20261226.400")
    );

    // Even with NO receipts at all, Info.plist (CFBundleVersion=400, AlanBuildCommit=1111111)
    // upgrades to .401, treats .400 as up-to-date, and refuses .399 as a downgrade.
    let no_receipt_upgrade = resolve_app_update_plan(
        Some(&beta_401),
        "0.1.15-beta.20261226.401",
        "aarch64-apple-darwin",
        true,
        false,
        false,
        Some(&app_dir),
        None,
        None,
        Some(temp.path()),
        false,
        false,
        AppVersionContext {
            manifest_channel: Some(super::super::ReleaseChannel::Beta),
            manifest_commit: Some("2222222"),
            selected_channel: Some(super::super::ReleaseChannel::Beta),
            explicit_channel_arg: Some(super::super::ReleaseChannel::Beta),
            ..AppVersionContext::default()
        },
    )
    .unwrap()
    .unwrap();
    assert!(no_receipt_upgrade.needs_install);

    let no_receipt_same = resolve_app_update_plan(
        Some(&beta_401),
        "0.1.15-beta.20261226.400",
        "aarch64-apple-darwin",
        true,
        false,
        false,
        Some(&app_dir),
        None,
        None,
        Some(temp.path()),
        false,
        false,
        AppVersionContext {
            manifest_channel: Some(super::super::ReleaseChannel::Beta),
            manifest_commit: Some("1111111"),
            selected_channel: Some(super::super::ReleaseChannel::Beta),
            explicit_channel_arg: Some(super::super::ReleaseChannel::Beta),
            ..AppVersionContext::default()
        },
    )
    .unwrap()
    .unwrap();
    assert!(!no_receipt_same.needs_install);
    assert!(no_receipt_same.matches_candidate);

    let no_receipt_downgrade = resolve_app_update_plan(
        Some(&beta_401),
        "0.1.15-beta.20261226.399",
        "aarch64-apple-darwin",
        true,
        false,
        false,
        Some(&app_dir),
        None,
        None,
        Some(temp.path()),
        false,
        false,
        AppVersionContext {
            manifest_channel: Some(super::super::ReleaseChannel::Beta),
            manifest_commit: Some("0000000"),
            selected_channel: Some(super::super::ReleaseChannel::Beta),
            explicit_channel_arg: Some(super::super::ReleaseChannel::Beta),
            ..AppVersionContext::default()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(
        no_receipt_downgrade.contains("refusing to downgrade"),
        "err was: {no_receipt_downgrade}"
    );
}

#[test]
fn receiptless_equal_base_version_app_updates_on_differing_stable_commit() {
    let temp = tempfile::tempdir().unwrap();
    let app_dir = temp.path().join("Apps");
    std::fs::create_dir_all(&app_dir).unwrap();
    create_bundle_with_meta(
        &app_dir,
        ALAN_BUNDLE_ID,
        "0.1.15",
        Some("400"),
        Some("1111111"),
    );

    let stable_artifact = super::super::TargetArtifact {
        asset: "Alan-0.1.15-aarch64-apple-darwin.zip".to_string(),
        url: "https://example.invalid/Alan-0.1.15.zip".to_string(),
        sha256: "e".repeat(64),
        size: 123,
        signed: false,
        notarized: false,
        app: None,
    };

    // Manually dragged beta Alan.app (0.1.15, AlanBuildCommit=1111111, no receipt) vs promoted
    // Stable 0.1.15 at commit 2222222 must upgrade without requiring `--force`.
    let diff_commit = resolve_app_update_plan(
        Some(&stable_artifact),
        "0.1.15",
        "aarch64-apple-darwin",
        false,
        false,
        false,
        Some(&app_dir),
        None,
        None,
        Some(temp.path()),
        false,
        false,
        AppVersionContext {
            manifest_channel: Some(super::super::ReleaseChannel::Stable),
            manifest_commit: Some("2222222"),
            selected_channel: Some(super::super::ReleaseChannel::Stable),
            ..AppVersionContext::default()
        },
    )
    .unwrap()
    .unwrap();
    assert!(diff_commit.needs_install);
    assert!(!diff_commit.matches_candidate);

    // Exact same commit (full 40-hex prefix match) remains up-to-date with zero download.
    let same_commit = resolve_app_update_plan(
        Some(&stable_artifact),
        "0.1.15",
        "aarch64-apple-darwin",
        false,
        false,
        false,
        Some(&app_dir),
        None,
        None,
        Some(temp.path()),
        false,
        false,
        AppVersionContext {
            manifest_channel: Some(super::super::ReleaseChannel::Stable),
            manifest_commit: Some("1111111abcdef0123456789abcdef0123456789a"),
            selected_channel: Some(super::super::ReleaseChannel::Stable),
            ..AppVersionContext::default()
        },
    )
    .unwrap()
    .unwrap();
    assert!(!same_commit.needs_install);
    assert!(same_commit.matches_candidate);

    // Without AlanBuildCommit in Info.plist, equal base Stable stays up-to-date (SemVer-only).
    let no_commit_dir = temp.path().join("AppsNoCommit");
    std::fs::create_dir_all(&no_commit_dir).unwrap();
    create_bundle(&no_commit_dir, ALAN_BUNDLE_ID, "0.1.15");
    let no_commit = resolve_app_update_plan(
        Some(&stable_artifact),
        "0.1.15",
        "aarch64-apple-darwin",
        false,
        false,
        false,
        Some(&no_commit_dir),
        None,
        None,
        Some(temp.path()),
        false,
        false,
        AppVersionContext {
            manifest_channel: Some(super::super::ReleaseChannel::Stable),
            manifest_commit: Some("2222222"),
            selected_channel: Some(super::super::ReleaseChannel::Stable),
            ..AppVersionContext::default()
        },
    )
    .unwrap()
    .unwrap();
    assert!(!no_commit.needs_install);
    assert!(no_commit.matches_candidate);

    // Receipt-less beta Alan.app (0.1.16) with channel.json=beta returns to Stable 0.1.15 via
    // `--channel stable`, while genuine Stable (channel.json absent/stable) still refuses downgrade.
    let older_return_dir = temp.path().join("AppsBetaReturn");
    std::fs::create_dir_all(&older_return_dir).unwrap();
    create_bundle_with_meta(
        &older_return_dir,
        ALAN_BUNDLE_ID,
        "0.1.16",
        Some("401"),
        Some("aaaaaaa"),
    );
    let beta_return = resolve_app_update_plan(
        Some(&stable_artifact),
        "0.1.15",
        "aarch64-apple-darwin",
        true,
        false,
        false,
        Some(&older_return_dir),
        None,
        None,
        Some(temp.path()),
        false,
        false,
        AppVersionContext {
            manifest_channel: Some(super::super::ReleaseChannel::Stable),
            manifest_commit: Some("2222222"),
            configured_channel: Some(super::super::ReleaseChannel::Beta),
            selected_channel: Some(super::super::ReleaseChannel::Stable),
            explicit_channel_arg: Some(super::super::ReleaseChannel::Stable),
            ..AppVersionContext::default()
        },
    )
    .unwrap()
    .unwrap();
    assert!(beta_return.needs_install);
    let stable_refused = resolve_app_update_plan(
        Some(&stable_artifact),
        "0.1.15",
        "aarch64-apple-darwin",
        true,
        false,
        false,
        Some(&older_return_dir),
        None,
        None,
        Some(temp.path()),
        false,
        false,
        AppVersionContext {
            manifest_channel: Some(super::super::ReleaseChannel::Stable),
            manifest_commit: Some("2222222"),
            configured_channel: Some(super::super::ReleaseChannel::Stable),
            selected_channel: Some(super::super::ReleaseChannel::Stable),
            explicit_channel_arg: Some(super::super::ReleaseChannel::Stable),
            ..AppVersionContext::default()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(
        stable_refused.contains("refusing to downgrade"),
        "{stable_refused}"
    );
}
