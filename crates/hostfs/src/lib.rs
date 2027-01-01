//! alan-hostfs — host directory file server for Alan OS.
//!
//! `HostDirFs` exposes one canonical host directory as an ordinary aP file tree.
//! It is intentionally a file server, not kernel state: namespace access is still
//! owned by `alan-kernel`, while this crate only maps a declared host root to aP
//! fid operations and rejects any path that escapes that root.

#![allow(unsafe_code, reason = "POSIX dirfd syscalls for hostfs")]
#![deny(clippy::print_stdout, clippy::print_stderr)]
mod policy;
mod secret_guard;

pub use policy::{
    HostDirPolicy, PathClass, component_matches, component_starts_with, is_cargo_credentials_path,
    lexically_normalize, path_matches_layer1_deny_entry, resolve_with_existing_parents,
};
pub use secret_guard::{MAX_SINGLE_USE_SECRET_READ_BYTES, is_layer2_secret_filename};

use std::collections::HashMap;
use std::ffi::CString;
use std::io::{Read as _, SeekFrom, Write as _};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::io::{AsRawFd, FromRawFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use alan_ap::{ErrorCode, Fid, FileKind, Offset, OpenMode, Qid, Stat};
use policy::directory_listing;
use secret_guard::{
    ActiveSecretRead, SingleUseSecretReads, authorize_open_read_layer2, authorize_read_layer2,
    map_create_error, map_open_error, map_remove_error, qid_path, qid_path_for_rel,
    qid_path_from_stat, qid_version_from_duration, slice, validate_name, validate_rel,
};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

const MAX_BUFFERED_FILE_BYTES: usize = 64 * 1024 * 1024;
static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostDirAccess {
    ReadOnly,
    ReadWrite,
}

impl HostDirAccess {
    pub const fn writable(self) -> bool {
        matches!(self, Self::ReadWrite)
    }
}

/// Host-directory-backed aP file server.
pub struct HostDirFs {
    root: PathBuf,
    root_dir: std::fs::File,
    access: HostDirAccess,
    policy: HostDirPolicy,
    state: Mutex<HostDirState>,
}

type FidKey = (Option<u64>, Fid);

pub(crate) struct HostDirState {
    active: bool,
    fids: HashMap<FidKey, HostFid>,
    pub(crate) secret_reads: SingleUseSecretReads,
}

struct HostFid {
    rel: Vec<String>,
    mode: Option<OpenMode>,
    write_identity: Option<HostFileIdentity>,
    write_buf: Vec<u8>,
    wrote: bool,
    write_failed: bool,
    secret_read_permit: Option<ActiveSecretRead>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HostFileIdentity {
    dev: u64,
    ino: u64,
    mtime: i64,
    mtime_nsec: i64,
    len: u64,
}

impl HostFileIdentity {
    pub(crate) fn from_metadata(metadata: &std::fs::Metadata) -> Self {
        Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
            mtime: metadata.mtime(),
            mtime_nsec: metadata.mtime_nsec(),
            len: metadata.len(),
        }
    }
}

impl HostDirFs {
    /// Export an existing host directory as an aP tree.
    pub fn new(root: impl AsRef<Path>, access: HostDirAccess) -> Result<Self, ErrorCode> {
        let root = std::fs::canonicalize(root).map_err(|_| ErrorCode::NotFound)?;
        if !root.is_dir() {
            return Err(ErrorCode::NotDirectory);
        }
        let root_dir = open_root_dir(&root)?;
        Ok(Self {
            root,
            root_dir,
            access,
            policy: HostDirPolicy::default(),
            state: Mutex::new(HostDirState {
                active: true,
                fids: HashMap::new(),
                secret_reads: SingleUseSecretReads::default(),
            }),
        })
    }

    /// Attach a read-denylist and protected-subpath write policy to this export.
    pub fn with_policy(mut self, policy: HostDirPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Invalidate this export, including existing fids and uncommitted writes.
    ///
    /// Revocation and filesystem mutations share the state lock: no buffered save,
    /// create or remove can commit after this returns. An already admitted read
    /// may finish; subsequent requests fail with `NoAccess`.
    pub fn revoke(&self) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.active = false;
        state.fids.clear();
        state.secret_reads.clear();
    }

    pub(crate) fn live_state(&self) -> Result<MutexGuard<'_, HostDirState>, ErrorCode> {
        let state = self.state.lock().map_err(|_| ErrorCode::Io)?;
        if !state.active {
            return Err(ErrorCode::NoAccess);
        }
        Ok(state)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Whether the backing path still names the directory retained by this export.
    pub fn backing_root_is_current(&self) -> bool {
        std::fs::symlink_metadata(&self.root).is_ok_and(|current| self.root_matches(&current))
    }

    /// Compare an opened directory with the live root retained by this export.
    pub fn root_matches(&self, directory: &std::fs::Metadata) -> bool {
        self.root_dir.metadata().is_ok_and(|retained| {
            directory.is_dir()
                && directory.dev() == retained.dev()
                && directory.ino() == retained.ino()
        })
    }

    pub const fn access(&self) -> HostDirAccess {
        self.access
    }

    fn rel_for_fid(
        fids: &HashMap<FidKey, HostFid>,
        caller_id: Option<u64>,
        fid: Fid,
    ) -> Result<Vec<String>, ErrorCode> {
        if fid == Fid::ROOT {
            return Ok(Vec::new());
        }
        fids.get(&(caller_id, fid))
            .map(|fid| fid.rel.clone())
            .ok_or(ErrorCode::NotFound)
    }

    pub(crate) fn existing_handle(&self, rel: &[String]) -> Result<HostHandle, ErrorCode> {
        open_existing_handle(&self.root_dir, rel, libc::O_RDONLY)
    }

    fn existing_write_handle(&self, rel: &[String]) -> Result<HostHandle, ErrorCode> {
        open_existing_handle(&self.root_dir, rel, libc::O_WRONLY)
    }

    fn parent_handle(&self, rel: &[String], name: &str) -> Result<HostHandle, ErrorCode> {
        validate_name(name)?;
        let parent = self.existing_handle(rel)?;
        if !parent.metadata.is_dir() {
            return Err(ErrorCode::NotDirectory);
        }
        Ok(parent)
    }

    fn qid_for_metadata(&self, metadata: &std::fs::Metadata) -> Result<Qid, ErrorCode> {
        let kind = file_kind(metadata)?;
        let version = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(qid_version_from_duration)
            .unwrap_or(0);
        Ok(Qid {
            kind,
            version,
            path: qid_path(metadata),
        })
    }

    fn symlink_qid_for_rel(&self, rel: &[String]) -> Result<Qid, ErrorCode> {
        if !self.access.writable() {
            return Err(ErrorCode::NoAccess);
        }
        let (parent, name) = open_parent_for_entry(&self.root_dir, rel)?;
        match entry_kind_at(parent.file.as_raw_fd(), &name)? {
            HostEntryKind::Symlink => Ok(Qid {
                kind: FileKind::File,
                version: 0,
                path: qid_path_for_rel(rel),
            }),
            HostEntryKind::Dir | HostEntryKind::File => Err(ErrorCode::NoAccess),
        }
    }

    fn qid_for_rel_no_follow(&self, rel: &[String]) -> Result<Qid, ErrorCode> {
        if rel.is_empty() {
            return self.qid_for_metadata(&self.root_dir.metadata().map_err(|_| ErrorCode::Io)?);
        }
        let (parent, name) = open_parent_for_entry(&self.root_dir, rel)?;
        let stat = entry_stat_at(parent.file.as_raw_fd(), &name)?;
        qid_for_entry_stat(&stat)
    }

    pub(crate) fn entry_kind_for_rel(&self, rel: &[String]) -> Result<HostEntryKind, ErrorCode> {
        validate_rel(rel)?;
        if rel.is_empty() {
            return Ok(HostEntryKind::Dir);
        }
        let (parent, name) = open_parent_for_entry(&self.root_dir, rel)?;
        entry_kind_at(parent.file.as_raw_fd(), &name)
    }
}

impl HostDirFs {
    pub(crate) async fn walk_for_caller(
        &self,
        caller_id: Option<u64>,
        fid: Fid,
        newfid: Fid,
        names: &[String],
    ) -> Result<Qid, ErrorCode> {
        let mut state = self.live_state()?;
        let fids = &mut state.fids;
        if newfid == Fid::ROOT || fids.contains_key(&(caller_id, newfid)) {
            return Err(ErrorCode::BadRequest);
        }
        let mut rel = Self::rel_for_fid(fids, caller_id, fid)?;
        let base = self.existing_handle(&rel)?;
        if !names.is_empty() && !base.is_dir() {
            return Err(ErrorCode::NotDirectory);
        }
        rel.extend(names.iter().cloned());
        validate_rel(&rel)?;
        self.policy.check_read(&rel)?;
        let qid = match self.existing_handle(&rel) {
            Ok(handle) => self.qid_for_metadata(&handle.metadata)?,
            Err(ErrorCode::NoAccess) => match self.qid_for_rel_no_follow(&rel) {
                Ok(qid) => qid,
                Err(ErrorCode::NoAccess) => self.symlink_qid_for_rel(&rel)?,
                Err(error) => return Err(error),
            },
            Err(error) => return Err(error),
        };
        fids.insert(
            (caller_id, newfid),
            HostFid {
                rel,
                mode: None,
                write_identity: None,
                write_buf: Vec::new(),
                wrote: false,
                write_failed: false,
                secret_read_permit: None,
            },
        );
        Ok(qid)
    }

    pub(crate) async fn open_for_caller(
        &self,
        caller_id: Option<u64>,
        fid: Fid,
        mode: OpenMode,
    ) -> Result<Qid, ErrorCode> {
        if mode.is_write() && !self.access.writable() {
            return Err(ErrorCode::NoAccess);
        }
        let mut state = self.live_state()?;
        let rel = Self::rel_for_fid(&state.fids, caller_id, fid)?;
        if state
            .fids
            .get(&(caller_id, fid))
            .is_some_and(|fid_state| fid_state.mode.is_some())
        {
            return Err(ErrorCode::BadRequest);
        }
        self.policy.check_read(&rel)?;
        if mode.is_write() {
            self.policy.check_write(&rel)?;
            debug_assert_ne!(
                self.policy.classify_path(&rel),
                PathClass::Layer2Secret,
                "Layer 2 secret path must never pass write open authorization"
            );
        }
        let mut write_seed = None;
        let mut write_identity = None;
        let mut secret_read_permit = None;
        let qid = match mode {
            OpenMode::Read => {
                let (handle, permit) =
                    authorize_open_read_layer2(self, &mut state, caller_id, &rel)?;
                secret_read_permit = permit;
                self.qid_for_metadata(&handle.metadata)?
            }
            OpenMode::Write | OpenMode::WriteExclusive => match self.entry_kind_for_rel(&rel)? {
                HostEntryKind::Dir => return Err(ErrorCode::IsDirectory),
                HostEntryKind::Symlink => return Err(ErrorCode::NoAccess),
                HostEntryKind::File => {
                    let handle = self.existing_write_handle(&rel)?;
                    reject_multiply_linked_file(&handle.metadata)?;
                    write_identity = Some(HostFileIdentity::from_metadata(&handle.metadata));
                    self.qid_for_metadata(&handle.metadata)?
                }
            },
            OpenMode::ReadWrite => {
                let handle = self.existing_handle(&rel)?;
                let qid = self.qid_for_metadata(&handle.metadata)?;
                if qid.kind == FileKind::Dir {
                    return Err(ErrorCode::IsDirectory);
                }
                let read_identity = HostFileIdentity::from_metadata(&handle.metadata);
                let write_handle = self.existing_write_handle(&rel)?;
                reject_multiply_linked_file(&write_handle.metadata)?;
                ensure_same_file_identity(&write_handle.metadata, read_identity)?;
                drop(write_handle);
                write_seed = Some(read_file_for_write_seed(handle.file)?);
                write_identity = Some(read_identity);
                qid
            }
        };
        if let Some(fid_state) = state.fids.get_mut(&(caller_id, fid)) {
            fid_state.mode = Some(mode);
            fid_state.write_identity = write_identity;
            fid_state.secret_read_permit = secret_read_permit;
            if let Some(seed) = write_seed {
                fid_state.write_buf = seed;
            }
        }
        Ok(qid)
    }

    pub(crate) async fn read_for_caller(
        &self,
        caller_id: Option<u64>,
        fid: Fid,
        offset: Offset,
        count: u32,
    ) -> Result<Vec<u8>, ErrorCode> {
        let (rel, handle, read_count) = {
            let state = self.live_state()?;
            let rel = Self::rel_for_fid(&state.fids, caller_id, fid)?;
            let open = state.fids.get(&(caller_id, fid));
            if let Some(entry) = open
                && !entry.mode.is_some_and(OpenMode::is_read)
            {
                return Err(ErrorCode::NoAccess);
            }
            self.policy.check_read(&rel)?;
            let handle = self.existing_handle(&rel)?;
            if handle.metadata.is_file() && count as usize > MAX_BUFFERED_FILE_BYTES {
                return Err(ErrorCode::BadRequest);
            }
            let effective_count = authorize_read_layer2(
                &self.policy,
                &rel,
                &handle.metadata,
                open.and_then(|entry| entry.secret_read_permit),
                offset,
                count,
            )?;
            if let Some(writer) = open.filter(|entry| entry.wrote) {
                let identity = writer.write_identity.ok_or(ErrorCode::BadRequest)?;
                ensure_same_file_identity(&handle.metadata, identity)?;
                return Ok(slice(&writer.write_buf, offset, effective_count));
            }
            (rel, handle, effective_count)
        };
        if handle.metadata.is_dir() {
            let bytes = directory_listing(handle.file, &rel, &self.policy)?;
            return Ok(slice(&bytes, offset, read_count));
        }
        if !handle.metadata.is_file() {
            return Err(ErrorCode::Unsupported);
        }
        if read_count == 0 {
            return Ok(Vec::new());
        }
        let mut file = tokio::fs::File::from_std(handle.file);
        file.seek(SeekFrom::Start(offset))
            .await
            .map_err(|_| ErrorCode::Io)?;
        let mut bytes = vec![0; read_count as usize];
        let read = file.read(&mut bytes).await.map_err(|_| ErrorCode::Io)?;
        bytes.truncate(read);
        Ok(bytes)
    }

    pub(crate) async fn write_for_caller(
        &self,
        caller_id: Option<u64>,
        fid: Fid,
        offset: Offset,
        data: &[u8],
    ) -> Result<u32, ErrorCode> {
        if !self.access.writable() {
            return Err(ErrorCode::NoAccess);
        }
        let mut state = self.live_state()?;
        let fids = &mut state.fids;
        let fid_state = fids.get_mut(&(caller_id, fid)).ok_or(ErrorCode::NotFound)?;
        if fid_state.write_failed {
            return Err(ErrorCode::BadRequest);
        }
        if !fid_state.mode.is_some_and(OpenMode::is_write) {
            return Err(ErrorCode::NoAccess);
        }
        self.policy
            .check_write(&fid_state.rel)
            .inspect_err(|_| fid_state.write_failed = true)?;
        debug_assert_ne!(
            self.policy.classify_path(&fid_state.rel),
            PathClass::Layer2Secret,
            "Layer 2 secret path must never pass write_for_caller"
        );
        match self.entry_kind_for_rel(&fid_state.rel) {
            Ok(HostEntryKind::File) => {}
            Ok(HostEntryKind::Dir) => {
                fid_state.write_failed = true;
                return Err(ErrorCode::IsDirectory);
            }
            Ok(HostEntryKind::Symlink) => {
                fid_state.write_failed = true;
                return Err(ErrorCode::NoAccess);
            }
            Err(err) => {
                fid_state.write_failed = true;
                return Err(err);
            }
        }
        let Some(start) = usize::try_from(offset).ok() else {
            fid_state.write_failed = true;
            return Err(ErrorCode::BadRequest);
        };
        let Some(end) = start
            .checked_add(data.len())
            .filter(|&end| end <= MAX_BUFFERED_FILE_BYTES)
        else {
            fid_state.write_failed = true;
            return Err(ErrorCode::BadRequest);
        };
        if fid_state.write_buf.len() < end {
            fid_state.write_buf.resize(end, 0);
        }
        fid_state.write_buf[start..end].copy_from_slice(data);
        fid_state.wrote = true;
        Ok(data.len() as u32)
    }

    pub(crate) async fn stat_for_caller(
        &self,
        caller_id: Option<u64>,
        fid: Fid,
    ) -> Result<Stat, ErrorCode> {
        let state = self.live_state()?;
        let rel = Self::rel_for_fid(&state.fids, caller_id, fid)?;
        self.policy.check_read(&rel)?;

        if rel.is_empty() {
            let handle = self.existing_handle(&rel)?;
            let qid = self.qid_for_metadata(&handle.metadata)?;
            let length = directory_listing(handle.file, &rel, &self.policy)?.len() as u64;
            return Ok(Stat {
                name: String::new(),
                qid,
                length,
                executable: false,
                writable: false,
            });
        }

        let stat = entry_stat_for_rel_no_follow(&self.root_dir, &rel)?;
        let kind = entry_kind_from_stat(&stat)?;
        let qid = qid_for_entry_stat(&stat)?;
        let length = match kind {
            HostEntryKind::File
                if let Some(writer) = state.fids.get(&(caller_id, fid)).filter(|f| f.wrote) =>
            {
                let identity = writer.write_identity.ok_or(ErrorCode::BadRequest)?;
                ensure_same_file_identity(&self.existing_handle(&rel)?.metadata, identity)?;
                writer.write_buf.len() as u64
            }
            HostEntryKind::File => u64::try_from(stat.st_size).map_err(|_| ErrorCode::Io)?,
            HostEntryKind::Dir => {
                let handle = self.existing_handle(&rel)?;
                directory_listing(handle.file, &rel, &self.policy)?.len() as u64
            }
            HostEntryKind::Symlink => return Err(ErrorCode::NoAccess),
        };
        Ok(Stat {
            name: rel.last().cloned().unwrap_or_default(),
            qid,
            length,
            executable: kind == HostEntryKind::File && stat.st_mode as libc::mode_t & 0o111 != 0,
            writable: self.access.writable()
                && qid.kind == FileKind::File
                && !self.policy.is_write_protected(&rel),
        })
    }

    pub(crate) async fn create_for_caller(
        &self,
        caller_id: Option<u64>,
        fid: Fid,
        newfid: Fid,
        name: &str,
        kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        if !self.access.writable() {
            return Err(ErrorCode::NoAccess);
        }
        let mut state = self.live_state()?;
        let fids = &mut state.fids;
        if newfid == Fid::ROOT || fids.contains_key(&(caller_id, newfid)) {
            return Err(ErrorCode::BadRequest);
        }
        let parent_rel = Self::rel_for_fid(fids, caller_id, fid)?;
        validate_name(name)?;
        self.policy.check_create(&parent_rel, name)?;
        debug_assert_ne!(
            self.policy.classify_child(&parent_rel, name),
            PathClass::Layer2Secret,
            "Layer 2 secret path must never pass create_for_caller"
        );
        let parent = self.parent_handle(&parent_rel, name)?;
        match kind {
            FileKind::Dir => mkdir_child(parent.file.as_raw_fd(), name)?,
            FileKind::File => {
                create_child_file(parent.file.as_raw_fd(), name)?;
            }
            FileKind::Stream | FileKind::Clone => return Err(ErrorCode::Unsupported),
        }
        let mut rel = parent_rel;
        rel.push(name.to_string());
        let handle = self.existing_handle(&rel)?;
        let qid = self.qid_for_metadata(&handle.metadata)?;
        fids.insert(
            (caller_id, newfid),
            HostFid {
                rel,
                mode: None,
                write_identity: None,
                write_buf: Vec::new(),
                wrote: false,
                write_failed: false,
                secret_read_permit: None,
            },
        );
        Ok(qid)
    }

    pub(crate) async fn remove_for_caller(
        &self,
        caller_id: Option<u64>,
        fid: Fid,
    ) -> Result<(), ErrorCode> {
        if fid == Fid::ROOT {
            return Err(ErrorCode::Unsupported);
        }
        if !self.access.writable() {
            return Err(ErrorCode::NoAccess);
        }
        let mut state = self.live_state()?;
        let fids = &mut state.fids;
        let rel = Self::rel_for_fid(fids, caller_id, fid)?;
        self.policy.check_write(&rel)?;
        remove_entry(&self.root_dir, &rel)?;
        fids.remove(&(caller_id, fid));
        Ok(())
    }

    pub(crate) async fn clunk_for_caller(
        &self,
        caller_id: Option<u64>,
        fid: Fid,
    ) -> Result<(), ErrorCode> {
        let mut state = self.live_state()?;
        if fid == Fid::ROOT {
            return Ok(());
        }
        let fids = &mut state.fids;
        let fid_state = fids.remove(&(caller_id, fid)).ok_or(ErrorCode::NotFound)?;
        if fid_state.wrote && !fid_state.write_failed {
            self.policy.check_write(&fid_state.rel)?;
            debug_assert_ne!(
                self.policy.classify_path(&fid_state.rel),
                PathClass::Layer2Secret,
                "Layer 2 secret path must never commit buffered write on clunk"
            );
            let identity = fid_state.write_identity.ok_or(ErrorCode::BadRequest)?;
            atomic_replace_file(
                &self.root_dir,
                &fid_state.rel,
                identity,
                &fid_state.write_buf,
            )?;
        }
        Ok(())
    }
}

pub(crate) struct HostHandle {
    pub(crate) file: std::fs::File,
    pub(crate) metadata: std::fs::Metadata,
}

impl HostHandle {
    fn is_dir(&self) -> bool {
        self.metadata.is_dir()
    }
}

fn open_existing_handle(
    root_dir: &std::fs::File,
    rel: &[String],
    final_access: libc::c_int,
) -> Result<HostHandle, ErrorCode> {
    validate_rel(rel)?;
    // `try_clone`/`dup` shares the directory cursor with `root_dir`. A listing
    // would therefore consume the anchor's cursor and make later root listings
    // appear empty. Re-open `.` relative to the stable anchor so every operation
    // owns an independent open-file description and directory cursor.
    let mut current = reopen_root_dir(root_dir)?;
    let mut metadata = current.metadata().map_err(|_| ErrorCode::Io)?;
    if rel.is_empty() {
        return Ok(HostHandle {
            file: current,
            metadata,
        });
    }

    for (index, name) in rel.iter().enumerate() {
        if !metadata.is_dir() {
            return Err(ErrorCode::NotDirectory);
        }
        let is_last = index + 1 == rel.len();
        let flags = if is_last {
            match entry_kind_at(current.as_raw_fd(), name)? {
                HostEntryKind::Dir => {
                    if final_access != libc::O_RDONLY {
                        return Err(ErrorCode::IsDirectory);
                    }
                    final_access | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_DIRECTORY
                }
                HostEntryKind::File => final_access | libc::O_CLOEXEC | libc::O_NOFOLLOW,
                HostEntryKind::Symlink => return Err(ErrorCode::NoAccess),
            }
        } else {
            libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_DIRECTORY
        };
        let child = openat_file(current.as_raw_fd(), name, flags, 0)?;
        metadata = child.metadata().map_err(|_| ErrorCode::Io)?;
        current = child;
    }

    Ok(HostHandle {
        file: current,
        metadata,
    })
}

fn open_parent_for_entry(
    root_dir: &std::fs::File,
    rel: &[String],
) -> Result<(HostHandle, String), ErrorCode> {
    let (name, parent_rel) = rel.split_last().ok_or(ErrorCode::Unsupported)?;
    validate_name(name)?;
    let parent = open_existing_handle(root_dir, parent_rel, libc::O_RDONLY)?;
    if !parent.metadata.is_dir() {
        return Err(ErrorCode::NotDirectory);
    }
    Ok((parent, name.clone()))
}

fn mkdir_child(parent_fd: RawFd, name: &str) -> Result<(), ErrorCode> {
    let name = c_name(name)?;
    // SAFETY: parent_fd is borrowed from an open directory and name is a live
    // NUL-terminated C string.
    let result = unsafe { libc::mkdirat(parent_fd, name.as_ptr(), 0o777) };
    if result == 0 {
        Ok(())
    } else {
        Err(map_create_error(std::io::Error::last_os_error()))
    }
}

fn create_child_file(parent_fd: RawFd, name: &str) -> Result<(), ErrorCode> {
    let file = create_child_file_with_mode(parent_fd, name, 0o666)?;
    drop(file);
    Ok(())
}

fn create_child_file_with_mode(
    parent_fd: RawFd,
    name: &str,
    mode: libc::mode_t,
) -> Result<std::fs::File, ErrorCode> {
    let name = c_name(name)?;
    // SAFETY: parent_fd is an open directory descriptor, name is a valid C string, and flags/mode
    // contain only values accepted by openat. The returned descriptor is checked before use.
    let fd = unsafe {
        libc::openat(
            parent_fd,
            name.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            mode as libc::c_uint,
        )
    };
    if fd < 0 {
        return Err(map_create_error(std::io::Error::last_os_error()));
    }
    // SAFETY: openat returned a new non-negative descriptor whose ownership transfers to File.
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

fn remove_entry(root_dir: &std::fs::File, rel: &[String]) -> Result<(), ErrorCode> {
    let (parent, name) = open_parent_for_entry(root_dir, rel)?;
    match entry_kind_at(parent.file.as_raw_fd(), &name)? {
        HostEntryKind::File | HostEntryKind::Symlink => {
            unlink_child(parent.file.as_raw_fd(), &name, 0)
        }
        HostEntryKind::Dir => unlink_child(parent.file.as_raw_fd(), &name, libc::AT_REMOVEDIR),
    }
}

fn unlink_child(parent_fd: RawFd, name: &str, flags: libc::c_int) -> Result<(), ErrorCode> {
    let name = c_name(name)?;
    // SAFETY: parent_fd is borrowed from an open directory and name is a live
    // NUL-terminated C string.
    let result = unsafe { libc::unlinkat(parent_fd, name.as_ptr(), flags) };
    if result == 0 {
        Ok(())
    } else {
        Err(map_remove_error(std::io::Error::last_os_error()))
    }
}

fn rename_child(parent_fd: RawFd, from: &str, to: &str) -> Result<(), ErrorCode> {
    let from = c_name(from)?;
    let to = c_name(to)?;
    // SAFETY: parent_fd is an open directory and both names are live NUL-terminated C strings.
    let result = unsafe { libc::renameat(parent_fd, from.as_ptr(), parent_fd, to.as_ptr()) };
    if result == 0 {
        Ok(())
    } else {
        Err(map_create_error(std::io::Error::last_os_error()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HostEntryKind {
    Dir,
    File,
    Symlink,
}

fn entry_kind_at(parent_fd: RawFd, name: &str) -> Result<HostEntryKind, ErrorCode> {
    let stat = entry_stat_at(parent_fd, name)?;
    entry_kind_from_stat(&stat)
}

fn entry_stat_at(parent_fd: RawFd, name: &str) -> Result<libc::stat, ErrorCode> {
    let name = c_name(name)?;
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: parent_fd is an open directory, name is a valid C string, and stat points to writable
    // storage large enough for libc::stat. Success is checked before the storage is read.
    let result = unsafe {
        libc::fstatat(
            parent_fd,
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if result != 0 {
        return Err(map_open_error(std::io::Error::last_os_error()));
    }
    // SAFETY: a successful fstatat initialized every field of stat.
    Ok(unsafe { stat.assume_init() })
}

fn entry_stat_for_rel_no_follow(
    root_dir: &std::fs::File,
    rel: &[String],
) -> Result<libc::stat, ErrorCode> {
    let (parent, name) = open_parent_for_entry(root_dir, rel)?;
    entry_stat_at(parent.file.as_raw_fd(), &name)
}

fn entry_kind_from_stat(stat: &libc::stat) -> Result<HostEntryKind, ErrorCode> {
    let mode = stat.st_mode as libc::mode_t;
    match mode & libc::S_IFMT {
        libc::S_IFDIR => Ok(HostEntryKind::Dir),
        libc::S_IFREG => Ok(HostEntryKind::File),
        libc::S_IFLNK => Ok(HostEntryKind::Symlink),
        _ => Err(ErrorCode::Unsupported),
    }
}

fn qid_for_entry_stat(stat: &libc::stat) -> Result<Qid, ErrorCode> {
    let kind = match entry_kind_from_stat(stat)? {
        HostEntryKind::Dir => FileKind::Dir,
        HostEntryKind::File => FileKind::File,
        HostEntryKind::Symlink => return Err(ErrorCode::NoAccess),
    };
    Ok(Qid {
        kind,
        version: 0,
        path: qid_path_from_stat(stat),
    })
}

fn openat_file(
    parent_fd: RawFd,
    name: &str,
    flags: libc::c_int,
    mode: libc::mode_t,
) -> Result<std::fs::File, ErrorCode> {
    let name = c_name(name)?;
    // SAFETY: parent_fd is an open directory descriptor, name is a valid C string, and the returned
    // descriptor is checked before ownership is transferred.
    let fd = unsafe { libc::openat(parent_fd, name.as_ptr(), flags, mode as libc::c_uint) };
    if fd < 0 {
        return Err(map_open_error(std::io::Error::last_os_error()));
    }
    // SAFETY: openat returned a new non-negative descriptor whose ownership transfers to File.
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

fn open_root_dir(path: &Path) -> Result<std::fs::File, ErrorCode> {
    let path = CString::new(path.as_os_str().as_bytes()).map_err(|_| ErrorCode::BadRequest)?;
    // SAFETY: path is a live NUL-terminated C string and the returned descriptor is checked.
    let fd = unsafe {
        libc::open(
            path.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        return Err(map_open_error(std::io::Error::last_os_error()));
    }
    // SAFETY: open returned a new non-negative descriptor whose ownership transfers to File.
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

fn reopen_root_dir(root_dir: &std::fs::File) -> Result<std::fs::File, ErrorCode> {
    // SAFETY: root_dir owns an open directory descriptor, `c"."` is a valid C string, and the
    // returned descriptor is checked before ownership is transferred.
    let fd = unsafe {
        libc::openat(
            root_dir.as_raw_fd(),
            c".".as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            0,
        )
    };
    if fd < 0 {
        return Err(map_open_error(std::io::Error::last_os_error()));
    }
    // SAFETY: openat returned a new non-negative descriptor whose ownership transfers to File.
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

fn c_name(name: &str) -> Result<CString, ErrorCode> {
    validate_name(name)?;
    CString::new(name).map_err(|_| ErrorCode::BadRequest)
}

fn read_file_for_write_seed(file: std::fs::File) -> Result<Vec<u8>, ErrorCode> {
    let mut limited = file.take(MAX_BUFFERED_FILE_BYTES as u64 + 1);
    let mut bytes = Vec::new();
    limited.read_to_end(&mut bytes).map_err(|_| ErrorCode::Io)?;
    if bytes.len() > MAX_BUFFERED_FILE_BYTES {
        return Err(ErrorCode::BadRequest);
    }
    Ok(bytes)
}

fn file_kind(metadata: &std::fs::Metadata) -> Result<FileKind, ErrorCode> {
    if metadata.is_dir() {
        Ok(FileKind::Dir)
    } else if metadata.is_file() {
        Ok(FileKind::File)
    } else {
        Err(ErrorCode::Unsupported)
    }
}

fn reject_multiply_linked_file(metadata: &std::fs::Metadata) -> Result<(), ErrorCode> {
    if metadata.is_file() && metadata.nlink() > 1 {
        Err(ErrorCode::NoAccess)
    } else {
        Ok(())
    }
}

fn ensure_same_file_identity(
    metadata: &std::fs::Metadata,
    expected: HostFileIdentity,
) -> Result<(), ErrorCode> {
    if HostFileIdentity::from_metadata(metadata) == expected {
        Ok(())
    } else {
        Err(ErrorCode::NoAccess)
    }
}

fn atomic_replace_file(
    root_dir: &std::fs::File,
    rel: &[String],
    expected_identity: HostFileIdentity,
    bytes: &[u8],
) -> Result<(), ErrorCode> {
    let (parent, name) = open_parent_for_entry(root_dir, rel)?;
    let existing = openat_file(
        parent.file.as_raw_fd(),
        &name,
        libc::O_WRONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        0,
    )?;
    let existing_metadata = existing.metadata().map_err(|_| ErrorCode::Io)?;
    if !existing_metadata.is_file() {
        return Err(ErrorCode::Unsupported);
    }
    reject_multiply_linked_file(&existing_metadata)?;
    ensure_same_file_identity(&existing_metadata, expected_identity)?;
    let mode = existing_metadata.mode() & 0o7777;
    drop(existing);

    let (temp_name, mut temp_file) = create_replacement_temp_file(parent.file.as_raw_fd(), mode)?;
    let write_result = temp_file
        .set_permissions(std::fs::Permissions::from_mode(mode))
        .and_then(|_| temp_file.write_all(bytes))
        .and_then(|_| temp_file.sync_all());
    if write_result.is_err() {
        drop(temp_file);
        let _ = unlink_child(parent.file.as_raw_fd(), &temp_name, 0);
        return Err(ErrorCode::Io);
    }
    drop(temp_file);
    if let Err(error) = rename_child(parent.file.as_raw_fd(), &temp_name, &name) {
        let _ = unlink_child(parent.file.as_raw_fd(), &temp_name, 0);
        return Err(error);
    }
    Ok(())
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

#[cfg(test)]
mod tests;
