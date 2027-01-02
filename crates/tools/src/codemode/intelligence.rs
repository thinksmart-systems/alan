//! Host-side broker handlers for `alan.llm.decide` and `alan.mcp.callReadOnly`.
//!
//! Kept in a dedicated module so `broker.rs` stays concise and all Phase 2B
//! intelligence/MCP guards live together next to their error-code mappings.

use std::path::Path;
use std::sync::atomic::Ordering;

use alan_agent_engine::runtime::mcp::canonical_mcp_tool_name;
use alan_agent_engine::tools::{CodemodeDecisionError, CodemodeMcpError, validate_decision_inputs};
use serde_json::{Value, json};

use super::broker::BrokerShared;
use super::limits::CodemodeErrorCode;
use super::protocol::ProtocolError;

const MAX_MCP_TOOL_NAME_LEN: usize = 1_024;
const MAX_MCP_ARGUMENTS_BYTES: usize = 64 * 1024;

/// Execute one budgeted `alan.llm.decide({ prompt, choices })` call through
/// [`alan_agent_engine::tools::CodemodeDecisionPort`].
pub(super) async fn handle_llm_decide(
    shared: &BrokerShared,
    args: &Value,
) -> std::result::Result<Value, ProtocolError> {
    let (prompt, choices) = parse_decide_args(args)?;

    if shared.cancel.is_cancelled() {
        return Err(ProtocolError {
            error_code: CodemodeErrorCode::Cancelled,
            message: "codemode execution cancelled".to_string(),
        });
    }

    // Reserve a per-script decision slot atomically BEFORE invoking the upstream port so
    // concurrent `Promise.all` calls can never overrun `max_decisions`.
    let reserved =
        shared
            .decisions_reserved
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |current| {
                (current < shared.limits.max_decisions).then_some(current + 1)
            });
    if reserved.is_err() {
        return Err(ProtocolError {
            error_code: CodemodeErrorCode::DecisionLimit,
            message: format!(
                "decision limit ({}) exceeded; reduce `alan.llm.decide` calls",
                shared.limits.max_decisions
            ),
        });
    }

    let Some(port) = shared.ctx.codemode_decision_port() else {
        return Err(ProtocolError {
            error_code: CodemodeErrorCode::DecisionUnavailable,
            message: "`/mnt/llm/system1` is not available in this Process namespace".to_string(),
        });
    };

    let remaining = shared
        .deadline
        .saturating_duration_since(tokio::time::Instant::now());
    let remaining_ms = remaining.as_millis().min(u128::from(u64::MAX)) as u64;
    if remaining_ms == 0 {
        return Err(ProtocolError {
            error_code: CodemodeErrorCode::Timeout,
            message: format!(
                "codemode script exceeded {}ms timeout before decision evaluation",
                shared.limits.timeout_ms
            ),
        });
    }

    let outcome = port
        .decide(&prompt, &choices, remaining_ms, &shared.cancel)
        .await
        .map_err(map_decision_error)?;

    shared.decisions_used.fetch_add(1, Ordering::SeqCst);

    serde_json::to_value(outcome).map_err(|err| ProtocolError {
        error_code: CodemodeErrorCode::DecisionUnavailable,
        message: format!("failed to serialize decision outcome: {err}"),
    })
}

