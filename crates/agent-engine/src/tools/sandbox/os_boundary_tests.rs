use super::super::*;
use tempfile::TempDir;

#[tokio::test]
async fn test_landlock_relaxes_static_shape_parser_while_preserving_protected_guards() {
    let temp = TempDir::new().unwrap();
    let sandbox = Sandbox::with_backend(
        temp.path().to_path_buf(),
        crate::tools::SandboxBackendKind::Landlock,
    );
    sandbox
        .validate_command_paths(
            "python -c 'print(1)'",
            temp.path(),
            sandbox.path_check_mode(),
            Some(alan_agent_protocol::ToolCapability::Write),
        )
        .unwrap();
    let protected = sandbox
        .exec_with_timeout_and_capability(
            "bash -lc 'echo x > .git/config'",
            temp.path(),
            None,
            Some(alan_agent_protocol::ToolCapability::Write),
        )
        .await
        .unwrap_err();
    assert!(protected.to_string().contains("landlock"));
    assert!(protected.to_string().contains("protected subpath"));

    let fallback = Sandbox::with_backend(
        temp.path().to_path_buf(),
        crate::tools::SandboxBackendKind::HostMountPathGuard,
    );
    let fallback_err = fallback
        .exec_with_timeout_and_capability(
            "python -c 'open(\".git/config\",\"w\").write(\"x\")'",
            temp.path(),
            None,
            Some(alan_agent_protocol::ToolCapability::Write),
        )
        .await
        .unwrap_err();
    assert!(fallback_err.to_string().contains("host_mount_path_guard"));
}

#[tokio::test]
async fn test_os_backend_and_explicit_trust_allow_shell_expansions_and_attribute_real_backend() {
    let temp = TempDir::new().unwrap();
    std::fs::write(temp.path().join("alpha.rs"), "fn a() {}\n").unwrap();
    let path_guard = Sandbox::with_backend(
        temp.path().to_path_buf(),
        crate::tools::SandboxBackendKind::HostMountPathGuard,
    );
    for cmd in [
        "cat $HOME/.ssh/id_rsa",
        "ls $HOME",
        "cat $(echo /etc/passwd)",
        "echo `pwd`",
        "echo *.rs",
        "echo {a,b}",
    ] {
        let result = path_guard
            .exec_with_timeout_and_capability(
                cmd,
                temp.path(),
                None,
                Some(alan_agent_protocol::ToolCapability::Read),
            )
            .await;
        assert!(result.is_err(), "path_guard fallback must reject: {cmd}");
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("host_mount_path_guard"), "{cmd}: {msg}");
        assert!(msg.contains("expansion"), "{cmd}: {msg}");
    }

    let trusted = path_guard.with_explicit_trust(true);
    let glob_out = trusted
        .exec_with_timeout_and_capability(
            "VAR=ok; echo \"$VAR\" $(printf cmd) `printf bt` *.rs {a,b}",
            temp.path(),
            None,
            Some(alan_agent_protocol::ToolCapability::Read),
        )
        .await
        .unwrap();
    assert_eq!(glob_out.exit_code, 0, "{}", glob_out.stderr);
    // `/bin/sh` is bash on macOS (expands `{a,b}`) and POSIX dash on Ubuntu (prints literal `{a,b}`).
    assert!(
        matches!(
            glob_out.stdout.trim(),
            "ok cmd bt alpha.rs a b" | "ok cmd bt alpha.rs {a,b}"
        ),
        "unexpected stdout: {}",
        glob_out.stdout.trim()
    );

    let seatbelt = Sandbox::with_backend(
        temp.path().to_path_buf(),
        crate::tools::SandboxBackendKind::Seatbelt,
    );
    let err = seatbelt
        .exec_with_timeout_and_capability(
            "bash -lc 'echo x > .git/config'",
            temp.path(),
            None,
            Some(alan_agent_protocol::ToolCapability::Write),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("Sandbox backend seatbelt"), "{err}");
    assert!(!err.contains("host_mount_path_guard"), "{err}");
    assert!(err.contains("protected subpath .git"), "{err}");

    if cfg!(target_os = "macos") {
        let out = seatbelt
            .exec_with_timeout_and_capability(
                "VAR=ok; echo \"$VAR\" $(printf cmd) `printf bt` *.rs {a,b}",
                temp.path(),
                None,
                Some(alan_agent_protocol::ToolCapability::Read),
            )
            .await
            .unwrap();
        assert_eq!(out.exit_code, 0, "{}", out.stderr);
        assert_eq!(out.stdout.trim(), "ok cmd bt alpha.rs a b");
    }
}

