//! Native command lifetime follows the bounded Tool Process, including descendants.
use anyhow::{Context, Result};
use std::{
    process::Output,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

const LIVE_OUTPUT_TAIL_BYTES: usize = 16_000;
const LIVE_OUTPUT_FLUSH_INTERVAL: Duration = Duration::from_millis(80);

/// Callback invoked incrementally while a command runs with `(stdout_tail, stderr_tail, truncated)`.
pub type OutputProgressCallback = Arc<dyn Fn(&str, &str, bool) + Send + Sync>;

/// One Host export's command lifetime. Sandbox copies retain the same revocation
/// signal. Only a spawned command holds a receiver, until its group is stopped.
#[derive(Debug, Clone)]
pub struct HostCommandLease(tokio::sync::watch::Sender<CommandState>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CommandState {
    Active,
    Revoked,
    ShutdownUnconfirmed,
}

impl Default for HostCommandLease {
    fn default() -> Self {
        Self(tokio::sync::watch::channel(CommandState::Active).0)
    }
}

impl HostCommandLease {
    /// Close admission and notify every command holding this export.
    pub fn revoke(&self) {
        self.0.send_modify(|state| {
            if *state == CommandState::Active {
                *state = CommandState::Revoked;
            }
        });
    }

    /// Wait until all command groups have released this grant.
    pub async fn drained(&self) -> Result<()> {
        self.0.closed().await;
        anyhow::ensure!(
            *self.0.borrow() != CommandState::ShutdownUnconfirmed,
            "native command shutdown unconfirmed"
        );
        Ok(())
    }

    pub(super) fn is_revoked(&self) -> bool {
        *self.0.borrow() != CommandState::Active
    }

    pub(super) fn same_export(&self, other: &Self) -> bool {
        self.0.same_channel(&other.0)
    }
}

#[cfg(unix)]
struct ProcessGroup<'a> {
    pid: Option<u32>,
    leases: &'a [HostCommandLease],
}

#[cfg(unix)]
impl ProcessGroup<'_> {
    #[allow(
        unsafe_code,
        reason = "POSIX libc::kill(SIGKILL) on child-owned process group"
    )]
    fn stop(&mut self) {
        let Some(pid) = self.pid.take() else { return };
        // SAFETY: the negative PID selects only this child's fresh process group.
        let result = unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
        if result != 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) {
            tracing::warn!(pid, error = %std::io::Error::last_os_error(), "failed to stop native command group");
            // Preserve the failed acknowledgement across retries, without
            // changing any unrelated, still active authority.
            for lease in self.leases {
                lease.0.send_if_modified(|state| {
                    if *state != CommandState::Revoked {
                        return false;
                    }
                    *state = CommandState::ShutdownUnconfirmed;
                    true
                });
            }
        }
    }
}

#[cfg(unix)]
impl Drop for ProcessGroup<'_> {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Preserve the caller's IO bindings while owning the native process lifetime.
#[cfg(test)]
pub(in crate::tools) async fn output(
    command: Command,
    timeout: Option<Duration>,
) -> Result<Output> {
    output_with_progress(command, timeout, None, None, &[]).await
}

