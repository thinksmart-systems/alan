//! Read-only NFSv3 and MOUNT v3 translation over private local streams.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use alan_ap::{FileKind, FileServer, Stat};
#[cfg(any(target_os = "macos", test))]
use tokio::{sync::watch, task::JoinSet};

pub use super::ap_bridge::{
    ACCESS3_DELETE, ACCESS3_EXECUTE, ACCESS3_EXTEND, ACCESS3_LOOKUP, ACCESS3_MODIFY, ACCESS3_READ,
    MNT3_OK, MNT3ERR_ACCES, MNT3ERR_INVAL, MNT3ERR_NOENT, MOUNT3_MAX_PATH_LEN, NF3DIR, NF3REG,
    NFS_FH_LEN, NFS3_MAX_FH_LEN, NFS3_MAX_NAME_LEN, NFS3_OK, NFS3ERR_ACCES, NFS3ERR_BADHANDLE,
    NFS3ERR_INVAL, NFS3ERR_IO, NFS3ERR_ISDIR, NFS3ERR_NAMETOOLONG, NFS3ERR_NOENT, NFS3ERR_NOTDIR,
    NFS3ERR_NOTSUPP, NFS3ERR_ROFS, NFS3ERR_SERVERFAULT, NFS3ERR_STALE, NFS3ERR_TOOSMALL,
    NfsServerConfig, ROOT_FILE_ID,
};
use super::ap_bridge::{ApSnapshotReader, Fattr3, InodeTable, current_uid_gid, parent_path};
use super::rpc::{
    ACCEPT_GARBAGE_ARGS, AUTH_UNIX, MountProc, NfsProc, RpcAuth, RpcDispatchError,
    RpcDispatchTarget, RpcError, classify_dispatch, decode_rpc_call, encode_accepted_error,
    encode_accepted_success, encode_dispatch_error,
};
use super::xdr::{XdrError, XdrReader, XdrWriter, xdr_padded_len};

const FSF3_HOMOGENEOUS: u32 = 0x0008;

static NEXT_BOOT_GEN: AtomicU64 = AtomicU64::new(1);

enum ProcedureFailure {
    GarbageArgs,
    Xdr(XdrError),
}

impl From<XdrError> for ProcedureFailure {
    fn from(value: XdrError) -> Self {
        Self::Xdr(value)
    }
}

/// RPC dispatcher translating MOUNT v3 and read-only NFS v3 calls onto an aP [`FileServer`].
pub struct NfsService {
    ap: ApSnapshotReader,
    inodes: RwLock<InodeTable>,
    boot_gen: u64,
    uid: u32,
    gid: u32,
    fsid: u64,
    boot_secs: u32,
}

impl NfsService {
    /// Create a read-only NFSv3 service exporting `server`.
    pub fn new(server: Arc<dyn FileServer>, config: NfsServerConfig) -> Self {
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let seq = NEXT_BOOT_GEN.fetch_add(1, Ordering::Relaxed);
        let boot_gen = (now_secs.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ seq).max(1);
        let (uid, gid) = current_uid_gid();
        let max_inodes = config.max_inodes;
        Self {
            ap: ApSnapshotReader::new(server, config),
            inodes: RwLock::new(InodeTable::new(boot_gen, max_inodes)),
            boot_gen,
            uid,
            gid,
            fsid: boot_gen,
            boot_secs: u32::try_from(now_secs).unwrap_or(u32::MAX),
        }
    }

    /// Root directory NFSv3 file handle for this server instance.
    pub fn root_fh(&self) -> [u8; NFS_FH_LEN] {
        self.inodes
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .encode_fh(ROOT_FILE_ID)
    }

