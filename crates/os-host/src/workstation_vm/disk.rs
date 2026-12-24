#![allow(
    unsafe_code,
    reason = "OS CoW cloning (APFS clonefile, Linux FICLONE ioctl), SEEK_DATA/SEEK_HOLE, and POSIX flock"
)]
//! Managed dual-volume persistent private storage and CoW snapshot engine for Local VM Workstations.
//!
//! All VM private disks (`disk/image/private.img`), persistent VirtioFS personal/cache/browser
//! trees (`disk/data/{personal,cache,browser-profile}`), and snapshots live exclusively under
//! `System Store/workstations/<name>/`, never inside any Host project directory. Every CoW
//! snapshot (`clonefile(2)` on APFS, `FICLONE` on Linux, or `SEEK_DATA`/`SEEK_HOLE` sparse copy)
//! atomically captures and restores the entire `disk/` volume (both sparse block image and data tree).

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Default logical capacity for a new sparse persistent Workstation virtual disk image (20 GiB).
pub const DEFAULT_DISK_SIZE_BYTES: u64 = 20 * 1024 * 1024 * 1024;
/// Minimum allowed logical virtual disk image size (64 MiB).
pub const MIN_DISK_SIZE_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum allowed logical virtual disk image size (512 GiB).
pub const MAX_DISK_SIZE_BYTES: u64 = 512 * 1024 * 1024 * 1024;

const DISK_DIR: &str = "disk";
const DISK_IMAGE_DIR: &str = "image";
const DISK_IMAGE_FILE: &str = "private.img";
const DISK_DATA_DIR: &str = "data";
const PERSONAL_SUBDIR: &str = "personal";
const CACHE_SUBDIR: &str = "cache";
const BROWSER_PROFILE_SUBDIR: &str = "browser-profile";
const ROOTFS_SUBDIR: &str = "rootfs";
const SNAPSHOTS_DIR: &str = "snapshots";
const SNAPSHOT_META_FILE: &str = "snapshot.json";
const STAGING_DIR: &str = "staging";
const LOCK_FILE: &str = "workstation.lock";
const SPARSE_COPY_CHUNK_BYTES: usize = 64 * 1024;

/// Backing mechanism used to materialize a Workstation VM disk snapshot or restore.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiskCloneBacking {
    /// macOS APFS `clonefile(2)` atomic Copy-on-Write clone.
    ApfsClonefile,
    /// Linux `FICLONE` reflink Copy-on-Write clone (Btrfs/XFS).
    LinuxFiclone,
    /// Sparse-preserving recursive copy fallback (`SEEK_DATA`/`SEEK_HOLE` on ext4/tmpfs).
    SparseCopy,
}

impl DiskCloneBacking {
    /// Stable lowercase identifier for CLI and JSON output.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ApfsClonefile => "apfs_clonefile",
            Self::LinuxFiclone => "linux_ficlone",
            Self::SparseCopy => "sparse_copy",
        }
    }
}

/// Persisted metadata for one Workstation VM disk snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkstationSnapshotRecord {
    pub id: String,
    pub created_at_ms: u128,
    pub backing: DiskCloneBacking,
    pub disk_image_logical_bytes: u64,
    pub disk_image_allocated_bytes: u64,
    pub personal_data_bytes: u64,
    pub personal_file_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Measured usage of the active managed private disk volume (both sparse block image and data tree).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskUsage {
    /// Logical sparse capacity of `disk/image/private.img`.
    pub disk_image_logical_bytes: u64,
    /// Physical allocated bytes backing `disk/image/private.img`.
    pub disk_image_allocated_bytes: u64,
    /// Actual byte total of regular files stored inside `disk/data/` (`personal/`, `cache/`, `browser-profile/`).
    pub personal_data_bytes: u64,
    /// Count of regular files inside `disk/data/personal/`.
    pub personal_file_count: usize,
}

/// Paths inside one managed Workstation directory (`System Store/workstations/<name>/`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkstationDiskLayout {
    pub root: PathBuf,
    pub disk_dir: PathBuf,
    pub image_dir: PathBuf,
    pub image_path: PathBuf,
    pub data_dir: PathBuf,
    pub personal_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub browser_profile_dir: PathBuf,
    /// Persistent Linux KVM guest rootfs (`disk/data/rootfs/`), preserved across reboots and
    /// captured/restored atomically by snapshots and rollbacks.
    pub rootfs_dir: PathBuf,
    pub snapshots_dir: PathBuf,
    pub staging_dir: PathBuf,
    pub lock_path: PathBuf,
}

