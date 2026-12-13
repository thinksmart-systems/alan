//! Project binding, ledger status, and workflow inbox CLI (`alan project ...`).

use std::path::{Path, PathBuf};

use alan_agent_engine::{
    InboxDigestEntry, InboxDigestStatus, ProjectBinding, WorkstreamCounts, WorkstreamPersistence,
    WorkstreamRecord, WorkstreamState, WorkstreamWriteMode, archive_workstream_with_lease,
    bind_project_dir, list_inbox_digests, list_project_bindings, list_unread_inbox_digests,
    load_project_ledger, mark_all_inbox_digests_digested, mark_inbox_digest_digested,
    resolve_bound_project, unbind_project_by_key, unbind_project_dir, upsert_workstream,
};
use alan_os_host::SystemStorePaths;
use anyhow::{Context, Result, ensure};
use clap::{Args, Subcommand, ValueEnum};
use serde::Serialize;

/// Top-level arguments for `alan project`.
#[derive(Debug, Args)]
pub struct ProjectArgs {
    /// Project subcommand to run.
    #[command(subcommand)]
    pub action: ProjectAction,
}

/// Supported `alan project` subcommands.
#[derive(Debug, Subcommand)]
pub enum ProjectAction {
    /// Explicitly bind a directory to a System Store project key (never infers from Git remotes)
    Bind {
        /// Target directory path to bind (defaults to current working directory)
        #[arg(value_name = "PATH")]
        path: Option<PathBuf>,
        /// Optional saved Host Mount grant reference (`grant_ref`)
        #[arg(long = "grant", value_name = "GRANT_ID")]
        grant_ref: Option<String>,
        /// Emit structured JSON instead of plain text
        #[arg(long)]
        json: bool,
    },
    /// Show the bound project key, active/idle/archived workstream counts, and unread inbox count
    Status {
        /// Target directory path to inspect (defaults to current working directory)
        #[arg(value_name = "PATH")]
        path: Option<PathBuf>,
        /// Emit structured JSON instead of plain text
        #[arg(long)]
        json: bool,
    },
    /// List workflow inbox digests or acknowledge entries as digested
    Inbox {
        /// Target directory path to inspect (defaults to current working directory)
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
        /// Refuse to read or acknowledge a different project after a binding change
        #[arg(long, value_name = "PROJECT_KEY")]
        expect_project: Option<String>,
        /// Mark a single unread digest as digested by `run_id`
        #[arg(long, value_name = "RUN_ID", conflicts_with = "ack_all")]
        ack: Option<String>,
        /// Mark all unread digests for the bound project as digested
        #[arg(long = "ack-all", conflicts_with = "ack")]
        ack_all: bool,
        /// Include already-digested entries when listing
        #[arg(long)]
        all: bool,
        /// Emit structured JSON instead of plain text
        #[arg(long)]
        json: bool,
    },
    /// List all bound projects and their active workstreams
    List {
        /// Emit structured JSON instead of plain text
        #[arg(long)]
        json: bool,
    },
    /// List, create, or archive workstreams for a bound project
    Streams {
        /// Target directory path inside a bound project (defaults to current working directory)
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
        /// Create a new workstream with this kebab-case name
        #[arg(long, value_name = "NAME", conflicts_with = "archive")]
        create: Option<String>,
        /// Workstream goal/scope summary (required with --create)
        #[arg(long, value_name = "SCOPE")]
        scope: Option<String>,
        /// Workstream persistence lifetime when creating
        #[arg(long, value_enum, default_value_t = CliWorkstreamPersistence::Persistent)]
        persistence: CliWorkstreamPersistence,
        /// Workstream write/isolation mode when creating
        #[arg(long = "write-mode", value_enum, default_value_t = CliWorkstreamWriteMode::ReadOnly)]
        write_mode: CliWorkstreamWriteMode,
        /// Archive an existing workstream by name
        #[arg(long, value_name = "NAME", conflicts_with = "create")]
        archive: Option<String>,
        /// Include archived workstreams when listing
        #[arg(long)]
        all: bool,
        /// Emit structured JSON instead of plain text
        #[arg(long)]
        json: bool,
    },
    /// Remove an explicit project binding from the System Store (does not delete workspace files)
    Unbind {
        /// Target bound directory path to unbind (defaults to current working directory unless --key is set)
        #[arg(value_name = "PATH", conflicts_with = "project_key")]
        path: Option<PathBuf>,
        /// Explicit System Store project key to unbind (useful when the directory no longer exists)
        #[arg(long = "key", value_name = "PROJECT_KEY", conflicts_with = "path")]
        project_key: Option<String>,
        /// Emit structured JSON instead of plain text
        #[arg(long)]
        json: bool,
    },
}