    /// Decode and execute one complete ONC RPC call record, returning the encoded reply record.
    pub async fn handle_rpc_record(&self, record: &[u8]) -> Result<Vec<u8>, RpcError> {
        let (header, mut args) = decode_rpc_call(record)?;
        let target = match classify_dispatch(&header) {
            Ok(target) => target,
            Err(err) => return Ok(encode_dispatch_error(header.xid, err)?),
        };

        // Only the local, OS-verified stream may call this dispatcher. Darwin
        // negotiates the mount as UID 0. Namespace reads still require the
        // owner's UID, including requests on the kernel's own connection.
        let allowed = match (&header.cred, target) {
            (
                _,
                RpcDispatchTarget::Nfs(NfsProc::Null) | RpcDispatchTarget::Mount(MountProc::Null),
            ) => true,
            (RpcAuth::Unix(auth), _) if auth.uid == self.uid => true,
            (RpcAuth::Unix(auth), RpcDispatchTarget::Mount(MountProc::Mnt)) => auth.uid == 0,
            _ => false,
        };
        if !allowed {
            return Ok(encode_dispatch_error(
                header.xid,
                RpcDispatchError::AuthRejected,
            )?);
        }
        let result = match target {
            RpcDispatchTarget::Mount(proc_id) => self.handle_mount(proc_id, &mut args).await,
            RpcDispatchTarget::Nfs(proc_id) => self.handle_nfs(proc_id, &mut args).await,
        };

        match result {
            Ok(body) => Ok(encode_accepted_success(header.xid, &body)?),
            Err(ProcedureFailure::GarbageArgs) => Ok(encode_accepted_error(
                header.xid,
                ACCEPT_GARBAGE_ARGS,
                None,
            )?),
            Err(ProcedureFailure::Xdr(err)) => Err(RpcError::Xdr(err)),
        }
    }

    async fn handle_mount(
        &self,
        proc_id: MountProc,
        args: &mut XdrReader<'_>,
    ) -> Result<Vec<u8>, ProcedureFailure> {
        let mut out = XdrWriter::new();
        match proc_id {
            MountProc::Null | MountProc::UmntAll => {}
            MountProc::Dump => out.write_bool(false)?,
            MountProc::Umnt => {
                let _dirpath = args
                    .read_string_bounded(MOUNT3_MAX_PATH_LEN)
                    .map_err(|_| ProcedureFailure::GarbageArgs)?;
            }
            MountProc::Export => {
                out.write_bool(true)?;
                out.write_string("/")?;
                out.write_bool(false)?;
                out.write_bool(false)?;
            }
            MountProc::Mnt => {
                let dirpath = args
                    .read_string_bounded(MOUNT3_MAX_PATH_LEN)
                    .map_err(|_| ProcedureFailure::GarbageArgs)?;
                if is_root_mount_path(&dirpath) {
                    let fh = self.root_fh();
                    out.write_u32(MNT3_OK)?;
                    out.write_opaque(&fh)?;
                    out.write_u32(1)?;
                    out.write_u32(AUTH_UNIX)?;
                } else if dirpath.contains('\0') {
                    out.write_u32(MNT3ERR_INVAL)?;
                } else {
                    out.write_u32(MNT3ERR_NOENT)?;
                }
            }
        }
        Ok(out.into_bytes())
    }

    async fn handle_nfs(
        &self,
        proc_id: NfsProc,
        args: &mut XdrReader<'_>,
    ) -> Result<Vec<u8>, ProcedureFailure> {
        if proc_id.is_mutating() {
            return encode_rofs_reply(proc_id);
        }
        match proc_id {
            NfsProc::Null => Ok(Vec::new()),
            NfsProc::GetAttr => self.nfs_getattr(args).await,
            NfsProc::Lookup => self.nfs_lookup(args).await,
            NfsProc::Access => self.nfs_access(args).await,
            NfsProc::ReadLink => self.nfs_readlink(args).await,
            NfsProc::Read => self.nfs_read(args).await,
            NfsProc::Readdir => self.nfs_readdir(args).await,
            NfsProc::ReaddirPlus => self.nfs_readdirplus(args).await,
            NfsProc::FsStat => self.nfs_fsstat(args).await,
            NfsProc::FsInfo => self.nfs_fsinfo(args).await,
            NfsProc::PathConf => self.nfs_pathconf(args).await,
            _ => encode_rofs_reply(proc_id),
        }
    }

    async fn nfs_getattr(&self, args: &mut XdrReader<'_>) -> Result<Vec<u8>, ProcedureFailure> {
        let fh = read_fh(args)?;
        let mut out = XdrWriter::with_capacity(96);
        let (fileid, path) = match self.resolve_fh(fh) {
            Ok(resolved) => resolved,
            Err(status) => {
                out.write_u32(status)?;
                return Ok(out.into_bytes());
            }
        };
        match self.ap.walk_and_stat(&path).await {
            Ok((stat, size)) => {
                out.write_u32(NFS3_OK)?;
                self.make_fattr(fileid, &stat, size).encode(&mut out)?;
            }
            Err(status) => out.write_u32(status)?,
        }
        Ok(out.into_bytes())
    }

