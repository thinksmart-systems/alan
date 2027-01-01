use super::*;

#[test]
fn seatbelt_profile_confines_writes_and_denies_network() {
    let writable_roots = vec![PathBuf::from("/work/space")];
    let profile = seatbelt_profile(&writable_roots, &[], false);
    assert!(profile.contains("(deny network*)"));
    assert!(profile.contains("(deny file-write*)"));
    assert!(profile.contains("(allow file-write* (subpath \"/work/space\"))"));
}

#[test]
fn seatbelt_profile_permits_network_when_approved() {
    // An approved network call runs with network allowed (still fs-confined).
    let writable_roots = vec![PathBuf::from("/work/space")];
    let approved = seatbelt_profile(&writable_roots, &[], true);
    assert!(!approved.contains("(deny network*)"));
    assert!(approved.contains("(deny file-write*)"));
}

#[test]
fn seatbelt_profile_single_root_matches_pre_refactor_profile() {
    let host_mount_root = PathBuf::from("/work/space");
    let writable_roots = vec![host_mount_root.clone()];
    let profile = seatbelt_profile(&writable_roots, &[], false);
    assert_eq!(
        profile,
        pre_refactor_single_host_mount_profile(&host_mount_root, false)
    );
    assert!(!profile.contains("(deny file-read*"));
}

#[test]
fn seatbelt_profile_emits_read_denies_when_configured() {
    let writable_roots = vec![PathBuf::from("/work/space")];
    let read_denylist = vec![PathBuf::from("/secret"), PathBuf::from("/home/me/.netrc")];
    let profile = seatbelt_profile(&writable_roots, &read_denylist, false);
    assert!(profile.contains("(deny file-read* (literal \"/secret\") (subpath \"/secret\"))"));
    assert!(
        profile.contains(
            "(deny file-read* (literal \"/home/me/.netrc\") (subpath \"/home/me/.netrc\"))"
        )
    );
}

#[test]
fn seatbelt_profile_omits_exact_writable_root_read_denies() {
    let writable_roots = vec![PathBuf::from("/Users/alice/.alan")];
    let read_denylist = vec![
        PathBuf::from("/Users/alice"),
        PathBuf::from("/Users/alice/.alan"),
        PathBuf::from("/Users/alice/.alan-dev"),
        PathBuf::from("/Users/alice/.ssh"),
    ];
    let profile = seatbelt_profile(&writable_roots, &read_denylist, false);

    assert!(profile.contains("(deny file-read* (literal \"/Users/alice\")"));
    assert!(!profile.contains("(deny file-read* (literal \"/Users/alice/.alan\")"));
    assert!(profile.contains("(deny file-read* (literal \"/Users/alice/.alan-dev\")"));
    assert!(profile.contains("(deny file-read* (literal \"/Users/alice/.ssh\")"));
}

#[test]
fn seatbelt_profile_preserves_parent_read_denies_for_nested_writable_roots() {
    let writable_roots = vec![PathBuf::from("/Users/alice/.ssh/project")];
    let read_denylist = vec![PathBuf::from("/Users/alice/.ssh")];
    let profile = seatbelt_profile(&writable_roots, &read_denylist, false);

    assert!(profile.contains("(deny file-read* (literal \"/Users/alice/.ssh\")"));
}

#[cfg(target_os = "macos")]
#[test]
fn seatbelt_enforces_host_mount_write_boundary_on_macos() {
    if !super::super::seatbelt_available() {
        return; // sandbox-exec not present; nothing to enforce
    }
    let host_mount = tempfile::tempdir().unwrap();
    let writable_roots = vec![host_mount.path().to_path_buf()];
    let profile = seatbelt_profile(&writable_roots, &[], false);
    let canonical_host_mount = std::fs::canonicalize(host_mount.path()).unwrap();

    let run = |script: String| {
        std::process::Command::new("/usr/bin/sandbox-exec")
            .arg("-p")
            .arg(&profile)
            .arg("sh")
            .arg("-c")
            .arg(script)
            .status()
            .unwrap()
    };

    // In-host_mount write succeeds. If it fails, this environment cannot run
    // `sandbox-exec` (e.g. a restricted CI runner) — skip rather than fail.
    let inside_file = canonical_host_mount.join("inside.txt");
    let ok = run(format!("echo hi > {}", inside_file.display()));
    if !ok.success() || !inside_file.exists() {
        return;
    }

    // Out-of-host_mount write (under HOME, outside host_mount and temp roots)
    // is blocked by the kernel regardless of command syntax.
    let escape_file =
        PathBuf::from(std::env::var("HOME").unwrap()).join(".alan_seatbelt_escape_test");
    let _ = std::fs::remove_file(&escape_file);
    let blocked = run(format!("echo hi > {}", escape_file.display()));
    assert!(
        !blocked.success(),
        "out-of-host_mount write should be denied"
    );
    assert!(
        !escape_file.exists(),
        "kernel must prevent the out-of-host_mount file from being created"
    );
}