impl WorkstationDiskLayout {
    /// Construct the managed disk layout inside `workstation_root`.
    pub fn from_root(workstation_root: PathBuf) -> Self {
        let disk_dir = workstation_root.join(DISK_DIR);
        let image_dir = disk_dir.join(DISK_IMAGE_DIR);
        let data_dir = disk_dir.join(DISK_DATA_DIR);
        Self {
            image_path: image_dir.join(DISK_IMAGE_FILE),
            personal_dir: data_dir.join(PERSONAL_SUBDIR),
            cache_dir: data_dir.join(CACHE_SUBDIR),
            browser_profile_dir: data_dir.join(BROWSER_PROFILE_SUBDIR),
            rootfs_dir: data_dir.join(ROOTFS_SUBDIR),
            snapshots_dir: workstation_root.join(SNAPSHOTS_DIR),
            staging_dir: workstation_root.join(STAGING_DIR),
            lock_path: workstation_root.join(LOCK_FILE),
            disk_dir,
            image_dir,
            data_dir,
            root: workstation_root,
        }
    }

    /// Snapshot directory for `snapshot_id`.
    pub fn snapshot_dir(&self, snapshot_id: &str) -> PathBuf {
        self.snapshots_dir.join(snapshot_id)
    }

    /// Ensure the workstation root, staging, snapshot directories, and sparse private disk exist.
    pub fn ensure_provisioned(&self, disk_size_bytes: u64) -> Result<DiskUsage> {
        validate_disk_size(disk_size_bytes)?;
        ensure_private_dir(&self.root)?;
        ensure_private_dir(&self.snapshots_dir)?;
        ensure_private_dir(&self.staging_dir)?;

        if !self.disk_dir.exists() {
            let staged = self.staging_dir.join(format!("init-{}", Uuid::new_v4()));
            if let Err(err) = initialize_fresh_disk_tree(&staged, disk_size_bytes) {
                let _ = fs::remove_dir_all(&staged);
                return Err(err);
            }
            fs::rename(&staged, &self.disk_dir).with_context(|| {
                format!(
                    "activate initial workstation disk {}",
                    self.disk_dir.display()
                )
            })?;
        } else {
            ensure_not_symlink(&self.disk_dir)?;
            ensure_private_dir(&self.image_dir)?;
            ensure_private_dir(&self.data_dir)?;
            ensure_private_dir(&self.personal_dir)?;
            ensure_private_dir(&self.cache_dir)?;
            ensure_private_dir(&self.browser_profile_dir)?;
            ensure_private_dir(&self.rootfs_dir)?;
            if !self.image_path.exists() {
                create_sparse_image(&self.image_path, disk_size_bytes)?;
            } else {
                ensure_not_symlink(&self.image_path)?;
            }
        }
        self.measure_usage()
    }

    /// Measure current sparse image capacity/allocation and persistent `disk/data/` usage.
    pub fn measure_usage(&self) -> Result<DiskUsage> {
        if !self.disk_dir.exists() {
            return Ok(DiskUsage::default());
        }
        let image_meta = fs::symlink_metadata(&self.image_path)
            .with_context(|| format!("stat virtual disk {}", self.image_path.display()))?;
        ensure!(
            image_meta.is_file(),
            "workstation virtual disk is not a regular file: {}",
            self.image_path.display()
        );
        let (personal_file_count, _) = measure_dir_files(&self.personal_dir)?;
        let (_, personal_data_bytes) = measure_dir_files(&self.data_dir)?;
        Ok(DiskUsage {
            disk_image_logical_bytes: image_meta.len(),
            disk_image_allocated_bytes: image_meta.blocks().saturating_mul(512),
            personal_data_bytes,
            personal_file_count,
        })
    }

