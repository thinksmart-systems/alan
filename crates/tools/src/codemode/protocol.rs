//! Bounded NDJSON wire protocol between the Host `aP` broker and the confined TypeScript worker.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

use super::limits::CodemodeErrorCode;

/// Worker-visible subset of resource limits sent in the `Init` frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct WorkerLimits {
    pub(crate) memory_bytes: usize,
    pub(crate) stack_bytes: usize,
    pub(crate) cpu_ms: u64,
    pub(crate) max_log_bytes: usize,
    pub(crate) max_output_bytes: usize,
    pub(crate) max_frame_bytes: usize,
}

/// Read-only `aP` namespace, proposal, budgeted decision, and read-only MCP operations
/// exposed to the guest TypeScript runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum NsOp {
    Stat,
    List,
    Read,
    Glob,
    Grep,
    Propose,
    LlmDecide,
    McpReadOnly,
}

impl NsOp {
    /// Parse an operation name received from the JS bridge closure.
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "stat" => Some(Self::Stat),
            "list" => Some(Self::List),
            "read" => Some(Self::Read),
            "glob" => Some(Self::Glob),
            "grep" => Some(Self::Grep),
            "propose" => Some(Self::Propose),
            "llm_decide" => Some(Self::LlmDecide),
            "mcp_read_only" => Some(Self::McpReadOnly),
            _ => None,
        }
    }
}

/// Structured error returned by the Host broker for one `NsRequest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ProtocolError {
    pub(crate) error_code: CodemodeErrorCode,
    pub(crate) message: String,
}

/// Response payload for a multiplexed `NsRequest`.
///
/// Using an explicit enum prevents `Ok(Value::Null)` from colliding with absent fields.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum NsResponsePayload {
    Ok(Value),
    Error(ProtocolError),
}

/// Messages sent from the Host broker to the worker over `stdin`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum HostToWorker {
    Init {
        code: String,
        cwd: String,
        limits: WorkerLimits,
        #[serde(default)]
        pure: bool,
        #[serde(default)]
        input: Value,
    },
    NsResponse {
        id: u64,
        result: NsResponsePayload,
    },
}

/// Messages sent from the worker to the Host broker over `stdout`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum WorkerToHost {
    NsRequest {
        id: u64,
        op: NsOp,
        args: Value,
    },
    Finished {
        ok: bool,
        #[serde(default)]
        value: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_code: Option<CodemodeErrorCode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        #[serde(default)]
        logs: Vec<String>,
        #[serde(default)]
        truncated: bool,
    },
}

/// Failure reading a bounded NDJSON frame.
#[derive(Debug)]
pub(crate) enum FrameReadError {
    TooLarge { limit: usize },
    Io(std::io::Error),
}

/// Failure writing a bounded NDJSON frame.
#[derive(Debug)]
pub(crate) enum FrameWriteError {
    TooLarge { actual: usize, limit: usize },
    Serialize(serde_json::Error),
    Io(std::io::Error),
}

impl std::fmt::Display for FrameWriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge { actual, limit } => {
                write!(f, "frame size {actual} bytes exceeds {limit} byte limit")
            }
            Self::Serialize(err) => write!(f, "frame serialize error: {err}"),
            Self::Io(err) => write!(f, "frame write io error: {err}"),
        }
    }
}

/// Read one `\n`-delimited frame without buffering more than `max_bytes` bytes.
///
/// Returns `Ok(None)` on clean EOF with zero unread bytes.
pub(crate) async fn read_bounded_line<R>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, FrameReadError>
where
    R: AsyncBufRead + Unpin,
{
    let mut buf = Vec::new();
    loop {
        let available = reader.fill_buf().await.map_err(FrameReadError::Io)?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            return Ok(Some(buf));
        }

        if let Some(newline_pos) = available.iter().position(|&b| b == b'\n') {
            if buf.len().saturating_add(newline_pos) > max_bytes {
                reader.consume(newline_pos + 1);
                return Err(FrameReadError::TooLarge { limit: max_bytes });
            }
            buf.extend_from_slice(&available[..newline_pos]);
            reader.consume(newline_pos + 1);
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            return Ok(Some(buf));
        }

        let chunk_len = available.len();
        if buf.len().saturating_add(chunk_len) > max_bytes {
            reader.consume(chunk_len);
            return Err(FrameReadError::TooLarge { limit: max_bytes });
        }
        buf.extend_from_slice(available);
        reader.consume(chunk_len);
    }
}

/// Serialize and write one `\n`-terminated NDJSON frame respecting `max_bytes`.
pub(crate) async fn write_frame<W, T>(
    writer: &mut W,
    message: &T,
    max_bytes: usize,
) -> Result<(), FrameWriteError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let mut encoded = serde_json::to_vec(message).map_err(FrameWriteError::Serialize)?;
    if encoded.len() > max_bytes {
        return Err(FrameWriteError::TooLarge {
            actual: encoded.len(),
            limit: max_bytes,
        });
    }
    encoded.push(b'\n');
    writer
        .write_all(&encoded)
        .await
        .map_err(FrameWriteError::Io)?;
    writer.flush().await.map_err(FrameWriteError::Io)?;
    Ok(())
}

