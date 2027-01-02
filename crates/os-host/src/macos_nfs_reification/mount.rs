//! Reify just one read-only aP namespace. The owner of the live handle is
//! the only cleanup authority. A reused path or an old PID proves nothing.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use alan_ap::FileServer;
use anyhow::Result;

use super::nfs_server::NfsServerConfig;

#[cfg(target_os = "macos")]
use {
    super::nfs_server::LocalServer,
    crate::local::endpoint::current_uid,
    anyhow::{Context, ensure},
    std::{
        fs,
        os::unix::fs::{DirBuilderExt, MetadataExt},
        time::{Duration, Instant},
    },
};

/// Owns one private read-only projection until explicit unmount or drop.
pub struct ReifiedMountHandle {
    mount_point: PathBuf,
    #[cfg(target_os = "macos")]
    created: Option<(u64, u64)>,
    #[cfg(target_os = "macos")]
    server: Option<LocalServer>,
}

impl std::fmt::Debug for ReifiedMountHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReifiedMountHandle")
            .field("mount_point", &self.mount_point)
            .finish_non_exhaustive()
    }
}

impl ReifiedMountHandle {
    /// Mount under an existing private directory owned by the current account.
    pub async fn mount_at(mount_point: PathBuf, file_server: Arc<dyn FileServer>) -> Result<Self> {
        Self::mount_at_with_config(mount_point, file_server, NfsServerConfig::default()).await
    }

    /// Mount with explicit snapshot and concurrency limits.
    pub async fn mount_at_with_config(
        mount_point: PathBuf,
        file_server: Arc<dyn FileServer>,
        config: NfsServerConfig,
    ) -> Result<Self> {
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (mount_point, file_server, config);
            anyhow::bail!("private read-only NFS projection unavailable outside macOS");
        }

        #[cfg(target_os = "macos")]
        {
            let mount_point = private_target(&mount_point).context(
                "NFS projection unavailable: use an empty directory under a private parent",
            )?;
            let server = LocalServer::start(file_server, config)
                .context("NFS projection unavailable: private Unix socket required")?;
            let socket = server.socket.display();
            let source = format!("<{socket}>:/");
            // Apple's mount_nfs uses AF_LOCAL for absolute ports and ticotsord.
            // There is intentionally no fallback to a network address.
            let options = format!(
                "vers=3,proto=ticotsord,port={socket},mountport={socket},rdonly,locallocks,nfc,noatime,actimeo=1,rsize=65536,wsize=65536,soft,intr,dumbtimer,timeo=30,retrans=2,retrycnt=0,mutejukebox,nobrowse"
            );
            let created = match fs::DirBuilder::new().mode(0o700).create(&mount_point) {
                Ok(()) => {
                    let meta = fs::symlink_metadata(&mount_point)?;
                    Some((meta.dev(), meta.ino()))
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    check_empty_target(&mount_point)?;
                    None
                }
                Err(err) => return Err(err.into()),
            };
            let handle = Self {
                mount_point,
                created,
                server: Some(server),
            };
            let output = tokio::time::timeout(
                Duration::from_secs(15),
                tokio::process::Command::new("/sbin/mount_nfs")
                    .args(["-o", &options, &source])
                    .arg(&handle.mount_point)
                    .kill_on_drop(true)
                    .output(),
            )
            .await
            .context("private NFS projection unavailable: mount timed out")?
            .context("private NFS projection unavailable: cannot execute mount_nfs")?;
            ensure!(
                output.status.success(),
                "private NFS projection unavailable ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
            ensure!(
                owns_mount(&handle.mount_point, &source)?,
                "private NFS projection unavailable: cannot verify mount identity"
            );
            Ok(handle)
        }
    }

    /// Absolute host path of this read-only projection.
    pub fn mount_point(&self) -> &Path {
        &self.mount_point
    }

