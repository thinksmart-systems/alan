//! Host-side schema validation and bounded collection for `alan.propose(action)`.
//!
//! Scripts running inside the confined TypeScript worker never mutate disk, shell, or MCP
//! state directly. Every `alan.propose(action)` call is validated synchronously on the
//! Host broker, stripped of any guest-supplied `effect_id`, capped at `max_proposals`,
//! and either returned for preview or handed to Alan's governed tool batch pipeline only
//! after clean script termination and durable taint flush.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::namespace_fs::resolve_namespace_path;

use super::limits::CodemodeErrorCode;
use super::protocol::ProtocolError;

const MAX_REASON_BYTES: usize = 1_024;
const MAX_SINGLE_PROPOSAL_BYTES: usize = 256 * 1024;
const MAX_TOTAL_PROPOSAL_BYTES: usize = 1024 * 1024;
const MAX_MCP_ARGUMENTS_BYTES: usize = 64 * 1024;
const MAX_MCP_TOOL_NAME_LEN: usize = 1_024;

/// A Host-validated side-effect proposal collected during a `codemode` script run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum ProposedAction {
    /// Targeted search-and-replace file edit (`edit_file`).
    EditFile {
        path: String,
        old_string: String,
        new_string: String,
        #[serde(default, skip_serializing_if = "is_false")]
        replace_all: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// File creation or overwrite (`write_file`).
    WriteFile {
        path: String,
        content: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Governed `mcp2fs` invocation (`mcp_call`). Never carries a guest `effect_id`.
    McpCall {
        server: String,
        tool: String,
        schema_revision: String,
        arguments: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl ProposedAction {
    fn kind_str(&self) -> &'static str {
        match self {
            Self::EditFile { .. } => "edit_file",
            Self::WriteFile { .. } => "write_file",
            Self::McpCall { .. } => "mcp_call",
        }
    }
}

/// Host-owned bounded ledger of validated proposals collected during one script execution.
///
/// Dropping this ledger on any script error, timeout, memory limit, crash, or cancellation
/// guarantees fail-closed abort-discard semantics.
pub(super) struct ProposalLedger {
    initial_cwd: String,
    max_proposals: usize,
    total_bytes: usize,
    items: Vec<ProposedAction>,
}

impl ProposalLedger {
    pub(super) fn new(initial_cwd: String, max_proposals: usize) -> Self {
        Self {
            initial_cwd,
            max_proposals,
            total_bytes: 0,
            items: Vec::new(),
        }
    }

    /// Validate and record one proposal from `alan.propose(action)`.
    pub(super) fn record(&mut self, raw: &Value) -> Result<Value, ProtocolError> {
        if self.items.len() >= self.max_proposals {
            return Err(ProtocolError {
                error_code: CodemodeErrorCode::ProposalLimit,
                message: format!(
                    "proposal limit ({}) exceeded; cannot record additional proposals",
                    self.max_proposals
                ),
            });
        }

        let proposal = validate_proposal(&self.initial_cwd, raw)?;
        let encoded_len = serde_json::to_vec(&proposal).map_or(usize::MAX, |v| v.len());
        if encoded_len > MAX_SINGLE_PROPOSAL_BYTES {
            return Err(ProtocolError {
                error_code: CodemodeErrorCode::InvalidArgs,
                message: format!(
                    "proposal serialized size ({encoded_len} bytes) exceeds {MAX_SINGLE_PROPOSAL_BYTES} byte limit"
                ),
            });
        }
        if self.total_bytes.saturating_add(encoded_len) > MAX_TOTAL_PROPOSAL_BYTES {
            return Err(ProtocolError {
                error_code: CodemodeErrorCode::ProposalLimit,
                message: format!(
                    "cumulative proposal payload size exceeds {MAX_TOTAL_PROPOSAL_BYTES} byte limit"
                ),
            });
        }

        let index = self.items.len();
        let kind = proposal.kind_str();
        self.total_bytes = self.total_bytes.saturating_add(encoded_len);
        self.items.push(proposal);
        Ok(json!({
            "accepted": true,
            "index": index,
            "kind": kind,
        }))
    }

    /// Consume all validated proposals as JSON values on clean script completion.
    pub(super) fn into_json_values(self) -> Vec<Value> {
        self.items
            .into_iter()
            .filter_map(|item| serde_json::to_value(item).ok())
            .collect()
    }
}

fn validate_proposal(initial_cwd: &str, raw: &Value) -> Result<ProposedAction, ProtocolError> {
    let Some(obj) = raw.as_object() else {
        return Err(invalid_args("alan.propose(action) expects a JSON object"));
    };
    let kind = obj.get("kind").and_then(Value::as_str).ok_or_else(|| {
        invalid_args("proposal requires string `kind` (`edit_file`, `write_file`, or `mcp_call`)")
    })?;

    match kind {
        "edit_file" => validate_edit_file(initial_cwd, obj),
        "write_file" => validate_write_file(initial_cwd, obj),
        "mcp_call" => validate_mcp_call(obj),
        "bash" => Err(invalid_args(
            "`bash` proposals are disallowed in codemode; emit structured `edit_file`, `write_file`, or `mcp_call` proposals instead",
        )),
        other => Err(invalid_args(format!(
            "unsupported proposal kind `{other}`; expected `edit_file`, `write_file`, or `mcp_call`"
        ))),
    }
}

fn validate_edit_file(
    initial_cwd: &str,
    obj: &serde_json::Map<String, Value>,
) -> Result<ProposedAction, ProtocolError> {
    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "kind" | "path" | "old_string" | "new_string" | "replace_all" | "reason"
        ) {
            return Err(invalid_args(format!(
                "unexpected field `{key}` in `edit_file` proposal"
            )));
        }
    }
    let raw_path = require_non_empty_str(obj, "path", "edit_file")?;
    let path = resolve_proposal_path(initial_cwd, raw_path)?;
    let old_string = require_non_empty_str(obj, "old_string", "edit_file")?.to_string();
    let new_string = obj
        .get("new_string")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_args("edit_file proposal requires string `new_string`"))?
        .to_string();
    let replace_all = match obj.get("replace_all") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(invalid_args("edit_file `replace_all` must be a boolean")),
    };
    let reason = parse_optional_reason(obj)?;
    Ok(ProposedAction::EditFile {
        path,
        old_string,
        new_string,
        replace_all,
        reason,
    })
}

