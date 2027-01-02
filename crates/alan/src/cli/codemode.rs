//! CLI `--json` parity commands for `codemode` Action Evaluation Manifest inspection,
//! sanitized offline `Example` capture, and zero-LLM `FixtureNamespace` replay/diff.

use std::path::{Path, PathBuf};

use alan_agent_engine::tools::CancellationToken;
use alan_tools::codemode::{
    CodemodeDiffReport, CodemodeExample, CodemodeReplayReport, CodemodeTool, offline_replay_limits,
};
use anyhow::Result;
use clap::{Args, Subcommand};
use serde::Serialize;
use serde_json::json;

use super::codemode_capture::{CaptureOutput, InspectOutput, execute_capture, execute_inspect};
use super::encode_cli_json;

/// Arguments for `alan codemode`.
#[derive(Args, Debug, Clone)]
pub struct CodemodeArgs {
    #[command(subcommand)]
    pub action: CodemodeAction,
}

/// Supported `alan codemode` subcommands.
#[derive(Subcommand, Debug, Clone)]
pub enum CodemodeAction {
    /// Inspect durable `codemode` Action Evaluation Manifest(s) from a rollout, live instance, or JSON file.
    Inspect(InspectArgs),
    /// Capture sanitized read-only `aP` input snapshots and an explicitly attributed expectation into an offline `Example`.
    Capture(CaptureArgs),
    /// Compare baseline and draft async `aP` TypeScript revisions offline against frozen `Example` fixture(s).
    Diff(DiffArgs),
    /// Replay one async `aP` TypeScript revision offline against frozen `Example` fixture(s) and check expectations.
    Replay(ReplayArgs),
}

/// Arguments for `alan codemode inspect`.
#[derive(Args, Debug, Clone)]
pub struct InspectArgs {
    /// Action ID (`a0`) or namespace path (`/agent/root/actions/a0`); omit to list all `codemode` Actions.
    #[arg(long, value_name = "ACTION_REF")]
    pub action: Option<String>,
    /// Offline rollout JSONL file containing durable `agent_action_v1` records.
    #[arg(long, value_name = "PATH", conflicts_with = "file")]
    pub rollout: Option<PathBuf>,
    /// Standalone Action `result` JSON file or `CodemodeEvaluationManifest` JSON file.
    #[arg(long, value_name = "PATH")]
    pub file: Option<PathBuf>,
    /// Live Alan instance runtime directory (overrides `ALAN_INSTANCE_RUNTIME_DIR`).
    #[arg(long = "runtime-dir", value_name = "PATH")]
    pub runtime_dir: Option<PathBuf>,
    /// Target Agent Process path when inspecting a live instance.
    #[arg(long, value_name = "PATH", default_value = "/agent/root")]
    pub target: String,
    /// Emit structured JSON (compact on pipes, pretty on TTY).
    #[arg(long)]
    pub json: bool,
}