#[tokio::test]
async fn test_os_backend_still_blocks_out_of_host_mount_reads() {
    let temp = TempDir::new().unwrap();
    let sandbox = Sandbox::with_backend(
        temp.path().to_path_buf(),
        crate::tools::SandboxBackendKind::Seatbelt,
    );
    for cmd in [
        "cat ~/.ssh/id_rsa",
        "cat /etc/passwd",
        "bash -c 'cat /etc/passwd'",
    ] {
        let result = sandbox
            .exec_with_timeout_and_capability(
                cmd,
                temp.path(),
                None,
                Some(alan_agent_protocol::ToolCapability::Read),
            )
            .await;
        assert!(result.is_err(), "out-of-host_mount read not blocked: {cmd}");
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("outside host_mount"),
            "wrong rejection for: {cmd}"
        );
    }
}

#[tokio::test]
async fn test_os_backend_unwraps_transparent_wrappers_for_protected_and_reads() {
    let temp = TempDir::new().unwrap();
    let sandbox = Sandbox::with_backend(
        temp.path().to_path_buf(),
        crate::tools::SandboxBackendKind::Seatbelt,
    );

    let protected = sandbox
        .exec_with_timeout_and_capability(
            "env bash -c 'echo x > .git/config'",
            temp.path(),
            None,
            Some(alan_agent_protocol::ToolCapability::Write),
        )
        .await;
    assert!(protected.is_err(), "wrapper-hidden .git write not blocked");
    assert!(
        protected
            .unwrap_err()
            .to_string()
            .contains("protected subpath"),
        "wrong rejection for wrapper-hidden .git write"
    );

    let read = sandbox
        .exec_with_timeout_and_capability(
            "command bash -c 'cat ~/.ssh/id_rsa'",
            temp.path(),
            None,
            Some(alan_agent_protocol::ToolCapability::Read),
        )
        .await;
    assert!(
        read.is_err(),
        "wrapper-hidden out-of-host_mount read not blocked"
    );
    assert!(
        read.unwrap_err().to_string().contains("outside host_mount"),
        "wrong rejection for wrapper-hidden read"
    );
}

