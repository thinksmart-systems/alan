//! Lease-scoped `/agent` view that records remotely touched agent targets and
//! cancels in-flight/queued work when the owning Remote Attachment Lease is
//! revoked or expires.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex as StdMutex};

use alan_agentfs::{AgentActorView, AgentRootFs, AgentRootView};
use alan_ap::{ErrorCode, Fid, FileKind, FileServer, Offset, OpenMode, Qid, Stat};
use async_trait::async_trait;
use tokio::sync::watch;

/// Wraps an [`AgentRootView`] for one Remote Attachment Lease so writes to any
/// `/agent/<target>/...` are recorded and immediately rejected once the lease
/// is revoked or expired.
pub(crate) struct LeaseTrackedAgentView {
    inner: Arc<AgentRootView>,
    touched_agents: Arc<StdMutex<BTreeSet<String>>>,
    revoked: watch::Receiver<bool>,
    fid_targets: StdMutex<HashMap<Fid, Option<String>>>,
}

impl LeaseTrackedAgentView {
    pub(crate) fn new(
        agent_root: &Arc<AgentRootFs>,
        touched_agents: Arc<StdMutex<BTreeSet<String>>>,
        revoked: watch::Receiver<bool>,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner: agent_root.actor_view(AgentActorView::Client),
            touched_agents,
            revoked,
            fid_targets: StdMutex::new(HashMap::new()),
        })
    }

    fn is_revoked(&self) -> bool {
        *self.revoked.borrow()
    }

    fn target_of(&self, fid: Fid) -> Option<String> {
        if fid == Fid::ROOT {
            return None;
        }
        self.fid_targets
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&fid)
            .cloned()
            .flatten()
    }
}

#[async_trait]
impl FileServer for LeaseTrackedAgentView {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        if self.is_revoked() {
            return Err(ErrorCode::NoAccess);
        }
        let qid = self.inner.walk(fid, newfid, names).await?;
        let base_target = self.target_of(fid);
        let resolved_target = match base_target {
            Some(existing) => Some(existing),
            None => names.first().cloned(),
        };
        self.fid_targets
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(newfid, resolved_target);
        Ok(qid)
    }

    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        if self.is_revoked() {
            return Err(ErrorCode::NoAccess);
        }
        self.inner.open(fid, mode).await
    }

    async fn read(&self, fid: Fid, offset: Offset, count: u32) -> Result<Vec<u8>, ErrorCode> {
        if self.is_revoked() {
            return Err(ErrorCode::NoAccess);
        }
        self.inner.read(fid, offset, count).await
    }

    async fn write(&self, fid: Fid, offset: Offset, data: &[u8]) -> Result<u32, ErrorCode> {
        if self.is_revoked() {
            return Err(ErrorCode::NoAccess);
        }
        if let Some(target) = self.target_of(fid) {
            self.touched_agents
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(target);
        }
        self.inner.write(fid, offset, data).await
    }

    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        if self.is_revoked() {
            return Err(ErrorCode::NoAccess);
        }
        self.inner.stat(fid).await
    }

    async fn create(
        &self,
        fid: Fid,
        newfid: Fid,
        name: &str,
        kind: FileKind,
    ) -> Result<Qid, ErrorCode> {
        if self.is_revoked() {
            return Err(ErrorCode::NoAccess);
        }
        let qid = self.inner.create(fid, newfid, name, kind).await?;
        let target = self.target_of(fid).or_else(|| Some(name.to_string()));
        self.fid_targets
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(newfid, target);
        Ok(qid)
    }

    async fn remove(&self, fid: Fid) -> Result<(), ErrorCode> {
        if self.is_revoked() {
            return Err(ErrorCode::NoAccess);
        }
        self.inner.remove(fid).await
    }

    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.fid_targets
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&fid);
        self.inner.clunk(fid).await
    }
}

/// Interrupt active turns and discard queued work on every `/agent/<target>`
/// that received writes from a revoked or expired remote lease.
pub(crate) async fn cancel_touched_agents(
    agent_root: Option<&Arc<AgentRootFs>>,
    targets: Vec<String>,
) {
    let Some(agent_root) = agent_root else {
        return;
    };
    if targets.is_empty() {
        return;
    }
    let client_view = agent_root.actor_view(AgentActorView::Client);
    for target in targets {
        for command in ["interrupt", "queue-v1 discard"] {
            let fid = Fid::fresh();
            let path = vec![target.clone(), "machine".to_string(), "ctl".to_string()];
            if client_view.walk(Fid::ROOT, fid, &path).await.is_err() {
                continue;
            }
            if client_view.open(fid, OpenMode::Write).await.is_ok() {
                let _ = client_view.write(fid, 0, command.as_bytes()).await;
            }
            let _ = client_view.clunk(fid).await;
        }
    }
}
