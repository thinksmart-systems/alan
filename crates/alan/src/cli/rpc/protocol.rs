//! LF-only JSONL wire types and framing helpers for `alan rpc`.

use std::borrow::Cow;

use alan_agent_engine::TrustPosture;
use alan_agent_protocol::{ReasoningEffort, UiInputStatus, UiUsageSnapshot, stream_schema};
use alan_os_host::EmbedEvent;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Validate an agent namespace path (must start with `/agent/` with clean segments).
pub(crate) fn validate_agent_target(target: &str) -> Result<String> {
    let trimmed = target.trim();
    let normalized = if trimmed.len() > 1 {
        trimmed.trim_end_matches('/')
    } else {
        trimmed
    };
    ensure!(
        normalized.starts_with("/agent/") && normalized.len() > "/agent/".len(),
        "invalid agent target `{target}`; expected `/agent/root` or `/agent/<pid>`"
    );
    validate_ns_path(normalized)
}

/// Validate an absolute `aP` namespace path.
pub(crate) fn validate_ns_path(path: &str) -> Result<String> {
    let trimmed = path.trim();
    ensure!(
        trimmed.starts_with('/'),
        "namespace path must be absolute: `{path}`"
    );
    ensure!(
        !trimmed.contains(['\0', '\r', '\n']),
        "namespace path contains control characters"
    );
    for seg in trimmed.split('/').skip(1) {
        ensure!(
            !matches!(seg, "." | ".."),
            "namespace path must not contain relative traversal: `{path}`"
        );
    }
    Ok(trimmed.to_string())
}

/// Parse a confined trust posture string, rejecting `unsafe-host-account` fail-closed.
pub(crate) fn parse_confined_posture(raw: &str) -> Result<(TrustPosture, &'static str)> {
    match raw.trim() {
        "governed" => Ok((TrustPosture::Governed, "governed")),
        "confined-smart" | "confined_smart" => Ok((TrustPosture::ConfinedSmart, "confined-smart")),
        "confined-trusted" | "confined_trusted" => {
            Ok((TrustPosture::ConfinedTrusted, "confined-trusted"))
        }
        "unsafe-host-account"
        | "unsafe_host_account"
        | "host-account-trusted"
        | "host_account_trusted" => {
            bail!("`unsafe-host-account` is forbidden via runtime RPC/MCP control")
        }
        other => bail!(
            "unsupported trust posture `{other}`; expected governed, confined-smart, or confined-trusted"
        ),
    }
}

/// Enforce that `requested` never exceeds the instance's boot `TrustPosture` ceiling.
pub(crate) fn enforce_posture_ceiling(
    requested: TrustPosture,
    ceiling: Option<TrustPosture>,
) -> Result<()> {
    let Some(boot_ceiling) = ceiling else {
        return Ok(());
    };
    ensure!(
        boot_ceiling != TrustPosture::HostAccountTrusted,
        "HostAccountTrusted cannot be modified via runtime control"
    );
    ensure!(
        requested.is_equal_or_narrower_than(boot_ceiling),
        "requested trust posture `{}` exceeds boot trust posture ceiling `{}`",
        requested.as_str(),
        boot_ceiling.as_str()
    );
    Ok(())
}

/// Serialize `value` as a single LF-terminated JSON line with `U+2028`/`U+2029` escaped.
pub(crate) fn encode_lf_jsonl_line<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    let raw = serde_json::to_string(value).context("serialize JSONL frame")?;
    let escaped = raw
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    let mut bytes = escaped.into_bytes();
    bytes.push(b'\n');
    Ok(bytes)
}

/// Extract one LF-delimited frame (`0x0A`) from `buf`, stripping an optional trailing `0x0D`.
///
/// Never splits on Unicode `U+2028` or `U+2029`.
pub(crate) fn split_lf_frame(buf: &mut Vec<u8>) -> Option<Vec<u8>> {
    let pos = buf.iter().position(|&byte| byte == b'\n')?;
    let mut line: Vec<u8> = buf.drain(..=pos).collect();
    line.pop(); // remove b'\n'
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    Some(line)
}

