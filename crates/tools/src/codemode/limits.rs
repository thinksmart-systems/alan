//! Resource limits and stable error codes for read-only `aP` codemode.

use serde::{Deserialize, Serialize};
use std::fmt;

use super::protocol::WorkerLimits;

/// Resource limits and hard ceilings governing a single `codemode` execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodemodeLimits {
    /// VM heap limit in bytes.
    pub memory_bytes: usize,
    /// Logical stack allowance, charged at 1 KiB per active guest function body.
    pub stack_bytes: usize,
    /// Default execution timeout in milliseconds when omitted by the caller.
    pub timeout_ms: u64,
    /// Hard Host ceiling for per-call `timeout_ms` overrides.
    pub max_timeout_ms: u64,
    /// Default serialized output limit in bytes when omitted by the caller.
    pub max_output_bytes: usize,
    /// Hard Host ceiling for per-call `max_output_bytes` overrides.
    pub max_output_bytes_ceiling: usize,
    /// Maximum cumulative bytes accepted across `alan.log(...)` entries.
    pub max_log_bytes: usize,
    /// Maximum cumulative `aP` broker calls per script invocation.
    pub max_calls: usize,
    /// Maximum concurrently executing `aP` broker calls.
    pub max_concurrent_calls: usize,
    /// Maximum cumulative bytes read across all `aP` reads/greps in one run.
    pub max_total_read_bytes: usize,
    /// Maximum bytes read from a single file in one operation.
    pub max_per_file_bytes: usize,
    /// Maximum NDJSON wire frame size between Host and worker.
    pub max_frame_bytes: usize,
    /// Maximum validated proposals collected via `alan.propose(action)` per run (narrowing-only).
    pub max_proposals: usize,
    /// Maximum `alan.llm.decide` System 1 evaluations per run (narrowing-only).
    pub max_decisions: usize,
}

impl CodemodeLimits {
    /// Default VM heap limit (32 MiB).
    pub const DEFAULT_MEMORY_BYTES: usize = 32 * 1024 * 1024;
    /// Minimum VM heap limit (4 MiB).
    pub const MIN_MEMORY_BYTES: usize = 4 * 1024 * 1024;
    /// Hard ceiling for VM heap limit (64 MiB).
    pub const MAX_MEMORY_BYTES: usize = 64 * 1024 * 1024;
    /// Default logical call stack limit (1 MiB).
    pub const DEFAULT_STACK_BYTES: usize = 1024 * 1024;
    /// Default wall/CPU timeout (10 seconds).
    pub const DEFAULT_TIMEOUT_MS: u64 = 10_000;
    /// Minimum allowed per-call timeout (500 ms).
    pub const MIN_TIMEOUT_MS: u64 = 500;
    /// Hard ceiling for per-call timeout (30 seconds).
    pub const MAX_TIMEOUT_MS: u64 = 30_000;
    /// Default serialized return value ceiling (16 KiB).
    pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 16_384;
    /// Minimum allowed per-call output cap (1 KiB).
    pub const MIN_MAX_OUTPUT_BYTES: usize = 1_024;
    /// Hard ceiling for per-call output cap (64 KiB).
    pub const MAX_OUTPUT_BYTES_CEILING: usize = 65_536;
    /// Default cumulative `alan.log` byte cap (8 KiB).
    pub const DEFAULT_MAX_LOG_BYTES: usize = 8_192;
    /// Default maximum `aP` broker calls per run.
    pub const DEFAULT_MAX_CALLS: usize = 64;
    /// Default maximum concurrent in-flight `aP` calls.
    pub const DEFAULT_MAX_CONCURRENT_CALLS: usize = 8;
    /// Default cumulative bytes read across one run (16 MiB).
    pub const DEFAULT_MAX_TOTAL_READ_BYTES: usize = 16 * 1024 * 1024;
    /// Default per-file read limit (2 MiB).
    pub const DEFAULT_MAX_PER_FILE_BYTES: usize = 2 * 1024 * 1024;
    /// Default maximum NDJSON wire frame size (4 MiB).
    pub const DEFAULT_MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
    /// Default maximum `alan.propose(action)` proposals per run.
    pub const DEFAULT_MAX_PROPOSALS: usize = 16;
    /// Hard Host ceiling for `max_proposals`.
    pub const MAX_PROPOSALS_CEILING: usize = 32;
    /// Default maximum `alan.llm.decide` calls per run.
    pub const DEFAULT_MAX_DECISIONS: usize = 8;
    /// Hard Host ceiling for `max_decisions`.
    pub const MAX_DECISIONS_CEILING: usize = 16;
    /// Maximum accepted byte length for `alan.llm.decide` `prompt` (16 KiB).
    pub const MAX_DECISION_PROMPT_BYTES: usize = 16 * 1024;
    /// Minimum choice count accepted by `alan.llm.decide`.
    pub const MIN_DECISION_CHOICES: usize = 2;
    /// Maximum choice count accepted by `alan.llm.decide`.
    pub const MAX_DECISION_CHOICES: usize = 16;
    /// Maximum accepted source length for `code` (256 KiB).
    pub const MAX_CODE_BYTES: usize = 256 * 1024;

