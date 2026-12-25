use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};

struct RestoreDirModeGuard(PathBuf);

impl Drop for RestoreDirModeGuard {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
    }
}

#[test]
fn landlock_plan_splits_read_only_secrets_and_keeps_clean_writable_root_unsplit() {
    let root = tempfile::tempdir().unwrap();
    let anchor = std::fs::canonicalize(root.path()).unwrap();
    let home = anchor.join("home").join("alice");
    let ro_repo = home.join("ro_repo");
    let work_repo = home.join("work_repo");
    let src = ro_repo.join("src");
    let ssh = home.join(".ssh");
    let cargo_target = home.join("dotfiles").join("cargo_home");
    let etc_ssl = anchor.join("etc").join("ssl");
    let tmp = anchor.join("tmp");

    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&work_repo).unwrap();
    std::fs::create_dir_all(&ssh).unwrap();
    std::fs::create_dir_all(&cargo_target).unwrap();
    std::fs::create_dir_all(&etc_ssl).unwrap();
    std::fs::create_dir_all(&tmp).unwrap();

    std::fs::write(ssh.join("id_ed25519"), "SSH-KEY").unwrap();
    std::fs::write(cargo_target.join("config.toml"), "ok = true\n").unwrap();
    std::fs::write(cargo_target.join("credentials.toml"), "token = 'secret'\n").unwrap();
    std::fs::write(cargo_target.join("credentials.bak"), "backup = 'secret'\n").unwrap();
    symlink(&cargo_target, home.join(".cargo")).unwrap();

    std::fs::write(ro_repo.join(".env"), "API_KEY=secret\n").unwrap();
    std::fs::write(ro_repo.join(".env.example"), "API_KEY=placeholder\n").unwrap();
    std::fs::write(ro_repo.join("private.key"), "PRIVATE KEY\n").unwrap();
    std::fs::write(src.join("main.rs"), "fn main() {}\n").unwrap();
    // Symlink inside clean writable repo pointing to external .env must NOT leak .env
    // and still keeps work_repo itself unsplit for newly created files.
    symlink(ro_repo.join(".env"), work_repo.join("alias.txt")).unwrap();
    symlink(&ro_repo, home.join("repo_link")).unwrap();
    // System TLS cert outside granted roots must remain untouched.
    std::fs::write(etc_ssl.join("ca-bundle.pem"), "CERT\n").unwrap();

    let denylist = SandboxSpec::sensitive_read_denylist_for_home(&home);
    let plan = plan_landlock_fs_anchored(
        &anchor,
        &[ro_repo.clone(), work_repo.clone()],
        std::slice::from_ref(&work_repo),
        std::slice::from_ref(&tmp),
        &denylist,
        &[],
        MAX_LAYER2_SCAN_ENTRIES,
    )
    .unwrap();

    // Layer 1 & Layer 2 secrets are never granted full read or write rules.
    for forbidden in [
        ssh,
        cargo_target.join("credentials.toml"),
        cargo_target.join("credentials.bak"),
        ro_repo.join(".env"),
        ro_repo.join("private.key"),
        home.join("repo_link"),
        home.join(".cargo"),
    ] {
        assert!(
            !plan.read_full.contains(&forbidden),
            "unexpected read_full on {}",
            forbidden.display()
        );
        assert!(
            !plan.write_full.contains(&forbidden),
            "unexpected write_full on {}",
            forbidden.display()
        );
    }

    // Split read-only ancestors receive read_dir_only (no ReadFile).
    assert!(plan.read_dir_only.contains(&anchor));
    assert!(plan.read_dir_only.contains(&home));
    assert!(plan.read_dir_only.contains(&ro_repo));
    assert!(plan.read_dir_only.contains(&cargo_target));

    // Clean writable root receives full unsplit write_full so newly created
    // files (and O_RDWR opens) remain readable immediately.
    assert!(plan.write_full.contains(&work_repo));
    assert!(!plan.write_without_read_file.contains(&work_repo));

    // Safe siblings and subdirs keep full access, and /etc/ssl stays readable.
    assert!(
        plan.read_full
            .contains(&etc_ssl.parent().unwrap().to_path_buf())
    );
    assert!(plan.read_full.contains(&cargo_target.join("config.toml")));
    assert!(plan.read_full.contains(&ro_repo.join(".env.example")));
    assert!(plan.read_full.contains(&src));
    assert!(plan.write_full.contains(&tmp));
}