/// CLI flag values for workstream persistence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CliWorkstreamPersistence {
    Persistent,
    #[value(name = "one-off")]
    OneOff,
}

impl From<CliWorkstreamPersistence> for WorkstreamPersistence {
    fn from(value: CliWorkstreamPersistence) -> Self {
        match value {
            CliWorkstreamPersistence::Persistent => Self::Persistent,
            CliWorkstreamPersistence::OneOff => Self::OneOff,
        }
    }
}

/// CLI flag values for workstream write mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CliWorkstreamWriteMode {
    #[value(name = "read-only")]
    ReadOnly,
    #[value(name = "shared-queue")]
    SharedQueue,
    Worktree,
}

impl From<CliWorkstreamWriteMode> for WorkstreamWriteMode {
    fn from(value: CliWorkstreamWriteMode) -> Self {
        match value {
            CliWorkstreamWriteMode::ReadOnly => Self::ReadOnly,
            CliWorkstreamWriteMode::SharedQueue => Self::SharedQueue,
            CliWorkstreamWriteMode::Worktree => Self::Worktree,
        }
    }
}

/// Single bound project entry for `alan project list --json`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProjectListEntry {
    pub project_key: String,
    pub canonical_root_path: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grant_ref: Option<String>,
    pub counts: WorkstreamCounts,
    pub active_non_archived: usize,
    pub unread_inbox_count: usize,
    pub streams: Vec<WorkstreamRecord>,
}

/// Structured output for `alan project list --json`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProjectListReport {
    pub projects: Vec<ProjectListEntry>,
}

/// Structured output for `alan project streams --json`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProjectStreamsReport {
    pub project_key: String,
    pub canonical_root_path: PathBuf,
    pub counts: WorkstreamCounts,
    pub streams: Vec<WorkstreamRecord>,
}

/// Structured output for `alan project status --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectStatusReport {
    pub project_key: String,
    pub canonical_root_path: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grant_ref: Option<String>,
    pub counts: WorkstreamCounts,
    pub active_non_archived: usize,
    pub unread_inbox_count: usize,
}

/// Structured output for `alan project inbox --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectInboxReport {
    pub project_key: String,
    pub unread_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acknowledged_count: Option<usize>,
    pub entries: Vec<InboxDigestEntry>,
}

/// Structured output for `alan project unbind --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectUnbindReport {
    pub project_key: String,
    pub canonical_root_path: PathBuf,
    pub unbound: bool,
}

/// Entrypoint for `alan project ...` against the current System Store.
pub fn run(args: ProjectArgs) -> Result<()> {
    alan_os_host::installation::validate_current_invocation()?;
    let _installation_access = alan_os_host::installation::InstallationPaths::detect()?.access()?;
    let system = SystemStorePaths::detect()?;
    let projects_root = system.projects()?;
    let cwd = std::env::current_dir().context("resolve current working directory")?;
    let out = run_with_projects_root(&projects_root, &cwd, args)?;
    print!("{out}");
    Ok(())
}

