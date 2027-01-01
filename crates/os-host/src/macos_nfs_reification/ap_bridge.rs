//! aP-to-NFSv3 adapter helpers: NFSv3/MOUNT v3 constants, inode table, `fattr3` encoding,
//! and non-blocking bounded snapshot reads for dynamic `Stream`, status, and search nodes.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

use alan_ap::{ErrorCode, Fid, FileKind, FileServer, OpenMode, Stat};

use super::xdr::{XdrError, XdrWriter};

/// Root directory inode number (never zero).
pub const ROOT_FILE_ID: u64 = 1;
/// Fixed length of encoded NFSv3 file handles (`boot_gen: u64` + `fileid: u64`).
pub const NFS_FH_LEN: usize = 16;
/// RFC 1813 maximum NFSv3 file handle length.
pub const NFS3_MAX_FH_LEN: usize = 64;
/// RFC 1813 maximum filename component length.
pub const NFS3_MAX_NAME_LEN: usize = 255;
/// RFC 1813 maximum MOUNT path length.
pub const MOUNT3_MAX_PATH_LEN: usize = 1024;

// MOUNT v3 status codes (RFC 1813 Appendix I).
pub const MNT3_OK: u32 = 0;
pub const MNT3ERR_NOENT: u32 = 2;
pub const MNT3ERR_ACCES: u32 = 13;
pub const MNT3ERR_INVAL: u32 = 22;

// NFS v3 status codes (RFC 1813 Section 2.6).
pub const NFS3_OK: u32 = 0;
pub const NFS3ERR_NOENT: u32 = 2;
pub const NFS3ERR_IO: u32 = 5;
pub const NFS3ERR_ACCES: u32 = 13;
pub const NFS3ERR_NOTDIR: u32 = 20;
pub const NFS3ERR_ISDIR: u32 = 21;
pub const NFS3ERR_INVAL: u32 = 22;
pub const NFS3ERR_FBIG: u32 = 27;
pub const NFS3ERR_JUKEBOX: u32 = 10_008;
pub const NFS3ERR_ROFS: u32 = 30;
pub const NFS3ERR_NAMETOOLONG: u32 = 63;
pub const NFS3ERR_STALE: u32 = 70;
pub const NFS3ERR_BADHANDLE: u32 = 10_001;
pub const NFS3ERR_NOTSUPP: u32 = 10_004;
pub const NFS3ERR_TOOSMALL: u32 = 10_005;
pub const NFS3ERR_SERVERFAULT: u32 = 10_006;

// NFS v3 file types (`ftype3`).
pub const NF3REG: u32 = 1;
pub const NF3DIR: u32 = 2;

// NFS v3 ACCESS permission bits.
pub const ACCESS3_READ: u32 = 0x0001;
pub const ACCESS3_LOOKUP: u32 = 0x0002;
pub const ACCESS3_MODIFY: u32 = 0x0004;
pub const ACCESS3_EXTEND: u32 = 0x0008;
pub const ACCESS3_DELETE: u32 = 0x0010;
pub const ACCESS3_EXECUTE: u32 = 0x0020;

/// Configuration for [`super::nfs_server::NfsService`].
#[derive(Debug, Clone)]
pub struct NfsServerConfig {
    /// Total read deadline for a snapshot or byte range.
    pub snapshot_read_timeout: Duration,
    /// Maximum wait for metadata operations (`walk`, `stat`, `open`).
    pub metadata_op_timeout: Duration,
    /// Maximum bytes snapshotted from a dynamic `Stream` or zero-length synthetic file.
    pub max_snapshot_bytes: usize,
    /// Maximum byte count returned in a single NFS `READ` reply.
    pub max_read_bytes: u32,
    /// Maximum directory listing byte payload read from an aP directory.
    pub max_dir_listing_bytes: usize,
    /// Maximum path-to-inode entries retained in the inode table.
    pub max_inodes: usize,
    /// Maximum concurrent in-flight RPC calls per connection.
    pub max_concurrent_rpcs_per_conn: usize,
}