#[test]
fn landlock_plan_splits_writable_root_containing_secret_fail_closed_without_bricking() {
    let root = tempfile::tempdir().unwrap();
    let anchor = std::fs::canonicalize(root.path()).unwrap();
    let repo = anchor.join("repo");
    let src = repo.join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(repo.join(".env"), "API_KEY=secret\n").unwrap();
    std::fs::write(repo.join(".env.example"), "API_KEY=example\n").unwrap();
    std::fs::write(src.join("lib.rs"), "pub fn ok() {}\n").unwrap();

    let plan = plan_landlock_fs_anchored(
        &anchor,
        std::slice::from_ref(&repo),
        std::slice::from_ref(&repo),
        &[],
        &[],
        &[],
        MAX_LAYER2_SCAN_ENTRIES,
    )
    .unwrap();

    // `.env` must be completely absent from every Landlock allow bucket (no read,
    // no write, no truncate, no unlink/rename).
    let env_file = repo.join(".env");
    assert!(!plan.read_full.contains(&env_file));
    assert!(!plan.read_dir_only.contains(&env_file));
    assert!(!plan.write_full.contains(&env_file));
    assert!(!plan.write_without_read_file.contains(&env_file));
    // Split parent gets ReadDir only (never write_full or write_without_read_file)
    // while clean subdirs and existing non-secret siblings stay fully writable.
    assert!(plan.read_dir_only.contains(&repo));
    assert!(!plan.write_full.contains(&repo));
    assert!(!plan.write_without_read_file.contains(&repo));
    assert!(plan.write_full.contains(&src));
    assert!(plan.write_full.contains(&repo.join(".env.example")));
}

#[test]
fn landlock_plan_respects_read_only_root_under_tmp_and_exempt_package_root() {
    let root = tempfile::tempdir().unwrap();
    let anchor = std::fs::canonicalize(root.path()).unwrap();
    let tmp = anchor.join("tmp");
    let ro_mount = tmp.join("ro_workspace");
    let sibling_tmp = tmp.join("scratch");
    let system_store = anchor
        .join("home")
        .join("alice")
        .join(".local")
        .join("share")
        .join("Alan")
        .join("System Store");
    let pkg_root = system_store.join("packages").join("github-fileserver");
    let other_store = system_store.join("other-secrets");

    std::fs::create_dir_all(&ro_mount).unwrap();
    std::fs::create_dir_all(&sibling_tmp).unwrap();
    std::fs::create_dir_all(&pkg_root).unwrap();
    std::fs::create_dir_all(&other_store).unwrap();

    std::fs::write(ro_mount.join("readme.md"), "hi\n").unwrap();
    std::fs::write(ro_mount.join(".env"), "SECRET=1\n").unwrap();
    std::fs::write(pkg_root.join("run.sh"), "#!/bin/sh\n").unwrap();
    std::fs::write(other_store.join("secret.txt"), "nope\n").unwrap();

    let plan = plan_landlock_fs_anchored(
        &anchor,
        std::slice::from_ref(&ro_mount),
        &[],
        std::slice::from_ref(&tmp),
        std::slice::from_ref(&system_store),
        std::slice::from_ref(&pkg_root),
        MAX_LAYER2_SCAN_ENTRIES,
    )
    .unwrap();

    // ro_mount under /tmp must NOT receive any write rules, while sibling_tmp stays writable.
    assert!(plan.write_without_read_file.contains(&tmp));
    assert!(plan.write_full.contains(&sibling_tmp));
    assert!(!plan.write_full.contains(&ro_mount));
    assert!(!plan.write_without_read_file.contains(&ro_mount));
    assert!(!plan.write_full.contains(&ro_mount.join("readme.md")));
    assert!(plan.read_full.contains(&ro_mount.join("readme.md")));
    assert!(!plan.read_full.contains(&ro_mount.join(".env")));

    // Exempt package root is readable while surrounding System Store remains denied.
    assert!(plan.read_full.contains(&pkg_root));
    assert!(!plan.read_full.contains(&system_store));
    assert!(!plan.read_full.contains(&other_store));
}

