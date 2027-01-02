#![allow(
    unsafe_code,
    reason = "OS CoW clone syscalls (macOS clonefile / Linux FICLONE ioctl)"
)]
//! Native OS CoW cloning (`clonefile` on macOS APFS, `FICLONE` on Linux)
//! and deterministic `git worktree` / sibling-volume fallback.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};

use super::gc::write_instance_metadata;
use super::types::{CloneFallbackPolicy, CowWorkspaceConfig, CowWorkspaceError, WorkspaceBacking};

/// Result of materializing the physical workspace directory.
pub(crate) struct MaterializedClone {
    pub(crate) tree_path: PathBuf,
    pub(crate) backing_kind: WorkspaceBacking,
    pub(crate) source_is_git: bool,
    pub(crate) sibling_root: Option<PathBuf>,
}

enum NativeCloneOutcome {
    Cloned,
    Unsupported(String),
}

pub(crate) fn is_git_repo_root(host_root: &Path) -> bool {
    let Ok(output) = Command::new("git")
        .arg("-C")
        .arg(host_root)
        .args(["rev-parse", "--show-toplevel"])
        .output()
    else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    let top = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if top.is_empty() {
        return false;
    }
    match (dunce::canonicalize(&top), dunce::canonicalize(host_root)) {
        (Ok(top_canon), Ok(host_canon)) => top_canon == host_canon,
        _ => false,
    }
}