/// Arguments for `alan codemode capture`.
#[derive(Args, Debug, Clone)]
pub struct CaptureArgs {
    /// Action ID or namespace path whose observed inputs supply default capture paths.
    #[arg(long, value_name = "ACTION_REF")]
    pub action: Option<String>,
    /// Offline rollout JSONL file containing durable `agent_action_v1` records.
    #[arg(long, value_name = "PATH", conflicts_with = "manifest")]
    pub rollout: Option<PathBuf>,
    /// Standalone Action `result` or `CodemodeEvaluationManifest` JSON file.
    #[arg(long, value_name = "PATH")]
    pub manifest: Option<PathBuf>,
    /// Live Alan instance runtime directory (overrides `ALAN_INSTANCE_RUNTIME_DIR`).
    #[arg(long = "runtime-dir", value_name = "PATH")]
    pub runtime_dir: Option<PathBuf>,
    /// Target Agent Process path when capturing from a live instance.
    #[arg(long, value_name = "PATH", default_value = "/agent/root")]
    pub target: String,
    /// Override canonical `aP` working directory for the captured Example.
    #[arg(long, value_name = "AP_PATH")]
    pub cwd: Option<String>,
    /// Explicit canonical `aP` input path(s) to snapshot (repeatable).
    #[arg(long = "path", value_name = "AP_PATH")]
    pub paths: Vec<String>,
    /// Local read-only directory mapping `<AP_PREFIX>=<HOST_DIR>` for offline capture (repeatable).
    #[arg(long = "mount", value_name = "AP_PREFIX=HOST_DIR")]
    pub mounts: Vec<String>,
    /// Direct file mapping `<AP_PATH>=<HOST_FILE>` for offline capture (repeatable).
    #[arg(long = "input", value_name = "AP_PATH=HOST_FILE")]
    pub inputs: Vec<String>,
    /// Human-readable fixture name.
    #[arg(long, value_name = "NAME")]
    pub name: Option<String>,
    /// Required explicit attribution for who supplied or accepted the expectation (ADR-0077).
    #[arg(long = "supplied-by", value_name = "ATTRIBUTION")]
    pub supplied_by: Option<String>,
    /// Expected return value (inline JSON or `@path`).
    #[arg(long = "expect-value", value_name = "JSON_OR_@PATH")]
    pub expect_value: Option<String>,
    /// Expected `alan.propose(...)` array (inline JSON array or `@path`).
    #[arg(long = "expect-proposals", value_name = "JSON_OR_@PATH")]
    pub expect_proposals: Option<String>,
    /// Expected `CODEMODE_*` error code (sets `expect_success = false`).
    #[arg(long = "expect-error-code", value_name = "ERROR_CODE")]
    pub expect_error_code: Option<String>,
    /// Full `ExampleExpectation` object (inline JSON or `@path`).
    #[arg(long, value_name = "JSON_OR_@PATH")]
    pub expectation: Option<String>,
    /// Optional invariant note stored with the expectation.
    #[arg(long, value_name = "TEXT")]
    pub notes: Option<String>,
    /// Output JSON file path (writes atomically; prints fixture to stdout when omitted).
    #[arg(short = 'o', long, value_name = "PATH")]
    pub output: Option<PathBuf>,
    /// Emit structured JSON summary (compact on pipes, pretty on TTY).
    #[arg(long)]
    pub json: bool,
}

/// Arguments for `alan codemode diff`.
#[derive(Args, Debug, Clone)]
pub struct DiffArgs {
    /// Path to baseline async `aP` TypeScript script file.
    #[arg(long, value_name = "PATH", conflicts_with = "baseline_code")]
    pub baseline: Option<PathBuf>,
    /// Inline baseline async `aP` TypeScript source.
    #[arg(long = "baseline-code", value_name = "TS_CODE")]
    pub baseline_code: Option<String>,
    /// Path to draft async `aP` TypeScript script file.
    #[arg(long, value_name = "PATH", conflicts_with = "draft_code")]
    pub draft: Option<PathBuf>,
    /// Inline draft async `aP` TypeScript source.
    #[arg(long = "draft-code", value_name = "TS_CODE")]
    pub draft_code: Option<String>,
    /// Frozen `Example` fixture file or directory of `*.json` fixtures (repeatable).
    #[arg(long = "example", value_name = "PATH", required = true)]
    pub examples: Vec<PathBuf>,
    /// Optional narrowing-only execution timeout in milliseconds (`500..=30000`).
    #[arg(long = "timeout-ms", value_name = "MS")]
    pub timeout_ms: Option<u64>,
    /// Optional narrowing-only serialized return limit in bytes (`1024..=65536`).
    #[arg(long = "max-output-bytes", value_name = "BYTES")]
    pub max_output_bytes: Option<usize>,
    /// Exit non-zero if the draft fails any frozen Example expectation.
    #[arg(long)]
    pub check: bool,
    /// Emit deterministic structured JSON diff (compact on pipes, pretty on TTY).
    #[arg(long)]
    pub json: bool,
}

