//! High-level MCP client lifecycle: initialize handshake, `tools/list`, and `tools/call`.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde_json::Value;

use crate::tools::Sandbox;

use super::http::StreamableHttpMcpTransport;
use super::protocol::{
    CallToolParams, ClientInfo, InitializeParams, MCP_PROTOCOL_VERSION, McpRemoteToolDefinition,
    McpServerCapabilities, McpToolCallOutput,
};
use super::stdio::StdioMcpTransport;
use super::transport::{McpServerConfig, McpTransport, McpTransportKind};

const MAX_LIST_PAGES: usize = 32;
const MAX_ENTRIES: usize = 1024;
const MAX_LIST_BYTES: usize = 4 * 1024 * 1024;

/// Live initialized MCP client bound to one stdio or Streamable HTTP server transport.
pub struct McpClient {
    server_id: String,
    timeout: Duration,
    capabilities: McpServerCapabilities,
    supports_resources: bool,
    supports_tools: bool,
    transport: Arc<dyn McpTransport>,
}

impl McpClient {
    /// Connects to `config` (confining stdio subprocesses via `sandbox`), runs `initialize`, and
    /// sends `notifications/initialized`.
    pub async fn connect(config: &McpServerConfig, sandbox: &Sandbox) -> Result<Self> {
        let transport: Arc<dyn McpTransport> = match &config.transport {
            McpTransportKind::Stdio(stdio) => {
                Arc::new(StdioMcpTransport::spawn(&config.server_id, stdio, sandbox).await?)
            }
            McpTransportKind::StreamableHttp(http) => Arc::new(StreamableHttpMcpTransport::new(
                &config.server_id,
                http.clone(),
            )?),
        };

        let init_result = match transport
            .request(
                "initialize",
                Some(serde_json::to_value(InitializeParams {
                    protocol_version: MCP_PROTOCOL_VERSION,
                    capabilities: serde_json::json!({}),
                    client_info: ClientInfo {
                        name: "alan",
                        version: env!("CARGO_PKG_VERSION"),
                    },
                })?),
                config.timeout,
            )
            .await
        {
            Ok(result) => result,
            Err(error) => {
                transport.shutdown().await;
                return Err(error).with_context(|| {
                    format!("MCP initialize failed for server `{}`", config.server_id)
                });
            }
        };

        let supports_resources = init_result["capabilities"]["resources"].is_object();
        let supports_tools = init_result["capabilities"]["tools"].is_object();
        let capabilities: McpServerCapabilities = match serde_json::from_value(init_result) {
            Ok(caps) => caps,
            Err(error) => {
                transport.shutdown().await;
                return Err(error).context("invalid MCP initialization response");
            }
        };

        if let Err(error) = transport
            .notify(
                "notifications/initialized",
                Some(serde_json::json!({})),
                config.timeout,
            )
            .await
        {
            transport.shutdown().await;
            return Err(error).with_context(|| {
                format!(
                    "MCP initialized notification failed for server `{}`",
                    config.server_id
                )
            });
        }

        Ok(Self {
            server_id: config.server_id.clone(),
            timeout: config.timeout,
            capabilities,
            supports_resources,
            supports_tools,
            transport,
        })
    }

    /// Returns the server's negotiated MCP capabilities.
    pub fn capabilities(&self) -> &McpServerCapabilities {
        &self.capabilities
    }

    /// Enumerates all tools exposed by this server via paginated `tools/list` requests.
    pub async fn list_tools(&self) -> Result<Vec<McpRemoteToolDefinition>> {
        self.list("tools/list", "tools").await
    }

    /// The file bridge honors negotiated discovery. Direct projection
    /// keeps its existing behavior with older tools-only servers.
    pub fn advertises_tools(&self) -> bool {
        self.supports_tools
    }

    /// List concrete resources only. Templates require a separate choice.
    pub async fn list_resources(&self) -> Result<Vec<super::McpResource>> {
        if !self.supports_resources {
            return Ok(Vec::new());
        }
        self.list("resources/list", "resources").await
    }