    async fn nfs_lookup(&self, args: &mut XdrReader<'_>) -> Result<Vec<u8>, ProcedureFailure> {
        let dir_fh = read_fh(args)?;
        let name = args
            .read_string_bounded(NFS3_MAX_NAME_LEN * 4)
            .map_err(|_| ProcedureFailure::GarbageArgs)?;
        let mut out = XdrWriter::with_capacity(224);

        let (dir_id, dir_path) = match self.resolve_fh(dir_fh) {
            Ok(resolved) => resolved,
            Err(status) => {
                out.write_u32(status)?;
                write_post_op_attr(&mut out, None)?;
                return Ok(out.into_bytes());
            }
        };
        let dir_attr = self
            .ap
            .walk_and_stat(&dir_path)
            .await
            .ok()
            .map(|(st, sz)| self.make_fattr(dir_id, &st, sz));

        if let Some(attr) = dir_attr
            && attr.ftype != NF3DIR
        {
            out.write_u32(NFS3ERR_NOTDIR)?;
            write_post_op_attr(&mut out, Some(&attr))?;
            return Ok(out.into_bytes());
        }
        if name.len() > NFS3_MAX_NAME_LEN {
            out.write_u32(NFS3ERR_NAMETOOLONG)?;
            write_post_op_attr(&mut out, dir_attr.as_ref())?;
            return Ok(out.into_bytes());
        }
        if name.is_empty() || name.contains('/') || name.contains('\0') {
            out.write_u32(NFS3ERR_INVAL)?;
            write_post_op_attr(&mut out, dir_attr.as_ref())?;
            return Ok(out.into_bytes());
        }

        let target_path = if name == "." {
            dir_path.clone()
        } else if name == ".." {
            parent_path(&dir_path)
        } else {
            let mut next = dir_path.clone();
            next.push(name);
            next
        };

        let (target_stat, target_size) = match self.ap.walk_and_stat(&target_path).await {
            Ok(res) => res,
            Err(status) => {
                out.write_u32(status)?;
                write_post_op_attr(&mut out, dir_attr.as_ref())?;
                return Ok(out.into_bytes());
            }
        };
        let (target_id, target_fh) = match self.intern_and_encode_fh(target_path) {
            Ok(pair) => pair,
            Err(status) => {
                out.write_u32(status)?;
                write_post_op_attr(&mut out, dir_attr.as_ref())?;
                return Ok(out.into_bytes());
            }
        };
        let target_attr = self.make_fattr(target_id, &target_stat, target_size);

        out.write_u32(NFS3_OK)?;
        out.write_opaque(&target_fh)?;
        write_post_op_attr(&mut out, Some(&target_attr))?;
        write_post_op_attr(&mut out, dir_attr.as_ref())?;
        Ok(out.into_bytes())
    }

    async fn nfs_access(&self, args: &mut XdrReader<'_>) -> Result<Vec<u8>, ProcedureFailure> {
        let fh = read_fh(args)?;
        let requested = args.read_u32().map_err(|_| ProcedureFailure::GarbageArgs)?;
        let mut out = XdrWriter::with_capacity(108);

        let (fileid, path) = match self.resolve_fh(fh) {
            Ok(resolved) => resolved,
            Err(status) => {
                out.write_u32(status)?;
                write_post_op_attr(&mut out, None)?;
                return Ok(out.into_bytes());
            }
        };
        let (stat, size) = match self.ap.walk_and_stat(&path).await {
            Ok(res) => res,
            Err(status) => {
                out.write_u32(status)?;
                write_post_op_attr(&mut out, None)?;
                return Ok(out.into_bytes());
            }
        };
        let attr = self.make_fattr(fileid, &stat, size);
        let allowed = match stat.qid.kind {
            FileKind::Dir => ACCESS3_READ | ACCESS3_LOOKUP | ACCESS3_EXECUTE,
            FileKind::File if stat.executable => ACCESS3_READ | ACCESS3_EXECUTE,
            FileKind::File | FileKind::Stream => ACCESS3_READ,
            FileKind::Clone => 0,
        };
        out.write_u32(NFS3_OK)?;
        write_post_op_attr(&mut out, Some(&attr))?;
        out.write_u32(requested & allowed)?;
        Ok(out.into_bytes())
    }

