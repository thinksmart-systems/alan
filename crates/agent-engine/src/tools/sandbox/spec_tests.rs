use super::super::*;
use std::collections::BTreeSet;
use tempfile::TempDir;

#[test]
fn sensitive_read_denylist_for_home_includes_core_secret_stores() {
    let home = Path::new("/Users/alice");
    let denylist = SandboxSpec::sensitive_read_denylist_for_home(home);

    for expected in [
        ".alan",
        ".alan-dev",
        ".ssh",
        ".aws",
        ".azure",
        ".cargo/credentials",
        ".cargo/credentials.toml",
        ".config/gcloud",
        ".config/gh",
        ".docker",
        ".gnupg",
        ".kube",
        ".local/share/Alan/Host Store",
        ".local/share/Alan/System Store",
        ".local/share/Alan/run",
        ".local/share/keyrings",
        ".local/share/kwalletd",
        ".password-store",
        ".pki",
        ".mozilla",
        ".config/google-chrome",
        ".config/chromium",
        ".config/BraveSoftware",
        ".config/containers/auth.json",
        ".cache/google-chrome",
        ".thunderbird",
        ".config/Signal",
        ".var/app",
        "snap",
        ".netrc",
        ".npmrc",
        ".pypirc",
        "Library",
    ] {
        assert!(
            denylist.contains(&home.join(expected)),
            "denylist missing {}",
            home.join(expected).display()
        );
    }

    // Full ~/Library exclusion covers Keychains, Safari, browser vaults, and macOS Alan stores.
    for covered_under_library in [
        "Library/Keychains",
        "Library/Safari",
        "Library/Application Support/Google/Chrome",
        "Library/Application Support/Alan/Host Store",
        "Library/Application Support/Alan/System Store",
    ] {
        assert!(
            path_matches_read_denylist(&home.join(covered_under_library), &denylist),
            "{covered_under_library} must be covered by full ~/Library Layer 1 exclusion"
        );
    }

    // Ordinary developer configuration remains outside Layer 1 exclusions.
    for allowed_dev_path in [
        ".config/nvim/init.lua",
        ".config/git/config",
        ".config/containers/containers.conf",
        ".cargo/config.toml",
    ] {
        assert!(
            !path_matches_read_denylist(&home.join(allowed_dev_path), &denylist),
            "{allowed_dev_path} must remain accessible"
        );
    }

    let unique = denylist.iter().collect::<BTreeSet<_>>();
    assert_eq!(unique.len(), denylist.len());
}

#[test]
fn sensitive_read_denylist_with_env_covers_custom_absolute_xdg_roots_and_ignores_relative() {
    let home = Path::new("/home/alice");
    let custom_config = Path::new("/opt/xdg/config");
    let custom_data = Path::new("/opt/xdg/data");
    let custom_cache = Path::new("/opt/xdg/cache");
    let custom_runtime = Path::new("/run/user/1000");

    let denylist = SandboxSpec::sensitive_read_denylist_with_env(
        Some(home),
        Some(custom_data),
        Some(custom_config),
        Some(custom_data),
        Some(custom_cache),
        Some(custom_runtime),
    );
    for expected in [
        custom_config.join("google-chrome"),
        custom_config.join("gh"),
        custom_config.join("containers/auth.json"),
        custom_data.join("keyrings"),
        custom_data.join("Alan/Host Store"),
        custom_data.join("Alan/System Store"),
        custom_data.join("Alan/run"),
        custom_cache.join("chromium"),
        custom_runtime.join("alan"),
    ] {
        assert!(
            denylist.contains(&expected),
            "custom XDG denylist missing {}",
            expected.display()
        );
    }
    let unique = denylist.iter().collect::<BTreeSet<_>>();
    assert_eq!(unique.len(), denylist.len());

    let relative_ignored = SandboxSpec::sensitive_read_denylist_with_env(
        Some(home),
        None,
        Some(Path::new("rel/config")),
        Some(Path::new("rel/data")),
        Some(Path::new("rel/cache")),
        Some(Path::new("rel/run")),
    );
    assert_eq!(
        relative_ignored,
        SandboxSpec::sensitive_read_denylist_for_home(home)
    );

    let dedup_default = SandboxSpec::sensitive_read_denylist_with_env(
        Some(home),
        Some(&home.join(".local/share")),
        Some(&home.join(".config")),
        Some(&home.join(".local/share")),
        Some(&home.join(".cache")),
        None,
    );
    assert_eq!(
        dedup_default,
        SandboxSpec::sensitive_read_denylist_for_home(home)
    );
}

