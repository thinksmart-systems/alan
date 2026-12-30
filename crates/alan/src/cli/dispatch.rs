//! Top-level CLI argument definitions, validation, and subcommand dispatch.

use alan_os_host::installation::LegacyInstallation;
use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

pub use super::routing::{AccountAction, PoolAction, RoleAction};
use super::{
    about, attach, connection, doctor, fileserver_browser, fileserver_desktop, fileserver_gdrive,
    fileserver_github, fileserver_sys_compositor, fileserver_sys_host, goal, host, host_serve,
    login, man, mcp_serve, memory, ns, project, q, remote, reset, routing, rpc, skill_authoring,
    skills, skills_list, trust, update, workflow, workstation,
};

/// Top-level `alan` command-line interface.
#[derive(Parser)]
#[command(
    name = "alan",
    about = "Alan — a programmable personal computing environment",
    version = env!("ALAN_VERSION"),
    long_version = env!("ALAN_LONG_VERSION")
)]
pub struct Cli {
    /// Restore latest (or specified) Root rollout
    #[arg(long, value_name = "ROLLOUT_ID", num_args = 0..=1, default_missing_value = "")]
    pub resume: Option<String>,
    /// Keep this run's rollout ephemeral
    #[arg(long)]
    pub ephemeral: bool,
    /// Leave global resume pointer untouched (`ALAN_NO_RESUME=1`)
    #[arg(long)]
    pub no_resume_update: bool,
    /// Initial project directory candidate for bare `alan`
    #[arg(long, value_name = "PATH")]
    pub cwd: Option<PathBuf>,
    /// Skip auto-mounting cwd into `/mnt`
    #[arg(long)]
    pub no_auto_mount: bool,
    /// Boot an isolated foreground instance
    #[arg(long)]
    pub isolated: bool,
    /// Record typed input advice using this evaluator profile; never auto-run advice.
    #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new())]
    pub shadow_evaluator: Option<String>,
    #[command(flatten)]
    pub trust: trust::BareTrustArgs,
    /// Submit one non-interactive prompt and print the response to stdout.
    #[arg(short = 'p', long = "print", value_name = "PROMPT")]
    pub print: Option<String>,
    /// Stream one-shot execution as newline-delimited JSON events (`--print` or piped stdin).
    #[arg(long)]
    pub json: bool,
    /// Attach one or more local image files (png, jpg/jpeg, gif, webp) to the prompt.
    #[arg(long = "image", value_name = "PATH")]
    pub images: Vec<PathBuf>,
    /// Constrain one-shot assistant output to a JSON Schema (inline JSON, `@path`, or file path).
    #[arg(long, value_name = "PATH_OR_JSON")]
    pub schema: Option<String>,
    #[command(subcommand)]
    pub command: Option<Commands>,
}

