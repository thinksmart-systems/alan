//! Rust terminal UI for alan.

pub mod completion;
pub mod composer;
mod file_backed;
pub mod form;
pub mod graphics;
pub mod graphics_scrollback;
pub mod history;
pub(crate) mod hyperlink;
mod reconcile;
pub mod terminal;
pub mod theme;
mod transcript_ui;

use std::path::PathBuf;

use alan_ap::InProcessTransport;

use crate::completion::CompletionCandidate;
pub use file_backed::{
    IssueControl, IssueControlFuture, IssueControlHandler, IssueSubmitResult, LoginControl,
    LoginControlFuture, LoginControlHandler, LoginInputField, LoginMethod, LoginProgress,
    LoginProgressSender, LoginProviderChoice, LoginResult, LoginSelectOption, LoginSubmission,
    ProjectAccess, ProjectControl, ProjectControlFuture, ProjectControlHandler,
    ProjectControlResult, ProjectMountReceipt, RoutingAccount, RoutingCandidate, RoutingControl,
    RoutingControlFuture, RoutingControlHandler, RoutingOverview, RoutingPool, RoutingResult,
    RoutingRole, SettingsControl, SettingsControlFuture, SettingsControlHandler,
    SettingsResetScope, SettingsResult, StdioTaskOptions, WorkstreamControl,
    WorkstreamControlFuture, WorkstreamControlHandler, WorkstreamControlResult,
    WorkstreamCountsDto, WorkstreamEntryDto, WorkstreamFocusTarget, WorkstreamInboxEntryDto,
    WorkstreamLease, WorkstreamOverviewDto, WorkstreamPersistenceKind, WorkstreamStatusKind,
    YIELD_EXIT_CODE, live_workstream_pids, run as run_file_backed, run_stdio_task,
    run_stdio_task_with_options,
};

/// Return `true` when `ALAN_NO_WELCOME` disables the empty-session welcome header.
pub fn welcome_header_disabled() -> bool {
    file_backed::welcome::is_disabled()
}

/// Configuration for rendering an Agent Process through a mounted file-backed surface.
#[derive(Clone)]
pub struct FileBackedRunConfig {
    /// Mounted namespace surface for the local renderer host.
    pub root_transport: InProcessTransport,
    /// Concrete launched agent path, for example `/agent/1`.
    pub agent_path: String,
    /// Effective model selected for this invocation, when supplied by the Host.
    pub effective_model: Option<String>,
    /// Optional explicitly authorized Host directory used for local `@` file completion.
    pub host_file_completion_root: Option<PathBuf>,
    /// Whether stdin/stdout must be interactive before entering the UI.
    pub require_interactive_terminal: bool,
    /// Optional file used to persist composer input history across launches.
    pub history_path: Option<PathBuf>,
    /// Legacy compatibility field; ignored by the file-backed renderer.
    /// `$` candidates come exclusively from the pinned Process skill snapshot.
    pub skill_candidates: Vec<CompletionCandidate>,
    /// Host cwd offered as the initial path in `/project`.
    pub project_candidate: Option<PathBuf>,
    /// Host-local project grant/revoke control for this Alan invocation.
    pub project_control: Option<ProjectControlHandler>,
    /// Active OS sandbox backend name used for diagnostics and access badge gating.
    pub sandbox_backend: Option<String>,
    /// Optional explicit invocation permission/trust badge (for example `"smart"`,
    /// `"trust"`, or `"unsandboxed"`). `None` keeps standard governed status display.
    pub trust_posture_label: Option<String>,
    /// Optional image/content attachments queued for the first user prompt (from `--image`).
    pub initial_attachments: Vec<alan_agent_protocol::ContentPart>,
    /// Host-local interactive login/connection handler for `/login`.
    pub login_control: Option<LoginControlHandler>,
    /// Host-local `/settings` reset handler supplied by the CLI to the TUI.
    pub settings_control: Option<SettingsControlHandler>,
    /// Host-local routing overview and control handler for `/routing`.
    pub routing_control: Option<RoutingControlHandler>,
    /// Host-local `/issue` submission handler supplied by the CLI to the TUI.
    pub issue_control: Option<IssueControlHandler>,
    /// Optional target `owner/repo` slug for `/issue` (defaults to `thinksmart-systems/alan`).
    pub issue_repo: Option<String>,
    /// Automatically enter First-Run Setup Wizard on launch when unconfigured.
    pub auto_setup_on_unconfigured: bool,
    /// Pre-mounted project receipt + canonical Host root hydrated on frame 1.
    pub initial_project_mount: Option<(ProjectMountReceipt, PathBuf)>,
    /// Explicit Host report of whether any callable model connection is configured at boot.
    pub connection_configured: Option<bool>,
    /// Optional passive update notice shown in the initial welcome header.
    pub update_notice: Option<String>,
    /// Optional once-per-local-day memory morning brief lines shown in the initial welcome header.
    pub morning_brief: Vec<String>,
    /// Effective persisted or binary release channel (`"stable"` or `"beta"`).
    pub release_channel: Option<String>,
    /// Host-local workstream ledger and focus control handler (`/streams`, `/focus`, `/root`).
    pub workstream_control: Option<WorkstreamControlHandler>,
    /// Initial read-only workstream and inbox overview hydrated on frame 1.
    pub initial_workstream_overview: Option<WorkstreamOverviewDto>,
    /// Whether this invocation runs with `--ephemeral` (no persistent rollout/summary).
    pub ephemeral: bool,
    /// Whether this invocation runs with `--no-resume-update`.
    pub no_resume_update: bool,
}

