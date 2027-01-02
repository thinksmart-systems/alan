//! A durable binding authorizes a factory, never a shared connection or catalog.
use super::{
    McpFileServer,
    invoke::{Owner, Port, Slot},
};
use crate::{
    FileserverMountAccess, LocalEntryService, McpPackageExport, PackageReferenceLease,
    PackageService, ProcessLaunchContext, RootBindingMode, RootPackageBinding,
    temporary_store::TemporaryStore,
};
use alan_agent_engine::runtime::mcp::McpEffect;
use alan_agent_engine::tools::{
    CodemodeMcpPolicyGate, CodemodeMcpProposalPort, CodemodeMcpReadOnlyPort, McpProposalError,
    Sandbox, SandboxSpec, ToolProcessRunner, ToolSecretResolver,
};
use alan_ap::InProcessTransport;
use alan_kernel::{Access, Namespace, Resolved};
use anyhow::{Context, Result, ensure};
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct Bridge {
    binding: Option<RootPackageBinding>,
    package_id: String,
    service: Arc<PackageService>,
    lease: Arc<PackageReferenceLease>,
    export: McpPackageExport,
    allow_network: bool,
    secret_resolver: Option<Arc<dyn ToolSecretResolver>>,
    server: Option<Arc<McpFileServer>>,
    endpoint: Option<InProcessTransport>,
    slot: Option<Slot>,
}

impl Bridge {
    fn current(&self) -> bool {
        let id = &self.package_id;
        let rev_ok = self.service.resolve(id).is_ok_and(|record| {
            record.revision == self.lease.record().revision
                && record
                    .facets
                    .mcp_services()
                    .any(|svc| svc.as_mcp_export().as_ref() == Some(&self.export))
        });
        if !rev_ok {
            return false;
        }
        match &self.binding {
            Some(binding) => self.service.root_binding(id).ok().flatten().as_ref() == Some(binding),
            None => true,
        }
    }

    pub(crate) fn owns(&self, mount: &Resolved) -> bool {
        (mount.access == Access::ReadOnly || self.slot.is_some())
            && self
                .endpoint
                .as_ref()
                .is_some_and(|tree| mount.is_backed_by(tree))
            && self.current()
    }

    fn access(&self) -> Access {
        if self.slot.is_some() {
            Access::ReadWrite
        } else {
            Access::ReadOnly
        }
    }

    pub(crate) fn discovery_only(&mut self) {
        self.slot = None;
        self.server = None;
        self.endpoint = None;
    }

    fn fresh(&self) -> Result<(Arc<McpFileServer>, InProcessTransport)> {
        let scratch = TemporaryStore::new("mcp-discovery")?;
        let config = super::server_config(
            &self.lease,
            &self.export,
            scratch.path(),
            self.allow_network,
            self.secret_resolver.as_deref(),
        )?;
        let sandbox = Sandbox::from_spec(SandboxSpec::seed(scratch.path().to_owned()));
        let mut pinned = self.clone();
        pinned.discovery_only();
        let slot = self.slot.clone();
        let valid = Arc::new(move || {
            let _keep = &scratch;
            pinned.current() && slot.as_ref().is_none_or(Slot::bound)
        });
        let grant_ts = self
            .binding
            .as_ref()
            .map(|b| b.updated_at.to_rfc3339())
            .unwrap_or_else(|| self.lease.record().updated_at.to_rfc3339());
        let port = self.slot.clone().map(|owner| {
            Arc::new(Port {
                owner,
                package: self.package_id.clone(),
                revision: self.lease.record().revision.clone(),
                grant: grant_ts,
                connection: format!("{}:{}", self.lease.record().revision, self.export.server_id),
                server: config.server_id.clone(),
                capability: config.capability,
                timeout: config.timeout,
                current: valid.clone(),
            })
        });
        let server = Arc::new(McpFileServer::configured(config, sandbox, valid, port));
        let transport = InProcessTransport::new(server.clone());
        Ok((server, transport))
    }

