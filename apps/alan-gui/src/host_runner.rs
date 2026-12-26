//! Single-host `alan host serve` lifecycle manager.
//!
//! `Alan.app` owns at most one canonical `alan host serve` child process using
//! the bundled `alan` binary (`Alan.app/Contents/Resources/bin/alan` or
//! dev/PATH fallback). When a canonical host is already live (for example,
//! started in a terminal or dedicated headless host), `Alan.app` attaches as a
//! non-owning client and never stops it. Closing an owned host's stdin pipe
//! triggers graceful checkpoint & shutdown.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use nsh_ui_sdk::{AgentChoice, AgentItem};
use serde::Deserialize;

use crate::discovery::{Candidate, HostStatus, MIN_CLIENT_PROTOCOL};

const BOOT_TIMEOUT: Duration = Duration::from_secs(15);
// Session shutdown alone may wait twelve seconds for process exit.
// Allow time for checkpoint and delivery after that before forced cleanup.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const MAX_STDERR_TAIL_BYTES: usize = 4 * 1024;

/// Continuously drain a child's `stderr` reader in a background thread so OS pipe buffers
/// never fill and deadlock long-lived child sessions. While `capture_tail` is true, keeps
/// a bounded tail (up to `MAX_STDERR_TAIL_BYTES`) for pre-ready diagnostics; once flipped
/// false, discards all subsequent bytes cleanly until EOF.
pub(crate) fn spawn_stderr_drain<R: Read + Send + 'static>(
    mut reader: R,
    capture_tail: Arc<AtomicBool>,
) -> (Arc<Mutex<Vec<u8>>>, Option<std::thread::JoinHandle<()>>) {
    let tail = Arc::new(Mutex::new(Vec::<u8>::new()));
    let tail_writer = Arc::clone(&tail);
    let handle = std::thread::Builder::new()
        .name("alan-child-stderr".into())
        .spawn(move || {
            let mut buf = [0u8; 2048];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if capture_tail.load(Ordering::Relaxed) {
                            let mut guard = tail_writer
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            let slice = &buf[..n];
                            if slice.len() >= MAX_STDERR_TAIL_BYTES {
                                guard.clear();
                                guard.extend_from_slice(
                                    &slice[slice.len() - MAX_STDERR_TAIL_BYTES..],
                                );
                            } else {
                                let overflow = (guard.len() + slice.len())
                                    .saturating_sub(MAX_STDERR_TAIL_BYTES);
                                if overflow > 0 {
                                    guard.drain(..overflow);
                                }
                                guard.extend_from_slice(slice);
                            }
                        }
                    }
                }
            }
        })
        .ok();
    (tail, handle)
}