    async fn nfs_readlink(&self, args: &mut XdrReader<'_>) -> Result<Vec<u8>, ProcedureFailure> {
        let fh = read_fh(args)?;
        let mut out = XdrWriter::with_capacity(96);
        let (fileid, path) = match self.resolve_fh(fh) {
            Ok(resolved) => resolved,
            Err(status) => {
                out.write_u32(status)?;
                write_post_op_attr(&mut out, None)?;
                return Ok(out.into_bytes());
            }
        };
        let attr = self
            .ap
            .walk_and_stat(&path)
            .await
            .ok()
            .map(|(st, sz)| self.make_fattr(fileid, &st, sz));
        out.write_u32(NFS3ERR_INVAL)?;
        write_post_op_attr(&mut out, attr.as_ref())?;
        Ok(out.into_bytes())
    }

    async fn nfs_read(&self, args: &mut XdrReader<'_>) -> Result<Vec<u8>, ProcedureFailure> {
        let fh = read_fh(args)?;
        let offset = args.read_u64().map_err(|_| ProcedureFailure::GarbageArgs)?;
        let count = args.read_u32().map_err(|_| ProcedureFailure::GarbageArgs)?;
        let max_read = self.ap.config().max_read_bytes;
        let mut out = XdrWriter::with_capacity(128 + count.min(max_read) as usize);

        let (fileid, path) = match self.resolve_fh(fh) {
            Ok(resolved) => resolved,
            Err(status) => {
                out.write_u32(status)?;
                write_post_op_attr(&mut out, None)?;
                return Ok(out.into_bytes());
            }
        };
        match self.ap.read_file_slice(&path, offset, count).await {
            Ok((stat, effective_size, data, eof)) => {
                let attr = self.make_fattr(fileid, &stat, effective_size);
                let data_len = u32::try_from(data.len()).unwrap_or(u32::MAX);
                out.write_u32(NFS3_OK)?;
                write_post_op_attr(&mut out, Some(&attr))?;
                out.write_u32(data_len)?;
                out.write_bool(eof)?;
                out.write_opaque(&data)?;
            }
            Err(status) => {
                out.write_u32(status)?;
                write_post_op_attr(&mut out, None)?;
            }
        }
        Ok(out.into_bytes())
    }

    async fn nfs_readdir(&self, args: &mut XdrReader<'_>) -> Result<Vec<u8>, ProcedureFailure> {
        let dir_fh = read_fh(args)?;
        let cookie = args.read_u64().map_err(|_| ProcedureFailure::GarbageArgs)?;
        let _cookieverf = args
            .read_fixed_opaque(8)
            .map_err(|_| ProcedureFailure::GarbageArgs)?;
        let count = args.read_u32().map_err(|_| ProcedureFailure::GarbageArgs)?;

        let mut out = XdrWriter::with_capacity(count.min(65_536) as usize);
        let (dir_id, dir_path) = match self.resolve_fh(dir_fh) {
            Ok(resolved) => resolved,
            Err(status) => {
                out.write_u32(status)?;
                write_post_op_attr(&mut out, None)?;
                return Ok(out.into_bytes());
            }
        };
        let (dir_stat, children) = match self.ap.read_dir_names(&dir_path).await {
            Ok(res) => res,
            Err(status) => {
                out.write_u32(status)?;
                write_post_op_attr(&mut out, None)?;
                return Ok(out.into_bytes());
            }
        };
        let dir_attr = self.make_fattr(dir_id, &dir_stat, 0);
        let entries = match self.build_dir_entry_list(dir_id, &dir_path, &children) {
            Ok(entries) => entries,
            Err(status) => {
                out.write_u32(status)?;
                write_post_op_attr(&mut out, Some(&dir_attr))?;
                return Ok(out.into_bytes());
            }
        };
        let start_idx = usize::try_from(cookie).unwrap_or(entries.len());
        let remaining = entries.get(start_idx..).unwrap_or(&[]);

        let mut used_bytes: usize = 108;
        let budget = count.min(self.ap.config().max_read_bytes) as usize;
        let mut selected = Vec::new();
        for (offset, (entry_id, name)) in remaining.iter().enumerate() {
            let entry_cookie = (start_idx + offset + 1) as u64;
            let entry_size = 24 + xdr_padded_len(name.len()).unwrap_or(usize::MAX);
            if used_bytes.saturating_add(entry_size) > budget {
                if selected.is_empty() {
                    out.write_u32(NFS3ERR_TOOSMALL)?;
                    write_post_op_attr(&mut out, Some(&dir_attr))?;
                    return Ok(out.into_bytes());
                }
                break;
            }
            used_bytes += entry_size;
            selected.push((*entry_id, name.as_str(), entry_cookie));
        }

        let eof = start_idx + selected.len() >= entries.len();
        out.write_u32(NFS3_OK)?;
        write_post_op_attr(&mut out, Some(&dir_attr))?;
        out.write_fixed_opaque(&self.boot_gen.to_be_bytes())?;
        for (entry_id, name, entry_cookie) in selected {
            out.write_bool(true)?;
            out.write_u64(entry_id)?;
            out.write_string(name)?;
            out.write_u64(entry_cookie)?;
        }
        out.write_bool(false)?;
        out.write_bool(eof)?;
        Ok(out.into_bytes())
    }

