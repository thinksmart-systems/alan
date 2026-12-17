//! App-first per-project `alan host serve` lifecycle manager.
//!
//! Each project opened in Alan.app spawns an isolated `alan host serve` child
//! process using the bundled `alan` binary (`Alan.app/Contents/Resources/bin/alan`
//! or dev/PATH fallback). Closing its stdin pipe triggers graceful checkpoint &
//! shutdown; externally started terminal instances are never owned or stopped.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use nsh_ui_sdk::{AgentChoice, AgentItem};
use serde::Deserialize;

use crate::discovery::{Candidate, HostStatus, MIN_CLIENT_PROTOCOL};

const BOOT_TIMEOUT: Duration = Duration::from_secs(15);
// Session shutdown alone may wait twelve seconds for process exit.
// Allow time for checkpoint and delivery after that before forced cleanup.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LaunchMode {
    #[default]
    Fresh,
    Ephemeral,
}

impl AgentChoice for LaunchMode {
    fn to_wire(&self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::Ephemeral => "ephemeral",
        }
    }

    fn from_wire(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "fresh" | "standard" => Some(Self::Fresh),
            "ephemeral" | "scratch" => Some(Self::Ephemeral),
            _ => None,
        }
    }

    fn agent_items() -> Vec<AgentItem> {
        vec![
            AgentItem::new("fresh", "Standard"),
            AgentItem::new("ephemeral", "Ephemeral"),
        ]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Posture {
    #[default]
    Governed,
    Smart,
    Trusted,
}

impl AgentChoice for Posture {
    fn to_wire(&self) -> &'static str {
        match self {
            Self::Governed => "governed",
            Self::Smart => "smart",
            Self::Trusted => "trusted",
        }
    }

    fn from_wire(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "governed" => Some(Self::Governed),
            "smart" => Some(Self::Smart),
            "trusted" => Some(Self::Trusted),
            _ => None,
        }
    }

    fn agent_items() -> Vec<AgentItem> {
        Self::ALL
            .into_iter()
            .map(|p| AgentItem::new(p.to_wire(), p.label()))
            .collect()
    }
}

impl Posture {
    pub const ALL: [Self; 3] = [Self::Governed, Self::Smart, Self::Trusted];

    pub fn description(self) -> &'static str {
        match self {
            Self::Governed => "Ask before crossing a permission boundary.",
            Self::Smart => "Alan checks actions and asks about risks.",
            Self::Trusted => "Skip approvals within the sandbox.",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Governed => "Ask",
            Self::Smart => "Smart",
            Self::Trusted => "Trusted",
        }
    }

    pub fn cli_flag(self) -> Option<&'static str> {
        match self {
            Self::Governed => None,
            Self::Smart => Some("--smart"),
            Self::Trusted => Some("--trust"),
        }
    }
}

#[derive(Debug, Deserialize)]
struct InstanceReady {
    #[serde(rename = "type")]
    event_type: String,
    boot_id: String,
    pid: u32,
    root_pid: u64,
    runtime_dir: PathBuf,
    socket: PathBuf,
    trust_posture: String,
}

/// Locate the official `alan` binary bundled inside Alan.app (or dev/PATH).
pub fn resolve_alan_bin() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(bundled) = exe
            .parent()
            .and_then(|dir| dir.parent())
            .map(|contents| contents.join("Resources/bin/alan"))
            && is_executable(&bundled)
        {
            return Some(bundled);
        }
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("alan");
            // Guard against matching `Contents/MacOS/Alan` on case-insensitive APFS.
            let same_binary =
                std::fs::canonicalize(&sibling).ok() == std::fs::canonicalize(&exe).ok();
            if !same_binary && is_executable(&sibling) {
                return Some(sibling);
            }
        }
    }
    if let Some(explicit) = std::env::var_os("ALAN_BIN").map(PathBuf::from)
        && is_executable(&explicit)
    {
        return Some(explicit);
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let local_bin = home.join(".local/bin/alan");
        if is_executable(&local_bin) {
            return Some(local_bin);
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join("alan");
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file())
}