    /// Stop only a projection that still matches this handle's private endpoint.
    pub async fn unmount(self) -> Result<()> {
        #[cfg(target_os = "macos")]
        {
            let (result, server) = tokio::task::spawn_blocking(move || {
                let mut handle = self;
                let result = handle.detach();
                (result, handle.server.take())
            })
            .await?;
            if let Some(server) = server {
                server.shutdown().await;
            }
            result
        }
        #[cfg(not(target_os = "macos"))]
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn detach(&self) -> Result<()> {
        let Some(server) = self.server.as_ref() else {
            return Ok(());
        };
        let source = format!("<{}>:/", server.socket.display());
        for force in [false, true] {
            if !owns_mount(&self.mount_point, &source)? {
                break;
            }
            let mut cmd = std::process::Command::new("/sbin/umount");
            if force {
                cmd.arg("-f");
            }
            let mut child = cmd
                .arg(&self.mount_point)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()?;
            let deadline = Instant::now() + Duration::from_millis(1_500);
            while child.try_wait()?.is_none() {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    child.wait()?;
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        ensure!(
            !owns_mount(&self.mount_point, &source)?,
            "could not unmount {}",
            self.mount_point.display()
        );
        if let Some(identity) = self.created
            && let Ok(meta) = fs::symlink_metadata(&self.mount_point)
            && meta.is_dir()
            && (meta.dev(), meta.ino()) == identity
        {
            fs::remove_dir(&self.mount_point)?;
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
impl Drop for ReifiedMountHandle {
    fn drop(&mut self) {
        if let Err(error) = self.detach() {
            tracing::warn!(%error, "left NFS projection untouched");
        }
    }
}

#[cfg(target_os = "macos")]
fn private_target(path: &Path) -> Result<PathBuf> {
    let path = std::path::absolute(path)?;
    let name = path.file_name().context("missing mount directory name")?;
    let parent = path
        .parent()
        .context("missing mount parent")?
        .canonicalize()?;
    let meta = fs::symlink_metadata(&parent)?;
    ensure!(
        meta.is_dir() && meta.uid() == current_uid() && meta.mode() & 0o077 == 0,
        "mount parent must be an owner-only directory"
    );
    let target = parent.join(name);
    match fs::symlink_metadata(&target) {
        Ok(_) => check_empty_target(&target)?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    Ok(target)
}

#[cfg(target_os = "macos")]
fn check_empty_target(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_dir() && meta.uid() == current_uid() && fs::read_dir(path)?.next().is_none(),
        "mount point must be an empty owned directory"
    );
    Ok(())
}

/// Read cached kernel mount identities, even when the server is shutting down.
/// Never issue a path-only unmount based on a marker, PID or failed lookup.
#[cfg(target_os = "macos")]
#[allow(
    unsafe_code,
    reason = "Darwin getfsstat provides cached kernel mount identities"
)]
fn owns_mount(path: &Path, source: &str) -> Result<bool> {
    // SAFETY: a null buffer with size zero requests the mounted filesystem count.
    let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
    ensure!(count > 0, "cannot read mount table");
    let mut mounts = Vec::<libc::statfs>::with_capacity(count as usize + 8);
    let bytes = i32::try_from(mounts.capacity() * size_of::<libc::statfs>())?;
    // SAFETY: the buffer has capacity for 'bytes', and the OS initializes only the
    // number of complete entries it returns. Reject errors or a truncated table.
    let count = unsafe { libc::getfsstat(mounts.as_mut_ptr(), bytes, libc::MNT_NOWAIT) };
    ensure!(
        count > 0 && (count as usize) < mounts.capacity(),
        "incomplete mount table"
    );
    // SAFETY: getfsstat initialized 'count' entries as checked above.
    unsafe { mounts.set_len(count as usize) };
    let matches = |name: &[libc::c_char], bytes: &[u8]| {
        name.iter()
            .take_while(|&&c| c != 0)
            .map(|&c| c as u8)
            .eq(bytes.iter().copied())
    };
    let mut owned = false;
    for mount in mounts {
        if matches(&mount.f_mntonname, path.as_os_str().as_encoded_bytes()) {
            ensure!(
                !owned
                    && mount.f_owner == current_uid()
                    && matches(&mount.f_fstypename, b"nfs")
                    && matches(&mount.f_mntfromname, source.as_bytes())
                    && mount.f_flags & libc::MNT_RDONLY as u32 != 0,
                "mount identity mismatch at {}",
                path.display()
            );
            owned = true;
        }
    }
    Ok(owned)
}
