//! The actor owns all fids. The async transport publishes whole generations.
//! Losing the scope invalidates every outstanding handle, even across a
//! reconnect to a server offering identically named entries.
use super::tree::{Entry, Tree};
use alan_ap::{ActorOutcome, ErrorCode, Fid, FileKind, FileServerActor, OpenMode, Qid, Stat};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::watch;

struct Handle {
    path: String,
    version: u32,
    opened: bool,
}

pub(super) struct Discovery {
    snapshot: watch::Receiver<Option<Arc<Tree>>>,
    handles: HashMap<Fid, Handle>,
}

impl Discovery {
    pub fn new(snapshot: watch::Receiver<Option<Arc<Tree>>>) -> Self {
        Self {
            snapshot,
            handles: Default::default(),
        }
    }

    fn current(&self) -> Result<Arc<Tree>, ErrorCode> {
        self.snapshot.borrow().clone().ok_or(ErrorCode::NoAccess)
    }
    fn path(&self, fid: Fid, tree: &Tree) -> Result<&str, ErrorCode> {
        if fid == Fid::ROOT {
            return Ok("");
        }
        self.handles
            .get(&fid)
            .filter(|h| h.version == tree.version)
            .map(|h| h.path.as_str())
            .ok_or(ErrorCode::NotFound)
    }
    fn entry<'a>(&self, fid: Fid, tree: &'a Tree) -> Result<&'a Entry, ErrorCode> {
        tree.entries
            .get(self.path(fid, tree)?)
            .ok_or(ErrorCode::NotFound)
    }
}

impl FileServerActor for Discovery {
    fn walk(&mut self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        if newfid == Fid::ROOT || self.handles.contains_key(&newfid) {
            return Err(ErrorCode::BadRequest);
        }
        if self.handles.len() >= 1024 {
            return Err(ErrorCode::RateLimited);
        }
        let tree = self.current()?;
        let mut path = self.path(fid, &tree)?.to_owned();
        let mut entry = self.entry(fid, &tree)?;
        for name in names {
            if entry.qid.kind != FileKind::Dir {
                return Err(ErrorCode::NotDirectory);
            }
            if matches!(name.as_str(), "" | "." | "..") || name.contains(['/', '\\']) {
                return Err(ErrorCode::BadRequest);
            }
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(name);
            entry = tree.entries.get(&path).ok_or(ErrorCode::NotFound)?;
        }
        self.handles.insert(
            newfid,
            Handle {
                path,
                version: tree.version,
                opened: false,
            },
        );
        Ok(entry.qid)
    }
    fn open(&mut self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        if mode != OpenMode::Read {
            return Err(ErrorCode::NoAccess);
        }
        let tree = self.current()?;
        let qid = self.entry(fid, &tree)?.qid;
        if let Some(h) = self.handles.get_mut(&fid) {
            if h.opened {
                return Err(ErrorCode::BadRequest);
            }
            h.opened = true;
        }
        Ok(qid)
    }
    fn read(&mut self, fid: Fid, offset: u64, count: u32) -> Result<ActorOutcome, ErrorCode> {
        let tree = self.current()?;
        let entry = self.entry(fid, &tree)?;
        if self.handles.get(&fid).is_some_and(|h| !h.opened) {
            return Err(ErrorCode::NoAccess);
        }
        let bytes = entry.bytes().ok_or(ErrorCode::Io)?;
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(bytes.len());
        let end = start.saturating_add(count as usize).min(bytes.len());
        Ok(ActorOutcome::Ready(bytes[start..end].to_vec()))
    }
    fn stat(&mut self, fid: Fid) -> Result<Stat, ErrorCode> {
        let tree = self.current()?;
        let entry = self.entry(fid, &tree)?;
        Ok(Stat {
            name: entry.name.clone(),
            qid: entry.qid,
            length: entry.bytes().map_or(0, |b| b.len() as u64),
            executable: false,
            writable: false,
        })
    }
    fn clunk(&mut self, fid: Fid) -> Result<(), ErrorCode> {
        if fid != Fid::ROOT {
            self.handles.remove(&fid).ok_or(ErrorCode::NotFound)?;
        }
        Ok(())
    }
    fn write(&mut self, _: Fid, _: u64, _: &[u8]) -> Result<u32, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }
    fn create(&mut self, _: Fid, _: Fid, _: &str, _: FileKind) -> Result<Qid, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }
    fn remove(&mut self, _: Fid) -> Result<(), ErrorCode> {
        Err(ErrorCode::NoAccess)
    }
}