pub(crate) fn materialize_clone(
    config: &CowWorkspaceConfig,
    canonical_host_root: &Path,
    source: &Path,
    workspace_dir: &Path,
    workspace_id: &str,
    fallback_policy: CloneFallbackPolicy,
) -> std::result::Result<MaterializedClone, CowWorkspaceError> {
    let source_is_git = is_git_repo_root(canonical_host_root);
    let tree_path = workspace_dir.join("tree");

    let staging_parent = workspace_dir
        .parent()
        .ok_or_else(|| CowWorkspaceError::InvalidInput("workspace_dir has no parent".into()))?;
    let host_meta = fs::symlink_metadata(source)?;
    let source_root = dunce::canonicalize(source)?;
    if !host_meta.is_dir() || workspace_dir.canonicalize()?.starts_with(&source_root) {
        return Err(CowWorkspaceError::InvalidInput(
            "invalid workspace source".into(),
        ));
    }
    let staging_meta = fs::symlink_metadata(staging_parent)?;
    let same_device = host_meta.dev() == staging_meta.dev();
    let both_btrfs = !same_device && both_on_linux_btrfs(source, staging_parent);

    let force_cross_volume = fallback_policy == CloneFallbackPolicy::ForceCrossVolumeFallback;
    if should_attempt_native_cow(same_device, both_btrfs, force_cross_volume) {
        match native_cow_clone(source, &tree_path)? {
            NativeCloneOutcome::Cloned => {
                // A linked checkout's .git file still points at its source index.
                // Replace it in private staging before exposing the copied tree.
                if source_is_git && !tree_path.join(".git").symlink_metadata()?.is_dir() {
                    let private = tempfile::tempdir_in(workspace_dir)?;
                    clone_git_metadata(source, private.path())?;
                    initialize_index(private.path())?;
                    fs::remove_file(tree_path.join(".git"))?;
                    fs::rename(private.path().join(".git"), tree_path.join(".git"))?;
                }
                return Ok(MaterializedClone {
                    tree_path,
                    backing_kind: WorkspaceBacking::NativeCow,
                    source_is_git,
                    sibling_root: None,
                });
            }
            NativeCloneOutcome::Unsupported(reason) => {
                if fallback_policy == CloneFallbackPolicy::RequireNativeCow {
                    return Err(CowWorkspaceError::NativeCowRequiredButUnavailable(reason));
                }
            }
        }
    } else if fallback_policy == CloneFallbackPolicy::RequireNativeCow {
        return Err(CowWorkspaceError::NativeCowRequiredButUnavailable(format!(
            "host device {} differs from System Store staging device {}",
            host_meta.dev(),
            staging_meta.dev()
        )));
    }

    // Fallback path: git worktree (deterministic) or sibling project-volume staging for non-Git.
    if source_is_git {
        // A private parent may have commits unknown to the Host. A linked
        // worktree of that parent would break as soon as the parent retires.
        if source_root != canonical_host_root && source.join(".git").is_dir() {
            clone_git_metadata(source, &tree_path)?;
        } else {
            create_git_worktree(canonical_host_root, &tree_path, source)?;
        }
        if let Err(err) = populate_worktree(source, &tree_path) {
            let _ = remove_cloned_tree(
                canonical_host_root,
                &tree_path,
                WorkspaceBacking::GitWorktree,
                None,
            );
            return Err(super::git_base::classify_anyhow_error(
                err,
                config.min_free_disk_bytes,
            ));
        }
        return Ok(MaterializedClone {
            tree_path,
            backing_kind: WorkspaceBacking::GitWorktree,
            source_is_git: true,
            sibling_root: None,
        });
    }

    if config.allow_sibling_project_volume_staging
        && let Some(host_parent) = canonical_host_root.parent()
    {
        let sibling_base = host_parent
            .join(".alan-cow-workspaces")
            .join(&config.instance_id);
        super::git_base::check_disk_space(&sibling_base, config.min_free_disk_bytes)?;
        fs::create_dir_all(&sibling_base)
            .map_err(|err| super::git_base::classify_io_error(err, config.min_free_disk_bytes))?;
        write_instance_metadata(&sibling_base, &config.instance_id).map_err(|err| {
            super::git_base::classify_anyhow_error(err, config.min_free_disk_bytes)
        })?;
        let sibling_ws_dir = sibling_base.join(workspace_id);
        fs::create_dir_all(&sibling_ws_dir)
            .map_err(|err| super::git_base::classify_io_error(err, config.min_free_disk_bytes))?;
        let sibling_tree = sibling_ws_dir.join("tree");
        let parent_meta = fs::symlink_metadata(&sibling_ws_dir)?;
        let sibling_same_device = parent_meta.dev() == host_meta.dev();
        let sibling_both_btrfs =
            !sibling_same_device && both_on_linux_btrfs(source, &sibling_ws_dir);
        if sibling_same_device || sibling_both_btrfs {
            match native_cow_clone(source, &sibling_tree) {
                Ok(NativeCloneOutcome::Cloned) => {
                    return Ok(MaterializedClone {
                        tree_path: sibling_tree,
                        backing_kind: WorkspaceBacking::SiblingVolumeCow,
                        source_is_git: false,
                        sibling_root: Some(sibling_ws_dir),
                    });
                }
                Ok(NativeCloneOutcome::Unsupported(_)) => {}
                Err(CowWorkspaceError::Io(err)) => {
                    let _ = fs::remove_dir_all(&sibling_ws_dir);
                    return Err(super::git_base::classify_io_error(
                        err,
                        config.min_free_disk_bytes,
                    ));
                }
                Err(err) => {
                    let _ = fs::remove_dir_all(&sibling_ws_dir);
                    return Err(err);
                }
            }
        }
        let _ = fs::remove_dir_all(&sibling_ws_dir);
    }

    Err(CowWorkspaceError::CrossVolumeNonGitUnsupported)
}

pub(crate) fn remove_cloned_tree(
    host_root: &Path,
    tree_path: &Path,
    backing_kind: WorkspaceBacking,
    sibling_root: Option<&Path>,
) -> Result<()> {
    let is_linked_worktree = backing_kind == WorkspaceBacking::GitWorktree
        && host_root.exists()
        && !tree_path.join(".git").is_dir();
    if is_linked_worktree {
        let _ = Command::new("git")
            .env("LC_ALL", "C")
            .arg("-C")
            .arg(host_root)
            .args(["worktree", "remove", "--force"])
            .arg(tree_path)
            .output();
    }
    if tree_path.exists() {
        fs::remove_dir_all(tree_path)
            .with_context(|| format!("remove cloned workspace tree {}", tree_path.display()))?;
    }
    if is_linked_worktree {
        let _ = Command::new("git")
            .env("LC_ALL", "C")
            .arg("-C")
            .arg(host_root)
            .args(["worktree", "prune"])
            .output();
    }
    if let Some(sibling_dir) = sibling_root
        && sibling_dir.exists()
    {
        fs::remove_dir_all(sibling_dir).with_context(|| {
            format!("remove sibling CoW workspace dir {}", sibling_dir.display())
        })?;
    }
    Ok(())
}