fn validate_write_file(
    initial_cwd: &str,
    obj: &serde_json::Map<String, Value>,
) -> Result<ProposedAction, ProtocolError> {
    for key in obj.keys() {
        if !matches!(key.as_str(), "kind" | "path" | "content" | "reason") {
            return Err(invalid_args(format!(
                "unexpected field `{key}` in `write_file` proposal"
            )));
        }
    }
    let raw_path = require_non_empty_str(obj, "path", "write_file")?;
    let path = resolve_proposal_path(initial_cwd, raw_path)?;
    let content = obj
        .get("content")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_args("write_file proposal requires string `content`"))?
        .to_string();
    let reason = parse_optional_reason(obj)?;
    Ok(ProposedAction::WriteFile {
        path,
        content,
        reason,
    })
}

fn validate_mcp_call(
    obj: &serde_json::Map<String, Value>,
) -> Result<ProposedAction, ProtocolError> {
    for key in obj.keys() {
        // Explicitly strip/ignore guest-supplied `effect_id` / `effectId` so guest
        // scripts can never supply or collide Host-owned `Uuid` effect identities.
        if !matches!(
            key.as_str(),
            "kind"
                | "server"
                | "tool"
                | "schema_revision"
                | "arguments"
                | "reason"
                | "effect_id"
                | "effectId"
        ) {
            return Err(invalid_args(format!(
                "unexpected field `{key}` in `mcp_call` proposal"
            )));
        }
    }
    let server = require_non_empty_str(obj, "server", "mcp_call")?;
    if server.contains('/')
        || server.contains('\\')
        || server.contains("..")
        || server
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(invalid_args(
            "mcp_call `server` must be a valid single-segment server identifier",
        ));
    }
    let tool = require_non_empty_str(obj, "tool", "mcp_call")?;
    if tool.len() > MAX_MCP_TOOL_NAME_LEN || tool.chars().any(char::is_control) {
        return Err(invalid_args(
            "mcp_call `tool` exceeds length limit or contains control characters",
        ));
    }
    let schema_revision = require_non_empty_str(obj, "schema_revision", "mcp_call")?;
    if schema_revision.len() != 64
        || !schema_revision
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(invalid_args(
            "mcp_call `schema_revision` must be a 64-character lowercase hex SHA-256 digest from metadata.json",
        ));
    }
    let mut arguments = obj
        .get("arguments")
        .filter(|v| v.is_object())
        .cloned()
        .ok_or_else(|| invalid_args("mcp_call proposal requires a JSON object `arguments`"))?;
    arguments.sort_all_objects();
    let args_bytes = serde_json::to_vec(&arguments).map_or(usize::MAX, |v| v.len());
    if args_bytes > MAX_MCP_ARGUMENTS_BYTES {
        return Err(invalid_args(format!(
            "mcp_call `arguments` ({args_bytes} bytes) exceeds {MAX_MCP_ARGUMENTS_BYTES} byte limit"
        )));
    }
    let reason = parse_optional_reason(obj)?;
    Ok(ProposedAction::McpCall {
        server: server.to_string(),
        tool: tool.to_string(),
        schema_revision: schema_revision.to_string(),
        arguments,
        reason,
    })
}