    /// Apply per-call overrides strictly as narrowing-only bounds within Host ceilings.
    pub fn apply_call_overrides(
        &self,
        requested_timeout_ms: Option<u64>,
        requested_max_output_bytes: Option<usize>,
        requested_max_proposals: Option<usize>,
        requested_max_decisions: Option<usize>,
    ) -> Self {
        let timeout_ceiling = self
            .max_timeout_ms
            .clamp(Self::MIN_TIMEOUT_MS, Self::MAX_TIMEOUT_MS);
        let default_timeout = self.timeout_ms.clamp(Self::MIN_TIMEOUT_MS, timeout_ceiling);
        let timeout_ms = requested_timeout_ms.map_or(default_timeout, |req| {
            req.clamp(Self::MIN_TIMEOUT_MS, timeout_ceiling)
        });

        let output_ceiling = self
            .max_output_bytes_ceiling
            .clamp(Self::MIN_MAX_OUTPUT_BYTES, Self::MAX_OUTPUT_BYTES_CEILING);
        let default_output = self
            .max_output_bytes
            .clamp(Self::MIN_MAX_OUTPUT_BYTES, output_ceiling);
        let max_output_bytes = requested_max_output_bytes.map_or(default_output, |req| {
            req.clamp(Self::MIN_MAX_OUTPUT_BYTES, output_ceiling)
        });

        let memory_bytes = self
            .memory_bytes
            .clamp(Self::MIN_MEMORY_BYTES, Self::MAX_MEMORY_BYTES);
        let stack_bytes = self.stack_bytes.clamp(64 * 1024, Self::DEFAULT_STACK_BYTES);
        let max_concurrent_calls = self.max_concurrent_calls.max(1);
        let max_frame_bytes = self.max_frame_bytes.max(64 * 1024);
        let proposals_ceiling = self.max_proposals.min(Self::MAX_PROPOSALS_CEILING);
        let max_proposals =
            requested_max_proposals.map_or(proposals_ceiling, |req| req.min(proposals_ceiling));
        let decisions_ceiling = self.max_decisions.min(Self::MAX_DECISIONS_CEILING);
        let max_decisions =
            requested_max_decisions.map_or(decisions_ceiling, |req| req.min(decisions_ceiling));

        Self {
            memory_bytes,
            stack_bytes,
            timeout_ms,
            max_timeout_ms: timeout_ceiling,
            max_output_bytes,
            max_output_bytes_ceiling: output_ceiling,
            max_log_bytes: self.max_log_bytes,
            max_calls: self.max_calls,
            max_concurrent_calls,
            max_total_read_bytes: self.max_total_read_bytes,
            max_per_file_bytes: self.max_per_file_bytes,
            max_frame_bytes,
            max_proposals,
            max_decisions,
        }
    }

    /// Project limits into the subset sent to the worker in the `Init` frame.
    pub(crate) const fn to_worker_limits(self) -> WorkerLimits {
        WorkerLimits {
            memory_bytes: self.memory_bytes,
            stack_bytes: self.stack_bytes,
            cpu_ms: self.timeout_ms,
            max_log_bytes: self.max_log_bytes,
            max_output_bytes: self.max_output_bytes,
            max_frame_bytes: self.max_frame_bytes,
        }
    }
}

