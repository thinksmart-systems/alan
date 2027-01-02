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
fn sanitize_cargo_target_dir_preserves_cargo_workspace_selection_and_authorized_overrides() {
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let outside_target = outside.path().join("shared-target");
    let sandbox = Sandbox::from_spec(SandboxSpec {
        host_mounts: Vec::new(),
        readable_roots: vec![project.path().to_path_buf(), outside.path().to_path_buf()],
        writable_roots: vec![project.path().to_path_buf()],
        read_denylist: Vec::new(),
        network: super::super::NetworkPosture::Deny,
    });
    for backend in [SandboxBackendKind::Seatbelt, SandboxBackendKind::Landlock] {
        for (cwd, target, expected) in [
            (project.path(), None, None),
            (project.path(), Some(OsStr::new("custom")), None),
            (project.path(), Some(project.path().as_os_str()), None),
            (project.path(), Some(outside_target.as_os_str()), Some(None)),
            (project.path(), Some(OsStr::new("../other")), Some(None)),
            (outside.path(), Some(OsStr::new("custom")), Some(None)),
            (outside.path(), None, None),
        ] {
            let mut command = tokio::process::Command::new("cargo");
            sandbox.sanitize_cargo_target_dir_with_env(&mut command, cwd, backend, target);
            assert_eq!(configured_env_var(&command, "CARGO_TARGET_DIR"), expected);
        }
    }

    // Unsandboxed HostAccountTrusted or HostMountPathGuard -> preserved untouched.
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

#[cfg(target_os = "macos")]
#[tokio::test]
async fn seatbelt_cargo_member_uses_workspace_target_and_respects_tool_selection() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let member = root.join("crates/member");
    std::fs::create_dir_all(member.join("src")).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers=['crates/member']\nresolver='3'\n",
    )
    .unwrap();
    std::fs::write(
        member.join("Cargo.toml"),
        "[package]\nname='member'\nversion='0.1.0'\nedition='2024'\n",
    )
    .unwrap();
    std::fs::write(
        member.join("src/lib.rs"),
        "#[test] fn checked() { assert_eq!(2 + 2, 4); }",
    )
    .unwrap();
    let sandbox = Sandbox::with_backend(root.clone(), SandboxBackendKind::Seatbelt);
    let cargo = Path::new(env!("CARGO"));
    let cargo_cmd = |action: &str| {
        let mut command = sandbox
            .build_confined_program_command(
                cargo,
                &[
                    action.into(),
                    "--offline".into(),
                    "--message-format=json".into(),
                ],
                &member,
                false,
            )
            .unwrap();
        command
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", cargo.parent().unwrap().display()),
            )
            .env("HOME", &root)
            .env("CARGO_HOME", root.join("cargo-home"))
            .env_remove("RUSTC_WRAPPER")
            .env_remove("RUSTC_WORKSPACE_WRAPPER");
        command
    };
    let assert_artifact = |output: &std::process::Output, target: &Path| {
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.lines().any(|line| {
                let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else {
                    return false;
                };
                message["reason"] == "compiler-artifact"
                    && message["filenames"][0].as_str().is_some_and(|name| {
                        Path::new(name).starts_with(target) && Path::new(name).is_file()
                    })
            }),
            "{stdout}"
        );
    };
    for action in ["check", "test"] {
        let output = cargo_cmd(action).output().await.unwrap();
        assert!(
            output.status.success(),
            "{action}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        if action == "test" {
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        }
        assert_artifact(&output, &root.join("target"));
        assert!(!member.join("target").exists());
    }
    let custom = root.join("authorized-output");
    let mut command = cargo_cmd("check");
    command.env("CARGO_TARGET_DIR", &custom);
    sandbox.sanitize_cargo_target_dir_with_env(
        &mut command,
        &member,
        SandboxBackendKind::Seatbelt,
        Some(custom.as_os_str()),
    );
    let output = command.output().await.unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_artifact(&output, &custom);

    // An explicitly selected missing wrapper must fail, never fall back to rustc.
    let absent = cargo_cmd("check")
        .env("RUSTC_WRAPPER", root.join("missing/sccache"))
        .output()
        .await
        .unwrap();
    assert!(!absent.status.success());
    assert!(String::from_utf8_lossy(&absent.stderr).contains("sccache"));
    let readonly = Sandbox::from_spec_with_backend(
        SandboxSpec {
            host_mounts: Vec::new(),
            readable_roots: vec![root.clone()],
            writable_roots: vec![],
            read_denylist: Vec::new(),
            network: super::super::NetworkPosture::Deny,
        },
        SandboxBackendKind::Seatbelt,
    );
    assert!(
        readonly
            .exec("cargo check --offline", &member)
            .await
            .unwrap_err()
            .to_string()
            .contains("outside host_mount")
    );
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "requires explicit ALAN_TEST_PNPM and ALAN_TEST_SCCACHE tool paths"]
async fn seatbelt_selected_helpers_use_explicit_offline_inputs() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let sandbox = Sandbox::with_backend(root.clone(), SandboxBackendKind::Seatbelt);
    let store = root.join("store");
    for (name, args) in [
        (
            "ALAN_TEST_PNPM",
            vec![
                "store".into(),
                "path".into(),
                "--store-dir".into(),
                store.display().to_string(),
            ],
        ),
        ("ALAN_TEST_SCCACHE", vec!["--version".into()]),
    ] {
        let tool = std::env::var_os(name).expect("qualification requires both tools");
        let output = sandbox
            .build_confined_program_command(Path::new(&tool), &args, &root, false)
            .unwrap()
            .env_clear()
            .env("HOME", &root)
            .env("PATH", "/usr/bin:/bin")
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let result = String::from_utf8(output.stdout).unwrap();
        if name == "ALAN_TEST_PNPM" {
            assert!(Path::new(result.trim()).starts_with(&store), "{result}");
        } else {
            assert!(result.contains("sccache"), "{result}");
        }
        eprintln!("{name} {}", result.trim());
    }
}