#[tokio::test]
async fn confined_trusted_retains_os_sandbox_and_never_silently_elevates_network() {
    let temp = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    let outside_file = outside.path().join("outside.txt");

    // HostMountPathGuard refuses implicit Network elevation in ConfinedTrusted.
    let guard_trusted = Sandbox::with_backend(
        temp.path().to_path_buf(),
        crate::tools::SandboxBackendKind::HostMountPathGuard,
    )
    .with_trust_posture(crate::policy::TrustPosture::ConfinedTrusted);
    let net_err = guard_trusted
        .exec_with_timeout_and_capability(
            "curl https://example.com",
            temp.path(),
            None,
            Some(alan_agent_protocol::ToolCapability::Network),
        )
        .await
        .unwrap_err();
    assert!(
        net_err.to_string().contains("network access is confined"),
        "unexpected error: {net_err}"
    );

    if cfg!(target_os = "macos") {
        let seatbelt_trusted = Sandbox::with_backend(
            temp.path().to_path_buf(),
            crate::tools::SandboxBackendKind::Seatbelt,
        )
        .with_trust_posture(crate::policy::TrustPosture::ConfinedTrusted);
        // Out-of-mount writes stay blocked by protected checks / OS sandbox.
        let escaped_write = seatbelt_trusted
            .exec_with_timeout_and_capability(
                &format!("touch {}", outside_file.display()),
                temp.path(),
                None,
                Some(alan_agent_protocol::ToolCapability::Write),
            )
            .await;
        assert!(escaped_write.is_err() || !outside_file.exists());
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn seatbelt_confined_trusted_denies_a_reachable_loopback_connection() {
    let temp = TempDir::new().unwrap();
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let probe = format!(
        r#"/usr/bin/python3 -I -S -c 'import errno, socket
try:
    with socket.create_connection(("127.0.0.1", {port}), 2):
        print("connected")
except PermissionError as error:
    print(errno.errorcode[error.errno])
    raise SystemExit(23)'"#
    );
    let sandbox = Sandbox::with_backend(
        temp.path().to_owned(),
        crate::tools::SandboxBackendKind::Seatbelt,
    );
    let network = Some(alan_agent_protocol::ToolCapability::Network);
    let timeout = Some(std::time::Duration::from_secs(10));
    let control = sandbox
        .exec_with_timeout_and_capability(&probe, temp.path(), timeout, network)
        .await
        .unwrap();
    assert_eq!(control.exit_code, 0, "{}", control.stderr);
    assert_eq!(control.stdout.trim(), "connected");
    listener.accept().unwrap();

    let denied = sandbox
        .with_trust_posture(crate::policy::TrustPosture::ConfinedTrusted)
        .exec_with_timeout_and_capability(&probe, temp.path(), timeout, network)
        .await
        .unwrap();
    assert_eq!(denied.isolation.actual, "seatbelt");
    assert_eq!(denied.exit_code, 23, "{}", denied.stderr);
    assert!(matches!(denied.stdout.trim(), "EPERM" | "EACCES"));
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn seatbelt_system_executables_do_not_grant_access_as_operands() {
    let temp = TempDir::new().unwrap();
    let sandbox = Sandbox::with_backend(
        temp.path().to_owned(),
        crate::tools::SandboxBackendKind::Seatbelt,
    );
    for command in [
        "/usr/bin/git status",
        "env LANG=C /usr/bin/python3 -c 'print(1)'",
    ] {
        sandbox
            .validate_command_paths(command, temp.path(), PathCheckMode::ProtectedOnly, None)
            .unwrap();
        assert!(
            sandbox
                .validate_command_paths(command, temp.path(), PathCheckMode::Full, None)
                .is_err()
        );
    }
    for command in [
        "cat /usr/bin/git",
        "/usr/bin/python3 -c 'print(1)' /usr/bin/python3",
        "printf x > /usr/bin/git",
        "/usr/bin/git status > .git/config",
        "/usr/bin/git status < /usr/bin/python3",
        "/usr/bin/unsupported",
    ] {
        let error = sandbox
            .validate_command_paths(command, temp.path(), PathCheckMode::ProtectedOnly, None)
            .unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("outside host_mount") || message.contains("protected subpath"),
            "{command}: {message}"
        );
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn seatbelt_preserves_git_directory_identity() {
    use std::os::unix::fs::MetadataExt;
    let project = TempDir::new().unwrap();
    let sandbox = Sandbox::with_backend(
        project.path().to_owned(),
        crate::tools::SandboxBackendKind::Seatbelt,
    );
    // Empty directories distinguish the sandbox decision from ENOTEMPTY.
    for name in [
        "ordinary",
        ".git",
        ".git/modules/lib",
        ".git/worktrees/other",
    ] {
        let dir = project.path().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let identity = dir.metadata().unwrap().ino();
        let output = sandbox
            .build_confined_program_command(
                std::path::Path::new("/bin/rmdir"),
                &[name.to_owned()],
                project.path(),
                false,
            )
            .unwrap()
            .env("LC_ALL", "C")
            .output()
            .await
            .unwrap();
        if name == "ordinary" {
            assert!(output.status.success(), "{output:?}");
            assert!(!dir.exists());
        } else {
            assert!(!output.status.success(), "{name}");
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("Operation not permitted"),
                "{output:?}"
            );
            assert_eq!(dir.metadata().unwrap().ino(), identity);
        }
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn seatbelt_supports_detached_git_init_and_ordinary_project_commits() {
    let project = TempDir::new().unwrap();
    let sandbox = Sandbox::with_backend(
        project.path().to_owned(),
        crate::tools::SandboxBackendKind::Seatbelt,
    );
    // The package fetcher initializes a private, detached Git directory.
    let git = "GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null /usr/bin/git";
    let init = sandbox
        .exec(
            &format!("{git} --git-dir=store --work-tree=. init --quiet --template="),
            project.path(),
        )
        .await
        .unwrap();
    assert_eq!(init.exit_code, 0, "{}", init.stderr);
    assert!(project.path().join("store/HEAD").is_file());

    // A normal checkout already owns its protected config and hooks.
    let repo = project.path().join("checkout");
    let setup = std::process::Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["init", "--quiet", "--template="])
        .arg(&repo)
        .output()
        .unwrap();
    assert!(setup.status.success(), "{setup:?}");
    let config = std::fs::read(repo.join(".git/config")).unwrap();
    let commit = sandbox
        .exec(
            &format!("printf test > demo && {git} add demo && {git} -c user.name=Fixture -c user.email=fixture@example.invalid commit --no-gpg-sign -qm initial && {git} status --porcelain && {git} show HEAD:demo"),
            &repo,
        )
        .await
        .unwrap();
    assert_eq!(commit.exit_code, 0, "{}", commit.stderr);
    assert_eq!(commit.stdout, "test");
    assert_eq!(std::fs::read(repo.join(".git/config")).unwrap(), config);
}

#[tokio::test]
async fn host_account_trusted_runs_unsandboxed_shell_while_preserving_explicit_file_handle_bounds()
{
    let mounted = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    let outside_file = outside.path().join("outside_secret.txt");
    std::fs::write(&outside_file, "host-secret").unwrap();

    let sandbox = Sandbox::new(mounted.path().to_path_buf())
        .with_trust_posture(crate::policy::TrustPosture::HostAccountTrusted);

    // Unsandboxed shell executes from host-account authority without Seatbelt/path-guard.
    let res = sandbox
        .exec_with_timeout_and_capability(
            &format!("cat {}", outside_file.display()),
            mounted.path(),
            None,
            Some(alan_agent_protocol::ToolCapability::Read),
        )
        .await
        .unwrap();
    assert_eq!(res.exit_code, 0, "{}", res.stderr);
    assert_eq!(res.stdout, "host-secret");

    // Explicit file-tool / Host-Mount handle bounds remain enforced (no fabricated `/` mount).
    let file_err = sandbox.read(&outside_file).await.unwrap_err();
    assert!(
        file_err.to_string().contains("outside host_mount roots"),
        "unexpected file bound error: {file_err}"
    );
}

#[tokio::test]
async fn protected_only_allows_inline_interpreter_code_slash_literals_without_weakening_guard() {
    let temp = TempDir::new().unwrap();
    let mounted_file = temp.path().join("sample.txt");
    std::fs::write(&mounted_file, "hello /a/b\n").unwrap();

    // Seatbelt / ProtectedOnly must not reject `/a` inside inline code or regex patterns.
    let seatbelt = Sandbox::with_backend(
        temp.path().to_path_buf(),
        crate::tools::SandboxBackendKind::Seatbelt,
    );
    seatbelt
        .validate_command_paths(
            "python3 -c 'html = \"<a href=\\\"/a\\\">x</a>\"; print(html)'",
            temp.path(),
            crate::tools::sandbox::PathCheckMode::ProtectedOnly,
            Some(alan_agent_protocol::ToolCapability::Read),
        )
        .unwrap();
    seatbelt
        .validate_command_paths(
            "node -e 'console.log(\"/a/b\")'",
            temp.path(),
            crate::tools::sandbox::PathCheckMode::ProtectedOnly,
            Some(alan_agent_protocol::ToolCapability::Read),
        )
        .unwrap();
    seatbelt
        .validate_command_paths(
            "grep -E '/a/b' sample.txt",
            temp.path(),
            crate::tools::sandbox::PathCheckMode::ProtectedOnly,
            Some(alan_agent_protocol::ToolCapability::Read),
        )
        .unwrap();

    // Additional path operand outside host_mount after inline code must STILL be rejected!
    let extra_arg = seatbelt.validate_command_paths(
        "python3 -c 'print(1)' /etc/passwd",
        temp.path(),
        crate::tools::sandbox::PathCheckMode::ProtectedOnly,
        Some(alan_agent_protocol::ToolCapability::Read),
    );
    assert!(
        extra_arg.is_err(),
        "extra path operand after python3 -c must still be blocked: {extra_arg:?}"
    );

    // HostMountPathGuard (Full) must keep rejecting opaque inline scripts & literals.
    let guard = Sandbox::with_backend(
        temp.path().to_path_buf(),
        crate::tools::SandboxBackendKind::HostMountPathGuard,
    );
    let full_err = guard
        .exec_with_timeout_and_capability(
            "python3 -c 'print(\"/a\")'",
            temp.path(),
            None,
            Some(alan_agent_protocol::ToolCapability::Read),
        )
        .await;
    assert!(full_err.is_err());

    if cfg!(target_os = "macos") {
        let out = seatbelt
            .exec_with_timeout_and_capability(
                "python3 -c 'print(\"<a href=/a>ok</a>\")'",
                temp.path(),
                None,
                Some(alan_agent_protocol::ToolCapability::Read),
            )
            .await
            .unwrap();
        assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
        assert_eq!(out.stdout.trim(), "<a href=/a>ok</a>");
    }
}