impl Default for CodemodeLimits {
    fn default() -> Self {
        Self {
            memory_bytes: Self::DEFAULT_MEMORY_BYTES,
            stack_bytes: Self::DEFAULT_STACK_BYTES,
            timeout_ms: Self::DEFAULT_TIMEOUT_MS,
            max_timeout_ms: Self::MAX_TIMEOUT_MS,
            max_output_bytes: Self::DEFAULT_MAX_OUTPUT_BYTES,
            max_output_bytes_ceiling: Self::MAX_OUTPUT_BYTES_CEILING,
            max_log_bytes: Self::DEFAULT_MAX_LOG_BYTES,
            max_calls: Self::DEFAULT_MAX_CALLS,
            max_concurrent_calls: Self::DEFAULT_MAX_CONCURRENT_CALLS,
            max_total_read_bytes: Self::DEFAULT_MAX_TOTAL_READ_BYTES,
            max_per_file_bytes: Self::DEFAULT_MAX_PER_FILE_BYTES,
            max_frame_bytes: Self::DEFAULT_MAX_FRAME_BYTES,
            max_proposals: Self::DEFAULT_MAX_PROPOSALS,
            max_decisions: Self::DEFAULT_MAX_DECISIONS,
        }
    }
}

/// Stable machine-readable error codes emitted by `codemode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CodemodeErrorCode {
    /// Tool arguments failed schema or semantic validation.
    #[serde(rename = "CODEMODE_INVALID_ARGS")]
    InvalidArgs,
    /// Required OS confinement backend could not be activated for the worker.
    #[serde(rename = "CODEMODE_SANDBOX_UNAVAILABLE")]
    SandboxUnavailable,
    /// Script exceeded its wall/CPU timeout and the worker was terminated.
    #[serde(rename = "CODEMODE_TIMEOUT")]
    Timeout,
    /// Execution was cancelled by the caller or turn cancellation token.
    #[serde(rename = "CODEMODE_CANCELLED")]
    Cancelled,
    /// Script exhausted the worker's VM heap memory ceiling.
    #[serde(rename = "CODEMODE_MEMORY_LIMIT")]
    MemoryLimit,
    /// Script exceeded the maximum number of `aP` broker calls per run.
    #[serde(rename = "CODEMODE_CALL_LIMIT")]
    CallLimit,
    /// Script exceeded per-file or cumulative `aP` byte read limits.
    #[serde(rename = "CODEMODE_READ_LIMIT")]
    ReadLimit,
    /// The upstream TypeScript checker rejected the program before execution.
    #[serde(rename = "CODEMODE_TYPE_ERROR")]
    TypeError,
    /// Script failed to parse as valid strict async TypeScript.
    #[serde(rename = "CODEMODE_JS_SYNTAX_ERROR")]
    JsSyntaxError,
    /// Script threw an uncaught TypeScript runtime exception.
    #[serde(rename = "CODEMODE_JS_RUNTIME_ERROR")]
    JsRuntimeError,
    /// Worker subprocess crashed or closed its protocol pipe unexpectedly.
    #[serde(rename = "CODEMODE_WORKER_CRASHED")]
    WorkerCrashed,
    /// Path escaped root, referenced an unmounted/inaccessible path, or targeted a stream/clone node.
    #[serde(rename = "CODEMODE_PATH_DENIED")]
    PathDenied,
    /// Script exceeded the maximum number or cumulative payload size of `alan.propose` actions.
    #[serde(rename = "CODEMODE_PROPOSAL_LIMIT")]
    ProposalLimit,
    /// Script exceeded `max_decisions`, `ConnectionLimits::max_decisions`, or `TaskBudget`.
    #[serde(rename = "CODEMODE_DECISION_LIMIT")]
    DecisionLimit,
    /// `/mnt/llm/system1` is unbound, unsupported, or unavailable for `alan.llm.decide`.
    #[serde(rename = "CODEMODE_DECISION_UNAVAILABLE")]
    DecisionUnavailable,
    /// Target MCP tool is not Host-classified as `ToolCapability::Read`.
    #[serde(rename = "CODEMODE_MCP_NOT_READ_ONLY")]
    McpNotReadOnly,
    /// Active policy requires human approval / Yield for the requested MCP read call.
    #[serde(rename = "CODEMODE_APPROVAL_REQUIRED")]
    ApprovalRequired,
}

const ALL_ERROR_CODES: &[CodemodeErrorCode] = &[
    CodemodeErrorCode::InvalidArgs,
    CodemodeErrorCode::SandboxUnavailable,
    CodemodeErrorCode::Timeout,
    CodemodeErrorCode::Cancelled,
    CodemodeErrorCode::MemoryLimit,
    CodemodeErrorCode::CallLimit,
    CodemodeErrorCode::ReadLimit,
    CodemodeErrorCode::TypeError,
    CodemodeErrorCode::JsSyntaxError,
    CodemodeErrorCode::JsRuntimeError,
    CodemodeErrorCode::WorkerCrashed,
    CodemodeErrorCode::PathDenied,
    CodemodeErrorCode::ProposalLimit,
    CodemodeErrorCode::DecisionLimit,
    CodemodeErrorCode::DecisionUnavailable,
    CodemodeErrorCode::McpNotReadOnly,
    CodemodeErrorCode::ApprovalRequired,
];

