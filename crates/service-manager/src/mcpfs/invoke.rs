//! Host-only effect adapter and durable replay barrier. A discovery handle
//! carries no dispatch rights. Only an already authorized operation may
//! reserve immediately before remote I/O.
use super::journal::Journal;
use alan_agent_engine::runtime::mcp::{McpClient, McpEffect, McpInbox, canonical_mcp_tool_name};
use alan_agent_engine::tools::McpProposalError;
use alan_agent_engine::{Submission, tools::ToolCapability};
use alan_ap::ErrorCode;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tempfile::NamedTempFile;
use tokio::sync::mpsc::WeakSender;
use uuid::Uuid;

pub(super) const MAX_CALL_BYTES: usize = 64 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    version: u8,
    effect_id: Uuid,
    tool: String,
    schema_revision: String,
    arguments: Value,
}

impl Call {
    fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= MAX_CALL_BYTES, "MCP call exceeds limit");
        let mut call: Self =
            serde_json::from_slice(bytes).map_err(|_| anyhow::anyhow!("invalid MCP call"))?;
        call.arguments.sort_all_objects();
        call.validate()?;
        Ok(call)
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.version == 1
                && !self.effect_id.is_nil()
                && self.arguments.is_object()
                && !self.tool.trim().is_empty()
                && self.tool.len() <= 1024
                && !self.tool.chars().any(char::is_control)
                && self.schema_revision.len() == 64
                && self
                    .schema_revision
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                && serde_json::to_vec(self)?.len() <= MAX_CALL_BYTES,
            "invalid MCP call"
        );
        Ok(())
    }
}

#[derive(Serialize)]
struct Authority<'a> {
    principal: &'a str,
    server: &'a str,
    package: &'a str,
    revision: &'a str,
    grant: &'a str,
    connection: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Unknown,
    Succeeded,
    RemoteError,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    effect_id: Uuid,
    outcome: Outcome,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u8,
    fingerprint: String,
    receipt: Receipt,
}

fn stage_record(path: &Path, record: &Record) -> Result<NamedTempFile> {
    let mut temp = NamedTempFile::new_in(path.parent().context("missing effects store")?)?;
    temp.write_all(&serde_json::to_vec(record)?)?;
    temp.as_file().sync_all()?;
    Ok(temp)
}

fn read_existing_receipt(path: &Path, expected: &Record) -> Result<Receipt> {
    let info = fs::symlink_metadata(path)?;
    ensure!(info.is_file() && info.len() <= 1024, "invalid MCP receipt");
    let mut opts = File::options();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let mut bytes = Vec::new();
    opts.open(path)?.take(1025).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 1024, "invalid MCP receipt");
    let record: Record =
        serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("invalid MCP receipt"))?;
    ensure!(
        record.version == expected.version
            && record.receipt.effect_id == expected.receipt.effect_id
            && record.fingerprint == expected.fingerprint,
        "MCP effect identity conflict"
    );
    Ok(record.receipt)
}

fn reserve_effect(
    metadata: &Path,
    authority: &Authority<'_>,
    call: &Call,
) -> Result<(Receipt, Option<(PathBuf, Record)>)> {
    call.validate()?;
    ensure!(
        [
            authority.principal,
            authority.server,
            authority.package,
            authority.revision,
            authority.grant,
            authority.connection,
        ]
        .iter()
        .all(|s| !s.trim().is_empty()),
        "incomplete MCP authority"
    );
    ensure!(
        fs::symlink_metadata(metadata)?.is_dir(),
        "missing Host metadata directory"
    );
    let dir = metadata.join("mcp-effects");
    match fs::create_dir(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    ensure!(
        fs::symlink_metadata(&dir)?.is_dir(),
        "invalid MCP effects directory"
    );
    File::open(metadata)?.sync_all()?;
    let path = dir.join(format!("{}.json", call.effect_id));
    let mut identity = serde_json::to_value((authority, call))?;
    identity.sort_all_objects();
    let record = Record {
        version: 1,
        fingerprint: hex::encode(Sha256::digest(serde_json::to_vec(&identity)?)),
        receipt: Receipt {
            effect_id: call.effect_id,
            outcome: Outcome::Unknown,
        },
    };
    let receipt = record.receipt;
    match stage_record(&path, &record)?.persist_noclobber(&path) {
        Ok(_) => {
            File::open(dir)?.sync_all()?;
            Ok((receipt, Some((path, record))))
        }
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
            Ok((read_existing_receipt(&path, &record)?, None))
        }
        Err(e) => Err(e.error.into()),
    }
}

