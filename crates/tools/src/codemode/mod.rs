//! Read-only `aP` codemode tool (`codemode`).
//!
//! Runs model-authored async TypeScript inside an ephemeral, zero-authority,
//! OS-confined native TypeScript worker subprocess (`nshs`, interpreter-only) that
//! communicates solely with the Host `aP` broker over framed `stdin`/`stdout`.

mod broker;
mod command;
mod fixture;
mod intelligence;
mod limits;
mod manifest;
mod ops;
mod propose;
mod protocol;
mod replay;
mod sandbox;
mod worker;

pub use fixture::{
    CaptureExampleRequest, CodemodeExample, ExampleExpectation, ExampleInputGap,
    ExampleInputReader, ExampleOrigin, ExampleReadResult, ExampleRedactionRecord, FixtureNamespace,
    capture_example, capture_example_from_namespace,
};
pub use limits::{CodemodeErrorCode, CodemodeLimits};
pub use manifest::{
    CodemodeEvaluationManifest, CodemodeExecutionMode, CodemodeManifestStats,
    ManifestTaintProvenance, ObservedInputManifest, ProposalDigestSummary, sha256_hex,
};
pub use replay::{
    CodemodeDiffReport, CodemodeDiffSummary, CodemodeReplayReport, CodemodeReplaySummary,
    ExampleDiffResult, ExampleReplayResult, ExpectationCheck, JsonDiffEntry, JsonDiffKind,
    OfflineGuarantees, OfflineReplayOutcome, OfflineReplayStats, offline_replay_limits,
};
pub use sandbox::WORKER_SUBCOMMAND_ARG;
pub use worker::{maybe_run_worker, run_worker_stdio};

use std::path::PathBuf;
use std::time::{Duration, Instant};

use alan_agent_engine::tools::{Tool, ToolContext, ToolResult};
use alan_agent_protocol::ToolCapability;
use anyhow::Result;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::namespace_fs::{
    NamespaceFs, NamespaceReadBudget, is_project_grant, project_source_path, resolve_namespace_path,
};
use broker::{BrokerStats, finalize_error_envelope, run_codemode};
use sandbox::WorkerLaunch;

/// `codemode` — execute read-only async TypeScript over the Process `aP` namespace.
#[derive(Debug, Clone, Default)]
pub struct CodemodeTool {
    worker_launch: Option<WorkerLaunch>,
    limits: CodemodeLimits,
}

impl CodemodeTool {
    /// Construct a `codemode` tool using the current `alan` executable as the worker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Construct a `codemode` tool targeting an explicit worker executable
    /// (such as `CARGO_BIN_EXE_alan-codemode-worker` in integration tests).
    pub fn with_worker_executable(worker_executable: PathBuf) -> Self {
        Self {
            worker_launch: Some(WorkerLaunch::custom_executable(worker_executable)),
            limits: CodemodeLimits::default(),
        }
    }

    /// Construct a `codemode` tool targeting an explicit worker executable and leading arguments
    /// (such as `CARGO_BIN_EXE_alan` with `vec![WORKER_SUBCOMMAND_ARG.into()]`).
    pub fn with_worker_command(executable: PathBuf, extra_args: Vec<String>) -> Self {
        Self {
            worker_launch: Some(WorkerLaunch::custom_command(executable, extra_args)),
            limits: CodemodeLimits::default(),
        }
    }

