//! Canonical MCP policy naming helpers shared by `mcp2fs` and [`super::McpInbox`].
//!
//! Direct prompt-injected MCP tool registration (`McpProjectedTool` / `McpServerSession`) is
//! retired per ADR-0074; every MCP service projects exclusively through `mcp2fs` at
//! `/mnt/mcp/<server>/`.

use anyhow::{Result, ensure};

use crate::runtime::tool_packages::validate_canonical_tool_name;

/// Computes deterministic canonical policy name `mcp_<server>_<tool>` for `mcp2fs` governance.
pub fn canonical_mcp_tool_name(server_id: &str, remote_tool_name: &str) -> Result<String> {
    let server = sanitize_segment(server_id);
    let tool = sanitize_segment(remote_tool_name);
    ensure!(
        !server.is_empty() && !tool.is_empty(),
        "cannot derive canonical MCP tool name from server `{server_id}` and tool `{remote_tool_name}`"
    );
    let name = format!("mcp_{server}_{tool}");
    ensure!(
        name.len() <= 64,
        "canonical MCP tool name `{name}` exceeds 64 characters"
    );
    validate_canonical_tool_name(&name)?;
    Ok(name)
}

fn sanitize_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_underscore = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_underscore = false;
        } else if !prev_underscore && !out.is_empty() {
            out.push('_');
            prev_underscore = true;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    out
}