/// Execute one strictly read-only `alan.mcp.callReadOnly(server, tool, arguments)` call
/// through [`alan_agent_engine::tools::CodemodeMcpReadOnlyPort`].
pub(super) async fn handle_mcp_read_only(
    shared: &BrokerShared,
    args: &Value,
) -> std::result::Result<Value, ProtocolError> {
    let (server, tool, arguments, canonical) = parse_mcp_read_only_args(args)?;

    if shared.cancel.is_cancelled() {
        return Err(ProtocolError {
            error_code: CodemodeErrorCode::Cancelled,
            message: "codemode execution cancelled".to_string(),
        });
    }

    let Some(port) = shared.ctx.codemode_mcp_read_only_port() else {
        return Err(ProtocolError {
            error_code: CodemodeErrorCode::PathDenied,
            message: format!("MCP server `{server}` is not mounted in this Process namespace"),
        });
    };

    let ctx_for_taint = shared.ctx.clone();
    let canonical_for_taint = canonical.clone();
    let observed_inputs_for_taint = std::sync::Arc::clone(&shared.observed_inputs);
    let mcp_tool_path = format!("/mnt/mcp/{server}/tools/{tool}");
    let record_taint = move || {
        ctx_for_taint.record_observed_mcp_call(&canonical_for_taint);
        ctx_for_taint.record_observed_read_path(&mcp_tool_path);
        observed_inputs_for_taint.record(&mcp_tool_path, "mcp_tool", None, None);
    };

    let result = port
        .call_read_only(
            &server,
            &tool,
            arguments,
            Some(Path::new(&shared.initial_cwd)),
            &shared.cancel,
            &record_taint,
        )
        .await;

    // Defense in depth: ensure third-party MCP taint is recorded on any attempted/completed
    // remote call even if a custom port implementation omitted invoking `before_remote_io`.
    if matches!(
        result,
        Ok(_) | Err(CodemodeMcpError::RemoteFailed { .. } | CodemodeMcpError::TimedOut { .. })
    ) {
        record_taint();
    }

    let value = result.map_err(map_mcp_error)?;

    let encoded_len = serde_json::to_vec(&value).map_or(usize::MAX, |bytes| bytes.len());
    if encoded_len > shared.limits.max_per_file_bytes {
        return Err(ProtocolError {
            error_code: CodemodeErrorCode::ReadLimit,
            message: format!(
                "MCP read-only response for `{server}.{tool}` ({encoded_len} bytes) exceeded {} byte read limit",
                shared.limits.max_per_file_bytes
            ),
        });
    }
    if !shared.read_budget.charge(encoded_len) {
        return Err(ProtocolError {
            error_code: CodemodeErrorCode::ReadLimit,
            message: format!(
                "cumulative read limit ({} bytes) exceeded",
                shared.read_budget.limit()
            ),
        });
    }

    Ok(value)
}

fn parse_decide_args(args: &Value) -> std::result::Result<(String, Vec<String>), ProtocolError> {
    let Some(obj) = args.as_object() else {
        return Err(invalid_args(
            "alan.llm.decide expects a JSON object `{ prompt, choices }`",
        ));
    };
    for key in obj.keys() {
        if !matches!(key.as_str(), "prompt" | "choices") {
            return Err(invalid_args(format!(
                "unexpected field `{key}` in `alan.llm.decide` request"
            )));
        }
    }
    let prompt = obj
        .get("prompt")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_args("decide requires a non-empty string `prompt`"))?;
    let raw_choices = obj
        .get("choices")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid_args("decide requires a string array `choices`"))?;
    let mut choices = Vec::with_capacity(raw_choices.len());
    for entry in raw_choices {
        let Some(text) = entry.as_str() else {
            return Err(invalid_args("decide `choices` entries must all be strings"));
        };
        choices.push(text.to_string());
    }
    validate_decision_inputs(prompt, &choices).map_err(map_decision_error)?;
    Ok((prompt.to_string(), choices))
}