    pub(crate) fn mount(&mut self, namespace: &mut Namespace, path: &str) -> Result<()> {
        let (server, transport) = self.fresh()?;
        namespace.mount(path, transport.clone(), self.access());
        self.server = Some(server);
        self.endpoint = Some(transport);
        Ok(())
    }
}

/// Mounts all `protocol = "mcp"` services in `binding.package_id` exclusively through `mcp2fs`
/// at `/mnt/mcp/<id>/` (`ReadOnly` for discovery, `ReadWrite` for policy/HITE-governed `call`).
pub(crate) fn stage(
    service: &Arc<PackageService>,
    binding: &RootPackageBinding,
    system: &Namespace,
    login: &LocalEntryService,
    context: &mut ProcessLaunchContext,
) -> Result<()> {
    let lease = service.acquire(&binding.package_id)?;
    ensure!(
        binding.mode == RootBindingMode::Active && lease.record().facets.has_mcp_services(),
        "invalid mcp2fs binding for `{}`",
        binding.package_id
    );
    let allow_calls = binding.access == FileserverMountAccess::ReadWrite;
    let durable_binding = service
        .root_binding(&binding.package_id)
        .ok()
        .flatten()
        .filter(|stored| stored == binding);
    let mut pending = Vec::new();
    for svc in lease.record().facets.mcp_services() {
        let export = svc
            .as_mcp_export()
            .with_context(|| format!("invalid mcp service `{}`", svc.id))?;
        let path = format!("/mnt/mcp/{}", export.server_id);
        ensure!(
            system.union_at(&path).is_empty() && !context.mcp_mounts.contains_key(&path),
            "duplicate MCP server mount `{path}`"
        );
        let mut bridge = Bridge {
            binding: durable_binding.clone(),
            package_id: binding.package_id.clone(),
            service: service.clone(),
            lease: lease.clone(),
            export,
            allow_network: svc.allow_network && binding.allow_network,
            secret_resolver: context.tool_secret_resolver.clone(),
            server: None,
            endpoint: None,
            slot: allow_calls.then(Slot::default),
        };
        ensure!(bridge.current(), "MCP authorization changed");
        let (server, client) = bridge.fresh()?;
        bridge.server = Some(server);
        pending.push((path, bridge, client));
    }
    for (path, bridge, client) in pending {
        login.mount_service(&path, client, bridge.access());
        context.mcp_mounts.insert(path, bridge);
    }
    Ok(())
}

/// Mounts all `protocol = "mcp"` services in `lease` read-only at `/mnt/mcp/<id>/` on a single
/// Process launch context (zero startup prompt tool registration).
pub(crate) fn mount_readonly_on_context(
    service: &Arc<PackageService>,
    lease: &Arc<PackageReferenceLease>,
    context: &mut ProcessLaunchContext,
    allow_network: bool,
) -> Result<()> {
    let package_id = &lease.record().id;
    for svc in lease.record().facets.mcp_services() {
        let export = svc
            .as_mcp_export()
            .with_context(|| format!("invalid mcp service `{}`", svc.id))?;
        let path = format!("/mnt/mcp/{}", export.server_id);
        ensure!(
            context.namespace.union_at(&path).is_empty() && !context.mcp_mounts.contains_key(&path),
            "duplicate MCP server mount `{path}`"
        );
        let mut bridge = Bridge {
            binding: None,
            package_id: package_id.clone(),
            service: service.clone(),
            lease: lease.clone(),
            export,
            allow_network: svc.allow_network && allow_network,
            secret_resolver: context.tool_secret_resolver.clone(),
            server: None,
            endpoint: None,
            slot: None,
        };
        bridge.mount(&mut context.namespace, &path)?;
        context.mcp_mounts.insert(path, bridge);
    }
    Ok(())
}

pub(crate) fn delegated(
    context: &mut ProcessLaunchContext,
    source: &Namespace,
    allowed: &[String],
) -> Result<Namespace> {
    let mut namespace = source.clone();
    context.mcp_mounts.retain(|path, _| allowed.contains(path));
    for (path, bridge) in &mut context.mcp_mounts {
        bridge.discovery_only();
        namespace.unmount(path);
        bridge.mount(&mut namespace, path)?;
    }
    context.namespace = namespace.clone();
    Ok(namespace)
}