pub(crate) fn cleanup_child_on_drop(stdin: &mut Option<ChildStdin>, child: &mut Child) {
    drop(stdin.take());
    if !matches!(child.try_wait(), Ok(Some(_))) {
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn read_captured_stderr(
    stderr_tail: &Arc<Mutex<Vec<u8>>>,
    stderr_thread: Option<std::thread::JoinHandle<()>>,
) -> String {
    if let Some(handle) = stderr_thread {
        let _ = handle.join();
    }
    let raw = stderr_tail
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    String::from_utf8_lossy(&raw).into_owned()
}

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
    #[serde(default = "default_owner_kind")]
    owner_kind: String,
    root_pid: u64,
    runtime_dir: PathBuf,
    socket: PathBuf,
    trust_posture: String,
}

fn default_owner_kind() -> String {
    "desktop_app".to_string()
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

/// Build CLI arguments for booting the single canonical `alan9` host.
pub fn build_canonical_host_args(posture: Posture) -> Vec<String> {
    build_canonical_host_args_with_remote(posture, false)
}

/// Build CLI arguments for booting the canonical `alan9` host, optionally with `--remote`.
pub fn build_canonical_host_args_with_remote(posture: Posture, remote: bool) -> Vec<String> {
    let mut args = vec!["host".to_string(), "serve".to_string()];
    if let Some(flag) = posture.cli_flag() {
        args.push(flag.to_string());
    }
    if remote {
        args.push("--remote".to_string());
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
            owner_kind: ready.owner_kind,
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

/// The single canonical `alan host serve` child owned by `Alan.app`.
pub struct ManagedHost {
    pub candidate: Candidate,
    pub root_agent: String,
    pub posture: String,
    stdin: Option<ChildStdin>,
    child: Child,
}

impl ManagedHost {
    /// Spawn the single canonical `alan host serve` child and wait for `instance_ready`.
    pub fn spawn_canonical(posture: Posture) -> Result<Self> {
        Self::spawn_canonical_remote(posture, false)
    }

    /// Spawn the canonical `alan host serve` child, optionally opting into `--remote`.
    pub fn spawn_canonical_remote(posture: Posture, remote: bool) -> Result<Self> {
        let args = build_canonical_host_args_with_remote(posture, remote);
        Self::launch(args)
    }

    fn launch(args: Vec<String>) -> Result<Self> {
        let bin = resolve_alan_bin().ok_or_else(|| {
            anyhow!("could not find `alan` binary beside Alan.app, in ALAN_BIN, or on PATH")
        })?;
        Self::launch_binary(&bin, &args, BOOT_TIMEOUT)
    }

    fn launch_binary(bin: &Path, args: &[String], timeout: Duration) -> Result<Self> {
        let mut child = Command::new(bin)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("launch `{}` for canonical host", bin.display()))?;

        let mut stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("host serve stdout missing"))?;
        let stderr = child.stderr.take();
        let capture_stderr = Arc::new(AtomicBool::new(true));
        let (stderr_tail, stderr_thread) = match stderr {
            Some(err_pipe) => spawn_stderr_drain(err_pipe, Arc::clone(&capture_stderr)),
            None => (Arc::new(Mutex::new(Vec::new())), None),
        };
        let capture_flag = Arc::clone(&capture_stderr);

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
                            let err_text = read_captured_stderr(&stderr_tail, stderr_thread);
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
                                capture_flag.store(false, Ordering::Relaxed);
                                let _ = tx.send(Ok(line));
                                // Drain remaining stdout so the child never hits SIGPIPE.
                                let _ = std::io::copy(&mut reader, &mut std::io::sink());
                                break;
                            }
                        }
                        Err(err) => {
                            capture_flag.store(false, Ordering::Relaxed);
                            let _ = tx.send(Err(anyhow!("read host serve stdout: {err}")));
                            break;
                        }
                    }
                }
            })
            .ok();

        let line = match rx.recv_timeout(timeout) {
            Ok(Ok(value)) => value,
            Ok(Err(err)) => {
                capture_stderr.store(false, Ordering::Relaxed);
                cleanup_child_on_drop(&mut stdin, &mut child);
                return Err(err);
            }
            Err(_) => {
                capture_stderr.store(false, Ordering::Relaxed);
                cleanup_child_on_drop(&mut stdin, &mut child);
                bail!(
                    "timed out waiting for alan host serve ({}s)",
                    timeout.as_secs()
                );
            }
        };

        let (candidate, posture, root_agent) = match parse_ready_line(&line) {
            Ok(parsed) => parsed,
            Err(err) => {
                capture_stderr.store(false, Ordering::Relaxed);
                cleanup_child_on_drop(&mut stdin, &mut child);
                return Err(err);
            }
        };

        Ok(Self {
            candidate,
            root_agent,
            posture,
            stdin,
            child,
        })
    }

    /// Close stdin EOF so `alan host serve` checkpoints and shuts down cleanly.
    fn shutdown(mut self, deadline: Instant) -> Result<()> {
        drop(self.stdin.take());
        await_exit(
            &mut self.child,
            deadline.saturating_duration_since(Instant::now()),
        )
        .with_context(|| format!("Host {}", self.candidate.short_id()))
    }
}

impl Drop for ManagedHost {
    fn drop(&mut self) {
        cleanup_child_on_drop(&mut self.stdin, &mut self.child);
    }
}

