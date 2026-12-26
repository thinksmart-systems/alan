//! Native Model Context Protocol (MCP) JSON-RPC 2.0 client and `mcp2fs` governance helpers.

mod client;
mod http;
pub(crate) mod inbox;
pub use inbox::{McpEffect, McpInbox};
mod protocol;
mod schema;
mod stdio;
#[cfg(test)]
mod tests;
mod tool_adapter;
mod transport;

pub use client::McpClient;
pub use protocol::{
    McpRemoteToolDefinition, McpResource, McpResourceBody, McpServerCapabilities, McpToolCallOutput,
};
pub use tool_adapter::canonical_mcp_tool_name;
pub use transport::{
    McpHttpTransportConfig, McpServerConfig, McpStdioTransportConfig, McpTransportKind,
    validate_http_endpoint_url, validate_safe_http_headers, validate_safe_stdio_env,
};