/// Parsed inbound RPC request header + payload.
#[derive(Debug)]
pub(crate) struct ParsedRpcRequest {
    pub(crate) id: Option<Value>,
    pub(crate) command: String,
    pub(crate) payload: Value,
}

/// Parse one raw UTF-8 JSONL request frame into `ParsedRpcRequest`.
pub(crate) fn parse_rpc_request(raw: &[u8]) -> std::result::Result<ParsedRpcRequest, String> {
    let text = std::str::from_utf8(raw).map_err(|err| format!("invalid UTF-8 input: {err}"))?;
    let mut value: Value =
        serde_json::from_str(text).map_err(|err| format!("malformed JSON: {err}"))?;
    let Some(obj) = value.as_object_mut() else {
        return Err("RPC request must be a JSON object".to_string());
    };
    let id = obj.remove("id");
    let command = obj
        .remove("command")
        .and_then(|v| v.as_str().map(|s| s.trim().to_string()))
        .filter(|cmd| !cmd.is_empty())
        .ok_or_else(|| "missing non-empty string field `command`".to_string())?;
    Ok(ParsedRpcRequest {
        id,
        command,
        payload: value,
    })
}

/// Validate a `sha256:<64 hex>` tape checkpoint identifier for `rollback_if_current`.
pub(crate) fn validate_checkpoint_sha256(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    let Some(hash) = trimmed.strip_prefix("sha256:") else {
        bail!("invalid `checkpoint` `{raw}`; expected `sha256:<64 hex chars>`");
    };
    ensure!(
        hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid `checkpoint` `{raw}`; expected `sha256:<64 hex chars>`"
    );
    Ok(trimmed.to_string())
}

/// Extract the first concrete Agent Process target (`/agent/root` or `/agent/<pid>`)
/// from a namespace path or error message. Ignores non-process paths like `/agent/history`.
pub(crate) fn extract_agent_target(input: &str) -> Option<String> {
    const PREFIX: &str = "/agent/";
    let bytes = input.as_bytes();
    let mut start = 0;
    while let Some(rel) = input[start..].find(PREFIX) {
        let idx = start + rel;
        let preceded_by_ident = idx > 0 && {
            let prev = bytes[idx - 1];
            prev.is_ascii_alphanumeric() || matches!(prev, b'-' | b'_' | b'.')
        };
        let seg_start = idx + PREFIX.len();
        if !preceded_by_ident && seg_start < input.len() {
            let tail = &input[seg_start..];
            let seg_len = tail
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                .count();
            let seg = &tail[..seg_len];
            let boundary_ok = tail
                .as_bytes()
                .get(seg_len)
                .is_none_or(|b| !b.is_ascii_alphanumeric() && !matches!(b, b'-' | b'_' | b'.'));
            if boundary_ok
                && (seg == "root" || (!seg.is_empty() && seg.bytes().all(|b| b.is_ascii_digit())))
            {
                return Some(format!("/agent/{seg}"));
            }
        }
        start = seg_start;
    }
    None
}

/// Machine-readable error classification shared by `alan rpc` and `alan mcp-serve`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StructuredError {
    pub(crate) error_code: &'static str,
    pub(crate) remediation: Option<Cow<'static, str>>,
}

/// Classify a control-plane error message into a stable `error_code` and optional remediation.
#[cfg(test)]
pub(crate) fn classify_control_error(message: &str) -> StructuredError {
    classify_control_error_for_target(message, None)
}

