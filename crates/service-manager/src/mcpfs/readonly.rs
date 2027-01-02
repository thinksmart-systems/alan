//! Strictly read-only `mcp2fs` execution path for `codemode` (`alan.mcp.callReadOnly`).
//!
//! Enforces all four fail-closed preconditions before any remote MCP I/O:
//! 1. `/mnt/mcp/<server>/` is mounted in the calling Process namespace and `Bridge::current()` holds;
//! 2. The target tool exists in the server's live catalog and `arguments` pass JSON Schema validation;
//! 3. Host-authoritative `McpServerConfig::capability == ToolCapability::Read` (never trusting
//!    untrusted remote `annotations.readOnlyHint` alone);
//! 4. Active runtime policy authorizes the read call without human Yield.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use alan_agent_engine::runtime::mcp::canonical_mcp_tool_name;
use alan_agent_engine::tools::{
    CancellationToken, CodemodeMcpError, CodemodeMcpPolicyGate, CodemodeMcpReadOnlyPort,
    ToolCapability,
};
use serde_json::Value;

use super::McpFileServer;
use super::invoke::MAX_CALL_BYTES;

impl McpFileServer {
    /// Execute a strictly read-only MCP tool query for `codemode` (`alan.mcp.callReadOnly`).
    ///
    /// Never requires `ReadWrite` `call` writes (`self.port`), checks `Bridge::current()` via
    /// `self.check()`, enforces Host-authoritative `ToolCapability::Read` and non-yielding
    /// active policy BEFORE contacting the remote MCP server, and invokes `before_remote_io`
    /// immediately before any remote RPC so `TaintSourceKind::ThirdPartyMcp` persists durably
    /// even on error, timeout, or cancellation.
    pub(crate) async fn call_read_only(
        &self,
        tool: &str,
        mut arguments: Value,
        policy: &dyn CodemodeMcpPolicyGate,
        current_cwd: Option<&Path>,
        cancel: &CancellationToken,
        before_remote_io: &(dyn Fn() + Send + Sync),
    ) -> Result<Value, CodemodeMcpError> {
        let server = self.config.server_id.clone();
        if cancel.is_cancelled() {
            return Err(CodemodeMcpError::Cancelled);
        }

        // Precondition 1: mount & live Bridge::current() grant validity.
        if let Err(code) = self.check().await {
            return Err(CodemodeMcpError::NotMounted {
                server,
                detail: format!("MCP grant is no longer active ({code})"),
            });
        }

        // Input shape checks before any capability/policy/remote work.
        if tool.trim().is_empty() || tool.len() > 1024 || tool.chars().any(char::is_control) {
            return Err(CodemodeMcpError::InvalidArgs {
                server,
                tool: tool.to_string(),
                detail: "MCP tool name is empty, too long, or contains control characters"
                    .to_string(),
            });
        }
        if !arguments.is_object() {
            return Err(CodemodeMcpError::InvalidArgs {
                server,
                tool: tool.to_string(),
                detail: "MCP tool arguments must be a JSON object".to_string(),
            });
        }
        arguments.sort_all_objects();
        let args_len = serde_json::to_vec(&arguments).map_or(usize::MAX, |bytes| bytes.len());
        if args_len > MAX_CALL_BYTES {
            return Err(CodemodeMcpError::InvalidArgs {
                server,
                tool: tool.to_string(),
                detail: format!(
                    "MCP arguments ({args_len} bytes) exceed {MAX_CALL_BYTES} byte limit"
                ),
            });
        }
        let canonical = canonical_mcp_tool_name(&server, tool).map_err(|err| {
            CodemodeMcpError::InvalidArgs {
                server: server.clone(),
                tool: tool.to_string(),
                detail: err.to_string(),
            }
        })?;

        // Precondition 3: Host-authoritative ToolCapability::Read ONLY.
        // Remote MCP annotations (such as `readOnlyHint`) are untrusted and never widen this check.
        if self.config.capability != ToolCapability::Read {
            return Err(CodemodeMcpError::NotReadOnly {
                server,
                tool: tool.to_string(),
                capability: self.config.capability,
                detail:
                    "use `alan.propose({ kind: \"mcp_call\", ... })` for non-read-only MCP tools"
                        .to_string(),
            });
        }

        // Precondition 4: Active policy must authorize read without human Yield.
        if let Err(reason) = policy.authorize_read_only_mcp(&canonical, &arguments, current_cwd) {
            return Err(CodemodeMcpError::ApprovalRequired {
                server,
                tool: tool.to_string(),
                detail: reason,
            });
        }

        // Record third-party MCP taint durably BEFORE any remote I/O (connect / list / call).
        before_remote_io();

        let timeout = self.config.timeout;
        let session = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(CodemodeMcpError::Cancelled),
            res = tokio::time::timeout(timeout, self.connect_session()) => match res {
                Ok(Ok(session)) => session,
                Ok(Err(code)) => {
                    return Err(CodemodeMcpError::RemoteFailed {
                        server,
                        tool: tool.to_string(),
                        detail: format!("failed to connect MCP server session ({code})"),
                    });
                }
                Err(_) => {
                    return Err(CodemodeMcpError::TimedOut {
                        server,
                        tool: tool.to_string(),
                        detail: "MCP session connection timed out".to_string(),
                    });
                }
            },
        };