    async fn nfs_readdirplus(&self, args: &mut XdrReader<'_>) -> Result<Vec<u8>, ProcedureFailure> {
        let dir_fh = read_fh(args)?;
        let cookie = args.read_u64().map_err(|_| ProcedureFailure::GarbageArgs)?;
        let _cookieverf = args
            .read_fixed_opaque(8)
            .map_err(|_| ProcedureFailure::GarbageArgs)?;
        let dircount = args.read_u32().map_err(|_| ProcedureFailure::GarbageArgs)?;
        let maxcount = args.read_u32().map_err(|_| ProcedureFailure::GarbageArgs)?;

        let mut out = XdrWriter::with_capacity(maxcount.min(65_536) as usize);
        let (dir_id, dir_path) = match self.resolve_fh(dir_fh) {
            Ok(resolved) => resolved,
            Err(status) => {
                out.write_u32(status)?;
                write_post_op_attr(&mut out, None)?;
                return Ok(out.into_bytes());
            }
        };
        let (dir_stat, children) = match self.ap.read_dir_names(&dir_path).await {
            Ok(res) => res,
            Err(status) => {
                out.write_u32(status)?;
                write_post_op_attr(&mut out, None)?;
                return Ok(out.into_bytes());
            }
        };
        let dir_attr = self.make_fattr(dir_id, &dir_stat, 0);
        let entries = match self.build_dir_entry_list(dir_id, &dir_path, &children) {
            Ok(entries) => entries,
            Err(status) => {
                out.write_u32(status)?;
                write_post_op_attr(&mut out, Some(&dir_attr))?;
                return Ok(out.into_bytes());
            }
        };
        let start_idx = usize::try_from(cookie).unwrap_or(entries.len());
        let remaining = entries.get(start_idx..).unwrap_or(&[]);

        let mut used_max: usize = 108;
        let mut used_dir: usize = 0;
        let max_budget = maxcount.min(self.ap.config().max_read_bytes) as usize;
        let dir_budget = dircount as usize;
        let mut selected = Vec::new();
        let mut consumed = 0usize;

        for (offset, (entry_id, name)) in remaining.iter().enumerate() {
            let entry_cookie = (start_idx + offset + 1) as u64;
            let padded_name = xdr_padded_len(name.len()).unwrap_or(usize::MAX);
            let entry_max = 136 + padded_name;
            let entry_dir = 20 + padded_name;
            if used_max.saturating_add(entry_max) > max_budget
                || (dir_budget > 0 && used_dir.saturating_add(entry_dir) > dir_budget)
            {
                if selected.is_empty() && consumed == 0 {
                    out.write_u32(NFS3ERR_TOOSMALL)?;
                    write_post_op_attr(&mut out, Some(&dir_attr))?;
                    return Ok(out.into_bytes());
                }
                break;
            }

            let entry_path = if name == "." {
                dir_path.clone()
            } else if name == ".." {
                parent_path(&dir_path)
            } else {
                let mut child = dir_path.clone();
                child.push(name.clone());
                child
            };

            let attr = if name == "." {
                Some(dir_attr)
            } else {
                match self.ap.walk_and_stat(&entry_path).await {
                    Ok((st, sz)) => Some(self.make_fattr(*entry_id, &st, sz)),
                    Err(NFS3ERR_NOENT) => {
                        consumed += 1;
                        continue;
                    }
                    Err(_) => None,
                }
            };
            let entry_fh = self
                .inodes
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .encode_fh(*entry_id);

            used_max += entry_max;
            used_dir += entry_dir;
            consumed += 1;
            selected.push((*entry_id, name.as_str(), entry_cookie, attr, entry_fh));
        }

        let eof = start_idx + consumed >= entries.len();
        out.write_u32(NFS3_OK)?;
        write_post_op_attr(&mut out, Some(&dir_attr))?;
        out.write_fixed_opaque(&self.boot_gen.to_be_bytes())?;
        for (entry_id, name, entry_cookie, attr, entry_fh) in selected {
            out.write_bool(true)?;
            out.write_u64(entry_id)?;
            out.write_string(name)?;
            out.write_u64(entry_cookie)?;
            write_post_op_attr(&mut out, attr.as_ref())?;
            out.write_bool(true)?;
            out.write_opaque(&entry_fh)?;
        }
        out.write_bool(false)?;
        out.write_bool(eof)?;
        Ok(out.into_bytes())
    }