/// Truncate a UTF-8 string cleanly at or below `max_bytes` without splitting a code point.
pub(crate) fn truncate_utf8_to_bytes(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Bound a JSON return value so its serialized JSON encoding never exceeds `max_output_bytes`.
///
/// Returns `(bounded_value, truncated)`.
pub(crate) fn bound_value_for_output(value: Value, max_output_bytes: usize) -> (Value, bool) {
    let Ok(serialized) = serde_json::to_vec(&value) else {
        return (Value::Null, true);
    };
    if serialized.len() <= max_output_bytes {
        return (value, false);
    }

    let source = match value {
        Value::String(text) => text,
        _ => String::from_utf8_lossy(&serialized).into_owned(),
    };
    let preview = fit_truncated_json_string(&source, max_output_bytes);
    (Value::String(preview), true)
}

fn fit_truncated_json_string(source: &str, max_json_bytes: usize) -> String {
    const SUFFIX: &str = "...";
    let mut lo = 0usize;
    let mut hi = source.len().min(max_json_bytes);
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        let prefix = truncate_utf8_to_bytes(source, mid);
        let mut candidate = String::with_capacity(prefix.len() + SUFFIX.len());
        candidate.push_str(prefix);
        candidate.push_str(SUFFIX);
        let encoded_len = serde_json::to_vec(&candidate).map_or(usize::MAX, |v| v.len());
        if encoded_len <= max_json_bytes {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let prefix = truncate_utf8_to_bytes(source, lo);
    let mut out = String::with_capacity(prefix.len() + SUFFIX.len());
    out.push_str(prefix);
    out.push_str(SUFFIX);
    if serde_json::to_vec(&out).is_ok_and(|v| v.len() <= max_json_bytes) {
        out
    } else {
        String::new()
    }
}

/// Bound a diagnostic error message so its serialized JSON string fits within `max_bytes`.
pub(crate) fn bound_error_message(message: String, max_bytes: usize) -> String {
    let cap = max_bytes.max(64);
    if serde_json::to_vec(&message).is_ok_and(|v| v.len() <= cap) {
        return message;
    }
    fit_truncated_json_string(&message, cap)
}

/// Minimum serialized JSON array overhead per log entry (`""` plus separator `,`).
pub(crate) const LOG_ENTRY_OVERHEAD_BYTES: usize = 3;

/// Hard entry-count ceiling on collected `alan.log(...)` records per execution.
pub(crate) const MAX_LOG_ENTRIES: usize = 256;

/// Bound a list of log lines to `max_log_bytes` cumulative budget (including per-entry overhead)
/// and `MAX_LOG_ENTRIES`.
pub(crate) fn bound_logs(logs: Vec<String>, max_log_bytes: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut used = 0usize;
    for line in logs {
        if out.len() >= MAX_LOG_ENTRIES {
            break;
        }
        let remaining = max_log_bytes.saturating_sub(used);
        if remaining < LOG_ENTRY_OVERHEAD_BYTES {
            break;
        }
        let max_content = remaining - LOG_ENTRY_OVERHEAD_BYTES;
        if line.len() <= max_content {
            used = used.saturating_add(line.len() + LOG_ENTRY_OVERHEAD_BYTES);
            out.push(line);
        } else {
            let clipped = truncate_utf8_to_bytes(&line, max_content).to_string();
            out.push(clipped);
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn frame_round_trip_preserves_null_payload_and_rejects_oversize() {
        let mut buf = Vec::new();
        let msg = HostToWorker::NsResponse {
            id: 7,
            result: NsResponsePayload::Ok(Value::Null),
        };
        write_frame(&mut buf, &msg, 1024)
            .await
            .expect("write frame");

        let mut reader = tokio::io::BufReader::new(&buf[..]);
        let line = read_bounded_line(&mut reader, 1024)
            .await
            .expect("read frame")
            .expect("frame present");
        let parsed: HostToWorker = serde_json::from_slice(&line).expect("decode frame");
        match parsed {
            HostToWorker::NsResponse { id, result } => {
                assert_eq!(id, 7);
                assert_eq!(result, NsResponsePayload::Ok(Value::Null));
            }
            HostToWorker::Init { .. } => panic!("unexpected Init frame"),
        }

        let oversized = b"{\"too\":\"large\"}\n";
        let mut small_reader = tokio::io::BufReader::new(&oversized[..]);
        assert!(matches!(
            read_bounded_line(&mut small_reader, 8).await,
            Err(FrameReadError::TooLarge { limit: 8 })
        ));
    }

    #[test]
    fn bound_value_respects_output_cap_for_utf8_and_objects() {
        let big = Value::String("🔥".repeat(600));
        let (bounded, truncated) = bound_value_for_output(big, 1024);
        assert!(truncated);
        assert!(serde_json::to_vec(&bounded).expect("encode").len() <= 1024);

        let obj = json!({ "items": (0..500).collect::<Vec<i32>>() });
        let (bounded_obj, truncated_obj) = bound_value_for_output(obj, 1024);
        assert!(truncated_obj);
        assert!(serde_json::to_vec(&bounded_obj).expect("encode").len() <= 1024);
    }

    #[test]
    fn bound_logs_charges_empty_entries_and_enforces_entry_cap() {
        let bounded_small = bound_logs(vec![String::new(); 100], 30);
        assert_eq!(bounded_small.len(), 30 / LOG_ENTRY_OVERHEAD_BYTES);

        let bounded_large = bound_logs(vec![String::new(); 10_000], 8_192);
        assert_eq!(bounded_large.len(), MAX_LOG_ENTRIES);
    }

    #[test]
    fn bound_error_message_truncates_oversized_diagnostics() {
        let huge = "🔥".repeat(4_000);
        let bounded = bound_error_message(huge, 1_024);
        assert!(serde_json::to_vec(&bounded).expect("encode").len() <= 1_024);
        assert!(bounded.ends_with("..."));
    }
}
