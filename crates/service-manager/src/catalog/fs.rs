//! Read-only `aP` [`FileServer`] implementation for `/mnt/catalog`.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use alan_ap::{ErrorCode, Fid, FileKind, FileServer, Offset, OpenMode, Qid, Stat};
use async_trait::async_trait;
use tokio::sync::Mutex;

use super::{
    CatalogFileserversDocument, CatalogPackagesDocument, CatalogReposDocument, CatalogService,
    CatalogServicesDocument, CatalogWorkstreamsDocument, SCHEMA_VERSION,
};

const ROOT_ENTRIES: &[&str] = &[
    "fileservers.json",
    "packages.json",
    "repos",
    "repos.json",
    "services.json",
    "summary.json",
    "workstreams.json",
];

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Node {
    Root,
    SummaryJson,
    PackagesJson,
    ReposJson,
    ReposDir,
    RepoEntry(String),
    FileserversJson,
    ServicesJson,
    WorkstreamsJson,
}

impl Node {
    fn is_dir(&self) -> bool {
        matches!(self, Self::Root | Self::ReposDir)
    }

    fn name(&self) -> &str {
        match self {
            Self::Root => "",
            Self::SummaryJson => "summary.json",
            Self::PackagesJson => "packages.json",
            Self::ReposJson => "repos.json",
            Self::ReposDir => "repos",
            Self::RepoEntry(id) => id.as_str(),
            Self::FileserversJson => "fileservers.json",
            Self::ServicesJson => "services.json",
            Self::WorkstreamsJson => "workstreams.json",
        }
    }
}

struct FidState {
    node: Node,
    opened: bool,
    read_buf: Vec<u8>,
}

pub(super) struct CatalogFs {
    service: Arc<CatalogService>,
    fids: Mutex<HashMap<Fid, FidState>>,
}

impl CatalogFs {
    pub(super) fn new(service: Arc<CatalogService>) -> Self {
        Self {
            service,
            fids: Mutex::new(HashMap::new()),
        }
    }

    async fn node_of(&self, fid: Fid) -> Result<Node, ErrorCode> {
        if fid == Fid::ROOT {
            return Ok(Node::Root);
        }
        self.fids
            .lock()
            .await
            .get(&fid)
            .map(|state| state.node.clone())
            .ok_or(ErrorCode::NotFound)
    }

    async fn walk_step(&self, current: &Node, name: &str) -> Result<Node, ErrorCode> {
        match current {
            Node::Root => match name {
                "summary.json" => Ok(Node::SummaryJson),
                "packages.json" => Ok(Node::PackagesJson),
                "repos.json" => Ok(Node::ReposJson),
                "repos" => Ok(Node::ReposDir),
                "fileservers.json" => Ok(Node::FileserversJson),
                "services.json" => Ok(Node::ServicesJson),
                "workstreams.json" => Ok(Node::WorkstreamsJson),
                _ => Err(ErrorCode::NotFound),
            },
            Node::ReposDir => {
                if self.service.repository(name).await.is_some() {
                    Ok(Node::RepoEntry(name.to_string()))
                } else {
                    Err(ErrorCode::NotFound)
                }
            }
            _ => Err(ErrorCode::NotDirectory),
        }
    }

    async fn render_bytes(&self, node: &Node) -> Result<Vec<u8>, ErrorCode> {
        match node {
            Node::Root => Ok(ROOT_ENTRIES.join("\n").into_bytes()),
            Node::ReposDir => {
                let (_, repos) = self.service.repositories().await;
                let listing = repos
                    .into_iter()
                    .map(|repo| repo.id)
                    .collect::<Vec<_>>()
                    .join("\n");
                Ok(listing.into_bytes())
            }
            Node::SummaryJson => {
                let summary = self.service.snapshot().await;
                encode_json_line(&summary)
            }
            Node::PackagesJson => {
                let packages = self.service.packages().await;
                encode_json_line(&CatalogPackagesDocument {
                    schema_version: SCHEMA_VERSION,
                    packages,
                })
            }
            Node::ReposJson => {
                let (workstation_read_root, repositories) = self.service.repositories().await;
                encode_json_line(&CatalogReposDocument {
                    schema_version: SCHEMA_VERSION,
                    workstation_read_root,
                    repositories,
                })
            }
            Node::RepoEntry(id) => {
                let entry = self
                    .service
                    .repository(id)
                    .await
                    .ok_or(ErrorCode::NotFound)?;
                encode_json_line(&entry)
            }
            Node::FileserversJson => {
                let fileservers = self.service.fileservers().await;
                encode_json_line(&CatalogFileserversDocument {
                    schema_version: SCHEMA_VERSION,
                    fileservers,
                })
            }
            Node::ServicesJson => {
                let (boot_units, installed_packages) = self.service.services().await;
                encode_json_line(&CatalogServicesDocument {
                    schema_version: SCHEMA_VERSION,
                    boot_units,
                    installed_packages,
                })
            }
            Node::WorkstreamsJson => {
                let workstreams = self.service.workstreams().await;
                encode_json_line(&CatalogWorkstreamsDocument {
                    schema_version: SCHEMA_VERSION,
                    workstreams,
                })
            }
        }
    }
}