pub(crate) fn attach(
    context: &ProcessLaunchContext,
    process: &alan_agent_engine::AgentProcessConfig,
    inbox: alan_agent_engine::runtime::mcp::McpInbox,
    handle: &alan_agent_engine::runtime::RuntimeHandle,
) {
    attach_sender(context, process, inbox, handle.submission_tx.downgrade());
}

#[cfg(test)]
pub(crate) fn attach_tx_for_test(
    context: &ProcessLaunchContext,
    process: &alan_agent_engine::AgentProcessConfig,
    inbox: alan_agent_engine::runtime::mcp::McpInbox,
    tx: &tokio::sync::mpsc::Sender<alan_agent_engine::Submission>,
) {
    attach_sender(context, process, inbox, tx.downgrade());
}

fn attach_sender(
    context: &ProcessLaunchContext,
    process: &alan_agent_engine::AgentProcessConfig,
    inbox: alan_agent_engine::runtime::mcp::McpInbox,
    tx: tokio::sync::mpsc::WeakSender<alan_agent_engine::Submission>,
) {
    let Some(stores) = process.store_bindings.as_ref() else {
        return;
    };
    let Some(project) = process.project_startup_context.as_ref() else {
        return;
    };
    let owner = Arc::new(Owner {
        store: project.store.clone(),
        metadata: stores.metadata.clone(),
        inbox,
        tx,
    });
    for slot in context.mcp_mounts.values().filter_map(|b| b.slot.as_ref()) {
        *slot.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(owner.clone());
    }
}

struct McpfsProposalPort {
    servers: BTreeMap<String, Arc<McpFileServer>>,
}

#[async_trait::async_trait]
impl CodemodeMcpProposalPort for McpfsProposalPort {
    async fn prepare_effect(
        &self,
        server: &str,
        tool: &str,
        schema_revision: &str,
        arguments: serde_json::Value,
    ) -> Result<Box<dyn McpEffect>, McpProposalError> {
        let Some(mcp_server) = self.servers.get(server) else {
            return Err(McpProposalError::ServerUnavailable {
                server: server.to_string(),
                detail: format!("`/mnt/mcp/{server}` is not mounted in this Process namespace"),
            });
        };
        mcp_server
            .prepare_proposal_effect(tool, schema_revision, arguments)
            .await
    }
}

/// Build the Process-scoped [`CodemodeMcpProposalPort`] over the calling Process's live
/// mounted `mcp2fs` servers.
pub(crate) fn proposal_port(mounts: &BTreeMap<String, Bridge>) -> Arc<dyn CodemodeMcpProposalPort> {
    Arc::new(McpfsProposalPort {
        servers: mounted_servers(mounts),
    })
}

/// Build the Process-scoped [`CodemodeMcpReadOnlyPort`] over the calling Process's live
/// mounted `mcp2fs` servers and active policy gate.
pub(crate) fn read_only_port(
    mounts: &BTreeMap<String, Bridge>,
    policy: Arc<dyn CodemodeMcpPolicyGate>,
) -> Arc<dyn CodemodeMcpReadOnlyPort> {
    Arc::new(super::readonly::McpfsReadOnlyPort {
        servers: mounted_servers(mounts),
        policy,
    })
}

/// Register the Process-scoped [`CodemodeMcpReadOnlyPort`] on `tool_runner` for `pid`.
pub(crate) fn bind_read_only_port(
    tool_runner: &ToolProcessRunner,
    pid: u64,
    mounts: &BTreeMap<String, Bridge>,
) {
    let port = read_only_port(mounts, tool_runner.codemode_mcp_policy_gate(pid));
    tool_runner.register_process_codemode_mcp_read_only_port(pid, port);
}

fn mounted_servers(mounts: &BTreeMap<String, Bridge>) -> BTreeMap<String, Arc<McpFileServer>> {
    let mut servers = BTreeMap::new();
    for bridge in mounts.values() {
        if let Some(server) = bridge.server.as_ref() {
            servers.insert(bridge.export.server_id.clone(), server.clone());
        }
    }
    servers
}
