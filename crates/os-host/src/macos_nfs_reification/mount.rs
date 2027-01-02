//! A read-only macOS NFS projection belongs to the handle that created it.
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "macos")]
use std::time::{Duration, Instant};

use alan_ap::FileServer;
#[cfg(target_os = "macos")]
use anyhow::Context;
use anyhow::{Result, bail};

use super::nfs_server::{NfsLoopbackServer, NfsServerConfig};

#[cfg(target_os = "macos")]
const MOUNT_NFS_BIN: &str = "/sbin/mount_nfs";
#[cfg(target_os = "macos")]
const UMOUNT_BIN: &str = "/sbin/umount";
#[cfg(target_os = "macos")]
const UMOUNT_GRACE_TIMEOUT: Duration = Duration::from_secs(3);
#[cfg(target_os = "macos")]
const DROP_UMOUNT_GRACE_TIMEOUT: Duration = Duration::from_millis(500);

/// Build the canonical zero-root macOS `/sbin/mount_nfs` option string for loopback port `port`.
pub fn mount_nfs_options(port: u16) -> String {
    format!(
        "vers=3,tcp,port={port},mountport={port},rdonly,locallocks,nfc,noatime,actimeo=1,rsize=65536,wsize=65536,soft,intr,dumbtimer,timeo=300,retrans=6,mutejukebox,nobrowse"
    )
}

/// Live handle to one zero-root macOS loopback NFSv3 mount backed by an [`NfsLoopbackServer`].
///
/// Unmounts cleanly (`umount`, falling back to `umount -f`) before stopping the
/// loopback server on [`ReifiedMountHandle::unmount`] or [`Drop`].
pub struct ReifiedMountHandle {
    mount_point: PathBuf,
    port: u16,
    server: Option<NfsLoopbackServer>,
    mounted: Arc<AtomicBool>,
}

impl std::fmt::Debug for ReifiedMountHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReifiedMountHandle")
            .field("mount_point", &self.mount_point)
            .field("port", &self.port)
            .field("mounted", &self.is_mounted())
            .finish_non_exhaustive()
    }
}

impl ReifiedMountHandle {
    /// Start a loopback NFSv3 server exporting `file_server` and mount it read-only at `mount_point`.
    pub async fn mount_at(mount_point: PathBuf, file_server: Arc<dyn FileServer>) -> Result<Self> {
        Self::mount_at_with_config(mount_point, file_server, NfsServerConfig::default()).await
    }

    /// Start a loopback NFSv3 server with explicit `config` and mount it read-only at `mount_point`.
    pub async fn mount_at_with_config(
        mount_point: PathBuf,
        file_server: Arc<dyn FileServer>,
        config: NfsServerConfig,
    ) -> Result<Self> {
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (mount_point, file_server, config);
            bail!("zero-root macOS loopback NFSv3 reification is only supported on macOS");
        }

        #[cfg(target_os = "macos")]
        {
            let created_dir = !mount_point.exists();
            fs::create_dir_all(&mount_point)
                .with_context(|| format!("create reified mount point {}", mount_point.display()))?;
            set_private_dir_mode(&mount_point);

            let server = match NfsLoopbackServer::start_with_config(file_server, config).await {
                Ok(server) => server,
                Err(err) => {
                    if created_dir {
                        let _ = fs::remove_dir(&mount_point);
                    }
                    return Err(err);
                }
            };
            let port = server.port();
            let options = mount_nfs_options(port);

            let output = tokio::process::Command::new(MOUNT_NFS_BIN)
                .arg("-o")
                .arg(&options)
                .arg("127.0.0.1:/")
                .arg(&mount_point)
                .output()
                .await;

            match output {
                Ok(out) if out.status.success() => Ok(Self {
                    mount_point,
                    port,
                    server: Some(server),
                    mounted: Arc::new(AtomicBool::new(true)),
                }),
                Ok(out) => {
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    server.shutdown().await;
                    if created_dir {
                        let _ = fs::remove_dir(&mount_point);
                    }
                    bail!(
                        "mount_nfs failed for {} (status {}): stderr=`{}` stdout=`{}`",
                        mount_point.display(),
                        out.status,
                        stderr,
                        stdout
                    );
                }
                Err(err) => {
                    server.shutdown().await;
                    if created_dir {
                        let _ = fs::remove_dir(&mount_point);
                    }
                    Err(err).with_context(|| {
                        format!(
                            "execute {MOUNT_NFS_BIN} for mount point {}",
                            mount_point.display()
                        )
                    })
                }
            }
        }
    }

    /// Host filesystem path where the aP namespace is reified.
    pub fn mount_point(&self) -> &Path {
        &self.mount_point
    }

    /// Loopback TCP port serving MOUNT v3 and NFS v3 for this mount.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Whether this handle believes the mount is currently active.
    pub fn is_mounted(&self) -> bool {
        self.mounted.load(Ordering::Acquire)
    }

    /// Unmount cleanly (`umount`, falling back to `umount -f`), stop the server, and remove the dir.
    pub async fn unmount(mut self) -> Result<()> {
        let was_mounted = self.mounted.swap(false, Ordering::AcqRel);
        let unmount_result = if was_mounted {
            unmount_path_async(&self.mount_point).await
        } else {
            Ok(())
        };
        if let Some(server) = self.server.take() {
            server.shutdown().await;
        }
        if unmount_result.is_ok() {
            let _ = fs::remove_dir(&self.mount_point);
        }
        unmount_result
    }
}