/// Arguments for `alan codemode replay`.
#[derive(Args, Debug, Clone)]
pub struct ReplayArgs {
    /// Path to async `aP` TypeScript script file.
    #[arg(long, value_name = "PATH", conflicts_with = "code")]
    pub script: Option<PathBuf>,
    /// Inline async `aP` TypeScript source.
    #[arg(long, value_name = "TS_CODE")]
    pub code: Option<String>,
    /// Frozen `Example` fixture file or directory of `*.json` fixtures (repeatable).
    #[arg(long = "example", value_name = "PATH", required = true)]
    pub examples: Vec<PathBuf>,
    /// Optional narrowing-only execution timeout in milliseconds (`500..=30000`).
    #[arg(long = "timeout-ms", value_name = "MS")]
    pub timeout_ms: Option<u64>,
    /// Optional narrowing-only serialized return limit in bytes (`1024..=65536`).
    #[arg(long = "max-output-bytes", value_name = "BYTES")]
    pub max_output_bytes: Option<usize>,
    /// Exit non-zero if any frozen Example expectation fails.
    #[arg(long)]
    pub check: bool,
    /// Emit deterministic structured JSON report (compact on pipes, pretty on TTY).
    #[arg(long)]
    pub json: bool,
}

/// Structured CLI error ensuring `--json` parity on every failure path.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct CliError {
    pub(crate) error_code: &'static str,
    pub(crate) message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) remediation: Option<&'static str>,
}

impl CliError {
    pub(crate) fn new(
        error_code: &'static str,
        message: impl Into<String>,
        remediation: Option<&'static str>,
    ) -> Self {
        Self {
            error_code,
            message: message.into(),
            remediation,
        }
    }

    pub(crate) fn invalid_args(
        message: impl Into<String>,
        remediation: Option<&'static str>,
    ) -> Self {
        Self::new("CODEMODE_INVALID_ARGS", message, remediation)
    }

    pub(crate) fn io(message: impl Into<String>) -> Self {
        Self::new("CODEMODE_IO_ERROR", message, None)
    }
}

/// Execute `alan codemode ...`.
pub async fn run(args: CodemodeArgs) -> Result<()> {
    let json_mode = match &args.action {
        CodemodeAction::Inspect(a) => a.json,
        CodemodeAction::Capture(a) => a.json,
        CodemodeAction::Diff(a) => a.json,
        CodemodeAction::Replay(a) => a.json,
    };

    match args.action {
        CodemodeAction::Inspect(inspect_args) => match execute_inspect(&inspect_args).await {
            Ok(output) => {
                if inspect_args.json {
                    println!("{}", encode_cli_json(&output)?);
                } else {
                    print_inspect_human(&output);
                }
            }
            Err(err) => return finish_cli_error(err, json_mode),
        },
        CodemodeAction::Capture(capture_args) => match execute_capture(&capture_args).await {
            Ok(output) => {
                if capture_args.json {
                    println!("{}", encode_cli_json(&output)?);
                } else {
                    print_capture_human(&output)?;
                }
            }
            Err(err) => return finish_cli_error(err, json_mode),
        },
        CodemodeAction::Diff(diff_args) => match execute_diff(&diff_args).await {
            Ok(report) => {
                if diff_args.json {
                    println!("{}", encode_cli_json(&report)?);
                } else {
                    print_diff_human(&report);
                }
                if diff_args.check
                    && report.summary.draft_passed_expectations < report.summary.total_examples
                {
                    std::process::exit(1);
                }
            }
            Err(err) => return finish_cli_error(err, json_mode),
        },
        CodemodeAction::Replay(replay_args) => match execute_replay(&replay_args).await {
            Ok(report) => {
                if replay_args.json {
                    println!("{}", encode_cli_json(&report)?);
                } else {
                    print_replay_human(&report);
                }
                if replay_args.check && !report.all_expectations_matched {
                    std::process::exit(1);
                }
            }
            Err(err) => return finish_cli_error(err, json_mode),
        },
    }
    Ok(())
}

