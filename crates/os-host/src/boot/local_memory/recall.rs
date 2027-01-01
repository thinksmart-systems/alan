//! A mounted query directory. A walk names the query. Open ranks once, and
//! each read checks that the original Stores are still available.
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use alan_agent_engine::{DomainRecallScope, search_memory_domains};
use alan_agent_protocol::{MemorySearchHit, memory_recall_query};
use alan_ap::{
    ErrorCode, Fid, FileKind, FileServer, InProcessTransport, Offset, OpenMode, Qid, Stat,
};
use async_trait::async_trait;
use tokio::sync::{Mutex, OnceCell};

use super::{MountedDomain, ReconcileState};

#[derive(Clone)]
pub(super) enum Scope {
    One(MountedDomain),
    // The live namespace owns this mount. Do not keep it alive through the mount.
    Visible(Weak<ReconcileState>),
}

impl Scope {
    pub(super) fn transport(self, root: &Path) -> InProcessTransport {
        InProcessTransport::new(Arc::new(RecallFs {
            root: root.to_owned(),
            scope: self,
            fids: Mutex::new(HashMap::from([(Fid::ROOT, Arc::new(Query::default()))])),
        }))
    }

    fn search(&self, root: &Path, query: &str) -> Result<Snapshot, ErrorCode> {
        let stores = match self {
            Self::One(store) => vec![store.clone()],
            Self::Visible(weak) => {
                let state = weak.upgrade().ok_or(ErrorCode::NoAccess)?;
                let mounted = state.mounted.lock().map_err(|_| ErrorCode::Io)?;
                mounted.values().cloned().collect()
            }
        };
        let mut snapshot = Snapshot {
            stores,
            bytes: Vec::new(),
        };
        snapshot.check(root)?;
        let domains = snapshot.stores.iter().map(|s| s.domain.clone()).collect();
        let hits = search_memory_domains(
            root,
            &DomainRecallScope::Explicit(domains),
            query,
            None,
            MemorySearchHit::MAX_HITS,
        )
        .map_err(|_| ErrorCode::Io)?;
        snapshot.bytes = serde_json::to_vec(&hits).map_err(|_| ErrorCode::Io)?;
        if snapshot.bytes.len() as u64 > MemorySearchHit::MAX_BYTES {
            return Err(ErrorCode::BadRequest);
        }
        snapshot.check(root)?;
        Ok(snapshot)
    }
}

#[derive(Default)]
struct Snapshot {
    stores: Vec<MountedDomain>,
    bytes: Vec<u8>,
}

impl Snapshot {
    fn check(&self, root: &Path) -> Result<(), ErrorCode> {
        for store in &self.stores {
            let current = MountedDomain::resolve(root, store.domain.clone())
                .map_err(|_| ErrorCode::NoAccess)?;
            if current != *store {
                return Err(ErrorCode::NoAccess);
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Query {
    // Empty only for the directory, which has no enumerable queries.
    name: String,
    opened: OnceCell<Arc<Snapshot>>,
}

impl Query {
    fn qid(&self) -> Qid {
        let mut hash = DefaultHasher::new();
        self.name.hash(&mut hash);
        Qid {
            path: hash.finish(),
            kind: if self.name.is_empty() {
                FileKind::Dir
            } else {
                FileKind::File
            },
            version: 0,
        }
    }
}

struct RecallFs {
    root: PathBuf,
    scope: Scope,
    fids: Mutex<HashMap<Fid, Arc<Query>>>,
}

impl RecallFs {
    async fn get(&self, fid: Fid) -> Result<Arc<Query>, ErrorCode> {
        self.fids
            .lock()
            .await
            .get(&fid)
            .cloned()
            .ok_or(ErrorCode::NotFound)
    }

    async fn check(&self, snapshot: &Arc<Snapshot>) -> Result<(), ErrorCode> {
        if snapshot.stores.is_empty() {
            return Ok(());
        }
        let root = self.root.clone();
        let snapshot = Arc::clone(snapshot);
        tokio::task::spawn_blocking(move || snapshot.check(&root))
            .await
            .map_err(|_| ErrorCode::Io)?
    }
}

#[async_trait]
impl FileServer for RecallFs {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        let mut fids = self.fids.lock().await;
        if fids.contains_key(&newfid) {
            return Err(ErrorCode::BadRequest);
        }
        if fids.len() >= 256 {
            return Err(ErrorCode::RateLimited);
        }
        let base = fids.get(&fid).ok_or(ErrorCode::NotFound)?;
        let name = match names {
            [] => base.name.clone(),
            [raw] if base.name.is_empty() => memory_recall_query(raw)
                .map_err(|_| ErrorCode::BadRequest)?
                .to_owned(),
            _ => return Err(ErrorCode::NotDirectory),
        };
        let query = Query {
            name,
            ..Query::default()
        };
        let qid = query.qid();
        fids.insert(newfid, Arc::new(query));
        Ok(qid)
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        if mode.is_write() {
            return Err(ErrorCode::NoAccess);
        }
        let query = self.get(fid).await?;
        if query.opened.initialized() {
            return Err(ErrorCode::BadRequest);
        }
        query
            .opened
            .get_or_try_init(|| async {
                if query.name.is_empty() {
                    return Ok(Arc::new(Snapshot::default()));
                }
                let (scope, root, name) =
                    (self.scope.clone(), self.root.clone(), query.name.clone());
                tokio::task::spawn_blocking(move || scope.search(&root, &name))
                    .await
                    .map_err(|_| ErrorCode::Io)?
                    .map(Arc::new)
            })
            .await?;
        Ok(query.qid())
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        let query = self.get(fid).await?;
        let snapshot = query.opened.get().ok_or(ErrorCode::BadRequest)?;
        self.check(snapshot).await?;
        let bytes = &snapshot.bytes;
        let start = offset.min(bytes.len() as u64) as usize;
        Ok(bytes[start..start.saturating_add(count as usize).min(bytes.len())].to_vec())
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        let query = self.get(fid).await?;
        let length = if let Some(snapshot) = query.opened.get() {
            self.check(snapshot).await?;
            snapshot.bytes.len() as u64
        } else {
            0
        };
        Ok(Stat {
            name: query.name.clone(),
            qid: query.qid(),
            length,
            executable: false,
            writable: false,
        })
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.discard(fid).await
    }

    async fn discard(&self, fid: Fid) -> Result<(), ErrorCode> {
        if fid == Fid::ROOT {
            return Err(ErrorCode::BadRequest);
        }
        self.fids
            .lock()
            .await
            .remove(&fid)
            .ok_or(ErrorCode::NotFound)?;
        Ok(())
    }

    async fn write(&self, _: Fid, _: Offset, _: &[u8]) -> Result<u32, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }

    async fn create(&self, _: Fid, _: Fid, _: &str, _: FileKind) -> Result<Qid, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }

    async fn remove(&self, _: Fid) -> Result<(), ErrorCode> {
        Err(ErrorCode::NoAccess)
    }
}