impl Drop for ReifiedMountHandle {
    fn drop(&mut self) {
        if self.mounted.swap(false, Ordering::AcqRel) {
            let unmount_ok = unmount_path_sync(&self.mount_point, true).is_ok();
            if let Some(server) = self.server.take() {
                server.signal_shutdown();
                drop(server);
            }
            if unmount_ok {
                let _ = fs::remove_dir(&self.mount_point);
            }
        } else if let Some(server) = self.server.take() {
            server.signal_shutdown();
            drop(server);
        }
    }
}

#[cfg(target_os = "macos")]
fn is_active_mountpoint_macos(dir: &Path) -> bool {
    let target = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let Ok(output) = std::process::Command::new("/sbin/mount").output() else {
        return true;
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let needle = format!(" on {} (", target.display());
    let raw_needle = format!(" on {} (", dir.display());
    stdout
        .lines()
        .any(|line| line.contains(&needle) || line.contains(&raw_needle))
}

#[cfg(target_os = "macos")]
async fn unmount_path_async(mount_point: &Path) -> Result<()> {
    let soft = tokio::time::timeout(
        UMOUNT_GRACE_TIMEOUT,
        tokio::process::Command::new(UMOUNT_BIN)
            .arg(mount_point)
            .output(),
    )
    .await;
    if let Ok(Ok(out)) = &soft
        && out.status.success()
    {
        return Ok(());
    }

    let forced = tokio::process::Command::new(UMOUNT_BIN)
        .arg("-f")
        .arg(mount_point)
        .output()
        .await
        .with_context(|| format!("execute {UMOUNT_BIN} -f {}", mount_point.display()))?;
    if forced.status.success() || !is_active_mountpoint_macos(mount_point) {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&forced.stderr).trim().to_string();
    bail!(
        "failed to unmount {} (umount -f status {}): {}",
        mount_point.display(),
        forced.status,
        stderr
    );
}

#[cfg(not(target_os = "macos"))]
async fn unmount_path_async(_mount_point: &Path) -> Result<()> {
    Ok(())
}

#[cfg(target_os = "macos")]
fn unmount_path_sync(mount_point: &Path, try_graceful_first: bool) -> Result<()> {
    if try_graceful_first
        && let Ok(mut child) = std::process::Command::new(UMOUNT_BIN)
            .arg(mount_point)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
    {
        let deadline = Instant::now() + DROP_UMOUNT_GRACE_TIMEOUT;
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(()),
                Ok(Some(_)) | Err(_) => break,
                Ok(None) if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    }

    let forced = std::process::Command::new(UMOUNT_BIN)
        .arg("-f")
        .arg(mount_point)
        .output()
        .with_context(|| format!("execute {UMOUNT_BIN} -f {}", mount_point.display()))?;
    if forced.status.success() || !is_active_mountpoint_macos(mount_point) {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&forced.stderr).trim().to_string();
    bail!(
        "failed to force-unmount {} (status {}): {}",
        mount_point.display(),
        forced.status,
        stderr
    );
}

#[cfg(not(target_os = "macos"))]
fn unmount_path_sync(_mount_point: &Path, _try_graceful_first: bool) -> Result<()> {
    Ok(())
}

#[cfg(target_os = "macos")]
fn set_private_dir_mode(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
}