#[test]
fn landlock_plan_fails_closed_when_scan_limit_exceeded() {
    let root = tempfile::tempdir().unwrap();
    let anchor = std::fs::canonicalize(root.path()).unwrap();
    for idx in 0..8 {
        std::fs::write(anchor.join(format!("file_{idx}.txt")), "ok").unwrap();
    }
    let err = plan_landlock_fs_anchored(
        &anchor,
        std::slice::from_ref(&anchor),
        std::slice::from_ref(&anchor),
        &[],
        &[],
        &[],
        3,
    )
    .unwrap_err();
    assert!(err.to_string().contains("failing closed"));
}

#[test]
fn landlock_plan_scans_external_directory_symlinks_handles_cycles_and_utf8_cargo_names() {
    let root = tempfile::tempdir().unwrap();
    let anchor = std::fs::canonicalize(root.path()).unwrap();
    let home = anchor.join("home").join("alice");
    let work_repo = home.join("work_repo");
    let external = anchor.join("external_secrets");
    let cargo_dir = home.join(".cargo");

    std::fs::create_dir_all(&work_repo).unwrap();
    std::fs::create_dir_all(&external).unwrap();
    std::fs::create_dir_all(&cargo_dir).unwrap();

    std::fs::write(external.join(".env"), "EXT_SECRET=1\n").unwrap();
    std::fs::write(external.join("safe.txt"), "ok\n").unwrap();
    // Directory symlink escaping the granted root, plus a cycle back to work_repo.
    symlink(&external, work_repo.join("linked")).unwrap();
    symlink(&work_repo, external.join("cycle_back")).unwrap();
    // Unicode filename whose 11th byte lands inside multibyte 'é' must not panic.
    let unicode_file = cargo_dir.join("0123456789é");
    std::fs::write(&unicode_file, "harmless\n").unwrap();
    std::fs::write(cargo_dir.join("credentials.toml"), "secret\n").unwrap();

    let denylist = SandboxSpec::sensitive_read_denylist_for_home(&home);
    let plan = plan_landlock_fs_anchored(
        &anchor,
        std::slice::from_ref(&work_repo),
        std::slice::from_ref(&work_repo),
        &[],
        &denylist,
        &[],
        MAX_LAYER2_SCAN_ENTRIES,
    )
    .unwrap();

    assert!(plan.write_full.contains(&work_repo));
    assert!(!plan.read_full.contains(&external));
    assert!(!plan.read_full.contains(&external.join(".env")));
    assert!(plan.read_dir_only.contains(&external));
    assert!(plan.read_full.contains(&external.join("safe.txt")));
    assert!(plan.read_full.contains(&unicode_file));
    assert!(!plan.read_full.contains(&cargo_dir.join("credentials.toml")));
}

