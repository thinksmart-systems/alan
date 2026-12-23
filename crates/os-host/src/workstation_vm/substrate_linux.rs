#![cfg_attr(
    target_os = "linux",
    allow(
        unsafe_code,
        reason = "Linux process-group SIGSTOP/SIGCONT/SIGKILL for crash-consistent online VM snapshots"
    )
)]
//! Linux KVM / `libkrun` persistent Workstation VM substrate and byte-length framed guest exec
//! protocol (ADR-0067 / ADR-0073).
//!
//! The guest root filesystem is backed by the managed persistent `disk/data/rootfs/` directory
//! (never recreated or wiped on boot) so packages, configs, and binaries installed outside
//! `/personal` persist across `stop`/`boot` cycles and are atomically captured and restored by
//! CoW snapshots and rollbacks.

#[cfg(target_os = "linux")]
use std::collections::HashMap;
#[cfg(target_os = "linux")]
use std::path::Path;
#[cfg(target_os = "linux")]
use std::process::Stdio;
#[cfg(target_os = "linux")]
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::time::Duration;

#[cfg(any(target_os = "linux", test))]
use anyhow::Context;
#[cfg(any(target_os = "linux", test))]
use anyhow::ensure;
use anyhow::{Result, bail};
use async_trait::async_trait;
#[cfg(any(target_os = "linux", test))]
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt};
#[cfg(target_os = "linux")]
use tokio::process::Command;

use super::host_projection::ProjectionBridgeMode;
use super::substrate::{
    VmBackendKind, VmBackendProbe, VmExecOutput, VmInstanceHandle, VmLaunchSpec, VmSubstrate,
};

/// Maximum single-stream output captured per framed guest command (32 MiB).
#[cfg(any(target_os = "linux", test))]
const MAX_GUEST_EXEC_STREAM_BYTES: usize = 32 * 1024 * 1024;
/// Startup readiness line emitted once by the guest agent loop after mounting persistent volumes.
#[cfg(any(target_os = "linux", test))]
pub(crate) const GUEST_READY_MARKER: &str = "alan-workstation-ready";
#[cfg(target_os = "linux")]
const GUEST_BOOT_TIMEOUT: Duration = Duration::from_secs(20);
#[cfg(target_os = "linux")]
const GUEST_SUSPEND_POLL_TIMEOUT: Duration = Duration::from_secs(2);

/// Encode one guest command onto a single wire line `<sentinel> :<escaped>\n` decoded via
/// POSIX `printf '%b'` inside the guest agent loop.
///
/// Escapes `\`, `\n`, and `\r` so arbitrary multi-line shell commands, leading/trailing spaces,
/// quotes, and `%` characters cross the pipe verbatim with zero octal ambiguity.
#[cfg(any(target_os = "linux", test))]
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
///
/// Framing completion by exact byte counts guarantees commands whose output omits a trailing
/// newline (e.g. `printf foo`) or prints text resembling a sentinel terminate cleanly and
/// preserve exact stdout/stderr boundaries.
#[cfg(any(target_os = "linux", test))]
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
    ensure!(n > 0, "libkrun guest closed stdout unexpectedly");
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

#[cfg(target_os = "linux")]
struct LiveLibkrunSession {
    child: tokio::process::Child,
    pid: u32,
    stdin: tokio::process::ChildStdin,
    stdout: tokio::io::BufReader<tokio::process::ChildStdout>,
    suspended: bool,
}

