//! Deterministic direct-argv host command specification and validation for `alan workflow`.

use std::path::{Component, Path, PathBuf};
use std::process::Stdio;

use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};

use super::logs::{WorkflowRunLogEntry, is_sensitive_inline_key, scrub_and_bound_text};
use super::manifest::{WorkflowManifest, WorkflowTrustPosture};
use super::runner::{CANCELLED_EXIT_CODE, ChildWaitState, TIMEOUT_EXIT_CODE, WorkflowDryRunPlan};

pub(crate) const MAX_COMMAND_PROGRAM_BYTES: usize = 4_096;
pub(crate) const MAX_COMMAND_ARGS: usize = 128;
pub(crate) const MAX_COMMAND_ARG_BYTES: usize = 8 * 1024;
pub(crate) const MAX_COMMAND_TOTAL_ARGS_BYTES: usize = 32 * 1024;
const MAX_TARGET_SUMMARY_CHARS: usize = 96;
const MAX_COMPACT_PROGRAM_CHARS: usize = 48;

/// Direct host executable specification for deterministic (`command`) workflows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowCommandSpec {
    /// Absolute path to the host executable invoked directly without shell interpolation.
    pub program: String,
    /// Literal argv arguments passed directly to `program`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
}

impl WorkflowCommandSpec {
    /// Validate absolute program path, direct-argv bounds, and absence of control/NUL characters.
    pub fn validate(&self) -> Result<()> {
        let trimmed = self.program.trim();
        ensure!(
            !trimmed.is_empty(),
            "workflow `command.program` must not be empty"
        );
        ensure!(
            trimmed == self.program,
            "workflow `command.program` must not contain leading or trailing whitespace"
        );
        ensure!(
            self.program.len() <= MAX_COMMAND_PROGRAM_BYTES,
            "workflow `command.program` exceeds {MAX_COMMAND_PROGRAM_BYTES} bytes"
        );
        ensure!(
            !self.program.chars().any(char::is_control),
            "workflow `command.program` contains invalid control or NUL characters"
        );
        let program_path = Path::new(&self.program);
        ensure!(
            program_path.is_absolute(),
            "workflow `command.program` `{}` must be an absolute executable path (direct argv only, no shell or PATH lookup)",
            self.program
        );
        ensure!(
            !program_path
                .components()
                .any(|component| matches!(component, Component::ParentDir)),
            "workflow `command.program` `{}` must not contain `..` parent traversal segments",
            self.program
        );

        ensure!(
            self.args.len() <= MAX_COMMAND_ARGS,
            "workflow `command.args` exceeds {MAX_COMMAND_ARGS} arguments"
        );
        let mut total_arg_bytes = 0usize;
        for (idx, arg) in self.args.iter().enumerate() {
            ensure!(
                !arg.contains('\0'),
                "workflow `command.args[{idx}]` contains invalid NUL character"
            );
            ensure!(
                arg.len() <= MAX_COMMAND_ARG_BYTES,
                "workflow `command.args[{idx}]` exceeds {MAX_COMMAND_ARG_BYTES} bytes"
            );
            total_arg_bytes = total_arg_bytes.saturating_add(arg.len());
        }
        ensure!(
            total_arg_bytes <= MAX_COMMAND_TOTAL_ARGS_BYTES,
            "workflow `command.args` total size exceeds {MAX_COMMAND_TOTAL_ARGS_BYTES} bytes"
        );
        Ok(())
    }

    /// Format a compact, single-line, secret-scrubbed target summary for CLI display.
    pub fn display_target(&self) -> String {
        let mut raw = compact_program_display(&self.program);
        let mut redact_next = false;
        for arg in &self.args {
            raw.push(' ');
            if redact_next {
                raw.push_str("[REDACTED]");
                redact_next = false;
                continue;
            }
            if let Some(redacted_flag) = redact_sensitive_flag_arg(arg, &mut redact_next) {
                raw.push_str(&redacted_flag);
            } else {
                raw.push_str(arg);
            }
        }
        collapse_and_scrub(&raw, MAX_TARGET_SUMMARY_CHARS)
    }
}