    /// Create an atomic CoW (or sparse-copy fallback) snapshot of the entire `disk/` volume.
    pub fn create_snapshot(
        &self,
        snapshot_id: &str,
        note: Option<String>,
    ) -> Result<WorkstationSnapshotRecord> {
        ensure!(
            self.disk_dir.is_dir() && self.image_path.is_file(),
            "workstation private disk is not initialized; boot the workstation first"
        );
        ensure_private_dir(&self.snapshots_dir)?;
        ensure_private_dir(&self.staging_dir)?;

        let final_dir = self.snapshot_dir(snapshot_id);
        ensure!(
            !final_dir.exists(),
            "snapshot `{snapshot_id}` already exists; choose a distinct snapshot name"
        );

        let stage_dir = self.staging_dir.join(format!("snap-{}", Uuid::new_v4()));
        ensure_private_dir(&stage_dir)?;
        let staged_disk = stage_dir.join(DISK_DIR);

        let backing = match clone_disk_volume(&self.disk_dir, &staged_disk) {
            Ok(backing) => backing,
            Err(err) => {
                let _ = fs::remove_dir_all(&stage_dir);
                return Err(err);
            }
        };

        let usage = self.measure_usage()?;
        let record = WorkstationSnapshotRecord {
            id: snapshot_id.to_string(),
            created_at_ms: now_ms(),
            backing,
            disk_image_logical_bytes: usage.disk_image_logical_bytes,
            disk_image_allocated_bytes: usage.disk_image_allocated_bytes,
            personal_data_bytes: usage.personal_data_bytes,
            personal_file_count: usage.personal_file_count,
            note,
        };
        if let Err(err) = write_json_atomic(
            &stage_dir.join(SNAPSHOT_META_FILE),
            &record,
            "workstation snapshot metadata",
        ) {
            let _ = fs::remove_dir_all(&stage_dir);
            return Err(err);
        }
        fs::rename(&stage_dir, &final_dir).with_context(|| {
            format!(
                "publish workstation snapshot `{snapshot_id}` at {}",
                final_dir.display()
            )
        })?;
        Ok(record)
    }

    /// Atomically roll back the active private disk volume to `snapshot_id`.
    ///
    /// Caller MUST hold an exclusive [`WorkstationLock`] ensuring no live VM has the disk open.
    pub fn rollback_to_snapshot(&self, snapshot_id: &str) -> Result<DiskUsage> {
        let snap_dir = self.snapshot_dir(snapshot_id);
        let snap_disk = snap_dir.join(DISK_DIR);
        ensure!(
            snap_dir.is_dir()
                && snap_disk.is_dir()
                && snap_disk
                    .join(DISK_IMAGE_DIR)
                    .join(DISK_IMAGE_FILE)
                    .is_file(),
            "unknown or incomplete workstation snapshot `{snapshot_id}`"
        );
        ensure_not_symlink(&snap_dir)?;
        ensure_not_symlink(&snap_disk)?;
        ensure_private_dir(&self.staging_dir)?;

        let staged_restore = self.staging_dir.join(format!("restore-{}", Uuid::new_v4()));
        if let Err(err) = clone_disk_volume(&snap_disk, &staged_restore) {
            let _ = fs::remove_dir_all(&staged_restore);
            return Err(err);
        }

        swap_disk_directory(&self.disk_dir, &staged_restore, &self.staging_dir)?;
        self.measure_usage()
    }

    /// Atomically reset the active private disk volume to a freshly provisioned sparse image.
    ///
    /// Caller MUST hold an exclusive [`WorkstationLock`] ensuring no live VM has the disk open.
    pub fn reset_disk(&self, disk_size_bytes: u64, purge_snapshots: bool) -> Result<DiskUsage> {
        validate_disk_size(disk_size_bytes)?;
        ensure_private_dir(&self.root)?;
        ensure_private_dir(&self.staging_dir)?;

        let staged_fresh = self.staging_dir.join(format!("reset-{}", Uuid::new_v4()));
        if let Err(err) = initialize_fresh_disk_tree(&staged_fresh, disk_size_bytes) {
            let _ = fs::remove_dir_all(&staged_fresh);
            return Err(err);
        }
        swap_disk_directory(&self.disk_dir, &staged_fresh, &self.staging_dir)?;

        if purge_snapshots && self.snapshots_dir.exists() {
            ensure_not_symlink(&self.snapshots_dir)?;
            fs::remove_dir_all(&self.snapshots_dir).with_context(|| {
                format!(
                    "purge workstation snapshots {}",
                    self.snapshots_dir.display()
                )
            })?;
            ensure_private_dir(&self.snapshots_dir)?;
        }
        self.measure_usage()
    }

