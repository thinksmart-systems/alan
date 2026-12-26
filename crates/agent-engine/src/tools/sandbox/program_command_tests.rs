use super::super::SandboxSpec;
use super::*;
use crate::policy::TrustPosture;
use tempfile::TempDir;

fn configured_gh_config_dir(command: &tokio::process::Command) -> Option<OsString> {
    command
        .as_std()
        .get_envs()
        .find_map(|(k, v)| (k == "GH_CONFIG_DIR").then(|| v.map(OsStr::to_os_string)))
        .flatten()
}

fn sandbox_for_home(root: &Path, home: &Path) -> Sandbox {
    Sandbox::from_spec(SandboxSpec {
        host_mounts: Vec::new(),
        readable_roots: vec![root.to_path_buf()],
        writable_roots: vec![root.to_path_buf()],
        read_denylist: SandboxSpec::sensitive_read_denylist_for_home(home),
        network: super::super::NetworkPosture::Deny,
    })
}

#[test]
fn gh_config_dir_overridden_only_when_os_sandbox_active_and_token_present() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let tmp = temp.path().join("tmp");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&tmp).unwrap();
    let sandbox = sandbox_for_home(temp.path(), &home);
    let args = [OsString::from("-v")];

    for (backend, gh_tok, github_tok) in [
        (SandboxBackendKind::Seatbelt, Some("ghp_123"), None),
        (SandboxBackendKind::Landlock, None, Some("ghs_456")),
    ] {
        let mut cmd = sandbox
            .build_confined_argv(Path::new("gh"), &args, temp.path(), true, backend)
            .unwrap();
        sandbox.apply_gh_config_dir_override_with_env(
            &mut cmd,
            temp.path(),
            backend,
            GhEnvContext {
                gh_token: gh_tok.map(OsStr::new),
                github_token: github_tok.map(OsStr::new),
                gh_config_dir: None,
                tmpdir: Some(tmp.as_os_str()),
                home_dir: Some(&home),
            },
        );
        assert_eq!(
            configured_gh_config_dir(&cmd),
            Some(tmp.join("alan-sandbox-gh-config-empty").into_os_string())
        );
    }

    // Absent or empty tokens must leave GH_CONFIG_DIR unset so sandbox EPERM triggers.
    for (gh_tok, github_tok) in [(None, None), (Some(""), Some(""))] {
        let mut cmd = sandbox
            .build_confined_argv(
                Path::new("gh"),
                &args,
                temp.path(),
                true,
                SandboxBackendKind::Seatbelt,
            )
            .unwrap();
        sandbox.apply_gh_config_dir_override_with_env(
            &mut cmd,
            temp.path(),
            SandboxBackendKind::Seatbelt,
            GhEnvContext {
                gh_token: gh_tok.map(OsStr::new),
                github_token: github_tok.map(OsStr::new),
                gh_config_dir: None,
                tmpdir: Some(tmp.as_os_str()),
                home_dir: Some(&home),
            },
        );
        assert_eq!(configured_gh_config_dir(&cmd), None);
    }

    // HostMountPathGuard and HostAccountTrusted must never inject GH_CONFIG_DIR.
    let mut guard_cmd = tokio::process::Command::new("gh");
    sandbox.apply_gh_config_dir_override_with_env(
        &mut guard_cmd,
        temp.path(),
        SandboxBackendKind::HostMountPathGuard,
        GhEnvContext {
            gh_token: Some(OsStr::new("ghp_123")),
            github_token: None,
            gh_config_dir: None,
            tmpdir: Some(tmp.as_os_str()),
            home_dir: Some(&home),
        },
    );
    assert_eq!(configured_gh_config_dir(&guard_cmd), None);

    let unsandboxed = sandbox
        .clone()
        .with_trust_posture(TrustPosture::HostAccountTrusted);
    let mut unsandboxed_cmd = tokio::process::Command::new("gh");
    unsandboxed.apply_gh_config_dir_override_with_env(
        &mut unsandboxed_cmd,
        temp.path(),
        SandboxBackendKind::Seatbelt,
        GhEnvContext {
            gh_token: Some(OsStr::new("ghp_123")),
            github_token: None,
            gh_config_dir: None,
            tmpdir: Some(tmp.as_os_str()),
            home_dir: Some(&home),
        },
    );
    assert_eq!(configured_gh_config_dir(&unsandboxed_cmd), None);
}