/// Enforce fail-closed security and field-exclusivity invariants on a `command` workflow manifest.
pub(crate) fn validate_command_manifest(
    manifest: &WorkflowManifest,
    cmd: &WorkflowCommandSpec,
) -> Result<()> {
    ensure!(
        manifest.prompt.is_empty(),
        "workflow manifest must specify either `prompt` or `command`, not both"
    );
    ensure!(
        manifest.trust == WorkflowTrustPosture::HostAccountTrusted,
        "deterministic `command` workflows execute outside Alan's OS sandbox and require explicit `--trust host_account_trusted` (`trust = \"host_account_trusted\"`)"
    );
    cmd.validate()?;

    if manifest.model_profile.is_some() {
        bail!("workflow `model_profile` is not allowed on deterministic `command` workflows");
    }
    if !manifest.mounts.is_empty() {
        bail!("workflow `mounts` are not allowed on deterministic `command` workflows");
    }
    if !manifest.packages.is_empty() {
        bail!("workflow `packages` are not allowed on deterministic `command` workflows");
    }
    if !manifest.fileservers.is_empty() {
        bail!("workflow `fileservers` are not allowed on deterministic `command` workflows");
    }
    if manifest.cron_stream.is_some() {
        bail!("workflow `cron_stream` is not allowed on deterministic `command` workflows");
    }
    if manifest.trigger_allowlist.is_some() {
        bail!("workflow `trigger_allowlist` is not allowed on deterministic `command` workflows");
    }
    if manifest.release_gate.is_some() {
        bail!("workflow `release_gate` is not allowed on deterministic `command` workflows");
    }
    Ok(())
}

/// Format a concise, single-line target summary for any workflow (`prompt` or `command`).
pub(crate) fn format_manifest_target_summary(manifest: &WorkflowManifest) -> String {
    if let Some(cmd) = &manifest.command {
        return cmd.display_target();
    }
    if manifest.mounts.is_empty() {
        collapse_and_scrub(&manifest.prompt, MAX_TARGET_SUMMARY_CHARS)
    } else {
        let preview = collapse_and_scrub(&manifest.prompt, 36);
        format!("{preview} [mounts: {}]", manifest.mounts.join(","))
    }
}

/// Build a dry-run plan for a validated deterministic `command` workflow.
pub(crate) fn build_command_dry_run_plan(
    manifest: &WorkflowManifest,
    cmd: &WorkflowCommandSpec,
) -> WorkflowDryRunPlan {
    WorkflowDryRunPlan {
        workflow_id: manifest.id.clone(),
        mode: manifest.mode_str().to_string(),
        binary: PathBuf::from(&cmd.program),
        args: cmd.args.clone(),
        trust: manifest.trust.as_str().to_string(),
        mounts: Vec::new(),
        packages: Vec::new(),
        fileservers: Vec::new(),
        model_profile: None,
        project_key: manifest.project_key.clone(),
        timeout_secs: manifest.effective_timeout_secs(),
        ephemeral: false,
        json_stream: false,
        trigger_allowlist: None,
        release_gate: None,
        cron_stream: None,
    }
}

/// Construct the direct-argv host `tokio::process::Command` for a `command` workflow.
pub(crate) fn build_command_process(cmd: &WorkflowCommandSpec) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(&cmd.program);
    command
        .args(&cmd.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    command
}