fn validate_rollout_id(id: &str) -> Result<()> {
    anyhow::ensure!(
        !id.is_empty()
            && id.len() <= 256
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')),
        "Invalid rollout identifier"
    );
    Ok(())
}

fn independent_args(dir: &Path, posture: Posture, resume: Option<&str>) -> Result<Vec<String>> {
    let mut args = build_host_serve_args(dir, LaunchMode::Fresh, posture);
    args.push("--no-resume-update".into());
    if let Some(id) = resume {
        validate_rollout_id(id)?;
        args.push(format!("--resume={id}"));
    }
    Ok(args)
}

pub(crate) fn build_resume_args(
    project_dir: &Path,
    posture: Posture,
    grants: &[String],
    rollout_id: &str,
) -> Result<Vec<String>> {
    validate_rollout_id(rollout_id)?;
    let mut args =
        build_host_serve_args_with_grants(project_dir, LaunchMode::Fresh, posture, grants);
    args.push(format!("--resume={rollout_id}"));
    Ok(args)
}

pub fn build_host_serve_args(
    project_dir: &Path,
    mode: LaunchMode,
    posture: Posture,
) -> Vec<String> {
    build_host_serve_args_with_grants(project_dir, mode, posture, &[])
}

pub fn build_host_serve_args_with_grants(
    project_dir: &Path,
    mode: LaunchMode,
    posture: Posture,
    grants: &[String],
) -> Vec<String> {
    let mut args = vec![
        "host".to_string(),
        "serve".to_string(),
        "--cwd".to_string(),
        project_dir.display().to_string(),
    ];
    match mode {
        LaunchMode::Fresh => {}
        LaunchMode::Ephemeral => args.push("--ephemeral".to_string()),
    }
    if let Some(flag) = posture.cli_flag() {
        args.push(flag.to_string());
    }
    for grant in grants {
        let trimmed = grant.trim();
        if !trimmed.is_empty() {
            args.push("--grant".to_string());
            args.push(trimmed.to_string());
        }
    }
    args
}

pub fn parse_ready_line(line: &str) -> Result<(Candidate, String, String)> {
    let ready: InstanceReady =
        serde_json::from_str(line.trim()).context("parse instance_ready JSON")?;
    if ready.event_type != "instance_ready" {
        bail!("unexpected startup event type: {}", ready.event_type);
    }
    let candidate = Candidate {
        runtime_dir: ready.runtime_dir,
        status: HostStatus {
            version: 2,
            local_attachment_protocol_version: MIN_CLIENT_PROTOCOL,
            boot_id: ready.boot_id,
            pid: ready.pid,
            readiness: "ready".to_string(),
            socket: ready.socket,
        },
    };
    Ok((
        candidate,
        ready.trust_posture,
        format!("/agent/{}", ready.root_pid),
    ))
}

pub fn project_label(project_dir: &Path) -> String {
    project_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| project_dir.display().to_string())
}

/// One running `alan host serve` child owned by Alan.app.
pub struct ManagedHost {
    pub project_dir: PathBuf,
    pub project_name: String,
    pub candidate: Candidate,
    pub root_agent: String,
    pub posture: String,
    stdin: Option<ChildStdin>,
    child: Child,
}

impl ManagedHost {
    /// Spawn `alan host serve` for `project_dir` and wait for `instance_ready`.
    pub fn spawn(project_dir: &Path, mode: LaunchMode, posture: Posture) -> Result<Self> {
        Self::spawn_with_grants(project_dir, mode, posture, &[])
    }

    /// Spawn `alan host serve` for `project_dir` with explicit `--grant <id>` flags.
    pub fn spawn_with_grants(
        project_dir: &Path,
        mode: LaunchMode,
        posture: Posture,
        grants: &[String],
    ) -> Result<Self> {
        let args = build_host_serve_args_with_grants(project_dir, mode, posture, grants);
        Self::launch(project_dir, args)
    }