/// Classify a control-plane error message with optional scoped Agent target context so
/// `PERMISSION_DENIED` remediation points at `<target>/machine/ctl` rather than hardcoding
/// `/agent/root`.
pub(crate) fn classify_control_error_for_target(
    message: &str,
    target: Option<&str>,
) -> StructuredError {
    if message.contains("STALE_BINARY") {
        return StructuredError {
            error_code: "STALE_BINARY",
            remediation: Some(Cow::Borrowed(
                "Reconnect the MCP server so your client launches the updated `alan` binary.",
            )),
        };
    }
    if message.contains("HOST_NOT_RUNNING") {
        return StructuredError {
            error_code: "HOST_NOT_RUNNING",
            remediation: Some(Cow::Borrowed(
                "Start Alan.app or run `alan host serve` to boot the canonical instance, or pass `--isolated` for an ephemeral instance.",
            )),
        };
    }
    if message.contains("unsafe-host-account") || message.contains("HostAccountTrusted") {
        return StructuredError {
            error_code: "POSTURE_FORBIDDEN",
            remediation: Some(Cow::Borrowed(
                "Use a confined posture: `governed`, `confined-smart`, or `confined-trusted`.",
            )),
        };
    }
    if message.contains("exceeds boot trust posture ceiling") {
        return StructuredError {
            error_code: "POSTURE_CEILING_EXCEEDED",
            remediation: Some(Cow::Borrowed(
                "Choose a posture equal to or narrower than the instance boot posture.",
            )),
        };
    }
    if message.contains("not mounted by an explicit grant")
        || message.contains("outside activated grants")
    {
        return StructuredError {
            error_code: "GRANT_REQUIRED",
            remediation: Some(Cow::Borrowed(
                "Save a grant with `alan host grant save <id> <dir>` and pass `grants`.",
            )),
        };
    }
    if message.contains("does not match RPC session target")
        || message.contains("limited to the bound target")
    {
        return StructuredError {
            error_code: "TARGET_MISMATCH",
            remediation: Some(Cow::Borrowed(
                "Omit `target`, match the session target, or open a separate `alan rpc --attach --target <path>` session.",
            )),
        };
    }
    if message.contains("unknown `instance_id`") {
        return StructuredError {
            error_code: "UNKNOWN_INSTANCE",
            remediation: Some(Cow::Borrowed(
                "Call `alan_start` first and pass the returned `instance_id`.",
            )),
        };
    }
    if message.contains("another wait is active") {
        return StructuredError {
            error_code: "WAIT_CONFLICT",
            remediation: Some(Cow::Borrowed(
                "Wait for the in-flight `alan_wait` call on this target to finish before retrying.",
            )),
        };
    }
    if message.contains("unsupported command")
        || message.contains("unknown MCP tool")
        || message.contains("unsupported control verb")
    {
        return StructuredError {
            error_code: "UNKNOWN_COMMAND",
            remediation: Some(Cow::Borrowed(
                "Check supported commands/tools via `tools/list` or the `alan-external-control` skill.",
            )),
        };
    }
    if message.contains("NoAccess")
        || message.contains("no access")
        || message.contains("permission denied")
    {
        let scoped =
            extract_agent_target(message).or_else(|| target.and_then(extract_agent_target));
        let remediation = match scoped {
            Some(agent) => Cow::Owned(format!(
                "Inspect `{agent}/machine/ctl` writability; request control grant from the instance owner."
            )),
            None => Cow::Borrowed(
                "Inspect `<target>/machine/ctl` writability; request control grant from the instance owner.",
            ),
        };
        return StructuredError {
            error_code: "PERMISSION_DENIED",
            remediation: Some(remediation),
        };
    }
    if message.contains("NotFound") || message.contains("not found") {
        return StructuredError {
            error_code: "NOT_FOUND",
            remediation: Some(Cow::Borrowed(
                "Inspect available paths with `ns_ls` or `alan_inspect`.",
            )),
        };
    }
    if message.contains("invalid ")
        || message.contains("unsupported ")
        || message.contains("missing ")
        || message.contains("unknown field")
        || message.contains("must be")
        || message.contains("must not")
        || message.contains("requires ")
        || message.contains("cannot be combined")
        || message.contains("duplicate ")
        || message.contains("is a directory")
        || message.contains("not supported")
    {
        return StructuredError {
            error_code: "INVALID_ARGUMENT",
            remediation: Some(Cow::Borrowed(
                "Check required fields and value formats against the tool/command schema.",
            )),
        };
    }
    StructuredError {
        error_code: "INTERNAL_ERROR",
        remediation: None,
    }
}

