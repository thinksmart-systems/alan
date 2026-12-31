//! Cross-crate ports bridging `codemode` proposals to Host-owned services (`mcp2fs`)
//! without introducing reverse crate dependency edges (`just arch`).

use async_trait::async_trait;
use serde_json::Value;

use crate::runtime::mcp::McpEffect;

/// Structured failure returned when preparing an `mcp_call` proposal for governed dispatch.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum McpProposalError {
    /// Target MCP server is not mounted with call authority in the calling Process's namespace.
    #[error("MCP server `{server}` is not mounted for governed calls: {detail}")]
    ServerUnavailable {
        /// Logical MCP server identifier from `/mnt/mcp/<server>`.
        server: String,
        /// Non-secret diagnostic explanation.
        detail: String,
    },
    /// Target MCP tool does not exist or its arguments failed schema validation.
    #[error("MCP proposal validation failed for `{server}.{tool}`: {detail}")]
    ValidationFailed {
        /// Logical MCP server identifier.
        server: String,
        /// Remote MCP tool name.
        tool: String,
        /// Non-secret diagnostic explanation.
        detail: String,
    },
    /// Target MCP schema revision drifted from the live `mcp2fs` catalog.
    #[error("MCP schema_revision drifted for `{server}.{tool}`: {detail}")]
    SchemaDrift {
        /// Logical MCP server identifier.
        server: String,
        /// Remote MCP tool name.
        tool: String,
        /// Non-secret diagnostic explanation.
        detail: String,
    },
    /// Host or transport error preparing the effect.
    #[error("failed to prepare MCP proposal for `{server}.{tool}`: {detail}")]
    Internal {
        /// Logical MCP server identifier.
        server: String,
        /// Remote MCP tool name.
        tool: String,
        /// Non-secret diagnostic explanation.
        detail: String,
    },
}

impl McpProposalError {
    /// Stable machine-readable error code for failed proposal tool payloads.
    pub const fn error_code(&self) -> &'static str {
        match self {
            Self::ServerUnavailable { .. } => "MCP_SERVER_UNAVAILABLE",
            Self::ValidationFailed { .. } => "MCP_PROPOSAL_INVALID",
            Self::SchemaDrift { .. } => "MCP_SCHEMA_REVISION_DRIFT",
            Self::Internal { .. } => "MCP_PROPOSAL_PREPARE_FAILED",
        }
    }
}

/// Host-owned port preparing a validated `codemode` `mcp_call` proposal as a canonical
/// [`McpEffect`] backed by `mcp2fs` (`mcpfs/invoke.rs`), minting a fresh Host-owned
/// `Uuid` `effect_id` and verifying `schema_revision` before any reservation or remote I/O.
#[async_trait]
pub trait CodemodeMcpProposalPort: Send + Sync {
    /// Validate `server`, `tool`, `schema_revision`, and `arguments` against the Process's
    /// live mounted `mcp2fs` server and return a fresh, single-use [`McpEffect`] with a
    /// Host-minted `effect_id`.
    async fn prepare_effect(
        &self,
        server: &str,
        tool: &str,
        schema_revision: &str,
        arguments: Value,
    ) -> Result<Box<dyn McpEffect>, McpProposalError>;
}