    async fn nfs_fsstat(&self, args: &mut XdrReader<'_>) -> Result<Vec<u8>, ProcedureFailure> {
        let fh = read_fh(args)?;
        let mut out = XdrWriter::with_capacity(160);
        let (fileid, path) = match self.resolve_fh(fh) {
            Ok(resolved) => resolved,
            Err(status) => {
                out.write_u32(status)?;
                write_post_op_attr(&mut out, None)?;
                return Ok(out.into_bytes());
            }
        };
        let attr = self
            .ap
            .walk_and_stat(&path)
            .await
            .ok()
            .map(|(st, sz)| self.make_fattr(fileid, &st, sz));
        out.write_u32(NFS3_OK)?;
        write_post_op_attr(&mut out, attr.as_ref())?;
        out.write_u64(1 << 30)?; // tbytes
        out.write_u64(0)?; // fbytes
        out.write_u64(0)?; // abytes
        out.write_u64(self.ap.config().max_inodes as u64)?; // tfiles
        out.write_u64(0)?; // ffiles
        out.write_u64(0)?; // afiles
        out.write_u32(0)?; // invarsec
        Ok(out.into_bytes())
    }

    async fn nfs_fsinfo(&self, args: &mut XdrReader<'_>) -> Result<Vec<u8>, ProcedureFailure> {
        let fh = read_fh(args)?;
        let mut out = XdrWriter::with_capacity(160);
        let (fileid, path) = match self.resolve_fh(fh) {
            Ok(resolved) => resolved,
            Err(status) => {
                out.write_u32(status)?;
                write_post_op_attr(&mut out, None)?;
                return Ok(out.into_bytes());
            }
        };
        let attr = self
            .ap
            .walk_and_stat(&path)
            .await
            .ok()
            .map(|(st, sz)| self.make_fattr(fileid, &st, sz));
        let max_read = self.ap.config().max_read_bytes;
        out.write_u32(NFS3_OK)?;
        write_post_op_attr(&mut out, attr.as_ref())?;
        out.write_u32(max_read)?; // rtmax
        out.write_u32(max_read)?; // rtpref
        out.write_u32(4096)?; // rtmult
        out.write_u32(max_read)?; // wtmax
        out.write_u32(max_read)?; // wtpref
        out.write_u32(4096)?; // wtmult
        out.write_u32(8192)?; // dtpref
        out.write_u64(1u64 << 40)?; // maxfilesize
        out.write_u32(0)?; // time_delta.seconds
        out.write_u32(1)?; // time_delta.nseconds
        out.write_u32(FSF3_HOMOGENEOUS)?; // properties
        Ok(out.into_bytes())
    }

    async fn nfs_pathconf(&self, args: &mut XdrReader<'_>) -> Result<Vec<u8>, ProcedureFailure> {
        let fh = read_fh(args)?;
        let mut out = XdrWriter::with_capacity(128);
        let (fileid, path) = match self.resolve_fh(fh) {
            Ok(resolved) => resolved,
            Err(status) => {
                out.write_u32(status)?;
                write_post_op_attr(&mut out, None)?;
                return Ok(out.into_bytes());
            }
        };
        let attr = self
            .ap
            .walk_and_stat(&path)
            .await
            .ok()
            .map(|(st, sz)| self.make_fattr(fileid, &st, sz));
        out.write_u32(NFS3_OK)?;
        write_post_op_attr(&mut out, attr.as_ref())?;
        out.write_u32(1)?; // linkmax
        out.write_u32(NFS3_MAX_NAME_LEN as u32)?; // name_max
        out.write_bool(true)?; // no_trunc
        out.write_bool(true)?; // chown_restricted
        out.write_bool(false)?; // case_insensitive
        out.write_bool(true)?; // case_preserving
        Ok(out.into_bytes())
    }

