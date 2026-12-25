#![cfg_attr(
    unix,
    allow(
        unsafe_code,
        reason = "process-group SIGSTOP/SIGCONT/SIGKILL for crash-consistent online snapshots and cancelled/timed-out guest workload termination"
    )
)]
//! Linux KVM / `libkrun` persistent Workstation VM substrate and cancel-safe byte-length framed
//! guest exec protocol (ADR-0067 / ADR-0073).
//!
//! The guest root filesystem is backed by the managed persistent `disk/data/rootfs/` directory
//! (never recreated or wiped on boot) so packages, configs, and binaries installed outside
//! `/personal` persist across `stop`/`boot` cycles and are atomically captured and restored by
//! CoW snapshots and rollbacks.

#[cfg(target_os = "linux")]
use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use super::host_projection::ProjectionBridgeMode;
use super::substrate::{
    VmBackendKind, VmBackendProbe, VmExecOutput, VmInstanceHandle, VmLaunchSpec, VmSubstrate,
};

/// Maximum single-stream output captured per framed guest command (32 MiB).
const MAX_GUEST_EXEC_STREAM_BYTES: usize = 32 * 1024 * 1024;
/// Startup readiness line emitted once by the guest agent loop after mounting persistent volumes.
pub(crate) const GUEST_READY_MARKER: &str = "alan-workstation-ready";
const GUEST_BOOT_TIMEOUT: Duration = Duration::from_secs(20);
#[cfg(target_os = "linux")]
const GUEST_SUSPEND_POLL_TIMEOUT: Duration = Duration::from_secs(2);

/// Atomically write or refresh a read-only executable file (`mode 0o555`) inside a writable
/// parent directory by staging a temp sibling and renaming over `dest`.
///
/// Using atomic `rename(2)` avoids reopening an existing `0o555` binary for write (which fails
/// with `EACCES` on unprivileged hosts during reboot, rollback, or cancel recovery).
pub(crate) fn write_executable_atomic(dest: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let parent = dest
        .parent()
        .with_context(|| format!("missing parent directory for {}", dest.display()))?;
    let name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .with_context(|| format!("invalid executable file name {}", dest.display()))?;
    let staged = parent.join(format!(".{name}.tmp-{}", uuid::Uuid::new_v4().simple()));
    let write_res = (|| -> Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&staged)
            .with_context(|| format!("create staged guest helper {}", staged.display()))?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o555))?;
        std::fs::rename(&staged, dest).with_context(|| {
            format!(
                "atomically replace guest helper {} with {}",
                dest.display(),
                staged.display()
            )
        })?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    write_res
}

/// Encode one guest command onto a single wire line `<sentinel> :<escaped>\n` decoded via
/// POSIX `printf '%b'` inside the guest agent loop.
///
/// Escapes `\`, `\n`, and `\r` so arbitrary multi-line shell commands, leading/trailing spaces,
/// quotes, and `%` characters cross the pipe verbatim with zero octal ambiguity.
pub(crate) fn encode_guest_exec_wire_line(sentinel: &str, command: &str) -> Result<String> {
    ensure!(
        !sentinel.is_empty() && !sentinel.contains([' ', '\t', '\n', '\r']),
        "invalid guest exec sentinel"
    );
    ensure!(
        !command.contains('\0'),
        "guest exec command must not contain NUL bytes"
    );
    let mut out = String::with_capacity(sentinel.len() + command.len() + 4);
    out.push_str(sentinel);
    out.push_str(" :");
    for ch in command.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(ch),
        }
    }
    out.push('\n');
    Ok(out)
}