    /// List all persisted snapshots sorted chronologically (oldest first).
    pub fn list_snapshots(&self) -> Result<Vec<WorkstationSnapshotRecord>> {
        if !self.snapshots_dir.exists() {
            return Ok(Vec::new());
        }
        let mut snapshots = Vec::new();
        for entry in fs::read_dir(&self.snapshots_dir)? {
            let entry = entry?;
            if entry.file_type()?.is_symlink() {
                continue;
            }
            let meta_path = entry.path().join(SNAPSHOT_META_FILE);
            let mut file = match OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&meta_path)
            {
                Ok(file) => file,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => {
                    return Err(err).with_context(|| {
                        format!("open snapshot metadata {}", meta_path.display())
                    });
                }
            };
            let mut raw = Vec::new();
            file.read_to_end(&mut raw)
                .with_context(|| format!("read snapshot metadata {}", meta_path.display()))?;
            let record: WorkstationSnapshotRecord = serde_json::from_slice(&raw)
                .with_context(|| format!("parse snapshot metadata {}", meta_path.display()))?;
            snapshots.push(record);
        }
        snapshots.sort_by_key(|snap| (snap.created_at_ms, snap.id.clone()));
        Ok(snapshots)
    }

    /// Acquire the non-blocking exclusive workstation storage/runtime lock.
    pub fn try_acquire_lock(&self) -> Result<WorkstationLock> {
        ensure_private_dir(&self.root)?;
        WorkstationLock::try_acquire(&self.lock_path)
    }

    /// Probe whether another process currently holds the workstation lock without creating it.
    pub fn is_locked(&self) -> Result<bool> {
        WorkstationLock::is_locked(&self.lock_path)
    }
}

/// Exclusive `flock(2)` guard serializing VM runtime, snapshot, rollback, and reset operations.
pub struct WorkstationLock {
    file: File,
}

impl WorkstationLock {
    fn try_acquire(path: &Path) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
            .with_context(|| format!("open workstation lock {}", path.display()))?;
        // SAFETY: `file` owns a valid open descriptor for the duration of the flock call.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            if matches!(err.raw_os_error(), Some(libc::EWOULDBLOCK)) {
                bail!("workstation is currently running or locked by another operation");
            }
            return Err(err).context("acquire workstation lock");
        }
        Ok(Self { file })
    }

    fn is_locked(path: &Path) -> Result<bool> {
        let file = match OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
        {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(err).context("probe workstation lock"),
        };
        // SAFETY: `file` owns a valid open descriptor for the non-blocking probe.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            // SAFETY: release the probe lock immediately before closing.
            unsafe {
                libc::flock(file.as_raw_fd(), libc::LOCK_UN);
            }
            Ok(false)
        } else {
            let err = std::io::Error::last_os_error();
            if matches!(err.raw_os_error(), Some(libc::EWOULDBLOCK)) {
                Ok(true)
            } else {
                Err(err).context("probe workstation lock")
            }
        }
    }
}