/// Outbound correlated command response frame.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub(crate) struct RpcResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) id: Option<Value>,
    #[serde(rename = "type")]
    pub(crate) frame_type: &'static str,
    pub(crate) command: String,
    pub(crate) success: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error_code: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) remediation: Option<Cow<'static, str>>,
}

impl RpcResponse {
    pub(crate) fn ok(id: Option<Value>, command: impl Into<String>, data: Value) -> Self {
        Self {
            id,
            frame_type: "response",
            command: command.into(),
            success: true,
            data: Some(data),
            error_code: None,
            error: None,
            remediation: None,
        }
    }

    pub(crate) fn err_with_code(
        id: Option<Value>,
        command: impl Into<String>,
        error_code: &'static str,
        message: impl Into<String>,
        remediation: Option<impl Into<Cow<'static, str>>>,
    ) -> Self {
        Self {
            id,
            frame_type: "response",
            command: command.into(),
            success: false,
            data: None,
            error_code: Some(error_code),
            error: Some(message.into()),
            remediation: remediation.map(Into::into),
        }
    }

    pub(crate) fn err(
        id: Option<Value>,
        command: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self::err_for_target(id, command, message, None)
    }

    pub(crate) fn err_for_target(
        id: Option<Value>,
        command: impl Into<String>,
        message: impl Into<String>,
        target: Option<&str>,
    ) -> Self {
        let message = message.into();
        let classified = classify_control_error_for_target(&message, target);
        Self::err_with_code(
            id,
            command,
            classified.error_code,
            message,
            classified.remediation,
        )
    }
}

/// Outbound startup frame emitted once the RPC session is ready.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct InstanceReadyFrame {
    #[serde(rename = "type")]
    pub(crate) frame_type: &'static str,
    pub(crate) mode: &'static str,
    pub(crate) runtime_dir: String,
    pub(crate) socket: String,
    pub(crate) target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) boot_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reified_mount: Option<String>,
}