#[test]
fn reified_secret_masks_prune_nested_entries_and_skip_symlinks() {
    let root = tempfile::tempdir().unwrap();
    let home = std::fs::canonicalize(root.path()).unwrap();
    let ssh = home.join(".ssh");
    let repo = home.join("repo");
    std::fs::create_dir_all(&ssh).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(ssh.join("id_ed25519.pem"), "KEY").unwrap();
    std::fs::write(repo.join(".env"), "SECRET=1").unwrap();
    std::fs::write(repo.join(".env.example"), "EXAMPLE=1").unwrap();
    std::fs::write(repo.join("real_hidden.txt"), "HIDDEN").unwrap();
    symlink(
        repo.join("real_hidden.txt"),
        repo.join("app_credentials.json"),
    )
    .unwrap();

    let denylist = SandboxSpec::sensitive_read_denylist_for_home(&home);
    let masks =
        collect_reified_secret_masks(std::slice::from_ref(&home), &denylist, &[], &[]).unwrap();

    assert!(masks.contains(&ReifiedSecretMask {
        path: ssh.clone(),
        kind: ReifiedSecretMaskKind::Directory,
    }));
    // Nested file under masked .ssh dir is pruned so over-mounting never fails.
    assert!(
        !masks
            .iter()
            .any(|mask| mask.path == ssh.join("id_ed25519.pem"))
    );
    assert!(masks.contains(&ReifiedSecretMask {
        path: repo.join(".env"),
        kind: ReifiedSecretMaskKind::File,
    }));
    assert!(
        !masks
            .iter()
            .any(|mask| mask.path == repo.join(".env.example"))
    );
    // Symlink itself is skipped while its real in-mount target IS masked.
    assert!(
        !masks
            .iter()
            .any(|mask| mask.path == repo.join("app_credentials.json"))
    );
    assert!(masks.contains(&ReifiedSecretMask {
        path: repo.join("real_hidden.txt"),
        kind: ReifiedSecretMaskKind::File,
    }));
}

#[test]
fn reified_secret_masks_split_excluded_ancestor_around_exempt_subtree() {
    let root = tempfile::tempdir().unwrap();
    let home = std::fs::canonicalize(root.path()).unwrap();
    let system_store = home.join(".local/share/Alan/System Store");
    let private_sibling_file = system_store.join("private_token.txt");
    let private_sibling_dir = system_store.join("host-secrets");
    let other_pkg_dir = system_store.join("packages/other-pkg");
    let exempt_scripts = system_store.join("packages/my-pkg/scripts");
    let pkg_private_meta = system_store.join("packages/my-pkg/internal.db");

    std::fs::create_dir_all(&private_sibling_dir).unwrap();
    std::fs::create_dir_all(&other_pkg_dir).unwrap();
    std::fs::create_dir_all(&exempt_scripts).unwrap();
    std::fs::write(&private_sibling_file, "SECRET\n").unwrap();
    std::fs::write(private_sibling_dir.join("key"), "SECRET\n").unwrap();
    std::fs::write(&pkg_private_meta, "PRIVATE\n").unwrap();
    std::fs::write(exempt_scripts.join("run.sh"), "#!/bin/sh\n").unwrap();
    std::fs::write(exempt_scripts.join(".env"), "SCRIPT_ENV_SECRET=1\n").unwrap();

    let masks = collect_reified_secret_masks(
        std::slice::from_ref(&home),
        std::slice::from_ref(&system_store),
        &[],
        std::slice::from_ref(&exempt_scripts),
    )
    .unwrap();

    // Surrounding System Store siblings stay masked while exempt scripts dir is open.
    assert!(!masks.iter().any(|mask| mask.path == system_store));
    assert!(!masks.iter().any(|mask| mask.path == exempt_scripts));
    assert!(masks.contains(&ReifiedSecretMask {
        path: private_sibling_file,
        kind: ReifiedSecretMaskKind::File,
    }));
    assert!(masks.contains(&ReifiedSecretMask {
        path: private_sibling_dir,
        kind: ReifiedSecretMaskKind::Directory,
    }));
    assert!(masks.contains(&ReifiedSecretMask {
        path: other_pkg_dir,
        kind: ReifiedSecretMaskKind::Directory,
    }));
    assert!(masks.contains(&ReifiedSecretMask {
        path: pkg_private_meta,
        kind: ReifiedSecretMaskKind::File,
    }));
    // Layer 2 secrets inside the exempt scripts subtree remain masked too.
    assert!(masks.contains(&ReifiedSecretMask {
        path: exempt_scripts.join(".env"),
        kind: ReifiedSecretMaskKind::File,
    }));
}