fn pre_refactor_single_host_mount_profile(host_mount_root: &Path, allow_network: bool) -> String {
    let canonical_root = canonical_string(host_mount_root);
    let root = sbpl_quote(&canonical_root);
    let tmpdir = std::env::var("TMPDIR").ok();
    let mut writable = vec![
        root,
        sbpl_quote("/tmp"),
        sbpl_quote("/private/tmp"),
        sbpl_quote("/private/var/folders"),
    ];
    if let Some(tmpdir) = tmpdir.as_deref().filter(|value| !value.is_empty()) {
        writable.push(sbpl_quote(
            canonical_string(Path::new(tmpdir.trim_end_matches('/'))).as_str(),
        ));
    }
    let write_allows = writable
        .iter()
        .map(|path| format!("(allow file-write* (subpath {path}))"))
        .collect::<Vec<_>>()
        .join("\n");
    let network_rule = if allow_network {
        ""
    } else {
        "(deny network*)\n"
    };
    let protected_subpath_write_blocks =
        seatbelt_protected_subpath_write_denies(&[PathBuf::from(&canonical_root)]);
    format!(
        "(version 1)\n\
         (allow default)\n\
         {network_rule}\
         (deny file-write*)\n\
         {write_allows}\n\
         {protected_subpath_write_blocks}\
         (allow file-write-data (literal \"/dev/null\") (literal \"/dev/stdout\") (literal \"/dev/stderr\") (literal \"/dev/tty\") (literal \"/dev/dtracehelper\"))\n"
    )
}

#[cfg(target_os = "macos")]
#[test]
fn seatbelt_isolates_inactive_grants_even_inside_temporary_storage() {
    if !super::super::seatbelt_available() {
        return;
    }
    let parent = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let nested = parent.path().join("nested");
    std::fs::create_dir(&nested).unwrap();
    for root in [parent.path(), nested.as_path(), other.path()] {
        std::fs::write(root.join("data"), "private").unwrap();
    }
    for active in [parent.path(), nested.as_path()] {
        let mut profile = seatbelt_profile(&[active.to_path_buf()], &[], false);
        profile.push_str(&seatbelt_host_mount_exclusions(
            &[parent.path().to_path_buf(), other.path().to_path_buf()],
            &[active.to_path_buf()],
        ));
        let run = |root: &Path, script: &str| {
            std::process::Command::new("/usr/bin/sandbox-exec")
                .args(["-p", &profile, "/bin/sh", "-c", script, "sh"])
                .arg(root)
                .output()
                .unwrap()
        };
        // Construct paths at runtime, bypassing any static command path guard.
        assert!(run(active, "cat \"$1/data\"").status.success());
        assert!(run(active, "printf ok > \"$1/written\"").status.success());
        for denied in [other.path(), parent.path()] {
            if denied.starts_with(active) {
                continue;
            }
            let read = run(denied, "cat \"$1/data\"");
            assert!(!read.status.success(), "inactive read succeeded");
            assert!(read.stdout.is_empty());
            assert!(!run(denied, "printf bad > \"$1/denied\"").status.success());
            assert!(!denied.join("denied").exists());
        }
    }
}