impl Default for NfsServerConfig {
    fn default() -> Self {
        Self {
            snapshot_read_timeout: Duration::from_millis(250),
            metadata_op_timeout: Duration::from_secs(2),
            max_snapshot_bytes: 1024 * 1024,
            max_read_bytes: 65_536,
            max_dir_listing_bytes: 512 * 1024,
            max_inodes: 131_072,
            max_concurrent_rpcs_per_conn: 64,
        }
    }
}

/// Path-to-inode table backing compact 16-byte NFSv3 file handles.
pub(crate) struct InodeTable {
    boot_gen: u64,
    next_id: u64,
    max_inodes: usize,
    id_to_path: HashMap<u64, Vec<String>>,
    path_to_id: HashMap<Vec<String>, u64>,
}

impl InodeTable {
    pub(crate) fn new(boot_gen: u64, max_inodes: usize) -> Self {
        let mut id_to_path = HashMap::new();
        let mut path_to_id = HashMap::new();
        id_to_path.insert(ROOT_FILE_ID, Vec::new());
        path_to_id.insert(Vec::new(), ROOT_FILE_ID);
        Self {
            boot_gen,
            next_id: ROOT_FILE_ID + 1,
            max_inodes: max_inodes.max(2),
            id_to_path,
            path_to_id,
        }
    }

    pub(crate) fn encode_fh(&self, fileid: u64) -> [u8; NFS_FH_LEN] {
        let mut fh = [0u8; NFS_FH_LEN];
        fh[..8].copy_from_slice(&self.boot_gen.to_be_bytes());
        fh[8..].copy_from_slice(&fileid.to_be_bytes());
        fh
    }

    pub(crate) fn decode_fh(&self, raw: &[u8]) -> Result<u64, u32> {
        if raw.len() != NFS_FH_LEN {
            return Err(NFS3ERR_BADHANDLE);
        }
        let fh_gen = u64::from_be_bytes([
            raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
        ]);
        let fileid = u64::from_be_bytes([
            raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15],
        ]);
        if fh_gen != self.boot_gen || !self.id_to_path.contains_key(&fileid) {
            return Err(NFS3ERR_STALE);
        }
        Ok(fileid)
    }

    pub(crate) fn path_of(&self, fileid: u64) -> Option<Vec<String>> {
        self.id_to_path.get(&fileid).cloned()
    }

    pub(crate) fn intern(&mut self, path: Vec<String>) -> Result<u64, u32> {
        if let Some(&existing) = self.path_to_id.get(&path) {
            return Ok(existing);
        }
        if self.id_to_path.len() >= self.max_inodes {
            return Err(NFS3ERR_SERVERFAULT);
        }
        let id = self.next_id;
        self.next_id = self.next_id.checked_add(1).ok_or(NFS3ERR_SERVERFAULT)?;
        self.path_to_id.insert(path.clone(), id);
        self.id_to_path.insert(id, path);
        Ok(id)
    }
}

/// Encodable RFC 1813 `fattr3` structure (84 bytes on the wire).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Fattr3 {
    pub(crate) ftype: u32,
    pub(crate) mode: u32,
    pub(crate) nlink: u32,
    pub(crate) uid: u32,
    pub(crate) gid: u32,
    pub(crate) size: u64,
    pub(crate) used: u64,
    pub(crate) fsid: u64,
    pub(crate) fileid: u64,
    pub(crate) sec: u32,
    pub(crate) nsec: u32,
}

impl Fattr3 {
    pub(crate) fn encode(&self, writer: &mut XdrWriter) -> Result<(), XdrError> {
        writer.write_u32(self.ftype)?;
        writer.write_u32(self.mode)?;
        writer.write_u32(self.nlink)?;
        writer.write_u32(self.uid)?;
        writer.write_u32(self.gid)?;
        writer.write_u64(self.size)?;
        writer.write_u64(self.used)?;
        writer.write_u32(0)?; // rdev.specdata1
        writer.write_u32(0)?; // rdev.specdata2
        writer.write_u64(self.fsid)?;
        writer.write_u64(self.fileid)?;
        for _ in 0..3 {
            writer.write_u32(self.sec)?;
            writer.write_u32(self.nsec)?;
        }
        Ok(())
    }
}

/// Non-blocking bounded snapshot adapter over an aP [`FileServer`].
pub(crate) struct ApSnapshotReader {
    server: Arc<dyn FileServer>,
    config: NfsServerConfig,
}