fn parse_mcp_read_only_args(
    args: &Value,
) -> std::result::Result<(String, String, Value, String), ProtocolError> {
    let Some(obj) = args.as_object() else {
        return Err(invalid_args(
            "alan.mcp.callReadOnly expects a JSON object `{ server, tool, arguments }`",
        ));
    };
    for key in obj.keys() {
        if !matches!(key.as_str(), "server" | "tool" | "arguments") {
            return Err(invalid_args(format!(
                "unexpected field `{key}` in `alan.mcp.callReadOnly` request"
            )));
        }
    }
    let server = obj
        .get("server")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid_args("mcp.callReadOnly requires a non-empty string `server`"))?;
    if server.contains('/')
        || server.contains('\\')
        || server.contains("..")
        || server
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(invalid_args(
            "mcp.callReadOnly `server` must be a valid single-segment server identifier",
        ));
    }
    let tool = obj
        .get("tool")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid_args("mcp.callReadOnly requires a non-empty string `tool`"))?;
    if tool.len() > MAX_MCP_TOOL_NAME_LEN || tool.chars().any(char::is_control) {
        return Err(invalid_args(
            "mcp.callReadOnly `tool` exceeds length limit or contains control characters",
        ));
    }
    let mut arguments = match obj.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(v) if v.is_object() => v.clone(),
        Some(_) => {
            return Err(invalid_args(
                "mcp.callReadOnly `arguments` must be a JSON object",
            ));
        }
    };
    arguments.sort_all_objects();
    let args_bytes = serde_json::to_vec(&arguments).map_or(usize::MAX, |bytes| bytes.len());
    if args_bytes > MAX_MCP_ARGUMENTS_BYTES {
        return Err(invalid_args(format!(
            "mcp.callReadOnly `arguments` ({args_bytes} bytes) exceeds {MAX_MCP_ARGUMENTS_BYTES} byte limit"
        )));
    }
    let canonical = canonical_mcp_tool_name(server, tool)
        .map_err(|err| invalid_args(format!("invalid MCP tool identity: {err}")))?;
    Ok((server.to_string(), tool.to_string(), arguments, canonical))
}

fn map_decision_error(err: CodemodeDecisionError) -> ProtocolError {
    match err {
        CodemodeDecisionError::InvalidArgs(message) => ProtocolError {
            error_code: CodemodeErrorCode::InvalidArgs,
            message,
        },
        CodemodeDecisionError::LimitExceeded(message) => ProtocolError {
            error_code: CodemodeErrorCode::DecisionLimit,
            message,
        },
        CodemodeDecisionError::Unavailable(message) => ProtocolError {
            error_code: CodemodeErrorCode::DecisionUnavailable,
            message,
        },
        CodemodeDecisionError::TimedOut(message) => ProtocolError {
            error_code: CodemodeErrorCode::Timeout,
            message,
        },
        CodemodeDecisionError::Cancelled => ProtocolError {
            error_code: CodemodeErrorCode::Cancelled,
            message: "codemode decision cancelled".to_string(),
        },
    }
}

fn map_mcp_error(err: CodemodeMcpError) -> ProtocolError {
    match err {
        CodemodeMcpError::NotMounted { .. } => ProtocolError {
            error_code: CodemodeErrorCode::PathDenied,
            message: err.to_string(),
        },
        CodemodeMcpError::InvalidArgs { .. } => ProtocolError {
            error_code: CodemodeErrorCode::InvalidArgs,
            message: err.to_string(),
        },
        CodemodeMcpError::NotReadOnly { .. } => ProtocolError {
            error_code: CodemodeErrorCode::McpNotReadOnly,
            message: err.to_string(),
        },
        CodemodeMcpError::ApprovalRequired { .. } => ProtocolError {
            error_code: CodemodeErrorCode::ApprovalRequired,
            message: err.to_string(),
        },
        CodemodeMcpError::RemoteFailed { .. } => ProtocolError {
            error_code: CodemodeErrorCode::JsRuntimeError,
            message: err.to_string(),
        },
        CodemodeMcpError::TimedOut { .. } => ProtocolError {
            error_code: CodemodeErrorCode::Timeout,
            message: err.to_string(),
        },
        CodemodeMcpError::Cancelled => ProtocolError {
            error_code: CodemodeErrorCode::Cancelled,
            message: err.to_string(),
        },
    }
}

fn invalid_args(message: impl Into<String>) -> ProtocolError {
    ProtocolError {
        error_code: CodemodeErrorCode::InvalidArgs,
        message: message.into(),
    }
}