        // Precondition 2: Tool exists uniquely in live catalog and arguments satisfy schema.
        let tools = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(CodemodeMcpError::Cancelled),
            res = tokio::time::timeout(timeout, session.client.list_tools()) => match res {
                Ok(Ok(tools)) => tools,
                Ok(Err(err)) => {
                    return Err(CodemodeMcpError::RemoteFailed {
                        server,
                        tool: tool.to_string(),
                        detail: err.to_string(),
                    });
                }
                Err(_) => {
                    return Err(CodemodeMcpError::TimedOut {
                        server,
                        tool: tool.to_string(),
                        detail: "MCP tools/list timed out".to_string(),
                    });
                }
            },
        };
        let mut matching = tools.into_iter().filter(|candidate| {
            canonical_mcp_tool_name(&server, &candidate.name).is_ok_and(|name| name == canonical)
        });
        let matched = matching
            .next()
            .ok_or_else(|| CodemodeMcpError::InvalidArgs {
                server: server.clone(),
                tool: tool.to_string(),
                detail: "MCP tool unavailable".to_string(),
            })?;
        if matching.next().is_some() {
            return Err(CodemodeMcpError::InvalidArgs {
                server,
                tool: tool.to_string(),
                detail: "ambiguous MCP policy identity".to_string(),
            });
        }
        if matched.name != tool {
            return Err(CodemodeMcpError::InvalidArgs {
                server,
                tool: tool.to_string(),
                detail: "MCP tool name mismatch".to_string(),
            });
        }
        let live_revision =
            matched
                .schema_revision()
                .map_err(|err| CodemodeMcpError::RemoteFailed {
                    server: server.clone(),
                    tool: tool.to_string(),
                    detail: err.to_string(),
                })?;
        let tool_name_owned = tool.to_string();
        let args_for_validation = arguments.clone();
        tokio::task::spawn_blocking(move || {
            matched.validate_invocation(&tool_name_owned, &live_revision, &args_for_validation)
        })
        .await
        .map_err(|err| CodemodeMcpError::RemoteFailed {
            server: server.clone(),
            tool: tool.to_string(),
            detail: err.to_string(),
        })?
        .map_err(|err| CodemodeMcpError::InvalidArgs {
            server: server.clone(),
            tool: tool.to_string(),
            detail: err.to_string(),
        })?;

        if cancel.is_cancelled() {
            return Err(CodemodeMcpError::Cancelled);
        }
        if let Err(code) = self.check().await {
            return Err(CodemodeMcpError::NotMounted {
                server,
                detail: format!("MCP grant is no longer active ({code})"),
            });
        }

        let output = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(CodemodeMcpError::Cancelled),
            res = tokio::time::timeout(timeout, session.client.call_tool(tool, arguments)) => match res {
                Ok(Ok(output)) => output,
                Ok(Err(err)) => {
                    return Err(CodemodeMcpError::RemoteFailed {
                        server,
                        tool: tool.to_string(),
                        detail: err.to_string(),
                    });
                }
                Err(_) => {
                    return Err(CodemodeMcpError::TimedOut {
                        server,
                        tool: tool.to_string(),
                        detail: "MCP tools/call timed out".to_string(),
                    });
                }
            },
        };

        serde_json::to_value(output).map_err(|err| CodemodeMcpError::RemoteFailed {
            server,
            tool: tool.to_string(),
            detail: format!("failed to serialize MCP tool output: {err}"),
        })
    }
}

/// Process-scoped [`CodemodeMcpReadOnlyPort`] backed by the Process's live mounted `mcp2fs`
/// servers and active [`CodemodeMcpPolicyGate`].
pub(super) struct McpfsReadOnlyPort {
    pub(super) servers: BTreeMap<String, Arc<McpFileServer>>,
    pub(super) policy: Arc<dyn CodemodeMcpPolicyGate>,
}

#[async_trait::async_trait]
impl CodemodeMcpReadOnlyPort for McpfsReadOnlyPort {
    async fn call_read_only(
        &self,
        server: &str,
        tool: &str,
        arguments: Value,
        current_cwd: Option<&Path>,
        cancel: &CancellationToken,
        before_remote_io: &(dyn Fn() + Send + Sync),
    ) -> Result<Value, CodemodeMcpError> {
        let Some(mcp_server) = self.servers.get(server) else {
            return Err(CodemodeMcpError::NotMounted {
                server: server.to_string(),
                detail: format!("`/mnt/mcp/{server}` is not mounted in this Process namespace"),
            });
        };
        mcp_server
            .call_read_only(
                tool,
                arguments,
                self.policy.as_ref(),
                current_cwd,
                cancel,
                before_remote_io,
            )
            .await
    }
}