    /// Override the Host resource ceilings for this tool instance.
    pub fn with_limits(mut self, limits: CodemodeLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Execute `codemode` with an explicit [`CancellationToken`].
    pub async fn execute_with_cancel(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<Value> {
        let start = Instant::now();
        let parsed = match parse_codemode_args(&args, &self.limits) {
            Ok(parsed) => parsed,
            Err((error_code, message)) => {
                return Ok(finalize_error_envelope(
                    ctx,
                    error_code,
                    message,
                    Vec::new(),
                    start,
                    BrokerStats::default(),
                ));
            }
        };

        let initial_cwd = match resolve_namespace_path(&ctx.namespace_cwd, parsed.cwd.as_deref()) {
            Ok(path) => path,
            Err(err) => {
                return Ok(finalize_error_envelope(
                    ctx,
                    CodemodeErrorCode::PathDenied,
                    err.to_string(),
                    Vec::new(),
                    start,
                    BrokerStats::default(),
                ));
            }
        };

        let deadline =
            tokio::time::Instant::from_std(start) + Duration::from_millis(parsed.limits.timeout_ms);

        let script = match parsed.file {
            Some(file) => {
                if cancel.is_cancelled() {
                    return Ok(finalize_error_envelope(
                        ctx,
                        CodemodeErrorCode::Cancelled,
                        "codemode execution cancelled before launch".to_string(),
                        Vec::new(),
                        start,
                        BrokerStats::default(),
                    ));
                }
                let source = tokio::select! {
                    () = cancel.cancelled() => {
                        return Ok(finalize_error_envelope(
                            ctx,
                            CodemodeErrorCode::Cancelled,
                            "codemode execution cancelled before launch".to_string(),
                            Vec::new(),
                            start,
                            BrokerStats::default(),
                        ));
                    }
                    res = tokio::time::timeout_at(deadline, load_pure_source(ctx, &file)) => match res {
                        Ok(Ok((resolved_path, source))) => (resolved_path, source),
                        Ok(Err((error_code, message))) => {
                            return Ok(finalize_error_envelope(
                                ctx,
                                error_code,
                                message,
                                Vec::new(),
                                start,
                                BrokerStats::default(),
                            ));
                        }
                        Err(_) => {
                            return Ok(finalize_error_envelope(
                                ctx,
                                CodemodeErrorCode::Timeout,
                                format!(
                                    "codemode script exceeded {}ms timeout",
                                    parsed.limits.timeout_ms
                                ),
                                Vec::new(),
                                start,
                                BrokerStats::default(),
                            ));
                        }
                    },
                };
                CodemodeScript {
                    code: source.1,
                    source_ref: Some(source.0),
                    pure: true,
                    input: parsed.input,
                    keep_command: parsed.keep_command,
                }
            }
            None => CodemodeScript {
                code: parsed.code,
                source_ref: None,
                pure: false,
                input: Value::Null,
                keep_command: false,
            },
        };

        let launch = match &self.worker_launch {
            Some(launch) => launch.clone(),
            None => match WorkerLaunch::current_exe_default() {
                Ok(launch) => launch,
                Err(sandbox::SpawnError::SandboxUnavailable(message)) => {
                    return Ok(finalize_error_envelope(
                        ctx,
                        CodemodeErrorCode::SandboxUnavailable,
                        message,
                        Vec::new(),
                        start,
                        BrokerStats::default(),
                    ));
                }
                Err(sandbox::SpawnError::LaunchFailed(message)) => {
                    return Ok(finalize_error_envelope(
                        ctx,
                        CodemodeErrorCode::WorkerCrashed,
                        message,
                        Vec::new(),
                        start,
                        BrokerStats::default(),
                    ));
                }
            },
        };

        run_codemode(
            script,
            initial_cwd,
            parsed.limits,
            ctx,
            &launch,
            cancel,
            deadline,
        )
        .await
    }

    /// Execute one async `aP` TypeScript script offline against a frozen [`CodemodeExample`].
    pub async fn replay_example(
        &self,
        script: &str,
        example: &CodemodeExample,
        cancel: CancellationToken,
    ) -> Result<ExampleReplayResult> {
        replay::replay_example(self, script, example, cancel).await
    }

    /// Replay one async `aP` TypeScript revision across frozen [`CodemodeExample`]s.
    pub async fn replay_examples(
        &self,
        script: &str,
        examples: &[CodemodeExample],
        cancel: CancellationToken,
    ) -> Result<CodemodeReplayReport> {
        replay::replay_examples(self, script, examples, cancel).await
    }

    /// Compare baseline and draft async `aP` TypeScript revisions offline across frozen examples.
    pub async fn diff_revisions(
        &self,
        baseline_script: &str,
        draft_script: &str,
        examples: &[CodemodeExample],
        cancel: CancellationToken,
    ) -> Result<CodemodeDiffReport> {
        replay::diff_revisions(self, baseline_script, draft_script, examples, cancel).await
    }
}

pub(super) struct CodemodeScript {
    pub code: String,
    pub source_ref: Option<String>,
    pub pure: bool,
    pub input: Value,
    pub keep_command: bool,
}

struct ParsedCodemodeArgs {
    code: String,
    file: Option<String>,
    input: Value,
    cwd: Option<String>,
    limits: CodemodeLimits,
    keep_command: bool,
}

fn parse_codemode_args(
    args: &Value,
    host_limits: &CodemodeLimits,
) -> std::result::Result<ParsedCodemodeArgs, (CodemodeErrorCode, String)> {
    let Some(obj) = args.as_object() else {
        return Err((
            CodemodeErrorCode::InvalidArgs,
            "codemode arguments must be a JSON object".to_string(),
        ));
    };

    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "code"
                | "file"
                | "input"
                | "cwd"
                | "timeout_ms"
                | "max_output_bytes"
                | "dispatch_proposals"
                | "max_proposals"
                | "max_decisions"
                | "keep_command"
        ) {
            return Err((
                CodemodeErrorCode::InvalidArgs,
                format!("unexpected codemode argument `{key}`"),
            ));
        }
    }