#[test]
fn gh_config_dir_override_respects_custom_non_denied_dir_and_overrides_denied_dir() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let tmp = temp.path().join("tmp");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&tmp).unwrap();
    let sandbox = sandbox_for_home(temp.path(), &home);

    // Explicit non-denied GH_CONFIG_DIR is preserved.
    let custom_dir = temp.path().join("custom-gh");
    let mut preserve_cmd = tokio::process::Command::new("gh");
    sandbox.apply_gh_config_dir_override_with_env(
        &mut preserve_cmd,
        temp.path(),
        SandboxBackendKind::Seatbelt,
        GhEnvContext {
            gh_token: Some(OsStr::new("ghp_123")),
            github_token: None,
            gh_config_dir: Some(custom_dir.as_os_str()),
            tmpdir: Some(tmp.as_os_str()),
            home_dir: Some(&home),
        },
    );
    assert_eq!(configured_gh_config_dir(&preserve_cmd), None);

    // Explicit GH_CONFIG_DIR inside read_denylist is overridden.
    let denied_dir = home.join(".config/gh/extra");
    let mut override_cmd = tokio::process::Command::new("gh");
    sandbox.apply_gh_config_dir_override_with_env(
        &mut override_cmd,
        temp.path(),
        SandboxBackendKind::Seatbelt,
        GhEnvContext {
            gh_token: Some(OsStr::new("ghp_123")),
            github_token: None,
            gh_config_dir: Some(denied_dir.as_os_str()),
            tmpdir: Some(tmp.as_os_str()),
            home_dir: Some(&home),
        },
    );
    assert_eq!(
        configured_gh_config_dir(&override_cmd),
        Some(tmp.join("alan-sandbox-gh-config-empty").into_os_string())
    );

    // If ~/.config/gh is explicitly mounted (removed from read_denylist), do not override.
    let mounted_gh = home.join(".config/gh");
    let mounted_sandbox = Sandbox::from_spec(SandboxSpec {
        host_mounts: Vec::new(),
        readable_roots: vec![temp.path().to_path_buf(), mounted_gh],
        writable_roots: vec![temp.path().to_path_buf()],
        read_denylist: SandboxSpec::sensitive_read_denylist_for_home(&home),
        network: super::super::NetworkPosture::Deny,
    });
    let mut mounted_cmd = tokio::process::Command::new("gh");
    mounted_sandbox.apply_gh_config_dir_override_with_env(
        &mut mounted_cmd,
        temp.path(),
        SandboxBackendKind::Seatbelt,
        GhEnvContext {
            gh_token: Some(OsStr::new("ghp_123")),
            github_token: None,
            gh_config_dir: None,
            tmpdir: Some(tmp.as_os_str()),
            home_dir: Some(&home),
        },
    );
    assert_eq!(configured_gh_config_dir(&mounted_cmd), None);

    // Existing default leaf falls back to a nonexistent candidate.
    std::fs::create_dir_all(tmp.join("alan-sandbox-gh-config-empty")).unwrap();
    let mut fallback_cmd = tokio::process::Command::new("gh");
    sandbox.apply_gh_config_dir_override_with_env(
        &mut fallback_cmd,
        temp.path(),
        SandboxBackendKind::Seatbelt,
        GhEnvContext {
            gh_token: Some(OsStr::new("ghp_123")),
            github_token: None,
            gh_config_dir: None,
            tmpdir: Some(tmp.as_os_str()),
            home_dir: Some(&home),
        },
    );
    let chosen = PathBuf::from(configured_gh_config_dir(&fallback_cmd).unwrap());
    assert!(!chosen.exists());
}

