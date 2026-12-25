//! Cancellable async subprocess CLI bridge for `alan workstation ... --json`.
//!
//! Keeps all virtualization and System Store disk operations inside the bundled `alan` binary
//! so `apps/alan-gui` never links `alan-os-host` or mutates workstation disk images directly.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::host_runner::resolve_alan_bin;

use super::{WorkstationOperation, WorkstationSnapshotRecord, WorkstationStatusReport};

const WORKSTATION_CLI_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(30);

/// Cancellation token shared between the UI thread and a running `alan workstation` child process.
#[derive(Clone, Default)]
pub struct WorkstationCancelToken {
    cancelled: Arc<AtomicBool>,
    child_pid: Arc<Mutex<Option<u32>>>,
}

impl WorkstationCancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub fn register_pid(&self, pid: u32) {
        if let Ok(mut guard) = self.child_pid.lock() {
            *guard = Some(pid);
        }
        if self.is_cancelled() {
            terminate_pid(pid);
        }
    }

    pub fn clear_pid(&self) {
        if let Ok(mut guard) = self.child_pid.lock() {
            *guard = None;
        }
    }

    /// Mark this operation cancelled and send SIGTERM to any active child process.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        let pid = self.child_pid.lock().ok().and_then(|g| *g);
        if let Some(pid) = pid {
            terminate_pid(pid);
        }
    }
}

/// Convert a child `u32` PID into a positive `i32` valid for `libc::kill` (rejects `0` and
/// values overflowing `i32::MAX` so we never signal our own process group or all processes).
pub(crate) fn validated_kill_pid(pid: u32) -> Option<i32> {
    i32::try_from(pid).ok().filter(|&raw| raw > 0)
}

#[cfg(unix)]
fn terminate_pid(pid: u32) {
    if let Some(raw) = validated_kill_pid(pid) {
        // SAFETY: `raw > 0` guarantees we signal only our directly spawned child PID.
        let _ = unsafe { libc::kill(raw, libc::SIGTERM) };
    }
}

#[cfg(not(unix))]
fn terminate_pid(_pid: u32) {}

/// Structured request mapped 1:1 onto `alan workstation <subcommand> ... --json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkstationCliRequest {
    Status {
        name: String,
    },
    Boot {
        name: String,
        disk_size_gib: u64,
        cpus: u8,
        memory_mib: u32,
        host_root: Option<PathBuf>,
        network: bool,
    },
    Stop {
        name: String,
    },
    Snapshot {
        name: String,
        snapshot_id: String,
        note: Option<String>,
    },
    Rollback {
        name: String,
        snapshot_id: String,
    },
    Reset {
        name: String,
        purge_snapshots: bool,
        disk_size_gib: Option<u64>,
    },
}

impl WorkstationCliRequest {
    pub fn operation(&self) -> WorkstationOperation {
        match self {
            Self::Status { .. } => WorkstationOperation::RefreshStatus,
            Self::Boot { .. } => WorkstationOperation::Boot,
            Self::Stop { .. } => WorkstationOperation::Stop,
            Self::Snapshot { .. } => WorkstationOperation::Snapshot,
            Self::Rollback { .. } => WorkstationOperation::Rollback,
            Self::Reset { .. } => WorkstationOperation::Reset,
        }
    }

    /// Build the exact CLI argv passed to `alan`.
    pub fn build_args(&self) -> Vec<String> {
        let mut args = vec!["workstation".to_string()];
        match self {
            Self::Status { name } => {
                args.extend([
                    "status".into(),
                    "--name".into(),
                    name.clone(),
                    "--json".into(),
                ]);
            }
            Self::Boot {
                name,
                disk_size_gib,
                cpus,
                memory_mib,
                host_root,
                network,
            } => {
                args.extend([
                    "boot".into(),
                    "--name".into(),
                    name.clone(),
                    "--disk-size-gib".into(),
                    disk_size_gib.to_string(),
                    "--cpus".into(),
                    cpus.to_string(),
                    "--memory-mib".into(),
                    memory_mib.to_string(),
                ]);
                if let Some(root) = host_root {
                    args.push(format!("--host-root={}", root.display()));
                }
                if *network {
                    args.push("--network".into());
                }
                args.push("--json".into());
            }
            Self::Stop { name } => {
                args.extend([
                    "stop".into(),
                    "--name".into(),
                    name.clone(),
                    "--json".into(),
                ]);
            }
            Self::Snapshot {
                name,
                snapshot_id,
                note,
            } => {
                args.extend(["snapshot".into(), "--name".into(), name.clone()]);
                if let Some(note) = note.as_deref().filter(|n| !n.trim().is_empty()) {
                    args.push(format!("--note={}", note.trim()));
                }
                args.push("--json".into());
                args.push("--".into());
                args.push(snapshot_id.clone());
            }
            Self::Rollback { name, snapshot_id } => {
                args.extend([
                    "rollback".into(),
                    "--name".into(),
                    name.clone(),
                    "--json".into(),
                    "--".into(),
                    snapshot_id.clone(),
                ]);
            }
            Self::Reset {
                name,
                purge_snapshots,
                disk_size_gib,
            } => {
                args.extend(["reset".into(), "--name".into(), name.clone()]);
                if *purge_snapshots {
                    args.push("--purge-snapshots".into());
                }
                if let Some(gib) = disk_size_gib {
                    args.push("--disk-size-gib".into());
                    args.push(gib.to_string());
                }
                args.push("--json".into());
            }
        }
        args
    }
}