fn finish_effect(path: PathBuf, mut record: Record, remote_error: bool) -> Result<Receipt> {
    ensure!(
        read_existing_receipt(&path, &record)?.outcome == Outcome::Unknown,
        "effect already settled"
    );
    record.receipt.outcome = if remote_error {
        Outcome::RemoteError
    } else {
        Outcome::Succeeded
    };
    stage_record(&path, &record)?.persist(&path)?;
    File::open(path.parent().context("missing effects store")?)?.sync_all()?;
    Ok(record.receipt)
}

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
        let owner = self.0.lock().unwrap_or_else(|e| e.into_inner()).clone();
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
        let slot = self.owner.0.lock().unwrap_or_else(|e| e.into_inner());
        slot.as_ref().map(Arc::downgrade).ok_or(ErrorCode::NoAccess)
    }

    pub(super) fn owner_arc(&self) -> Option<Arc<Owner>> {
        self.owner
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Prepare a single-use `mcp2fs` [`Operation`] for a `codemode` `mcp_call` proposal.
    ///
    /// Always mints a fresh Host-owned `Uuid::new_v4()` `effect_id` and validates exact
    /// tool existence, `schema_revision`, and JSON-schema arguments before staging or
    /// reserving any effect.
    pub(super) async fn prepare_effect(
        self: &Arc<Self>,
        owner: Arc<Owner>,
        session: &Arc<super::Session>,
        journal: Journal,
        tool: &str,
        schema_revision: &str,
        mut arguments: Value,
    ) -> Result<Box<dyn McpEffect>, McpProposalError> {
        arguments.sort_all_objects();
        let call = Call {
            version: 1,
            effect_id: Uuid::new_v4(),
            tool: tool.to_string(),
            schema_revision: schema_revision.to_string(),
            arguments,
        };
        call.validate()
            .map_err(|err| McpProposalError::ValidationFailed {
                server: self.server.clone(),
                tool: tool.to_string(),
                detail: err.to_string(),
            })?;
        let mut op = Operation {
            owner: Arc::downgrade(&owner),
            port: Arc::downgrade(self),
            server: self.server.clone(),
            capability: self.capability,
            call: Arc::new(call),
            client: session.client.clone(),
            session: Arc::downgrade(session),
            journal,
            status: None,
        };
        op.check_classified().await?;
        op.status = Some("not_dispatched");
        Ok(Box::new(op))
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
            .unwrap_or_else(|e| e.into_inner())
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
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                    .is_some_and(|o| Arc::ptr_eq(o, &owner)),
            "MCP grant changed"
        );
        Ok((port, owner))
    }

    async fn check_classified(&self) -> Result<(), McpProposalError> {
        let (port, _) =
            self.current()
                .await
                .map_err(|err| McpProposalError::ServerUnavailable {
                    server: self.server.clone(),
                    detail: err.to_string(),
                })?;
        let expected = canonical_mcp_tool_name(&self.server, &self.call.tool).map_err(|err| {
            McpProposalError::ValidationFailed {
                server: self.server.clone(),
                tool: self.call.tool.clone(),
                detail: err.to_string(),
            }
        })?;
        let tools = tokio::time::timeout(port.timeout, self.client.list_tools())
            .await
            .map_err(|_| McpProposalError::Internal {
                server: self.server.clone(),
                tool: self.call.tool.clone(),
                detail: "MCP tools/list timed out".to_string(),
            })?
            .map_err(|err| McpProposalError::Internal {
                server: self.server.clone(),
                tool: self.call.tool.clone(),
                detail: err.to_string(),
            })?;
        let mut matching = tools.into_iter().filter(|tool| {
            canonical_mcp_tool_name(&self.server, &tool.name).is_ok_and(|name| name == expected)
        });
        let tool = matching
            .next()
            .ok_or_else(|| McpProposalError::ValidationFailed {
                server: self.server.clone(),
                tool: self.call.tool.clone(),
                detail: "MCP tool unavailable".to_string(),
            })?;
        if matching.next().is_some() {
            return Err(McpProposalError::ValidationFailed {
                server: self.server.clone(),
                tool: self.call.tool.clone(),
                detail: "ambiguous MCP policy identity".to_string(),
            });
        }
        if tool.name != self.call.tool {
            return Err(McpProposalError::ValidationFailed {
                server: self.server.clone(),
                tool: self.call.tool.clone(),
                detail: "MCP tool name mismatch".to_string(),
            });
        }
        let actual_revision = tool
            .schema_revision()
            .map_err(|err| McpProposalError::Internal {
                server: self.server.clone(),
                tool: self.call.tool.clone(),
                detail: err.to_string(),
            })?;
        if actual_revision != self.call.schema_revision {
            return Err(McpProposalError::SchemaDrift {
                server: self.server.clone(),
                tool: self.call.tool.clone(),
                detail: format!(
                    "MCP tool schema_revision drifted (live `{actual_revision}`, proposed `{}`)",
                    self.call.schema_revision
                ),
            });
        }
        let call = self.call.clone();
        tokio::task::spawn_blocking(move || {
            tool.validate_invocation(&call.tool, &call.schema_revision, &call.arguments)
        })
        .await
        .map_err(|err| McpProposalError::Internal {
            server: self.server.clone(),
            tool: self.call.tool.clone(),
            detail: err.to_string(),
        })?
        .map_err(|err| McpProposalError::ValidationFailed {
            server: self.server.clone(),
            tool: self.call.tool.clone(),
            detail: err.to_string(),
        })?;
        self.current()
            .await
            .map_err(|err| McpProposalError::ServerUnavailable {
                server: self.server.clone(),
                detail: err.to_string(),
            })?;
        Ok(())
    }

    async fn check(&self) -> Result<()> {
        self.check_classified().await.map_err(anyhow::Error::from)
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
        let (existing_receipt, pending_write) = tokio::task::spawn_blocking(move || {
            reserve_effect(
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
        let (receipt, data) = match pending_write {
            None => (existing_receipt, None),
            Some((path, record)) => {
                self.status = Some("unknown");
                self.current().await?;
                let output = self
                    .client
                    .call_tool(&self.call.tool, self.call.arguments.clone())
                    .await?;
                let failed = output.is_error;
                let receipt =
                    tokio::task::spawn_blocking(move || finish_effect(path, record, failed))
                        .await??;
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

#[cfg(test)]
mod tests;