#[test]
fn sandbox_spec_seed_includes_default_sensitive_read_denylist() {
    let host_mount = PathBuf::from("/host_mount");
    let spec = SandboxSpec::seed(host_mount.clone());

    assert_eq!(spec.writable_roots, vec![host_mount]);
    assert_eq!(
        spec.read_denylist,
        SandboxSpec::default_sensitive_read_denylist()
    );
    assert_eq!(spec.network, NetworkPosture::Deny);
}

#[test]
fn sandbox_spec_excludes_exact_writable_root_read_denies() {
    let home = Path::new("/Users/alice");
    let host_mount = home.join(".alan");
    let sandbox = Sandbox::from_spec(SandboxSpec {
        host_mounts: Vec::new(),
        readable_roots: vec![host_mount.clone()],
        writable_roots: vec![host_mount.clone()],
        read_denylist: SandboxSpec::sensitive_read_denylist_for_home(home),
        network: NetworkPosture::Deny,
    });

    assert!(!sandbox.spec.read_denylist.contains(&host_mount));
    assert!(sandbox.spec.read_denylist.contains(&home.join(".ssh")));
    assert!(sandbox.spec.read_denylist.contains(&home.join(".alan-dev")));
}

#[test]
fn sandbox_spec_preserves_parent_read_denies_for_nested_writable_roots() {
    let home = Path::new("/Users/alice");
    let sensitive_parent = home.join(".ssh");
    let host_mount = sensitive_parent.join("project");
    let sandbox = Sandbox::from_spec(SandboxSpec {
        host_mounts: Vec::new(),
        readable_roots: vec![host_mount.clone()],
        writable_roots: vec![host_mount],
        read_denylist: vec![sensitive_parent.clone()],
        network: NetworkPosture::Deny,
    });

    assert!(sandbox.spec.read_denylist.contains(&sensitive_parent));
}

#[tokio::test]
async fn test_sandbox_read_write() {
    let temp = TempDir::new().unwrap();
    let sandbox = Sandbox::new(temp.path().to_path_buf());

    // Write a file
    let file_path = temp.path().join("test.txt");
    sandbox.write(&file_path, b"hello world").await.unwrap();

    // Read it back
    let content = sandbox.read_string(&file_path).await.unwrap();
    assert_eq!(content, "hello world");
}

#[tokio::test]
async fn sandbox_allows_each_writable_root() {
    let host_mount = TempDir::new().unwrap();
    let approved = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    let sandbox = Sandbox::from_spec(SandboxSpec {
        host_mounts: Vec::new(),
        readable_roots: vec![
            host_mount.path().to_path_buf(),
            approved.path().to_path_buf(),
        ],
        writable_roots: vec![
            host_mount.path().to_path_buf(),
            approved.path().to_path_buf(),
        ],
        read_denylist: Vec::new(),
        network: NetworkPosture::Deny,
    });

    let approved_file = approved.path().join("notes.txt");
    sandbox.write(&approved_file, b"hello mount").await.unwrap();
    assert_eq!(
        sandbox.read_string(&approved_file).await.unwrap(),
        "hello mount"
    );
    assert!(
        sandbox
            .list_dir(approved.path())
            .await
            .unwrap()
            .iter()
            .any(|entry| entry.file_name() == "notes.txt")
    );
    assert!(sandbox.is_writable(&host_mount.path().join("a.txt")));
    assert!(sandbox.is_writable(&approved.path().join("b.txt")));
    assert!(!sandbox.is_writable(&outside.path().join("c.txt")));

    let outside_read = sandbox.read(&outside.path().join("secret.txt")).await;
    assert!(outside_read.is_err());
    assert!(
        outside_read
            .unwrap_err()
            .to_string()
            .contains("outside host_mount")
    );
}