    /// Spawn `alan host serve` for `project_dir` resuming an explicit `rollout_id` with grants.
    pub(crate) fn resume_with_grants(
        project_dir: &Path,
        posture: Posture,
        grants: &[String],
        rollout_id: &str,
    ) -> Result<Self> {
        let args = build_resume_args(project_dir, posture, grants, rollout_id)?;
        Self::launch(project_dir, args)
    }

    pub(crate) fn independent(
        project_dir: &Path,
        posture: Posture,
        resume: Option<&str>,
    ) -> Result<Self> {
        let args = independent_args(project_dir, posture, resume)?;
        Self::launch(project_dir, args)
    }

    fn launch(project_dir: &Path, args: Vec<String>) -> Result<Self> {
        let bin = resolve_alan_bin().ok_or_else(|| {
            anyhow!("could not find `alan` binary beside Alan.app, in ALAN_BIN, or on PATH")
        })?;

        let mut child = Command::new(&bin)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("launch `{}` for {}", bin.display(), project_dir.display()))?;

        let stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("host serve stdout missing"))?;
        let stderr = child.stderr.take();

        let (tx, rx) = std::sync::mpsc::channel::<Result<String>>();
        std::thread::Builder::new()
            .name("alan-host-boot".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) => {
                            let err_text = stderr
                                .and_then(|s| std::io::read_to_string(s).ok())
                                .unwrap_or_default();
                            let msg = if err_text.trim().is_empty() {
                                "alan host serve exited before becoming ready".to_string()
                            } else {
                                format!("alan host serve failed: {}", err_text.trim())
                            };
                            let _ = tx.send(Err(anyhow!(msg)));
                            break;
                        }
                        Ok(_) => {
                            if line.contains("\"instance_ready\"") {
                                let _ = tx.send(Ok(line));
                                // Drain remaining stdout so the child never hits SIGPIPE.
                                let _ = std::io::copy(&mut reader, &mut std::io::sink());
                                break;
                            }
                        }
                        Err(err) => {
                            let _ = tx.send(Err(anyhow!("read host serve stdout: {err}")));
                            break;
                        }
                    }
                }
            })
            .ok();

        let line = match rx.recv_timeout(BOOT_TIMEOUT) {
            Ok(Ok(value)) => value,
            Ok(Err(err)) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(err);
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                bail!(
                    "timed out waiting for alan host serve ({}s)",
                    BOOT_TIMEOUT.as_secs()
                );
            }
        };

        let (candidate, posture, root_agent) = match parse_ready_line(&line) {
            Ok(parsed) => parsed,
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(err);
            }
        };

        Ok(Self {
            project_dir: project_dir.to_path_buf(),
            project_name: project_label(project_dir),
            candidate,
            root_agent,
            posture,
            stdin,
            child,
        })
    }

    /// Close stdin EOF so `alan host serve` checkpoints and shuts down cleanly.
    fn shutdown(mut self, deadline: Instant) -> Result<()> {
        await_exit(
            &mut self.child,
            deadline.saturating_duration_since(Instant::now()),
        )
        .with_context(|| format!("Host {}", self.candidate.short_id()))
    }
}

/// Release Finder first. Signal each group together so one slow process
/// does not delay EOF for other instances or multiply the grace period.
/// Returns `(errors, failed_host_boot_ids)`.
pub(crate) fn shutdown_all(
    mut mounts: Vec<ReifiedMount>,
    mut hosts: Vec<ManagedHost>,
) -> (Vec<String>, std::collections::HashSet<String>) {
    let mut failures = Vec::new();
    let mut failed_boots = std::collections::HashSet::new();
    for mount in &mut mounts {
        drop(mount.stdin.take());
    }
    let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
    for mount in mounts {
        if let Err(err) = mount.unmount(deadline) {
            failures.push(format!("{err:#}"));
        }
    }
    for host in &mut hosts {
        drop(host.stdin.take());
    }
    let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
    for host in hosts {
        let boot_id = host.candidate.status.boot_id.clone();
        if let Err(err) = host.shutdown(deadline) {
            failed_boots.insert(boot_id);
            failures.push(format!("{err:#}"));
        }
    }
    (failures, failed_boots)
}