/// Linux KVM / `libkrun` persistent Workstation VM backend (ADR-0067 / ADR-0073).
#[derive(Clone, Default)]
pub struct LibkrunKvmSubstrate {
    #[cfg(target_os = "linux")]
    sessions: Arc<tokio::sync::Mutex<HashMap<String, LiveLibkrunSession>>>,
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
    fn prepare_persistent_rootfs(rootfs: &Path) -> Result<()> {
        use std::os::unix::fs::PermissionsExt;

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
            "personal",
            "var/lib/alan-cache",
            "var/lib/alan-browser-profile",
        ] {
            std::fs::create_dir_all(rootfs.join(sub))?;
        }
        let sbin = rootfs.join("sbin");
        let busybox = sbin.join("alan-busybox");
        std::fs::write(&busybox, crate::cow_workspaces::embedded_guest_busybox())?;
        std::fs::set_permissions(&busybox, std::fs::Permissions::from_mode(0o555))?;
        let mount_bin = sbin.join("alan-mount");
        std::fs::write(
            &mount_bin,
            crate::cow_workspaces::embedded_guest_mount_helper(),
        )?;
        std::fs::set_permissions(&mount_bin, std::fs::Permissions::from_mode(0o555))?;
        std::fs::write(sbin.join("alan-boot.sh"), LIBKRUN_GUEST_BOOT_SH)?;
        // `alan-guest-mount` invokes `/bin/sh /start` after mounting Guest FUSE and dropping caps.
        std::fs::write(rootfs.join("start"), LIBKRUN_GUEST_AGENT_LOOP_SH)?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn signal_process_group(pid: u32, sig: libc::c_int) -> Result<()> {
        let pgid = i32::try_from(pid).context("libkrun VM pid exceeds pid_t")?;
        // SAFETY: `pgid` was launched with `process_group(0)` so `-pgid` targets only this VM's
        // isolated process group.
        let rc = unsafe { libc::kill(-pgid, sig) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            return Err(err)
                .with_context(|| format!("signal {sig} to libkrun process group {pid}"));
        }
        Ok(())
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
        ensure!(
            spec.rootfs_dir.is_dir(),
            "libkrun persistent rootfs directory missing: {}",
            spec.rootfs_dir.display()
        );
        Self::check_prerequisites()?;
        Self::prepare_persistent_rootfs(&spec.rootfs_dir)?;

        let mut launch = Command::new("/usr/bin/unshare");
        launch.args(["--user", "--map-root-user", "--mount"]);
        if !spec.network_enabled {
            launch.arg("--net");
        }
        launch
            .args([
                "/usr/bin/python3",
                "-IS",
                "-c",
                LIBKRUN_PERSISTENT_BOOTSTRAP_PY,
            ])
            .arg(&spec.rootfs_dir)
            .arg(&spec.personal_dir)
            .arg(&spec.cache_dir)
            .arg(&spec.browser_profile_dir)
            .arg(&spec.disk_image_path)
            .arg(spec.cpus.to_string())
            .arg(spec.memory_mib.to_string());
        if let Some(ap_sock) = &spec.projection_ap_socket {
            launch.arg(ap_sock);
        }

        // Isolate the VM into its own process group so `suspend_for_snapshot` can atomically
        // freeze all vCPU and VirtioFS threads via `SIGSTOP` on `-pgid`.
        launch.process_group(0);

        let mut child = launch
            .current_dir("/")
            .env_clear()
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("launch rootless libkrun persistent Workstation VM")?;
        let pid = child.id().context("missing libkrun VM process pid")?;
        let stdin = child.stdin.take().context("missing libkrun stdin")?;
        let stdout = child.stdout.take().context("missing libkrun stdout")?;
        let mut reader = tokio::io::BufReader::new(stdout);

        // Confirm live guest execution before reporting `linux-kvm` running (container-execution-arena).
        let mut ready_line = String::new();
        let ready =
            tokio::time::timeout(GUEST_BOOT_TIMEOUT, reader.read_line(&mut ready_line)).await;
        match ready {
            Ok(Ok(n)) if n > 0 && ready_line.trim() == GUEST_READY_MARKER => {}
            _ => {
                let _ = Self::signal_process_group(pid, libc::SIGKILL);
                let _ = child.kill().await;
                let out = child.wait_with_output().await.ok();
                let stderr = out
                    .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_string())
                    .unwrap_or_default();
                bail!(
                    "libkrun KVM guest failed readiness handshake (got {:?}, stderr: {})",
                    ready_line.trim(),
                    stderr
                );
            }
        }