/// Supported top-level subcommands.
#[derive(Subcommand)]
pub enum Commands {
    /// Inspect or explicitly adopt historical installation data
    LegacyState {
        #[command(subcommand)]
        action: LegacyStateAction,
    },
    /// Host lifecycle, migration, and native integration operations
    Host {
        #[command(subcommand)]
        action: HostAction,
    },
    /// Manage connection profiles and credentials
    Connection {
        #[command(subcommand)]
        action: ConnectionAction,
    },
    /// Inspect or tune routing accounts (credentials, quotas, cooldowns)
    Account {
        #[command(subcommand)]
        action: AccountAction,
    },
    /// Inspect or manage routing pools (create, edit, pin, strategy)
    Pool {
        #[command(subcommand)]
        action: PoolAction,
    },
    /// Inspect or set runtime role bindings (`default`/`system1`/`system2`)
    Role {
        #[command(subcommand)]
        action: RoleAction,
    },
    /// Authenticate and configure a first-party LLM provider profile
    Login {
        /// Provider id: chatgpt, openrouter, vertex, openai, commandcode, opencode_go, opencode_zen, deepseek, or typesafe (jev)
        ///
        /// Command Code imports COMMAND_CODE_API_KEY or COMMANDCODE_API_KEY.
        provider: Option<String>,
        /// Authenticate ChatGPT or OpenRouter without replacing the current default.
        #[arg(long)]
        no_default: bool,
        /// Skip Command Code browser sign-in or print the OAuth URL without opening it
        #[arg(long = "no-browser")]
        no_browser: bool,
        /// Explicit connection profile id to create or update
        #[arg(long)]
        profile: Option<String>,
        /// Explicit multi-account id to create, update, or log in
        #[arg(long, conflicts_with = "profile")]
        account: Option<String>,
    },
    /// Inspect resolved skills, packages, and exposure state
    Skills {
        #[command(subcommand)]
        action: SkillsAction,
    },
    /// Display the Alan card and Standard Namespace overview
    About,
    /// Run fast, read-only local diagnostics for stores, sandbox, and connections
    Doctor(doctor::DoctorArgs),
    /// Read alan9 UNIX manual pages (/man)
    Man {
        /// Optional manual topic or section/name (e.g. `alan9`, `1/q`)
        topic: Option<String>,
    },
    /// Quartermaster (`q`) package hub: install, list, upgrade, uninstall, sync
    Q(q::QArgs),
    /// Inspect, search, edit, and revert domain-scoped Memory Stores
    Memory(memory::MemoryArgs),
    /// Manage explicit project bindings, workstream ledger status, and workflow inbox
    Project(project::ProjectArgs),
    /// Create, inspect, revise or check a saved project goal
    Goal(goal::Args),
    /// Manage and run scheduled personal workflows
    Workflow(workflow::WorkflowArgs),
    /// Check for or install standalone `alan` CLI updates
    Update(update::UpdateArgs),
    /// Reset Alan connections, settings, or factory state
    Reset(reset::ResetArgs),
    /// Attach a non-owning client TUI to a live Alan instance
    Attach(attach::AttachArgs),
    /// Manage remote pairing, peers, and revocation
    Remote(remote::RemoteArgs),
    /// Local VM workstation
    Workstation(workstation::WorkstationArgs),
    /// Execute file-native `aP` namespace operations on a live Alan instance
    Ns(ns::NsArgs),
    /// Run the strict LF-only JSONL external control protocol over stdio
    Rpc(rpc::RpcArgs),
    /// Run the pure-Rust JSON-RPC 2.0 MCP server over stdio
    #[command(name = "mcp-serve")]
    McpServe(mcp_serve::McpServeArgs),
    /// Serve the reference GitHub aP file server over stdio
    #[command(name = "__fileserver-github", hide = true)]
    FileserverGithub(fileserver_github::FileserverGithubArgs),
    /// Serve the Google Drive aP file server over stdio
    #[command(name = "__fileserver-gdrive", hide = true)]
    FileserverGdrive(fileserver_gdrive::FileserverGdriveArgs),
    /// Serve the Workstation browser aP file server over stdio
    #[command(name = "__fileserver-browser", hide = true)]
    FileserverBrowser(fileserver_browser::FileserverBrowserArgs),
    /// Serve the Desktop Accessibility / nsh-agent aP file server over stdio
    #[command(name = "__fileserver-desktop", hide = true)]
    FileserverDesktop(fileserver_desktop::FileserverDesktopArgs),
    /// Serve AlanOS compositor-domain `/srv/sys-*` aP sockets (`niri` adapter)
    #[command(name = "__fileserver-sys-compositor", hide = true)]
    FileserverSysCompositor(fileserver_sys_compositor::FileserverSysCompositorArgs),
    /// Serve AlanOS system-host `/srv/sys-{audio,net,power}` aP sockets
    #[command(name = "__fileserver-sys-host", hide = true)]
    FileserverSysHost(fileserver_sys_host::FileserverSysHostArgs),
}

/// Execution mode selected for bare `alan` (without subcommands).
#[derive(Debug, PartialEq, Eq)]
pub enum BareRunMode {
    Interactive {
        images: Vec<PathBuf>,
    },
    OneShot {
        prompt: Option<String>,
        json: bool,
        images: Vec<PathBuf>,
        response_schema: Option<serde_json::Value>,
    },
}

