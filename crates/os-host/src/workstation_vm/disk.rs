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

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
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
                let _ = remove_dir_all_writable(&staged);
                return Err(err);
            }
            let dest = self.disk_dir.display();
            fs::rename(&staged, &self.disk_dir)
                .with_context(|| format!("activate initial workstation disk {dest}"))?;
        } else {
            ensure_not_symlink(&self.disk_dir)?;
            for dir in [
                &self.image_dir,
                &self.data_dir,
                &self.personal_dir,
                &self.cache_dir,
                &self.browser_profile_dir,
                &self.rootfs_dir,
            ] {
                ensure_private_dir(dir)?;
            }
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
                let _ = remove_dir_all_writable(&stage_dir);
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
            let _ = remove_dir_all_writable(&stage_dir);
            return Err(err);
        }
        let snap_dest = final_dir.display();
        fs::rename(&stage_dir, &final_dir).with_context(|| {
            format!("publish workstation snapshot `{snapshot_id}` at {snap_dest}")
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
            let _ = remove_dir_all_writable(&staged_restore);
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
            let _ = remove_dir_all_writable(&staged_fresh);
            return Err(err);
        }
        swap_disk_directory(&self.disk_dir, &staged_fresh, &self.staging_dir)?;

        if purge_snapshots && self.snapshots_dir.exists() {
            ensure_not_symlink(&self.snapshots_dir)?;
            let snap_root = self.snapshots_dir.display();
            remove_dir_all_writable(&self.snapshots_dir)
                .with_context(|| format!("purge workstation snapshots {snap_root}"))?;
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
    let image_dir = disk_dir.join(DISK_IMAGE_DIR);
    let data_dir = disk_dir.join(DISK_DATA_DIR);
    for dir in [disk_dir, &image_dir, &data_dir] {
        ensure_private_dir(dir)?;
    }
    for sub in [
        PERSONAL_SUBDIR,
        CACHE_SUBDIR,
        BROWSER_PROFILE_SUBDIR,
        ROOTFS_SUBDIR,
    ] {
        ensure_private_dir(&data_dir.join(sub))?;
    }
    create_sparse_image(&image_dir.join(DISK_IMAGE_FILE), disk_size_bytes)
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
            let _ = remove_dir_all_writable(staged_new);
            return Err(err)
                .with_context(|| format!("activate restored disk at {}", active_disk.display()));
        }
        let backup_disp = backup.display();
        remove_dir_all_writable(&backup)
            .with_context(|| format!("remove retired workstation disk backup {backup_disp}"))?;
    } else {
        fs::rename(staged_new, active_disk)
            .with_context(|| format!("activate disk at {}", active_disk.display()))?;
    }
    Ok(())
}

fn remove_dir_all_writable(path: &Path) -> std::io::Result<()> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            make_dirs_owner_writable(path)?;
            fs::remove_dir_all(path)
        }
        Err(err) => Err(err),
    }
}

fn make_dirs_owner_writable(dir: &Path) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(dir)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Ok(());
    }
    let mode = meta.mode() & 0o7777;
    if mode & 0o700 != 0o700 {
        fs::set_permissions(dir, fs::Permissions::from_mode(mode | 0o700))?;
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            make_dirs_owner_writable(&entry.path())?;
        }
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

type HardLinkMap = HashMap<(u64, u64), PathBuf>;

enum CloneTreeError {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    Unsupported,
    Other(anyhow::Error),
}

#[cfg(target_os = "macos")]
fn try_apfs_clonefile(src: &Path, dst: &Path) -> Result<bool> {
    let mut hard_links = HardLinkMap::new();
    match clone_dir_tree(src, dst, &mut hard_links, &apfs_clone_single_file) {
        Ok(()) => Ok(true),
        Err(CloneTreeError::Unsupported) => {
            let _ = remove_dir_all_writable(dst);
            Ok(false)
        }
        Err(CloneTreeError::Other(err)) => {
            let _ = remove_dir_all_writable(dst);
            Err(err)
        }
    }
}