/// Release Finder mounts first, then shut down the owned canonical host (if any).
/// Externally owned canonical hosts are never passed here and remain running.
/// Returns `(errors, failed_host_boot_ids)`.
pub(crate) fn shutdown_all(
    mut mounts: Vec<ReifiedMount>,
    mut canonical_host: Option<ManagedHost>,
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
    if let Some(ref mut host) = canonical_host {
        drop(host.stdin.take());
    }
    if let Some(host) = canonical_host {
        let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
        let boot_id = host.candidate.status.boot_id.clone();
        if let Err(err) = host.shutdown(deadline) {
            failed_boots.insert(boot_id);
            failures.push(format!("{err:#}"));
        }
    }
    (failures, failed_boots)
}

pub(crate) fn await_exit(child: &mut Child, timeout: Duration) -> Result<()> {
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
        let args = vec![
            "ns".to_string(),
            "reify".to_string(),
            format!("--runtime-dir={}", runtime_dir.display()),
            format!("--mount-dir={}", mount_dir.display()),
        ];
        Self::spawn_binary(&bin, &args, mount_dir, BOOT_TIMEOUT)
    }

    fn spawn_binary(
        bin: &Path,
        args: &[String],
        mount_dir: &Path,
        timeout: Duration,
    ) -> Result<Self> {
        let mut child = Command::new(bin)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("mount aP namespace at {}", mount_dir.display()))?;

        let mut stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("ns reify stdout missing"))?;
        let stderr = child.stderr.take();
        let capture_stderr = Arc::new(AtomicBool::new(true));
        let (stderr_tail, stderr_thread) = match stderr {
            Some(err_pipe) => spawn_stderr_drain(err_pipe, Arc::clone(&capture_stderr)),
            None => (Arc::new(Mutex::new(Vec::new())), None),
        };
        let capture_flag = Arc::clone(&capture_stderr);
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
                            let err = read_captured_stderr(&stderr_tail, stderr_thread);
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
                                capture_flag.store(false, Ordering::Relaxed);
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
                            capture_flag.store(false, Ordering::Relaxed);
                            let _ = tx.send(Err(anyhow!("read ns reify stdout: {err}")));
                            break;
                        }
                    }
                }
            })
            .ok();

        let mounted_at = match rx.recv_timeout(timeout) {
            Ok(Ok(value)) => value,
            Ok(Err(err)) => {
                capture_stderr.store(false, Ordering::Relaxed);
                cleanup_child_on_drop(&mut stdin, &mut child);
                return Err(err);
            }
            Err(_) => {
                capture_stderr.store(false, Ordering::Relaxed);
                cleanup_child_on_drop(&mut stdin, &mut child);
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
        drop(self.stdin.take());
        await_exit(
            &mut self.child,
            deadline.saturating_duration_since(Instant::now()),
        )
        .context("Finder mount")
    }
}