fn create_git_worktree(
    host_root: &Path,
    tree_path: &Path,
    source: &Path,
) -> std::result::Result<(), CowWorkspaceError> {
    // An arena or nested branch may have an older HEAD than the live Host.
    let head_check = Command::new("git")
        .arg("-C")
        .arg(source)
        .args(["rev-parse", "--verify", "HEAD"])
        .output()?;
    if !head_check.status.success() {
        return Err(CowWorkspaceError::UnbornGitHead);
    }
    let head = String::from_utf8_lossy(&head_check.stdout);
    let output = Command::new("git")
        .arg("-C")
        .arg(host_root)
        .args(["worktree", "add", "--detach", "--no-checkout"])
        .arg(tree_path)
        .arg(head.trim())
        .output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(CowWorkspaceError::Other(anyhow::anyhow!(
            "git worktree add failed: {}",
            stderr.trim()
        )));
    }
    Ok(())
}

/// Decide whether to attempt native OS CoW cloning (`clonefile` / `FICLONE`).
///
/// On Linux Btrfs, separate subvolumes (such as `@`, `@home`, and `@var-lib-alan`) expose
/// distinct anonymous `st_dev` IDs even when backed by the same Btrfs filesystem. When both
/// paths reside on Btrfs, attempt `FICLONE` and let the kernel return `EXDEV` if they belong
/// to different filesystems, while always honoring `force_cross_volume`.
const fn should_attempt_native_cow(
    same_device: bool,
    both_btrfs: bool,
    force_cross_volume: bool,
) -> bool {
    !force_cross_volume && (same_device || both_btrfs)
}

fn both_on_linux_btrfs(source: &Path, target_parent: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        is_btrfs_path(source) && is_btrfs_path(target_parent)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (source, target_parent);
        false
    }
}

#[cfg(target_os = "linux")]
const BTRFS_SUPER_MAGIC: u64 = 0x9123_683e;

#[cfg(target_os = "linux")]
fn is_btrfs_path(path: &Path) -> bool {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let Ok(path_c) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: `path_c` is a live NUL-terminated C string and `stat` points to
    // writable storage sized for `libc::statfs`. Success is checked before reading.
    let rc = unsafe { libc::statfs(path_c.as_ptr(), stat.as_mut_ptr()) };
    if rc != 0 {
        return false;
    }
    // SAFETY: `statfs` returned 0, initializing every field of `stat`.
    let stat = unsafe { stat.assume_init() };
    #[allow(
        clippy::unnecessary_cast,
        reason = "libc::statfs.f_type varies in signedness and width across Linux targets"
    )]
    let magic = (stat.f_type as u64) & 0xffff_ffff;
    magic == BTRFS_SUPER_MAGIC
}