#[tokio::test]
async fn sandbox_exec_accepts_cwd_under_secondary_writable_root() {
    let host_mount = TempDir::new().unwrap();
    let approved = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    let sandbox = Sandbox::from_spec_with_backend(
        SandboxSpec {
            host_mounts: Vec::new(),
            readable_roots: vec![
                host_mount.path().to_path_buf(),
                approved.path().to_path_buf(),
            ],
            writable_roots: vec![
                host_mount.path().to_path_buf(),
                approved.path().to_path_buf(),
            ],
            read_denylist: Vec::new(),
            network: NetworkPosture::Deny,
        },
        crate::tools::SandboxBackendKind::HostMountPathGuard,
    );
    tokio::fs::write(approved.path().join("in_mount.txt"), "ok")
        .await
        .unwrap();

    let result = sandbox.exec("cat ./in_mount.txt", approved.path()).await;
    assert!(result.is_ok());
    assert_eq!(result.unwrap().stdout.trim(), "ok");

    let outside_result = sandbox.exec("echo no", outside.path()).await;
    assert!(outside_result.is_err());
    assert!(
        outside_result
            .unwrap_err()
            .to_string()
            .contains("outside host_mount")
    );
}

#[tokio::test]
async fn sandbox_exec_read_capability_allows_read_only_mount_paths() {
    let writable = TempDir::new().unwrap();
    let read_only = TempDir::new().unwrap();
    let sandbox = Sandbox::from_spec_with_backend(
        SandboxSpec {
            host_mounts: Vec::new(),
            readable_roots: vec![
                writable.path().to_path_buf(),
                read_only.path().to_path_buf(),
            ],
            writable_roots: vec![writable.path().to_path_buf()],
            read_denylist: Vec::new(),
            network: NetworkPosture::Deny,
        },
        crate::tools::SandboxBackendKind::HostMountPathGuard,
    );
    let document = read_only.path().join("notes.txt");
    tokio::fs::write(&document, "read-only mount\n")
        .await
        .unwrap();

    let relative = sandbox
        .exec_with_timeout_and_capability(
            "cat ./notes.txt",
            read_only.path(),
            None,
            Some(alan_agent_protocol::ToolCapability::Read),
        )
        .await
        .unwrap();
    assert_eq!(relative.stdout, "read-only mount\n");

    let absolute = sandbox
        .exec_with_timeout_and_capability(
            &format!("cat '{}'", document.display()),
            writable.path(),
            None,
            Some(alan_agent_protocol::ToolCapability::Read),
        )
        .await
        .unwrap();
    assert_eq!(absolute.stdout, "read-only mount\n");
}

#[tokio::test]
async fn sandbox_exec_uses_native_paths_for_host_mounts() {
    let read_only = TempDir::new().unwrap();
    let document = read_only.path().join("probe.txt");
    tokio::fs::write(&document, "mounted read\n").await.unwrap();
    let sandbox = Sandbox::from_spec_with_backend(
        SandboxSpec::from_host_mounts(&[SandboxHostMount {
            namespace_path: PathBuf::from("/mnt/acceptance"),
            host_path: read_only.path().to_path_buf(),
            access: crate::tools::ReifiedMountAccess::ReadOnly,
        }]),
        crate::tools::SandboxBackendKind::HostMountPathGuard,
    );

    let result = sandbox
        .exec_with_timeout_and_capability(
            &format!("cat '{}'", document.display()),
            read_only.path(),
            None,
            Some(alan_agent_protocol::ToolCapability::Read),
        )
        .await
        .unwrap();
    assert_eq!(result.stdout, "mounted read\n");

    let write = sandbox
        .exec_with_timeout_and_capability(
            &format!("touch '{}'", read_only.path().join("denied.txt").display()),
            read_only.path(),
            None,
            Some(alan_agent_protocol::ToolCapability::Write),
        )
        .await;
    assert!(
        write
            .unwrap_err()
            .to_string()
            .contains("outside host_mount")
    );
    assert!(!read_only.path().join("denied.txt").exists());

    let unmounted = sandbox
        .exec_with_timeout_and_capability(
            "cat /mnt/acceptance/probe.txt",
            read_only.path(),
            None,
            Some(alan_agent_protocol::ToolCapability::Read),
        )
        .await;
    assert!(
        unmounted
            .unwrap_err()
            .to_string()
            .contains("outside host_mount")
    );
}