impl ApSnapshotReader {
    pub(crate) fn new(server: Arc<dyn FileServer>, mut config: NfsServerConfig) -> Self {
        config.max_read_bytes = config.max_read_bytes.clamp(1, 65_536);
        Self { server, config }
    }

    pub(crate) fn config(&self) -> &NfsServerConfig {
        &self.config
    }

    async fn with_fid<T>(
        &self,
        path: &[String],
        read: impl AsyncFnOnce(Fid, Stat) -> Result<T, u32>,
    ) -> Result<T, u32> {
        let fid = Fid::fresh();
        let mut lease = FidLease {
            reader: self,
            fid,
            active: true,
        };
        // Only a pending or timed-out walk can still bind the reservation.
        // An acknowledged walk rejection has no fid to release.
        let walk = self.metadata(self.server.walk(Fid::ROOT, fid, path)).await;
        if let Err(error) = walk
            && error != NFS3ERR_JUKEBOX
        {
            lease.active = false;
            return Err(error);
        }
        let result = async {
            walk?;
            let stat = self.metadata(self.server.stat(fid)).await?;
            read(fid, stat).await
        }
        .await;
        // The attached Host can be a wire peer. End successful reads with the
        // ordinary read-only Clunk, and never retry a submitted release.
        let close = lease
            .release(&tokio::runtime::Handle::current(), result.is_ok())
            .await;
        let value = result?;
        close.map_err(|_| NFS3ERR_IO)??;
        Ok(value)
    }

    async fn metadata<T>(&self, op: impl Future<Output = Result<T, ErrorCode>>) -> Result<T, u32> {
        tokio::time::timeout(self.config.metadata_op_timeout, op)
            .await
            .map_err(|_| NFS3ERR_JUKEBOX)?
            .map_err(map_ap_error)
    }

    // Unknown lengths need a real EOF, including at exactly the budget. A known range
    // needs every advertised byte and must never probe a stream beyond its retained end.
    async fn read_bytes(
        &self,
        fid: Fid,
        offset: u64,
        limit: usize,
        exact: bool,
    ) -> Result<Vec<u8>, u32> {
        self.metadata(self.server.open(fid, OpenMode::Read)).await?;
        tokio::time::timeout(self.config.snapshot_read_timeout, async {
            let mut output = Vec::new();
            loop {
                let remaining = limit - output.len();
                if exact && remaining == 0 {
                    return Ok(output);
                }
                let count = remaining.saturating_add(usize::from(!exact)).min(16_384) as u32;
                let chunk = self
                    .server
                    .read(fid, offset + output.len() as u64, count)
                    .await
                    .map_err(map_ap_error)?;
                if chunk.is_empty() {
                    return if exact { Err(NFS3ERR_IO) } else { Ok(output) };
                }
                if chunk.len() > count as usize {
                    return Err(NFS3ERR_IO);
                }
                if chunk.len() > remaining {
                    return Err(NFS3ERR_FBIG);
                }
                output.extend_from_slice(&chunk);
            }
        })
        .await
        .map_err(|_| NFS3ERR_JUKEBOX)?
    }

    async fn snapshot(&self, fid: Fid, stat: &Stat) -> Result<Option<Vec<u8>>, u32> {
        match stat.qid.kind {
            FileKind::File if stat.length == 0 => self
                .read_bytes(fid, 0, self.config.max_snapshot_bytes, false)
                .await
                .map(Some),
            FileKind::Stream if stat.length > self.config.max_snapshot_bytes as u64 => {
                Err(NFS3ERR_FBIG)
            }
            _ => Ok(None),
        }
    }

    pub(crate) async fn walk_and_stat(&self, path: &[String]) -> Result<(Stat, u64), u32> {
        self.with_fid(path, async |fid, stat| {
            let length = match stat.qid.kind {
                FileKind::Dir | FileKind::Clone => 0,
                _ => self
                    .snapshot(fid, &stat)
                    .await?
                    .map_or(stat.length, |data| data.len() as u64),
            };
            Ok((stat, length))
        })
        .await
    }