impl Drop for WorkstationLock {
    fn drop(&mut self) {
        // SAFETY: descriptor remains open until `self.file` drops after this method.
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

pub(crate) fn validate_disk_size(bytes: u64) -> Result<()> {
    ensure!(
        (MIN_DISK_SIZE_BYTES..=MAX_DISK_SIZE_BYTES).contains(&bytes),
        "virtual disk size {bytes} bytes out of allowed range ({MIN_DISK_SIZE_BYTES}..={MAX_DISK_SIZE_BYTES})"
    );
    Ok(())
}

fn initialize_fresh_disk_tree(disk_dir: &Path, disk_size_bytes: u64) -> Result<()> {
    ensure_private_dir(disk_dir)?;
    let image_dir = disk_dir.join(DISK_IMAGE_DIR);
    ensure_private_dir(&image_dir)?;
    let data_dir = disk_dir.join(DISK_DATA_DIR);
    ensure_private_dir(&data_dir)?;
    ensure_private_dir(&data_dir.join(PERSONAL_SUBDIR))?;
    ensure_private_dir(&data_dir.join(CACHE_SUBDIR))?;
    ensure_private_dir(&data_dir.join(BROWSER_PROFILE_SUBDIR))?;
    ensure_private_dir(&data_dir.join(ROOTFS_SUBDIR))?;
    create_sparse_image(&image_dir.join(DISK_IMAGE_FILE), disk_size_bytes)?;
    Ok(())
}

fn create_sparse_image(path: &Path, size_bytes: u64) -> Result<()> {
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .with_context(|| format!("create sparse virtual disk {}", path.display()))?;
    file.set_len(size_bytes)
        .with_context(|| format!("size sparse virtual disk {}", path.display()))?;
    file.sync_all()
        .with_context(|| format!("sync sparse virtual disk {}", path.display()))?;
    Ok(())
}

fn swap_disk_directory(active_disk: &Path, staged_new: &Path, staging_dir: &Path) -> Result<()> {
    if active_disk.exists() {
        ensure_not_symlink(active_disk)?;
        let backup = staging_dir.join(format!("old-{}", Uuid::new_v4()));
        fs::rename(active_disk, &backup)
            .with_context(|| format!("stage previous disk {}", active_disk.display()))?;
        if let Err(err) = fs::rename(staged_new, active_disk) {
            let _ = fs::rename(&backup, active_disk);
            let _ = fs::remove_dir_all(staged_new);
            return Err(err)
                .with_context(|| format!("activate restored disk at {}", active_disk.display()));
        }
        let _ = fs::remove_dir_all(&backup);
    } else {
        fs::rename(staged_new, active_disk)
            .with_context(|| format!("activate disk at {}", active_disk.display()))?;
    }
    Ok(())
}

fn clone_disk_volume(src: &Path, dst: &Path) -> Result<DiskCloneBacking> {
    ensure!(
        !dst.exists(),
        "clone target already exists: {}",
        dst.display()
    );
    ensure_not_symlink(src)?;

    #[cfg(target_os = "macos")]
    {
        if try_apfs_clonefile(src, dst)? {
            return Ok(DiskCloneBacking::ApfsClonefile);
        }
    }

    #[cfg(target_os = "linux")]
    {
        if try_linux_ficlone_dir(src, dst)? {
            return Ok(DiskCloneBacking::LinuxFiclone);
        }
    }

    copy_dir_sparse_preserving(src, dst)?;
    Ok(DiskCloneBacking::SparseCopy)
}

#[cfg(target_os = "macos")]
fn try_apfs_clonefile(src: &Path, dst: &Path) -> Result<bool> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let src_c = CString::new(src.as_os_str().as_bytes()).context("NUL byte in source path")?;
    let dst_c = CString::new(dst.as_os_str().as_bytes()).context("NUL byte in target path")?;
    // SAFETY: both pointers are valid NUL-terminated paths; flags=0 requests APFS CoW clone.
    let rc = unsafe { libc::clonefile(src_c.as_ptr(), dst_c.as_ptr(), 0) };
    if rc == 0 {
        return Ok(true);
    }
    let err = std::io::Error::last_os_error();
    let _ = fs::remove_dir_all(dst);
    match err.raw_os_error() {
        Some(libc::EXDEV | libc::ENOTSUP | libc::EOPNOTSUPP | libc::EINVAL | libc::ENOSYS) => {
            Ok(false)
        }
        _ => Err(err).context("APFS clonefile snapshot failed"),
    }
}

#[cfg(target_os = "linux")]
fn try_linux_ficlone_dir(src: &Path, dst: &Path) -> Result<bool> {
    match ficlone_dir_recursive(src, dst) {
        Ok(()) => Ok(true),
        Err(FicloneError::Unsupported) => {
            let _ = fs::remove_dir_all(dst);
            Ok(false)
        }
        Err(FicloneError::Other(err)) => {
            let _ = fs::remove_dir_all(dst);
            Err(err)
        }
    }
}

#[cfg(target_os = "linux")]
enum FicloneError {
    Unsupported,
    Other(anyhow::Error),
}

#[cfg(target_os = "linux")]
fn ficlone_dir_recursive(src: &Path, dst: &Path) -> std::result::Result<(), FicloneError> {
    const FICLONE_IOCTL: u32 = 0x4004_9409;

    let src_meta = fs::symlink_metadata(src).map_err(|e| FicloneError::Other(e.into()))?;
    fs::create_dir(dst).map_err(|e| FicloneError::Other(e.into()))?;
    for entry in fs::read_dir(src).map_err(|e| FicloneError::Other(e.into()))? {
        let entry = entry.map_err(|e| FicloneError::Other(e.into()))?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let meta = fs::symlink_metadata(&src_path).map_err(|e| FicloneError::Other(e.into()))?;
        if meta.file_type().is_symlink() {
            let target = fs::read_link(&src_path).map_err(|e| FicloneError::Other(e.into()))?;
            std::os::unix::fs::symlink(target, &dst_path)
                .map_err(|e| FicloneError::Other(e.into()))?;
            preserve_symlink_times(&dst_path, &meta).map_err(|e| FicloneError::Other(e.into()))?;
        } else if meta.is_dir() {
            ficlone_dir_recursive(&src_path, &dst_path)?;
        } else if meta.is_file() {
            let src_file = File::open(&src_path).map_err(|e| FicloneError::Other(e.into()))?;
            let src_file_meta = src_file
                .metadata()
                .map_err(|e| FicloneError::Other(e.into()))?;
            let dst_file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(src_file_meta.mode() & 0o7777)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&dst_path)
                .map_err(|e| FicloneError::Other(e.into()))?;
            // SAFETY: valid file descriptors passed to Linux FICLONE ioctl.
            let rc = unsafe {
                libc::ioctl(
                    dst_file.as_raw_fd(),
                    FICLONE_IOCTL as _,
                    src_file.as_raw_fd() as libc::c_int,
                )
            };
            if rc != 0 {
                let err = std::io::Error::last_os_error();
                return match err.raw_os_error() {
                    Some(libc::EXDEV | libc::EOPNOTSUPP | libc::EINVAL | libc::ENOSYS) => {
                        Err(FicloneError::Unsupported)
                    }
                    _ => Err(FicloneError::Other(err.into())),
                };
            }
            preserve_file_times(&dst_file, &src_file_meta)
                .map_err(|e| FicloneError::Other(e.into()))?;
            dst_file
                .sync_all()
                .map_err(|e| FicloneError::Other(e.into()))?;
        }
    }
    preserve_path_times(dst, &src_meta).map_err(|e| FicloneError::Other(e.into()))?;
    fs::set_permissions(dst, fs::Permissions::from_mode(src_meta.mode() & 0o7777))
        .map_err(|e| FicloneError::Other(e.into()))?;
    Ok(())
}