/// Execute a command, optionally streaming incremental stdout/stderr tail snapshots.
pub(in crate::tools) async fn output_with_progress(
    mut command: Command,
    timeout: Option<Duration>,
    capture: Option<(std::fs::File, std::fs::File)>,
    progress: Option<OutputProgressCallback>,
    leases: &[HostCommandLease],
) -> Result<Output> {
    // Nested shells must not re-import functions or startup hooks after the outer
    // shell has been checked. Keep ordinary Host environment/PATH values intact.
    let shell_hooks: Vec<_> = command
        .as_std()
        .get_envs()
        .map(|(name, _)| name.to_os_string())
        .chain(std::env::vars_os().map(|(name, _)| name))
        .filter(|name| {
            name.to_str()
                .is_some_and(super::command_wrappers::is_shell_startup_variable)
        })
        .collect();
    for name in shell_hooks {
        command.env_remove(name);
    }
    command.kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let mut tickets: Vec<_> = leases.iter().map(|lease| lease.0.subscribe()).collect();
    let mut child = {
        // A short read lock makes spawn and revocation mutually exclusive.
        // Never hold a watch borrow across an await.
        let admission: Vec<_> = tickets.iter().map(|ticket| ticket.borrow()).collect();
        anyhow::ensure!(
            admission
                .iter()
                .all(|state| **state == CommandState::Active),
            "Host Mount grant was revoked"
        );
        command.spawn().context("Failed to execute command")?
    };
    #[cfg(unix)]
    let mut group = ProcessGroup {
        pid: Some(child.id().context("spawned child missing PID")?),
        leases,
    };
    if let Some((stdout, stderr)) = capture {
        child.stdout = Some(tokio::process::ChildStdout::from_std(
            std::os::fd::OwnedFd::from(stdout).into(),
        )?);
        child.stderr = Some(tokio::process::ChildStderr::from_std(
            std::os::fd::OwnedFd::from(stderr).into(),
        )?);
    }
    drop(command);
    let wait = async move {
        if let Some(callback) = progress {
            wait_streaming_output(child, callback).await
        } else {
            child
                .wait_with_output()
                .await
                .context("read command output")
        }
    };
    let execution = async {
        match timeout {
            Some(limit) => tokio::time::timeout(limit, wait).await.with_context(|| {
                format!("Command execution timed out after {}s", limit.as_secs())
            })?,
            None => wait.await,
        }
    };
    if tickets.is_empty() {
        return execution.await;
    }
    tokio::pin!(execution);
    let revoked =
        futures::future::select_all(tickets.iter_mut().map(|ticket| Box::pin(ticket.changed())));
    tokio::select! {
        biased;
        _ = revoked => {
            #[cfg(unix)]
            group.stop();
            // Hold the tickets until the child and inherited pipes have closed.
            let _ = execution.await;
            anyhow::bail!("Host Mount grant was revoked during command execution")
        }
        result = &mut execution => result,
    }
}

async fn wait_streaming_output(
    mut child: tokio::process::Child,
    callback: OutputProgressCallback,
) -> Result<Output> {
    let mut stdout_reader = child.stdout.take();
    let mut stderr_reader = child.stderr.take();
    let mut stdout_full = Vec::new();
    let mut stderr_full = Vec::new();
    let mut stdout_tail = String::new();
    let mut stderr_tail = String::new();
    let mut truncated = false;
    let mut dirty = false;
    let mut last_flush = Instant::now() - LIVE_OUTPUT_FLUSH_INTERVAL;
    let mut stdout_buf = [0u8; 4096];
    let mut stderr_buf = [0u8; 4096];

    while stdout_reader.is_some() || stderr_reader.is_some() {
        let mut flush_tick = tokio::time::interval(LIVE_OUTPUT_FLUSH_INTERVAL);
        flush_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Consume the immediate initial tick only if not dirty; if dirty and elapsed, flush below.
        tokio::select! {
            read_res = async {
                match stdout_reader.as_mut() {
                    Some(reader) => reader.read(&mut stdout_buf).await,
                    None => std::future::pending().await,
                }
            }, if stdout_reader.is_some() => {
                match read_res.context("read command stdout")? {
                    0 => stdout_reader = None,
                    n => {
                        let chunk = &stdout_buf[..n];
                        stdout_full.extend_from_slice(chunk);
                        append_bounded_tail(&mut stdout_tail, &mut truncated, chunk);
                        dirty = true;
                    }
                }
            }
            read_res = async {
                match stderr_reader.as_mut() {
                    Some(reader) => reader.read(&mut stderr_buf).await,
                    None => std::future::pending().await,
                }
            }, if stderr_reader.is_some() => {
                match read_res.context("read command stderr")? {
                    0 => stderr_reader = None,
                    n => {
                        let chunk = &stderr_buf[..n];
                        stderr_full.extend_from_slice(chunk);
                        append_bounded_tail(&mut stderr_tail, &mut truncated, chunk);
                        dirty = true;
                    }
                }
            }
            _ = flush_tick.tick(), if dirty => {}
        }
        if dirty && last_flush.elapsed() >= LIVE_OUTPUT_FLUSH_INTERVAL {
            callback(&stdout_tail, &stderr_tail, truncated);
            dirty = false;
            last_flush = Instant::now();
        }
    }

    if dirty {
        callback(&stdout_tail, &stderr_tail, truncated);
    }
    let status = child.wait().await.context("wait for command exit")?;
    Ok(Output {
        status,
        stdout: stdout_full,
        stderr: stderr_full,
    })
}