    pub(crate) async fn read_dir_names(&self, path: &[String]) -> Result<(Stat, Vec<String>), u32> {
        self.with_fid(path, async |fid, stat| {
            if stat.qid.kind != FileKind::Dir {
                return Err(NFS3ERR_NOTDIR);
            }
            let raw = self
                .read_bytes(fid, 0, self.config.max_dir_listing_bytes, false)
                .await?;
            let text = String::from_utf8(raw).map_err(|_| NFS3ERR_IO)?;
            let mut names = BTreeSet::new();
            for name in text.lines() {
                if !matches!(name, "" | "." | "..") && !name.contains(['/', '\0']) {
                    names.insert(name.to_owned());
                }
            }
            Ok((stat, names.into_iter().collect()))
        })
        .await
    }

    pub(crate) async fn read_file_slice(
        &self,
        path: &[String],
        offset: u64,
        count: u32,
    ) -> Result<(Stat, u64, Vec<u8>, bool), u32> {
        self.with_fid(path, async |fid, stat| {
            match stat.qid.kind {
                FileKind::Dir => return Err(NFS3ERR_ISDIR),
                FileKind::Clone => return Err(NFS3ERR_ACCES),
                FileKind::File | FileKind::Stream => {}
            }
            let snapshot = self.snapshot(fid, &stat).await?;
            let size = snapshot
                .as_ref()
                .map_or(stat.length, |data| data.len() as u64);
            let remaining = size.saturating_sub(offset);
            let want = remaining.min(u64::from(count.min(self.config.max_read_bytes))) as usize;
            let bytes = if want == 0 {
                Vec::new()
            } else if let Some(data) = snapshot {
                data[offset as usize..offset as usize + want].to_vec()
            } else {
                self.read_bytes(fid, offset, want, true).await?
            };
            Ok((stat, size, bytes, want as u64 == remaining))
        })
        .await
    }
}

// NFS must bound the release itself, even when the RPC caller disappears.
// Keep the timeout inside the detached operation so it still applies on cancellation.
struct FidLease<'a> {
    reader: &'a ApSnapshotReader,
    fid: Fid,
    active: bool,
}

impl FidLease<'_> {
    fn release(
        &mut self,
        runtime: &tokio::runtime::Handle,
        complete: bool,
    ) -> tokio::task::JoinHandle<Result<(), u32>> {
        self.active = false;
        let server = Arc::clone(&self.reader.server);
        let timeout = self.reader.config.metadata_op_timeout;
        let fid = self.fid;
        runtime.spawn(async move {
            let op = if complete {
                server.clunk(fid)
            } else {
                server.discard(fid)
            };
            tokio::time::timeout(timeout, op)
                .await
                .map_err(|_| NFS3ERR_JUKEBOX)?
                .map_err(map_ap_error)
        })
    }
}

impl Drop for FidLease<'_> {
    fn drop(&mut self) {
        if self.active
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            drop(self.release(&runtime, false));
        }
    }
}

pub(crate) fn parent_path(path: &[String]) -> Vec<String> {
    if path.is_empty() {
        Vec::new()
    } else {
        path[..path.len() - 1].to_vec()
    }
}

pub(crate) fn map_ap_error(err: ErrorCode) -> u32 {
    match err {
        ErrorCode::NotFound => NFS3ERR_NOENT,
        ErrorCode::NoAccess | ErrorCode::SecretRedacted => NFS3ERR_ACCES,
        ErrorCode::NotDirectory => NFS3ERR_NOTDIR,
        ErrorCode::IsDirectory => NFS3ERR_ISDIR,
        ErrorCode::BadRequest | ErrorCode::OffsetExpired => NFS3ERR_INVAL,
        ErrorCode::Unsupported => NFS3ERR_NOTSUPP,
        ErrorCode::RateLimited | ErrorCode::Io => NFS3ERR_IO,
    }
}

#[cfg(unix)]
#[allow(unsafe_code, reason = "POSIX geteuid/getegid queries for NFS uid/gid")]
pub(crate) fn current_uid_gid() -> (u32, u32) {
    // SAFETY: `geteuid` and `getegid` are thread-safe POSIX queries with no pointer arguments.
    unsafe { (libc::geteuid(), libc::getegid()) }
}

#[cfg(not(unix))]
pub(crate) fn current_uid_gid() -> (u32, u32) {
    (0, 0)
}