#[async_trait]
impl FileServer for CatalogFs {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        let start = {
            let fids = self.fids.lock().await;
            if newfid == Fid::ROOT || fids.contains_key(&newfid) {
                return Err(ErrorCode::BadRequest);
            }
            if fid == Fid::ROOT {
                Node::Root
            } else {
                fids.get(&fid)
                    .map(|state| state.node.clone())
                    .ok_or(ErrorCode::NotFound)?
            }
        };

        let mut node = start;
        for name in names {
            node = self.walk_step(&node, name).await?;
        }
        let qid = qid(&node);
        let mut fids = self.fids.lock().await;
        if fids.contains_key(&newfid) {
            return Err(ErrorCode::BadRequest);
        }
        fids.insert(
            newfid,
            FidState {
                node,
                opened: false,
                read_buf: Vec::new(),
            },
        );
        Ok(qid)
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        if mode.is_write() {
            return Err(ErrorCode::NoAccess);
        }
        let node = self.node_of(fid).await?;
        let read_buf = self.render_bytes(&node).await?;
        if fid != Fid::ROOT {
            let mut fids = self.fids.lock().await;
            let state = fids.get_mut(&fid).ok_or(ErrorCode::NotFound)?;
            if state.opened {
                return Err(ErrorCode::BadRequest);
            }
            state.opened = true;
            state.read_buf = read_buf;
        }
        Ok(qid(&node))
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        let root_bytes = if fid == Fid::ROOT {
            Some(self.render_bytes(&Node::Root).await?)
        } else {
            None
        };
        let fids = self.fids.lock().await;
        let bytes = if let Some(bytes) = &root_bytes {
            bytes.as_slice()
        } else {
            let state = fids.get(&fid).ok_or(ErrorCode::NotFound)?;
            if !state.opened {
                return Err(ErrorCode::NoAccess);
            }
            state.read_buf.as_slice()
        };
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(bytes.len());
        let end = start.saturating_add(count as usize).min(bytes.len());
        Ok(bytes[start..end].to_vec())
    }

    async fn write(&self, _fid: Fid, _offset: Offset, _data: &[u8]) -> Result<u32, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        let node = self.node_of(fid).await?;
        let snapshot_len = self
            .fids
            .lock()
            .await
            .get(&fid)
            .filter(|state| state.opened)
            .map(|state| state.read_buf.len());
        let length = match snapshot_len {
            Some(len) => len,
            None => self.render_bytes(&node).await?.len(),
        } as u64;
        Ok(Stat {
            name: node.name().to_string(),
            qid: qid(&node),
            length,
            executable: false,
            writable: false,
        })
    }

    async fn create(
        &self,
        _fid: Fid,
        _newfid: Fid,
        _name: &str,
        _kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }

    async fn remove(&self, _fid: Fid) -> Result<(), ErrorCode> {
        Err(ErrorCode::NoAccess)
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.discard(fid).await
    }

    async fn discard(&self, fid: Fid) -> Result<(), ErrorCode> {
        if fid == Fid::ROOT {
            return Ok(());
        }
        self.fids
            .lock()
            .await
            .remove(&fid)
            .ok_or(ErrorCode::NotFound)?;
        Ok(())
    }
}

fn encode_json_line<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, ErrorCode> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(|_| ErrorCode::Io)?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn qid(node: &Node) -> Qid {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    node.hash(&mut hasher);
    Qid {
        kind: if node.is_dir() {
            FileKind::Dir
        } else {
            FileKind::File
        },
        version: 0,
        path: hasher.finish(),
    }
}
