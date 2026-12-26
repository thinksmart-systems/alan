//! Quartermaster `alan q` CLI commands routed cleanly through Package Service and `/bin/q`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use alan_ap::InProcessTransport;
use alan_os_host::{ConfinedRemoteFetcher, HostStorePaths, SecretStore, SystemStorePaths};
use alan_service_manager::{
    CLI_IMPORT_MOUNT_PATH, FileserverMountAccess, PackageCommand, PackageCommandResult,
    PackageRiskFlag, PackageService, RootActivationOptions, RootBindingMode,
    run_q_command_with_package_service, validate_package_id,
};
use alan_shell::Shell;
use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Subcommand, ValueEnum};

mod binding;
#[cfg(test)]
mod phase2_tests;
mod remote;
#[cfg(test)]
mod tests;

use binding::{
    comma_manual_ids, effective_root_binding_label, emit_inactive_runtime_hint,
    format_root_binding_label, render_package_inspection, render_package_inspection_json,
    render_packages_json,
};
pub use remote::TapAction;
use remote::{
    is_explicit_local_source, is_raw_remote_url, render_staged_review, run_approve,
    run_install_remote, run_reject, run_search, run_stage, run_sync_locked, run_tap,
    run_upgrade_local, run_upgrade_remote, run_verify,
};

/// Top-level arguments for `alan q`.
#[derive(Debug, Args)]
pub struct QArgs {
    #[command(subcommand)]
    pub action: QAction,
}

/// Uniform service mount access mode (`read-only`/`ro` or `read-write`/`rw`) for `ap` and `mcp` services.
#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum)]
pub enum ServiceAccessArg {
    #[value(alias = "ro")]
    ReadOnly,
    #[value(alias = "rw")]
    ReadWrite,
}

impl From<ServiceAccessArg> for FileserverMountAccess {
    fn from(value: ServiceAccessArg) -> Self {
        match value {
            ServiceAccessArg::ReadOnly => Self::ReadOnly,
            ServiceAccessArg::ReadWrite => Self::ReadWrite,
        }
    }
}