    let (code, file, input) = match (obj.get("code"), obj.get("file")) {
        (Some(_), Some(_)) => {
            return Err((
                CodemodeErrorCode::InvalidArgs,
                "codemode accepts either `code` or `file`, not both".to_string(),
            ));
        }
        (None, None) => {
            return Err((
                CodemodeErrorCode::InvalidArgs,
                "codemode requires a non-empty string `code` or a `file` with `input`".to_string(),
            ));
        }
        (Some(code_value), None) => {
            if obj.get("input").is_some() {
                return Err((
                    CodemodeErrorCode::InvalidArgs,
                    "codemode `input` is only valid with `file`".to_string(),
                ));
            }
            let code = code_value
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| {
                    (
                        CodemodeErrorCode::InvalidArgs,
                        "codemode requires a non-empty string `code`".to_string(),
                    )
                })?;
            validate_code(code)?;
            (code.to_string(), None, Value::Null)
        }
        (None, Some(file_value)) => {
            if obj.get("cwd").is_some_and(|v| !v.is_null()) {
                return Err((
                    CodemodeErrorCode::InvalidArgs,
                    "codemode `file` cannot be combined with `cwd`".to_string(),
                ));
            }
            if obj.get("dispatch_proposals").is_some_and(|v| !v.is_null())
                || obj.get("max_proposals").is_some_and(|v| !v.is_null())
                || obj.get("max_decisions").is_some_and(|v| !v.is_null())
            {
                return Err((
                    CodemodeErrorCode::InvalidArgs,
                    "codemode `file` cannot be combined with proposal or decision options"
                        .to_string(),
                ));
            }
            let file = file_value
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| {
                    (
                        CodemodeErrorCode::InvalidArgs,
                        "codemode `file` must be a non-empty string".to_string(),
                    )
                })?;
            if !file.ends_with(".ts") {
                return Err((
                    CodemodeErrorCode::InvalidArgs,
                    "codemode `file` must be a .ts source file".to_string(),
                ));
            }
            if file.contains(['\0', '\n', '\r']) {
                return Err((
                    CodemodeErrorCode::InvalidArgs,
                    "codemode `file` must not contain control characters".to_string(),
                ));
            }
            let input = obj.get("input").cloned().ok_or_else(|| {
                (
                    CodemodeErrorCode::InvalidArgs,
                    "codemode `file` requires `input`".to_string(),
                )
            })?;
            if !precise(&input) {
                return Err((
                    CodemodeErrorCode::InvalidArgs,
                    "codemode `input` must use safe integers".to_string(),
                ));
            }
            (String::new(), Some(file.to_string()), input)
        }
    };

    let keep_command = match obj.get("keep_command") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => {
            return Err((
                CodemodeErrorCode::InvalidArgs,
                "codemode `keep_command` must be a boolean".to_string(),
            ));
        }
    };
    if keep_command && file.is_none() {
        return Err((
            CodemodeErrorCode::InvalidArgs,
            "codemode `keep_command` requires a pure project `file`".to_string(),
        ));
    }

    let cwd = match obj.get("cwd") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => {
            return Err((
                CodemodeErrorCode::InvalidArgs,
                "codemode `cwd` must be a string".to_string(),
            ));
        }
    };

    let requested_timeout_ms = match obj.get("timeout_ms") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_u64().ok_or_else(|| {
            (
                CodemodeErrorCode::InvalidArgs,
                "codemode `timeout_ms` must be a non-negative integer".to_string(),
            )
        })?),
    };

    let requested_max_output_bytes = match obj.get("max_output_bytes") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let raw = v.as_u64().ok_or_else(|| {
                (
                    CodemodeErrorCode::InvalidArgs,
                    "codemode `max_output_bytes` must be a non-negative integer".to_string(),
                )
            })?;
            let bytes = usize::try_from(raw).unwrap_or(usize::MAX);
            Some(bytes)
        }
    };

    if let Some(dispatch) = obj.get("dispatch_proposals")
        && !dispatch.is_null()
        && !dispatch.is_boolean()
    {
        return Err((
            CodemodeErrorCode::InvalidArgs,
            "codemode `dispatch_proposals` must be a boolean".to_string(),
        ));
    }

    let requested_max_proposals = match obj.get("max_proposals") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let raw = v.as_u64().ok_or_else(|| {
                (
                    CodemodeErrorCode::InvalidArgs,
                    "codemode `max_proposals` must be a non-negative integer".to_string(),
                )
            })?;
            Some(usize::try_from(raw).unwrap_or(usize::MAX))
        }
    };

    let requested_max_decisions = match obj.get("max_decisions") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let raw = v.as_u64().ok_or_else(|| {
                (
                    CodemodeErrorCode::InvalidArgs,
                    "codemode `max_decisions` must be a non-negative integer".to_string(),
                )
            })?;
            Some(usize::try_from(raw).unwrap_or(usize::MAX))
        }
    };

    let limits = host_limits.apply_call_overrides(
        requested_timeout_ms,
        requested_max_output_bytes,
        requested_max_proposals,
        requested_max_decisions,
    );
    Ok(ParsedCodemodeArgs {
        code,
        file,
        input,
        cwd,
        limits,
        keep_command,
    })
}