/// Execute `alan project` against an explicit `projects_root` and working directory.
pub fn run_with_projects_root(
    projects_root: &Path,
    cwd: &Path,
    args: ProjectArgs,
) -> Result<String> {
    match args.action {
        ProjectAction::Bind {
            path,
            grant_ref,
            json,
        } => {
            let target = resolve_target_dir(cwd, path.as_deref())?;
            if let Some(ref grant) = grant_ref {
                super::workflow::validate_mount_grant_id(grant.trim())?;
            }
            let binding = bind_project_dir(projects_root, &target, grant_ref)?;
            format_bind_output(&binding, json)
        }
        ProjectAction::Status { path, json } => {
            let target = resolve_target_dir(cwd, path.as_deref())?;
            let binding = require_bound_project(projects_root, &target)?;
            let ledger = load_project_ledger(projects_root, &binding.project_key)?;
            let counts = ledger.counts();
            let unread = list_unread_inbox_digests(projects_root, &binding.project_key)?;
            let report = ProjectStatusReport {
                project_key: binding.project_key,
                canonical_root_path: binding.canonical_root_path,
                grant_ref: binding.grant_ref,
                counts,
                active_non_archived: counts.active_non_archived(),
                unread_inbox_count: unread.len(),
            };
            format_status_output(&report, json)
        }
        ProjectAction::Inbox {
            path,
            expect_project,
            ack,
            ack_all,
            all,
            json,
        } => {
            let target = resolve_target_dir(cwd, path.as_deref())?;
            let binding = require_bound_project(projects_root, &target)?;
            ensure!(
                expect_project
                    .as_ref()
                    .is_none_or(|key| key == &binding.project_key),
                "Inbox project changed. Refresh the project before retrying."
            );
            if let Some(run_id) = ack {
                let entry =
                    mark_inbox_digest_digested(projects_root, &binding.project_key, run_id.trim())?;
                let unread_count =
                    list_unread_inbox_digests(projects_root, &binding.project_key)?.len();
                let report = ProjectInboxReport {
                    project_key: binding.project_key,
                    unread_count,
                    acknowledged_count: Some(1),
                    entries: vec![entry],
                };
                format_inbox_ack_output(&report, json)
            } else if ack_all {
                let entries = mark_all_inbox_digests_digested(projects_root, &binding.project_key)?;
                let unread_count =
                    list_unread_inbox_digests(projects_root, &binding.project_key)?.len();
                let report = ProjectInboxReport {
                    project_key: binding.project_key,
                    unread_count,
                    acknowledged_count: Some(entries.len()),
                    entries,
                };
                format_inbox_ack_output(&report, json)
            } else {
                let entries = if all {
                    list_inbox_digests(projects_root, &binding.project_key)?
                } else {
                    list_unread_inbox_digests(projects_root, &binding.project_key)?
                };
                let unread_count = if all {
                    entries
                        .iter()
                        .filter(|entry| entry.digested_at.is_none())
                        .count()
                } else {
                    entries.len()
                };
                let report = ProjectInboxReport {
                    project_key: binding.project_key,
                    unread_count,
                    acknowledged_count: None,
                    entries,
                };
                format_inbox_list_output(&report, all, json)
            }
        }
        ProjectAction::List { json } => {
            let mut bindings = list_project_bindings(projects_root)?;
            bindings.sort_by(|a, b| a.canonical_root_path.cmp(&b.canonical_root_path));
            let mut projects = Vec::with_capacity(bindings.len());
            for binding in bindings {
                let ledger = load_project_ledger(projects_root, &binding.project_key)?;
                let counts = ledger.counts();
                let unread = list_unread_inbox_digests(projects_root, &binding.project_key)?;
                let streams = ledger.active_streams().into_iter().cloned().collect();
                projects.push(ProjectListEntry {
                    project_key: binding.project_key,
                    canonical_root_path: binding.canonical_root_path,
                    grant_ref: binding.grant_ref,
                    counts,
                    active_non_archived: counts.active_non_archived(),
                    unread_inbox_count: unread.len(),
                    streams,
                });
            }
            format_list_output(&ProjectListReport { projects }, json)
        }
        ProjectAction::Streams {
            path,
            create,
            scope,
            persistence,
            write_mode,
            archive,
            all,
            json,
        } => {
            let target = resolve_target_dir(cwd, path.as_deref())?;
            let binding = require_bound_project(projects_root, &target)?;
            if let Some(name) = create {
                let name = name.trim();
                ensure!(!name.is_empty(), "workstream name must not be empty");
                let scope_text = scope
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("--scope is required with --create"))?;
                let _lease = alan_agent_engine::StreamLeaseGuard::for_interactive_edit(
                    projects_root,
                    &binding.project_key,
                    name,
                )?;
                let existing = load_project_ledger(projects_root, &binding.project_key)?;
                ensure!(
                    existing.find_stream(name).is_none()
                        && alan_agent_engine::load_workstream_record(
                            projects_root,
                            &binding.project_key,
                            name
                        )?
                        .is_none(),
                    "workstream `{name}` already exists in project `{}`",
                    binding.project_key
                );
                let mut record = WorkstreamRecord::new(name, scope_text, persistence.into());
                record.state = WorkstreamState::Idle;
                record.write_mode = write_mode.into();
                upsert_workstream(projects_root, &binding.project_key, record)?;
            } else if let Some(name) = archive {
                let name = name.trim();
                ensure!(!name.is_empty(), "workstream name must not be empty");
                archive_workstream_with_lease(projects_root, &binding.project_key, name, None)?;
            }
            let ledger = load_project_ledger(projects_root, &binding.project_key)?;
            let counts = ledger.counts();
            let mut streams: Vec<WorkstreamRecord> =
                ledger.active_streams().into_iter().cloned().collect();
            if all {
                streams.extend(ledger.archived_streams().into_iter().cloned());
            }
            let report = ProjectStreamsReport {
                project_key: binding.project_key,
                canonical_root_path: binding.canonical_root_path,
                counts,
                streams,
            };
            format_streams_output(&report, json)
        }
        ProjectAction::Unbind {
            path,
            project_key,
            json,
        } => {
            let removed = if let Some(key) = project_key {
                let trimmed = key.trim();
                unbind_project_by_key(projects_root, trimmed)?
                    .with_context(|| format!("project key `{trimmed}` is not bound"))?
            } else {
                let target = match path.as_deref() {
                    Some(p) if p.is_absolute() => p.to_path_buf(),
                    Some(p) => cwd.join(p),
                    None => cwd.to_path_buf(),
                };
                unbind_project_dir(projects_root, &target)?.with_context(|| {
                    format!(
                        "directory `{}` is not explicitly bound to an Alan project",
                        target.display()
                    )
                })?
            };
            let report = ProjectUnbindReport {
                project_key: removed.project_key,
                canonical_root_path: removed.canonical_root_path,
                unbound: true,
            };
            format_unbind_output(&report, json)
        }
    }
}