#[tokio::test]
async fn sandbox_exec_write_capability_rejects_read_only_mount_paths() {
    let writable = TempDir::new().unwrap();
    let read_only = TempDir::new().unwrap();
    let sandbox = Sandbox::from_spec_with_backend(
        SandboxSpec {
            host_mounts: Vec::new(),
            readable_roots: vec![
                writable.path().to_path_buf(),
                read_only.path().to_path_buf(),
            ],
            writable_roots: vec![writable.path().to_path_buf()],
            read_denylist: Vec::new(),
            network: NetworkPosture::Deny,
        },
        crate::tools::SandboxBackendKind::HostMountPathGuard,
    );
    let target = read_only.path().join("created.txt");

    let result = sandbox
        .exec_with_timeout_and_capability(
            &format!("touch '{}'", target.display()),
            writable.path(),
            None,
            Some(alan_agent_protocol::ToolCapability::Write),
        )
        .await;

    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("outside host_mount")
    );
    assert!(!target.exists());
}

#[tokio::test]
async fn sandbox_protects_reserved_subpaths_under_secondary_writable_root() {
    let host_mount = TempDir::new().unwrap();
    let approved = TempDir::new().unwrap();
    let sandbox = Sandbox::from_spec_with_backend(
        SandboxSpec {
            host_mounts: Vec::new(),
            readable_roots: vec![
                host_mount.path().to_path_buf(),
                approved.path().to_path_buf(),
            ],
            writable_roots: vec![
                host_mount.path().to_path_buf(),
                approved.path().to_path_buf(),
            ],
            read_denylist: Vec::new(),
            network: NetworkPosture::Deny,
        },
        crate::tools::SandboxBackendKind::HostMountPathGuard,
    );
    let protected = approved.path().join(".git/config");
    tokio::fs::create_dir_all(protected.parent().unwrap())
        .await
        .unwrap();

    let result = sandbox.write(&protected, b"[core]\n").await;
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("protected subpath")
    );
}

#[tokio::test]
async fn test_sandbox_blocks_outside_host_mount() {
    let temp = TempDir::new().unwrap();
    let sandbox = Sandbox::with_backend(
        temp.path().to_path_buf(),
        crate::tools::SandboxBackendKind::HostMountPathGuard,
    );

    // Try to read outside host_mount
    let outside_path = PathBuf::from("/etc/passwd");
    let result = sandbox.read(&outside_path).await;
    assert!(result.is_err());
}

#[tokio::test]
async fn sandbox_spec_writable_roots_allow_host_absolute_paths() {
    let host_mount = TempDir::new().unwrap();
    let host = TempDir::new().unwrap();
    let sandbox = Sandbox::from_spec_with_backend(
        SandboxSpec {
            host_mounts: Vec::new(),
            readable_roots: vec![host_mount.path().to_path_buf(), host.path().to_path_buf()],
            writable_roots: vec![host_mount.path().to_path_buf(), host.path().to_path_buf()],
            read_denylist: Vec::new(),
            network: NetworkPosture::Deny,
        },
        crate::tools::SandboxBackendKind::HostMountPathGuard,
    );
    let target = host.path().join("created.txt");

    assert!(sandbox.is_writable(host.path()));
    let result = sandbox
        .exec(&format!("touch {}", target.display()), host_mount.path())
        .await
        .unwrap();

    assert_eq!(result.exit_code, 0);
    assert!(target.exists());
}