fn resolve_proposal_path(initial_cwd: &str, raw: &str) -> Result<String, ProtocolError> {
    if raw.contains('\0') {
        return Err(ProtocolError {
            error_code: CodemodeErrorCode::PathDenied,
            message: "proposal path must not contain NUL bytes".to_string(),
        });
    }
    resolve_namespace_path(Path::new(initial_cwd), Some(raw)).map_err(|err| ProtocolError {
        error_code: CodemodeErrorCode::PathDenied,
        message: err.to_string(),
    })
}

fn require_non_empty_str<'a>(
    obj: &'a serde_json::Map<String, Value>,
    key: &str,
    kind: &str,
) -> Result<&'a str, ProtocolError> {
    obj.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid_args(format!("{kind} proposal requires non-empty string `{key}`")))
}

fn parse_optional_reason(
    obj: &serde_json::Map<String, Value>,
) -> Result<Option<String>, ProtocolError> {
    match obj.get("reason") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            if s.len() > MAX_REASON_BYTES {
                return Err(invalid_args(format!(
                    "proposal `reason` exceeds {MAX_REASON_BYTES} byte limit"
                )));
            }
            Ok(Some(s.clone()))
        }
        Some(_) => Err(invalid_args("proposal `reason` must be a string")),
    }
}

fn invalid_args(message: impl Into<String>) -> ProtocolError {
    ProtocolError {
        error_code: CodemodeErrorCode::InvalidArgs,
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_all_supported_kinds_rejects_bash_and_strips_guest_effect_id() {
        let mut ledger = ProposalLedger::new("/mnt/project".to_string(), 3);

        let edit = ledger
            .record(&json!({
                "kind": "edit_file",
                "path": "src/main.rs",
                "old_string": "old",
                "new_string": "new",
                "reason": "update greeting"
            }))
            .expect("edit_file accepted");
        assert_eq!(edit["index"], 0);
        assert_eq!(edit["kind"], "edit_file");

        let write = ledger
            .record(&json!({
                "kind": "write_file",
                "path": "/mnt/project/out.txt",
                "content": "hello"
            }))
            .expect("write_file accepted");
        assert_eq!(write["index"], 1);

        let rev = "a".repeat(64);
        let mcp = ledger
            .record(&json!({
                "kind": "mcp_call",
                "server": "github",
                "tool": "create_comment",
                "schema_revision": rev,
                "arguments": { "body": "LGTM", "issue": 42 },
                "effect_id": "00000000-0000-0000-0000-000000000001",
                "effectId": "forged"
            }))
            .expect("mcp_call accepted with guest effect_id stripped");
        assert_eq!(mcp["index"], 2);

        // 4th proposal hits cap
        let over = ledger
            .record(&json!({
                "kind": "write_file",
                "path": "extra.txt",
                "content": "nope"
            }))
            .unwrap_err();
        assert_eq!(over.error_code, CodemodeErrorCode::ProposalLimit);

        let values = ledger.into_json_values();
        assert_eq!(values.len(), 3);
        assert_eq!(values[0]["path"], "/mnt/project/src/main.rs");
        assert!(values[2].get("effect_id").is_none());
        assert!(values[2].get("effectId").is_none());

        // `bash` is explicitly rejected
        let mut bash_ledger = ProposalLedger::new("/mnt/project".to_string(), 4);
        let bash_err = bash_ledger
            .record(&json!({ "kind": "bash", "command": "rm -rf /" }))
            .unwrap_err();
        assert_eq!(bash_err.error_code, CodemodeErrorCode::InvalidArgs);

        // Path escape is rejected fail-closed with PathDenied
        let escape_err = bash_ledger
            .record(&json!({
                "kind": "write_file",
                "path": "../../../etc/passwd",
                "content": "nope"
            }))
            .unwrap_err();
        assert_eq!(escape_err.error_code, CodemodeErrorCode::PathDenied);
    }
}