#[cfg(target_os = "macos")]
fn apfs_clone_single_file(
    src: &Path,
    dst: &Path,
    _meta: &fs::Metadata,
) -> std::result::Result<(), CloneTreeError> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    const CLONE_NOFOLLOW: u32 = 0x0001;

    let src_c = CString::new(src.as_os_str().as_bytes())
        .context("NUL byte in source path")
        .map_err(CloneTreeError::Other)?;
    let dst_c = CString::new(dst.as_os_str().as_bytes())
        .context("NUL byte in target path")
        .map_err(CloneTreeError::Other)?;
    // SAFETY: both pointers are valid NUL-terminated paths; CLONE_NOFOLLOW refuses symlinks.
    let rc = unsafe { libc::clonefile(src_c.as_ptr(), dst_c.as_ptr(), CLONE_NOFOLLOW) };
    if rc == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::EXDEV | libc::ENOTSUP | libc::EOPNOTSUPP | libc::EINVAL | libc::ENOSYS) => {
            Err(CloneTreeError::Unsupported)
        }
        _ => Err(CloneTreeError::Other(
            anyhow::Error::from(err).context("APFS clonefile snapshot failed"),
        )),
    }
}

#[cfg(target_os = "linux")]
fn try_linux_ficlone_dir(src: &Path, dst: &Path) -> Result<bool> {
    let mut hard_links = HardLinkMap::new();
    match clone_dir_tree(src, dst, &mut hard_links, &linux_ficlone_single_file) {
        Ok(()) => Ok(true),
        Err(CloneTreeError::Unsupported) => {
            let _ = remove_dir_all_writable(dst);
            Ok(false)
        }
        Err(CloneTreeError::Other(err)) => {
            let _ = remove_dir_all_writable(dst);
            Err(err)
        }
    }
}

#[cfg(target_os = "linux")]
fn linux_ficlone_single_file(
    src: &Path,
    dst: &Path,
    _meta: &fs::Metadata,
) -> std::result::Result<(), CloneTreeError> {
    const FICLONE_IOCTL: u32 = 0x4004_9409;

    let src_file = File::open(src).map_err(|e| CloneTreeError::Other(e.into()))?;
    let src_file_meta = src_file
        .metadata()
        .map_err(|e| CloneTreeError::Other(e.into()))?;
    let dst_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dst)
        .map_err(|e| CloneTreeError::Other(e.into()))?;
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
                Err(CloneTreeError::Unsupported)
            }
            _ => Err(CloneTreeError::Other(err.into())),
        };
    }
    dst_file
        .set_permissions(fs::Permissions::from_mode(src_file_meta.mode() & 0o7777))
        .map_err(|e| CloneTreeError::Other(e.into()))?;
    preserve_file_times(&dst_file, &src_file_meta).map_err(|e| CloneTreeError::Other(e.into()))?;
    dst_file
        .sync_all()
        .map_err(|e| CloneTreeError::Other(e.into()))?;
    Ok(())
}

pub(crate) fn copy_dir_sparse_preserving(src: &Path, dst: &Path) -> Result<()> {
    let mut hard_links = HardLinkMap::new();
    match clone_dir_tree(src, dst, &mut hard_links, &|src_file, dst_file, meta| {
        copy_sparse_file(src_file, dst_file, meta.mode() & 0o7777).map_err(CloneTreeError::Other)
    }) {
        Ok(()) => Ok(()),
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        Err(CloneTreeError::Unsupported) => {
            bail!("sparse copy unexpectedly reported unsupported")
        }
        Err(CloneTreeError::Other(err)) => Err(err),
    }
}

fn clone_dir_tree<F>(
    src: &Path,
    dst: &Path,
    hard_links: &mut HardLinkMap,
    clone_file: &F,
) -> std::result::Result<(), CloneTreeError>
where
    F: Fn(&Path, &Path, &fs::Metadata) -> std::result::Result<(), CloneTreeError>,
{
    let src_meta = fs::symlink_metadata(src).map_err(|e| CloneTreeError::Other(e.into()))?;
    fs::create_dir(dst).map_err(|e| CloneTreeError::Other(e.into()))?;
    for entry in fs::read_dir(src).map_err(|e| CloneTreeError::Other(e.into()))? {
        let entry = entry.map_err(|e| CloneTreeError::Other(e.into()))?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let meta = fs::symlink_metadata(&src_path).map_err(|e| CloneTreeError::Other(e.into()))?;
        let file_type = meta.file_type();
        if file_type.is_symlink() {
            let target = fs::read_link(&src_path).map_err(|e| CloneTreeError::Other(e.into()))?;
            std::os::unix::fs::symlink(target, &dst_path)
                .map_err(|e| CloneTreeError::Other(e.into()))?;
            preserve_symlink_times(&dst_path, &meta)
                .map_err(|e| CloneTreeError::Other(e.into()))?;
        } else if file_type.is_dir() {
            clone_dir_tree(&src_path, &dst_path, hard_links, clone_file)?;
        } else if file_type.is_file() || file_type.is_fifo() {
            let key = (meta.dev(), meta.ino());
            if meta.nlink() > 1
                && let Some(existing) = hard_links.get(&key)
            {
                fs::hard_link(existing, &dst_path).map_err(|e| CloneTreeError::Other(e.into()))?;
            } else {
                if file_type.is_fifo() {
                    clone_fifo(&dst_path, &meta).map_err(CloneTreeError::Other)?;
                } else {
                    clone_file(&src_path, &dst_path, &meta)?;
                }
                if meta.nlink() > 1 {
                    hard_links.insert(key, dst_path);
                }
            }
        } else if file_type.is_socket() {
            continue;
        } else {
            return Err(CloneTreeError::Other(anyhow::anyhow!(
                "unsupported persistent filesystem entry type at {}",
                src_path.display()
            )));
        }
    }
    preserve_path_times(dst, &src_meta).map_err(|e| CloneTreeError::Other(e.into()))?;
    fs::set_permissions(dst, fs::Permissions::from_mode(src_meta.mode() & 0o7777))
        .map_err(|e| CloneTreeError::Other(e.into()))?;
    Ok(())
}

