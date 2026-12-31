//! Shared `aP` [`FileServer`] engine backing all `/mnt/sys/<domain>` trees.
//!
//! Centralizes fid lifecycle, `:ro` write rejection at `open` (`ErrorCode::NoAccess`),
//! write-only `ctl` enforcement, `16 KiB` commit-on-clunk buffering, offset-readable
//! [`Stream`] dispatch, and deterministic `Qid`/`Stat` synthesis across
//! all compositor and system-host domains.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Arc;

use alan_ap::{
    ErrorCode, Fid, FileKind, FileServer, Offset, OpenMode, Qid, Stat, Stream, VersionTable,
};
use async_trait::async_trait;
use tokio::sync::Mutex;

use crate::SysMountPolicy;
use crate::util::{buffer_write, node_identity, slice_bytes};

/// Maximum commit-on-clunk payload size accepted by any `/mnt/sys/*/ctl` file (`16 KiB`).
pub const MAX_SYSFS_CTL_BYTES: usize = 16 * 1024;
const MAX_OPEN_FIDS: usize = 4096;

/// Access and kind specification for one virtual node in a `/mnt/sys/<domain>` tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SysNodeSpec {
    pub kind: FileKind,
    pub readable: bool,
    pub writable: bool,
    /// When true, `stat()` reports `length = 0` without invoking `read_node()` (avoids side
    /// effects or leaking sensitive lengths for snapshots, clipboard payloads, and live samples).
    pub dynamic_stat: bool,
}

impl SysNodeSpec {
    /// Directory node (`readdir`-able, non-writable).
    pub const fn dir() -> Self {
        Self {
            kind: FileKind::Dir,
            readable: true,
            writable: false,
            dynamic_stat: false,
        }
    }

    /// Static read-only file node whose `stat()` reports actual serialized length.
    pub const fn read_only_file() -> Self {
        Self {
            kind: FileKind::File,
            readable: true,
            writable: false,
            dynamic_stat: false,
        }
    }

    /// Dynamic read-only file node whose `stat()` reports length `0` without reading.
    pub const fn dynamic_read_only_file() -> Self {
        Self {
            kind: FileKind::File,
            readable: true,
            writable: false,
            dynamic_stat: true,
        }
    }

    /// Offset-readable NDJSON event stream node (`FileKind::Stream`).
    pub const fn event_stream() -> Self {
        Self {
            kind: FileKind::Stream,
            readable: true,
            writable: false,
            dynamic_stat: true,
        }
    }

    /// Write-only commit-on-clunk control node (`ctl`).
    pub const fn write_only_ctl() -> Self {
        Self {
            kind: FileKind::File,
            readable: false,
            writable: true,
            dynamic_stat: true,
        }
    }
}

/// Domain-specific virtual file tree plugged into [`SysDomainFs`].
#[async_trait]
pub trait SysDomainTree: Send + Sync {
    type Node: Clone + Eq + Hash + Send + Sync + 'static;

    fn root(&self) -> Self::Node;
    fn node_name(&self, node: &Self::Node) -> String;
    fn node_spec(&self, node: &Self::Node) -> SysNodeSpec;

    async fn resolve_child(&self, parent: &Self::Node, name: &str)
    -> Result<Self::Node, ErrorCode>;

    async fn read_node(
        &self,
        node: &Self::Node,
        policy: SysMountPolicy,
    ) -> Result<Vec<u8>, ErrorCode>;

    async fn commit_ctl(
        &self,
        node: &Self::Node,
        bytes: &[u8],
        policy: SysMountPolicy,
    ) -> Result<(), ErrorCode>;

    fn event_stream(&self) -> Stream;
}

struct OpenFidState<N> {
    node: N,
    open_mode: Option<OpenMode>,
    cached_read: Option<Vec<u8>>,
    write_buf: Vec<u8>,
    wrote: bool,
    write_failed: bool,
}

impl<N> OpenFidState<N> {
    fn new(node: N) -> Self {
        Self {
            node,
            open_mode: None,
            cached_read: None,
            write_buf: Vec::new(),
            wrote: false,
            write_failed: false,
        }
    }
}

/// Generic `aP` [`FileServer`] serving any [`SysDomainTree`] under a [`SysMountPolicy`].
pub struct SysDomainFs<T: SysDomainTree> {
    tree: Arc<T>,
    policy: SysMountPolicy,
    fids: Mutex<HashMap<Fid, OpenFidState<T::Node>>>,
    versions: Mutex<VersionTable>,
}

impl<T: SysDomainTree> SysDomainFs<T> {
    /// Wrap `tree` in an `aP` [`FileServer`] enforcing `policy`.
    pub fn new(tree: Arc<T>, policy: SysMountPolicy) -> Self {
        Self {
            tree,
            policy,
            fids: Mutex::new(HashMap::new()),
            versions: Mutex::new(VersionTable::new()),
        }
    }

    /// Return the mount policy enforced by this [`SysDomainFs`].
    pub fn policy(&self) -> SysMountPolicy {
        self.policy
    }

    async fn qid_for(&self, node: &T::Node) -> Qid {
        let spec = self.tree.node_spec(node);
        let (kind, path) = node_identity(spec.kind, node);
        let version = self.versions.lock().await.get(path);
        Qid {
            kind,
            version,
            path,
        }
    }