pub(crate) fn copy_dir_sparse_preserving(src: &Path, dst: &Path) -> Result<()> {
    let src_meta = fs::symlink_metadata(src)?;
    fs::create_dir(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let meta = fs::symlink_metadata(&src_path)?;
        if meta.file_type().is_symlink() {
            let target = fs::read_link(&src_path)?;
            std::os::unix::fs::symlink(target, &dst_path)?;
            preserve_symlink_times(&dst_path, &meta)?;
        } else if meta.is_dir() {
            copy_dir_sparse_preserving(&src_path, &dst_path)?;
        } else if meta.is_file() {
            copy_sparse_file(&src_path, &dst_path, meta.mode() & 0o7777)?;
        }
    }
    preserve_path_times(dst, &src_meta)?;
    fs::set_permissions(dst, fs::Permissions::from_mode(src_meta.mode() & 0o7777))?;
    Ok(())
}

pub(crate) fn copy_sparse_file(src: &Path, dst: &Path, mode: u32) -> Result<()> {
    let mut reader = File::open(src)?;
    let meta = reader.metadata()?;
    let total_len = meta.len();
    let mut writer = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dst)?;

    let copied = if meta.blocks() == 0 {
        true
    } else {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            try_copy_sparse_extents(&mut reader, &mut writer, total_len)?
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            false
        }
    };

    if !copied {
        reader.seek(SeekFrom::Start(0))?;
        let mut buf = vec![0u8; SPARSE_COPY_CHUNK_BYTES];
        let mut offset = 0u64;
        loop {
            let read = reader.read(&mut buf)?;
            if read == 0 {
                break;
            }
            let slice = &buf[..read];
            if slice.iter().all(|&b| b == 0) {
                offset = offset.saturating_add(read as u64);
                writer.seek(SeekFrom::Start(offset))?;
            } else {
                writer.write_all(slice)?;
                offset = offset.saturating_add(read as u64);
            }
        }
    }

    writer.set_len(total_len)?;
    preserve_file_times(&writer, &meta)?;
    writer.sync_all()?;
    Ok(())
}

fn preserve_file_times(dst: &File, src_meta: &fs::Metadata) -> std::io::Result<()> {
    let mut times = fs::FileTimes::new();
    let mut has_times = false;
    if let Ok(accessed) = src_meta.accessed() {
        times = times.set_accessed(accessed);
        has_times = true;
    }
    if let Ok(modified) = src_meta.modified() {
        times = times.set_modified(modified);
        has_times = true;
    }
    if has_times {
        dst.set_times(times)?;
    }
    Ok(())
}