fn await_exit(child: &mut Child, timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
    let reason = loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => bail!("unsuccessful exit ({status})"),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => break "shutdown timed out".to_owned(),
            Err(e) => break format!("could not read exit status ({e})"),
        }
    };
    // A timeout can race a natural exit. Always reap, but never claim a checkpoint.
    if let Err(e) = child.kill()
        && child.try_wait()?.is_none()
    {
        bail!("{reason}, could not stop child ({e})");
    }
    child.wait().context("reap child")?;
    bail!("{reason}")
}

/// One live read-only macOS Finder mount managed via `alan ns reify`.
pub struct ReifiedMount {
    pub mount_dir: PathBuf,
    stdin: Option<ChildStdin>,
    child: Child,
}

impl ReifiedMount {
    pub fn spawn(runtime_dir: &Path, mount_dir: &Path) -> Result<Self> {
        let bin = resolve_alan_bin().ok_or_else(|| {
            anyhow!("could not find `alan` binary beside Alan.app, in ALAN_BIN, or on PATH")
        })?;
        let mut child = Command::new(&bin)
            .args([
                "ns",
                "reify",
                "--runtime-dir",
                &runtime_dir.display().to_string(),
                "--mount-dir",
                &mount_dir.display().to_string(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("mount aP namespace at {}", mount_dir.display()))?;

        let stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("ns reify stdout missing"))?;
        let stderr = child.stderr.take();
        let (tx, rx) = std::sync::mpsc::channel::<Result<PathBuf>>();

        std::thread::Builder::new()
            .name("alan-ns-reify-wait".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) => {
                            let err = stderr
                                .and_then(|s| std::io::read_to_string(s).ok())
                                .unwrap_or_default();
                            let msg = if err.trim().is_empty() {
                                "alan ns reify exited before mounting".to_string()
                            } else {
                                format!("alan ns reify failed: {}", err.trim())
                            };
                            let _ = tx.send(Err(anyhow!(msg)));
                            break;
                        }
                        Ok(_) => {
                            if let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim())
                                && v.get("type").and_then(|t| t.as_str()) == Some("reify_ready")
                            {
                                let mp = v
                                    .get("mount_point")
                                    .and_then(|m| m.as_str())
                                    .map(PathBuf::from)
                                    .unwrap_or_default();
                                let _ = tx.send(Ok(mp));
                                let _ = std::io::copy(&mut reader, &mut std::io::sink());
                                break;
                            }
                        }
                        Err(err) => {
                            let _ = tx.send(Err(anyhow!("read ns reify stdout: {err}")));
                            break;
                        }
                    }
                }
            })
            .ok();

        let mounted_at = match rx.recv_timeout(BOOT_TIMEOUT) {
            Ok(Ok(value)) => value,
            Ok(Err(err)) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(err);
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                bail!("timed out mounting namespace in Finder");
            }
        };
        Ok(Self {
            mount_dir: if mounted_at.as_os_str().is_empty() {
                mount_dir.to_path_buf()
            } else {
                mounted_at
            },
            stdin,
            child,
        })
    }

    fn unmount(mut self, deadline: Instant) -> Result<()> {
        await_exit(
            &mut self.child,
            deadline.saturating_duration_since(Instant::now()),
        )
        .context("Finder mount")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shutdown_distinguishes_clean_exit_error_and_forced_cleanup() {
        let start = |script: &str| {
            Command::new("/bin/sh")
                .args(["-c", script])
                .stdin(Stdio::piped())
                .spawn()
                .expect("fixture child")
        };
        let mut ok = start("cat >/dev/null");
        drop(ok.stdin.take());
        await_exit(&mut ok, Duration::from_secs(3)).expect("clean EOF");
        let mut failed = start("exit 23");
        assert!(
            await_exit(&mut failed, Duration::from_secs(3))
                .unwrap_err()
                .to_string()
                .contains("23")
        );
        let mut stuck = start("exec sleep 60");
        assert!(
            await_exit(&mut stuck, Duration::ZERO)
                .unwrap_err()
                .to_string()
                .contains("timed out")
        );
        assert!(stuck.try_wait().unwrap().is_some());
    }

    #[test]
    fn new_instance_keeps_the_chosen_folder_without_resuming_or_replacing_the_pointer() {
        let folder = Path::new("/projects/Selected folder");
        assert_eq!(
            independent_args(folder, Posture::Smart, None).expect("fresh instance"),
            [
                "host",
                "serve",
                "--cwd",
                "/projects/Selected folder",
                "--smart",
                "--no-resume-update"
            ]
        );
    }

    #[test]
    fn build_resume_args_includes_grants_and_validates_rollout_id() {
        let folder = Path::new("/projects/demo");
        let grants = vec!["grant-a".to_string()];
        let args = build_resume_args(folder, Posture::Smart, &grants, "rollout-42")
            .expect("valid resume args");
        assert_eq!(
            args,
            [
                "host",
                "serve",
                "--cwd",
                "/projects/demo",
                "--smart",
                "--grant",
                "grant-a",
                "--resume=rollout-42"
            ]
        );
        assert!(build_resume_args(folder, Posture::Governed, &[], "").is_err());
        assert!(build_resume_args(folder, Posture::Governed, &[], "../bad").is_err());
    }

    #[test]
    fn independent_resume_pins_id_and_does_not_forward_grants() {
        let dir = Path::new("/projects/a");
        assert_eq!(
            independent_args(dir, Posture::Governed, Some("r-42")).expect("valid id"),
            [
                "host",
                "serve",
                "--cwd",
                "/projects/a",
                "--no-resume-update",
                "--resume=r-42"
            ]
        );
        for id in ["", "../other", "--grant x"] {
            assert!(independent_args(dir, Posture::Governed, Some(id)).is_err());
        }
    }

    #[test]
    fn parses_instance_ready_json_into_candidate() {
        let line = r#"{"type":"instance_ready","boot_id":"b00d0000-0000-4000-8000-000000000001","pid":777,"runtime_dir":"/tmp/alan-1","socket":"/tmp/alan-1/Alan OS/namespace.ap.sock","root_pid":8,"trust_posture":"governed","reified_mount":null}"#;
        let (candidate, posture, root) = parse_ready_line(line).unwrap();
        assert_eq!(root, "/agent/8");
        assert_eq!(candidate.status.pid, 777);
        assert_eq!(candidate.short_id(), "b00d0000");
        assert_eq!(posture, "governed");
    }

    #[test]
    fn builds_expected_host_serve_flags() {
        let dir = Path::new("/tmp/my-repo");
        assert_eq!(
            build_host_serve_args(dir, LaunchMode::Fresh, Posture::Governed),
            vec!["host", "serve", "--cwd", "/tmp/my-repo"]
        );
        assert_eq!(
            build_host_serve_args(dir, LaunchMode::Ephemeral, Posture::Smart),
            vec![
                "host",
                "serve",
                "--cwd",
                "/tmp/my-repo",
                "--ephemeral",
                "--smart"
            ]
        );
        assert_eq!(
            build_host_serve_args_with_grants(
                dir,
                LaunchMode::Fresh,
                Posture::Governed,
                &["notes-ro".into(), "docs-rw".into()]
            ),
            vec![
                "host",
                "serve",
                "--cwd",
                "/tmp/my-repo",
                "--grant",
                "notes-ro",
                "--grant",
                "docs-rw"
            ]
        );
    }
}