fn finish_cli_error(err: CliError, json_mode: bool) -> Result<()> {
    if json_mode {
        let mut envelope = json!({
            "ok": false,
            "error_code": err.error_code,
            "message": err.message,
        });
        if let Some(remediation) = err.remediation {
            envelope["remediation"] = json!(remediation);
        }
        println!("{}", encode_cli_json(&envelope)?);
        std::process::exit(1);
    }
    if let Some(remediation) = err.remediation {
        anyhow::bail!(
            "{}: {}\nRemediation: {remediation}",
            err.error_code,
            err.message
        );
    }
    anyhow::bail!("{}: {}", err.error_code, err.message);
}

async fn execute_diff(args: &DiffArgs) -> Result<CodemodeDiffReport, CliError> {
    let baseline = load_script_source(
        args.baseline.as_deref(),
        args.baseline_code.as_deref(),
        "--baseline",
        "--baseline-code",
    )?;
    let draft = load_script_source(
        args.draft.as_deref(),
        args.draft_code.as_deref(),
        "--draft",
        "--draft-code",
    )?;
    let examples = load_examples(&args.examples)?;
    let limits = offline_replay_limits(args.timeout_ms, args.max_output_bytes);
    let tool = CodemodeTool::new().with_limits(limits);
    tool.diff_revisions(&baseline, &draft, &examples, CancellationToken::new())
        .await
        .map_err(|e| CliError::new("CODEMODE_DIFF_FAILED", e.to_string(), None))
}

async fn execute_replay(args: &ReplayArgs) -> Result<CodemodeReplayReport, CliError> {
    let script = load_script_source(
        args.script.as_deref(),
        args.code.as_deref(),
        "--script",
        "--code",
    )?;
    let examples = load_examples(&args.examples)?;
    let limits = offline_replay_limits(args.timeout_ms, args.max_output_bytes);
    let tool = CodemodeTool::new().with_limits(limits);
    tool.replay_examples(&script, &examples, CancellationToken::new())
        .await
        .map_err(|e| CliError::new("CODEMODE_REPLAY_FAILED", e.to_string(), None))
}

fn load_script_source(
    file: Option<&Path>,
    inline: Option<&str>,
    file_flag: &str,
    code_flag: &str,
) -> Result<String, CliError> {
    match (file, inline) {
        (Some(path), None) => std::fs::read_to_string(path)
            .map_err(|e| CliError::io(format!("read `{file_flag}` `{}`: {e}", path.display()))),
        (None, Some(code)) if !code.trim().is_empty() => Ok(code.to_string()),
        (None, Some(_)) => Err(CliError::invalid_args(
            format!("`{code_flag}` must not be empty"),
            None,
        )),
        _ => Err(CliError::invalid_args(
            format!("provide either `{file_flag} <PATH>` or `{code_flag} <TS_CODE>`"),
            None,
        )),
    }
}

fn load_examples(paths: &[PathBuf]) -> Result<Vec<CodemodeExample>, CliError> {
    let mut files = Vec::new();
    for path in paths {
        if path.is_dir() {
            let mut dir_files = Vec::new();
            let entries = std::fs::read_dir(path).map_err(|e| {
                CliError::io(format!("read example directory `{}`: {e}", path.display()))
            })?;
            for entry in entries {
                let entry = entry.map_err(|e| CliError::io(e.to_string()))?;
                let candidate = entry.path();
                if candidate.is_file()
                    && candidate.extension().and_then(|ext| ext.to_str()) == Some("json")
                {
                    dir_files.push(candidate);
                }
            }
            dir_files.sort();
            files.extend(dir_files);
        } else {
            files.push(path.clone());
        }
    }
    if files.is_empty() {
        return Err(CliError::invalid_args(
            "no `.json` example fixtures found",
            Some("Pass one or more `--example <FILE.json>` paths."),
        ));
    }
    let mut examples = Vec::with_capacity(files.len());
    for file in files {
        let raw = std::fs::read_to_string(&file)
            .map_err(|e| CliError::io(format!("read example `{}`: {e}", file.display())))?;
        let mut example: CodemodeExample = serde_json::from_str(&raw).map_err(|e| {
            CliError::invalid_args(
                format!("parse example `{}`: {e}", file.display()),
                Some("Ensure the fixture matches `CodemodeExample` schema_version 1 with non-empty `expectation.supplied_by`."),
            )
        })?;
        if example.name.is_none() {
            example.name = file
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string);
        }
        example.validate().map_err(|e| {
            CliError::invalid_args(format!("invalid example `{}`: {e}", file.display()), None)
        })?;
        examples.push(example);
    }
    Ok(examples)
}

