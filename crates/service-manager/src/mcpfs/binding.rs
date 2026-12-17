//! A durable binding authorizes a factory, never a shared connection or catalog.
use super::{
    McpFileServer,
    invoke::{Owner, Port, Slot},
};
use crate::{
    LocalEntryService, McpPackageExport, PackageExportKind, PackageReferenceLease, PackageService,
    ProcessLaunchContext, RootPackageBinding, temporary_store::TemporaryStore,
};
use alan_agent_engine::tools::{Sandbox, SandboxSpec};
use alan_ap::InProcessTransport;
use alan_kernel::{Access, Namespace, Resolved};
use anyhow::{Result, ensure};
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct Bridge {
    binding: RootPackageBinding,
    service: Arc<PackageService>,
    lease: Arc<PackageReferenceLease>,
    export: McpPackageExport,
    endpoint: Option<InProcessTransport>,
    slot: Option<Slot>,
}

impl Bridge {
    fn current(&self) -> bool {
        let id = &self.binding.package_id;
        self.service.resolve(id).is_ok_and(|record| {
            record.revision == self.lease.record().revision
                && record.mcp_exports.contains(&self.export)
        }) && self.service.root_binding(id).ok().flatten().as_ref() == Some(&self.binding)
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
        self.endpoint = None;
    }

    fn fresh(&self) -> Result<InProcessTransport> {
        let scratch = TemporaryStore::new("mcp-discovery")?;
        let config = super::server_config(&self.lease, &self.export, scratch.path())?;
        let sandbox = Sandbox::from_spec(SandboxSpec::seed(scratch.path().to_owned()));
        let mut pinned = self.clone();
        pinned.discovery_only();
        let slot = self.slot.clone();
        let valid = Arc::new(move || {
            let _keep = &scratch;
            pinned.current() && slot.as_ref().is_none_or(Slot::bound)
        });
        let port = self.slot.clone().map(|owner| {
            Arc::new(Port {
                owner,
                package: self.binding.package_id.clone(),
                revision: self.lease.record().revision.clone(),
                grant: self.binding.updated_at.to_rfc3339(),
                connection: format!("{}:{}", self.lease.record().revision, self.export.server_id),
                server: config.server_id.clone(),
                capability: config.capability,
                timeout: config.timeout,
                current: valid.clone(),
            })
        });
        Ok(InProcessTransport::new(Arc::new(
            McpFileServer::configured(config, sandbox, valid, port),
        )))
    }

    pub(crate) fn mount(&mut self, namespace: &mut Namespace, path: &str) -> Result<()> {
        let transport = self.fresh()?;
        namespace.mount(path, transport.clone(), self.access());
        self.endpoint = Some(transport);
        Ok(())
    }
}

pub(crate) fn stage(
    service: &Arc<PackageService>,
    binding: &RootPackageBinding,
    system: &Namespace,
    login: &LocalEntryService,
    context: &mut ProcessLaunchContext,
) -> Result<()> {
    let lease = service.acquire(&binding.package_id)?;
    ensure!(
        binding.fileserver.is_none() && lease.record().export_kind == PackageExportKind::Mcp,
        "invalid mcp2fs binding"
    );
    let mut pending = Vec::new();
    for export in &lease.record().mcp_exports {
        let path = format!("/mnt/mcp/{}", export.server_id);
        ensure!(
            system.union_at(&path).is_empty() && !context.mcp_mounts.contains_key(&path),
            "duplicate MCP server mount"
        );
        let bridge = Bridge {
            binding: binding.clone(),
            service: service.clone(),
            lease: lease.clone(),
            export: export.clone(),
            endpoint: None,
            slot: (binding.mode == crate::RootBindingMode::Mcp2fsCalls).then(Slot::default),
        };
        ensure!(bridge.current(), "MCP authorization changed");
        let client = bridge.fresh()?;
        pending.push((path, bridge, client));
    }
    for (path, bridge, client) in pending {
        login.mount_service(&path, client, bridge.access());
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
        tx: handle.submission_tx.downgrade(),
    });
    for slot in context.mcp_mounts.values().filter_map(|b| b.slot.as_ref()) {
        *slot.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(owner.clone());
    }
}