impl CodemodeErrorCode {
    /// Canonical string representation matching the wire and OpenSpec catalog.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::InvalidArgs => "CODEMODE_INVALID_ARGS",
            Self::SandboxUnavailable => "CODEMODE_SANDBOX_UNAVAILABLE",
            Self::Timeout => "CODEMODE_TIMEOUT",
            Self::Cancelled => "CODEMODE_CANCELLED",
            Self::MemoryLimit => "CODEMODE_MEMORY_LIMIT",
            Self::CallLimit => "CODEMODE_CALL_LIMIT",
            Self::ReadLimit => "CODEMODE_READ_LIMIT",
            Self::TypeError => "CODEMODE_TYPE_ERROR",
            Self::JsSyntaxError => "CODEMODE_JS_SYNTAX_ERROR",
            Self::JsRuntimeError => "CODEMODE_JS_RUNTIME_ERROR",
            Self::WorkerCrashed => "CODEMODE_WORKER_CRASHED",
            Self::PathDenied => "CODEMODE_PATH_DENIED",
            Self::ProposalLimit => "CODEMODE_PROPOSAL_LIMIT",
            Self::DecisionLimit => "CODEMODE_DECISION_LIMIT",
            Self::DecisionUnavailable => "CODEMODE_DECISION_UNAVAILABLE",
            Self::McpNotReadOnly => "CODEMODE_MCP_NOT_READ_ONLY",
            Self::ApprovalRequired => "CODEMODE_APPROVAL_REQUIRED",
        }
    }

    /// Parse a canonical error code string.
    pub fn from_code_str(code: &str) -> Option<Self> {
        ALL_ERROR_CODES
            .iter()
            .copied()
            .find(|variant| variant.as_str() == code)
    }

    /// Complete catalog of stable codemode error codes.
    pub const fn all() -> &'static [Self] {
        ALL_ERROR_CODES
    }

    /// Actionable remediation hint paired with the error code, when applicable.
    pub const fn remediation(&self) -> Option<&'static str> {
        match self {
            Self::InvalidArgs => Some(
                "Provide a non-empty `code` string and valid optional `cwd`, `timeout_ms` (500..=30000), `max_output_bytes` (1024..=65536), `dispatch_proposals` (boolean), `max_proposals` (0..=32), `max_decisions` (0..=16), and `keep_command` (boolean, pure `file` only) parameters.",
            ),
            Self::SandboxUnavailable => Some(
                "OS confinement for the codemode worker is unavailable on this host. Use `read_file`/`list_dir`/`glob`/`grep`, or run on a supported macOS Seatbelt or Linux Landlock kernel.",
            ),
            Self::Timeout => Some(
                "Reduce work inside the script, avoid tight loops, or increase `timeout_ms` up to 30000.",
            ),
            Self::Cancelled => None,
            Self::MemoryLimit => Some(
                "Reduce in-memory allocations, read smaller file slices with `maxBytes`, and return compact summaries.",
            ),
            Self::CallLimit => Some(
                "Batch reads or narrow `glob`/`grep` patterns to stay within the per-script `aP` call limit.",
            ),
            Self::ReadLimit => Some(
                "Use `alan.ns.grep`, `alan.ns.glob`, or `alan.ns.read(path, { offset, maxBytes })` to stay within the read byte budget.",
            ),
            Self::TypeError => Some(
                "Check the TypeScript types at the reported location. File input expects a synchronous function and code expects an async body.",
            ),
            Self::JsSyntaxError => Some(
                "Fix the TypeScript syntax error in `code` and retry. Note that `code` executes as the body of an async function.",
            ),
            Self::JsRuntimeError => Some(
                "Inspect the TypeScript runtime error message and verify target paths with `alan.ns.list` or `alan.ns.stat`.",
            ),
            Self::WorkerCrashed => Some(
                "Retry with a smaller script or fall back to `read_file`/`list_dir`/`glob`/`grep`.",
            ),
            Self::PathDenied => Some(
                "Verify the path exists inside mounted namespaces, avoids `..` escapes, and does not target a stream or clone control file.",
            ),
            Self::ProposalLimit => Some(
                "Reduce the number or size of `alan.propose(action)` calls to stay within `max_proposals` (default 16, hard cap 32).",
            ),
            Self::DecisionLimit => Some(
                "Reduce `alan.llm.decide` calls or batch items to stay within `max_decisions` (default 8, hard cap 16) and connection/task decision budgets.",
            ),
            Self::DecisionUnavailable => Some(
                "`/mnt/llm/system1` is unavailable in this Process namespace; fall back to deterministic filtering or return candidates to the caller.",
            ),
            Self::McpNotReadOnly => Some(
                "`alan.mcp.callReadOnly` only permits Host-classified read-only MCP tools; emit `alan.propose({ kind: \"mcp_call\", ... })` for mutating or network-effecting MCP tools.",
            ),
            Self::ApprovalRequired => Some(
                "Active policy requires human approval for this MCP call; emit `alan.propose({ kind: \"mcp_call\", ... })` so Alan can request HITE Yield approval.",
            ),
        }
    }
}