impl FileBackedRunConfig {
    /// Create a renderer configuration for a mounted Agent Process.
    pub fn new(root_transport: InProcessTransport, agent_path: impl Into<String>) -> Self {
        Self {
            root_transport,
            agent_path: agent_path.into(),
            effective_model: None,
            host_file_completion_root: None,
            require_interactive_terminal: true,
            history_path: None,
            skill_candidates: Vec::new(),
            project_candidate: None,
            project_control: None,
            sandbox_backend: None,
            trust_posture_label: None,
            initial_attachments: Vec::new(),
            login_control: None,
            settings_control: None,
            routing_control: None,
            issue_control: None,
            issue_repo: None,
            auto_setup_on_unconfigured: false,
            initial_project_mount: None,
            connection_configured: None,
            update_notice: None,
            morning_brief: Vec::new(),
            release_channel: None,
            workstream_control: None,
            initial_workstream_overview: None,
            ephemeral: false,
            no_resume_update: false,
        }
    }

    /// Configure the Host adapter for `/routing` and its aliases.
    pub fn with_routing_control(mut self, handler: RoutingControlHandler) -> Self {
        self.routing_control = Some(handler);
        self
    }
}

/// Maximum number of composer history entries kept in memory.
const HISTORY_LIMIT: usize = 1000;
/// Maximum number of explicitly authorized Host files indexed for `@` completion.
const FILE_INDEX_LIMIT: usize = 5000;

/// Directory names skipped when indexing authorized Host files for `@` completion.
const SKIP_DIRS: [&str; 5] = [".git", "target", "node_modules", ".alan", "dist"];

/// Build a bounded list of Host-Mount-relative file paths for `@` completion.
fn build_file_index(root: &std::path::Path, limit: usize) -> Vec<CompletionCandidate> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if files.len() >= limit {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                if name.starts_with('.') || SKIP_DIRS.contains(&name.as_ref()) {
                    continue;
                }
                stack.push(path);
            } else if file_type.is_file()
                && let Ok(relative) = path.strip_prefix(root)
            {
                files.push(CompletionCandidate::new(
                    relative.to_string_lossy().to_string(),
                    None,
                ));
                if files.len() >= limit {
                    break;
                }
            }
        }
    }
    files.sort_by(|a, b| a.value.cmp(&b.value));
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_file_index_lists_files_and_skips_hidden_dirs() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("main.rs"), "x").unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join(".git").join("config"), "x").unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src").join("lib.rs"), "x").unwrap();

        let index = build_file_index(dir.path(), 100);
        let values: Vec<_> = index.iter().map(|c| c.value.as_str()).collect();
        assert!(values.contains(&"main.rs"));
        assert!(values.contains(&"src/lib.rs"));
        assert!(!values.iter().any(|value| value.contains(".git")));
    }
}