#[cfg(target_os = "macos")]
fn native_cow_clone(
    src: &Path,
    dst: &Path,
) -> std::result::Result<NativeCloneOutcome, CowWorkspaceError> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    if dst.exists() {
        return Err(CowWorkspaceError::InvalidInput(format!(
            "clone destination already exists: {}",
            dst.display()
        )));
    }
    let src_c = CString::new(src.as_os_str().as_bytes())
        .map_err(|_| CowWorkspaceError::InvalidInput("NUL byte in source path".into()))?;
    let dst_c = CString::new(dst.as_os_str().as_bytes())
        .map_err(|_| CowWorkspaceError::InvalidInput("NUL byte in destination path".into()))?;

    // SAFETY: both pointers are valid NUL-terminated C strings; flags = 0 uses APFS CoW clone.
    let rc = unsafe { libc::clonefile(src_c.as_ptr(), dst_c.as_ptr(), 0) };
    if rc == 0 {
        return Ok(NativeCloneOutcome::Cloned);
    }
    let err = std::io::Error::last_os_error();
    let _ = fs::remove_dir_all(dst);
    match err.raw_os_error() {
        Some(code)
            if code == libc::EXDEV
                || code == libc::ENOTSUP
                || code == libc::EOPNOTSUPP
                || code == libc::EINVAL
                || code == libc::ENOSYS =>
        {
            Ok(NativeCloneOutcome::Unsupported(err.to_string()))
        }
        _ => Err(CowWorkspaceError::Io(err)),
    }
}