/// Build the scrubbed, bounded [`WorkflowRunLogEntry`] for a completed `command` workflow run.
#[allow(
    clippy::too_many_arguments,
    reason = "direct field mapping into WorkflowRunLogEntry without an intermediate wrapper type"
)]
pub(crate) fn build_command_run_log_entry(
    manifest: &WorkflowManifest,
    run_id: String,
    started_at: String,
    finished_at: String,
    duration_ms: u64,
    wait_state: ChildWaitState,
    stdout_text: &str,
    stderr_text: &str,
) -> WorkflowRunLogEntry {
    let (status, exit_code, summary) = match wait_state {
        ChildWaitState::Cancelled => (
            "cancelled".to_string(),
            CANCELLED_EXIT_CODE,
            format!("workflow `{}` cancelled by termination signal", manifest.id),
        ),
        ChildWaitState::TimedOut => (
            "timed_out".to_string(),
            TIMEOUT_EXIT_CODE,
            format!(
                "workflow `{}` timed out after {}s",
                manifest.id,
                manifest.effective_timeout_secs()
            ),
        ),
        ChildWaitState::BudgetExceeded => (
            "failed".to_string(),
            1,
            format!("workflow `{}` aborted unexpectedly", manifest.id),
        ),
        ChildWaitState::Exited(raw_exit_code) => {
            let (status, summary) = summarize_command_exit(stdout_text, stderr_text, raw_exit_code);
            (status, raw_exit_code, summary)
        }
    };
    WorkflowRunLogEntry {
        run_id,
        workflow_id: manifest.id.clone(),
        started_at,
        finished_at,
        duration_ms,
        exit_code,
        status,
        summary: scrub_and_bound_text(&summary, 4_000),
        stderr_excerpt: scrub_and_bound_text(stderr_text, 2_000),
        ephemeral: false,
        trust: manifest.trust.as_str().to_string(),
        model_profile: None,
        tool_calls: 0,
        usage: None,
    }
}

/// Derive `(status, summary)` from captured stdout/stderr and exit code for a `command` run.
pub(crate) fn summarize_command_exit(
    stdout_text: &str,
    stderr_text: &str,
    exit_code: i32,
) -> (String, String) {
    let stdout_trimmed = stdout_text.trim();
    let stderr_trimmed = stderr_text.trim();
    if exit_code == 0 {
        let summary = if !stdout_trimmed.is_empty() {
            stdout_trimmed.to_string()
        } else if !stderr_trimmed.is_empty() {
            stderr_trimmed.to_string()
        } else {
            "completed".to_string()
        };
        ("completed".to_string(), summary)
    } else {
        let summary = if !stderr_trimmed.is_empty() {
            stderr_trimmed.to_string()
        } else if !stdout_trimmed.is_empty() {
            stdout_trimmed.to_string()
        } else {
            format!("exited with status {exit_code}")
        };
        ("failed".to_string(), summary)
    }
}

fn redact_sensitive_flag_arg(arg: &str, redact_next: &mut bool) -> Option<String> {
    if !arg.starts_with('-') {
        return None;
    }
    let prefix_len = arg.bytes().take_while(|b| *b == b'-').count();
    let body = &arg[prefix_len..];
    if body.is_empty() {
        return None;
    }
    if let Some(sep_idx) = body.find(['=', ':']) {
        let key = &body[..sep_idx];
        if is_sensitive_inline_key(key) {
            let sep = &body[sep_idx..=sep_idx];
            return Some(format!("{}{key}{sep}[REDACTED]", &arg[..prefix_len]));
        }
        return None;
    }
    if is_sensitive_inline_key(body) {
        *redact_next = true;
    }
    None
}

fn compact_program_display(program: &str) -> String {
    if program.chars().count() <= MAX_COMPACT_PROGRAM_CHARS {
        return program.to_string();
    }
    let path = Path::new(program);
    match (
        path.parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str()),
        path.file_name().and_then(|n| n.to_str()),
    ) {
        (Some(parent), Some(name)) => format!("…/{parent}/{name}"),
        (None, Some(name)) => format!("…/{name}"),
        _ => program.to_string(),
    }
}

fn collapse_and_scrub(raw: &str, max_chars: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    scrub_and_bound_text(&collapsed, max_chars)
}