#[test]
fn unscannable_execute_only_directory_fails_closed_across_backends() {
    let root = tempfile::tempdir().unwrap();
    let anchor = std::fs::canonicalize(root.path()).unwrap();
    let repo = anchor.join("repo");
    let hidden_dir = repo.join("exec_only");
    let cargo_dir = anchor.join(".cargo");
    std::fs::create_dir_all(&hidden_dir).unwrap();
    std::fs::create_dir_all(&cargo_dir).unwrap();
    std::fs::write(repo.join("visible.txt"), "ok\n").unwrap();
    std::fs::write(hidden_dir.join(".env"), "HIDDEN_SECRET=1\n").unwrap();
    std::fs::write(cargo_dir.join("credentials.toml"), "CARGO_SECRET=1\n").unwrap();

    std::fs::set_permissions(&hidden_dir, std::fs::Permissions::from_mode(0o111)).unwrap();
    let _guard_hidden = RestoreDirModeGuard(hidden_dir.clone());
    std::fs::set_permissions(&cargo_dir, std::fs::Permissions::from_mode(0o111)).unwrap();
    let _guard_cargo = RestoreDirModeGuard(cargo_dir.clone());

    if std::fs::read_dir(&hidden_dir).is_ok() {
        return; // Running as root bypasses mode-0111 read_dir denial.
    }

    let denylist = SandboxSpec::sensitive_read_denylist_for_home(&anchor);

    // 1. Landlock excludes both the execute-only repo subdir and execute-only .cargo dir.
    let plan = plan_landlock_fs_anchored(
        &anchor,
        std::slice::from_ref(&repo),
        &[],
        &[],
        &denylist,
        &[],
        MAX_LAYER2_SCAN_ENTRIES,
    )
    .unwrap();
    assert!(!plan.read_full.contains(&repo));
    assert!(!plan.read_full.contains(&hidden_dir));
    assert!(!plan.read_full.contains(&cargo_dir));
    assert!(plan.read_dir_only.contains(&repo));
    assert!(plan.read_full.contains(&repo.join("visible.txt")));

    // 2. Writable Landlock root containing an execute-only dir splits fail-closed
    //    so `hidden_dir` has zero access while clean siblings remain writable.
    let writable_plan = plan_landlock_fs_anchored(
        &anchor,
        std::slice::from_ref(&repo),
        std::slice::from_ref(&repo),
        &[],
        &[],
        &[],
        MAX_LAYER2_SCAN_ENTRIES,
    )
    .unwrap();
    assert!(writable_plan.read_dir_only.contains(&repo));
    assert!(!writable_plan.write_full.contains(&repo));
    assert!(!writable_plan.write_without_read_file.contains(&repo));
    assert!(!writable_plan.read_full.contains(&hidden_dir));
    assert!(!writable_plan.write_full.contains(&hidden_dir));
    assert!(!writable_plan.write_without_read_file.contains(&hidden_dir));
    assert!(writable_plan.write_full.contains(&repo.join("visible.txt")));

    // 3. LinuxReifiedNamespace masks the execute-only directory and .cargo directory.
    let masks =
        collect_reified_secret_masks(std::slice::from_ref(&anchor), &denylist, &[], &[]).unwrap();
    assert!(masks.contains(&ReifiedSecretMask {
        path: hidden_dir.clone(),
        kind: ReifiedSecretMaskKind::Directory,
    }));
    assert!(masks.contains(&ReifiedSecretMask {
        path: cargo_dir,
        kind: ReifiedSecretMaskKind::Directory,
    }));

    // 4. Seatbelt targets report the execute-only directory for explicit denial.
    let sb_targets =
        collect_layer2_seatbelt_targets(std::slice::from_ref(&repo), &[], &[], &[]).unwrap();
    assert!(sb_targets.unscannable_dirs.contains(&hidden_dir));
}

