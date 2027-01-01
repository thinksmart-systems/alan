//! The actor owns all fids. The async transport publishes whole generations.
//! Losing the scope invalidates every outstanding handle, even across a
//! reconnect to a server offering identically named entries.
use super::{
    Session,
    invoke::{MAX_CALL_BYTES, Port},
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
    write: Option<alan_ap::Document>,
    results: Option<Vec<u8>>,
    events: Option<(u64, Arc<alan_ap::Stream>)>,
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
        journal: Journal,
    ) -> Self {
        Self {
            snapshot,
            handles: Default::default(),
            clients,
            port,
            journal,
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
        let mut qid = entry.qid;
        if qid.kind == FileKind::Stream {
            qid.path = self.journal.segment().0;
        }
        Ok(qid)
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
        let mut qid = self.entry(fid, &tree)?.qid;
        // Each live results snapshot or retained events generation can pin
        // about 1 MiB. Keep discovery usable even at the journal limit.
        if matches!(self.path(fid, &tree)?, "events" | "results")
            && self
                .handles
                .values()
                .filter(|h| h.events.is_some() || h.results.is_some())
                .count()
                >= 16
        {
            return Err(ErrorCode::RateLimited);
        }
        if let Some(h) = self.handles.get_mut(&fid) {
            if h.opened {
                return Err(ErrorCode::BadRequest);
            }
            if mode != OpenMode::Read {
                h.owner = Some(self.port.as_ref().ok_or(ErrorCode::NoAccess)?.owner()?);
                h.write = Some(Default::default());
            }
            if h.path == "results" {
                h.results = Some(self.journal.results());
            }
            if h.path == "events" {
                let segment = self.journal.segment();
                qid.path = segment.0;
                h.events = Some(segment);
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
        if let Some((_, stream)) = handle.and_then(|h| h.events.clone()) {
            // After rotation the old stream ends at the reopen marker.
            // A read parked there would otherwise wait for an impossible append.
            if offset > stream.len_sync() {
                return Err(ErrorCode::BadRequest);
            }
            if count == 0
                || (!Arc::ptr_eq(&stream, &self.journal.events()) && offset == stream.len_sync())
            {
                return Ok(ActorOutcome::Ready(Vec::new()));
            }
            return Ok(ActorOutcome::ReadStream {
                stream: (*stream).clone(),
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
        let mut qid = entry.qid;
        let length = match self.path(fid, &tree)? {
            "results" => {
                self.handles
                    .get(&fid)
                    .and_then(|h| h.results.as_ref())
                    .map_or_else(|| self.journal.results_len(), Vec::len) as u64
            }
            "events" => {
                let (path, stream) = self
                    .handles
                    .get(&fid)
                    .and_then(|h| h.events.clone())
                    .unwrap_or_else(|| self.journal.segment());
                qid.path = path;
                stream.len_sync()
            }
            _ => entry.bytes().map_or(0, |b| b.len() as u64),
        };
        Ok(Stat {
            name: entry.name.clone(),
            qid,
            length,
            executable: false,
            writable: self.port.is_some() && self.path(fid, &tree)? == "call",
        })
    }
    fn discard(&mut self, fid: Fid) -> Result<(), ErrorCode> {
        if fid != Fid::ROOT {
            self.handles.remove(&fid).ok_or(ErrorCode::NotFound)?;
        }
        Ok(())
    }
    fn clunk(&mut self, fid: Fid) -> Result<(), ErrorCode> {
        if fid != Fid::ROOT {
            let h = self.handles.remove(&fid).ok_or(ErrorCode::NotFound)?;
            if let Some(request) = h.write {
                let bytes = request.finish()?.ok_or(ErrorCode::BadRequest)?;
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
        write.append(offset, data, MAX_CALL_BYTES)
    }
    fn create(&mut self, _: Fid, _: Fid, _: &str, _: FileKind) -> Result<Qid, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }
    fn remove(&mut self, _: Fid) -> Result<(), ErrorCode> {
        Err(ErrorCode::NoAccess)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn actor() -> Discovery {
        let tree = Tree::new(Default::default(), 1, true).unwrap();
        Discovery::new(
            watch::channel(Some(Arc::new(tree))).1,
            watch::channel(None).1,
            None,
            Journal::default(),
        )
    }

    fn walked(actor: &mut Discovery, path: &str) -> Fid {
        let fid = Fid::fresh();
        actor.walk(Fid::ROOT, fid, &[path.into()]).unwrap();
        fid
    }

    #[test]
    fn failed_document_cannot_be_repaired_on_a_call_fid() {
        let mut actor = actor();
        let fid = walked(&mut actor, "call");
        // Isolate sequential framing from the external invocation port.
        actor.handles.get_mut(&fid).unwrap().write = Some(Default::default());
        assert_eq!(actor.write(fid, 0, b"{}"), Ok(2));
        assert_eq!(actor.write(fid, 1, b"!"), Err(ErrorCode::BadRequest));
        assert_eq!(actor.write(fid, 2, b" "), Err(ErrorCode::BadRequest));
        assert_eq!(actor.clunk(fid), Err(ErrorCode::BadRequest));
        assert_eq!(actor.clunk(fid), Err(ErrorCode::NotFound));
        let fid = walked(&mut actor, "call");
        actor.handles.get_mut(&fid).unwrap().write = Some(Default::default());
        assert_eq!(actor.write(fid, 0, b"{}"), Ok(2));
        actor.discard(fid).unwrap();
        assert_eq!(actor.clunk(fid), Err(ErrorCode::NotFound));
    }

    #[test]
    fn old_stream_has_its_own_length_and_a_terminal_edge() {
        let mut actor = actor();
        let fid = walked(&mut actor, "events");
        actor.open(fid, OpenMode::Read).unwrap();
        let old = actor.journal.events();
        let pinned = actor.stat(fid).unwrap().qid;
        actor.journal.publish(Uuid::new_v4(), "succeeded", None);
        let sibling = walked(&mut actor, "events");
        assert_eq!(actor.open(sibling, OpenMode::Read).unwrap(), pinned);
        actor.clunk(sibling).unwrap();
        old.append_sync(&vec![b'x'; 1024 * 1024]);
        actor.journal.publish(Uuid::new_v4(), "succeeded", None);
        let edge = old.len_sync();
        assert_eq!(actor.stat(fid).unwrap().length, edge);
        assert!(matches!(actor.read(fid,edge,1),Ok(ActorOutcome::Ready(v)) if v.is_empty()));
        let fresh = walked(&mut actor, "events");
        let new_id = actor.stat(fresh).unwrap().qid;
        assert_ne!(new_id, pinned);
        assert_eq!(actor.open(fresh, OpenMode::Read).unwrap(), new_id);
        assert_eq!(actor.stat(fresh).unwrap().qid, new_id);
        assert_eq!(actor.stat(fid).unwrap().qid, pinned);
        let len = actor.stat(fresh).unwrap().length;
        assert!(len > 0 && len < edge);
        assert!(matches!(
            actor.read(fresh, len, 1),
            Ok(ActorOutcome::ReadStream { .. })
        ));
    }

    #[test]
    fn pinned_journals_are_bounded_and_clunk_releases_room() {
        let mut actor = actor();
        let mut readers = Vec::new();
        for path in ["events", "results"].into_iter().cycle().take(16) {
            let fid = walked(&mut actor, path);
            actor.open(fid, OpenMode::Read).unwrap();
            readers.push(fid);
        }
        let next = walked(&mut actor, "results");
        assert_eq!(
            actor.open(next, OpenMode::Read),
            Err(ErrorCode::RateLimited)
        );
        assert!(matches!(actor.read(next, 0, 1), Err(ErrorCode::NoAccess)));
        let info = walked(&mut actor, "README");
        actor.open(info, OpenMode::Read).unwrap();
        actor.clunk(readers[0]).unwrap();
        actor.open(next, OpenMode::Read).unwrap();
    }
}