/// Asynchronous event frames emitted from `EmbedEventStream`.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum RpcEvent {
    TurnStart {
        submission_id: String,
    },
    TextDelta {
        #[serde(skip_serializing_if = "Option::is_none")]
        submission_id: Option<String>,
        chunk: String,
        is_final: bool,
    },
    ThinkingDelta {
        #[serde(skip_serializing_if = "Option::is_none")]
        submission_id: Option<String>,
        chunk: String,
        is_final: bool,
    },
    ToolStart {
        call_id: String,
        action_path: String,
        name: String,
        title: String,
    },
    ToolProgress {
        call_id: String,
        preview: String,
    },
    ToolEnd {
        call_id: String,
        action_path: String,
        name: String,
        status: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        preview: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        preview_truncated: Option<bool>,
    },
    YieldRequested {
        request_id: String,
        kind: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        prompt: String,
        options: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        default_option: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        questions: Option<Vec<Value>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        capability: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        presentation: Option<Value>,
    },
    YieldResolved {
        request_id: String,
        status: String,
    },
    ControlResult {
        id: String,
        command: String,
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    Usage {
        #[serde(skip_serializing_if = "Option::is_none")]
        submission_id: Option<String>,
        usage: UiUsageSnapshot,
    },
    Error {
        error_code: &'static str,
        message: String,
        recoverable: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        remediation: Option<&'static str>,
    },
    TurnFinished {
        submission_id: String,
        status: UiInputStatus,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    AgentSettled {
        quiesced: bool,
        active_children: usize,
        pending_requests: usize,
    },
}

/// Convert an `EmbedEvent` into one or more ordered `RpcEvent`s, synthesizing `turn_start`.
pub(crate) fn embed_event_to_rpc_events(
    event: EmbedEvent,
    active_turn_id: &mut Option<String>,
) -> Vec<RpcEvent> {
    let mut out = Vec::new();
    let maybe_sub_id = match &event {
        EmbedEvent::TextDelta { submission_id, .. }
        | EmbedEvent::ThinkingDelta { submission_id, .. } => submission_id.as_deref(),
        EmbedEvent::TurnFinished { submission_id, .. } => Some(submission_id.as_str()),
        _ => None,
    };
    if let Some(sub_id) = maybe_sub_id
        && active_turn_id.as_deref() != Some(sub_id)
    {
        *active_turn_id = Some(sub_id.to_string());
        out.push(RpcEvent::TurnStart {
            submission_id: sub_id.to_string(),
        });
    }

    let mapped = match event {
        EmbedEvent::TextDelta {
            submission_id,
            chunk,
            is_final,
        } => RpcEvent::TextDelta {
            submission_id,
            chunk,
            is_final,
        },
        EmbedEvent::ThinkingDelta {
            submission_id,
            chunk,
            is_final,
        } => RpcEvent::ThinkingDelta {
            submission_id,
            chunk,
            is_final,
        },
        EmbedEvent::ToolStarted {
            action_path,
            call_id,
            name,
            title,
            ..
        } => RpcEvent::ToolStart {
            call_id,
            action_path,
            name,
            title,
        },
        EmbedEvent::ToolProgress { call_id, preview } => {
            RpcEvent::ToolProgress { call_id, preview }
        }
        EmbedEvent::ToolFinished {
            call_id,
            action_path,
            name,
            status,
            preview,
            preview_truncated,
            ..
        } => RpcEvent::ToolEnd {
            call_id,
            action_path,
            name,
            status,
            preview,
            preview_truncated,
        },
        EmbedEvent::PendingRequest {
            request_id,
            kind,
            title,
            prompt,
            options,
            default_option,
            questions,
            capability,
            reason,
            presentation,
        } => RpcEvent::YieldRequested {
            request_id,
            kind,
            title,
            prompt,
            options,
            default_option,
            questions,
            capability,
            reason,
            presentation,
        },
        EmbedEvent::YieldResolved { request_id, status } => {
            RpcEvent::YieldResolved { request_id, status }
        }
        EmbedEvent::ControlResult {
            id,
            command,
            ok,
            detail,
        } => RpcEvent::ControlResult {
            id,
            command,
            ok,
            detail,
        },
        EmbedEvent::Usage {
            submission_id,
            usage,
        } => RpcEvent::Usage {
            submission_id,
            usage,
        },
        EmbedEvent::Error {
            message,
            recoverable,
        } => RpcEvent::Error {
            error_code: stream_schema::runtime_error_code(recoverable),
            message,
            recoverable,
            remediation: None,
        },
        EmbedEvent::TurnFinished {
            submission_id,
            status,
            error,
        } => {
            if active_turn_id.as_deref() == Some(submission_id.as_str()) {
                *active_turn_id = None;
            }
            RpcEvent::TurnFinished {
                submission_id,
                status,
                error,
            }
        }
        EmbedEvent::AgentSettled {
            quiesced,
            active_children,
            pending_requests,
        } => RpcEvent::AgentSettled {
            quiesced,
            active_children,
            pending_requests,
        },
    };
    out.push(mapped);
    out
}

/// Request parameters for `submit` / `prompt`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SubmitParams {
    #[serde(default, alias = "prompt")]
    pub(crate) message: Option<String>,
    #[serde(default)]
    pub(crate) mode: Option<String>,
    #[serde(default)]
    pub(crate) intent: Option<String>,
    #[serde(default)]
    pub(crate) target: Option<String>,
    #[serde(default)]
    pub(crate) response_schema: Option<Value>,
    #[serde(default)]
    pub(crate) reasoning_effort: Option<ReasoningEffort>,
    #[serde(default)]
    pub(crate) images: Vec<RpcImageInput>,
}