#[test]
fn seatbelt_scanner_prunes_heavy_dirs_ignores_regular_files_caches_and_fails_closed_on_node_budget()
{
    let root = tempfile::tempdir().unwrap();
    let anchor = std::fs::canonicalize(root.path()).unwrap();
    let repo = anchor.join("repo");
    let src = repo.join("src");
    let external = anchor.join("external_dir");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&external).unwrap();

    // Populate heavy pruned directories with many subdirs + files that would blow a small budget.
    for heavy in ["target", "node_modules", ".git", ".cargo"] {
        for idx in 0..12 {
            let sub = repo.join(heavy).join(format!("pkg_{idx}"));
            std::fs::create_dir_all(&sub).unwrap();
            std::fs::write(sub.join("artifact.txt"), "ok").unwrap();
        }
    }
    // Many regular files in non-pruned dirs must not consume the Seatbelt node budget.
    for idx in 0..40 {
        std::fs::write(src.join(format!("mod_{idx}.rs")), "pub fn f() {}").unwrap();
    }
    let plain_secret = src.join("backing_plain.txt");
    std::fs::write(&plain_secret, "SECRET=1\n").unwrap();
    symlink(&plain_secret, repo.join(".env.linked")).unwrap();
    symlink(&external, repo.join("ext_link")).unwrap();

    // Tiny node budget (10) succeeds cleanly because heavy dirs are pruned and regular files
    // are enforced dynamically by SBPL regex rather than counted against the scan budget.
    let first = super::super::seatbelt_scan::collect_layer2_seatbelt_targets_with_limit(
        std::slice::from_ref(&repo),
        &[],
        std::slice::from_ref(&repo),
        &[],
        10,
    )
    .unwrap();
    assert!(first.external_symlink_dirs.contains(&external));
    assert!(first.literal_secret_files.contains(&plain_secret));
    assert!(first.unscannable_dirs.is_empty());

    // Cache hit returns identical targets; adding a new secret symlink invalidates immediately.
    let cached = super::super::seatbelt_scan::collect_layer2_seatbelt_targets_with_limit(
        std::slice::from_ref(&repo),
        &[],
        std::slice::from_ref(&repo),
        &[],
        10,
    )
    .unwrap();
    assert_eq!(cached, first);

    let late_backing = src.join("late_plain.txt");
    std::fs::write(&late_backing, "LATE=1\n").unwrap();
    symlink(&late_backing, src.join(".env.late")).unwrap();
    let invalidated = super::super::seatbelt_scan::collect_layer2_seatbelt_targets_with_limit(
        std::slice::from_ref(&repo),
        &[],
        std::slice::from_ref(&repo),
        &[],
        10,
    )
    .unwrap();
    assert!(invalidated.literal_secret_files.contains(&late_backing));

    // When real non-pruned subdirs exceed the node budget, Seatbelt marks the
    // partially-scanned parent and unvisited frontier fail-closed in
    // `unscannable_dirs` so NO unread sibling subdir/symlink can slip through.
    let overflow_dir = anchor.join("many_dirs");
    for idx in 0..6 {
        std::fs::create_dir_all(overflow_dir.join(format!("dir_{idx}"))).unwrap();
    }
    let bounded = super::super::seatbelt_scan::collect_layer2_seatbelt_targets_with_limit(
        std::slice::from_ref(&overflow_dir),
        &[],
        &[],
        &[],
        2,
    )
    .unwrap();
    for idx in 0..6 {
        let sub = overflow_dir.join(format!("dir_{idx}"));
        assert!(
            is_path_covered_by(&sub, &bounded.unscannable_dirs),
            "every subdir ({}) must be covered fail-closed by unscannable_dirs: {:?}",
            sub.display(),
            bounded.unscannable_dirs
        );
    }
}