#[test]
fn seatbelt_profile_mirrors_layer1_home_exclusions_and_staged_workspace_carveout() {
    let home = Path::new("/Users/alice");
    let denylist = SandboxSpec::sensitive_read_denylist_for_home(home);
    let writable_roots = vec![home.join("Developer/project")];
    let profile = seatbelt_profile(&writable_roots, &denylist, false);

    for expected in [
        "/Users/alice/Library",
        "/Users/alice/.ssh",
        "/Users/alice/.aws",
        "/Users/alice/.azure",
        "/Users/alice/.gnupg",
        "/Users/alice/.kube",
        "/Users/alice/.config/gh",
        "/Users/alice/.config/gcloud",
        "/Users/alice/.docker",
        "/Users/alice/.cargo/credentials",
        "/Users/alice/.cargo/credentials.toml",
        "/Users/alice/.npmrc",
        "/Users/alice/.netrc",
        "/Users/alice/.pypirc",
        "/Users/alice/.alan",
        "/Users/alice/.alan-dev",
        "/Users/alice/.local/share/Alan/Host Store",
        "/Users/alice/.local/share/Alan/System Store",
    ] {
        assert!(
            profile.contains(&format!(
                "(deny file-read* (literal \"{expected}\") (subpath \"{expected}\"))"
            )),
            "Seatbelt profile missing Layer 1 deny for {expected}"
        );
    }

    assert!(profile.contains("(deny file-read* (regex #\"^/[uU][sS][eE][rR][sS]/[aA][lL][iI][cC][eE]/\\.[cC][aA][rR][gG][oO]/[cC][rR][eE][dD][eE][nN][tT][iI][aA][lL][sS]\"))"));

    let staged = home.join("Library/Application Support/Alan/System Store/workspaces/1/ws/tree");
    let allows = seatbelt_staged_workspace_read_allows(std::slice::from_ref(&staged));
    assert!(allows.contains(&format!(
        "(allow file-read* (subpath \"{}\"))",
        staged.display()
    )));
    assert!(
        allows.contains("(allow file-read-metadata (literal \"/Users/alice/Library\"))"),
        "expected strict ancestor metadata allow for ~/Library in: {allows}"
    );
    assert!(
        allows.contains(
            "(allow file-read-metadata (literal \"/Users/alice/Library/Application Support\"))"
        ),
        "expected strict ancestor metadata allow for ~/Library/Application Support in: {allows}"
    );
    assert!(
        !allows.contains("(subpath \"/Users/alice/Library\")")
            && !allows.contains("(allow file-read-data")
            && !allows.contains("(allow file-read* (literal \"/Users/alice/Library\"))"),
        "ancestor traversal rule must NEVER widen to file-read-data or subpath: {allows}"
    );

    // Staging `~/Library/Application Support/Alan` (e.g. for desktopfs `app.json`) MUST keep
    // nested `Host Store` and `System Store` excluded.
    let alan_dir = home.join("Library/Application Support/Alan");
    let alan_allows = seatbelt_staged_workspace_read_allows(std::slice::from_ref(&alan_dir));
    assert!(
        alan_allows.contains(&format!(
            "(require-not (subpath \"{}/Host Store\"))",
            alan_dir.display()
        )),
        "expected Host Store exclusion in: {alan_allows}"
    );
    assert!(
        alan_allows.contains(&format!(
            "(require-not (subpath \"{}/System Store\"))",
            alan_dir.display()
        )),
        "expected System Store exclusion in: {alan_allows}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn seatbelt_enforces_layer1_library_and_cargo_credentials_on_macos() {
    if !super::super::seatbelt_available() {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let canonical_home = std::fs::canonicalize(home.path()).unwrap();
    std::fs::create_dir_all(canonical_home.join("Library/Keychains")).unwrap();
    std::fs::write(
        canonical_home.join("Library/Keychains/login.keychain"),
        "SECRET_KEYCHAIN",
    )
    .unwrap();
    std::fs::create_dir_all(canonical_home.join(".cargo")).unwrap();
    std::fs::write(
        canonical_home.join(".cargo/credentials.toml"),
        "CARGO_SECRET",
    )
    .unwrap();
    std::fs::write(
        canonical_home.join(".cargo/credentials.bak"),
        "CARGO_BAK_SECRET",
    )
    .unwrap();
    std::fs::write(canonical_home.join(".cargo/config.toml"), "CARGO_CFG_OK").unwrap();
    std::fs::write(canonical_home.join("public.txt"), "PUBLIC_OK").unwrap();

    // Pass uncanonicalized `home.path()` to verify existing-parent canonicalization (`/var` -> `/private/var`).
    let denylist = SandboxSpec::sensitive_read_denylist_for_home(home.path());
    let profile = seatbelt_profile(std::slice::from_ref(&canonical_home), &denylist, false);

    let run = |script: String| {
        std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &profile, "/bin/sh", "-c", &script])
            .output()
            .unwrap()
    };

    let public = run(format!(
        "cat '{}'",
        canonical_home.join("public.txt").display()
    ));
    if !public.status.success() {
        return; // Restricted runner cannot invoke sandbox-exec.
    }
    assert_eq!(public.stdout, b"PUBLIC_OK");
    let cargo_cfg = run(format!(
        "cat '{}'",
        canonical_home.join(".cargo/config.toml").display()
    ));
    assert!(cargo_cfg.status.success());
    assert_eq!(cargo_cfg.stdout, b"CARGO_CFG_OK");

    for blocked in [
        canonical_home.join("Library/Keychains/login.keychain"),
        canonical_home.join(".cargo/credentials.toml"),
        canonical_home.join(".cargo/credentials.bak"),
        canonical_home.join(".cargo/Credentials.bak"),
        canonical_home.join(".CARGO/CREDENTIALS.TOML"),
    ] {
        let out = run(format!("cat '{}'", blocked.display()));
        assert!(
            !out.status.success(),
            "Seatbelt must block reading {}",
            blocked.display()
        );
        assert!(out.stdout.is_empty());
    }

    // Symlinked `~/.cargo -> ~/dotfiles/cargo_home` must preserve the `.cargo/credentials*`
    // wildcard regex on the canonical target path too.
    let sym_home = tempfile::tempdir().unwrap();
    let canonical_sym_home = std::fs::canonicalize(sym_home.path()).unwrap();
    let real_cargo_dir = canonical_sym_home.join("dotfiles/cargo_home");
    std::fs::create_dir_all(&real_cargo_dir).unwrap();
    std::fs::write(real_cargo_dir.join("credentials.bak"), "SYMLINK_CARGO_BAK").unwrap();
    std::fs::write(real_cargo_dir.join("config.toml"), "SYMLINK_CFG_OK").unwrap();
    std::os::unix::fs::symlink(&real_cargo_dir, canonical_sym_home.join(".cargo")).unwrap();

    let sym_denylist = SandboxSpec::sensitive_read_denylist_for_home(sym_home.path());
    let sym_profile = seatbelt_profile(
        std::slice::from_ref(&canonical_sym_home),
        &sym_denylist,
        false,
    );
    let sym_blocked = std::process::Command::new("/usr/bin/sandbox-exec")
        .args([
            "-p",
            &sym_profile,
            "/bin/sh",
            "-c",
            &format!("cat '{}'", real_cargo_dir.join("credentials.bak").display()),
        ])
        .output()
        .unwrap();
    assert!(
        !sym_blocked.status.success(),
        "Seatbelt must block credentials.bak through symlinked .cargo directory"
    );
    assert!(sym_blocked.stdout.is_empty());
    let sym_allowed = std::process::Command::new("/usr/bin/sandbox-exec")
        .args([
            "-p",
            &sym_profile,
            "/bin/sh",
            "-c",
            &format!("cat '{}'", real_cargo_dir.join("config.toml").display()),
        ])
        .output()
        .unwrap();
    assert!(sym_allowed.status.success());
    assert_eq!(sym_allowed.stdout, b"SYMLINK_CFG_OK");
}