impl Drop for ReifiedMount {
    fn drop(&mut self) {
        cleanup_child_on_drop(&mut self.stdin, &mut self.child);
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
    fn builds_canonical_host_args_without_per_project_cwd_or_isolated() {
        assert_eq!(
            build_canonical_host_args(Posture::Governed),
            vec!["host", "serve"]
        );
        assert_eq!(
            build_canonical_host_args(Posture::Smart),
            vec!["host", "serve", "--smart"]
        );
        assert_eq!(
            build_canonical_host_args(Posture::Trusted),
            vec!["host", "serve", "--trust"]
        );
    }

    #[test]
    fn parses_instance_ready_json_into_candidate() {
        let line = r#"{"type":"instance_ready","boot_id":"b00d0000-0000-4000-8000-000000000001","pid":777,"owner_kind":"desktop_app","runtime_dir":"/tmp/alan-1","socket":"/tmp/alan-1/namespace.ap.sock","root_pid":8,"trust_posture":"governed","reified_mount":null}"#;
        let (candidate, posture, root) = parse_ready_line(line).unwrap();
        assert_eq!(root, "/agent/8");
        assert_eq!(candidate.status.pid, 777);
        assert_eq!(candidate.status.owner_kind, "desktop_app");
        assert_eq!(candidate.short_id(), "b00d0000");
        assert_eq!(posture, "governed");
    }

    #[cfg(unix)]
    #[test]
    fn managed_host_and_reified_mount_drain_large_stderr_without_deadlock() {
        let ready = r#"{"type":"instance_ready","boot_id":"b00d0000-0000-4000-8000-000000000002","pid":888,"owner_kind":"desktop_app","runtime_dir":"/tmp/alan-2","socket":"/tmp/alan-2/namespace.ap.sock","root_pid":9,"trust_posture":"governed","reified_mount":null}"#;
        let host_script = format!(
            "printf '%s\\n' '{ready}'; dd if=/dev/zero bs=1024 count=160 2>/dev/null | tr '\\0' 'E' >&2; cat >/dev/null"
        );
        let host = ManagedHost::launch_binary(
            Path::new("/bin/sh"),
            &["-c".to_string(), host_script],
            Duration::from_secs(5),
        )
        .expect("managed host must launch and drain >128 KiB stderr");
        let (errors, failed) = shutdown_all(Vec::new(), Some(host));
        assert!(
            errors.is_empty(),
            "unexpected host shutdown errors: {errors:?}"
        );
        assert!(failed.is_empty());

        let mount_script = "printf '%s\\n' '{\"type\":\"reify_ready\",\"mount_point\":\"/tmp/alan-mnt-test\"}'; dd if=/dev/zero bs=1024 count=160 2>/dev/null | tr '\\0' 'M' >&2; cat >/dev/null";
        let mount = ReifiedMount::spawn_binary(
            Path::new("/bin/sh"),
            &["-c".to_string(), mount_script.to_string()],
            Path::new("/tmp/alan-mnt-test"),
            Duration::from_secs(5),
        )
        .expect("reified mount must launch and drain >128 KiB stderr");
        assert_eq!(mount.mount_dir, PathBuf::from("/tmp/alan-mnt-test"));
        let (errors, _) = shutdown_all(vec![mount], None);
        assert!(
            errors.is_empty(),
            "unexpected mount shutdown errors: {errors:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn dropping_managed_host_and_reified_mount_kills_and_reaps_child() {
        let pid_alive = |pid: u32| -> bool {
            let Ok(raw) = i32::try_from(pid) else {
                return false;
            };
            // SAFETY: signal 0 only checks process existence without delivering a signal.
            let rc = unsafe { libc::kill(raw, 0) };
            rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
        };

        let ready = r#"{"type":"instance_ready","boot_id":"b00d0000-0000-4000-8000-000000000003","pid":889,"owner_kind":"desktop_app","runtime_dir":"/tmp/alan-3","socket":"/tmp/alan-3/namespace.ap.sock","root_pid":9,"trust_posture":"governed","reified_mount":null}"#;
        let host = ManagedHost::launch_binary(
            Path::new("/bin/sh"),
            &[
                "-c".to_string(),
                format!("printf '%s\\n' '{ready}'; exec sleep 60"),
            ],
            Duration::from_secs(5),
        )
        .expect("spawn host fixture");
        let host_pid = host.child.id();
        assert!(pid_alive(host_pid));
        drop(host);
        assert!(
            !pid_alive(host_pid),
            "ManagedHost::drop must kill and reap child"
        );

        let mount = ReifiedMount::spawn_binary(
            Path::new("/bin/sh"),
            &[
                "-c".to_string(),
                "printf '%s\\n' '{\"type\":\"reify_ready\",\"mount_point\":\"/tmp/alan-mnt-drop\"}'; exec sleep 60".to_string(),
            ],
            Path::new("/tmp/alan-mnt-drop"),
            Duration::from_secs(5),
        )
        .expect("spawn mount fixture");
        let mount_pid = mount.child.id();
        assert!(pid_alive(mount_pid));
        drop(mount);
        assert!(
            !pid_alive(mount_pid),
            "ReifiedMount::drop must kill and reap child"
        );
    }
}