#[allow(
    clippy::useless_conversion,
    reason = "libc::time_t and libc::c_long integer width varies across Unix targets"
)]
fn preserve_path_times(path: &Path, src_meta: &fs::Metadata) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidInput, err))?;
    let times = [
        libc::timespec {
            tv_sec: src_meta.atime().try_into().unwrap_or(0),
            tv_nsec: src_meta.atime_nsec().try_into().unwrap_or(0),
        },
        libc::timespec {
            tv_sec: src_meta.mtime().try_into().unwrap_or(0),
            tv_nsec: src_meta.mtime_nsec().try_into().unwrap_or(0),
        },
    ];
    // SAFETY: `c_path` is a valid NUL-terminated path and `times` is a valid 2-element timespec array.
    let rc = unsafe {
        libc::utimensat(
            libc::AT_FDCWD,
            c_path.as_ptr(),
            times.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn preserve_symlink_times(path: &Path, src_meta: &fs::Metadata) -> std::io::Result<()> {
    match preserve_path_times(path, src_meta) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::Unsupported => Ok(()),
        Err(err) => Err(err),
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn is_sparse_seek_unsupported(errno: Option<i32>) -> bool {
    #[cfg(target_os = "macos")]
    {
        matches!(errno, Some(libc::EINVAL | libc::ENOTSUP | libc::EOPNOTSUPP))
    }
    #[cfg(target_os = "linux")]
    {
        matches!(errno, Some(libc::EINVAL | libc::EOPNOTSUPP))
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn try_copy_sparse_extents(reader: &mut File, writer: &mut File, total_len: u64) -> Result<bool> {
    let fd = reader.as_raw_fd();
    let mut pos: i64 = 0;
    let end = i64::try_from(total_len).context("sparse file length exceeds off_t")?;
    let mut buf = vec![0u8; SPARSE_COPY_CHUNK_BYTES];

    while pos < end {
        // SAFETY: `fd` is a valid open file descriptor; `SEEK_DATA` queries the next data extent.
        let data_start = unsafe { libc::lseek(fd, pos, libc::SEEK_DATA) };
        if data_start < 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ENXIO) {
                return Ok(true);
            }
            if is_sparse_seek_unsupported(err.raw_os_error()) {
                return Ok(false);
            }
            return Err(err).context("SEEK_DATA on sparse file");
        }
        // SAFETY: `fd` is valid and `data_start` is within the file.
        let hole_start = unsafe { libc::lseek(fd, data_start, libc::SEEK_HOLE) };
        let extent_end = if hole_start < 0 {
            let err = std::io::Error::last_os_error();
            if is_sparse_seek_unsupported(err.raw_os_error()) {
                return Ok(false);
            }
            return Err(err).context("SEEK_HOLE on sparse file");
        } else {
            hole_start.min(end)
        };

        let start_u64 = u64::try_from(data_start).context("negative SEEK_DATA offset")?;
        reader.seek(SeekFrom::Start(start_u64))?;
        writer.seek(SeekFrom::Start(start_u64))?;
        let mut remaining = u64::try_from(extent_end - data_start).unwrap_or(0);
        while remaining > 0 {
            let to_read = (remaining as usize).min(buf.len());
            let read = reader.read(&mut buf[..to_read])?;
            if read == 0 {
                break;
            }
            writer.write_all(&buf[..read])?;
            remaining = remaining.saturating_sub(read as u64);
        }
        pos = extent_end;
    }
    Ok(true)
}

fn measure_dir_files(dir: &Path) -> Result<(usize, u64)> {
    if !dir.exists() {
        return Ok((0, 0));
    }
    let mut count = 0usize;
    let mut bytes = 0u64;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let meta = fs::symlink_metadata(entry.path())?;
        if meta.is_dir() {
            let (sub_count, sub_bytes) = measure_dir_files(&entry.path())?;
            count += sub_count;
            bytes = bytes.saturating_add(sub_bytes);
        } else if meta.is_file() {
            count += 1;
            bytes = bytes.saturating_add(meta.len());
        }
    }
    Ok((count, bytes))
}

pub(crate) fn ensure_private_dir(path: &Path) -> Result<()> {
    if !path.exists() {
        fs::create_dir_all(path).with_context(|| format!("create directory {}", path.display()))?;
    }
    ensure_not_symlink(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .with_context(|| format!("set private permissions on {}", path.display()))?;
    Ok(())
}

fn ensure_not_symlink(path: &Path) -> Result<()> {
    let meta =
        fs::symlink_metadata(path).with_context(|| format!("inspect path {}", path.display()))?;
    ensure!(
        !meta.file_type().is_symlink(),
        "refusing symlink in workstation store: {}",
        path.display()
    );
    Ok(())
}

pub(crate) fn write_json_atomic<T: Serialize>(path: &Path, value: &T, label: &str) -> Result<()> {
    let encoded = serde_json::to_vec_pretty(value).with_context(|| format!("serialize {label}"))?;
    let tmp = path.with_file_name(format!(
        ".{}.tmp-{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("workstation"),
        Uuid::new_v4()
    ));
    {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)
            .with_context(|| format!("write temp {label} {}", tmp.display()))?;
        file.write_all(&encoded)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path).with_context(|| format!("commit {label} {}", path.display()))?;
    Ok(())
}

pub(crate) fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn set_mtime(path: &Path, secs: u64) -> SystemTime {
        let t = UNIX_EPOCH + Duration::from_secs(secs);
        OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(t)
            .unwrap();
        t
    }

    fn mtime(path: &Path) -> SystemTime {
        fs::metadata(path).unwrap().modified().unwrap()
    }

    #[test]
    fn sparse_copy_and_snapshot_rollback_preserve_modification_times() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let src_dir = dir.path().join("src");
        let nested_dir = src_dir.join("build");
        fs::create_dir_all(&nested_dir).unwrap();

        // 1. Zero-block sparse file (`blocks() == 0` early-return path).
        let zero_src = src_dir.join("zero.img");
        File::create(&zero_src)
            .unwrap()
            .set_len(2 * 1024 * 1024)
            .unwrap();
        let zero_mtime = set_mtime(&zero_src, 1_700_000_050);
        assert_eq!(fs::metadata(&zero_src).unwrap().blocks(), 0);

        // 2. Populated sparse file with a leading hole (`try_copy_sparse_extents` path).
        let extent_src = src_dir.join("extents.img");
        {
            let mut f = File::create(&extent_src).unwrap();
            f.seek(SeekFrom::Start(512 * 1024)).unwrap();
            f.write_all(b"extent-payload").unwrap();
            f.set_len(2 * 1024 * 1024).unwrap();
        }
        let extent_mtime = set_mtime(&extent_src, 1_700_000_075);

        // 3. Source file older than build artifact + read-only file + backdated dir + dangling symlink.
        let source_path = src_dir.join("lib.rs");
        fs::write(&source_path, b"pub fn v1() {}\n").unwrap();
        let source_mtime = set_mtime(&source_path, 1_700_000_100);

        let artifact_path = nested_dir.join("lib.o");
        fs::write(&artifact_path, b"compiled-v1").unwrap();
        let artifact_mtime = set_mtime(&artifact_path, 1_700_000_200);

        let readonly_path = src_dir.join("readonly.txt");
        fs::write(&readonly_path, b"immutable").unwrap();
        let readonly_mtime = set_mtime(&readonly_path, 1_700_000_120);
        preserve_path_times(&nested_dir, &fs::metadata(&readonly_path).unwrap()).unwrap();
        fs::set_permissions(&readonly_path, fs::Permissions::from_mode(0o444)).unwrap();
        std::os::unix::fs::symlink(
            "/usr/bin/nonexistent-guest-tool",
            src_dir.join("guest-link"),
        )
        .unwrap();

        let dst_dir = dir.path().join("dst");
        copy_dir_sparse_preserving(&src_dir, &dst_dir).unwrap();

        let zero_dst = fs::metadata(dst_dir.join("zero.img")).unwrap();
        assert_eq!(zero_dst.len(), 2 * 1024 * 1024);
        assert_eq!(zero_dst.blocks(), 0);
        assert_eq!(zero_dst.modified().unwrap(), zero_mtime);

        let extent_dst = fs::metadata(dst_dir.join("extents.img")).unwrap();
        assert_eq!(extent_dst.len(), 2 * 1024 * 1024);
        assert_eq!(extent_dst.modified().unwrap(), extent_mtime);

        assert_eq!(mtime(&dst_dir.join("lib.rs")), source_mtime);
        assert_eq!(mtime(&dst_dir.join("build/lib.o")), artifact_mtime);
        assert!(mtime(&dst_dir.join("build/lib.o")) > mtime(&dst_dir.join("lib.rs")));
        assert_eq!(mtime(&dst_dir.join("readonly.txt")), readonly_mtime);
        assert_eq!(mtime(&dst_dir.join("build")), readonly_mtime);
        assert_eq!(
            fs::read_link(dst_dir.join("guest-link")).unwrap(),
            Path::new("/usr/bin/nonexistent-guest-tool")
        );

        // 4. Full snapshot + destructive rewrite + rollback preserves mtime ordering end-to-end.
        let layout = WorkstationDiskLayout::from_root(dir.path().join("ws-mtime"));
        layout.ensure_provisioned(MIN_DISK_SIZE_BYTES).unwrap();
        let ws_src = layout.personal_dir.join("main.rs");
        let ws_art = layout.personal_dir.join("main.o");
        fs::write(&ws_src, b"fn main() {}").unwrap();
        fs::write(&ws_art, b"obj-v1").unwrap();
        let ws_src_mtime = set_mtime(&ws_src, 1_700_000_100);
        let ws_art_mtime = set_mtime(&ws_art, 1_700_000_250);

        layout.create_snapshot("snap-mtime", None).unwrap();
        fs::write(&ws_src, b"fn main() { panic!() }").unwrap();
        layout.rollback_to_snapshot("snap-mtime").unwrap();

        assert_eq!(mtime(&ws_src), ws_src_mtime);
        assert_eq!(mtime(&ws_art), ws_art_mtime);
        assert!(mtime(&ws_art) > mtime(&ws_src));
    }
}