#[tokio::test]
async fn sandbox_spec_writable_roots_still_block_host_protected_subpaths() {
    let host_mount = TempDir::new().unwrap();
    let host = TempDir::new().unwrap();
    let sandbox = Sandbox::from_spec_with_backend(
        SandboxSpec {
            host_mounts: Vec::new(),
            readable_roots: vec![host_mount.path().to_path_buf(), host.path().to_path_buf()],
            writable_roots: vec![host_mount.path().to_path_buf(), host.path().to_path_buf()],
            read_denylist: Vec::new(),
            network: NetworkPosture::Deny,
        },
        crate::tools::SandboxBackendKind::HostMountPathGuard,
    );
    let protected = host.path().join(".git/config");
    tokio::fs::create_dir_all(protected.parent().unwrap())
        .await
        .unwrap();

    let result = sandbox.write(&protected, b"[core]\n").await;

    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("protected subpath .git")
    );
}

#[tokio::test]
async fn sandbox_spec_writable_roots_block_protected_roots_themselves() {
    let host_mount = TempDir::new().unwrap();
    let host = TempDir::new().unwrap();
    let protected_root = host.path().join(".git");
    tokio::fs::create_dir_all(&protected_root).await.unwrap();
    let sandbox = Sandbox::from_spec_with_backend(
        SandboxSpec {
            host_mounts: Vec::new(),
            readable_roots: vec![host_mount.path().to_path_buf(), protected_root.clone()],
            writable_roots: vec![host_mount.path().to_path_buf(), protected_root.clone()],
            read_denylist: Vec::new(),
            network: NetworkPosture::Deny,
        },
        crate::tools::SandboxBackendKind::HostMountPathGuard,
    );

    let result = sandbox
        .write(&protected_root.join("config"), b"[core]\n")
        .await;

    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("protected subpath .git")
    );
}

#[tokio::test]
async fn inactive_grants_require_a_read_isolating_backend() {
    let active = TempDir::new().unwrap();
    let other = TempDir::new().unwrap();
    let sandbox = Sandbox::with_backend(
        active.path().to_path_buf(),
        crate::tools::SandboxBackendKind::HostMountPathGuard,
    )
    .with_excluded_host_roots(vec![other.path().to_path_buf()]);
    let error = sandbox.exec("pwd", active.path()).await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("cannot isolate inactive Host Mount reads")
    );
}

#[tokio::test]
async fn canonical_mount_blocks_missing_parent_protected_path_bypass() {
    let active = TempDir::new().unwrap();
    std::fs::create_dir_all(active.path().join(".git")).unwrap();
    let sandbox = Sandbox::new(dunce::canonicalize(active.path()).unwrap());
    let error = sandbox
        .exec("touch .git/missing/../config", active.path())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("protected subpath"));
}