#[cfg(target_os = "macos")]
#[test]
fn seatbelt_enforces_layer2_secret_read_data_redaction_while_keeping_readdir_and_templates() {
    if !super::super::seatbelt_available() {
        return;
    }
    let repo = tempfile::tempdir().unwrap();
    let canonical_repo = std::fs::canonicalize(repo.path()).unwrap();
    std::fs::write(canonical_repo.join(".env"), "ENV_SECRET=1\n").unwrap();
    std::fs::write(canonical_repo.join(".env.local"), "LOCAL_SECRET=2\n").unwrap();
    std::fs::write(canonical_repo.join(".env.example"), "EXAMPLE_OK=1\n").unwrap();
    std::fs::write(canonical_repo.join(".env.sample"), "SAMPLE_OK=1\n").unwrap();
    std::fs::write(canonical_repo.join(".env.template"), "TEMPLATE_OK=1\n").unwrap();
    std::fs::write(canonical_repo.join("private.key"), "PRIVATE_KEY\n").unwrap();
    std::fs::write(canonical_repo.join("cert.pem"), "CERT_PEM\n").unwrap();
    std::fs::write(canonical_repo.join("bundle.p12"), "BUNDLE_P12\n").unwrap();
    std::fs::write(
        canonical_repo.join("gcp_credentials.json"),
        "{\"secret\":true}\n",
    )
    .unwrap();
    std::fs::write(canonical_repo.join("config.json"), "{\"public\":true}\n").unwrap();
    std::os::unix::fs::symlink(
        canonical_repo.join(".env"),
        canonical_repo.join("innocent.txt"),
    )
    .unwrap();

    let external = tempfile::tempdir().unwrap();
    let canonical_external = std::fs::canonicalize(external.path()).unwrap();
    std::fs::write(canonical_external.join(".env"), "EXT_SECRET=9\n").unwrap();
    std::fs::write(canonical_external.join(".env.example"), "EXT_EXAMPLE=1\n").unwrap();
    std::fs::write(canonical_external.join("safe.txt"), "EXT_SAFE\n").unwrap();
    std::os::unix::fs::symlink(&canonical_external, canonical_repo.join("linked")).unwrap();
    std::os::unix::fs::symlink(&canonical_repo, canonical_external.join("cycle_back")).unwrap();
    std::os::unix::fs::symlink(
        canonical_external.join(".env"),
        canonical_repo.join("ext_env_alias"),
    )
    .unwrap();
    let plain_dir = canonical_repo.join("nested_plain");
    std::fs::create_dir_all(&plain_dir).unwrap();
    std::fs::write(
        plain_dir.join("plain_backing.txt"),
        "SECRET_VIA_SYMLINK=1\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(
        plain_dir.join("plain_backing.txt"),
        canonical_repo.join(".env.linked"),
    )
    .unwrap();
    let sub_with_env = canonical_repo.join("sub_with_env");
    std::fs::create_dir_all(&sub_with_env).unwrap();
    std::fs::write(sub_with_env.join(".env"), "SUB_ENV_SECRET=1\n").unwrap();
    let cargo_dir = canonical_repo.join(".cargo");
    std::fs::create_dir_all(&cargo_dir).unwrap();
    std::fs::write(cargo_dir.join("credentials.toml"), "CARGO_TOKEN=1\n").unwrap();
    let escape_tmp = tempfile::tempdir().unwrap();
    let canonical_escape_tmp = std::fs::canonicalize(escape_tmp.path()).unwrap();

    let denylist = SandboxSpec::sensitive_read_denylist_for_home(&canonical_repo);
    let mut profile = seatbelt_profile(std::slice::from_ref(&canonical_repo), &denylist, false);
    profile.push_str(
        &seatbelt_layer2_secret_read_denies(
            std::slice::from_ref(&canonical_repo),
            &denylist,
            std::slice::from_ref(&canonical_repo),
            &[],
        )
        .unwrap(),
    );

    let run = |script: String| {
        std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &profile, "/bin/sh", "-c", &script])
            .output()
            .unwrap()
    };

    // Directory listing still shows Layer 2 secret filenames (including via symlinked dirs).
    let listing = run(format!("ls -a '{}'", canonical_repo.display()));
    if !listing.status.success() {
        return; // Restricted runner cannot invoke sandbox-exec.
    }
    let listing_text = String::from_utf8_lossy(&listing.stdout);
    assert!(listing_text.contains(".env"));
    assert!(listing_text.contains("private.key"));
    let ext_listing = run(format!(
        "ls -a '{}'",
        canonical_repo.join("linked").display()
    ));
    assert!(ext_listing.status.success());
    assert!(String::from_utf8_lossy(&ext_listing.stdout).contains(".env"));

    // Template, ordinary, and newly created files remain readable and writable.
    for (name, expected) in [
        (".env.example", b"EXAMPLE_OK=1\n".as_slice()),
        (".env.sample", b"SAMPLE_OK=1\n".as_slice()),
        (".env.template", b"TEMPLATE_OK=1\n".as_slice()),
        ("config.json", b"{\"public\":true}\n".as_slice()),
        ("linked/.env.example", b"EXT_EXAMPLE=1\n".as_slice()),
        ("linked/safe.txt", b"EXT_SAFE\n".as_slice()),
    ] {
        let out = run(format!("cat '{}'", canonical_repo.join(name).display()));
        assert!(out.status.success(), "{name} must remain readable");
        assert_eq!(out.stdout, expected);
    }
    let roundtrip = run(format!(
        "echo hi > '{0}/new_out.txt' && cat '{0}/new_out.txt'",
        canonical_repo.display()
    ));
    assert!(roundtrip.status.success());
    assert_eq!(roundtrip.stdout, b"hi\n");

    // All Layer 2 secret patterns — including external directory symlinks,
    // external file symlinks, and secret-named symlinks — fail at the kernel.
    for blocked in [
        ".env",
        ".env.local",
        "private.key",
        "cert.pem",
        "bundle.p12",
        "gcp_credentials.json",
        "innocent.txt",
        "linked/.env",
        "ext_env_alias",
        ".env.linked",
    ] {
        let out = run(format!("cat '{}'", canonical_repo.join(blocked).display()));
        assert!(
            !out.status.success(),
            "Seatbelt must deny reading Layer 2 file {blocked}"
        );
        assert!(out.stdout.is_empty());
    }

    // Rename, hardlink, APFS clone, parent-dir move to temp, and Layer 1 rename
    // laundering attempts must all fail at the Seatbelt kernel boundary.
    for launder_cmd in [
        format!(
            "mv '{0}/.env' '{0}/renamed.txt' && cat '{0}/renamed.txt'",
            canonical_repo.display()
        ),
        format!(
            "ln '{0}/.env' '{0}/hardlink.txt' && cat '{0}/hardlink.txt'",
            canonical_repo.display()
        ),
        format!(
            "cp -c '{0}/.env' '{0}/cloned.txt' && cat '{0}/cloned.txt'",
            canonical_repo.display()
        ),
        format!(
            "mv '{0}/sub_with_env' '{1}/escaped_sub' && cat '{1}/escaped_sub/.env'",
            canonical_repo.display(),
            canonical_escape_tmp.display()
        ),
        format!(
            "mv '{0}/nested_plain' '{0}/nested_moved' && cat '{0}/nested_moved/plain_backing.txt'",
            canonical_repo.display()
        ),
        format!(
            "mv '{0}/.cargo/credentials.toml' '{0}/.cargo/renamed.toml' && cat '{0}/.cargo/renamed.toml'",
            canonical_repo.display()
        ),
    ] {
        let out = run(launder_cmd.clone());
        assert!(
            !out.status.success(),
            "Seatbelt must block secret laundering command: {launder_cmd}"
        );
        assert!(
            out.stdout.is_empty(),
            "Seatbelt leaked output for laundering command `{launder_cmd}`: {:?}",
            String::from_utf8_lossy(&out.stdout)
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn seatbelt_blocks_unmounted_sibling_repo_and_late_symlinks_under_home_while_allowing_tls() {
    if !super::super::seatbelt_available() {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let canonical_home = std::fs::canonicalize(home.path()).unwrap();
    let mounted_repo = canonical_home.join("repo_a");
    let unmounted_sibling = canonical_home.join("repo_b");
    std::fs::create_dir_all(&mounted_repo).unwrap();
    std::fs::create_dir_all(&unmounted_sibling).unwrap();
    std::fs::write(unmounted_sibling.join(".env"), "SIBLING_SECRET=42\n").unwrap();
    std::fs::write(unmounted_sibling.join("private.key"), "SIBLING_KEY\n").unwrap();
    std::fs::write(
        unmounted_sibling.join(".env.example"),
        "SIBLING_EXAMPLE=1\n",
    )
    .unwrap();

    let denylist = SandboxSpec::sensitive_read_denylist_for_home(&canonical_home);
    let mut profile = seatbelt_profile(std::slice::from_ref(&mounted_repo), &denylist, false);
    profile.push_str(
        &seatbelt_layer2_secret_read_denies(
            std::slice::from_ref(&mounted_repo),
            &denylist,
            std::slice::from_ref(&mounted_repo),
            &[],
        )
        .unwrap(),
    );

    let run = |script: String| {
        std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &profile, "/bin/sh", "-c", &script])
            .output()
            .unwrap()
    };

    let example = run(format!(
        "cat '{}'",
        unmounted_sibling.join(".env.example").display()
    ));
    if !example.status.success() {
        return; // Restricted CI runner cannot invoke sandbox-exec.
    }
    assert_eq!(example.stdout, b"SIBLING_EXAMPLE=1\n");

    // Unmounted sibling repo Layer 2 files and runtime-created symlinks to them are blocked.
    for cmd in [
        format!("cat '{}'", unmounted_sibling.join(".env").display()),
        format!("cat '{}'", unmounted_sibling.join("private.key").display()),
        format!(
            "ln -s '{}' '{}/late_env' && cat '{}/late_env'",
            unmounted_sibling.join(".env").display(),
            mounted_repo.display(),
            mounted_repo.display()
        ),
        format!(
            "ln -s '{}' '{}/late_key' && cat '{}/late_key'",
            unmounted_sibling.join("private.key").display(),
            mounted_repo.display(),
            mounted_repo.display()
        ),
    ] {
        let out = run(cmd.clone());
        assert!(!out.status.success(), "Seatbelt must deny `{cmd}`");
        assert!(out.stdout.is_empty(), "Seatbelt leaked stdout for `{cmd}`");
    }

    // System TLS root certificates remain readable.
    if Path::new("/etc/ssl/cert.pem").exists() {
        let tls = run("head -c 32 /etc/ssl/cert.pem".to_string());
        assert!(tls.status.success(), "/etc/ssl/cert.pem must stay readable");
        assert!(!tls.stdout.is_empty());
    }
}

#[cfg(target_os = "macos")]
#[test]
fn seatbelt_blocks_protected_subpath_writes_case_insensitively_while_allowing_git_index_and_memory()
{
    let root = tempfile::tempdir().unwrap();
    let repo = std::fs::canonicalize(root.path()).unwrap().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::write(repo.join(".git/config"), "[core]\n").unwrap();

    let profile = seatbelt_profile(std::slice::from_ref(&repo), &[], false);
    let run = |script: &str| {
        std::process::Command::new("/usr/bin/sandbox-exec")
            .current_dir(&repo)
            .env("LC_ALL", "C")
            .args(["-p", &profile, "/bin/sh", "-c", script])
            .output()
            .unwrap()
    };

    // Normal repo + git index/commit writes succeed.
    let allowed =
        run("echo ok > normal.txt && echo idx > .git/index && echo msg > .git/COMMIT_EDITMSG");
    assert!(allowed.status.success(), "{allowed:?}");

    // Direct writes (including uppercase APFS case variants) to protected subpaths fail at kernel.
    for rel in [
        ".git/hooks/pre-commit",
        ".GIT/HOOKS/evil",
        ".git/config",
        ".git/config.lock",
        ".git/modules/lib/hooks/pre-commit",
        ".git/worktrees/other/config.worktree",
        ".agents/evil.md",
        ".AGENTS/evil.md",
        ".alan/evil.toml",
        ".ALAN/evil.toml",
    ] {
        let target = repo.join(rel);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        let out = run(&format!("echo changed > '{rel}'"));
        assert!(
            !out.status.success(),
            "Seatbelt must deny kernel write to {rel}"
        );
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("Operation not permitted"),
            "{rel}: {out:?}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(repo.join(".git/config")).unwrap(),
        "[core]\n"
    );

    // Explicitly mounted `.alan` process memory dir stays writable.
    let mem_dir = root.path().canonicalize().unwrap().join(".alan/memory");
    std::fs::create_dir_all(&mem_dir).unwrap();
    let mem_profile = seatbelt_profile(std::slice::from_ref(&mem_dir), &[], false);
    let mem_write = std::process::Command::new("/usr/bin/sandbox-exec")
        .current_dir(&mem_dir)
        .args(["-p", &mem_profile, "/bin/sh", "-c", "echo ok > note.md"])
        .output()
        .unwrap();
    assert!(
        mem_write.status.success(),
        "explicitly mounted .alan/memory root must remain writable"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn seatbelt_staged_library_grant_allows_ancestor_lstat_and_sqlite_while_denying_library_escape() {
    if !super::super::seatbelt_available() {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let canonical_home = std::fs::canonicalize(home.path()).unwrap();
    let library_dir = canonical_home.join("Library");
    let app_support_dir = library_dir.join("Application Support");
    let app_dir = app_support_dir.join("app.slowpage.reader");
    let other_app_dir = app_support_dir.join("OtherApp");
    let keychains_dir = library_dir.join("Keychains");
    let alan_dir = app_support_dir.join("Alan");
    let alan_host_store = alan_dir.join("Host Store");
    let alan_system_store = alan_dir.join("System Store");
    for dir in [
        &app_dir,
        &other_app_dir,
        &keychains_dir,
        &alan_host_store,
        &alan_system_store,
    ] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(app_dir.join("note.txt"), "SLOWPAGE_NOTE_OK").unwrap();
    std::fs::write(other_app_dir.join("secret.txt"), "OTHER_APP_SECRET").unwrap();
    std::fs::write(keychains_dir.join("secret"), "KEYCHAIN_SECRET").unwrap();
    std::fs::write(alan_dir.join("app.json"), "{\"app_id\":\"alan\"}").unwrap();
    std::fs::write(alan_host_store.join("credentials.json"), "ALAN_HOST_SECRET").unwrap();
    std::fs::write(alan_system_store.join("state.db"), "ALAN_SYSTEM_SECRET").unwrap();

    // Seed a real WAL-mode SQLite database inside ~/Library/Application Support/<app>
    // so the test exercises SQLite `unixFullPathname()` calling `lstat()` on strict
    // ancestors (`~/Library`, `~/Library/Application Support`) under Seatbelt.
    let db_path = app_dir.join("annotations.sqlite");
    let has_sqlite3 = Path::new("/usr/bin/sqlite3").is_file();
    if has_sqlite3 {
        let seed = std::process::Command::new("/usr/bin/sqlite3")
            .arg(&db_path)
            .arg("PRAGMA journal_mode=WAL; CREATE TABLE notes (body TEXT); INSERT INTO notes VALUES ('seeded-note');")
            .output()
            .unwrap();
        assert!(
            seed.status.success(),
            "failed to seed sqlite fixture: {}",
            String::from_utf8_lossy(&seed.stderr)
        );
    }

    let denylist = SandboxSpec::sensitive_read_denylist_for_home(home.path());
    let mut rw_profile = seatbelt_profile(std::slice::from_ref(&app_dir), &denylist, false);
    rw_profile.push_str(&seatbelt_staged_workspace_read_allows(&[
        app_dir.clone(),
        alan_dir.clone(),
    ]));

    let run_rw = |script: String| {
        std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &rw_profile, "/bin/sh", "-c", &script])
            .output()
            .unwrap()
    };

    // Probe sandbox-exec usability; skip cleanly on restricted runners.
    let note_out = run_rw(format!("cat '{}'", app_dir.join("note.txt").display()));
    if !note_out.status.success() {
        return;
    }
    assert_eq!(note_out.stdout, b"SLOWPAGE_NOTE_OK");

    // Strict ancestor `lstat()` traversal succeeds on ~/Library and ~/Library/Application Support.
    for ancestor in [&library_dir, &app_support_dir] {
        let stat_out = run_rw(format!("/usr/bin/stat -f %p '{}'", ancestor.display()));
        assert!(
            stat_out.status.success(),
            "lstat() on strict ancestor {} must succeed under Seatbelt: {}",
            ancestor.display(),
            String::from_utf8_lossy(&stat_out.stderr)
        );
    }

    // Real SQLite open + WAL write + read inside granted ~/Library/Application Support/<app>.
    if has_sqlite3 {
        let sqlite_out = run_rw(format!(
            "/usr/bin/sqlite3 '{}' \"INSERT INTO notes VALUES ('confined-reply'); SELECT body FROM notes ORDER BY rowid;\"",
            db_path.display()
        ));
        assert!(
            sqlite_out.status.success(),
            "sqlite3 inside granted ~/Library/Application Support/<app> must succeed: {}",
            String::from_utf8_lossy(&sqlite_out.stderr)
        );
        let stdout = String::from_utf8_lossy(&sqlite_out.stdout);
        assert!(
            stdout.contains("seeded-note"),
            "unexpected stdout: {stdout}"
        );
        assert!(
            stdout.contains("confined-reply"),
            "unexpected stdout: {stdout}"
        );
    }

    // Staged `~/Library/Application Support/Alan/app.json` stays readable while nested
    // Alan `Host Store` / `System Store` remain kernel-denied.
    let alan_manifest = run_rw(format!("cat '{}'", alan_dir.join("app.json").display()));
    assert!(alan_manifest.status.success());
    assert_eq!(alan_manifest.stdout, b"{\"app_id\":\"alan\"}");

    // Surrounding `~/Library` listing (`readdir`), sibling `lstat`/`cat`, Keychains,
    // and nested Alan stores MUST all fail closed (EPERM).
    for denied_cmd in [
        format!("/bin/ls '{}'", library_dir.display()),
        format!("/bin/ls '{}'", app_support_dir.display()),
        format!("/usr/bin/stat -f %p '{}'", keychains_dir.display()),
        format!("cat '{}'", keychains_dir.join("secret").display()),
        format!("cat '{}'", other_app_dir.join("secret.txt").display()),
        format!(
            "cat '{}'",
            alan_host_store.join("credentials.json").display()
        ),
        format!("cat '{}'", alan_system_store.join("state.db").display()),
    ] {
        let out = run_rw(denied_cmd.clone());
        assert!(
            !out.status.success(),
            "Seatbelt must fail closed for `{denied_cmd}` (stdout={:?})",
            String::from_utf8_lossy(&out.stdout)
        );
        assert!(
            out.stdout.is_empty(),
            "Seatbelt leaked stdout for `{denied_cmd}`: {:?}",
            String::from_utf8_lossy(&out.stdout)
        );
    }

    // `:ro` staged grant: ancestor lstat + file read succeed; writes and `~/Library` readdir fail.
    let mut ro_spec = SandboxSpec::from_host_mounts(&[crate::tools::SandboxHostMount {
        namespace_path: PathBuf::from("/host/grant-dir-0"),
        host_path: app_dir.clone(),
        access: crate::tools::ReifiedMountAccess::ReadOnly,
    }]);
    ro_spec.read_denylist = denylist;
    let mut ro_profile = seatbelt_profile(&ro_spec.writable_roots, &ro_spec.read_denylist, false);
    ro_profile.push_str(&seatbelt_staged_workspace_read_allows(
        std::slice::from_ref(&app_dir),
    ));
    ro_profile.push_str(&seatbelt_read_only(&ro_spec));
    let run_ro = |script: String| {
        std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &ro_profile, "/bin/sh", "-c", &script])
            .output()
            .unwrap()
    };
    let ro_stat = run_ro(format!("/usr/bin/stat -f %p '{}'", library_dir.display()));
    assert!(
        ro_stat.status.success(),
        "ro grant must still permit lstat() on ~/Library"
    );
    let ro_read = run_ro(format!("cat '{}'", app_dir.join("note.txt").display()));
    assert!(ro_read.status.success());
    assert_eq!(ro_read.stdout, b"SLOWPAGE_NOTE_OK");
    let ro_write = run_ro(format!(
        "echo blocked > '{}'",
        app_dir.join("blocked.txt").display()
    ));
    assert!(
        !ro_write.status.success(),
        "ro grant must block writes inside granted ~/Library/Application Support/<app>"
    );
    assert!(!app_dir.join("blocked.txt").exists());
    let ro_ls_lib = run_ro(format!("/bin/ls '{}'", library_dir.display()));
    assert!(!ro_ls_lib.status.success());
    assert!(ro_ls_lib.stdout.is_empty());
}

