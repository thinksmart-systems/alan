//! Stage durable bytes away from the shared fid table. Only the caller that
//! still owns a live export can publish the staged file.
use std::fs::File;
use std::io::Write as _;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::io::{AsRawFd, RawFd};
use std::sync::atomic::{AtomicU64, Ordering};

use alan_ap::ErrorCode;

use super::{
    HostFileIdentity, HostHandle, create_child_file_with_mode, ensure_same_file_identity,
    open_parent_for_entry, openat_file, reject_multiply_linked_file, rename_child, unlink_child,
};

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

pub(super) struct StagedFile {
    parent: HostHandle,
    rel: Vec<String>,
    expected: HostFileIdentity,
    mode: u32,
    pending: Option<String>,
}

impl StagedFile {
    pub(super) fn prepare(
        root: &File,
        rel: Vec<String>,
        expected: HostFileIdentity,
        bytes: Vec<u8>,
    ) -> Result<Self, ErrorCode> {
        let (parent, name) = open_parent_for_entry(root, &rel)?;
        let mode = target_mode(&parent, &name, expected)?;
        let (temp_name, mut file) = create_replacement_temp_file(parent.file.as_raw_fd(), mode)?;
        let staged = Self {
            parent,
            rel,
            expected,
            mode,
            pending: Some(temp_name),
        };
        file.set_permissions(std::fs::Permissions::from_mode(mode))
            .and_then(|_| file.write_all(&bytes))
            .and_then(|_| file.sync_all())
            .map_err(|_| ErrorCode::Io)?;
        Ok(staged)
    }

    pub(super) fn publish(mut self, root: &File) -> Result<(), ErrorCode> {
        let (parent, name) = open_parent_for_entry(root, &self.rel)?;
        if parent.metadata.dev() != self.parent.metadata.dev()
            || parent.metadata.ino() != self.parent.metadata.ino()
            || target_mode(&parent, &name, self.expected)? != self.mode
        {
            return Err(ErrorCode::NoAccess);
        }
        let pending = self.pending.as_deref().ok_or(ErrorCode::Io)?;
        rename_child(parent.file.as_raw_fd(), pending, &name)?;
        self.pending = None;
        Ok(())
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        if let Some(name) = self.pending.take() {
            let _ = unlink_child(self.parent.file.as_raw_fd(), &name, 0);
        }
    }
}

fn target_mode(
    parent: &HostHandle,
    name: &str,
    expected: HostFileIdentity,
) -> Result<u32, ErrorCode> {
    let existing = openat_file(
        parent.file.as_raw_fd(),
        name,
        libc::O_WRONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK,
        0,
    )?;
    let metadata = existing.metadata().map_err(|_| ErrorCode::Io)?;
    if !metadata.is_file() {
        return Err(ErrorCode::Unsupported);
    }
    reject_multiply_linked_file(&metadata)?;
    ensure_same_file_identity(&metadata, expected)?;
    Ok(metadata.mode() & 0o7777)
}

fn create_replacement_temp_file(
    parent_fd: RawFd,
    mode: u32,
) -> Result<(String, std::fs::File), ErrorCode> {
    for _ in 0..16 {
        let counter = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let name = format!(".alan-hostfs-replace-{}-{counter}", std::process::id());
        match create_child_file_with_mode(parent_fd, &name, mode as libc::mode_t) {
            Ok(file) => return Ok((name, file)),
            Err(ErrorCode::BadRequest) => continue,
            Err(error) => return Err(error),
        }
    }
    Err(ErrorCode::Io)
}