#[tokio::test]
async fn sandbox_list_dir_hides_layer1_and_read_redacts_layer2_secret_files() {
    let home = TempDir::new().unwrap();
    std::fs::create_dir_all(home.path().join("Library/Keychains")).unwrap();
    std::fs::write(home.path().join("Library/Keychains/login.keychain"), "KC").unwrap();
    std::fs::create_dir_all(home.path().join(".ssh")).unwrap();
    std::fs::write(home.path().join(".ssh/id_ed25519"), "SSH").unwrap();
    std::fs::create_dir_all(home.path().join(".cargo")).unwrap();
    std::fs::write(home.path().join(".cargo/credentials.toml"), "CARGO").unwrap();
    std::fs::write(home.path().join(".cargo/credentials.bak"), "CARGO_BAK").unwrap();
    std::fs::write(home.path().join(".cargo/config.toml"), "ok = true\n").unwrap();
    std::fs::write(home.path().join(".env"), "API_KEY=secret\n").unwrap();
    std::fs::write(home.path().join(".env.example"), "API_KEY=placeholder\n").unwrap();
    std::fs::write(home.path().join("private.key"), "KEY_DATA\n").unwrap();
    std::fs::write(home.path().join("notes.txt"), "hello\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(home.path().join(".env"), home.path().join("innocent.txt")).unwrap();

    let sandbox = Sandbox::from_spec(SandboxSpec {
        host_mounts: Vec::new(),
        readable_roots: vec![home.path().to_path_buf()],
        writable_roots: vec![home.path().to_path_buf()],
        read_denylist: SandboxSpec::sensitive_read_denylist_for_home(home.path()),
        network: NetworkPosture::Deny,
    });

    // Layer 1 entries are omitted from list_dir; Layer 2 entries remain visible.
    let names: BTreeSet<String> = sandbox
        .list_dir(home.path())
        .await
        .unwrap()
        .into_iter()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(!names.contains("Library"));
    assert!(!names.contains(".ssh"));
    assert!(names.contains(".cargo"));
    assert!(names.contains(".env"));
    assert!(names.contains(".env.example"));
    assert!(names.contains("private.key"));
    assert!(names.contains("notes.txt"));

    let cargo_names: BTreeSet<String> = sandbox
        .list_dir(&home.path().join(".cargo"))
        .await
        .unwrap()
        .into_iter()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(cargo_names.contains("config.toml"));
    assert!(!cargo_names.contains("credentials.toml"));
    assert!(!cargo_names.contains("credentials.bak"));

    // Layer 2 secret files (and symlinks pointing to them) fail read with secret-redacted;
    // templates and ordinary files succeed.
    for redacted in [".env", "private.key", "innocent.txt"] {
        let err = sandbox.read(&home.path().join(redacted)).await.unwrap_err();
        assert!(
            err.to_string().contains("secret-redacted"),
            "{redacted}: {err}"
        );
    }
    assert_eq!(
        sandbox
            .read_string(&home.path().join(".env.example"))
            .await
            .unwrap(),
        "API_KEY=placeholder\n"
    );
    assert_eq!(
        sandbox
            .read_string(&home.path().join(".cargo/config.toml"))
            .await
            .unwrap(),
        "ok = true\n"
    );
    assert!(
        sandbox
            .read(&home.path().join(".cargo/credentials.toml"))
            .await
            .is_err()
    );
    assert!(
        sandbox
            .read(&home.path().join(".cargo/credentials.bak"))
            .await
            .is_err()
    );
    assert!(
        sandbox
            .read(&home.path().join("Library/Keychains/login.keychain"))
            .await
            .is_err()
    );
    assert!(
        sandbox
            .write(&home.path().join(".ssh/authorized_keys"), b"bad")
            .await
            .is_err()
    );

    // Native command execution also enforces Layer 2 redaction while allowing templates.
    let path_guard_sandbox = Sandbox::from_spec_with_backend(
        SandboxSpec {
            host_mounts: Vec::new(),
            readable_roots: vec![home.path().to_path_buf()],
            writable_roots: vec![home.path().to_path_buf()],
            read_denylist: SandboxSpec::sensitive_read_denylist_for_home(home.path()),
            network: NetworkPosture::Deny,
        },
        crate::tools::SandboxBackendKind::HostMountPathGuard,
    );
    for blocked_cmd in [
        "cat .env",
        "cat ./.env",
        "cat private.key",
        "cat < .env",
        "cat innocent.txt",
    ] {
        let err = path_guard_sandbox
            .exec(blocked_cmd, home.path())
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("secret-redacted"),
            "expected secret-redacted error for `{blocked_cmd}`, got: {err}"
        );
    }
    let ok = path_guard_sandbox
        .exec("cat ./.env.example", home.path())
        .await
        .unwrap();
    assert_eq!(ok.stdout, "API_KEY=placeholder\n");
    let bare_ok = path_guard_sandbox
        .exec("cat .env.example", home.path())
        .await
        .unwrap();
    assert_eq!(bare_ok.stdout, "API_KEY=placeholder\n");

    #[cfg(target_os = "macos")]
    if crate::tools::sandbox_backend::detect_backend() == crate::tools::SandboxBackendKind::Seatbelt
    {
        let seatbelt_sandbox = Sandbox::from_spec_with_backend(
            SandboxSpec {
                host_mounts: Vec::new(),
                readable_roots: vec![home.path().to_path_buf()],
                writable_roots: vec![home.path().to_path_buf()],
                read_denylist: SandboxSpec::sensitive_read_denylist_for_home(home.path()),
                network: NetworkPosture::Deny,
            },
            crate::tools::SandboxBackendKind::Seatbelt,
        );
        let example = seatbelt_sandbox
            .exec("cat ./.env.example", home.path())
            .await
            .unwrap();
        if example.exit_code == 0 {
            assert_eq!(example.stdout, "API_KEY=placeholder\n");
            // Newly created non-secret files alongside .env remain readable and writable.
            let roundtrip = seatbelt_sandbox
                .exec("echo hello > output.txt && cat output.txt", home.path())
                .await
                .unwrap();
            assert_eq!(roundtrip.exit_code, 0);
            assert_eq!(roundtrip.stdout, "hello\n");
            // Even obfuscated shell syntax fails at the macOS Seatbelt kernel boundary.
            let obfuscated = seatbelt_sandbox
                .exec("cat ./$(printf '.env')", home.path())
                .await
                .unwrap();
            assert_ne!(obfuscated.exit_code, 0);
            assert!(obfuscated.stdout.is_empty());
            // Unix-socket fileserver profile shares the same Seatbelt Layer 2 enforcement.
            let unix_secret = seatbelt_sandbox
                .build_confined_unix_socket_program_command(
                    Path::new("/bin/cat"),
                    &[".env".to_string()],
                    home.path(),
                )
                .unwrap()
                .output()
                .await
                .unwrap();
            assert!(!unix_secret.status.success());
            assert!(unix_secret.stdout.is_empty());
            let unix_example = seatbelt_sandbox
                .build_confined_unix_socket_program_command(
                    Path::new("/bin/cat"),
                    &[".env.example".to_string()],
                    home.path(),
                )
                .unwrap()
                .output()
                .await
                .unwrap();
            assert!(unix_example.status.success());
            assert_eq!(unix_example.stdout, b"API_KEY=placeholder\n");
        }
    }

    #[cfg(target_os = "linux")]
    if crate::tools::sandbox_backend::detect_projection_backend()
        == crate::tools::SandboxBackendKind::Landlock
    {
        // Landlock splits a writable root containing `.env` fail-closed without
        // bricking everyday repos: `.env.example` stays readable while `.env`
        // cannot be read or modified.
        let writable_with_env = Sandbox::from_spec_with_backend(
            SandboxSpec {
                host_mounts: Vec::new(),
                readable_roots: vec![home.path().to_path_buf()],
                writable_roots: vec![home.path().to_path_buf()],
                read_denylist: SandboxSpec::sensitive_read_denylist_for_home(home.path()),
                network: NetworkPosture::Deny,
            },
            crate::tools::SandboxBackendKind::Landlock,
        );
        let example_out = writable_with_env
            .exec("cat .env.example", home.path())
            .await
            .unwrap();
        if example_out.exit_code == 0 {
            assert_eq!(example_out.stdout, "API_KEY=placeholder\n");
            let env_out = writable_with_env
                .exec("cat .env", home.path())
                .await
                .unwrap();
            assert_ne!(env_out.exit_code, 0);
            assert!(env_out.stdout.is_empty());
        }

        // Read-only roots containing Layer 1/Layer 2 secrets paired with a clean
        // writable workspace enforce secret denial at the kernel boundary while
        // preserving reads of newly created files in the writable workspace.
        let clean_work = TempDir::new().unwrap();
        let landlock_sandbox = Sandbox::from_spec_with_backend(
            SandboxSpec {
                host_mounts: Vec::new(),
                readable_roots: vec![home.path().to_path_buf(), clean_work.path().to_path_buf()],
                writable_roots: vec![clean_work.path().to_path_buf()],
                read_denylist: SandboxSpec::sensitive_read_denylist_for_home(home.path()),
                network: NetworkPosture::Deny,
            },
            crate::tools::SandboxBackendKind::Landlock,
        );
        let example = landlock_sandbox
            .exec_with_timeout_and_capability(
                "cat .env.example",
                home.path(),
                None,
                Some(alan_agent_protocol::ToolCapability::Read),
            )
            .await
            .unwrap();
        if example.exit_code == 0 {
            assert_eq!(example.stdout, "API_KEY=placeholder\n");
            // Listing stays allowed so Layer 2 files remain visible in readdir.
            let listing = landlock_sandbox
                .exec_with_timeout_and_capability(
                    "ls -a",
                    home.path(),
                    None,
                    Some(alan_agent_protocol::ToolCapability::Read),
                )
                .await
                .unwrap();
            assert_eq!(listing.exit_code, 0);
            assert!(listing.stdout.lines().any(|line| line == ".env"));

            // Bare, obfuscated, symlinked, and Layer 1 reads fail at the kernel boundary.
            for cmd in [
                "cat .env",
                "cat ./$(printf '.env')",
                "cat private.key",
                "cat innocent.txt",
                "cat .cargo/$(printf 'credentials.toml')",
                "cat .cargo/$(printf 'credentials.bak')",
                "cat $(printf '.ssh/id_ed25519')",
            ] {
                let res = landlock_sandbox
                    .exec_with_timeout_and_capability(
                        cmd,
                        home.path(),
                        None,
                        Some(alan_agent_protocol::ToolCapability::Read),
                    )
                    .await
                    .unwrap();
                assert_ne!(res.exit_code, 0, "expected Landlock denial for `{cmd}`");
                assert!(
                    res.stdout.is_empty(),
                    "unexpected stdout leak for `{cmd}`: {:?}",
                    res.stdout
                );
            }

            // Safe files under .cargo remain readable, and newly created files in
            // clean_work remain immediately readable (including O_RDWR).
            let cargo_cfg = landlock_sandbox
                .exec_with_timeout_and_capability(
                    "cat .cargo/config.toml",
                    home.path(),
                    None,
                    Some(alan_agent_protocol::ToolCapability::Read),
                )
                .await
                .unwrap();
            assert_eq!(cargo_cfg.exit_code, 0);
            assert_eq!(cargo_cfg.stdout, "ok = true\n");
            let work_roundtrip = landlock_sandbox
                .exec(
                    "echo hello > output.txt && cat output.txt",
                    clean_work.path(),
                )
                .await
                .unwrap();
            assert_eq!(work_roundtrip.exit_code, 0);
            assert_eq!(work_roundtrip.stdout, "hello\n");
        }
    }

    #[cfg(target_os = "linux")]
    if crate::tools::sandbox_backend::detect_backend()
        == crate::tools::SandboxBackendKind::LinuxReifiedNamespace
    {
        let reified_sandbox = Sandbox::from_spec_with_backend(
            SandboxSpec {
                host_mounts: vec![crate::tools::SandboxHostMount {
                    namespace_path: home.path().to_path_buf(),
                    host_path: home.path().to_path_buf(),
                    access: crate::tools::ReifiedMountAccess::ReadWrite,
                }],
                readable_roots: vec![home.path().to_path_buf()],
                writable_roots: vec![home.path().to_path_buf()],
                read_denylist: SandboxSpec::sensitive_read_denylist_for_home(home.path()),
                network: NetworkPosture::Deny,
            },
            crate::tools::SandboxBackendKind::LinuxReifiedNamespace,
        );
        let example = reified_sandbox
            .exec("cat .env.example", home.path())
            .await
            .unwrap();
        assert_eq!(example.exit_code, 0);
        assert_eq!(example.stdout, "API_KEY=placeholder\n");
        // Newly created non-secret files right beside .env stay readable and writable.
        let roundtrip = reified_sandbox
            .exec("echo hello > output.txt && cat output.txt", home.path())
            .await
            .unwrap();
        assert_eq!(roundtrip.exit_code, 0);
        assert_eq!(roundtrip.stdout, "hello\n");
        let listing = reified_sandbox.exec("ls -a", home.path()).await.unwrap();
        assert_eq!(listing.exit_code, 0);
        assert!(listing.stdout.lines().any(|line| line == ".env"));
        for cmd in [
            "cat .env",
            "cat ./$(printf '.env')",
            "cat private.key",
            "cat innocent.txt",
            "cat .cargo/credentials.toml",
            "cat .ssh/id_ed25519",
        ] {
            let res = reified_sandbox.exec(cmd, home.path()).await.unwrap();
            assert_ne!(
                res.exit_code, 0,
                "expected LinuxReifiedNamespace denial for `{cmd}`"
            );
            assert!(
                res.stdout.is_empty(),
                "unexpected stdout leak for `{cmd}`: {:?}",
                res.stdout
            );
        }
    }
}