/// Supported Quartermaster hub subcommands.
#[derive(Debug, Subcommand)]
pub enum QAction {
    /// Manage signed Git-backed Taps (`add`, `trust`, `list`, `sync`, `remove`).
    Tap {
        #[command(subcommand)]
        action: TapAction,
    },
    /// Search verified packages across trusted Taps.
    Search {
        /// Query matching package id, reference, description, or facet.
        query: String,
        /// Optional trusted Tap alias filter.
        #[arg(long)]
        tap: Option<String>,
        /// Emit structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Stage a remote Tap package for Capability Bill and diff review without committing.
    Stage {
        /// Signed Tap reference (`<pkg>` for `alan-official`, `<tap>/<pkg>` for third-party Tap).
        package_ref: String,
        /// Emit structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Approve and commit a staged package or held capability-expanding upgrade.
    Approve {
        /// Staged review identifier (e.g. `stg-...`).
        staged_id: String,
        /// Optional expected `tree_sha256` digest pin against TOCTOU swaps.
        #[arg(long = "expected-tree-sha256")]
        expected_tree_sha256: Option<String>,
        /// Emit structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Reject and discard a staged package or held upgrade.
    Reject {
        /// Staged review identifier (e.g. `stg-...`).
        staged_id: String,
        /// Emit structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Install a package from a local path, `mcp.json`, or signed Tap (`<pkg>` / `<tap>/<pkg>`).
    Install {
        /// Optional explicit canonical package identifier (`[a-z0-9]+(?:-[a-z0-9]+)*`).
        #[arg(long)]
        name: Option<String>,
        /// Catalog the immutable revision only without attaching manuals to Root.
        #[arg(long = "catalog-only")]
        catalog_only: bool,
        /// Declare outbound network capability when importing a stdio `mcp.json` file (activation still requires `alan q enable --allow-network`).
        #[arg(long = "allow-network")]
        allow_network: bool,
        /// Optional expected `tree_sha256` pin when installing from a remote Tap.
        #[arg(long = "expected-tree-sha256")]
        expected_tree_sha256: Option<String>,
        /// Emit structured JSON.
        #[arg(long)]
        json: bool,
        /// Local directory, `mcp.json`, or signed Tap reference (`<pkg>` / `<tap>/<pkg>`).
        #[arg(value_name = "SOURCE")]
        source: String,
    },
    /// Bind an installed package for the Root Agent (`active` runtime or `--manuals-only`).
    Enable {
        /// Installed canonical package identifier.
        package_id: String,
        /// Service mount access (`read-only`/`ro` or `read-write`/`rw`; defaults to `read-only`).
        #[arg(long, value_enum)]
        access: Option<ServiceAccessArg>,
        /// Authorize outbound network inside OS confinement (requires manifest `allow_network = true`).
        #[arg(long = "allow-network")]
        allow_network: bool,
        /// Explicitly grant a host directory to a confined `ap` fileserver (`<PATH>[:ro|:rw]`, repeatable).
        #[arg(long = "grant-dir", value_name = "PATH[:ro|:rw]")]
        grant_dirs: Vec<String>,
        /// Authorize local AF_UNIX socket connections for a confined `ap` fileserver.
        #[arg(long = "allow-local-unix-sockets")]
        allow_local_unix_sockets: bool,
        /// Attach read-only `/man` manuals only without enabling commands or services.
        #[arg(long = "manuals-only", alias = "skills-only")]
        manuals_only: bool,
    },
    /// Unbind an installed package from Root (optionally retaining read-only `manuals`).
    Disable {
        /// Installed canonical package identifier.
        package_id: String,
        /// Keep read-only `/man` manuals attached while revoking commands and services.
        #[arg(long = "keep-manuals", alias = "keep-skills")]
        keep_manuals: bool,
    },
    /// List installed and preinstalled Quartermaster packages, facets, bindings, and risk flags.
    List {
        /// Emit structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Inspect one installed Quartermaster package, its facets, risk flags, and secret readiness.
    Inspect {
        /// Installed canonical package identifier.
        package_id: String,
        /// Emit structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Upgrade an installed package from a local directory or its signed remote Tap.
    Upgrade {
        /// Installed canonical package identifier or signed Tap reference (`<pkg>` / `<tap>/<pkg>`).
        package_id: String,
        /// Optional local package directory (omit to upgrade from the signed remote Tap).
        path: Option<PathBuf>,
        /// Emit structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Uninstall an operator-installed package cleanly.
    Uninstall {
        /// Installed canonical package identifier.
        package_id: String,
    },
    /// Verify installed packages and `q.lock` content digests without mutating state.
    Verify {
        /// Emit structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Verify against `q.lock` (`--locked`) or atomically install/upgrade from a local directory.
    Sync {
        /// Optional explicit canonical package identifier when syncing a local directory.
        #[arg(long)]
        name: Option<String>,
        /// Recompute and enforce exact `tree_sha256` digests against `q.lock`, failing closed on tamper.
        #[arg(long)]
        locked: bool,
        /// Optional external `q.lock` JSON file to verify/sync against (with `--locked`).
        #[arg(long = "lock-file")]
        lock_file: Option<PathBuf>,
        /// Emit structured JSON.
        #[arg(long)]
        json: bool,
        /// Optional local package directory to install or upgrade atomically.
        path: Option<PathBuf>,
    },
    /// Store or replace a named Host Store secret (`required_secrets` / `required_adc`) from stdin or hidden prompt.
    SetSecret {
        /// Host Store credential identifier (e.g. `gemini-api-key`, `colab-adc`).
        credential_id: String,
    },
}

/// Executes `alan q` against the current installation's Package Store via Service Manager boundaries.
pub async fn run(args: QArgs) -> Result<()> {
    alan_os_host::installation::validate_current_invocation()?;
    let _installation_access = alan_os_host::installation::InstallationPaths::detect()?.access()?;
    if let QAction::SetSecret { credential_id } = args.action {
        return run_set_secret(&credential_id);
    }
    let system = SystemStorePaths::detect()?;
    let service = PackageService::open(system.packages()?)?;
    let mut denied_paths = vec![system.root.clone()];
    if let Ok(host) = HostStorePaths::detect() {
        denied_paths.push(host.credentials.clone());
        denied_paths.push(host.managed_auth.clone());
        if let Ok(secret_store) = SecretStore::from_directory(&host.credentials) {
            service.set_credential_probe(Arc::new(secret_store));
        }
    }
    service.set_remote_fetcher(Arc::new(
        ConfinedRemoteFetcher::new().with_denied_read_paths(denied_paths),
    ));
    let output = run_with_service(&service, args).await?;
    print!("{output}");
    Ok(())
}

fn validate_credential_id(credential_id: &str) -> Result<String> {
    let trimmed = credential_id.trim();
    ensure!(
        !trimmed.is_empty()
            && !trimmed.contains("..")
            && !trimmed.contains('/')
            && !trimmed.contains('\\')
            && trimmed
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_'),
        "invalid credential id `{credential_id}`"
    );
    Ok(trimmed.to_string())
}

fn read_secret_input(credential_id: &str) -> Result<String> {
    use std::io::{IsTerminal, Read};

    let mut value = String::new();
    if std::io::stdin().is_terminal() {
        #[cfg(not(feature = "tui"))]
        anyhow::bail!(
            "interactive secret prompt requires the full `alan` CLI (or pipe secret via stdin)"
        );
        #[cfg(feature = "tui")]
        {
            use std::io::Write;
            print!("Secret for {credential_id}: ");
            std::io::stdout().flush()?;
            let _echo = alan_tui::terminal::StdinEchoGuard::disable_if_tty()
                .map_err(|err| anyhow::anyhow!("disable terminal echo for secret entry: {err}"))?;
            let read_res = std::io::stdin().read_line(&mut value);
            println!();
            read_res?;
        }
    } else {
        std::io::stdin().read_to_string(&mut value)?;
    }
    let trimmed = value.trim();
    ensure!(
        !trimmed.is_empty(),
        "secret for `{credential_id}` must not be empty"
    );
    Ok(trimmed.to_string())
}

fn run_set_secret(credential_id: &str) -> Result<()> {
    let credential_id = validate_credential_id(credential_id)?;
    let host = HostStorePaths::detect()?;
    let secret = read_secret_input(&credential_id)?;
    SecretStore::from_directory(&host.credentials)?.set_named_secret(&credential_id, &secret)?;
    println!("Stored secret for `{credential_id}` in Host Store.");
    Ok(())
}

/// Executes `QArgs` against an explicit `PackageService` using read-only `/mnt/import/source` mounts
/// and `/bin/q` -> `/mnt/package/ctl` (never bypassing Service Manager).
pub async fn run_with_service(service: &Arc<PackageService>, args: QArgs) -> Result<String> {
    match args.action {
        QAction::Tap { action } => return run_tap(service, action).await,
        QAction::Search { query, tap, json } => return run_search(service, query, tap, json).await,
        QAction::Stage { package_ref, json } => return run_stage(service, package_ref, json).await,
        QAction::Approve {
            staged_id,
            expected_tree_sha256,
            json,
        } => return run_approve(service, staged_id, expected_tree_sha256, json).await,
        QAction::Reject { staged_id, json } => return run_reject(service, staged_id, json).await,
        QAction::Verify { json } => return run_verify(service, json).await,
        QAction::List { json: true } => {
            return render_packages_json(service);
        }
        QAction::Inspect { package_id, json } => {
            validate_package_id(&package_id)?;
            let record = service.resolve(&package_id)?;
            let binding = service.root_binding(&package_id)?;
            let status = service.package_status_doc(&package_id)?;
            if json {
                let manifest = service.package_manifest_doc(&package_id)?;
                let provenance = service.package_provenance_doc(&package_id)?;
                return render_package_inspection_json(
                    &record,
                    binding.as_ref(),
                    &manifest,
                    &provenance,
                    &status,
                );
            }
            return Ok(render_package_inspection(
                &record,
                binding.as_ref(),
                &status,
            ));
        }
        QAction::Enable {
            package_id,
            access,
            allow_network,
            grant_dirs,
            allow_local_unix_sockets,
            manuals_only,
        } => {
            return run_enable(
                service,
                &package_id,
                access,
                allow_network,
                &grant_dirs,
                allow_local_unix_sockets,
                manuals_only,
            );
        }
        QAction::Disable {
            package_id,
            keep_manuals,
        } => {
            return run_disable(service, &package_id, keep_manuals);
        }
        QAction::Install {
            name,
            catalog_only,
            allow_network,
            expected_tree_sha256,
            json,
            source,
        } => {
            if is_raw_remote_url(&source) {
                bail!(
                    "unsigned remote URL `{source}` is rejected; register a signed Tap via `alan q tap add` and install `<tap>/<pkg>` instead"
                );
            }
            if !is_explicit_local_source(&source) {
                ensure!(
                    name.is_none(),
                    "`--name` is only supported for local directory or `mcp.json` installs (remote Tap packages use their canonical Tap id)"
                );
                ensure!(
                    !allow_network,
                    "`--allow-network` on `alan q install` only applies when importing a local `mcp.json` file (enable network separately via `alan q enable <pkg> --allow-network`)"
                );
                return run_install_remote(service, source, expected_tree_sha256, json).await;
            }
            ensure!(
                expected_tree_sha256.is_none(),
                "`--expected-tree-sha256` applies only to signed remote Tap installs"
            );
            let path = PathBuf::from(&source);
            if path.is_file() {
                return run_install_mcp_json_file(
                    service,
                    name,
                    catalog_only,
                    allow_network,
                    json,
                    &path,
                )
                .await;
            }
            ensure!(
                !allow_network,
                "`--allow-network` on `alan q install` only applies when importing a local `mcp.json` file (directory packages declare capabilities in `alan-package.toml`; enable network separately via `alan q enable <pkg> --allow-network`)"
            );
            let canonical = canonical_package_source_dir(&path)?;
            let package_id = resolve_effective_package_id(name, &canonical)?;
            let q_args = vec![
                "install".to_string(),
                "--name".to_string(),
                package_id.clone(),
                CLI_IMPORT_MOUNT_PATH.to_string(),
            ];
            let result =
                run_q_command_with_package_service(service, Some(&canonical), &q_args).await?;
            let mut text = String::from_utf8_lossy(&result.output).to_string();
            if result.exit_code != 0 {
                bail!("{}", text.trim_end());
            }
            text.push_str(&apply_post_install_binding(
                service,
                &package_id,
                catalog_only,
            )?);
            if json {
                let record = service.resolve(&package_id)?;
                return Ok(format!("{}\n", crate::cli::encode_cli_json(&record)?));
            }
            return Ok(text);
        }
        QAction::Upgrade {
            package_id,
            path: Some(path),
            json,
        } => {
            return run_upgrade_local(service, package_id, &path, json).await;
        }
        QAction::Upgrade {
            package_id,
            path: None,
            json,
        } => {
            return run_upgrade_remote(service, package_id, json).await;
        }
        QAction::Sync {
            name,
            locked: true,
            lock_file,
            json,
            path,
        } => {
            ensure!(
                name.is_none() && path.is_none(),
                "`alan q sync --locked` cannot be combined with `--name` or a local `<path>`"
            );
            return run_sync_locked(service, lock_file.as_deref(), json).await;
        }
        QAction::SetSecret { .. } => {
            bail!(
                "`alan q set-secret` writes to Host Store and must run via `alan q set-secret <credential_id>`"
            );
        }
        _ => {}
    }

    let is_list = matches!(args.action, QAction::List { .. });
    let mut sync_json = false;
    let mut synced_package_id = None;
    let (host_source_dir, q_args) = match args.action {
        QAction::List { json: false } => (None, vec!["list".to_string()]),
        QAction::Uninstall { package_id } => {
            validate_package_id(&package_id)?;
            (None, vec!["uninstall".to_string(), package_id])
        }
        QAction::Sync {
            name,
            locked: false,
            lock_file,
            json,
            path,
        } => {
            ensure!(lock_file.is_none(), "`--lock-file` requires `--locked`");
            sync_json = json;
            match path {
                Some(path) => {
                    let canonical = canonical_package_source_dir(&path)?;
                    let package_id = resolve_effective_package_id(name, &canonical)?;
                    synced_package_id = Some(package_id.clone());
                    let q_args = vec![
                        "sync".to_string(),
                        "--name".to_string(),
                        package_id,
                        CLI_IMPORT_MOUNT_PATH.to_string(),
                    ];
                    (Some(canonical), q_args)
                }
                None => {
                    ensure!(
                        name.is_none(),
                        "`--name` requires passing a local `<path>` to `alan q sync`"
                    );
                    (None, vec!["sync".to_string()])
                }
            }
        }
        QAction::Tap { .. }
        | QAction::Search { .. }
        | QAction::Stage { .. }
        | QAction::Approve { .. }
        | QAction::Reject { .. }
        | QAction::Verify { .. }
        | QAction::List { json: true }
        | QAction::Inspect { .. }
        | QAction::Enable { .. }
        | QAction::Disable { .. }
        | QAction::Install { .. }
        | QAction::Upgrade { .. }
        | QAction::Sync { locked: true, .. }
        | QAction::SetSecret { .. } => {
            unreachable!("handled above")
        }
    };

    let result =
        run_q_command_with_package_service(service, host_source_dir.as_deref(), &q_args).await?;
    let mut text = String::from_utf8_lossy(&result.output).to_string();
    if result.exit_code != 0 {
        bail!("{}", text.trim_end());
    }
    if let Some(ref package_id) = synced_package_id
        && text.starts_with("upgrade held")
    {
        let status = service.package_status_doc(package_id)?;
        if status.upgrade_held
            && let Some(staged_id) = status.pending_upgrade_id.as_deref()
        {
            let shell = Shell::new(InProcessTransport::new(service.file_server()));
            if let Ok(bytes) = shell
                .cat(&format!("/installed/{package_id}/pending_upgrade.json"))
                .await
                && let Ok(review) =
                    serde_json::from_slice::<alan_service_manager::StagedPackageReview>(&bytes)
            {
                if sync_json {
                    return Ok(format!(
                        "{}\n",
                        crate::cli::encode_cli_json(&serde_json::json!({
                            "action": "upgrade_held",
                            "locked": false,
                            "staged_id": staged_id,
                            "staged_review": review,
                        }))?
                    ));
                }
                return Ok(render_staged_review(&review, true));
            }
        }
    }
    if sync_json {
        let payload = if let Some(package_id) = synced_package_id {
            let record = service.resolve(&package_id)?;
            serde_json::json!({
                "action": "sync",
                "locked": false,
                "message": text.trim_end(),
                "package": record,
            })
        } else {
            let catalog = service.catalog()?;
            serde_json::json!({
                "action": "sync",
                "locked": false,
                "message": text.trim_end(),
                "catalog": catalog,
            })
        };
        return Ok(format!("{}\n", crate::cli::encode_cli_json(&payload)?));
    }
    if is_list {
        text = annotate_list_with_root_bindings(service, &text)?;
    }
    Ok(text)
}

fn run_enable(
    service: &Arc<PackageService>,
    package_id: &str,
    access: Option<ServiceAccessArg>,
    allow_network: bool,
    grant_dirs: &[String],
    allow_local_unix_sockets: bool,
    manuals_only: bool,
) -> Result<String> {
    validate_package_id(package_id)?;
    let record = service.resolve(package_id)?;
    if manuals_only {
        ensure!(
            access.is_none()
                && !allow_network
                && grant_dirs.is_empty()
                && !allow_local_unix_sockets,
            "`--manuals-only` cannot be combined with `--access`, `--allow-network`, `--grant-dir`, or `--allow-local-unix-sockets`"
        );
        service.bind_for_root(package_id, RootBindingMode::Manuals, None)?;
        let manuals = comma_manual_ids(&record);
        return Ok(format!(
            "enabled `{package_id}` in `manuals` mode (manuals: {}; takes effect on next `alan` invocation)\n",
            if manuals.is_empty() { "none" } else { &manuals }
        ));
    }

    let has_services = record.facets.has_services();
    if access.is_some() {
        ensure!(
            has_services,
            "`--access` only applies to packages declaring `services`"
        );
    }
    if !grant_dirs.is_empty() || allow_local_unix_sockets {
        ensure!(
            record.facets.has_ap_services(),
            "`--grant-dir` and `--allow-local-unix-sockets` only apply to packages with an `ap` fileserver service"
        );
    }
    let allows_network = record.facets.allows_network();
    ensure!(
        !allow_network || allows_network,
        "package `{package_id}` does not declare `allow_network = true`"
    );
    let commands_require_network = record.facets.commands.iter().any(|cmd| cmd.allow_network);
    if !has_services && commands_require_network {
        ensure!(
            allow_network,
            "package `{package_id}` requires `--allow-network` to enable outbound egress for its commands"
        );
    }

    let parsed_grant_dirs = grant_dirs
        .iter()
        .map(|raw| binding::parse_grant_dir_arg(raw))
        .collect::<Result<Vec<_>>>()?;
    let effective_access = access
        .map(Into::into)
        .unwrap_or(FileserverMountAccess::ReadOnly);
    let existing = service.root_binding(package_id)?;
    let (host_grant_ids, allowed_mounts) = existing
        .map(|b| (b.host_grant_ids, b.allowed_mounts))
        .unwrap_or_default();
    let activation = RootActivationOptions {
        access: effective_access,
        allow_network,
        host_grant_ids,
        allowed_mounts,
        grant_dirs: parsed_grant_dirs,
        allow_local_unix_sockets,
    };
    let saved = service.bind_for_root(package_id, RootBindingMode::Active, Some(activation))?;

    let mut details = Vec::new();
    if has_services {
        let mounts = record
            .facets
            .services
            .iter()
            .map(|svc| svc.mount_path())
            .collect::<Vec<_>>()
            .join(", ");
        details.push(format!("mounts=[{mounts}]"));
        details.push(format!("access={}", effective_access.as_str()));
    }
    if record.facets.has_commands() {
        let cmds = record
            .facets
            .commands
            .iter()
            .map(|cmd| format!("/bin/{}", cmd.name))
            .collect::<Vec<_>>()
            .join(", ");
        details.push(format!("commands=[{cmds}]"));
    }
    if allows_network || allow_network {
        details.push(format!("allow_network={allow_network}"));
    }
    if !saved.grant_dirs.is_empty() {
        details.push(format!("grant_dirs={}", saved.grant_dirs.len()));
    }
    if saved.allow_local_unix_sockets {
        details.push("allow_local_unix_sockets=true".to_string());
    }
    if record.has_risk(PackageRiskFlag::UnpinnedRunner) {
        details.push("risk=unpinned_runner".to_string());
    }
    let summary = if details.is_empty() {
        let facets = record.facets.facet_tags().join(",");
        format!("active ({facets})")
    } else {
        format!("active {}", details.join(" "))
    };
    Ok(format!(
        "enabled `{package_id}` ({summary}; takes effect on next `alan` invocation)\n"
    ))
}

fn run_disable(
    service: &Arc<PackageService>,
    package_id: &str,
    keep_manuals: bool,
) -> Result<String> {
    validate_package_id(package_id)?;
    if keep_manuals {
        let record = service.resolve(package_id)?;
        service.bind_for_root(package_id, RootBindingMode::Manuals, None)?;
        let manuals = comma_manual_ids(&record);
        return Ok(format!(
            "downgraded `{package_id}` to `manuals` (manuals kept: {}; runtime disabled on next `alan` invocation)\n",
            if manuals.is_empty() { "none" } else { &manuals }
        ));
    }
    let removed = service.unbind_for_root(package_id)?;
    Ok(if removed {
        format!("disabled `{package_id}` from Root bindings\n")
    } else {
        format!("`{package_id}` was not bound to Root\n")
    })
}

async fn run_install_mcp_json_file(
    service: &Arc<PackageService>,
    name: Option<String>,
    _catalog_only: bool,
    allow_network: bool,
    json: bool,
    path: &Path,
) -> Result<String> {
    use std::fmt::Write;

    if let Some(ref pkg_id) = name {
        validate_package_id(pkg_id)?;
    }
    let canonical = std::fs::canonicalize(path)
        .with_context(|| format!("inspect mcp.json source `{}`", path.display()))?;
    ensure!(
        canonical.is_file(),
        "mcp.json source `{}` must be a regular file",
        canonical.display()
    );
    let raw_json = std::fs::read_to_string(&canonical)
        .with_context(|| format!("read mcp.json `{}`", canonical.display()))?;
    let request_id = format!("q-import-mcp-{}", uuid::Uuid::new_v4().simple());
    let command = PackageCommand::ImportMcpJson {
        request_id: request_id.clone(),
        raw_json,
        allow_network,
        package_id: name,
        pin_versions: BTreeMap::new(),
    };
    let payload = serde_json::to_vec(&command)?;
    let shell = Shell::new(InProcessTransport::new(service.file_server()));
    shell
        .write("/ctl", &payload)
        .await
        .map_err(|code| anyhow::anyhow!("submit import_mcp_json to /mnt/package/ctl: {code:?}"))?;
    let result_bytes = shell
        .cat("/result")
        .await
        .map_err(|code| anyhow::anyhow!("read /mnt/package/result: {code:?}"))?;
    let results: BTreeMap<String, PackageCommandResult> =
        serde_json::from_slice(&result_bytes).context("decode Package Service result")?;
    let result = results
        .get(&request_id)
        .context("Package Service returned no matching import_mcp_json result")?;
    if !result.success && result.action != "upgrade_held" {
        bail!("import_mcp_json failed: {}", result.message);
    }
    if json {
        return Ok(format!("{}\n", crate::cli::encode_cli_json(result)?));
    }

    let mut out = String::new();
    for record in &result.packages {
        let _ = writeln!(out, "installed {} {}", record.id, record.revision);
        if record.has_risk(PackageRiskFlag::UnpinnedRunner) {
            let _ = writeln!(
                out,
                "warning: `{}` carries risk flag `unpinned_runner` (floating external runner)",
                record.id
            );
        }
        if let Some(existing) = service.root_binding(&record.id)? {
            let label = format_root_binding_label(Some(&existing));
            let _ = writeln!(out, "root_binding: preserved ({label})");
        } else {
            let _ = writeln!(
                out,
                "root_binding: catalog (run `alan q enable {}` for read-only `/mnt/mcp/...` discovery or `--access rw` for policy-gated calls)",
                record.id
            );
        }
    }
    let held_reviews: Vec<_> = if !result.staged_reviews.is_empty() {
        result.staged_reviews.iter().collect()
    } else {
        result.staged_review.iter().collect()
    };
    for review in held_reviews {
        out.push_str(&render_staged_review(review, true));
    }
    Ok(out)
}

fn apply_post_install_binding(
    service: &Arc<PackageService>,
    package_id: &str,
    catalog_only: bool,
) -> Result<String> {
    use std::fmt::Write;
    let record = service.resolve(package_id)?;
    let mut note = String::new();

    if record.has_risk(PackageRiskFlag::UnpinnedRunner) {
        let _ = writeln!(
            note,
            "warning: `{package_id}` carries risk flag `unpinned_runner` (floating external runner)"
        );
    }

    if let Some(existing) = service.root_binding(package_id)? {
        let label = format_root_binding_label(Some(&existing));
        let _ = writeln!(note, "root_binding: preserved ({label})");
        if existing.mode == RootBindingMode::Manuals {
            emit_inactive_runtime_hint(&mut note, package_id, &record);
        }
        return Ok(note);
    }

    if catalog_only {
        let _ = writeln!(
            note,
            "root_binding: catalog-only (run `alan q enable {package_id}` when ready)"
        );
        return Ok(note);
    }

    if record.facets.has_manuals() {
        match service.bind_for_root(package_id, RootBindingMode::Manuals, None) {
            Ok(_) => {
                let _ = writeln!(
                    note,
                    "root_manuals: attached ({})",
                    comma_manual_ids(&record)
                );
            }
            Err(err) => {
                let _ = writeln!(
                    note,
                    "warning: installed to catalog only; manuals were not auto-attached: {err:#}"
                );
                return Ok(note);
            }
        }
    }

    emit_inactive_runtime_hint(&mut note, package_id, &record);
    Ok(note)
}

fn annotate_list_with_root_bindings(service: &Arc<PackageService>, raw: &str) -> Result<String> {
    if raw.trim() == "no packages installed" {
        return Ok(raw.to_string());
    }
    let bindings = service
        .list_root_bindings()?
        .into_iter()
        .map(|binding| (binding.package_id.clone(), binding))
        .collect::<BTreeMap<_, _>>();
    let mut out = String::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(package_id) = trimmed.split_whitespace().next() else {
            out.push_str(line);
            out.push('\n');
            continue;
        };
        let Ok(record) = service.resolve(package_id) else {
            out.push_str(line);
            out.push('\n');
            continue;
        };
        let root_label = effective_root_binding_label(&record, bindings.get(package_id));
        out.push_str(line);
        out.push_str(&format!(" root={root_label}\n"));
    }
    Ok(out)
}

fn canonical_package_source_dir(path: &Path) -> Result<PathBuf> {
    let canonical = std::fs::canonicalize(path)
        .with_context(|| format!("inspect package source `{}`", path.display()))?;
    ensure!(
        canonical.is_dir(),
        "package source `{}` must be a directory (or an `mcp.json` file)",
        canonical.display()
    );
    Ok(canonical)
}

fn resolve_effective_package_id(explicit: Option<String>, source_dir: &Path) -> Result<String> {
    if let Some(name) = explicit {
        validate_package_id(&name)?;
        return Ok(name);
    }
    let leaf = source_dir
        .file_name()
        .and_then(|value| value.to_str())
        .with_context(|| {
            format!(
                "package directory `{}` has no valid UTF-8 leaf; pass `--name <package-id>`",
                source_dir.display()
            )
        })?;
    validate_package_id(leaf).with_context(|| {
        format!("directory leaf `{leaf}` is not a canonical package id; choose one with `--name`")
    })?;
    Ok(leaf.to_string())
}