#[cfg(target_os = "linux")]
fn native_cow_clone(
    src: &Path,
    dst: &Path,
) -> std::result::Result<NativeCloneOutcome, CowWorkspaceError> {
    match reflink_walk(src, dst) {
        Ok(()) => Ok(NativeCloneOutcome::Cloned),
        Err(ReflinkWalkError::Unsupported(reason)) => {
            let _ = fs::remove_dir_all(dst);
            Ok(NativeCloneOutcome::Unsupported(reason))
        }
        Err(ReflinkWalkError::Io(err)) => {
            let _ = fs::remove_dir_all(dst);
            Err(CowWorkspaceError::Io(err))
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn native_cow_clone(
    _src: &Path,
    _dst: &Path,
) -> std::result::Result<NativeCloneOutcome, CowWorkspaceError> {
    Ok(NativeCloneOutcome::Unsupported(
        "native OS CoW cloning is only supported on macOS APFS and Linux Btrfs/XFS".to_string(),
    ))
}

#[cfg(target_os = "linux")]
enum ReflinkWalkError {
    Unsupported(String),
    Io(std::io::Error),
}

#[cfg(target_os = "linux")]
impl From<std::io::Error> for ReflinkWalkError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

#[cfg(target_os = "linux")]
fn reflink_walk(src_dir: &Path, dst_dir: &Path) -> std::result::Result<(), ReflinkWalkError> {
    use std::os::unix::fs::PermissionsExt;

    let src_meta = fs::symlink_metadata(src_dir)?;
    fs::create_dir_all(dst_dir)?;
    let mut dir_modes_to_restore: Vec<(PathBuf, u32)> = Vec::new();
    let mode = src_meta.mode() & 0o7777;
    if (mode & 0o200) == 0 {
        dir_modes_to_restore.push((dst_dir.to_path_buf(), mode));
    } else {
        fs::set_permissions(dst_dir, fs::Permissions::from_mode(mode))?;
    }

    reflink_walk_inner(src_dir, dst_dir, &mut dir_modes_to_restore)?;

    for (dir, mode) in dir_modes_to_restore.into_iter().rev() {
        fs::set_permissions(&dir, fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn reflink_walk_inner(
    src_dir: &Path,
    dst_dir: &Path,
    dir_modes_to_restore: &mut Vec<(PathBuf, u32)>,
) -> std::result::Result<(), ReflinkWalkError> {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::io::AsRawFd;

    // Linux FICLONE ioctl (`_IOW(0x94, 9, int)` = 0x40049409).
    const FICLONE_IOCTL: u32 = 0x4004_9409;

    for entry in fs::read_dir(src_dir)? {
        let entry = entry?;
        let file_name = entry.file_name();
        let src_path = entry.path();
        let dst_path = dst_dir.join(&file_name);
        let meta = fs::symlink_metadata(&src_path)?;
        let file_type = meta.file_type();

        if file_type.is_symlink() {
            let target = fs::read_link(&src_path)?;
            std::os::unix::fs::symlink(target, &dst_path)?;
        } else if file_type.is_dir() {
            fs::create_dir(&dst_path)?;
            let mode = meta.mode() & 0o7777;
            if (mode & 0o200) == 0 {
                dir_modes_to_restore.push((dst_path.clone(), mode));
            } else {
                fs::set_permissions(&dst_path, fs::Permissions::from_mode(mode))?;
            }
            reflink_walk_inner(&src_path, &dst_path, dir_modes_to_restore)?;
        } else if file_type.is_file() {
            let src_file = fs::File::open(&src_path)?;
            let dst_file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&dst_path)?;
            // SAFETY: valid open file descriptors passed to Linux FICLONE ioctl.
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
                    Some(code)
                        if code == libc::EXDEV
                            || code == libc::EOPNOTSUPP
                            || code == libc::ENOTSUP
                            || code == libc::EINVAL
                            || code == libc::ENOSYS =>
                    {
                        Err(ReflinkWalkError::Unsupported(err.to_string()))
                    }
                    _ => Err(ReflinkWalkError::Io(err)),
                };
            }
            let mode = meta.mode() & 0o7777;
            fs::set_permissions(&dst_path, fs::Permissions::from_mode(mode))?;
        }
    }
    Ok(())
}

/// Clone only Git metadata, without object hard links, origin or a checkout
/// that could overwrite dirty input. Git resolves the linked checkout's HEAD.
fn clone_git_metadata(source: &Path, destination: &Path) -> Result<()> {
    let clone = Command::new("git")
        .args([
            "clone",
            "--local",
            "--no-hardlinks",
            "--no-checkout",
            "--template=",
            "--origin=origin",
        ])
        .arg(source)
        .arg(destination)
        .output()?;
    anyhow::ensure!(clone.status.success(), "clone private Git metadata failed");
    let remove = Command::new("git")
        .arg("-C")
        .arg(destination)
        .args(["remote", "remove", "origin"])
        .output()?;
    anyhow::ensure!(remove.status.success(), "detach private Git origin failed");
    Ok(())
}

fn initialize_index(tree: &Path) -> Result<()> {
    let output = Command::new("git")
        .arg("-C")
        .arg(tree)
        .args(["read-tree", "HEAD"])
        .output()?;
    anyhow::ensure!(
        output.status.success(),
        "initializing worktree index failed"
    );
    Ok(())
}

/// Keep HEAD as the Git index while populating the actual dirty input, including
/// untracked files, caches and deletions. Never follow input symlinks.
fn populate_worktree(source: &Path, tree: &Path) -> Result<()> {
    initialize_index(tree)?;
    copy_input(source, tree, true)
}

fn copy_input(source: &Path, tree: &Path, root: bool) -> Result<()> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        if root && entry.file_name() == ".git" {
            continue;
        }
        let dest = tree.join(entry.file_name());
        let meta = entry.file_type()?;
        if meta.is_symlink() {
            std::os::unix::fs::symlink(fs::read_link(entry.path())?, dest)?;
        } else if meta.is_dir() {
            fs::create_dir(&dest)?;
            copy_input(&entry.path(), &dest, false)?;
            fs::set_permissions(dest, entry.metadata()?.permissions())?;
        } else if meta.is_file() {
            fs::copy(entry.path(), dest)?;
        } else {
            anyhow::bail!("unsupported special file in workspace input");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_attempt_native_cow_handles_same_device_btrfs_and_forced_fallback() {
        assert!(should_attempt_native_cow(true, false, false));
        assert!(should_attempt_native_cow(false, true, false));
        assert!(should_attempt_native_cow(true, true, false));
        assert!(!should_attempt_native_cow(false, false, false));
        assert!(!should_attempt_native_cow(true, false, true));
        assert!(!should_attempt_native_cow(false, true, true));
        assert!(!should_attempt_native_cow(true, true, true));
    }

    #[test]
    fn both_on_linux_btrfs_fails_closed_for_missing_paths() {
        let missing = Path::new("/nonexistent-alan-btrfs-probe-path");
        assert!(!both_on_linux_btrfs(missing, missing));
    }
}
