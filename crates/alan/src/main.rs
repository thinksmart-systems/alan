#![allow(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "CLI binary crate writes user-facing output to stdout/stderr"
)]
//! Alan — a programmable personal computing environment.

#[cfg_attr(
    not(feature = "tui"),
    allow(
        dead_code,
        unused_imports,
        reason = "trimmed host-only binary omits foreground TUI callers of shared cli helpers"
    )
)]
mod cli;
#[cfg(feature = "tui")]
mod foreground;
mod legacy_cli;
mod legacy_state;
mod reports;

#[cfg(feature = "tui")]
use alan_os_host::{AlanOsHost, HostBootConfig, HostEndpointPaths, LocalAttachment};
use anyhow::{Context, Result};
#[cfg(feature = "tui")]
use cli::dispatch::{BareRunMode, bare_run_mode};
use cli::dispatch::{
    LegacyImportKind, LegacyStateAction, dispatch_subcommand, parse_cli, resolve_no_resume_update,
    uses_product_stores, validate_bare_flags,
};
use reports::{canonical_existing_roots, print_legacy_cleanup, print_legacy_inspection};
#[cfg(feature = "tui")]
use std::{
    io::{IsTerminal, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

fn main() -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    alan_os_host::krun::dispatch_child()?;
    if alan_tools::codemode::maybe_run_worker()? {
        return Ok(());
    }
    run_alan()
}

#[tokio::main]
async fn run_alan() -> Result<()> {
    let outcome = run_alan_inner().await;
    const REFRESH_DRAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
    if !alan_auth::wait_for_in_flight_chatgpt_refreshes(REFRESH_DRAIN_TIMEOUT).await {
        tracing::warn!(
            timeout_secs = REFRESH_DRAIN_TIMEOUT.as_secs(),
            "timed out waiting for in-flight ChatGPT token refresh before process exit"
        );
    }
    match outcome? {
        0 => Ok(()),
        exit_code => std::process::exit(if (1..=255).contains(&exit_code) {
            exit_code
        } else {
            1
        }),
    }
}

async fn run_alan_inner() -> Result<i32> {
    #[cfg(feature = "tui")]
    alan_tui::terminal::install_panic_hook();
    let cli = parse_cli();
    alan_os_host::installation::validate_current_invocation()?;
    let (resume, resume_rollout_id) =
        cli::trust::parse_resume_arg(cli.resume.as_deref(), cli.command.is_some())?;
    let cwd_override = validate_bare_flags(
        resume,
        cli.ephemeral,
        cli.no_resume_update,
        cli.cwd.as_deref(),
        cli.command.is_some(),
    )?;
    let no_resume_update = resolve_no_resume_update(
        cli.no_resume_update,
        std::env::var("ALAN_NO_RESUME").ok().as_deref(),
    );
    let trust_options = cli::trust::resolve_bare_trust_options(&cli.trust, cli.command.is_some())?;
    anyhow::ensure!(
        cli.shadow_evaluator.is_none() || cli.command.is_none(),
        "`--shadow-evaluator` only applies to bare `alan`"
    );
    anyhow::ensure!(
        !cli.no_auto_mount || cli.command.is_none(),
        "`--no-auto-mount` only applies to bare `alan`"
    );
    anyhow::ensure!(
        !cli.isolated || cli.command.is_none(),
        "`--isolated` before a subcommand only applies to bare `alan`; pass `--isolated` after the subcommand"
    );
    anyhow::ensure!(
        cli.schema.is_none() || cli.command.is_none(),
        "`--schema` only applies to bare `alan`"
    );
    cli::attachments::validate_cli_scripting_flags(
        cli.print.as_deref(),
        cli.json,
        &cli.images,
        cli.command.is_some(),
    )?;
    let response_schema = cli
        .schema
        .as_deref()
        .map(cli::ns::parse_response_schema_arg)
        .transpose()?;

    let uses_stores = uses_product_stores(cli.command.as_ref());
    let _installation_access = uses_stores
        .then(|| alan_os_host::installation::InstallationPaths::detect()?.access())
        .transpose()?;

    match cli.command {
        Some(command) => {
            if let Some(legacy_action) = dispatch_subcommand(command).await? {
                legacy_cli::run(legacy_action).await?;
            }
        }
        None => {
            #[cfg(not(feature = "tui"))]
            {
                let _ = (
                    resume,
                    resume_rollout_id,
                    cwd_override,
                    no_resume_update,
                    trust_options,
                    response_schema,
                );
                anyhow::bail!(
                    "interactive bare `alan` TUI is not included in the trimmed `alan-host` bundle; run `alan host serve` or install the full `alan` CLI"
                );
            }
            #[cfg(feature = "tui")]
            {
                let mode = bare_run_mode(
                    std::io::stdin().is_terminal(),
                    std::io::stdout().is_terminal(),
                    cli.print,
                    cli.json,
                    cli.images,
                    response_schema,
                )?;

                let (paths, runtime_dir, remove_runtime_dir, attach_first) =
                    foreground::foreground_runtime_dir(cli.isolated)?;
                let result = foreground::run_bare_in_foreground_instance(
                    paths,
                    attach_first,
                    cli.isolated,
                    mode,
                    resume,
                    resume_rollout_id,
                    cli.ephemeral,
                    no_resume_update,
                    cwd_override,
                    cli.no_auto_mount,
                    cli.shadow_evaluator,
                    trust_options,
                )
                .await;
                if remove_runtime_dir
                    && let Err(error) = std::fs::remove_dir_all(&runtime_dir)
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    tracing::warn!(%error, path = %runtime_dir.display(), "failed to remove temporary Alan instance runtime directory");
                }
                let exit_code = result?;
                return Ok(exit_code);
            }
        }
    }

    Ok(0)
}

#[cfg(test)]
#[path = "main_tests.rs"]
mod tests;