/// Abstract subprocess runner allowing hermetic mock CLI tests without spawning real VMs.
pub trait WorkstationCliRunner: Send + Sync {
    fn run(&self, args: &[String], cancel: &WorkstationCancelToken) -> Result<String>;
}

/// Production CLI runner invoking the bundled `alan` binary with cancellation and timeout.
pub struct RealWorkstationCliRunner;

impl WorkstationCliRunner for RealWorkstationCliRunner {
    fn run(&self, args: &[String], cancel: &WorkstationCancelToken) -> Result<String> {
        if cancel.is_cancelled() {
            bail!("workstation operation cancelled");
        }
        let bin = resolve_alan_bin().ok_or_else(|| {
            anyhow::anyhow!(
                "could not locate `alan` CLI binary beside Alan.app, in ALAN_BIN, or on PATH"
            )
        })?;
        let mut child = Command::new(&bin)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("spawn `{} {}`", bin.display(), args.join(" ")))?;
        cancel.register_pid(child.id());

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let stdout_thread = std::thread::spawn(move || read_all_pipe(stdout_pipe));
        let stderr_thread = std::thread::spawn(move || read_all_pipe(stderr_pipe));

        let deadline = Instant::now() + WORKSTATION_CLI_TIMEOUT;
        let status = loop {
            if cancel.is_cancelled() {
                let _ = child.kill();
                let _ = child.wait();
                cancel.clear_pid();
                let _ = stdout_thread.join();
                let _ = stderr_thread.join();
                bail!("workstation operation cancelled");
            }
            match child.try_wait() {
                Ok(Some(exit)) => {
                    cancel.clear_pid();
                    break exit;
                }
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(POLL_INTERVAL);
                }
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    cancel.clear_pid();
                    let _ = stdout_thread.join();
                    let _ = stderr_thread.join();
                    bail!(
                        "`alan {}` timed out after {}s",
                        args.join(" "),
                        WORKSTATION_CLI_TIMEOUT.as_secs()
                    );
                }
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    cancel.clear_pid();
                    let _ = stdout_thread.join();
                    let _ = stderr_thread.join();
                    bail!("wait for `alan {}`: {err}", args.join(" "));
                }
            }
        };

        let stdout = stdout_thread.join().unwrap_or_default();
        let stderr = stderr_thread.join().unwrap_or_default();
        if !status.success() {
            let detail = if stderr.trim().is_empty() {
                stdout.trim()
            } else {
                stderr.trim()
            };
            bail!(
                "`alan {}` failed: {}",
                args.join(" "),
                if detail.is_empty() {
                    "unknown error"
                } else {
                    detail
                }
            );
        }
        Ok(stdout)
    }
}

fn read_all_pipe<R: Read>(pipe: Option<R>) -> String {
    let Some(mut reader) = pipe else {
        return String::new();
    };
    let mut buf = Vec::new();
    let _ = reader.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

/// Parse JSON output from `alan workstation status|boot|stop|rollback|reset --json`.
pub fn parse_status_json(raw: &str) -> Result<WorkstationStatusReport> {
    serde_json::from_str(raw.trim()).context("parse `alan workstation ... --json` status payload")
}

/// Parse JSON output from `alan workstation snapshot <id> --json`.
pub fn parse_snapshot_json(raw: &str) -> Result<WorkstationSnapshotRecord> {
    serde_json::from_str(raw.trim()).context("parse `alan workstation snapshot --json` payload")
}

/// Execute a status-returning CLI request (`status`, `boot`, `stop`, `rollback`, `reset`).
pub fn execute_status_request(
    runner: &dyn WorkstationCliRunner,
    req: &WorkstationCliRequest,
    cancel: &WorkstationCancelToken,
) -> Result<WorkstationStatusReport> {
    let args = req.build_args();
    let raw = runner.run(&args, cancel)?;
    parse_status_json(&raw)
}

/// Execute a `snapshot` CLI request.
pub fn execute_snapshot_request(
    runner: &dyn WorkstationCliRunner,
    req: &WorkstationCliRequest,
    cancel: &WorkstationCancelToken,
) -> Result<WorkstationSnapshotRecord> {
    let args = req.build_args();
    let raw = runner.run(&args, cancel)?;
    parse_snapshot_json(&raw)
}
