//! On-demand MCP discovery. One instance belongs to one principal, package
//! revision, connection and grant. Do not copy it into another authority.
mod actor;
mod catalog;
mod tree;

use alan_agent_engine::{
    runtime::mcp::{McpClient, McpServerConfig},
    tools::Sandbox,
};
use alan_ap::{ActorFileServer, ErrorCode, Fid, FileKind, FileServer, OpenMode, Qid, Stat};
use catalog::Catalog;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, Ordering},
};
use std::time::{Duration, Instant};
use tokio::sync::{Semaphore, watch};
use tree::Tree;

struct Session {
    client: Arc<McpClient>,
    connected: Instant,
}

pub struct McpFileServer {
    config: McpServerConfig,
    sandbox: Sandbox,
    current: Arc<dyn Fn() -> bool + Send + Sync>,
    revoked: AtomicBool,
    refresh: Semaphore,
    generation: AtomicU32,
    session: watch::Sender<Option<Arc<Session>>>,
    snapshot: watch::Sender<Option<Arc<Tree>>>,
    actor: ActorFileServer,
}

impl McpFileServer {
    /// The caller pins the package and grant in the validity check. A new
    /// grant or principal requires a new instance and a new connection.
    pub fn new(
        config: McpServerConfig,
        sandbox: Sandbox,
        current: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Self {
        let (snapshot, rx) = watch::channel(None);
        let (actor, _) = ActorFileServer::spawn(actor::Discovery::new(rx), 64);
        Self {
            config,
            sandbox,
            current,
            revoked: AtomicBool::new(false),
            refresh: Semaphore::new(1),
            generation: AtomicU32::new(1),
            session: watch::channel(None).0,
            snapshot,
            actor,
        }
    }

    async fn invalidate(&self) {
        self.snapshot.send_replace(None);
        if let Some(session) = self.session.send_replace(None) {
            session.client.shutdown().await;
        }
    }

    async fn check(&self) -> Result<(), ErrorCode> {
        if self.revoked.load(Ordering::Acquire) {
            return Err(ErrorCode::NoAccess);
        }
        let current = self.current.clone();
        if !tokio::task::spawn_blocking(move || current())
            .await
            .unwrap_or(false)
        {
            self.revoked.store(true, Ordering::Release);
            self.invalidate().await;
            return Err(ErrorCode::NoAccess);
        }
        Ok(())
    }

    async fn connect(&self) -> Result<Arc<McpClient>, ErrorCode> {
        let cached = self.session.borrow().clone();
        if let Some(session) = cached {
            if session.connected.elapsed() < Duration::from_secs(60) {
                return Ok(session.client.clone());
            }
            self.invalidate().await;
        }
        let client = Arc::new(
            McpClient::connect(&self.config, &self.sandbox)
                .await
                .map_err(|_| ErrorCode::Io)?,
        );
        self.session.send_replace(Some(Arc::new(Session {
            client: client.clone(),
            connected: Instant::now(),
        })));
        Ok(client)
    }

    // Only one discovery in flight, so an older response cannot replace a
    // newer view. The actor never waits for the server or holds a lock on I/O.
    async fn discover(&self) -> Result<(Arc<Tree>, Arc<McpClient>), ErrorCode> {
        let _slot = self.refresh.acquire().await.map_err(|_| ErrorCode::Io)?;
        self.check().await?;
        let client = self.connect().await?;
        let result = tokio::time::timeout(self.config.timeout, Catalog::discover(&client)).await;
        self.check().await?;
        let Ok(Ok(catalog)) = result else {
            self.invalidate().await;
            return Err(ErrorCode::Io);
        };
        if let Some(tree) = self.snapshot.borrow().clone()
            && tree.catalog == catalog
        {
            return Ok((tree, client));
        }
        self.snapshot.send_replace(None);
        let version = self
            .generation
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
            .map_err(|_| ErrorCode::Io)?;
        let tree = Arc::new(Tree::new(catalog, version).map_err(|_| ErrorCode::Io)?);
        self.snapshot.send_replace(Some(tree.clone()));
        Ok((tree, client))
    }

    fn same(&self, tree: &Arc<Tree>) -> Result<(), ErrorCode> {
        if self.revoked.load(Ordering::Acquire)
            || !self
                .snapshot
                .borrow()
                .as_ref()
                .is_some_and(|latest| Arc::ptr_eq(latest, tree))
        {
            return Err(ErrorCode::NotFound);
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl FileServer for McpFileServer {
    async fn walk(&self, fid: Fid, newfid: Fid, names: &[String]) -> Result<Qid, ErrorCode> {
        let (tree, _) = self.discover().await?;
        let qid = self.actor.walk(fid, newfid, names).await?;
        if let Err(e) = self.same(&tree) {
            let _ = self.actor.clunk(newfid).await;
            return Err(e);
        }
        Ok(qid)
    }
    async fn open(&self, fid: Fid, mode: OpenMode) -> Result<Qid, ErrorCode> {
        if mode != OpenMode::Read {
            return Err(ErrorCode::NoAccess);
        }
        let (tree, client) = self.discover().await?;
        let qid = self.actor.open(fid, mode).await?;
        tree.load(qid, &client).await?;
        self.check().await?;
        self.same(&tree)?;
        Ok(qid)
    }
    async fn read(&self, fid: Fid, offset: u64, count: u32) -> Result<Vec<u8>, ErrorCode> {
        let (tree, _) = self.discover().await?;
        let bytes = self.actor.read(fid, offset, count).await?;
        self.same(&tree)?;
        Ok(bytes)
    }
    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        let (tree, _) = self.discover().await?;
        let stat = self.actor.stat(fid).await?;
        self.same(&tree)?;
        Ok(stat)
    }
    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.actor.clunk(fid).await
    }
    async fn write(&self, _: Fid, _: u64, _: &[u8]) -> Result<u32, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }
    async fn create(&self, _: Fid, _: Fid, _: &str, _: FileKind) -> Result<Qid, ErrorCode> {
        Err(ErrorCode::NoAccess)
    }
    async fn remove(&self, _: Fid) -> Result<(), ErrorCode> {
        Err(ErrorCode::NoAccess)
    }
}
#[cfg(test)]
mod tests;