/// Read one byte-length framed response `<sentinel> <exit_code> <stdout_len> <stderr_len>\n`
/// followed by exact `stdout_len` + `stderr_len` raw bytes.
pub(crate) async fn read_framed_guest_exec_response<R>(
    reader: &mut R,
    expected_sentinel: &str,
) -> Result<VmExecOutput>
where
    R: AsyncBufRead + Unpin,
{
    let mut header = String::new();
    let n = reader
        .read_line(&mut header)
        .await
        .context("read framed guest exec header")?;
    ensure!(n > 0, "persistent VM guest closed stdout unexpectedly");
    let parts: Vec<&str> = header.trim_end_matches(['\r', '\n']).split(' ').collect();
    ensure!(
        parts.len() == 4 && parts[0] == expected_sentinel,
        "unexpected guest exec framing header: {:?}",
        header.trim_end()
    );
    let exit_code = parts[1]
        .parse::<i32>()
        .with_context(|| format!("invalid guest exit code {:?}", parts[1]))?;
    let out_len = parts[2]
        .parse::<usize>()
        .with_context(|| format!("invalid guest stdout length {:?}", parts[2]))?;
    let err_len = parts[3]
        .parse::<usize>()
        .with_context(|| format!("invalid guest stderr length {:?}", parts[3]))?;
    ensure!(
        out_len <= MAX_GUEST_EXEC_STREAM_BYTES && err_len <= MAX_GUEST_EXEC_STREAM_BYTES,
        "guest command output exceeds {MAX_GUEST_EXEC_STREAM_BYTES} byte framing cap (stdout={out_len}, stderr={err_len})"
    );

    let mut stdout_bytes = vec![0u8; out_len];
    reader
        .read_exact(&mut stdout_bytes)
        .await
        .context("read framed guest stdout bytes")?;
    let mut stderr_bytes = vec![0u8; err_len];
    reader
        .read_exact(&mut stderr_bytes)
        .await
        .context("read framed guest stderr bytes")?;

    Ok(VmExecOutput {
        exit_code,
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
    })
}

fn signal_process_group(pid: u32, sig: libc::c_int) -> Result<()> {
    let pgid = i32::try_from(pid).context("guest process pid exceeds pid_t")?;
    // SAFETY: `pgid` was launched with `process_group(0)` so `-pgid` targets only this isolated
    // guest process group.
    let rc = unsafe { libc::kill(-pgid, sig) };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        return Err(err).with_context(|| format!("signal {sig} to guest process group {pid}"));
    }
    Ok(())
}

/// Lock-free synchronous termination of an isolated guest process group tracked via `AtomicU32`.
///
/// Always succeeds even when an in-flight `exec` currently holds the per-VM async session mutex,
/// ensuring `Drop` / `stop_sync_on_drop` never leaks a running VM process.
pub(crate) fn kill_process_group_pid_sync(pid: &AtomicU32, suspended: Option<&AtomicBool>) {
    let raw = pid.swap(0, Ordering::AcqRel);
    if raw == 0 {
        return;
    }
    if suspended.is_some_and(|flag| flag.swap(false, Ordering::AcqRel)) {
        let _ = signal_process_group(raw, libc::SIGCONT);
    }
    let _ = signal_process_group(raw, libc::SIGKILL);
}

/// Drop guard that immediately terminates a guest process group and marks the channel for
/// clean restart if an in-flight `exec` future is cancelled or fails mid-frame.
struct ExecCancelGuard {
    pid: u32,
    needs_restart: Arc<AtomicBool>,
    completed: bool,
}

impl Drop for ExecCancelGuard {
    fn drop(&mut self) {
        if !self.completed {
            self.needs_restart.store(true, Ordering::SeqCst);
            let _ = signal_process_group(self.pid, libc::SIGKILL);
        }
    }
}

/// Cancel-safe, byte-length framed stdio channel over an isolated process-group guest process.
///
/// Shared across [`LibkrunKvmSubstrate`] on Linux and [`super::substrate_apple::AppleContainerSubstrate`]
/// on macOS, and tested end-to-end against `/bin/sh` on both macOS and Linux CI.
pub(crate) struct FramedGuestChannel {
    child: tokio::process::Child,
    pid: u32,
    stdin: tokio::process::ChildStdin,
    stdout: tokio::io::BufReader<tokio::process::ChildStdout>,
    needs_restart: Arc<AtomicBool>,
}