fn validate_code(code: &str) -> std::result::Result<(), (CodemodeErrorCode, String)> {
    if code.len() > CodemodeLimits::MAX_CODE_BYTES {
        return Err((
            CodemodeErrorCode::InvalidArgs,
            format!(
                "codemode source exceeds {} byte source limit",
                CodemodeLimits::MAX_CODE_BYTES
            ),
        ));
    }
    if code.contains('\0') {
        return Err((
            CodemodeErrorCode::InvalidArgs,
            "codemode source must not contain NUL bytes".to_string(),
        ));
    }
    Ok(())
}

pub(super) fn precise(v: &Value) -> bool {
    match v {
        Value::Array(xs) => xs.iter().all(precise),
        Value::Object(m) => m.values().all(precise),
        Value::Number(n) => n.as_i64().is_some_and(|i| i.unsigned_abs() < 1 << 53),
        _ => true,
    }
}

async fn load_pure_source(
    ctx: &ToolContext,
    file: &str,
) -> std::result::Result<(String, String), (CodemodeErrorCode, String)> {
    if !is_project_grant(&ctx.namespace_cwd) {
        return Err((
            CodemodeErrorCode::PathDenied,
            "Open a project grant before running a file".to_string(),
        ));
    }
    let resolved = project_source_path(&ctx.namespace_cwd, file)
        .map_err(|err| (CodemodeErrorCode::PathDenied, err.to_string()))?;
    let transport = ctx.namespace().cloned().ok_or_else(|| {
        (
            CodemodeErrorCode::PathDenied,
            "Need a Process namespace".to_string(),
        )
    })?;
    let fs = NamespaceFs::with_observer(transport, ctx.clone())
        .with_read_budget(NamespaceReadBudget::new(CodemodeLimits::MAX_CODE_BYTES));
    let bytes = fs
        .read_file_bytes(&resolved, CodemodeLimits::MAX_CODE_BYTES)
        .await
        .map_err(|err| (CodemodeErrorCode::PathDenied, err.to_string()))?;
    let source = String::from_utf8(bytes).map_err(|_| {
        (
            CodemodeErrorCode::InvalidArgs,
            "Source file must be UTF-8".to_string(),
        )
    })?;
    validate_code(&source)?;
    Ok((resolved, source))
}

impl Tool for CodemodeTool {
    fn name(&self) -> &str {
        "codemode"
    }

