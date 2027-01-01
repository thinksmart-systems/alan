//! Fail-closed OS confinement launcher for the ephemeral `codemode` TypeScript worker.

use alan_agent_engine::TrustPosture;
#[cfg(target_os = "macos")]
use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;
use tokio::process::{Child, Command};

/// Hidden CLI subcommand that dispatches the `alan` binary into worker stdio mode.
pub const WORKER_SUBCOMMAND_ARG: &str = "__codemode-worker";

/// Flag instructing the worker subprocess to activate in-process Linux Landlock
/// confinement before initializing Tokio or the VM.
pub const WORKER_CONFINED_ARG: &str = "--confined";

/// Worker executable launch target.
#[derive(Debug, Clone)]
pub(crate) struct WorkerLaunch {
    pub(crate) executable: PathBuf,
    pub(crate) extra_args: Vec<String>,
}

impl WorkerLaunch {
    /// Launch the current `alan` executable in hidden `__codemode-worker` mode.
    pub(crate) fn current_exe_default() -> Result<Self, SpawnError> {
        let executable = std::env::current_exe()
            .map_err(|err| SpawnError::LaunchFailed(format!("resolve current_exe: {err}")))?;
        Ok(Self {
            executable,
            extra_args: vec![WORKER_SUBCOMMAND_ARG.to_string()],
        })
    }

    /// Launch a standalone worker binary (such as `alan-codemode-worker` in tests).
    pub(crate) fn custom_executable(executable: PathBuf) -> Self {
        Self::custom_command(executable, Vec::new())
    }

    /// Launch an explicit worker executable with extra leading arguments
    /// (such as `alan __codemode-worker` in end-to-end integration tests).
    pub(crate) fn custom_command(executable: PathBuf, extra_args: Vec<String>) -> Self {
        Self {
            executable,
            extra_args,
        }
    }
}

/// Failure spawning or confining the worker subprocess.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SpawnError {
    SandboxUnavailable(String),
    LaunchFailed(String),
}

/// Spawn the `codemode` worker subprocess under the posture's required OS confinement.
///
/// Under `Governed`, `ConfinedSmart`, and `ConfinedTrusted`, OS confinement is
/// mandatory and fails closed with `SpawnError::SandboxUnavailable` if the
/// platform backend cannot be activated. Under `HostAccountTrusted`, the worker
/// still runs with a cleared environment (`env_clear()`), `/` working directory,
/// zero `ToolSecretResolver`, and only the read-only `aP` stdio pipe.
pub(crate) fn spawn_confined_worker(
    launch: &WorkerLaunch,
    trust_posture: TrustPosture,
) -> Result<Child, SpawnError> {
    let available = platform_confinement_available();
    spawn_confined_worker_with_availability(launch, trust_posture, available)
}

fn platform_confinement_available() -> bool {
    #[cfg(target_os = "macos")]
    {
        Path::new("/usr/bin/sandbox-exec").is_file()
            && alan_agent_engine::tools::codemode_confinement_available()
    }
    #[cfg(target_os = "linux")]
    {
        alan_agent_engine::tools::codemode_confinement_available()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        false
    }
}

fn spawn_confined_worker_with_availability(
    launch: &WorkerLaunch,
    trust_posture: TrustPosture,
    confinement_available: bool,
) -> Result<Child, SpawnError> {
    let mut cmd = match trust_posture {
        TrustPosture::Governed | TrustPosture::ConfinedSmart | TrustPosture::ConfinedTrusted => {
            if !confinement_available {
                return Err(SpawnError::SandboxUnavailable(format!(
                    "codemode worker OS confinement is unavailable under `{}` posture",
                    trust_posture.as_str()
                )));
            }
            build_confined_command(launch)?
        }
        TrustPosture::HostAccountTrusted => build_unconfined_command(launch),
    };

    configure_worker_stdio(&mut cmd);
    cmd.spawn()
        .map_err(|err| SpawnError::LaunchFailed(format!("spawn codemode worker: {err}")))
}

#[cfg(target_os = "macos")]
fn build_confined_command(launch: &WorkerLaunch) -> Result<Command, SpawnError> {
    let sandbox_exec = Path::new("/usr/bin/sandbox-exec");
    if !sandbox_exec.is_file() {
        return Err(SpawnError::SandboxUnavailable(
            "/usr/bin/sandbox-exec is not available on this macOS host".to_string(),
        ));
    }
    let worker_exe =
        std::fs::canonicalize(&launch.executable).unwrap_or_else(|_| launch.executable.clone());
    let profile = alan_agent_engine::tools::codemode_worker_seatbelt_profile(&worker_exe);

    let mut cmd = Command::new(sandbox_exec);
    cmd.arg("-p").arg(profile).arg(&worker_exe);
    cmd.args(&launch.extra_args);
    Ok(cmd)
}

#[cfg(target_os = "linux")]
fn build_confined_command(launch: &WorkerLaunch) -> Result<Command, SpawnError> {
    let mut cmd = Command::new(&launch.executable);
    cmd.args(&launch.extra_args);
    cmd.arg(WORKER_CONFINED_ARG);
    Ok(cmd)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn build_confined_command(_launch: &WorkerLaunch) -> Result<Command, SpawnError> {
    Err(SpawnError::SandboxUnavailable(
        "codemode worker OS confinement is unsupported on this platform".to_string(),
    ))
}

fn build_unconfined_command(launch: &WorkerLaunch) -> Command {
    let mut cmd = Command::new(&launch.executable);
    cmd.args(&launch.extra_args);
    cmd
}

fn configure_worker_stdio(cmd: &mut Command) {
    cmd.env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.current_dir("/");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confined_postures_fail_closed_when_os_confinement_is_unavailable() {
        let launch = WorkerLaunch::custom_executable(PathBuf::from("/nonexistent/worker"));
        for posture in [
            TrustPosture::Governed,
            TrustPosture::ConfinedSmart,
            TrustPosture::ConfinedTrusted,
        ] {
            let err = spawn_confined_worker_with_availability(&launch, posture, false)
                .expect_err("confined posture must refuse unconfined worker launch");
            assert!(
                matches!(err, SpawnError::SandboxUnavailable(_)),
                "posture {posture:?} expected SandboxUnavailable, got {err:?}"
            );
        }
    }
}