fn clone_fifo(dst: &Path, src_meta: &fs::Metadata) -> Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    const FIFO_CREATE_MODE: libc::mode_t = 0o600;
    let dst_c = CString::new(dst.as_os_str().as_bytes()).context("NUL byte in FIFO path")?;
    // SAFETY: `dst_c` is a valid NUL-terminated path; `mkfifo` creates a new named pipe.
    let rc = unsafe { libc::mkfifo(dst_c.as_ptr(), FIFO_CREATE_MODE) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("create named pipe {}", dst.display()));
    }
    fs::set_permissions(dst, fs::Permissions::from_mode(src_meta.mode() & 0o7777))
        .with_context(|| format!("restore named pipe permissions {}", dst.display()))?;
    preserve_path_times(dst, src_meta)
        .with_context(|| format!("restore named pipe timestamps {}", dst.display()))?;
    Ok(())
}

pub(crate) fn copy_sparse_file(src: &Path, dst: &Path, mode: u32) -> Result<()> {
    let mut reader = File::open(src)?;
    let meta = reader.metadata()?;
    let total_len = meta.len();
    let mut writer = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dst)?;

    let copied = if total_len == 0 {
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

    let mut wrote_non_zero = false;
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
            offset = offset.saturating_add(read as u64);
            if slice.iter().all(|&b| b == 0) {
                writer.seek(SeekFrom::Start(offset))?;
            } else {
                writer.write_all(slice)?;
                wrote_non_zero = true;
            }
        }
    }

    writer.set_len(total_len)?;
    writer.set_permissions(fs::Permissions::from_mode(mode & 0o7777))?;
    preserve_file_times(&writer, &meta)?;
    writer.sync_all()?;
    debug_assert!(
        writer.metadata().is_ok_and(|out| out.len() == total_len
            && (total_len == 0
                || (!wrote_non_zero && !(copied && meta.blocks() > 0))
                || out.blocks() > 0)),
        "copy_sparse_file post-condition violated for {}",
        dst.display()
    );
    Ok(())
}

fn preserve_file_times(dst: &File, src_meta: &fs::Metadata) -> std::io::Result<()> {
    let mut times = fs::FileTimes::new();
    let mut has_times = false;
    if let Ok(t) = src_meta.accessed() {
        (times, has_times) = (times.set_accessed(t), true);
    }
    if let Ok(t) = src_meta.modified() {
        (times, has_times) = (times.set_modified(t), true);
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
pub(crate) fn preserve_path_times(path: &Path, src_meta: &fs::Metadata) -> std::io::Result<()> {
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

#[cfg(target_os = "macos")]
fn is_sparse_seek_unsupported(errno: Option<i32>) -> bool {
    matches!(errno, Some(libc::EINVAL | libc::ENOTSUP | libc::EOPNOTSUPP))
}

#[cfg(target_os = "linux")]
fn is_sparse_seek_unsupported(errno: Option<i32>) -> bool {
    matches!(errno, Some(libc::EINVAL | libc::EOPNOTSUPP))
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
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("workstation");
    let tmp = path.with_file_name(format!(".{name}.tmp-{}", Uuid::new_v4()));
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
    fs::rename(&tmp, path).with_context(|| format!("commit {label} {}", path.display()))
}

pub(crate) fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}