    fn description(&self) -> &str {
        "Execute a read-only async TypeScript snippet inside an isolated, OS-confined TypeScript worker with access only to the Process `aP` namespace (`alan.ns`). For any multi-file or multi-tree task, start directly with ONE single `codemode` call that does discovery (`list`/`glob`/`grep`), parallel reads (`Promise.all`), and all filtering, joins, counting, and sorting in TypeScript, returning ONLY the compact computed answer—never call discrete `glob`/`list_dir` first, never dump raw file contents from `codemode`, and never split discovery and reduction across two `codemode` calls. Prefer `glob`/`grep` over recursive `list` walks (64 `aP` call cap per run). Keep flat 1-hop reads (1–3 known files or one targeted search) on discrete tools (`read_file`, `grep`, `glob`, `list_dir`). `code` runs as the body of an `async () => { ... }` function and must `return` a JSON-serializable value. Read-only API: `alan.ns.cwd(): string`, `alan.ns.stat(path): Promise<{ path, kind, size, writable, executable }>`, `alan.ns.list(path?): Promise<Array<{ name, kind, size }>>`, `alan.ns.read(path, opts?: { offset?, maxBytes? }): Promise<string>`, `alan.ns.readJson(path, opts?: { maxBytes? }): Promise<unknown>`, `alan.ns.glob(pattern, opts?: { path?, includeHidden?, maxResults? }): Promise<string[]>`, `alan.ns.grep(pattern, opts?: { path?, glob?, maxMatches? }): Promise<Array<{ path, line, text }>>`, `alan.llm.decide({ prompt, choices }): Promise<{ choice, confidence, calibration, probabilities, model?, provider? }>` (budgeted advisory System 1 classification over `/mnt/llm/system1`, default cap 8, narrowing-only via `max_decisions`), `alan.mcp.callReadOnly(server, tool, args?): Promise<{ content, structuredContent?, isError }>` (strictly read-only `mcp2fs` queries on Host-classified `ToolCapability::Read` tools that require no human Yield, always recording `third_party_mcp` taint), `alan.log(...args): void`. Non-mutating proposals: `await alan.propose(action): Promise<{ accepted, index, kind }>` collects validated `edit_file`, `write_file`, or `mcp_call` proposals (default cap 16, narrowing-only via `max_proposals`); set `dispatch_proposals: true` to execute collected proposals through Alan's taint, policy, and HITE Yield pipeline after script completion, or omit it for preview mode. No direct writes, shell, network, env, or `eval` exist inside the worker. Alternatively, supply `file` (a `.ts` file in the current project grant containing a pure synchronous TypeScript function expression, the same source accepted by `check_command`) and `input` to run it once in a pure confined worker with no namespace, clock or randomness. Reuse the same file in `check_command` with `{file:'...'}` and examples for further composition. Add `keep_command: true` to that `file` call to also return a portable, already checked command proposal built from this run's exact source, input and measured output, with the observed example and verification outcome; nothing is installed or saved and the proposal is for review, not accepted. Inline `code`, failed, truncated or unrepresentable runs are refused without exposing source or proposal."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "anyOf": [
                {"required": ["code"]},
                {"required": ["file", "input"]}
            ],
            "properties": {
                "code": {
                    "type": "string",
                    "description": "Async TypeScript function body returning a JSON-serializable value."
                },
                "file": {
                    "type": "string",
                    "description": "Path to a .ts file in the current project grant containing a pure synchronous TypeScript function expression (same source accepted by check_command). Requires `input`. Add `keep_command: true` to keep this run as a checked command proposal."
                },
                "input": {
                    "description": "JSON value passed to the pure function when `file` is supplied. Use safe integers only.",
                    "anyOf": [
                        {"type": "null"},
                        {"type": "array", "items": {}},
                        {"type": "integer"},
                        {"type": "boolean"},
                        {"type": "string"},
                        {"type": "object"}
                    ]
                },
                "cwd": {
                    "type": "string",
                    "description": "Optional initial alan9 namespace working directory (absolute or relative to Process cwd)."
                },
                "timeout_ms": {
                    "type": "integer",
                    "description": "Optional execution timeout in milliseconds (default 10000, range 500..=30000; narrowing-only).",
                    "minimum": CodemodeLimits::MIN_TIMEOUT_MS,
                    "maximum": CodemodeLimits::MAX_TIMEOUT_MS,
                    "default": CodemodeLimits::DEFAULT_TIMEOUT_MS
                },
                "max_output_bytes": {
                    "type": "integer",
                    "description": "Optional serialized return value limit in bytes (default 16384, range 1024..=65536; narrowing-only).",
                    "minimum": CodemodeLimits::MIN_MAX_OUTPUT_BYTES,
                    "maximum": CodemodeLimits::MAX_OUTPUT_BYTES_CEILING,
                    "default": CodemodeLimits::DEFAULT_MAX_OUTPUT_BYTES
                },
                "dispatch_proposals": {
                    "type": "boolean",
                    "description": "When true, validate and dispatch collected `alan.propose(...)` actions through Alan's taint, policy, and HITE Yield pipeline after script completion. Defaults to false (preview-only mode).",
                    "default": false
                },
                "max_proposals": {
                    "type": "integer",
                    "description": "Optional maximum number of `alan.propose(...)` actions accepted in this run (default 16, hard cap 32; narrowing-only).",
                    "minimum": 0,
                    "maximum": CodemodeLimits::MAX_PROPOSALS_CEILING,
                    "default": CodemodeLimits::DEFAULT_MAX_PROPOSALS
                },
                "max_decisions": {
                    "type": "integer",
                    "description": "Optional maximum number of `alan.llm.decide(...)` System 1 evaluations in this run (default 8, hard cap 16; narrowing-only).",
                    "minimum": 0,
                    "maximum": CodemodeLimits::MAX_DECISIONS_CEILING,
                    "default": CodemodeLimits::DEFAULT_MAX_DECISIONS
                },
                "keep_command": {
                    "type": "boolean",
                    "description": "Pure `file` only. When true, also build and check a portable command proposal from this run's exact source, input and measured output, returning the proposal, the observed example and the verification outcome. Nothing is installed or saved. Refused for inline `code`, failed, truncated or unrepresentable runs.",
                    "default": false
                }
            }
        })
    }

    fn execute(&self, arguments: Value, ctx: &ToolContext) -> ToolResult {
        let tool = self.clone();
        let ctx = ctx.clone();
        Box::pin(async move {
            tool.execute_with_cancel(arguments, &ctx, CancellationToken::new())
                .await
        })
    }

    fn capability(&self, _arguments: &Value) -> ToolCapability {
        ToolCapability::Read
    }

    fn presentation_is_read_only(&self) -> bool {
        false
    }

    fn timeout_secs(&self) -> usize {
        45
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn description_guides_single_script_discovery_and_reduction() {
        let tool = CodemodeTool::new();
        let desc = tool.description();
        assert!(desc.contains("`.ts`") && !desc.contains("`.js`"));
        assert!(
            desc.contains("ONE single `codemode` call")
                && desc.contains("Promise.all")
                && desc.contains("never dump raw file contents"),
            "description must instruct models to combine discovery, parallel reads, and TypeScript reduction in one call"
        );
        assert!(
            desc.contains("Prefer `glob`/`grep`") && desc.contains("64 `aP` call cap"),
            "description must warn against manual recursive list walks under the 64-call cap"
        );
        assert!(
            desc.contains("Keep flat 1-hop reads"),
            "description must keep flat 1-hop reads on discrete tools"
        );
    }

    #[test]
    fn pure_file_mode_requires_file_input_and_safe_integers() {
        let limits = CodemodeLimits::default();
        let parsed = parse_codemode_args(
            &json!({"file": "transform.ts", "input": [1, 2, 3]}),
            &limits,
        )
        .expect("parse file mode");
        assert_eq!(parsed.file.as_deref(), Some("transform.ts"));
        assert_eq!(parsed.input, json!([1, 2, 3]));
        assert!(parsed.code.is_empty());

        let code_mode =
            parse_codemode_args(&json!({"code": "return 1;"}), &limits).expect("parse code mode");
        assert!(code_mode.file.is_none());
        assert_eq!(code_mode.code, "return 1;");

        let code_with_cwd = parse_codemode_args(
            &json!({"code": "return 1;", "cwd": "/mnt/grants/me"}),
            &limits,
        )
        .expect("code mode keeps cwd");
        assert_eq!(code_with_cwd.cwd.as_deref(), Some("/mnt/grants/me"));

        let safe = parse_codemode_args(
            &json!({"file": "transform.ts", "input": {"nested": [1, 9007199254740991i64]}}),
            &limits,
        )
        .expect("safe nested integers");
        assert_eq!(safe.input, json!({"nested": [1, 9007199254740991i64]}));

        for args in [
            json!({"file": "transform.ts"}),
            json!({"file": "transform.ts", "input": 1, "code": "return 1;"}),
            json!({"file": "transform.ts", "input": 1, "cwd": "/mnt/grants/me"}),
            json!({"code": "return 1;", "input": 1}),
            json!({"file": "transform.txt", "input": 1}),
            json!({"file": "transform.ts", "input": 1.5}),
            json!({"file": "transform.ts", "input": 9007199254740992i64}),
            json!({"file": "transform.ts", "input": {"nested": [1, 9007199254740992i64]}}),
        ] {
            assert!(
                parse_codemode_args(&args, &limits).is_err(),
                "expected invalid args for {args}"
            );
        }
    }

    #[test]
    fn keep_command_is_an_explicit_pure_file_opt_in() {
        let limits = CodemodeLimits::default();
        let kept = parse_codemode_args(
            &json!({"file": "total.ts", "input": [2, 4, 6], "keep_command": true}),
            &limits,
        )
        .expect("parse keep_command");
        assert!(kept.keep_command);
        assert_eq!(kept.file.as_deref(), Some("total.ts"));

        let ordinary =
            parse_codemode_args(&json!({"file": "total.ts", "input": [2, 4, 6]}), &limits)
                .expect("ordinary file mode");
        assert!(!ordinary.keep_command);

        let off = parse_codemode_args(
            &json!({"file": "total.ts", "input": [2, 4, 6], "keep_command": false}),
            &limits,
        )
        .expect("explicitly off");
        assert!(!off.keep_command);

        for args in [
            json!({"code": "return 1;", "keep_command": true}),
            json!({"file": "total.ts", "input": 1, "keep_command": "yes"}),
            json!({"file": "total.ts", "input": 1, "keep_command": 1}),
        ] {
            let err = match parse_codemode_args(&args, &limits) {
                Ok(_) => panic!("expected invalid args for {args}"),
                Err(err) => err,
            };
            assert_eq!(err.0, CodemodeErrorCode::InvalidArgs, "{args}: {}", err.1);
        }
    }

    #[test]
    fn keep_command_is_discoverable_from_the_tool() {
        let tool = CodemodeTool::new();
        assert!(
            tool.description().contains("keep_command: true"),
            "description must advertise the opt-in"
        );
        let schema = tool.parameters_schema();
        assert_eq!(schema["properties"]["keep_command"]["type"], "boolean");
        assert_eq!(schema["properties"]["keep_command"]["default"], false);
    }

    #[test]
    fn precise_rejects_unsafe_nested_numbers() {
        assert!(precise(&json!({"a": [1, 9007199254740991i64]})));
        assert!(!precise(&json!({"a": [1, 9007199254740992i64]})));
        assert!(!precise(&json!([1.5])));
    }

    #[tokio::test]
    async fn registry_validation_accepts_explicit_null_input_and_rejects_missing_input() {
        use std::sync::Arc;

        use alan_agent_engine::Config;
        use alan_agent_engine::tools::{ToolExecutionBinding, ToolRegistry};

        let mut registry = ToolRegistry::new();
        registry.register(CodemodeTool::new());
        let ctx = ToolContext::from_binding(
            ToolExecutionBinding::awaiting_host_projection(
                PathBuf::from("/mnt/grants/me"),
                PathBuf::from("<temp>/scratch"),
            ),
            Arc::new(Config::default()),
        );

        let accepted = registry
            .execute_with_context("codemode", json!({"file": "probe.ts", "input": null}), &ctx)
            .await
            .expect("explicit null input must pass schema validation");
        assert_eq!(accepted["success"], false, "{accepted}");
        assert_eq!(accepted["error_code"], "CODEMODE_PATH_DENIED", "{accepted}");

        let rejected = registry
            .execute_with_context("codemode", json!({"file": "probe.ts"}), &ctx)
            .await
            .expect_err("missing input must fail schema validation");
        assert!(
            rejected
                .to_string()
                .contains("Tool arguments validation failed"),
            "{rejected:#}"
        );
    }
}
