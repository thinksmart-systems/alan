//! A walk binds a Process identity. Open pins a byte snapshot, including
//! across pagination. Stream rotation wakes old readers and requires reopen.
use super::{Scope, State, measure};
use alan_ap::{ActorOutcome, ErrorCode, Fid, FileKind, FileServerActor, OpenMode, Qid, Stat};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Copy)]
enum Node {
    Root,
    Summary,
    Events,
    Work,
    Process(u64),
}

impl State {
    fn names(&self) -> BTreeMap<String, u64> {
        self.rows
            .iter()
            .map(|r| (format!("{}.json", r.label()), r.pid))
            .collect()
    }

    fn name(&self, node: Node) -> Result<String, ErrorCode> {
        Ok(match node {
            Node::Root => "/".into(),
            Node::Summary => "summary.json".into(),
            Node::Events => "events".into(),
            Node::Work => "workstreams".into(),
            Node::Process(pid) => {
                self.names()
                    .into_iter()
                    .find(|(_, id)| *id == pid)
                    .ok_or(ErrorCode::NotFound)?
                    .0
            }
        })
    }

    fn next(&self, node: Node, component: &str) -> Result<Node, ErrorCode> {
        if matches!(component, "" | "." | "..") || component.contains(['/', '\\']) {
            return Err(ErrorCode::BadRequest);
        }
        match (node, component) {
            (Node::Root, "summary.json") => Ok(Node::Summary),
            (Node::Root, "events") => Ok(Node::Events),
            (Node::Root, "workstreams") => Ok(Node::Work),
            (Node::Root, _) => Err(ErrorCode::NotFound),
            (Node::Work, name) => self
                .names()
                .get(name)
                .copied()
                .map(Node::Process)
                .ok_or(ErrorCode::NotFound),
            _ => Err(ErrorCode::NotDirectory),
        }
    }

    fn qid(&self, node: Node) -> Qid {
        let (kind, path) = match node {
            Node::Root => (FileKind::Dir, 1),
            Node::Summary => (FileKind::File, 2),
            Node::Events => (FileKind::Stream, 3),
            Node::Work => (FileKind::Dir, 4),
            Node::Process(pid) => (FileKind::File, pid + 5),
        };
        Qid {
            kind,
            path,
            // A stream cursor survives appends, but must not cross a
            // retention reset. Finite documents still track every change.
            version: match node {
                Node::Events => self.epoch as u32,
                _ => self.seq as u32,
            },
        }
    }

    fn capture(&self, node: Node) -> Result<Snapshot, ErrorCode> {
        let name = self.name(node)?;
        let data = match node {
            Node::Events => Data::Stream(self.epoch),
            Node::Root => Data::Bytes(b"events\nsummary.json\nworkstreams".to_vec()),
            Node::Work => Data::Bytes(
                self.names()
                    .into_keys()
                    .collect::<Vec<_>>()
                    .join("\n")
                    .into_bytes(),
            ),
            Node::Summary => Data::Bytes(
                measure::summary(&self.rows, self.seq, self.evicted)
                    .to_string()
                    .into_bytes(),
            ),
            Node::Process(pid) => {
                let mut row = self
                    .rows
                    .iter()
                    .find(|r| r.pid == pid)
                    .ok_or(ErrorCode::NotFound)?
                    .snapshot();
                row["seq"] = self.seq.into();
                Data::Bytes(row.to_string().into_bytes())
            }
        };
        Ok(Snapshot {
            data,
            name,
            qid: self.qid(node),
        })
    }
}

enum Data {
    Bytes(Vec<u8>),
    Stream(u64),
}

struct Snapshot {
    data: Data,
    name: String,
    qid: Qid,
}

struct Handle {
    node: Node,
    opened: Option<Snapshot>,
}

pub(super) struct MetricsFileServer {
    scope: Scope,
    handles: HashMap<Fid, Handle>,
}

impl MetricsFileServer {
    pub fn new(scope: Scope) -> Self {
        Self {
            scope,
            handles: HashMap::new(),
        }
    }

    fn node(&self, fid: Fid) -> Result<Node, ErrorCode> {
        if fid == Fid::ROOT {
            return Ok(Node::Root);
        }
        self.handles
            .get(&fid)
            .map(|h| h.node)
            .ok_or(ErrorCode::NotFound)
    }
}

impl FileServerActor for MetricsFileServer {
    fn walk(&mut self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        if newfid == Fid::ROOT || self.handles.contains_key(&newfid) {
            return Err(ErrorCode::BadRequest);
        }
        if self.handles.len() >= 128 {
            return Err(ErrorCode::RateLimited);
        }
        let state = self.scope.open()?;
        let mut node = self.node(fid)?;
        state.name(node)?;
        for name in names {
            node = state.next(node, name)?;
        }
        self.handles.insert(newfid, Handle { node, opened: None });
        Ok(state.qid(node))
    }

    fn open(&mut self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        if mode != OpenMode::Read {
            return Err(ErrorCode::NoAccess);
        }
        let state = self.scope.open()?;
        let node = self.node(fid)?;
        let snapshot = state.capture(node)?;
        let qid = snapshot.qid;
        if let Some(h) = self.handles.get_mut(&fid) {
            if h.opened.is_some() {
                return Err(ErrorCode::BadRequest);
            }
            h.opened = Some(snapshot);
        }
        Ok(qid)
    }

    fn read(&mut self, fid: Fid, offset: u64, count: u32) -> Result<ActorOutcome, ErrorCode> {
        let state = self.scope.open()?;
        let root;
        let snapshot = if fid == Fid::ROOT {
            root = state.capture(Node::Root)?;
            &root
        } else {
            self.handles
                .get(&fid)
                .ok_or(ErrorCode::NotFound)?
                .opened
                .as_ref()
                .ok_or(ErrorCode::NoAccess)?
        };
        match &snapshot.data {
            Data::Stream(epoch) if *epoch == state.epoch && offset <= state.events.len_sync() => {
                Ok(ActorOutcome::ReadStream {
                    stream: state.events.clone(),
                    offset,
                    count,
                })
            }
            Data::Stream(_) => Err(ErrorCode::NotFound),
            Data::Bytes(bytes) => {
                let start = usize::try_from(offset)
                    .unwrap_or(usize::MAX)
                    .min(bytes.len());
                let end = start.saturating_add(count as usize).min(bytes.len());
                Ok(ActorOutcome::Ready(bytes[start..end].to_vec()))
            }
        }
    }

    fn stat(&mut self, fid: Fid) -> Result<Stat, ErrorCode> {
        let state = self.scope.open()?;
        let tmp;
        let snapshot = if let Some(s) = self.handles.get(&fid).and_then(|h| h.opened.as_ref()) {
            s
        } else {
            tmp = state.capture(self.node(fid)?)?;
            &tmp
        };
        let length = match &snapshot.data {
            Data::Stream(epoch) if *epoch == state.epoch => state.events.len_sync(),
            Data::Stream(_) => return Err(ErrorCode::NotFound),
            Data::Bytes(bytes) => bytes.len() as u64,
        };
        Ok(Stat {
            name: snapshot.name.clone(),
            qid: snapshot.qid,
            length,
            writable: false,
            executable: false,
        })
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

    fn clunk(&mut self, fid: Fid) -> Result<(), ErrorCode> {
        self.discard(fid)
    }

    fn discard(&mut self, fid: Fid) -> Result<(), ErrorCode> {
        if fid != Fid::ROOT {
            self.handles.remove(&fid).ok_or(ErrorCode::NotFound)?;
        }
        Ok(())
    }
}