impl fmt::Display for CodemodeErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overrides_only_narrow_within_host_ceilings() {
        let defaults = CodemodeLimits::default();
        let widened =
            defaults.apply_call_overrides(Some(120_000), Some(1_000_000), Some(100), Some(100));
        assert_eq!(widened.timeout_ms, CodemodeLimits::MAX_TIMEOUT_MS);
        assert_eq!(
            widened.max_output_bytes,
            CodemodeLimits::MAX_OUTPUT_BYTES_CEILING
        );
        assert_eq!(widened.max_proposals, CodemodeLimits::DEFAULT_MAX_PROPOSALS);
        assert_eq!(widened.max_decisions, CodemodeLimits::DEFAULT_MAX_DECISIONS);

        let too_small = defaults.apply_call_overrides(Some(1), Some(10), Some(0), Some(0));
        assert_eq!(too_small.timeout_ms, CodemodeLimits::MIN_TIMEOUT_MS);
        assert_eq!(
            too_small.max_output_bytes,
            CodemodeLimits::MIN_MAX_OUTPUT_BYTES
        );
        assert_eq!(too_small.max_proposals, 0);
        assert_eq!(too_small.max_decisions, 0);

        let narrowed = defaults.apply_call_overrides(None, None, Some(5), Some(3));
        assert_eq!(narrowed.max_proposals, 5);
        assert_eq!(narrowed.max_decisions, 3);

        let tight_host = CodemodeLimits {
            timeout_ms: 2_000,
            max_timeout_ms: 3_000,
            max_output_bytes: 2_048,
            max_output_bytes_ceiling: 4_096,
            memory_bytes: 512 * 1024 * 1024,
            max_proposals: 3,
            max_decisions: 2,
            ..CodemodeLimits::default()
        };
        let resolved =
            tight_host.apply_call_overrides(Some(20_000), Some(32_768), Some(20), Some(12));
        assert_eq!(resolved.timeout_ms, 3_000);
        assert_eq!(resolved.max_output_bytes, 4_096);
        assert_eq!(resolved.memory_bytes, CodemodeLimits::MAX_MEMORY_BYTES);
        assert_eq!(resolved.max_proposals, 3);
        assert_eq!(resolved.max_decisions, 2);

        let oversized_host = CodemodeLimits {
            max_proposals: 999,
            max_decisions: 999,
            ..CodemodeLimits::default()
        };
        let capped = oversized_host.apply_call_overrides(None, None, Some(999), Some(999));
        assert_eq!(capped.max_proposals, CodemodeLimits::MAX_PROPOSALS_CEILING);
        assert_eq!(capped.max_decisions, CodemodeLimits::MAX_DECISIONS_CEILING);
    }

    #[test]
    fn error_code_catalog_round_trips_and_matches_serde() {
        assert_eq!(CodemodeErrorCode::all().len(), 17);
        for &code in CodemodeErrorCode::all() {
            let text = code.as_str();
            assert!(text.starts_with("CODEMODE_"));
            assert_eq!(CodemodeErrorCode::from_code_str(text), Some(code));
            let serialized = serde_json::to_string(&code).expect("serialize code");
            assert_eq!(serialized, format!("\"{text}\""));
            let round_trip: CodemodeErrorCode =
                serde_json::from_str(&serialized).expect("deserialize code");
            assert_eq!(round_trip, code);
        }
    }
}
