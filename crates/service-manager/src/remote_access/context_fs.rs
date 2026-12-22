//! Lineage-local `/mnt/remote` provenance file server (ADR-0028 D8).
//!
//! Mounted read-only at `/mnt/remote` inside each Remote Entry Process's
//! namespace and inherited by its descendants through normal namespace rules.
//! Unrelated local Processes never see this mount.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, RwLock};

use alan_ap::{ErrorCode, Fid, FileKind, FileServer, Offset, OpenMode, Qid, Stat};
use async_trait::async_trait;
use tokio::sync::Mutex;

/// Snapshot of lineage-local remote provenance exposed under `/mnt/remote`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RemoteContextSnapshot {
    pub(crate) lease_id: String,
    pub(crate) peer_id: String,
    pub(crate) device_label: String,
    pub(crate) transport_path: String,
    pub(crate) lease_expires_at: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ContextNode {
    Root,
    LeaseId,
    PeerId,
    DeviceLabel,
    TransportPath,
    LeaseExpiresAt,
}

struct ContextFid {
    node: ContextNode,
    opened: bool,
}

/// Read-only `FileServer` backing `/mnt/remote` for one remote Process lineage.
pub(crate) struct RemoteContextFs {
    snapshot: RwLock<RemoteContextSnapshot>,
    fids: Mutex<HashMap<Fid, ContextFid>>,
}

impl RemoteContextFs {
    pub(crate) fn new(snapshot: RemoteContextSnapshot) -> Arc<Self> {
        Arc::new(Self {
            snapshot: RwLock::new(snapshot),
            fids: Mutex::new(HashMap::new()),
        })
    }

    /// Atomically refresh mutable provenance fields on lease reattachment.
    pub(crate) fn update(
        &self,
        device_label: String,
        transport_path: String,
        lease_expires_at: String,
    ) {
        let mut guard = self
            .snapshot
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.device_label = device_label;
        guard.transport_path = transport_path;
        guard.lease_expires_at = lease_expires_at;
    }

    fn bytes_for(&self, node: ContextNode) -> Vec<u8> {
        let guard = self
            .snapshot
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match node {
            ContextNode::Root => {
                b"lease_id\npeer_id\ndevice_label\ntransport_path\nlease_expires_at".to_vec()
            }
            ContextNode::LeaseId => format!("{}\n", guard.lease_id).into_bytes(),
            ContextNode::PeerId => format!("{}\n", guard.peer_id).into_bytes(),
            ContextNode::DeviceLabel => format!("{}\n", guard.device_label).into_bytes(),
            ContextNode::TransportPath => format!("{}\n", guard.transport_path).into_bytes(),
            ContextNode::LeaseExpiresAt => format!("{}\n", guard.lease_expires_at).into_bytes(),
        }
    }

    async fn node_of(&self, fid: Fid) -> Result<ContextNode, ErrorCode> {
        if fid == Fid::ROOT {
            return Ok(ContextNode::Root);
        }
        self.fids
            .lock()
            .await
            .get(&fid)
            .map(|state| state.node)
            .ok_or(ErrorCode::NotFound)
    }
}

fn child_node(node: ContextNode, name: &str) -> Result<ContextNode, ErrorCode> {
    match node {
        ContextNode::Root => match name {
            "lease_id" => Ok(ContextNode::LeaseId),
            "peer_id" => Ok(ContextNode::PeerId),
            "device_label" => Ok(ContextNode::DeviceLabel),
            "transport_path" => Ok(ContextNode::TransportPath),
            "lease_expires_at" => Ok(ContextNode::LeaseExpiresAt),
            _ => Err(ErrorCode::NotFound),
        },
        _ => Err(ErrorCode::NotDirectory),
    }
}

fn qid_for(node: ContextNode) -> Qid {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    node.hash(&mut hasher);
    Qid {
        kind: match node {
            ContextNode::Root => FileKind::Dir,
            _ => FileKind::File,
        },
        version: 0,
        path: hasher.finish(),
    }
}

#[async_trait]
impl FileServer for RemoteContextFs {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        let mut fids = self.fids.lock().await;
        if newfid == Fid::ROOT || fids.contains_key(&newfid) {
            return Err(ErrorCode::BadRequest);
        }
        let mut node = if fid == Fid::ROOT {
            ContextNode::Root
        } else {
            fids.get(&fid)
                .map(|state| state.node)
                .ok_or(ErrorCode::NotFound)?
        };
        for name in names {
            node = child_node(node, name)?;
        }
        let qid = qid_for(node);
        fids.insert(
            newfid,
            ContextFid {
                node,
                opened: false,
            },
        );
        Ok(qid)
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        if mode != OpenMode::Read {
            return Err(ErrorCode::NoAccess);
        }
        let node = if fid == Fid::ROOT {
            ContextNode::Root
        } else {
            let mut fids = self.fids.lock().await;
            let state = fids.get_mut(&fid).ok_or(ErrorCode::NotFound)?;
            if state.opened {
                return Err(ErrorCode::BadRequest);
            }
            state.opened = true;
            state.node
        };
        Ok(qid_for(node))
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        let node = if fid == Fid::ROOT {
            ContextNode::Root
        } else {
            let fids = self.fids.lock().await;
            let state = fids.get(&fid).ok_or(ErrorCode::NotFound)?;
            if !state.opened {
                return Err(ErrorCode::NoAccess);
            }
            state.node
        };
        let bytes = self.bytes_for(node);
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
        let length = self.bytes_for(node).len() as u64;
        Ok(Stat {
            name: String::new(),
            qid: qid_for(node),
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
        Err(ErrorCode::Unsupported)
    }

    async fn remove(&self, _fid: Fid) -> Result<(), ErrorCode> {
        Err(ErrorCode::Unsupported)
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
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