/// Host lifecycle subcommands (`alan host ...`).
#[derive(Subcommand)]
pub enum HostAction {
    /// Run a headless foreground Alan OS Host until stdin EOF or termination signal
    Serve(host_serve::HostServeArgs),
    /// List live attachable Alan instances on this machine
    List {
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Report the instance selected by ALAN_INSTANCE_RUNTIME_DIR
    Status {
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Stop the instance selected by ALAN_INSTANCE_RUNTIME_DIR
    Stop {
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Inspect or answer mount requests in the explicitly selected instance
    Mount {
        #[command(subcommand)]
        action: HostMountAction,
    },
    /// Save, list, or revoke standing project delegation grants in System Store
    Grant {
        #[command(subcommand)]
        action: host::HostGrantAction,
    },
    /// Inspect, migrate, or clean state created by retired Host-directory contracts
    LegacyState {
        #[command(subcommand)]
        action: LegacyStateAction,
    },
}

/// Host Mount inspection and approval subcommands (`alan host mount ...`).
#[derive(Subcommand)]
pub enum HostMountAction {
    /// List logical requests and Alan OS-visible grants
    List {
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Approve a pending request with a native Host directory
    Approve {
        request_id: String,
        host_path: PathBuf,
    },
    /// Approve one explicit single-use Layer 2 secret file read override
    ApproveSecretRead { request_id: String },
    /// Apply a reviewed Workstream change to its original project
    Promote {
        workspace: String,
        /// Exact evidence://patches/ URI after reviewing the patch and delivery manifest
        #[arg(long)]
        reviewed_patch: String,
    },
    /// Revoke an active grant
    Revoke { grant_id: String },
}

/// Historical installation inspection and adoption subcommands.
#[derive(Subcommand)]
pub enum LegacyStateAction {
    /// Adopt one historical store pair; stop every Alan invocation first. Sources are retained.
    MigrateInstallation {
        #[arg(long, value_name = "stable|dev")]
        from: LegacyInstallation,
        /// Validate offline without creating stores or a migration journal
        #[arg(long, conflicts_with = "rollback")]
        dry_run: bool,
        /// Undo this adoption only while canonical data is unchanged
        #[arg(long)]
        rollback: bool,
        #[arg(long)]
        json: bool,
    },
    /// Report fixed generated, migratable, and possibly authored paths
    Inspect {
        /// Select old Host-directory data; omit to inspect installation pairs only
        #[arg(long, value_name = "stable|dev")]
        from: Option<LegacyInstallation>,
        /// Explicit project roots to inspect; no other Host directories are scanned
        #[arg(long = "source-root")]
        source_roots: Vec<PathBuf>,
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Migrate connections and remove only recognized generated paths
    Cleanup {
        /// Historical Host-directory source to consume
        #[arg(long, value_name = "stable|dev")]
        from: LegacyInstallation,
        /// Explicit project roots whose fixed legacy paths may be cleaned
        #[arg(long = "source-root")]
        source_roots: Vec<PathBuf>,
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Explicitly import authored legacy content into an owning System Store
    Import {
        #[arg(value_enum)]
        kind: LegacyImportKind,
        /// Existing Host directory to import
        source: PathBuf,
        /// Installed name in the destination store
        #[arg(long)]
        name: String,
        /// Delete the source only after byte-for-byte tree verification
        #[arg(long)]
        delete_source: bool,
    },
}

/// Supported legacy authored content import kinds.
#[derive(Clone, Copy, ValueEnum)]
pub enum LegacyImportKind {
    AgentDefinition,
    MemoryStore,
}

/// Connection profile management subcommands (`alan connection ...`).
#[derive(Subcommand)]
pub enum ConnectionAction {
    /// List configured connection profiles
    List {
        #[arg(long)]
        json: bool,
    },
    /// Show one connection profile and credential status
    Show {
        profile_id: String,
        #[arg(long)]
        json: bool,
    },
    /// Show the effective connection selection state
    Current {
        #[arg(long)]
        json: bool,
    },
    /// Add a new connection profile
    Add {
        provider: String,
        #[arg(long)]
        profile: Option<String>,
        #[arg(long)]
        label: Option<String>,
        #[arg(long)]
        credential: Option<String>,
        #[arg(long = "setting")]
        settings: Vec<String>,
        #[arg(long)]
        default: bool,
        #[arg(long, hide = true)]
        activate: bool,
    },
    /// Edit an existing connection profile
    Edit {
        profile_id: String,
        #[arg(long)]
        label: Option<String>,
        #[arg(long)]
        credential: Option<String>,
        #[arg(long = "setting")]
        settings: Vec<String>,
    },
    /// Store or replace a secret credential for a profile
    SetSecret {
        profile_id: String,
        #[arg(long)]
        value: Option<String>,
    },
    /// Log in to a managed provider profile
    Login {
        profile_id: String,
        #[arg(value_enum, default_value_t = ConnectionLoginMode::Browser)]
        mode: ConnectionLoginMode,
        #[arg(long = "no-browser")]
        no_browser: bool,
    },
    /// Remove stored credentials for a profile
    Logout { profile_id: String },
    /// Manage the default profile for future Agent Processes
    Default {
        #[command(subcommand)]
        action: ConnectionDefaultAction,
    },
    /// Validate one connection profile
    Test { profile_id: Option<String> },
    /// Remove a connection profile
    Remove { profile_id: String },
}

/// Default connection profile subcommands.
#[derive(Subcommand)]
pub enum ConnectionDefaultAction {
    /// Set the default profile for future Agent Processes
    Set { profile_id: String },
    /// Clear the default profile for future Agent Processes
    Clear,
}

/// Login flow mode for managed OAuth connection profiles.
#[derive(clap::ValueEnum, Clone, Copy, Default)]
pub enum ConnectionLoginMode {
    #[default]
    Browser,
}

/// Skill inspection and authoring subcommands (`alan skills ...`).
#[derive(Subcommand)]
pub enum SkillsAction {
    /// List preinstalled and installed skill packages
    List {
        /// Emit structured JSON instead of a table
        #[arg(long)]
        json: bool,
    },
    /// Scaffold a new skill package from a first-party template
    Init {
        /// Directory to create for the new skill package
        path: PathBuf,
        /// Template shape to generate
        #[arg(long, value_enum, default_value_t = skill_authoring::SkillTemplateKind::Inline)]
        template: skill_authoring::SkillTemplateKind,
        /// Human-facing skill name written into SKILL.md
        #[arg(long)]
        name: Option<String>,
        /// Skill description written into SKILL.md
        #[arg(long)]
        description: Option<String>,
        /// Short UI-facing description
        #[arg(long = "short-description")]
        short_description: Option<String>,
        /// Overwrite an existing non-empty directory
        #[arg(long)]
        force: bool,
    },
    /// Validate a skill package against alan's current package contract
    Validate {
        /// Skill package directory (defaults to current directory)
        path: Option<PathBuf>,
        /// Emit structured JSON instead of human-readable text
        #[arg(long)]
        json: bool,
        /// Treat warnings as failures
        #[arg(long)]
        strict: bool,
    },
    /// Run explicit package-local evaluation hooks for a skill package
    Eval {
        /// Skill package directory (defaults to current directory)
        path: Option<PathBuf>,
        /// Structured eval manifest path (defaults to evals/evals.json when present)
        #[arg(long)]
        manifest: Option<PathBuf>,
        /// Output directory for structured eval artifacts
        #[arg(long = "output-dir")]
        output_dir: Option<PathBuf>,
        /// Fail if the package does not define an eval hook
        #[arg(long)]
        require_hook: bool,
    },
    /// Recompute benchmark.json for an existing structured eval run directory
    AggregateBenchmark {
        /// Eval run directory containing run.json
        run_dir: PathBuf,
    },
    /// Rebuild the static review bundle for an existing structured eval run directory
    GenerateReview {
        /// Eval run directory containing run.json
        run_dir: PathBuf,
    },
    /// Prepare SWE-bench Lite workspaces for a curated instance list
    #[command(name = "swebench-lite-prepare-workspaces", hide = true)]
    SwebenchLitePrepareWorkspaces(SwebenchLitePrepareWorkspacesArgs),
    /// Materialize a SWE-bench Lite subset suite manifest
    #[command(name = "swebench-lite-materialize-subset", hide = true)]
    SwebenchLiteMaterializeSubset(SwebenchLiteMaterializeSubsetArgs),
}

/// Hidden arguments for `alan skills swebench-lite-prepare-workspaces`.
#[derive(Args)]
pub struct SwebenchLitePrepareWorkspacesArgs {
    #[arg(long = "instance-ids-file")]
    pub instance_ids_file: PathBuf,
    #[arg(long = "dataset-file")]
    pub dataset_files: Vec<PathBuf>,
    #[arg(long = "dataset-name")]
    pub dataset_name: Option<String>,
    #[arg(long, default_value = "test")]
    pub split: String,
    #[arg(long = "workspace-root")]
    pub workspace_root: PathBuf,
    #[arg(long = "repo-cache-root")]
    pub repo_cache_root: Option<PathBuf>,
    #[arg(long = "github-root", default_value = "https://github.com")]
    pub github_root: String,
    #[arg(long = "workspace-map-output")]
    pub workspace_map_output: Option<PathBuf>,
    #[arg(long = "skip-mirror-fetch", default_value_t = false)]
    pub skip_mirror_fetch: bool,
    #[arg(long = "reuse-existing-workspaces", default_value_t = false)]
    pub reuse_existing_workspaces: bool,
}

/// Hidden arguments for `alan skills swebench-lite-materialize-subset`.
#[derive(Args)]
pub struct SwebenchLiteMaterializeSubsetArgs {
    #[arg(long = "instance-ids-file")]
    pub instance_ids_file: PathBuf,
    #[arg(long = "dataset-file")]
    pub dataset_files: Vec<PathBuf>,
    #[arg(long = "dataset-name")]
    pub dataset_name: Option<String>,
    #[arg(long, default_value = "test")]
    pub split: String,
    #[arg(long = "workspace-root")]
    pub workspace_root: Option<PathBuf>,
    #[arg(long = "workspace-map-file")]
    pub workspace_map_file: Option<PathBuf>,
    #[arg(long = "output-dir")]
    pub output_dir: PathBuf,
    #[arg(long = "suite-name", default_value = "swebench_lite_pilot_v1")]
    pub suite_name: String,
    #[arg(long = "dataset-label", default_value = "SWE-bench Lite")]
    pub dataset_label: String,
    #[arg(
        long = "scoring-dataset-name",
        default_value = "princeton-nlp/SWE-bench_Lite"
    )]
    pub scoring_dataset_name: String,
    #[arg(long = "max-workers", default_value_t = 4)]
    pub max_workers: usize,
    #[arg(long = "timeout-secs", default_value_t = 1800)]
    pub timeout_secs: u64,
    #[arg(long = "allow-missing-workspaces", default_value_t = false)]
    pub allow_missing_workspaces: bool,
}

/// Parse CLI args while emitting clear guidance for retired background/workspace invocations.
pub fn parse_cli() -> Cli {
    let args = std::env::args_os().collect::<Vec<_>>();
    match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(error) => {
            if is_retired_host_start_invocation(&args) {
                eprintln!(
                    "`alan host start` was removed; run bare `alan` to start a foreground instance."
                );
            } else if is_retired_workspace_invocation(&args) {
                eprintln!(
                    "Workspace runtime commands were removed. Authorize Host files with an explicit Host Mount, then use Alan Shell operations inside Alan OS."
                );
            }
            error.exit()
        }
    }
}

/// Determine bare `alan` execution mode from stdio TTY checks and scripting flags.
pub fn bare_run_mode(
    stdin_is_terminal: bool,
    stdout_is_terminal: bool,
    print: Option<String>,
    json: bool,
    images: Vec<PathBuf>,
    response_schema: Option<serde_json::Value>,
) -> Result<BareRunMode> {
    if print.is_some() || !stdin_is_terminal {
        return Ok(BareRunMode::OneShot {
            prompt: print,
            json,
            images,
            response_schema,
        });
    }
    if json {
        anyhow::bail!("`--json` requires `--print <PROMPT>` or piped stdin input");
    }
    if response_schema.is_some() {
        anyhow::bail!("`--schema` requires `--print <PROMPT>` or piped stdin input");
    }
    match (stdin_is_terminal, stdout_is_terminal) {
        (true, true) => Ok(BareRunMode::Interactive { images }),
        (true, false) => anyhow::bail!(
            "bare `alan` needs terminal stdout for interactive input; pipe a task on stdin for one-shot mode"
        ),
        (false, _) => unreachable!("handled above"),
    }
}

/// Reject `--resume` when combined with a subcommand.
pub fn validate_resume_scope(resume: bool, has_subcommand: bool) -> Result<()> {
    anyhow::ensure!(
        !resume || !has_subcommand,
        "`--resume` only applies to bare `alan`"
    );
    Ok(())
}

/// Resolve `--no-resume-update` with `ALAN_NO_RESUME` env parity (`1`/`true` enables, `0`/`false`/empty disables).
pub fn resolve_no_resume_update(flag: bool, env_value: Option<&str>) -> bool {
    flag || env_value.is_some_and(|raw| {
        let trimmed = raw.trim();
        !trimmed.is_empty() && trimmed != "0" && !trimmed.eq_ignore_ascii_case("false")
    })
}

/// Validate bare invocation flags (`--resume`, `--ephemeral`, `--no-resume-update`, `--cwd`).
pub fn validate_bare_flags(
    resume: bool,
    ephemeral: bool,
    no_resume_update_flag: bool,
    cwd: Option<&std::path::Path>,
    has_subcommand: bool,
) -> Result<Option<PathBuf>> {
    validate_resume_scope(resume, has_subcommand)?;
    anyhow::ensure!(
        !ephemeral || !has_subcommand,
        "`--ephemeral` only applies to bare `alan`"
    );
    anyhow::ensure!(
        !no_resume_update_flag || !has_subcommand,
        "`--no-resume-update` only applies to bare `alan`"
    );
    anyhow::ensure!(
        !(ephemeral && resume),
        "`--ephemeral` cannot be combined with `--resume`"
    );
    anyhow::ensure!(
        cwd.is_none() || !has_subcommand,
        "`--cwd` only applies to bare `alan`"
    );
    cwd.map(|raw| {
        let meta = std::fs::metadata(raw)
            .with_context(|| format!("inspect --cwd path `{}`", raw.display()))?;
        anyhow::ensure!(
            meta.is_dir(),
            "`--cwd` path is not a directory: `{}`",
            raw.display()
        );
        std::fs::canonicalize(raw)
            .with_context(|| format!("canonicalize --cwd path `{}`", raw.display()))
    })
    .transpose()
}

/// Whether the parsed command accesses product stores and should retain `InstallationAccess`.
pub fn uses_product_stores(command: Option<&Commands>) -> bool {
    match command {
        Some(Commands::Rpc(args)) => args.isolated,
        Some(Commands::McpServe(args)) => args.isolated,
        _ => matches!(
            command,
            None | Some(Commands::Connection { .. })
                | Some(Commands::Account { .. })
                | Some(Commands::Pool { .. })
                | Some(Commands::Role { .. })
                | Some(Commands::Login { .. })
                | Some(Commands::Reset(_))
                | Some(Commands::Remote(_))
                | Some(Commands::Workstation(_))
                | Some(Commands::Q(_))
                | Some(Commands::Memory(_))
                | Some(Commands::Project(_))
                | Some(Commands::Goal(_))
                | Some(Commands::Workflow(_))
                | Some(Commands::LegacyState {
                    action: LegacyStateAction::Cleanup { .. } | LegacyStateAction::Import { .. }
                })
                | Some(Commands::Host {
                    action: HostAction::Serve(_)
                        | HostAction::Grant { .. }
                        | HostAction::LegacyState {
                            action: LegacyStateAction::Cleanup { .. }
                                | LegacyStateAction::Import { .. },
                        },
                })
        ),
    }
}

/// Dispatch a parsed subcommand, returning `Some(LegacyStateAction)` when the caller
/// must invoke the binary-only legacy migration handler.
pub async fn dispatch_subcommand(command: Commands) -> Result<Option<LegacyStateAction>> {
    match command {
        Commands::LegacyState { action } => return Ok(Some(action)),
        Commands::Host { action } => {
            if let Some(legacy) = dispatch_host(action).await? {
                return Ok(Some(legacy));
            }
        }
        Commands::Connection { action } => dispatch_connection(action).await?,
        Commands::Account { action } => routing::dispatch_account(action).await?,
        Commands::Pool { action } => routing::dispatch_pool(action)?,
        Commands::Role { action } => routing::dispatch_role(action)?,
        Commands::Login {
            provider,
            no_browser,
            profile,
            account,
            no_default,
        } => login::run_login(provider, no_browser, profile.or(account), no_default).await?,
        Commands::Skills { action } => dispatch_skills(action)?,
        Commands::About => about::run()?,
        Commands::Doctor(args) => doctor::run(args)?,
        Commands::Man { topic } => man::run(topic.as_deref())?,
        Commands::Q(args) => q::run(args).await?,
        Commands::Memory(args) => memory::run(args).await?,
        Commands::Project(args) => project::run(args)?,
        Commands::Goal(args) => goal::run(args).await?,
        Commands::Workflow(args) => workflow::run(args).await?,
        Commands::Update(args) => update::run(args).await?,
        Commands::Reset(args) => reset::run(args)?,
        Commands::Attach(args) => attach::run(args).await?,
        Commands::Remote(args) => remote::run(args).await?,
        Commands::Workstation(args) => workstation::run(args).await?,
        Commands::Ns(args) => ns::run(args).await?,
        Commands::Rpc(args) => rpc::run_rpc(args).await?,
        Commands::McpServe(args) => mcp_serve::run_mcp_serve(args).await?,
        Commands::FileserverGithub(args) => fileserver_github::run(args).await?,
        Commands::FileserverGdrive(args) => fileserver_gdrive::run(args).await?,
        Commands::FileserverBrowser(args) => fileserver_browser::run(args).await?,
        Commands::FileserverDesktop(args) => fileserver_desktop::run(args).await?,
        Commands::FileserverSysCompositor(args) => fileserver_sys_compositor::run(args).await?,
        Commands::FileserverSysHost(args) => fileserver_sys_host::run(args).await?,
    }
    Ok(None)
}

async fn dispatch_host(action: HostAction) -> Result<Option<LegacyStateAction>> {
    match action {
        HostAction::Serve(args) => host_serve::run(args).await?,
        HostAction::List { json } => host::list_live_instances(json)?,
        HostAction::Status { json } => {
            let paths = host::explicit_instance_paths()?;
            let status = paths
                .read_status()
                .context("selected Alan instance status is unavailable")?;
            print_host_status(&status, json)?;
        }
        HostAction::Stop { json } => {
            let paths = host::explicit_instance_paths()?;
            let status = alan_os_host::request_host_stop(&paths).await?;
            wait_for_host_stop(&paths).await?;
            print_host_status(&status, json)?;
        }
        HostAction::Mount { action } => {
            let paths = host::explicit_instance_paths()?;
            let attached = alan_os_host::LocalAttachment::new(paths.clone())
                .connect()
                .await?;
            match action {
                HostMountAction::List { json } => {
                    let shell = alan_shell::Shell::new(attached.root);
                    host::print_host_mount_state(&shell, json).await?;
                }
                HostMountAction::Approve {
                    request_id,
                    host_path,
                } => {
                    let host_path = host_path.canonicalize().with_context(|| {
                        format!("resolve Host directory {}", host_path.display())
                    })?;
                    anyhow::ensure!(host_path.is_dir(), "Host Mount path is not a directory");
                    let grant = alan_os_host::HostCommandPlane::new(paths)
                        .approve_host_mount(request_id, host_path)
                        .await?;
                    println!("grant_id: {}", grant.id);
                    println!("namespace_path: {}", grant.namespace_path);
                }
                HostMountAction::ApproveSecretRead { request_id } => {
                    let _ = alan_os_host::HostCommandPlane::new(paths)
                        .approve_secret_read_override(&request_id)
                        .await?;
                    println!("Approved single-use read override for request {request_id}.");
                }
                HostMountAction::Promote {
                    workspace,
                    reviewed_patch,
                } => {
                    alan_os_host::HostCommandPlane::new(paths)
                        .promote_workspace(workspace, reviewed_patch)
                        .await?;
                    println!("Applied the reviewed Workstream change.");
                }
                HostMountAction::Revoke { grant_id } => {
                    alan_os_host::HostCommandPlane::new(paths)
                        .revoke_host_mount(&grant_id)
                        .await?;
                    println!("Revoked Host Mount grant {grant_id}.");
                }
            }
        }
        HostAction::Grant { action } => {
            host::run_host_grant_action(action).await?;
        }
        HostAction::LegacyState { action } => return Ok(Some(action)),
    }
    Ok(None)
}

async fn dispatch_connection(action: ConnectionAction) -> Result<()> {
    match action {
        ConnectionAction::List { json } => connection::run_connection_list(json).await?,
        ConnectionAction::Show { profile_id, json } => {
            connection::run_connection_show(&profile_id, json).await?
        }
        ConnectionAction::Current { json } => connection::run_connection_current(json).await?,
        ConnectionAction::Add {
            provider,
            profile,
            label,
            credential,
            settings,
            default,
            activate,
        } => {
            connection::run_connection_add(
                &provider,
                profile,
                label,
                credential,
                &settings,
                default || activate,
            )
            .await?;
        }
        ConnectionAction::Edit {
            profile_id,
            label,
            credential,
            settings,
        } => {
            connection::run_connection_edit(&profile_id, label, credential, &settings).await?;
        }
        ConnectionAction::SetSecret { profile_id, value } => {
            connection::run_connection_set_secret(&profile_id, value).await?;
        }
        ConnectionAction::Login {
            profile_id,
            mode: _mode,
            no_browser,
        } => {
            connection::run_connection_login(&profile_id, !no_browser).await?;
        }
        ConnectionAction::Logout { profile_id } => {
            connection::run_connection_logout(&profile_id).await?;
        }
        ConnectionAction::Default { action } => match action {
            ConnectionDefaultAction::Set { profile_id } => {
                connection::run_connection_default_set(&profile_id).await?;
            }
            ConnectionDefaultAction::Clear => {
                connection::run_connection_default_clear().await?;
            }
        },
        ConnectionAction::Test { profile_id } => {
            connection::run_connection_test(profile_id).await?;
        }
        ConnectionAction::Remove { profile_id } => {
            connection::run_connection_remove(&profile_id).await?;
        }
    }
    Ok(())
}

fn dispatch_skills(action: SkillsAction) -> Result<()> {
    match action {
        SkillsAction::List { json } => skills_list::run_list_skills(json)?,
        SkillsAction::Init {
            path,
            template,
            name,
            description,
            short_description,
            force,
        } => {
            skills::run_init_skill_package(
                path,
                template,
                name.as_deref(),
                description.as_deref(),
                short_description.as_deref(),
                force,
            )?;
        }
        SkillsAction::Validate { path, json, strict } => {
            let passed = skills::run_validate_skill_package(path, json, strict)?;
            if !passed {
                std::process::exit(1);
            }
        }
        SkillsAction::Eval {
            path,
            manifest,
            output_dir,
            require_hook,
        } => {
            let passed = skills::run_eval_skill_package(path, manifest, output_dir, require_hook)?;
            if !passed {
                std::process::exit(1);
            }
        }
        SkillsAction::AggregateBenchmark { run_dir } => {
            let path = skill_authoring::regenerate_skill_eval_benchmark(&run_dir)?;
            println!("{}", path.display());
        }
        SkillsAction::GenerateReview { run_dir } => {
            let path = skill_authoring::regenerate_skill_eval_review_bundle(&run_dir)?;
            println!("{}", path.display());
        }
        SkillsAction::SwebenchLitePrepareWorkspaces(args) => {
            let passed = skills::run_prepare_swebench_lite_workspaces(
                alan_swebench_tooling::PrepareSwebenchLiteWorkspacesOptions {
                    instance_ids_file: args.instance_ids_file,
                    dataset_files: args.dataset_files,
                    dataset_name: args.dataset_name,
                    split: args.split,
                    workspace_root: args.workspace_root,
                    repo_cache_root: args.repo_cache_root,
                    github_root: args.github_root,
                    workspace_map_output: args.workspace_map_output,
                    skip_mirror_fetch: args.skip_mirror_fetch,
                    reuse_existing_workspaces: args.reuse_existing_workspaces,
                },
            )?;
            if !passed {
                std::process::exit(1);
            }
        }
        SkillsAction::SwebenchLiteMaterializeSubset(args) => {
            skills::run_materialize_swebench_lite_subset(
                alan_swebench_tooling::MaterializeSwebenchLiteSubsetOptions {
                    instance_ids_file: args.instance_ids_file,
                    dataset_files: args.dataset_files,
                    dataset_name: args.dataset_name,
                    split: args.split,
                    workspace_root: args.workspace_root,
                    workspace_map_file: args.workspace_map_file,
                    output_dir: args.output_dir,
                    suite_name: args.suite_name,
                    dataset_label: args.dataset_label,
                    scoring_dataset_name: args.scoring_dataset_name,
                    max_workers: args.max_workers,
                    timeout_secs: args.timeout_secs,
                    allow_missing_workspaces: args.allow_missing_workspaces,
                },
            )?;
        }
    }
    Ok(())
}

async fn wait_for_host_stop(paths: &alan_os_host::HostEndpointPaths) -> Result<()> {
    // Runtime shutdown can use ten seconds for graceful drain plus five seconds to abort.
    for _ in 0..400 {
        if !paths.status.exists() && !paths.socket.exists() {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    anyhow::bail!("Alan OS Host did not stop within twenty seconds")
}

fn print_host_status(status: &alan_os_host::HostStatus, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(status)?);
    } else {
        println!("state: {:?}", status.readiness);
        println!("boot: {}", status.boot_id);
        println!("host pid: {}", status.pid);
        println!("attachment: {}", status.socket.display());
    }
    Ok(())
}

fn is_retired_host_start_invocation(args: &[std::ffi::OsString]) -> bool {
    let args = args
        .iter()
        .skip(1)
        .filter_map(|argument| argument.to_str())
        .collect::<Vec<_>>();
    matches!(args.as_slice(), ["host", "start", ..])
}

fn is_retired_workspace_invocation(args: &[std::ffi::OsString]) -> bool {
    let args = args
        .iter()
        .skip(1)
        .filter_map(|argument| argument.to_str())
        .collect::<Vec<_>>();
    matches!(args.first().copied(), Some("init" | "workspace"))
        || matches!(args.as_slice(), ["connection", "pin" | "unpin", ..])
        || (!matches!(args.first().copied(), Some("attach" | "rpc" | "mcp-serve"))
            && args.iter().any(|argument| {
                *argument == "--agent"
                    || argument.starts_with("--agent=")
                    || *argument == "--workspace"
            }))
}