#[test]
fn codemode_worker_seatbelt_profile_enforces_zero_authority_invariants() {
    let worker_exe = Path::new("/opt/alan/bin/alan");
    let profile = codemode_worker_seatbelt_profile(worker_exe);

    for required in [
        "(version 1)",
        "(deny default)",
        "(deny network*)",
        "(deny file-write*)",
        "(deny process-fork)",
        "(allow process-exec (literal \"/opt/alan/bin/alan\"))",
        "(allow file-read* (literal \"/opt/alan/bin/alan\"))",
        "(subpath \"/usr/lib\")",
        "(subpath \"/System/Library\")",
        "(subpath \"/Library/Apple\")",
        "(subpath \"/private/var/db/dyld\")",
        "(literal \"/dev/null\")",
        "(literal \"/dev/random\")",
        "(literal \"/dev/urandom\")",
        "(allow file-read-metadata)",
        "(allow sysctl-read)",
        "(allow mach-lookup (global-name \"com.apple.system.logger\"))",
        "(allow process-info* (target self))",
        "(allow signal (target self))",
        "(allow file-ioctl (literal \"/dev/null\"))",
    ] {
        assert!(
            profile.contains(required),
            "codemode worker Seatbelt profile missing `{required}`:\n{profile}"
        );
    }

    for forbidden in [
        "(allow default)",
        "(allow file-write*",
        "(allow file-write-data",
        "(allow network",
        "(subpath \"/Users",
        "(subpath \"/Volumes",
        "(subpath \"/tmp",
        "(subpath \"/private/tmp",
        "(subpath \"/private/var/folders",
    ] {
        assert!(
            !profile.contains(forbidden),
            "codemode worker Seatbelt profile must not contain `{forbidden}`:\n{profile}"
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn codemode_worker_seatbelt_enforces_pipe_only_zero_fs_boundary_on_macos() {
    if !super::super::seatbelt_available() {
        return;
    }
    use std::io::Write;
    use std::process::{Command, Stdio};

    let cat_bin = Path::new("/bin/cat");
    let profile = codemode_worker_seatbelt_profile(cat_bin);

    // Inherited stdin/stdout pipes succeed under zero-authority confinement.
    let mut child = Command::new("/usr/bin/sandbox-exec")
        .args(["-p", &profile, "/bin/cat"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"ap-pipe-ok\n")
        .unwrap();
    let pipe_out = child.wait_with_output().unwrap();
    if !pipe_out.status.success() {
        return; // Restricted runner cannot invoke sandbox-exec.
    }
    assert_eq!(pipe_out.stdout, b"ap-pipe-ok\n");

    // Direct OS filesystem reads of user/temp files are kernel-denied.
    let secret_dir = tempfile::tempdir().unwrap();
    let secret_file = secret_dir.path().join("secret.txt");
    std::fs::write(&secret_file, "TOP_SECRET").unwrap();
    let blocked = Command::new("/usr/bin/sandbox-exec")
        .args(["-p", &profile, "/bin/cat"])
        .arg(&secret_file)
        .output()
        .unwrap();
    assert!(!blocked.status.success());
    assert!(blocked.stdout.is_empty());
}