    fn resolve_fh(&self, raw_fh: &[u8]) -> Result<(u64, Vec<String>), u32> {
        let table = self
            .inodes
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let fileid = table.decode_fh(raw_fh)?;
        let path = table.path_of(fileid).ok_or(NFS3ERR_STALE)?;
        Ok((fileid, path))
    }

    fn intern_and_encode_fh(&self, path: Vec<String>) -> Result<(u64, [u8; NFS_FH_LEN]), u32> {
        let mut table = self
            .inodes
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let id = table.intern(path)?;
        let fh = table.encode_fh(id);
        Ok((id, fh))
    }

    fn build_dir_entry_list(
        &self,
        dir_id: u64,
        dir_path: &[String],
        children: &[String],
    ) -> Result<Vec<(u64, String)>, u32> {
        let mut table = self
            .inodes
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let parent_id = if dir_path.is_empty() {
            ROOT_FILE_ID
        } else {
            table.intern(parent_path(dir_path))?
        };
        let mut entries = Vec::with_capacity(children.len() + 2);
        entries.push((dir_id, ".".to_string()));
        entries.push((parent_id, "..".to_string()));
        for name in children {
            let mut child_path = dir_path.to_vec();
            child_path.push(name.clone());
            entries.push((table.intern(child_path)?, name.clone()));
        }
        Ok(entries)
    }

    fn make_fattr(&self, fileid: u64, stat: &Stat, size: u64) -> Fattr3 {
        let (ftype, mode, nlink) = match stat.qid.kind {
            FileKind::Dir => (NF3DIR, 0o500, 2),
            FileKind::File if stat.executable => (NF3REG, 0o500, 1),
            FileKind::File | FileKind::Stream => (NF3REG, 0o400, 1),
            FileKind::Clone => (NF3REG, 0o000, 1),
        };
        let version = stat.qid.version;
        let sec = self.boot_secs.saturating_add(version / 1_000_000_000);
        let nsec = version % 1_000_000_000;
        Fattr3 {
            ftype,
            mode,
            nlink,
            uid: self.uid,
            gid: self.gid,
            size,
            used: size,
            fsid: self.fsid,
            fileid,
            sec,
            nsec,
        }
    }
}

/// The server binds exactly one owner-only Unix endpoint. Neither AUTH_SYS nor the
/// MOUNT path authenticates a client. Only the OS-reported peer can enter RPC.
#[cfg(any(target_os = "macos", test))]
pub(super) struct LocalServer {
    pub(super) socket: std::path::PathBuf,
    shutdown: watch::Sender<bool>,
    task: Option<tokio::task::JoinHandle<()>>,
    _dir: tempfile::TempDir,
}