        self.sessions.lock().await.insert(
            spec.vm_id.clone(),
            LiveLibkrunSession {
                child,
                pid,
                stdin,
                stdout: reader,
                suspended: false,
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

    #[cfg(target_os = "linux")]
    async fn exec(&self, handle: &VmInstanceHandle, command: &str) -> Result<VmExecOutput> {
        use tokio::io::AsyncWriteExt;

        let sentinel = format!("__ALAN_DONE_{}__", uuid::Uuid::new_v4().simple());
        let wire_line = encode_guest_exec_wire_line(&sentinel, command)?;

        let mut sessions = self.sessions.lock().await;
        let session = sessions
            .get_mut(&handle.vm_id)
            .with_context(|| format!("libkrun VM `{}` is not running", handle.vm_id))?;
        ensure!(
            !session.suspended,
            "libkrun VM `{}` is currently suspended for snapshot",
            handle.vm_id
        );

        session.stdin.write_all(wire_line.as_bytes()).await?;
        session.stdin.flush().await?;
        read_framed_guest_exec_response(&mut session.stdout, &sentinel).await
    }

    #[cfg(not(target_os = "linux"))]
    async fn exec(&self, _handle: &VmInstanceHandle, _command: &str) -> Result<VmExecOutput> {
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
        let pid = {
            let mut sessions = self.sessions.lock().await;
            let session = sessions
                .get_mut(&handle.vm_id)
                .with_context(|| format!("libkrun VM `{}` is not running", handle.vm_id))?;
            ensure!(
                !session.suspended,
                "libkrun VM `{}` is already suspended",
                handle.vm_id
            );
            Self::signal_process_group(session.pid, libc::SIGSTOP)?;
            session.suspended = true;
            session.pid
        };
        if let Err(err) = Self::wait_until_stopped(pid).await {
            let _ = Self::signal_process_group(pid, libc::SIGCONT);
            if let Some(session) = self.sessions.lock().await.get_mut(&handle.vm_id) {
                session.suspended = false;
            }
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
        {
            let mut sessions = self.sessions.lock().await;
            let session = sessions
                .get_mut(&handle.vm_id)
                .with_context(|| format!("libkrun VM `{}` is not running", handle.vm_id))?;
            if session.suspended {
                Self::signal_process_group(session.pid, libc::SIGCONT)?;
                session.suspended = false;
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
        if let Some(mut session) = self.sessions.lock().await.remove(&handle.vm_id) {
            if session.suspended {
                let _ = Self::signal_process_group(session.pid, libc::SIGCONT);
            }
            let _ = Self::signal_process_group(session.pid, libc::SIGKILL);
            let _ = session.child.kill().await;
            let _ = session.child.wait().await;
        }
        let _ = handle;
        Ok(())
    }

    fn stop_sync_on_drop(&self, handle: &VmInstanceHandle) {
        #[cfg(target_os = "linux")]
        if let Ok(mut guard) = self.sessions.try_lock()
            && let Some(mut session) = guard.remove(&handle.vm_id)
        {
            if session.suspended {
                let _ = Self::signal_process_group(session.pid, libc::SIGCONT);
            }
            let _ = Self::signal_process_group(session.pid, libc::SIGKILL);
            let _ = session.child.start_kill();
        }
        let _ = handle;
    }

    async fn delete(&self, vm_id: &str) -> Result<()> {
        #[cfg(target_os = "linux")]
        if let Some(mut session) = self.sessions.lock().await.remove(vm_id) {
            if session.suspended {
                let _ = Self::signal_process_group(session.pid, libc::SIGCONT);
            }
            let _ = Self::signal_process_group(session.pid, libc::SIGKILL);
            let _ = session.child.kill().await;
            let _ = session.child.wait().await;
        }
        let _ = vm_id;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
const LIBKRUN_GUEST_BOOT_SH: &str = r#"set -e
if [ ! -e /bin/sh ]; then
    /sbin/alan-busybox --install -s /bin
fi
/sbin/alan-busybox mount -t virtiofs personal /personal
/sbin/alan-busybox mount -t virtiofs alan_cache /var/lib/alan-cache
/sbin/alan-busybox mount -t virtiofs alan_browser /var/lib/alan-browser-profile
exec /sbin/alan-mount "$1"
"#;

/// Byte-length framed POSIX shell execution loop run inside the Linux KVM guest.
///
/// Compiled on all Unix platforms so unit tests can execute the exact guest script against a real
/// `/bin/sh` child process on both macOS and Linux CI.
#[cfg(any(target_os = "linux", test))]
pub(crate) const LIBKRUN_GUEST_AGENT_LOOP_SH: &str = r#"cd "${ALAN_GUEST_WORKDIR:-/personal}" || exit 1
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
    printf '%b' "$cmd_enc" > "$cmd_file"
    rc=0
    /bin/sh "$cmd_file" >"$out_file" 2>"$err_file" || rc=$?
    out_len=$(wc -c < "$out_file" | tr -d ' ')
    err_len=$(wc -c < "$err_file" | tr -d ' ')
    printf '%s %d %d %d\n' "$sentinel" "$rc" "$out_len" "$err_len"
    cat "$out_file"
    cat "$err_file"
    rm -f "$cmd_file" "$out_file" "$err_file"
done
"#;

#[cfg(target_os = "linux")]
const LIBKRUN_PERSISTENT_BOOTSTRAP_PY: &str = r#"
import ctypes as c, os, sys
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
mode = b"--offline"
if len(sys.argv) >= 9:
    checked(lib.krun_add_vsock(ctx, 0))
    checked(lib.krun_add_vsock_port(ctx, 9100, os.fsencode(sys.argv[8])))
    mode = b"--vsock"
args = (c.c_char_p * 4)(b"sh", b"/sbin/alan-boot.sh", mode, None)
env = (c.c_char_p * 2)(b"PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin", None)
checked(lib.krun_set_exec(ctx, b"/sbin/alan-busybox", args, env))
checked(lib.krun_start_enter(ctx))
sys.exit(125)
"#;
