//! Host-only effect adapter. A discovery handle carries no dispatch rights.
use super::{
    effects::{self, Admission, Authority, Call, Outcome},
    journal::Journal,
};
use alan_agent_engine::runtime::mcp::{McpClient, McpEffect, McpInbox, canonical_mcp_tool_name};
use alan_agent_engine::{Submission, tools::ToolCapability};
use alan_ap::ErrorCode;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::sync::mpsc::WeakSender;

/// Replaced on Root startup. Hold only a weak reference in pending calls.
pub(super) struct Owner {
    pub tx: WeakSender<Submission>,
    pub inbox: McpInbox,
    pub store: alan_agent_engine::ProjectWorkstreamStoreRef,
    pub metadata: PathBuf,
}

#[derive(Clone, Default)]
pub(super) struct Slot(pub Arc<Mutex<Option<Arc<Owner>>>>);

impl Slot {
    pub fn bound(&self) -> bool {
        let owner = self.0.lock().expect("MCP Root slot poisoned").clone();
        let Some(owner) = owner else {
            return true;
        };
        let store = &owner.store;
        alan_agent_engine::load_project_binding(&store.projects_root, &store.project_key)
            .ok()
            .flatten()
            .is_some_and(|binding| {
                binding.version == alan_agent_engine::runtime::PROJECT_BINDING_VERSION
                    && binding.grant_ref == store.grant_ref
            })
    }
}

pub(super) struct Port {
    pub owner: Slot,
    pub package: String,
    pub revision: String,
    pub grant: String,
    pub connection: String,
    pub server: String,
    pub capability: ToolCapability,
    pub timeout: Duration,
    pub current: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl Port {
    pub fn owner(&self) -> Result<Weak<Owner>, ErrorCode> {
        let slot = self.owner.0.lock().expect("MCP Root slot poisoned");
        slot.as_ref().map(Arc::downgrade).ok_or(ErrorCode::NoAccess)
    }
    pub fn submit(
        self: &Arc<Self>,
        pinned: Weak<Owner>,
        bytes: &[u8],
        session: &Arc<super::Session>,
        journal: Journal,
    ) -> Result<(), ErrorCode> {
        let call = Call::decode(bytes).map_err(|_| ErrorCode::BadRequest)?;
        let owner = self
            .owner
            .0
            .lock()
            .expect("MCP Root slot poisoned")
            .clone()
            .ok_or(ErrorCode::NoAccess)?;
        if !pinned.ptr_eq(&Arc::downgrade(&owner)) {
            return Err(ErrorCode::NoAccess);
        }
        let tx = owner.tx.upgrade().ok_or(ErrorCode::NoAccess)?;
        owner
            .inbox
            .submit(
                &tx,
                Box::new(Operation {
                    owner: Arc::downgrade(&owner),
                    port: Arc::downgrade(self),
                    server: self.server.clone(),
                    capability: self.capability,
                    call: Arc::new(call),
                    client: session.client.clone(),
                    session: Arc::downgrade(session),
                    journal,
                    status: Some("not_dispatched"),
                }),
            )
            .map_err(|_| ErrorCode::RateLimited)
    }
}

struct Operation {
    owner: Weak<Owner>,
    port: Weak<Port>,
    server: String,
    capability: ToolCapability,
    call: Arc<Call>,
    client: Arc<McpClient>,
    session: Weak<super::Session>,
    journal: Journal,
    status: Option<&'static str>,
}

impl Drop for Operation {
    fn drop(&mut self) {
        if let Some(status) = self.status {
            self.journal.publish(self.call.effect_id, status, None);
        }
    }
}

impl Operation {
    async fn current(&self) -> Result<(Arc<Port>, Arc<Owner>)> {
        let port = self.port.upgrade().context("MCP unmounted")?;
        let owner = self.owner.upgrade().context("Root unavailable")?;
        let check = port.current.clone();
        ensure!(
            tokio::task::spawn_blocking(move || check()).await?
                && self.session.upgrade().is_some()
                && owner.tx.upgrade().is_some_and(|s| !s.is_closed())
                && port
                    .owner
                    .0
                    .lock()
                    .expect("MCP Root slot poisoned")
                    .as_ref()
                    .is_some_and(|o| Arc::ptr_eq(o, &owner)),
            "MCP grant changed"
        );
        Ok((port, owner))
    }

    async fn check(&self) -> Result<()> {
        let (port, _) = self.current().await?;
        let expected = canonical_mcp_tool_name(&self.server, &self.call.tool)?;
        let tools = tokio::time::timeout(port.timeout, self.client.list_tools()).await??;
        let mut matching = tools.into_iter().filter(|tool| {
            canonical_mcp_tool_name(&self.server, &tool.name).is_ok_and(|name| name == expected)
        });
        let tool = matching.next().context("MCP tool unavailable")?;
        ensure!(matching.next().is_none(), "ambiguous MCP policy identity");
        let call = self.call.clone();
        tokio::task::spawn_blocking(move || {
            tool.validate_invocation(&call.tool, &call.schema_revision, &call.arguments)
        })
        .await??;
        self.current().await?;
        Ok(())
    }
}

#[async_trait::async_trait]
impl McpEffect for Operation {
    fn server(&self) -> &str {
        &self.server
    }
    fn tool(&self) -> &str {
        &self.call.tool
    }
    fn arguments(&self) -> &Value {
        &self.call.arguments
    }
    fn capability(&self) -> ToolCapability {
        self.capability
    }

    async fn validate(&self) -> Result<()> {
        self.check()
            .await
            .map_err(|_| anyhow::anyhow!("MCP operation no longer available"))
    }

    async fn dispatch(mut self: Box<Self>) -> Result<bool> {
        self.validate().await?;
        let (port, owner) = self.current().await?;
        let call = self.call.clone();
        let admission = tokio::task::spawn_blocking(move || {
            effects::reserve(
                &owner.metadata,
                &Authority {
                    principal: &owner.store.project_key,
                    server: &port.server,
                    package: &port.package,
                    revision: &port.revision,
                    grant: &port.grant,
                    connection: &port.connection,
                },
                &call,
            )
        })
        .await??;
        let (receipt, data) = match admission {
            Admission::Existing(receipt) => (receipt, None),
            Admission::Dispatch(right) => {
                self.status = Some("unknown");
                self.current().await?;
                let output = self
                    .client
                    .call_tool(&self.call.tool, self.call.arguments.clone())
                    .await?;
                let failed = output.is_error;
                let receipt = tokio::task::spawn_blocking(move || right.finish(failed)).await??;
                self.current().await?;
                (receipt, Some(serde_json::to_value(output)?))
            }
        };
        let status = match receipt.outcome {
            Outcome::Succeeded => "succeeded",
            Outcome::RemoteError => "remote_error",
            Outcome::Unknown => "unknown",
        };
        self.journal.publish(receipt.effect_id, status, data);
        self.status = None;
        ensure!(receipt.outcome != Outcome::Unknown, "MCP outcome unknown");
        Ok(receipt.outcome == Outcome::Succeeded)
    }
}