/// Image input accepted by `submit` (either a local path or a structured `ContentPart`).
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub(crate) enum RpcImageInput {
    Path(String),
    Part(alan_agent_protocol::ContentPart),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TargetOnlyParams {
    #[serde(default)]
    pub(crate) target: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct InterruptParams {
    #[serde(default)]
    pub(crate) submission_id: Option<String>,
    #[serde(default)]
    pub(crate) target: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RespondYieldParams {
    pub(crate) request_id: String,
    pub(crate) response: Value,
    #[serde(default)]
    pub(crate) target: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CompactParams {
    #[serde(default)]
    pub(crate) focus: Option<String>,
    #[serde(default)]
    pub(crate) target: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RollbackParams {
    #[serde(default)]
    pub(crate) turns: Option<u32>,
    #[serde(default)]
    pub(crate) target: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RollbackIfCurrentParams {
    pub(crate) checkpoint: String,
    #[serde(default)]
    pub(crate) turns: Option<u32>,
    #[serde(default)]
    pub(crate) target: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SelectModelParams {
    pub(crate) model: String,
    #[serde(default)]
    pub(crate) target: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetProjectCwdParams {
    pub(crate) path: String,
    #[serde(default)]
    pub(crate) target: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetTrustPostureParams {
    pub(crate) posture: String,
    #[serde(default)]
    pub(crate) target: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GetStateParams {
    #[serde(default)]
    pub(crate) target: Option<String>,
    #[serde(default)]
    pub(crate) include_catalog: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GetTapeParams {
    #[serde(default)]
    pub(crate) since_offset: Option<u64>,
    #[serde(default)]
    pub(crate) max_bytes: Option<usize>,
    #[serde(default)]
    pub(crate) include_raw: bool,
    #[serde(default)]
    pub(crate) target: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GetActionParams {
    pub(crate) action_id: String,
    #[serde(default)]
    pub(crate) target: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MemoryRecallParams {
    pub(crate) query: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NsReadParams {
    pub(crate) path: String,
    #[serde(default)]
    pub(crate) offset: Option<u64>,
    #[serde(default)]
    pub(crate) max_bytes: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NsLsParams {
    pub(crate) path: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::ns::embed_event_to_json;

    #[test]
    fn rpc_and_ns_emit_identical_canonical_core_event_types_and_fields() {
        let samples = vec![
            EmbedEvent::TextDelta {
                submission_id: Some("sub-1".into()),
                chunk: "hello".into(),
                is_final: false,
            },
            EmbedEvent::ToolStarted {
                submission_id: Some("sub-1".into()),
                action_path: "/agent/root/actions/a1".into(),
                call_id: "call-1".into(),
                name: "bash".into(),
                title: "Run check".into(),
            },
            EmbedEvent::ToolFinished {
                submission_id: Some("sub-1".into()),
                call_id: "call-1".into(),
                name: "bash".into(),
                status: "completed".into(),
                preview: Some("ok".into()),
                action_path: "/agent/root/actions/a1".into(),
                preview_truncated: Some(true),
                exit_code: Some(0),
                presentation_truncated: Some(false),
            },
            EmbedEvent::PendingRequest {
                request_id: "req-1".into(),
                kind: "confirmation".into(),
                title: Some("Approve".into()),
                prompt: "Proceed?".into(),
                options: vec!["approve".into(), "deny".into()],
                default_option: None,
                questions: None,
                capability: None,
                reason: None,
                presentation: None,
            },
            EmbedEvent::TurnFinished {
                submission_id: "sub-1".into(),
                status: UiInputStatus::Completed,
                error: None,
            },
            EmbedEvent::Error {
                message: "boom".into(),
                recoverable: true,
            },
        ];

        let mut active = None;
        let mut rpc_types = Vec::new();
        let mut ns_types = Vec::new();
        for ev in samples {
            let ns_val = embed_event_to_json(&ev);
            let rpc_vals: Vec<Value> = embed_event_to_rpc_events(ev, &mut active)
                .into_iter()
                .map(|r| serde_json::to_value(r).unwrap())
                .filter(|v| v["type"] != "turn_start")
                .collect();
            assert_eq!(rpc_vals.len(), 1);
            let rpc_val = &rpc_vals[0];
            assert_eq!(rpc_val["type"], ns_val["type"]);
            rpc_types.push(rpc_val["type"].as_str().unwrap().to_string());
            ns_types.push(ns_val["type"].as_str().unwrap().to_string());

            match ns_val["type"].as_str().unwrap() {
                "tool_start" => {
                    for key in ["call_id", "action_path", "name", "title"] {
                        assert_eq!(rpc_val[key], ns_val[key], "mismatch on {key}");
                    }
                }
                "tool_end" => {
                    for key in [
                        "call_id",
                        "action_path",
                        "name",
                        "status",
                        "preview",
                        "preview_truncated",
                    ] {
                        assert_eq!(rpc_val[key], ns_val[key], "mismatch on {key}");
                    }
                }
                "yield_requested" => {
                    for key in ["request_id", "kind", "prompt", "options"] {
                        assert_eq!(rpc_val[key], ns_val[key], "mismatch on {key}");
                    }
                }
                "error" => {
                    assert_eq!(rpc_val["error_code"], "RUNTIME_RECOVERABLE_ERROR");
                    assert_eq!(ns_val["error_code"], "RUNTIME_RECOVERABLE_ERROR");
                    assert_eq!(rpc_val["message"], ns_val["message"]);
                }
                _ => {}
            }
        }
        assert_eq!(rpc_types, stream_schema::CANONICAL_CORE_EVENT_TYPES);
        assert_eq!(ns_types, stream_schema::CANONICAL_CORE_EVENT_TYPES);
    }

    #[test]
    fn permission_denied_remediation_targets_scoped_agent_and_never_hardcodes_root() {
        assert_eq!(
            extract_agent_target("open `/agent/27/machine/request` failed: NoAccess").as_deref(),
            Some("/agent/27")
        );
        assert_eq!(
            extract_agent_target("/agent/root/machine/ctl").as_deref(),
            Some("/agent/root")
        );
        assert_eq!(extract_agent_target("/agent/history/ctl"), None);
        assert_eq!(extract_agent_target("/mnt/grants/agent/27"), None);

        let from_msg = classify_control_error_for_target(
            "open `/agent/27/machine/request` failed: NoAccess",
            Some("/agent/root"),
        );
        assert_eq!(from_msg.error_code, "PERMISSION_DENIED");
        assert_eq!(
            from_msg.remediation.as_deref(),
            Some(
                "Inspect `/agent/27/machine/ctl` writability; request control grant from the instance owner."
            )
        );

        let from_target = classify_control_error_for_target("no access", Some("/agent/9"));
        assert_eq!(from_target.error_code, "PERMISSION_DENIED");
        assert_eq!(
            from_target.remediation.as_deref(),
            Some(
                "Inspect `/agent/9/machine/ctl` writability; request control grant from the instance owner."
            )
        );

        let without_target = classify_control_error("NoAccess");
        assert_eq!(without_target.error_code, "PERMISSION_DENIED");
        assert_eq!(
            without_target.remediation.as_deref(),
            Some(
                "Inspect `<target>/machine/ctl` writability; request control grant from the instance owner."
            )
        );

        let bound_target = classify_control_error("progress is limited to the bound target");
        assert_eq!(bound_target.error_code, "TARGET_MISMATCH");

        let lower_not_found = classify_control_error("not found");
        assert_eq!(lower_not_found.error_code, "NOT_FOUND");
    }
}
