//! The actor owns all fids. The async transport publishes whole generations.
//! Losing the scope invalidates every outstanding handle, even across a
//! reconnect to a server offering identically named entries.
use super::{
    Session,
    effects::MAX_CALL_BYTES,
    invoke::Port,
    journal::Journal,
    tree::{Entry, Tree},
};
use alan_ap::{ActorOutcome, ErrorCode, Fid, FileKind, FileServerActor, OpenMode, Qid, Stat};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::watch;

struct Handle {
    path: String,
    version: u32,
    opened: bool,
    owner: Option<std::sync::Weak<super::invoke::Owner>>,
    write: Option<Result<Vec<u8>, ErrorCode>>,
    results: Option<Vec<u8>>,
    events: Option<alan_ap::Stream>,
}

pub(super) struct Discovery {
    snapshot: watch::Receiver<Option<Arc<Tree>>>,
    handles: HashMap<Fid, Handle>,
    clients: watch::Receiver<Option<Arc<Session>>>,
    port: Option<Arc<Port>>,
    journal: Journal,
}

impl Discovery {
    pub fn new(
        snapshot: watch::Receiver<Option<Arc<Tree>>>,
        clients: watch::Receiver<Option<Arc<Session>>>,
        port: Option<Arc<Port>>,
    ) -> Self {
        Self {
            snapshot,
            handles: Default::default(),
            clients,
            port,
            journal: Journal::default(),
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
                write: None,
                owner: None,
                results: None,
                events: None,
            },
        );
        Ok(entry.qid)
    }
    fn open(&mut self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        let tree = self.current()?;
        if mode != OpenMode::Read
            && (self.port.is_none()
                || self.path(fid, &tree)? != "call"
                || mode == OpenMode::ReadWrite)
        {
            return Err(ErrorCode::NoAccess);
        }
        let qid = self.entry(fid, &tree)?.qid;
        if let Some(h) = self.handles.get_mut(&fid) {
            if h.opened {
                return Err(ErrorCode::BadRequest);
            }
            if mode != OpenMode::Read {
                h.owner = Some(self.port.as_ref().ok_or(ErrorCode::NoAccess)?.owner()?);
                h.write = Some(Ok(Vec::new()));
            }
            if h.path == "results" {
                h.results = Some(self.journal.results());
            }
            if h.path == "events" {
                h.events = Some(self.journal.events());
            }
            h.opened = true;
        }
        Ok(qid)
    }
    fn read(&mut self, fid: Fid, offset: u64, count: u32) -> Result<ActorOutcome, ErrorCode> {
        let tree = self.current()?;
        let entry = self.entry(fid, &tree)?;
        let handle = self.handles.get(&fid);
        if handle.is_some_and(|h| !h.opened || h.write.is_some()) {
            return Err(ErrorCode::NoAccess);
        }
        if let Some(stream) = handle.and_then(|h| h.events.clone()) {
            return Ok(ActorOutcome::ReadStream {
                stream,
                offset,
                count,
            });
        }
        let bytes = handle
            .and_then(|h| h.results.as_deref())
            .or_else(|| entry.bytes())
            .ok_or(ErrorCode::Io)?;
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
            length: match self.path(fid, &tree)? {
                "results" => self
                    .handles
                    .get(&fid)
                    .and_then(|h| h.results.as_ref())
                    .map_or_else(|| self.journal.results().len(), Vec::len)
                    as u64,
                "events" => self.journal.events().len_sync(),
                _ => entry.bytes().map_or(0, |b| b.len() as u64),
            },
            executable: false,
            writable: self.port.is_some() && self.path(fid, &tree)? == "call",
        })
    }
    fn clunk(&mut self, fid: Fid) -> Result<(), ErrorCode> {
        if fid != Fid::ROOT {
            let h = self.handles.remove(&fid).ok_or(ErrorCode::NotFound)?;
            if let Some(request) = h.write {
                let bytes = request?;
                if self.current()?.version != h.version {
                    return Err(ErrorCode::NotFound);
                }
                let session = self.clients.borrow().clone().ok_or(ErrorCode::NoAccess)?;
                self.port.as_ref().ok_or(ErrorCode::NoAccess)?.submit(
                    h.owner.ok_or(ErrorCode::NoAccess)?,
                    &bytes,
                    &session,
                    self.journal.clone(),
                )?;
            }
        }
        Ok(())
    }
    fn write(&mut self, fid: Fid, offset: u64, data: &[u8]) -> Result<u32, ErrorCode> {
        let tree = self.current()?;
        self.path(fid, &tree)?;
        let write = self
            .handles
            .get_mut(&fid)
            .and_then(|h| h.write.as_mut())
            .ok_or(ErrorCode::NoAccess)?;
        let buf = write.as_mut().map_err(|_| ErrorCode::BadRequest)?;
        if offset != buf.len() as u64 || buf.len().saturating_add(data.len()) > MAX_CALL_BYTES {
            *write = Err(ErrorCode::BadRequest);
            return Err(ErrorCode::BadRequest);
        }
        buf.extend_from_slice(data);
        Ok(data.len() as u32)
    }
    fn create(&mut self, _: Fid, _: Fid, _: &str, _: FileKind) -> Result<Qid, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }
    fn remove(&mut self, _: Fid) -> Result<(), ErrorCode> {
        Err(ErrorCode::NoAccess)
    }
}