fn format_unbind_output(report: &ProjectUnbindReport, json: bool) -> Result<String> {
    if json {
        return Ok(format!("{}\n", serde_json::to_string_pretty(report)?));
    }
    Ok(format!(
        "Unbound {} ({})\n",
        report.project_key,
        report.canonical_root_path.display()
    ))
}

fn resolve_target_dir(cwd: &Path, path: Option<&Path>) -> Result<PathBuf> {
    let candidate = match path {
        Some(path) if path.is_absolute() => path.to_path_buf(),
        Some(path) => cwd.join(path),
        None => cwd.to_path_buf(),
    };
    let meta = std::fs::metadata(&candidate)
        .with_context(|| format!("inspect project directory {}", candidate.display()))?;
    ensure!(
        meta.is_dir(),
        "project path is not a directory: {}",
        candidate.display()
    );
    Ok(candidate)
}

fn require_bound_project(projects_root: &Path, target: &Path) -> Result<ProjectBinding> {
    resolve_bound_project(projects_root, target)?.with_context(|| {
        format!(
            "directory `{}` is not explicitly bound to an Alan project; run `alan project bind` to bind it",
            target.display()
        )
    })
}

fn format_bind_output(binding: &ProjectBinding, json: bool) -> Result<String> {
    if json {
        return Ok(format!("{}\n", serde_json::to_string_pretty(binding)?));
    }
    Ok(format!(
        "bound project `{}` -> {}\n  grant_ref: {}\n  created_at: {}\n",
        binding.project_key,
        binding.canonical_root_path.display(),
        binding.grant_ref.as_deref().unwrap_or("none"),
        binding.created_at
    ))
}

