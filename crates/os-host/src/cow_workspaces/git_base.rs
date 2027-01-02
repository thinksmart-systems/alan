//! Git base verification, clean detached worktree materialization, and
//! disk-space preflight guards for CoW workspaces.

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::Command;

use alan_agent_engine::OpaqueResourcePath;

use super::clone::is_git_repo_root;
use super::hash::sha256_hex;
use super::types::CowWorkspaceError;

/// Observed Git metadata of a Host source directory at workspace creation time.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct GitBaseSnapshot {
    pub(crate) is_git: bool,
    pub(crate) head_oid: Option<String>,
    pub(crate) branch: Option<String>,
    pub(crate) dirty: bool,
}

/// Verified Git commit identity used for clean worktree isolation or branch export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VerifiedGitBase {
    pub(crate) commit_oid: String,
    pub(crate) branch: Option<String>,
}

fn git_cmd(host_root: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.env("LC_ALL", "C").arg("-C").arg(host_root);
    cmd
}

/// Inspect the Host directory's Git repository state without modifying it.
pub(crate) fn inspect_git_base(host_root: &Path) -> GitBaseSnapshot {
    if !is_git_repo_root(host_root) {
        return GitBaseSnapshot::default();
    }
    let head_oid = git_cmd(host_root)
        .args(["rev-parse", "--verify", "HEAD"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|s| !s.is_empty());

    let branch = git_cmd(host_root)
        .args(["symbolic-ref", "--short", "-q", "HEAD"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|s| !s.is_empty());

    let dirty = git_cmd(host_root)
        .args(["status", "--porcelain", "--untracked-files=normal"])
        .output()
        .map(|out| !out.status.success() || !out.stdout.is_empty())
        .unwrap_or(true);

    GitBaseSnapshot {
        is_git: true,
        head_oid,
        branch,
        dirty,
    }
}

/// Verify that `host_root` satisfies a clean Git base / branch requirement.
pub(crate) fn verify_clean_git_base(
    host_root: &Path,
    expected_rev: Option<&str>,
    require_clean_host_tree: bool,
) -> std::result::Result<VerifiedGitBase, CowWorkspaceError> {
    let snapshot = inspect_git_base(host_root);
    if !snapshot.is_git {
        return Err(CowWorkspaceError::NotAGitRepository);
    }
    let Some(head_oid) = snapshot.head_oid else {
        return Err(CowWorkspaceError::UnbornGitHead);
    };
    if require_clean_host_tree && snapshot.dirty {
        return Err(CowWorkspaceError::DirtySourceTree);
    }
    if let Some(raw_expected) = expected_rev {
        let expected = raw_expected.trim();
        if expected.is_empty() || expected.starts_with('-') {
            return Err(CowWorkspaceError::InvalidInput(
                "expected Git revision must be non-empty and not start with `-`".into(),
            ));
        }
        let resolved = git_cmd(host_root)
            .args(["rev-parse", "--verify", &format!("{expected}^{{commit}}")])
            .output()?;
        if !resolved.status.success() {
            return Err(CowWorkspaceError::BaseRevisionMismatch {
                expected: expected.to_string(),
                actual: head_oid,
            });
        }
        let expected_oid = String::from_utf8_lossy(&resolved.stdout).trim().to_string();
        if expected_oid != head_oid {
            return Err(CowWorkspaceError::BaseRevisionMismatch {
                expected: expected.to_string(),
                actual: head_oid,
            });
        }
        let explicit_branch_ref = expected
            .strip_prefix("refs/heads/")
            .or_else(|| expected.strip_prefix("heads/"));
        let short_branch = explicit_branch_ref.unwrap_or(expected);
        let is_local_branch = !short_branch.is_empty()
            && !short_branch.starts_with('-')
            && git_cmd(host_root)
                .args([
                    "show-ref",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{short_branch}"),
                ])
                .status()
                .is_ok_and(|s| s.success());
        if (explicit_branch_ref.is_some() || is_local_branch)
            && snapshot.branch.as_deref() != Some(short_branch)
        {
            return Err(CowWorkspaceError::BaseRevisionMismatch {
                expected: expected.to_string(),
                actual: snapshot.branch.unwrap_or(head_oid),
            });
        }
    }
    Ok(VerifiedGitBase {
        commit_oid: head_oid,
        branch: snapshot.branch,
    })
}

/// Materialize a strictly clean detached `git worktree` at `verified_oid` without
/// copying any uncommitted or untracked files from `host_root`.
pub(crate) fn materialize_clean_git_worktree(
    host_root: &Path,
    tree_path: &Path,
    verified_oid: &str,
) -> std::result::Result<(), CowWorkspaceError> {
    let output = git_cmd(host_root)
        .args(["worktree", "add", "--detach"])
        .arg(tree_path)
        .arg(verified_oid)
        .output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
        if stderr.contains("no space left on device") || stderr.contains("disk quota exceeded") {
            return Err(CowWorkspaceError::InsufficientDiskSpace {
                available_bytes: 0,
                required_bytes: 1,
            });
        }
        return Err(CowWorkspaceError::Other(anyhow::anyhow!(
            "git worktree add (clean base) failed with status {}",
            output.status
        )));
    }
    Ok(())
}

/// Probe available free bytes on the filesystem containing `path` and fail closed
/// when below `min_free_bytes`.
pub(crate) fn check_disk_space(
    path: &Path,
    min_free_bytes: u64,
) -> std::result::Result<u64, CowWorkspaceError> {
    let mut probe = if path.as_os_str().is_empty() {
        Path::new(".")
    } else {
        path
    };
    while !probe.exists() {
        let Some(parent) = probe.parent() else {
            break;
        };
        if parent.as_os_str().is_empty() {
            probe = Path::new(".");
            break;
        }
        probe = parent;
    }
    let available = available_disk_bytes(probe)?;
    if available < min_free_bytes {
        return Err(CowWorkspaceError::InsufficientDiskSpace {
            available_bytes: available,
            required_bytes: min_free_bytes,
        });
    }
    Ok(available)
}

/// Classify low-level `ENOSPC` / `EDQUOT` I/O failures as [`CowWorkspaceError::InsufficientDiskSpace`].
pub(crate) fn classify_io_error(err: std::io::Error, required_bytes: u64) -> CowWorkspaceError {
    if is_disk_space_io_error(&err) {
        return CowWorkspaceError::InsufficientDiskSpace {
            available_bytes: 0,
            required_bytes,
        };
    }
    CowWorkspaceError::Io(err)
}

/// Walk an `anyhow::Error` chain to surface `ENOSPC`/`EDQUOT` as [`CowWorkspaceError::InsufficientDiskSpace`].
pub(crate) fn classify_anyhow_error(err: anyhow::Error, required_bytes: u64) -> CowWorkspaceError {
    for cause in err.chain() {
        if let Some(io_err) = cause.downcast_ref::<std::io::Error>()
            && is_disk_space_io_error(io_err)
        {
            return CowWorkspaceError::InsufficientDiskSpace {
                available_bytes: 0,
                required_bytes,
            };
        }
    }
    CowWorkspaceError::Other(err)
}

fn is_disk_space_io_error(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::StorageFull
        || matches!(err.raw_os_error(), Some(libc::ENOSPC | libc::EDQUOT))
}

#[allow(unsafe_code, reason = "POSIX statvfs free-space check")]
fn available_disk_bytes(path: &Path) -> std::result::Result<u64, CowWorkspaceError> {
    let path_c = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| CowWorkspaceError::InvalidInput("NUL byte in disk-space probe path".into()))?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path_c` is a valid NUL-terminated path and `stat` is writable storage.
    let rc = unsafe { libc::statvfs(path_c.as_ptr(), stat.as_mut_ptr()) };
    if rc != 0 {
        return Err(CowWorkspaceError::Io(std::io::Error::last_os_error()));
    }
    // SAFETY: `statvfs` returned 0, initializing all fields.
    let stat = unsafe { stat.assume_init() };
    #[allow(
        clippy::unnecessary_cast,
        reason = "libc::statvfs field widths differ across macOS and Linux targets"
    )]
    let block_size = if stat.f_frsize > 0 {
        stat.f_frsize as u64
    } else {
        stat.f_bsize as u64
    };
    #[allow(
        clippy::unnecessary_cast,
        reason = "libc::statvfs field widths differ across macOS and Linux targets"
    )]
    let avail_blocks = stat.f_bavail as u64;
    Ok(avail_blocks.saturating_mul(block_size))
}

/// Verify that `refs/heads/<branch>` in `host_root` still resolves to `expected_oid`.
pub(crate) fn verify_git_branch_oid(host_root: &Path, branch: &str, expected_oid: &str) -> bool {
    if branch.is_empty() || branch.starts_with('-') {
        return false;
    }
    git_cmd(host_root)
        .args(["rev-parse", "--verify", &format!("refs/heads/{branch}")])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .is_some_and(|out| String::from_utf8_lossy(&out.stdout).trim() == expected_oid)
}

/// Compute an opaque canonical resource ancestry path for `host_root` using hashed
/// `(st_dev, st_ino)` tokens from `/` down to `host_root` without leaking raw paths.
pub(crate) fn opaque_resource_path(host_root: &Path) -> Option<OpaqueResourcePath> {
    let canonical = dunce::canonicalize(host_root).ok()?;
    let mut ancestors: Vec<&Path> = canonical.ancestors().collect();
    ancestors.reverse();
    let mut tokens = Vec::with_capacity(ancestors.len());
    for dir in ancestors {
        let meta = std::fs::metadata(dir).ok()?;
        let mut bytes = Vec::with_capacity(16);
        bytes.extend_from_slice(&meta.dev().to_le_bytes());
        bytes.extend_from_slice(&meta.ino().to_le_bytes());
        tokens.push(sha256_hex(&bytes));
    }
    OpaqueResourcePath::from_tokens(tokens)
}