#[cfg(any(target_os = "macos", test))]
impl LocalServer {
    pub(super) fn start(
        server: Arc<dyn FileServer>,
        config: NfsServerConfig,
    ) -> anyhow::Result<Self> {
        use crate::local::endpoint::{current_uid, verify_owned_private_file};
        use std::fs::{self, Permissions};
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        // A short, option-safe absolute path for macOS sockaddr_un. Parent mode
        // 0700 applies from creation, including before the socket is chmod'd.
        let dir = tempfile::Builder::new()
            .prefix("alan-nfs-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in("/tmp")?;
        let meta = fs::symlink_metadata(dir.path())?;
        anyhow::ensure!(
            meta.is_dir() && meta.uid() == current_uid() && meta.mode() & 0o077 == 0,
            "NFS projection unavailable: no private socket directory"
        );
        let socket = dir.path().join("rpc");
        let listener = tokio::net::UnixListener::bind(&socket)?;
        fs::set_permissions(&socket, Permissions::from_mode(0o600))?;
        verify_owned_private_file(&socket, true)?;
        let service = Arc::new(NfsService::new(server, config));
        let (shutdown, mut stop) = watch::channel(false);
        let task = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    biased;
                    _ = stop.changed() => break,
                    _ = connections.join_next(), if !connections.is_empty() => {},
                    accepted = listener.accept(), if connections.len() < 4 => {
                        let Ok((stream, _)) = accepted else { break };
                        if !authorized_peer(&stream, service.uid) {
                            tracing::warn!("NFS projection unavailable: unverifiable or foreign Unix peer");
                            continue;
                        }
                        let (reader, writer) = stream.into_split();
                        connections.spawn(serve_rpc_stream(reader, writer, Arc::clone(&service), stop.clone()));
                    }
                }
            }
            while connections.join_next().await.is_some() {}
        });
        Ok(Self {
            socket,
            shutdown,
            task: Some(task),
            _dir: dir,
        })
    }

    pub(super) async fn shutdown(mut self) {
        let _ = self.shutdown.send(true);
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

#[cfg(any(target_os = "macos", test))]
impl Drop for LocalServer {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
    }
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn authorized_peer(stream: &tokio::net::UnixStream, owner: u32) -> bool {
    // macOS establishes both NFS and MOUNT streams in the kernel (PID 0).
    // An ordinary process running as root is not the kernel.
    stream.peer_cred().is_ok_and(|peer| {
        peer.uid() == owner
            || (cfg!(target_os = "macos") && peer.uid() == 0 && peer.pid() == Some(0))
    })
}

#[cfg(any(target_os = "macos", test))]
pub(super) async fn serve_rpc_stream<R, W>(
    mut reader: R,
    mut writer: W,
    service: Arc<NfsService>,
    mut stop: watch::Receiver<bool>,
) where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    use super::rpc::{read_rpc_record, write_rpc_record};
    let limit = service
        .ap
        .config()
        .max_concurrent_rpcs_per_conn
        .clamp(1, 64);
    let mut handlers: JoinSet<Result<Vec<u8>, RpcError>> = JoinSet::new();
    let dispatch = async {
        let mut eof = false;
        while !eof || !handlers.is_empty() {
            // Keep the *same* framing future across completions. Dropping a pending
            // read to write a reply would discard a partial fragment or its header.
            let next = read_rpc_record(&mut reader);
            tokio::pin!(next);
            loop {
                tokio::select! {
                    biased;
                    Some(reply) = handlers.join_next(), if !handlers.is_empty() => {
                        let Ok(Ok(bytes)) = reply else { return };
                        if write_rpc_record(&mut writer, &bytes).await.is_err() { return; }
                        if eof && handlers.is_empty() { break; }
                    }
                    record = &mut next, if !eof && handlers.len() < limit => {
                        match record {
                            Ok(Some(record)) => {
                                let service = Arc::clone(&service);
                                handlers.spawn(async move { service.handle_rpc_record(&record).await });
                            }
                            Ok(None) => eof = true,
                            Err(_) => return,
                        }
                        break;
                    }
                }
            }
        }
    };
    tokio::select! {
        biased;
        _ = stop.wait_for(|stopped| *stopped) => {},
        _ = dispatch => {},
    }
    handlers.shutdown().await;
}

fn encode_rofs_reply(proc_id: NfsProc) -> Result<Vec<u8>, ProcedureFailure> {
    let mut out = XdrWriter::with_capacity(24);
    out.write_u32(NFS3ERR_ROFS)?;
    match proc_id {
        NfsProc::Rename => {
            write_empty_wcc(&mut out)?;
            write_empty_wcc(&mut out)?;
        }
        NfsProc::Link => {
            write_post_op_attr(&mut out, None)?;
            write_empty_wcc(&mut out)?;
        }
        _ => write_empty_wcc(&mut out)?,
    }
    Ok(out.into_bytes())
}

fn read_fh<'a>(args: &mut XdrReader<'a>) -> Result<&'a [u8], ProcedureFailure> {
    args.read_opaque_bounded(NFS3_MAX_FH_LEN)
        .map_err(|_| ProcedureFailure::GarbageArgs)
}

fn write_post_op_attr(writer: &mut XdrWriter, attr: Option<&Fattr3>) -> Result<(), XdrError> {
    match attr {
        Some(attr) => {
            writer.write_bool(true)?;
            attr.encode(writer)
        }
        None => writer.write_bool(false),
    }
}

fn write_empty_wcc(writer: &mut XdrWriter) -> Result<(), XdrError> {
    writer.write_bool(false)?;
    writer.write_bool(false)?;
    Ok(())
}

fn is_root_mount_path(dirpath: &str) -> bool {
    !dirpath.is_empty() && dirpath.bytes().all(|b| b == b'/')
}