fn append_bounded_tail(tail: &mut String, truncated: &mut bool, chunk: &[u8]) {
    let text = String::from_utf8_lossy(chunk);
    tail.push_str(&text);
    if tail.len() > LIVE_OUTPUT_TAIL_BYTES {
        *truncated = true;
        let mut drop_prefix = tail.len() - LIVE_OUTPUT_TAIL_BYTES;
        while drop_prefix < tail.len() && !tail.is_char_boundary(drop_prefix) {
            drop_prefix += 1;
        }
        tail.drain(..drop_prefix);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn dropped_execution_kills_shell_and_descendant() {
        check_group_shutdown(None).await.unwrap();
    }

    #[tokio::test]
    async fn revocation_ends_the_owned_group_and_denies_a_late_spawn() {
        let lease = HostCommandLease::default();
        check_group_shutdown(Some(lease.clone())).await.unwrap();
        let stale = Command::new("true");
        let error = output_with_progress(stale, None, None, None, &[lease])
            .await
            .unwrap_err();
        assert!(error.to_string().contains("revoked"));
    }

    #[allow(
        unsafe_code,
        reason = "POSIX libc::kill(-pid, 0) probes test-owned process group"
    )]
    async fn check_group_shutdown(lease: Option<HostCommandLease>) -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut command = Command::new("sh");
        command
            .current_dir(dir.path())
            .args(["-c", "echo $$ > shell; sleep 30 & echo $! > child; wait"]);
        let leases = lease.clone();
        let task = tokio::spawn(async move {
            match leases {
                Some(lease) => output_with_progress(command, None, None, None, &[lease]).await,
                None => output(command, None).await,
            }
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            while !dir.path().join("child").exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        let pid = std::fs::read_to_string(dir.path().join("shell"))?
            .trim()
            .parse::<i32>()?;
        if let Some(lease) = lease {
            lease.revoke();
            tokio::time::timeout(Duration::from_secs(5), lease.drained()).await??;
            assert!(matches!(task.await?, Err(error) if error.to_string().contains("revoked")));
        } else {
            task.abort();
            assert!(matches!(task.await, Err(error) if error.is_cancelled()));
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            // SAFETY: signal zero probes the test-owned group without changing it.
            while unsafe { libc::kill(-pid, 0) } == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .context("native command process group survived cancellation")?;
        Ok(())
    }

    #[tokio::test]
    async fn output_with_progress_streams_incremental_tail_before_exit() {
        let updates = Arc::new(std::sync::Mutex::new(Vec::<(String, String, bool)>::new()));
        let sink = Arc::clone(&updates);
        let cb: OutputProgressCallback = Arc::new(move |out: &str, err: &str, trunc: bool| {
            sink.lock()
                .expect("updates lock")
                .push((out.to_string(), err.to_string(), trunc));
        });
        let mut command = Command::new("sh");
        command
            .args([
                "-c",
                "printf 'first\\n'; sleep 0.15; printf 'err\\n' >&2; sleep 0.15; printf 'second\\n'",
            ])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let output =
            output_with_progress(command, Some(Duration::from_secs(5)), None, Some(cb), &[])
                .await
                .unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout), "first\nsecond\n");
        assert_eq!(String::from_utf8_lossy(&output.stderr), "err\n");
        let observed = updates.lock().expect("updates lock");
        assert!(
            !observed.is_empty(),
            "expected incremental progress updates"
        );
        assert!(
            observed.last().unwrap().0.contains("second"),
            "final live snapshot should include trailing output: {observed:?}"
        );
    }
}