fn configured_env_var(
    cmd: &tokio::process::Command,
    key: &str,
) -> Option<Option<std::ffi::OsString>> {
    cmd.as_std()
        .get_envs()
        .find(|(k, _)| *k == OsStr::new(key))
        .map(|(_, v)| v.map(std::ffi::OsStr::to_os_string))
}

#[test]
fn sanitize_cargo_target_dir_pins_in_mount_targets_for_out_of_mount_or_cargo_workspaces() {
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let in_mount_target = project.path().join("custom-target");
    let outside_target = outside.path().join("shared-target");

    let sandbox = Sandbox::from_spec(SandboxSpec {
        host_mounts: Vec::new(),
        readable_roots: vec![project.path().to_path_buf()],
        writable_roots: vec![project.path().to_path_buf()],
        read_denylist: Vec::new(),
        network: super::super::NetworkPosture::Deny,
    });

    // 1. Out-of-mount absolute CARGO_TARGET_DIR under Seatbelt with writable cwd -> pinned to cwd/target.
    let mut cmd = tokio::process::Command::new("cargo");
    sandbox.sanitize_cargo_target_dir_with_env(
        &mut cmd,
        project.path(),
        SandboxBackendKind::Seatbelt,
        Some(outside_target.as_os_str()),
    );
    assert_eq!(
        configured_env_var(&cmd, "CARGO_TARGET_DIR"),
        Some(Some(project.path().join("target").into_os_string())),
        "expected CARGO_TARGET_DIR to be pinned to cwd/target when cwd is writable"
    );

    // 2. Out-of-mount relative CARGO_TARGET_DIR under Landlock -> pinned to cwd/target.
    let mut rel_cmd = tokio::process::Command::new("cargo");
    sandbox.sanitize_cargo_target_dir_with_env(
        &mut rel_cmd,
        project.path(),
        SandboxBackendKind::Landlock,
        Some(OsStr::new("../escaped-target")),
    );
    assert_eq!(
        configured_env_var(&rel_cmd, "CARGO_TARGET_DIR"),
        Some(Some(project.path().join("target").into_os_string())),
        "expected relative out-of-mount CARGO_TARGET_DIR to be pinned to cwd/target"
    );

    // 3. In-mount writable CARGO_TARGET_DIR -> preserved (no override).
    let mut inside_cmd = tokio::process::Command::new("cargo");
    sandbox.sanitize_cargo_target_dir_with_env(
        &mut inside_cmd,
        project.path(),
        SandboxBackendKind::Seatbelt,
        Some(in_mount_target.as_os_str()),
    );
    assert_eq!(
        configured_env_var(&inside_cmd, "CARGO_TARGET_DIR"),
        None,
        "in-mount writable CARGO_TARGET_DIR must be left untouched"
    );

    // 4. Out-of-mount CARGO_TARGET_DIR when cwd is read-only -> redirected to writable_root/target.
    let ro_dir = tempfile::tempdir().unwrap();
    let mut ro_cmd = tokio::process::Command::new("cargo");
    sandbox.sanitize_cargo_target_dir_with_env(
        &mut ro_cmd,
        ro_dir.path(),
        SandboxBackendKind::Seatbelt,
        Some(outside_target.as_os_str()),
    );
    assert_eq!(
        configured_env_var(&ro_cmd, "CARGO_TARGET_DIR"),
        Some(Some(project.path().join("target").into_os_string())),
        "expected fallback to writable_root/target when cwd is read-only"
    );

    // 5. Unset CARGO_TARGET_DIR outside a Cargo workspace -> untouched.
    let mut non_cargo_cmd = tokio::process::Command::new("cargo");
    sandbox.sanitize_cargo_target_dir_with_env(
        &mut non_cargo_cmd,
        project.path(),
        SandboxBackendKind::Seatbelt,
        None,
    );
    assert_eq!(
        configured_env_var(&non_cargo_cmd, "CARGO_TARGET_DIR"),
        None,
        "unset CARGO_TARGET_DIR outside a Cargo workspace must be left untouched"
    );

    // 6. Unset CARGO_TARGET_DIR in a Cargo workspace (at cwd or ancestor in mounted roots)
    //    -> explicitly pinned to cwd/target when cwd is writable.
    std::fs::write(project.path().join("Cargo.toml"), "[workspace]\n").unwrap();
    let member_dir = project.path().join("crates/member");
    std::fs::create_dir_all(&member_dir).unwrap();

    let mut ws_root_cmd = tokio::process::Command::new("cargo");
    sandbox.sanitize_cargo_target_dir_with_env(
        &mut ws_root_cmd,
        project.path(),
        SandboxBackendKind::Seatbelt,
        None,
    );
    assert_eq!(
        configured_env_var(&ws_root_cmd, "CARGO_TARGET_DIR"),
        Some(Some(project.path().join("target").into_os_string())),
        "expected unset CARGO_TARGET_DIR at Cargo workspace root to pin cwd/target"
    );

    let mut ws_member_cmd = tokio::process::Command::new("cargo");
    sandbox.sanitize_cargo_target_dir_with_env(
        &mut ws_member_cmd,
        &member_dir,
        SandboxBackendKind::Landlock,
        None,
    );
    assert_eq!(
        configured_env_var(&ws_member_cmd, "CARGO_TARGET_DIR"),
        Some(Some(member_dir.join("target").into_os_string())),
        "expected unset CARGO_TARGET_DIR in Cargo workspace subdir to pin cwd/target"
    );

    // 7. Unset CARGO_TARGET_DIR in a read-only mounted Cargo workspace -> pinned to writable_root/target.
    let ro_ws = tempfile::tempdir().unwrap();
    std::fs::write(
        ro_ws.path().join("Cargo.toml"),
        "[package]\nname = \"ro\"\n",
    )
    .unwrap();
    let ro_ws_sandbox = Sandbox::from_spec(SandboxSpec {
        host_mounts: Vec::new(),
        readable_roots: vec![ro_ws.path().to_path_buf(), project.path().to_path_buf()],
        writable_roots: vec![project.path().to_path_buf()],
        read_denylist: Vec::new(),
        network: super::super::NetworkPosture::Deny,
    });
    let mut ro_ws_cmd = tokio::process::Command::new("cargo");
    ro_ws_sandbox.sanitize_cargo_target_dir_with_env(
        &mut ro_ws_cmd,
        ro_ws.path(),
        SandboxBackendKind::Seatbelt,
        None,
    );
    assert_eq!(
        configured_env_var(&ro_ws_cmd, "CARGO_TARGET_DIR"),
        Some(Some(project.path().join("target").into_os_string())),
        "expected unset CARGO_TARGET_DIR in read-only Cargo workspace to pin writable_root/target"
    );

    // 8. Cargo.toml only in an unmounted ancestor must not trigger workspace detection.
    let unmounted_parent = tempfile::tempdir().unwrap();
    std::fs::write(unmounted_parent.path().join("Cargo.toml"), "[workspace]\n").unwrap();
    let mounted_child = unmounted_parent.path().join("plain-subdir");
    std::fs::create_dir_all(&mounted_child).unwrap();
    let narrow_sandbox = Sandbox::from_spec(SandboxSpec {
        host_mounts: Vec::new(),
        readable_roots: vec![mounted_child.clone()],
        writable_roots: vec![mounted_child.clone()],
        read_denylist: Vec::new(),
        network: super::super::NetworkPosture::Deny,
    });
    let mut narrow_cmd = tokio::process::Command::new("cargo");
    narrow_sandbox.sanitize_cargo_target_dir_with_env(
        &mut narrow_cmd,
        &mounted_child,
        SandboxBackendKind::Seatbelt,
        None,
    );
    assert_eq!(
        configured_env_var(&narrow_cmd, "CARGO_TARGET_DIR"),
        None,
        "ancestor Cargo.toml outside mounted roots must not trigger pinning"
    );

    // 9. Unsandboxed HostAccountTrusted or HostMountPathGuard -> preserved untouched.
    let mut no_sb_cmd = tokio::process::Command::new("cargo");
    sandbox.sanitize_cargo_target_dir_with_env(
        &mut no_sb_cmd,
        project.path(),
        SandboxBackendKind::HostMountPathGuard,
        Some(outside_target.as_os_str()),
    );
    assert_eq!(configured_env_var(&no_sb_cmd, "CARGO_TARGET_DIR"), None);

    let host_sandbox = Sandbox::from_spec(SandboxSpec {
        host_mounts: Vec::new(),
        readable_roots: vec![project.path().to_path_buf()],
        writable_roots: vec![project.path().to_path_buf()],
        read_denylist: Vec::new(),
        network: super::super::NetworkPosture::Allow,
    })
    .with_trust_posture(crate::policy::TrustPosture::HostAccountTrusted);
    let mut host_cmd = tokio::process::Command::new("cargo");
    host_sandbox.sanitize_cargo_target_dir_with_env(
        &mut host_cmd,
        project.path(),
        SandboxBackendKind::Seatbelt,
        Some(outside_target.as_os_str()),
    );
    assert_eq!(configured_env_var(&host_cmd, "CARGO_TARGET_DIR"), None);
}