    async fn lookup_node(&self, fid: Fid) -> Result<T::Node, ErrorCode> {
        if fid == Fid::ROOT {
            return Ok(self.tree.root());
        }
        self.fids
            .lock()
            .await
            .get(&fid)
            .map(|entry| entry.node.clone())
            .ok_or(ErrorCode::NotFound)
    }
}

#[async_trait]
impl<T: SysDomainTree + 'static> FileServer for SysDomainFs<T> {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        if newfid == Fid::ROOT {
            return Err(ErrorCode::BadRequest);
        }
        let mut current = self.lookup_node(fid).await?;
        for name in names {
            if name.is_empty() || name == "." || name == ".." {
                return Err(ErrorCode::BadRequest);
            }
            if self.tree.node_spec(&current).kind != FileKind::Dir {
                return Err(ErrorCode::NotDirectory);
            }
            current = self.tree.resolve_child(&current, name).await?;
        }
        let qid = self.qid_for(&current).await;
        let mut fids = self.fids.lock().await;
        if fids.contains_key(&newfid) {
            return Err(ErrorCode::BadRequest);
        }
        if fids.len() >= MAX_OPEN_FIDS {
            return Err(ErrorCode::RateLimited);
        }
        fids.insert(newfid, OpenFidState::new(current));
        Ok(qid)
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        if fid == Fid::ROOT {
            return Err(ErrorCode::BadRequest);
        }
        let node = {
            let fids = self.fids.lock().await;
            let entry = fids.get(&fid).ok_or(ErrorCode::NotFound)?;
            if entry.open_mode.is_some() {
                return Err(ErrorCode::BadRequest);
            }
            entry.node.clone()
        };
        let spec = self.tree.node_spec(&node);
        if mode.is_write() && (!self.policy.writable || !spec.writable) {
            return Err(ErrorCode::NoAccess);
        }
        if mode.is_read() && !spec.readable {
            return Err(ErrorCode::NoAccess);
        }
        let qid = self.qid_for(&node).await;
        let mut fids = self.fids.lock().await;
        let entry = fids.get_mut(&fid).ok_or(ErrorCode::NotFound)?;
        if entry.open_mode.is_some() {
            return Err(ErrorCode::BadRequest);
        }
        entry.open_mode = Some(mode);
        entry.cached_read = None;
        entry.write_buf.clear();
        entry.wrote = false;
        entry.write_failed = false;
        Ok(qid)
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        let (node, cached) = {
            let fids = self.fids.lock().await;
            let entry = fids.get(&fid).ok_or(ErrorCode::NotFound)?;
            let Some(mode) = entry.open_mode else {
                return Err(ErrorCode::BadRequest);
            };
            if !mode.is_read() {
                return Err(ErrorCode::NoAccess);
            }
            (entry.node.clone(), entry.cached_read.clone())
        };
        let spec = self.tree.node_spec(&node);
        if spec.kind == FileKind::Stream {
            return Ok(self.tree.event_stream().read(offset, count).await);
        }
        let bytes = if offset == 0 || cached.is_none() {
            let fresh = self.tree.read_node(&node, self.policy).await?;
            let mut fids = self.fids.lock().await;
            if let Some(entry) = fids.get_mut(&fid) {
                entry.cached_read = Some(fresh.clone());
            }
            fresh
        } else {
            cached.unwrap_or_default()
        };
        Ok(slice_bytes(&bytes, offset, count))
    }

    async fn write(&self, fid: Fid, offset: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        let mut fids = self.fids.lock().await;
        let entry = fids.get_mut(&fid).ok_or(ErrorCode::NotFound)?;
        let Some(mode) = entry.open_mode else {
            return Err(ErrorCode::BadRequest);
        };
        if !mode.is_write() || !self.policy.writable {
            return Err(ErrorCode::NoAccess);
        }
        let spec = self.tree.node_spec(&entry.node);
        if !spec.writable {
            return Err(ErrorCode::NoAccess);
        }
        buffer_write(
            &mut entry.write_buf,
            &mut entry.wrote,
            &mut entry.write_failed,
            offset,
            data,
            MAX_SYSFS_CTL_BYTES,
        )
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        let node = self.lookup_node(fid).await?;
        let spec = self.tree.node_spec(&node);
        let qid = self.qid_for(&node).await;
        let length = if spec.kind == FileKind::Stream {
            self.tree.event_stream().len_sync()
        } else if spec.readable && !spec.dynamic_stat {
            self.tree
                .read_node(&node, self.policy)
                .await
                .map(|bytes| bytes.len() as u64)
                .unwrap_or(0)
        } else {
            0
        };
        Ok(Stat {
            name: self.tree.node_name(&node),
            qid,
            length,
            executable: false,
            writable: self.policy.writable && spec.writable,
        })
    }

    async fn create(
        &self,
        _fid: Fid,
        _newfid: Fid,
        _name: &str,
        _kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    async fn remove(&self, _fid: Fid) -> Result<(), ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        if fid == Fid::ROOT {
            return Ok(());
        }
        let removed = self.fids.lock().await.remove(&fid);
        let Some(entry) = removed else {
            return Ok(());
        };
        if entry.write_failed {
            return Err(ErrorCode::BadRequest);
        }
        if entry.wrote {
            let (_, path) = node_identity(self.tree.node_spec(&entry.node).kind, &entry.node);
            self.tree
                .commit_ctl(&entry.node, &entry.write_buf, self.policy)
                .await?;
            self.versions.lock().await.bump(path);
        }
        Ok(())
    }
}
