//! Top-level CLI argument definitions, validation, and subcommand dispatch.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use std::path::PathBuf;

pub use super::dispatch_subcommands::{
    ConnectionAction, HostAction, LegacyImportKind, LegacyStateAction, SkillsAction,
};
#[allow(
    unused_imports,
    reason = "re-exported for alan library callers; main.rs includes cli privately"
)]
pub use super::dispatch_subcommands::{
    ConnectionDefaultAction, ConnectionLoginMode, HostMountAction,
    SwebenchLiteMaterializeSubsetArgs, SwebenchLitePrepareWorkspacesArgs,
};
pub use super::routing::{AccountAction, PoolAction, RoleAction};
use super::{
    about, attach, codemode, dispatch_subcommands, doctor, fileserver_browser, fileserver_desktop,
    fileserver_gdrive, fileserver_github, fileserver_sys_compositor, fileserver_sys_host, goal,
    login, man, mcp_serve, memory, ns, project, q, remote, reset, routing, rpc, trust, update,
    workflow, workstation,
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
    /// Inspect `codemode` evaluation manifests, capture sanitized examples, and diff revisions offline
    Codemode(codemode::CodemodeArgs),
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
            if let Some(legacy) = dispatch_subcommands::dispatch_host(action).await? {
                return Ok(Some(legacy));
            }
        }
        Commands::Connection { action } => {
            dispatch_subcommands::dispatch_connection(action).await?
        }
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
        Commands::Skills { action } => dispatch_subcommands::dispatch_skills(action)?,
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
        Commands::Codemode(args) => codemode::run(args).await?,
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