impl FramedGuestChannel {
    pub(crate) async fn spawn(mut cmd: Command) -> Result<Self> {
        // Isolate the child into its own process group so `SIGSTOP`/`SIGCONT` snapshots and
        // `SIGKILL` timeout/cancellation recovery atomically terminate the entire workload tree.
        cmd.process_group(0)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .context("launch persistent framed guest process")?;
        let pid = child.id().context("missing framed guest process pid")?;
        let stdin = child.stdin.take().context("missing framed guest stdin")?;
        let stdout = child.stdout.take().context("missing framed guest stdout")?;
        let mut reader = tokio::io::BufReader::new(stdout);

        let mut ready_line = String::new();
        let ready =
            tokio::time::timeout(GUEST_BOOT_TIMEOUT, reader.read_line(&mut ready_line)).await;
        match ready {
            Ok(Ok(n)) if n > 0 && ready_line.trim() == GUEST_READY_MARKER => {}
            _ => {
                let _ = signal_process_group(pid, libc::SIGKILL);
                let _ = child.kill().await;
                let out = child.wait_with_output().await.ok();
                let stderr = out
                    .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_string())
                    .unwrap_or_default();
                bail!(
                    "guest failed readiness handshake (got {:?}, stderr: {})",
                    ready_line.trim(),
                    stderr
                );
            }
        }

        Ok(Self {
            child,
            pid,
            stdin,
            stdout: reader,
            needs_restart: Arc::new(AtomicBool::new(false)),
        })
    }

    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    pub(crate) fn needs_restart(&self) -> bool {
        self.needs_restart.load(Ordering::SeqCst)
    }

    pub(crate) async fn exec(
        &mut self,
        vm_id: &str,
        command: &str,
        timeout: Option<Duration>,
    ) -> Result<VmExecOutput> {
        let sentinel = format!("__ALAN_DONE_{}__", uuid::Uuid::new_v4().simple());
        let wire_line = encode_guest_exec_wire_line(&sentinel, command)?;

        let mut guard = ExecCancelGuard {
            pid: self.pid,
            needs_restart: Arc::clone(&self.needs_restart),
            completed: false,
        };

        let exchange = async {
            self.stdin.write_all(wire_line.as_bytes()).await?;
            self.stdin.flush().await?;
            read_framed_guest_exec_response(&mut self.stdout, &sentinel).await
        };

        let output = match timeout {
            Some(dur) => match tokio::time::timeout(dur, exchange).await {
                Ok(res) => res?,
                Err(_) => {
                    // Atomically terminate and reap the ENTIRE guest process group (including
                    // any background descendants or grandchildren) before reporting timeout, and
                    // schedule a clean respawn on the next invocation.
                    self.needs_restart.store(true, Ordering::SeqCst);
                    self.kill_and_wait(false).await;
                    guard.completed = true;
                    bail!(
                        "Local VM Workstation command timed out after {}s in `{vm_id}`",
                        dur.as_secs()
                    );
                }
            },
            None => exchange.await?,
        };

        guard.completed = true;
        Ok(output)
    }

    pub(crate) async fn kill_and_wait(&mut self, was_suspended: bool) {
        if was_suspended {
            let _ = signal_process_group(self.pid, libc::SIGCONT);
        }
        let _ = signal_process_group(self.pid, libc::SIGKILL);
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn kill_sync(&mut self, was_suspended: bool) {
        if was_suspended {
            let _ = signal_process_group(self.pid, libc::SIGCONT);
        }
        let _ = signal_process_group(self.pid, libc::SIGKILL);
        let _ = self.child.start_kill();
    }
}

#[cfg(target_os = "linux")]
struct LiveLibkrunSession {
    spec: VmLaunchSpec,
    channel: FramedGuestChannel,
    suspended: bool,
}

#[cfg(target_os = "linux")]
struct LiveLibkrunEntry {
    pid: Arc<AtomicU32>,
    suspended: Arc<AtomicBool>,
    session: Arc<tokio::sync::Mutex<LiveLibkrunSession>>,
}

/// Linux KVM / `libkrun` persistent Workstation VM backend (ADR-0067 / ADR-0073).
#[derive(Clone, Default)]
pub struct LibkrunKvmSubstrate {
    #[cfg(target_os = "linux")]
    sessions: Arc<std::sync::Mutex<HashMap<String, LiveLibkrunEntry>>>,
    #[cfg(not(target_os = "linux"))]
    _phantom: (),
}

impl std::fmt::Debug for LibkrunKvmSubstrate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LibkrunKvmSubstrate").finish()
    }
}