fn format_status_output(report: &ProjectStatusReport, json: bool) -> Result<String> {
    if json {
        return Ok(format!("{}\n", serde_json::to_string_pretty(report)?));
    }
    Ok(format!(
        "project_key: {}\nroot: {}\ngrant_ref: {}\nworkstreams: {} active ({} running, {} idle, {} paused_error), {} archived\nunread_inbox: {}\n",
        report.project_key,
        report.canonical_root_path.display(),
        report.grant_ref.as_deref().unwrap_or("none"),
        report.active_non_archived,
        report.counts.running,
        report.counts.idle,
        report.counts.paused_error,
        report.counts.archived,
        report.unread_inbox_count
    ))
}

fn format_inbox_ack_output(report: &ProjectInboxReport, json: bool) -> Result<String> {
    if json {
        return Ok(format!("{}\n", serde_json::to_string_pretty(report)?));
    }
    let acked = report.acknowledged_count.unwrap_or(report.entries.len());
    if acked == 0 {
        return Ok(format!(
            "No unread inbox digests to acknowledge for project `{}`.\n",
            report.project_key
        ));
    }
    let mut out = format!(
        "Acknowledged {} inbox digest(s) for project `{}` ({} unread remaining):\n",
        acked, report.project_key, report.unread_count
    );
    for entry in &report.entries {
        out.push_str(&format!(
            "  {}  workflow={}  digested_at={}\n",
            entry.run_id,
            entry.workflow_id,
            entry.digested_at.as_deref().unwrap_or("-")
        ));
    }
    Ok(out)
}

fn format_inbox_list_output(
    report: &ProjectInboxReport,
    include_all: bool,
    json: bool,
) -> Result<String> {
    if json {
        return Ok(format!("{}\n", serde_json::to_string_pretty(report)?));
    }
    if report.entries.is_empty() {
        return Ok(if include_all {
            format!("No inbox digests for project `{}`.\n", report.project_key)
        } else {
            format!(
                "No unread inbox digests for project `{}`.\n",
                report.project_key
            )
        });
    }
    let mut out = format!(
        "Project `{}` inbox ({} unread):\n",
        report.project_key, report.unread_count
    );
    for entry in &report.entries {
        let state = match entry.digested_at.as_deref() {
            Some(ts) => format!("digested:{ts}"),
            None => "unread".to_string(),
        };
        let status = match entry.status {
            InboxDigestStatus::Ok => "ok",
            InboxDigestStatus::Warning => "warning",
            InboxDigestStatus::PausedError => "paused_error",
        };
        out.push_str(&format!(
            "  {}  workflow={}  status={}  {}  created={}\n    summary: {}\n    evidence: {}\n",
            entry.run_id,
            entry.workflow_id,
            status,
            state,
            entry.created_at,
            entry.summary,
            entry.evidence_ref
        ));
    }
    Ok(out)
}

fn format_list_output(report: &ProjectListReport, json: bool) -> Result<String> {
    if json {
        return Ok(format!("{}\n", serde_json::to_string_pretty(report)?));
    }
    if report.projects.is_empty() {
        return Ok("No bound projects registered.\n".to_string());
    }
    let mut out = String::new();
    for entry in &report.projects {
        out.push_str(&format!(
            "{}  root={}  streams={} active ({} archived)  unread_inbox={}\n",
            entry.project_key,
            entry.canonical_root_path.display(),
            entry.active_non_archived,
            entry.counts.archived,
            entry.unread_inbox_count
        ));
    }
    Ok(out)
}

fn format_streams_output(report: &ProjectStreamsReport, json: bool) -> Result<String> {
    if json {
        return Ok(format!("{}\n", serde_json::to_string_pretty(report)?));
    }
    if report.streams.is_empty() {
        return Ok(format!(
            "No workstreams recorded for project `{}`.\n",
            report.project_key
        ));
    }
    let mut out = format!(
        "Project `{}` workstreams ({} running, {} idle, {} archived):\n",
        report.project_key, report.counts.running, report.counts.idle, report.counts.archived
    );
    for stream in &report.streams {
        out.push_str(&format!(
            "  {}  {:?}  {:?}  {:?}  scope={}\n",
            stream.name, stream.state, stream.persistence, stream.write_mode, stream.scope
        ));
    }
    Ok(out)
}

#[cfg(test)]
#[path = "project_tests.rs"]
mod tests;