    async fn list<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        key: &str,
    ) -> Result<Vec<T>> {
        let mut cursor: Option<String> = None;
        let mut seen = BTreeSet::new();
        let mut records = Vec::new();
        let mut bytes = 0;
        for _ in 0..MAX_LIST_PAGES {
            let params = cursor
                .as_ref()
                .map(|value| serde_json::json!({"cursor":value}));
            let mut page = self.transport.request(method, params, self.timeout).await?;
            bytes += serde_json::to_vec(&page)?.len();
            ensure!(bytes <= MAX_LIST_BYTES, "MCP listing exceeds byte limit");
            let items = page
                .get_mut(key)
                .and_then(Value::as_array_mut)
                .context("missing MCP listing")?;
            ensure!(
                items.len() <= MAX_ENTRIES - records.len(),
                "too many MCP entries"
            );
            for item in items.drain(..) {
                if key == "tools" && self.supports_tools {
                    ensure!(item["inputSchema"].is_object(), "missing MCP tool schema");
                }
                records.push(serde_json::from_value(item).context("invalid MCP entry")?);
            }
            match page.get("nextCursor") {
                None | Some(Value::Null) => return Ok(records),
                Some(Value::String(s)) if s.is_empty() => return Ok(records),
                Some(Value::String(s)) if s.len() <= 4096 && seen.insert(s.clone()) => {
                    cursor = Some(s.clone())
                }
                _ => anyhow::bail!("invalid or repeated MCP cursor"),
            }
        }
        anyhow::bail!("MCP listing exceeds page limit")
    }

    /// Read one advertised URI literally. Never follow a returned URI,
    /// expand a template, interpret instructions or invoke a tool.
    pub async fn read_resource(
        &self,
        resource: &super::McpResource,
    ) -> Result<super::McpResourceBody> {
        ensure!(
            self.supports_resources
                && !resource.uri.is_empty()
                && resource.uri.len() <= 4096
                && !resource.uri.chars().any(char::is_control),
            "invalid resource request"
        );
        let mut result = self
            .transport
            .request(
                "resources/read",
                Some(serde_json::json!({"uri":resource.uri})),
                self.timeout,
            )
            .await?;
        let contents = result
            .get_mut("contents")
            .and_then(Value::as_array_mut)
            .context("missing MCP resource")?;
        let [one] = contents.as_mut_slice() else {
            anyhow::bail!("expected exactly one MCP resource");
        };
        ensure!(
            one["uri"].as_str() == Some(resource.uri.as_str()),
            "MCP resource identity changed"
        );
        ensure!(
            serde_json::to_vec(&one)?.len() <= MAX_LIST_BYTES,
            "MCP resource exceeds byte limit"
        );
        match (one.get("text"), one.get("blob")) {
            (Some(Value::String(text)), None) => Ok(super::McpResourceBody::Text(text.clone())),
            (None, Some(Value::String(blob))) => Ok(super::McpResourceBody::Base64(blob.clone())),
            _ => anyhow::bail!("ambiguous or missing MCP resource body"),
        }
    }

    /// Invokes a remote MCP tool via `tools/call`.
    pub async fn call_tool(&self, name: &str, arguments: Value) -> Result<McpToolCallOutput> {
        let result = self
            .transport
            .request(
                "tools/call",
                Some(serde_json::to_value(CallToolParams {
                    name: name.to_string(),
                    arguments,
                })?),
                self.timeout,
            )
            .await
            .with_context(|| {
                format!(
                    "MCP tools/call `{name}` failed for server `{}`",
                    self.server_id
                )
            })?;
        serde_json::from_value(result).with_context(|| {
            format!(
                "MCP server `{}` returned invalid tools/call result for `{name}`",
                self.server_id
            )
        })
    }

    /// Gracefully terminates the underlying transport (killing stdio process groups).
    pub async fn shutdown(&self) {
        self.transport.shutdown().await;
    }
}

#[cfg(test)]
mod tests;