impl LibkrunKvmSubstrate {
    /// Construct a Linux KVM / `libkrun` persistent Workstation substrate.
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(target_os = "linux")]
    fn check_prerequisites() -> Result<()> {
        use std::os::unix::fs::MetadataExt;

        ensure!(
            !crate::cow_workspaces::embedded_guest_busybox().is_empty()
                && !crate::cow_workspaces::embedded_guest_mount_helper().is_empty(),
            "Local VM Workstation on Linux requires a Host built with static Linux BusyBox (ALAN_GUEST_BUSYBOX) and alan-guest-mount (ALAN_GUEST_MOUNT)"
        );
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/kvm")
            .context("Local VM Workstation on Linux requires accessible /dev/kvm")?;
        ensure!(
            std::fs::metadata("/proc/self")?.uid() != 0,
            "Local VM Workstation requires an unprivileged Host user"
        );
        ensure!(
            Path::new("/usr/bin/unshare").is_file(),
            "Local VM Workstation requires /usr/bin/unshare"
        );
        ensure!(
            Path::new("/usr/bin/python3").is_file(),
            "Local VM Workstation requires /usr/bin/python3"
        );
        let has_libkrun = [
            "/usr/lib/libkrun.so.1",
            "/usr/lib64/libkrun.so.1",
            "/usr/lib/x86_64-linux-gnu/libkrun.so.1",
            "/usr/lib/aarch64-linux-gnu/libkrun.so.1",
            "/usr/local/lib/libkrun.so.1",
        ]
        .iter()
        .any(|p| Path::new(p).exists());
        ensure!(
            has_libkrun,
            "Local VM Workstation on Linux requires libkrun.so.1 installed on the host"
        );
        Ok(())
    }

    #[cfg(not(target_os = "linux"))]
    fn check_prerequisites() -> Result<()> {
        bail!("LibkrunKvmSubstrate is only supported on Linux with /dev/kvm")
    }

    #[cfg(target_os = "linux")]
    fn prepare_persistent_rootfs(rootfs: &Path, network_enabled: bool) -> Result<()> {
        // Idempotently ensure base FHS and Alan mountpoint directories exist inside the
        // persistent `disk/data/rootfs/` tree without ever deleting user-installed files.
        for sub in [
            "bin",
            "sbin",
            "dev",
            "proc",
            "sys",
            "tmp",
            "run",
            "etc",
            "usr",
            "var",
            "opt",
            "root",
            "mnt",
            "mnt/personal",
            "personal",
            "var/lib/alan-cache",
            "var/lib/alan-browser-profile",
        ] {
            std::fs::create_dir_all(rootfs.join(sub))?;
        }
        let sbin = rootfs.join("sbin");
        write_executable_atomic(
            &sbin.join("alan-busybox"),
            crate::cow_workspaces::embedded_guest_busybox(),
        )?;
        write_executable_atomic(
            &sbin.join("alan-mount"),
            crate::cow_workspaces::embedded_guest_mount_helper(),
        )?;
        std::fs::write(sbin.join("alan-boot.sh"), LIBKRUN_GUEST_BOOT_SH)?;
        // `alan-guest-mount` invokes `/bin/sh /start` after mounting Guest FUSE and dropping caps.
        std::fs::write(rootfs.join("start"), LIBKRUN_GUEST_AGENT_LOOP_SH)?;
        if network_enabled {
            let guest_resolv = rootfs.join("etc/resolv.conf");
            if !guest_resolv.exists()
                && let Ok(host_resolv) = std::fs::read("/etc/resolv.conf")
            {
                let _ = std::fs::write(&guest_resolv, host_resolv);
            }
        }
        Ok(())
    }

    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn build_unshare_launch_args(spec: &VmLaunchSpec) -> Vec<std::ffi::OsString> {
        let mut args: Vec<std::ffi::OsString> =
            vec!["--user".into(), "--map-root-user".into(), "--mount".into()];
        if !spec.network_enabled {
            args.push("--net".into());
        }
        args.extend([
            "/usr/bin/python3".into(),
            "-IS".into(),
            "-c".into(),
            LIBKRUN_PERSISTENT_BOOTSTRAP_PY.into(),
            spec.rootfs_dir.as_os_str().to_os_string(),
            spec.personal_dir.as_os_str().to_os_string(),
            spec.cache_dir.as_os_str().to_os_string(),
            spec.browser_profile_dir.as_os_str().to_os_string(),
            spec.disk_image_path.as_os_str().to_os_string(),
            spec.cpus.to_string().into(),
            spec.memory_mib.to_string().into(),
            if spec.network_enabled { "1" } else { "0" }.into(),
        ]);
        if let Some(ap_sock) = &spec.projection_ap_socket {
            args.push(ap_sock.as_os_str().to_os_string());
        }
        args
    }

    #[cfg(target_os = "linux")]
    async fn spawn_channel(spec: &VmLaunchSpec) -> Result<FramedGuestChannel> {
        ensure!(
            spec.rootfs_dir.is_dir(),
            "libkrun persistent rootfs directory missing: {}",
            spec.rootfs_dir.display()
        );
        Self::prepare_persistent_rootfs(&spec.rootfs_dir, spec.network_enabled)?;

        let mut launch = Command::new("/usr/bin/unshare");
        launch.args(Self::build_unshare_launch_args(spec));
        launch.current_dir("/").env_clear();

        FramedGuestChannel::spawn(launch).await
    }

    #[cfg(target_os = "linux")]
    async fn ensure_healthy_channel(
        session: &mut LiveLibkrunSession,
        pid_slot: &AtomicU32,
        suspended_slot: &AtomicBool,
    ) -> Result<()> {
        if session.channel.needs_restart() {
            pid_slot.store(0, Ordering::Release);
            session.channel.kill_and_wait(session.suspended).await;
            session.suspended = false;
            suspended_slot.store(false, Ordering::Release);
            session.channel = Self::spawn_channel(&session.spec)
                .await
                .context("recover libkrun persistent VM session after timeout/cancellation")?;
            pid_slot.store(session.channel.pid(), Ordering::Release);
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn get_session_entry(
        &self,
        vm_id: &str,
    ) -> Result<(
        Arc<AtomicU32>,
        Arc<AtomicBool>,
        Arc<tokio::sync::Mutex<LiveLibkrunSession>>,
    )> {
        let guard = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = guard
            .get(vm_id)
            .with_context(|| format!("libkrun VM `{vm_id}` is not running"))?;
        Ok((
            Arc::clone(&entry.pid),
            Arc::clone(&entry.suspended),
            Arc::clone(&entry.session),
        ))
    }

    #[cfg(target_os = "linux")]
    async fn wait_until_stopped(pid: u32) -> Result<()> {
        let stat_path = format!("/proc/{pid}/stat");
        let deadline = tokio::time::Instant::now() + GUEST_SUSPEND_POLL_TIMEOUT;
        while tokio::time::Instant::now() < deadline {
            if let Ok(stat) = std::fs::read_to_string(&stat_path)
                && let Some((_, rest)) = stat.rsplit_once(')')
                && let Some(state) = rest.split_whitespace().next()
                && matches!(state, "T" | "t")
            {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        bail!("timed out waiting for libkrun VM pid {pid} to enter stopped state after SIGSTOP")
    }
}

#[async_trait]
impl VmSubstrate for LibkrunKvmSubstrate {
    fn probe(&self) -> VmBackendProbe {
        match Self::check_prerequisites() {
            Ok(()) => VmBackendProbe {
                backend: VmBackendKind::LibkrunKvm,
                available: true,
                detail: "accessible /dev/kvm + unprivileged userns + libkrun.so.1 + guest rootfs"
                    .to_string(),
            },
            Err(err) => VmBackendProbe {
                backend: VmBackendKind::LibkrunKvm,
                available: false,
                detail: err.to_string(),
            },
        }
    }

    fn projection_bridge_mode(&self) -> ProjectionBridgeMode {
        ProjectionBridgeMode::HostListen
    }

    #[cfg(target_os = "linux")]
    async fn start(&self, spec: &VmLaunchSpec) -> Result<VmInstanceHandle> {
        Self::check_prerequisites()?;
        let channel = Self::spawn_channel(spec).await?;
        let pid = channel.pid();
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(
                spec.vm_id.clone(),
                LiveLibkrunEntry {
                    pid: Arc::new(AtomicU32::new(pid)),
                    suspended: Arc::new(AtomicBool::new(false)),
                    session: Arc::new(tokio::sync::Mutex::new(LiveLibkrunSession {
                        spec: spec.clone(),
                        channel,
                        suspended: false,
                    })),
                },
            );
        Ok(VmInstanceHandle {
            backend: VmBackendKind::LibkrunKvm,
            vm_id: spec.vm_id.clone(),
            pid: Some(pid),
            detail: format!(
                "linux-kvm libkrun persistent VM `{}` (pid={pid})",
                spec.vm_id
            ),
        })
    }

    #[cfg(not(target_os = "linux"))]
    async fn start(&self, _spec: &VmLaunchSpec) -> Result<VmInstanceHandle> {
        Self::check_prerequisites()?;
        unreachable!()
    }

    async fn exec(&self, handle: &VmInstanceHandle, command: &str) -> Result<VmExecOutput> {
        self.exec_with_timeout(handle, command, None).await
    }

    #[cfg(target_os = "linux")]
    async fn exec_with_timeout(
        &self,
        handle: &VmInstanceHandle,
        command: &str,
        timeout: Option<Duration>,
    ) -> Result<VmExecOutput> {
        let (pid_slot, suspended_slot, session_arc) = self.get_session_entry(&handle.vm_id)?;
        let mut session = session_arc.lock().await;
        ensure!(
            !session.suspended,
            "libkrun VM `{}` is currently suspended for snapshot",
            handle.vm_id
        );
        Self::ensure_healthy_channel(&mut session, &pid_slot, &suspended_slot).await?;
        session.channel.exec(&handle.vm_id, command, timeout).await
    }

    #[cfg(not(target_os = "linux"))]
    async fn exec_with_timeout(
        &self,
        _handle: &VmInstanceHandle,
        _command: &str,
        _timeout: Option<Duration>,
    ) -> Result<VmExecOutput> {
        Self::check_prerequisites()?;
        unreachable!()
    }

    #[cfg(target_os = "linux")]
    async fn suspend_for_snapshot(&self, handle: &VmInstanceHandle) -> Result<()> {
        let out = self.exec(handle, "sync").await?;
        ensure!(
            out.exit_code == 0,
            "libkrun guest sync before snapshot failed (exit={})",
            out.exit_code
        );
        let (_, suspended_slot, session_arc) = self.get_session_entry(&handle.vm_id)?;
        let pid = {
            let mut session = session_arc.lock().await;
            ensure!(
                !session.suspended,
                "libkrun VM `{}` is already suspended",
                handle.vm_id
            );
            let pid = session.channel.pid();
            signal_process_group(pid, libc::SIGSTOP)?;
            session.suspended = true;
            suspended_slot.store(true, Ordering::Release);
            pid
        };
        if let Err(err) = Self::wait_until_stopped(pid).await {
            let _ = signal_process_group(pid, libc::SIGCONT);
            let mut session = session_arc.lock().await;
            session.suspended = false;
            suspended_slot.store(false, Ordering::Release);
            return Err(err);
        }
        Ok(())
    }

    #[cfg(not(target_os = "linux"))]
    async fn suspend_for_snapshot(&self, _handle: &VmInstanceHandle) -> Result<()> {
        Self::check_prerequisites()?;
        unreachable!()
    }

    #[cfg(target_os = "linux")]
    async fn resume_after_snapshot(&self, handle: &VmInstanceHandle) -> Result<()> {
        let (_, suspended_slot, session_arc) = self.get_session_entry(&handle.vm_id)?;
        {
            let mut session = session_arc.lock().await;
            if session.suspended {
                signal_process_group(session.channel.pid(), libc::SIGCONT)?;
                session.suspended = false;
                suspended_slot.store(false, Ordering::Release);
            }
        }
        let check = self.exec(handle, "true").await?;
        ensure!(
            check.exit_code == 0,
            "libkrun guest liveness probe after snapshot resume failed (exit={})",
            check.exit_code
        );
        Ok(())
    }

    #[cfg(not(target_os = "linux"))]
    async fn resume_after_snapshot(&self, _handle: &VmInstanceHandle) -> Result<()> {
        Self::check_prerequisites()?;
        unreachable!()
    }

    async fn stop(&self, handle: &VmInstanceHandle) -> Result<()> {
        #[cfg(target_os = "linux")]
        if let Some(entry) = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&handle.vm_id)
        {
            // Signal the process group lock-free first so any in-flight 600s `exec` unblocks
            // immediately, then reap the child under the per-VM mutex.
            kill_process_group_pid_sync(&entry.pid, Some(&entry.suspended));
            let mut session = entry.session.lock().await;
            session.channel.kill_and_wait(session.suspended).await;
            session.suspended = false;
        }
        let _ = handle;
        Ok(())
    }

    fn stop_sync_on_drop(&self, handle: &VmInstanceHandle) {
        #[cfg(target_os = "linux")]
        if let Some(entry) = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&handle.vm_id)
        {
            kill_process_group_pid_sync(&entry.pid, Some(&entry.suspended));
            if let Ok(mut session) = entry.session.try_lock() {
                session.channel.kill_sync(session.suspended);
                session.suspended = false;
            }
        }
        let _ = handle;
    }

    async fn delete(&self, vm_id: &str) -> Result<()> {
        #[cfg(target_os = "linux")]
        if let Some(entry) = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(vm_id)
        {
            kill_process_group_pid_sync(&entry.pid, Some(&entry.suspended));
            let mut session = entry.session.lock().await;
            session.channel.kill_and_wait(session.suspended).await;
            session.suspended = false;
        }
        let _ = vm_id;
        Ok(())
    }
}

#[cfg(any(target_os = "linux", test))]
pub(crate) const LIBKRUN_GUEST_BOOT_SH: &str = r#"set -e
if [ ! -e /bin/sh ]; then
    /sbin/alan-busybox --install -s /bin
fi
/sbin/alan-busybox mount -t virtiofs personal /personal
/sbin/alan-busybox mount -t virtiofs alan_cache /var/lib/alan-cache
/sbin/alan-busybox mount -t virtiofs alan_browser /var/lib/alan-browser-profile
if [ "$1" = "--offline" ]; then
    /sbin/alan-busybox mkdir -p /mnt/personal
    /sbin/alan-busybox mount -t virtiofs personal /mnt/personal
else
    (
        i=0
        while [ "$i" -lt 200 ]; do
            if grep -q '^[^ ]* /mnt fuse' /proc/mounts 2>/dev/null \
                && [ -d /mnt/personal ] \
                && [ ! /mnt/personal -ef /personal ]; then
                if /sbin/alan-busybox mount --bind /personal /mnt/personal 2>/dev/null; then
                    exit 0
                fi
            fi
            /sbin/alan-busybox sleep 0.1
            i=$((i + 1))
        done
        exit 1
    ) &
    ALAN_MOUNT_HELPER_PID=$!
    export ALAN_MOUNT_HELPER_PID
fi
exec /sbin/alan-mount "$1"
"#;

/// Byte-length framed POSIX shell execution loop run inside persistent Workstation VM guests.
///
/// Shared across Linux KVM (`libkrun`) and macOS Apple Silicon (`apple/container`) after their
/// controlled initialization phase drops all Linux capabilities and sets `NoNewPrivs=1`.
/// Timeouts and host cancellations terminate and reap the isolated guest process group atomically
/// so no descendant can outlive a command.
pub(crate) const LIBKRUN_GUEST_AGENT_LOOP_SH: &str = r#"if [ -n "${ALAN_MOUNT_HELPER_PID:-}" ]; then
    i=0
    while [ "$i" -lt 200 ]; do
        if [ "${ALAN_GUEST_MNT_PERSONAL:-/mnt/personal}" -ef "${ALAN_GUEST_WORKDIR:-/personal}" ] && { [ ! -e "/proc/$ALAN_MOUNT_HELPER_PID/stat" ] || grep -q ') Z ' "/proc/$ALAN_MOUNT_HELPER_PID/stat" 2>/dev/null; }; then
            break
        fi
        sleep 0.1
        i=$((i + 1))
    done
    [ "${ALAN_GUEST_MNT_PERSONAL:-/mnt/personal}" -ef "${ALAN_GUEST_WORKDIR:-/personal}" ] || exit 114
    [ ! -e "/proc/$ALAN_MOUNT_HELPER_PID/stat" ] || grep -q ') Z ' "/proc/$ALAN_MOUNT_HELPER_PID/stat" 2>/dev/null || exit 115
fi
cd "${ALAN_GUEST_WORKDIR:-/personal}" || exit 1
printf 'alan-workstation-ready\n'
while IFS= read -r line; do
    [ -z "$line" ] && continue
    sentinel="${line%% *}"
    cmd_enc="${line#* }"
    cmd_enc="${cmd_enc#:}"
    tmp_base="${TMPDIR:-/tmp}"
    cmd_file="$tmp_base/alan-cmd-$$"
    out_file="$tmp_base/alan-out-$$"
    err_file="$tmp_base/alan-err-$$"
    out_snap="$tmp_base/alan-out-snap-$$"
    err_snap="$tmp_base/alan-err-snap-$$"
    printf '%b' "$cmd_enc" > "$cmd_file"
    rc=0
    if [ -x /bin/bash ]; then
        /bin/bash "$cmd_file" >"$out_file" 2>"$err_file" </dev/null || rc=$?
    else
        /bin/sh "$cmd_file" >"$out_file" 2>"$err_file" </dev/null || rc=$?
    fi
    dd bs=65536 count=512 if="$out_file" of="$out_snap" 2>/dev/null || : > "$out_snap"
    dd bs=65536 count=512 if="$err_file" of="$err_snap" 2>/dev/null || : > "$err_snap"
    out_len=$(wc -c < "$out_snap" | tr -d ' ')
    err_len=$(wc -c < "$err_snap" | tr -d ' ')
    printf '%s %d %d %d\n' "$sentinel" "$rc" "$out_len" "$err_len"
    cat "$out_snap"
    cat "$err_snap"
    rm -f "$cmd_file" "$out_file" "$err_file" "$out_snap" "$err_snap"
done
"#;

#[cfg(any(target_os = "linux", test))]
pub(crate) const LIBKRUN_PERSISTENT_BOOTSTRAP_PY: &str = r#"
import ctypes as c, os, sys
KRUN_TSI_HIJACK_INET = 1 << 0
lib = c.CDLL("libkrun.so.1")
def checked(r):
    if r < 0:
        raise SystemExit(f"libkrun call failed: {r}")
    return r
checked(lib.krun_set_log_level(1))
ctx = checked(lib.krun_create_ctx())
checked(lib.krun_set_vm_config(ctx, int(sys.argv[6]), int(sys.argv[7])))
checked(lib.krun_disable_implicit_vsock(ctx))
checked(lib.krun_set_root(ctx, os.fsencode(sys.argv[1])))
checked(lib.krun_add_virtiofs(ctx, b"personal", os.fsencode(sys.argv[2])))
checked(lib.krun_add_virtiofs(ctx, b"alan_cache", os.fsencode(sys.argv[3])))
checked(lib.krun_add_virtiofs(ctx, b"alan_browser", os.fsencode(sys.argv[4])))
checked(lib.krun_add_disk(ctx, b"alandisk", os.fsencode(sys.argv[5]), False))
network_enabled = sys.argv[8] == "1"
ap_sock = sys.argv[9] if len(sys.argv) >= 10 else None
mode = b"--offline"
if network_enabled or ap_sock is not None:
    tsi_features = KRUN_TSI_HIJACK_INET if network_enabled else 0
    checked(lib.krun_add_vsock(ctx, tsi_features))
if ap_sock is not None:
    checked(lib.krun_add_vsock_port(ctx, 9100, os.fsencode(ap_sock)))
    mode = b"--vsock"
args = (c.c_char_p * 4)(b"sh", b"/sbin/alan-boot.sh", mode, None)
env = (c.c_char_p * 2)(b"PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin", None)
checked(lib.krun_set_exec(ctx, b"/sbin/alan-busybox", args, env))
checked(lib.krun_start_enter(ctx))
sys.exit(125)
"#;