fn print_inspect_human(output: &InspectOutput) {
    match output {
        InspectOutput::Manifest { record } => {
            let m = &record.manifest;
            println!("action: {}", record.action_ref);
            println!("script_sha256: {}", m.script_sha256);
            if let Some(src) = &m.source_ref {
                println!("source_ref: {src}");
            }
            println!("cwd: {}", m.cwd);
            println!(
                "outcome: {} (ap_calls={}, bytes_read={}, decisions_used={}, proposals={})",
                if m.success { "ok" } else { "failed" },
                m.stats.ap_calls,
                m.stats.bytes_read,
                m.stats.decisions_used,
                m.stats.proposals_emitted
            );
            println!(
                "tainted: {} (observed_inputs={}{})",
                m.tainted,
                m.observed_inputs.len(),
                if m.observed_inputs_truncated { "+" } else { "" }
            );
        }
        InspectOutput::List { actions } => {
            if actions.is_empty() {
                println!("No codemode Actions with evaluation manifests found.");
                return;
            }
            for item in actions {
                println!(
                    "{}\t{}\t{}\tinputs={}\ttainted={}",
                    item.action_id,
                    if item.success { "ok" } else { "failed" },
                    &item.script_sha256[..item.script_sha256.len().min(12)],
                    item.observed_input_count,
                    item.tainted
                );
            }
        }
    }
}

fn print_capture_human(output: &CaptureOutput) -> Result<()> {
    if let Some(dest) = &output.output_path {
        println!(
            "Captured example to {dest} (inputs={}, gaps={}, redactions={}, supplied_by={})",
            output.input_count, output.gap_count, output.redaction_count, output.supplied_by
        );
    } else {
        println!("{}", serde_json::to_string_pretty(&output.example)?);
    }
    Ok(())
}

fn print_diff_human(report: &CodemodeDiffReport) {
    println!(
        "Offline diff (zero live mounts, zero network, zero LLM): {}/{} changed, draft expectations {}/{} passed, type_errors={}",
        report.summary.changed_examples,
        report.summary.total_examples,
        report.summary.draft_passed_expectations,
        report.summary.total_examples,
        report.summary.draft_type_errors
    );
    for ex in &report.examples {
        let label = ex.example_name.as_deref().unwrap_or("<unnamed>");
        println!(
            "- {label}: changed={} value_diffs={} proposal_diffs={} draft_ok={} draft_expected={}",
            ex.changed,
            ex.value_diffs.len(),
            ex.proposal_diffs.len(),
            ex.draft.success,
            ex.draft_expectation.matched
        );
    }
}

fn print_replay_human(report: &CodemodeReplayReport) {
    println!(
        "Offline replay (zero live mounts, zero network, zero LLM): {}/{} expectations passed, type_errors={}",
        report.summary.passed_expectations,
        report.summary.total_examples,
        report.summary.type_errors
    );
    for ex in &report.examples {
        let label = ex.example_name.as_deref().unwrap_or("<unnamed>");
        println!(
            "- {label}: ok={} expected={} (supplied_by={}) ap_calls={} bytes_read={}",
            ex.outcome.success,
            ex.expectation_check.matched,
            ex.expectation_check.supplied_by,
            ex.outcome.stats.ap_calls,
            ex.outcome.stats.bytes_read
        );
    }
}
