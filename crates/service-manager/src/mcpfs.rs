//! On-demand MCP discovery. One instance belongs to one principal, package
//! revision, connection and grant. Do not copy it into another authority.
mod actor;
pub(crate) mod binding;
mod catalog;
mod invoke;
mod journal;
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
    connect_lock: Semaphore,
    generation: AtomicU32,
    session: watch::Sender<Option<Arc<Session>>>,
    snapshot: watch::Sender<Option<Arc<Tree>>>,
    port: Option<Arc<invoke::Port>>,
    journal: journal::Journal,
    actor: ActorFileServer,
    calls: bool,
}

impl McpFileServer {
    /// The caller pins the package and grant in the validity check. A new
    /// grant or principal requires a new instance and a new connection.
    pub fn new(
        config: McpServerConfig,
        sandbox: Sandbox,
        current: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Self {
        Self::configured(config, sandbox, current, None)
    }

    fn configured(
        config: McpServerConfig,
        sandbox: Sandbox,
        current: Arc<dyn Fn() -> bool + Send + Sync>,
        port: Option<Arc<invoke::Port>>,
    ) -> Self {
        let (snapshot, rx) = watch::channel(None);
        let (session, clients) = watch::channel(None);
        let calls = port.is_some();
        let journal = journal::Journal::default();
        let (actor, _) = ActorFileServer::spawn(
            actor::Discovery::new(rx, clients, port.clone(), journal.clone()),
            64,
        );
        Self {
            config,
            sandbox,
            current,
            revoked: AtomicBool::new(false),
            refresh: Semaphore::new(1),
            connect_lock: Semaphore::new(1),
            generation: AtomicU32::new(1),
            session,
            calls,
            snapshot,
            port,
            journal,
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

    async fn connect_session(&self) -> Result<Arc<Session>, ErrorCode> {
        let cached = self.session.borrow().clone();
        if let Some(session) = cached
            && session.connected.elapsed() < Duration::from_secs(60)
        {
            return Ok(session);
        }
        let _guard = self
            .connect_lock
            .acquire()
            .await
            .map_err(|_| ErrorCode::Io)?;
        let cached = self.session.borrow().clone();
        if let Some(session) = cached {
            if session.connected.elapsed() < Duration::from_secs(60) {
                return Ok(session);
            }
            self.invalidate().await;
        }
        let client = Arc::new(
            McpClient::connect(&self.config, &self.sandbox)
                .await
                .map_err(|_| ErrorCode::Io)?,
        );
        let session = Arc::new(Session {
            client,
            connected: Instant::now(),
        });
        if let Some(old) = self.session.send_replace(Some(session.clone())) {
            old.client.shutdown().await;
        }
        Ok(session)
    }

    async fn connect(&self) -> Result<Arc<McpClient>, ErrorCode> {
        Ok(self.connect_session().await?.client.clone())
    }

    /// Prepare a Host-validated, Host-`effect_id`-minted [`alan_agent_engine::runtime::mcp::McpEffect`]
    /// for a `codemode` `mcp_call` proposal through this server's canonical `mcpfs/invoke.rs` port.
    pub(crate) async fn prepare_proposal_effect(
        &self,
        tool: &str,
        schema_revision: &str,
        arguments: serde_json::Value,
    ) -> Result<
        Box<dyn alan_agent_engine::runtime::mcp::McpEffect>,
        alan_agent_engine::tools::McpProposalError,
    > {
        use alan_agent_engine::tools::McpProposalError;
        let server = self.config.server_id.clone();
        if let Err(code) = self.check().await {
            return Err(McpProposalError::ServerUnavailable {
                server,
                detail: format!("MCP grant is no longer active ({code})"),
            });
        }
        let Some(port) = self.port.as_ref() else {
            return Err(McpProposalError::ServerUnavailable {
                server,
                detail: "MCP mount is discovery-only (ReadOnly); governed call writes require ReadWrite binding".to_string(),
            });
        };
        let Some(owner) = port.owner_arc() else {
            return Err(McpProposalError::ServerUnavailable {
                server,
                detail: "Root Process MCP owner is not attached".to_string(),
            });
        };
        let session = self
            .connect_session()
            .await
            .map_err(|code| McpProposalError::Internal {
                server: server.clone(),
                tool: tool.to_string(),
                detail: format!("failed to connect MCP server session ({code})"),
            })?;
        port.prepare_effect(
            owner,
            &session,
            self.journal.clone(),
            tool,
            schema_revision,
            arguments,
        )
        .await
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
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
            .map_err(|_| ErrorCode::Io)?;
        let tree = Arc::new(Tree::new(catalog, version, self.calls).map_err(|_| ErrorCode::Io)?);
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
        if mode != OpenMode::Read && !self.calls {
            return Err(ErrorCode::NoAccess);
        }
        // Opening an already walked static entry confers no bytes. Only
        // resource opens perform an RPC, so those need a fresh catalog.
        self.check().await?;
        let current = self.snapshot.borrow().clone();
        let tree = match current {
            Some(tree) => tree,
            None => self.discover().await?.0,
        };
        // Keep the fid unopened until every fallible resource read succeeds.
        // Otherwise another handle filling the same cache cell can turn an
        // earlier failed open into a readable handle.
        let qid = self.actor.stat(fid).await?.qid;
        self.same(&tree)?;
        if mode != OpenMode::Read && tree.entries.get("call").is_none_or(|e| e.qid != qid) {
            return Err(ErrorCode::NoAccess);
        }
        if tree.needs_body(qid) {
            let (current, client) = self.discover().await?;
            self.same(&tree)?;
            current.load(qid, &client).await?;
            self.check().await?;
            self.same(&tree)?;
        }
        let opened = self.actor.open(fid, mode).await?;
        self.same(&tree)?;
        if opened != qid {
            return Err(ErrorCode::NotFound);
        }
        Ok(opened)
    }
    async fn read(&self, fid: Fid, offset: u64, count: u32) -> Result<Vec<u8>, ErrorCode> {
        // Verify grant on every chunk, but only re-discover the remote catalog
        // at offset 0 (or when no snapshot exists) so multi-chunk reads of
        // large resources do not multiply list RPCs per 4 KiB chunk.
        self.check().await?;
        let current = self.snapshot.borrow().clone();
        let tree = match current {
            Some(tree) => tree,
            None => self.discover().await?.0,
        };
        let read = self.actor.read(fid, offset, count);
        tokio::pin!(read);
        let bytes = loop {
            tokio::select! {
                bytes = &mut read => break bytes?,
                _ = tokio::time::sleep(Duration::from_secs(1)) => {
                    self.check().await?;
                    self.same(&tree)?;
                }
            }
        };
        if offset == 0 {
            self.discover().await?;
        }
        self.same(&tree)?;
        Ok(bytes)
    }
    async fn stat(&self, fid: Fid) -> Result<Stat, ErrorCode> {
        let (tree, _) = self.discover().await?;
        let stat = self.actor.stat(fid).await?;
        self.same(&tree)?;
        Ok(stat)
    }
    async fn discard(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.actor.discard(fid).await
    }
    async fn clunk(&self, fid: Fid) -> Result<(), ErrorCode> {
        self.actor.clunk(fid).await
    }
    async fn write(&self, fid: Fid, offset: u64, data: &[u8]) -> Result<u32, ErrorCode> {
        if !self.calls {
            return Err(ErrorCode::NoAccess);
        }
        self.check().await?;
        self.actor.write(fid, offset, data).await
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

pub(crate) fn server_config(
    lease: &crate::PackageReferenceLease,
    mcp_export: &crate::McpPackageExport,
    scratch: &std::path::Path,
    binding_allow_network: bool,
    secret_resolver: Option<&dyn alan_agent_engine::tools::ToolSecretResolver>,
) -> anyhow::Result<McpServerConfig> {
    use crate::McpTransportSpec;
    use alan_agent_engine::runtime::mcp::{
        McpHttpTransportConfig, McpStdioTransportConfig, McpTransportKind,
    };
    let scratch_dir = scratch.to_owned();
    let transport = match &mcp_export.transport {
        McpTransportSpec::Stdio {
            command,
            args,
            env,
            allow_network,
        } => {
            let resolved_creds = crate::service_credentials::resolve_service_credentials(
                &mcp_export.server_id,
                &mcp_export.required_secrets,
                mcp_export.required_adc.as_ref(),
                secret_resolver,
                &scratch_dir,
            )?;
            let mut merged_env = env.clone();
            merged_env.extend(resolved_creds.env_pairs);
            let effective_allow_network = *allow_network && binding_allow_network;
            McpTransportKind::Stdio(McpStdioTransportConfig {
                executable: lease.content_file_path(command)?,
                args: args.clone(),
                env: merged_env,
                cwd: scratch_dir.clone(),
                scratch_dir,
                allow_network: effective_allow_network,
                network_domains: if effective_allow_network {
                    mcp_export.network_domains.clone()
                } else {
                    Vec::new()
                },
            })
        }
        McpTransportSpec::StreamableHttp { url, headers } => {
            anyhow::ensure!(
                mcp_export.required_secrets.is_empty() && mcp_export.required_adc.is_none(),
                "MCP HTTP service `{}` does not support subprocess secret/ADC env injection",
                mcp_export.server_id
            );
            anyhow::ensure!(
                binding_allow_network
                    || crate::connection::provider_packages::is_loopback_base_url(url),
                "MCP HTTP service `{}` requires `allow_network = true` binding grant for non-loopback endpoint",
                mcp_export.server_id
            );
            McpTransportKind::StreamableHttp(McpHttpTransportConfig {
                url: url.clone(),
                headers: headers.clone(),
            })
        }
    };
    let server_config = McpServerConfig {
        server_id: mcp_export.server_id.clone(),
        description: mcp_export.description.clone(),
        transport,
        capability: mcp_export.capability,
        timeout: Duration::from_secs(mcp_export.timeout_secs.max(1) as u64),
    };
    Ok(server_config)
}