#[test]
fn macos_xdg_config_home_redirects_away_from_denied_library_without_weakening_guards() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let sandbox = sandbox_for_home(temp.path(), &home);
    let expected_dot_config = home.join(".config").into_os_string();

    // 1. Seatbelt + unset XDG_CONFIG_HOME -> redirects to ~/.config.
    let mut cmd = tokio::process::Command::new("pnpm");
    sandbox.apply_macos_xdg_config_home_override_with_env(
        &mut cmd,
        temp.path(),
        SandboxBackendKind::Seatbelt,
        None,
        Some(&home),
    );
    assert_eq!(
        configured_env_var(&cmd, "XDG_CONFIG_HOME"),
        Some(Some(expected_dot_config.clone()))
    );
    assert_eq!(configured_gh_config_dir(&cmd), None);

    // 2. Explicit XDG_CONFIG_HOME inside denied ~/Library -> redirected.
    let mut denied_cmd = tokio::process::Command::new("pnpm");
    let denied_xdg = home.join("Library/Preferences");
    sandbox.apply_macos_xdg_config_home_override_with_env(
        &mut denied_cmd,
        temp.path(),
        SandboxBackendKind::Seatbelt,
        Some(denied_xdg.as_os_str()),
        Some(&home),
    );
    assert_eq!(
        configured_env_var(&denied_cmd, "XDG_CONFIG_HOME"),
        Some(Some(expected_dot_config))
    );

    // 3. Explicit non-denied XDG_CONFIG_HOME -> preserved untouched.
    let custom_xdg = temp.path().join("custom-xdg");
    let mut custom_cmd = tokio::process::Command::new("pnpm");
    sandbox.apply_macos_xdg_config_home_override_with_env(
        &mut custom_cmd,
        temp.path(),
        SandboxBackendKind::Seatbelt,
        Some(custom_xdg.as_os_str()),
        Some(&home),
    );
    assert_eq!(configured_env_var(&custom_cmd, "XDG_CONFIG_HOME"), None);

    // 4. Landlock, HostMountPathGuard, and HostAccountTrusted -> never injected.
    for backend in [
        SandboxBackendKind::Landlock,
        SandboxBackendKind::HostMountPathGuard,
    ] {
        let mut non_seatbelt = tokio::process::Command::new("pnpm");
        sandbox.apply_macos_xdg_config_home_override_with_env(
            &mut non_seatbelt,
            temp.path(),
            backend,
            None,
            Some(&home),
        );
        assert_eq!(configured_env_var(&non_seatbelt, "XDG_CONFIG_HOME"), None);
    }
    let trusted = sandbox
        .clone()
        .with_trust_posture(TrustPosture::HostAccountTrusted);
    let mut trusted_cmd = tokio::process::Command::new("pnpm");
    trusted.apply_macos_xdg_config_home_override_with_env(
        &mut trusted_cmd,
        temp.path(),
        SandboxBackendKind::Seatbelt,
        None,
        Some(&home),
    );
    assert_eq!(configured_env_var(&trusted_cmd, "XDG_CONFIG_HOME"), None);
}
