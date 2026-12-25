//! Quartermaster `alan q` CLI commands routed cleanly through Package Service and `/bin/q`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use alan_os_host::SystemStorePaths;
use alan_service_manager::{
    CLI_IMPORT_MOUNT_PATH, FileserverMountAccess, FileserverTransportSpec, PackageExportKind,
    PackageKind, PackageRecord, PackageService, PackageState, RootBindingMode,
    RootFileserverActivation, RootPackageBinding, run_q_command_with_package_service,
    validate_package_id,
};
use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Subcommand, ValueEnum};

/// Top-level arguments for `alan q`.
#[derive(Debug, Args)]
pub struct QArgs {
    #[command(subcommand)]
    pub action: QAction,
}

/// Access mode exposed when enabling a Quartermaster `fileserver` package.
#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum)]
pub enum FileserverAccessArg {
    #[value(alias = "ro")]
    ReadOnly,
    #[value(alias = "rw")]
    ReadWrite,
}

impl From<FileserverAccessArg> for FileserverMountAccess {
    fn from(value: FileserverAccessArg) -> Self {
        match value {
            FileserverAccessArg::ReadOnly => Self::ReadOnly,
            FileserverAccessArg::ReadWrite => Self::ReadWrite,
        }
    }
}

/// Supported Quartermaster hub subcommands.
#[derive(Debug, Subcommand)]
pub enum QAction {
    /// Install a package (`skill`, `mcp`, `tool`, `provider`, or `fileserver`) from a local directory.
    Install {
        /// Optional explicit canonical package identifier (`[a-z0-9]+(?:-[a-z0-9]+)*`).
        #[arg(long)]
        name: Option<String>,
        /// Catalog the immutable revision only without attaching Companion Skills to Root.
        #[arg(long = "catalog-only")]
        catalog_only: bool,
        /// Local directory containing `SKILL.md` or `alan-package.toml` / `package.toml`.
        path: PathBuf,
    },
    /// Bind an installed package for the Root Agent (`Active` runtime or `--skills-only`).
    Enable {
        /// Installed canonical package identifier.
        package_id: String,
        /// Fileserver mount access (`read-only`/`ro` or `read-write`/`rw`; defaults to `read-only`).
        #[arg(long, value_enum)]
        access: Option<FileserverAccessArg>,
        /// Authorize outbound network inside OS confinement (requires manifest `allow_network = true`).
        #[arg(long = "allow-network")]
        allow_network: bool,
        /// Explicitly grant a host directory to a confined `fileserver` (`<PATH>[:ro|:rw]`, repeatable).
        #[arg(long = "grant-dir", value_name = "PATH[:ro|:rw]")]
        grant_dirs: Vec<String>,
        /// Authorize local AF_UNIX socket connections for a confined `fileserver`.
        #[arg(long = "allow-local-unix-sockets")]
        allow_local_unix_sockets: bool,
        /// Project MCP discovery files on demand instead of registering direct tools.
        #[arg(
            long,
            conflicts_with_all = [
                "skills_only",
                "allow_network",
                "access",
                "grant_dirs",
                "allow_local_unix_sockets"
            ]
        )]
        mcp2fs: bool,
        /// Also accept policy-gated file calls on a persistent project Root.
        #[arg(long, requires = "mcp2fs")]
        allow_calls: bool,
        /// Attach read-only Skills / Companion Skills only without enabling runtime execution.
        #[arg(long = "skills-only")]
        skills_only: bool,
    },
    /// Unbind an installed package from Root (optionally retaining `SkillsOnly` instructions).
    Disable {
        /// Installed canonical package identifier.
        package_id: String,
        /// Keep read-only Skills / Companion Skills attached while disabling runtime capabilities.
        #[arg(long = "keep-skills")]
        keep_skills: bool,
    },
    /// List installed and preinstalled Quartermaster packages and their export kinds.
    List {
        /// Emit structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Inspect one installed Quartermaster package and its export metadata.
    Inspect {
        /// Installed canonical package identifier.
        package_id: String,
        /// Emit structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Upgrade an operator-installed package from an updated local directory.
    Upgrade {
        /// Installed canonical package identifier.
        package_id: String,
        /// Local package directory.
        path: PathBuf,
    },
    /// Uninstall an operator-installed package cleanly.
    Uninstall {
        /// Installed canonical package identifier.
        package_id: String,
    },
    /// Verify installed packages or atomically install/upgrade from a local directory.
    Sync {
        /// Optional explicit canonical package identifier when syncing a local directory.
        #[arg(long)]
        name: Option<String>,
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
    let host = alan_os_host::HostStorePaths::detect()?;
    let secret = read_secret_input(&credential_id)?;
    alan_os_host::SecretStore::from_directory(&host.credentials)?
        .set_named_secret(&credential_id, &secret)?;
    println!("Stored secret for `{credential_id}` in Host Store.");
    Ok(())
}

/// Executes `QArgs` against an explicit `PackageService` using read-only `/mnt/import/source` mounts
/// and `/bin/q` -> `/mnt/package/ctl` (never bypassing Service Manager).
pub async fn run_with_service(service: &Arc<PackageService>, args: QArgs) -> Result<String> {
    match args.action {
        QAction::List { json: true } => {
            return binding::render_packages_json(service);
        }
        QAction::Inspect { package_id, json } => {
            validate_package_id(&package_id)?;
            let record = service.resolve(&package_id)?;
            let binding = service.root_binding(&package_id)?;
            if json {
                return binding::render_package_inspection_json(&record, binding.as_ref());
            }
            return Ok(render_package_inspection(&record, binding.as_ref()));
        }
        QAction::Enable {
            package_id,
            access,
            allow_network,
            grant_dirs,
            allow_local_unix_sockets,
            mcp2fs,
            allow_calls,
            skills_only,
        } => {
            validate_package_id(&package_id)?;
            let record = service.resolve(&package_id)?;
            if mcp2fs {
                ensure!(
                    !skills_only
                        && !allow_network
                        && access.is_none()
                        && grant_dirs.is_empty()
                        && !allow_local_unix_sockets,
                    "unexpected mcp2fs options"
                );
                let mode = [RootBindingMode::Mcp2fs, RootBindingMode::Mcp2fsCalls]
                    [usize::from(allow_calls)];
                service.bind_for_root(&package_id, mode, None)?;
                return Ok(format!(
                    "enabled `{package_id}` in `{}` mode on next launch\n",
                    mode.as_str()
                ));
            }
            if skills_only {
                ensure!(
                    access.is_none()
                        && !allow_network
                        && grant_dirs.is_empty()
                        && !allow_local_unix_sockets,
                    "`--skills-only` cannot be combined with `--access`, `--allow-network`, `--grant-dir`, or `--allow-local-unix-sockets`"
                );
                service.bind_for_root(&package_id, RootBindingMode::SkillsOnly, None)?;
                let skills = comma_skill_ids(&record);
                return Ok(format!(
                    "enabled `{package_id}` in `skills_only` mode (skills: {}; takes effect on next `alan` invocation)\n",
                    if skills.is_empty() { "none" } else { &skills }
                ));
            }
            if record.export_kind == PackageExportKind::Fileserver {
                let fs_access = access
                    .map(Into::into)
                    .unwrap_or(FileserverMountAccess::ReadOnly);
                let parsed_grant_dirs = grant_dirs
                    .iter()
                    .map(|raw| binding::parse_grant_dir_arg(raw))
                    .collect::<Result<Vec<_>>>()?;
                let activation = RootFileserverActivation {
                    access: fs_access,
                    allow_network,
                    host_grant_ids: Vec::new(),
                    grant_dirs: parsed_grant_dirs,
                    allow_local_unix_sockets,
                };
                let saved = service.bind_for_root(
                    &package_id,
                    RootBindingMode::Active,
                    Some(activation),
                )?;
                let service_id = record
                    .fileserver_export
                    .as_ref()
                    .map(|fs| fs.service_id.as_str())
                    .unwrap_or(package_id.as_str());
                let saved_fs = saved.fileserver.as_ref();
                let mut extras = String::new();
                if let Some(fs) = saved_fs {
                    if !fs.grant_dirs.is_empty() {
                        extras.push_str(&format!(" grant_dirs={}", fs.grant_dirs.len()));
                    }
                    if fs.allow_local_unix_sockets {
                        extras.push_str(" allow_local_unix_sockets=true");
                    }
                }
                return Ok(format!(
                    "enabled `{package_id}` (`active` fileserver `/mnt/{service_id}` access={} allow_network={allow_network}{extras}; takes effect on next `alan` invocation)\n",
                    fs_access.as_str()
                ));
            }
            ensure!(
                grant_dirs.is_empty() && !allow_local_unix_sockets,
                "`--grant-dir` and `--allow-local-unix-sockets` only apply to `fileserver` packages"
            );
            if record.export_kind == PackageExportKind::Tool {
                ensure!(
                    access.is_none(),
                    "`--access` only applies to `fileserver` packages"
                );
                let requires_network = record.tool_exports.iter().any(|tool| tool.allow_network);
                ensure!(
                    allow_network == requires_network,
                    if requires_network {
                        format!(
                            "tool package `{package_id}` requires `--allow-network` to enable outbound egress"
                        )
                    } else {
                        format!(
                            "tool package `{package_id}` does not declare `allow_network = true`"
                        )
                    }
                );
                service.bind_for_root(&package_id, RootBindingMode::Active, None)?;
                return Ok(format!(
                    "enabled `{package_id}` (`active` tool allow_network={allow_network}; takes effect on next `alan` invocation)\n"
                ));
            }
            ensure!(
                access.is_none() && !allow_network,
                "`--access` and `--allow-network` only apply to `fileserver` or network-enabled `tool` packages"
            );
            service.bind_for_root(&package_id, RootBindingMode::Active, None)?;
            return Ok(format!(
                "enabled `{package_id}` (`active` {}; takes effect on next `alan` invocation)\n",
                record.export_kind.as_str()
            ));
        }
        QAction::Disable {
            package_id,
            keep_skills,
        } => {
            validate_package_id(&package_id)?;
            if keep_skills {
                let record = service.resolve(&package_id)?;
                service.bind_for_root(&package_id, RootBindingMode::SkillsOnly, None)?;
                let skills = comma_skill_ids(&record);
                return Ok(format!(
                    "downgraded `{package_id}` to `skills_only` (skills kept: {}; runtime disabled on next `alan` invocation)\n",
                    if skills.is_empty() { "none" } else { &skills }
                ));
            }
            let removed = service.unbind_for_root(&package_id)?;
            return Ok(if removed {
                format!("disabled `{package_id}` from Root bindings\n")
            } else {
                format!("`{package_id}` was not bound to Root\n")
            });
        }
        QAction::SetSecret { .. } => {
            bail!(
                "`alan q set-secret` writes to Host Store and must run via `alan q set-secret <credential_id>`"
            );
        }
        _ => {}
    }

    let is_list = matches!(args.action, QAction::List { .. });
    let mut post_install: Option<(String, bool)> = None;
    let (host_source_dir, q_args) = match args.action {
        QAction::Install {
            name,
            catalog_only,
            path,
        } => {
            let canonical = canonical_package_source_dir(&path)?;
            let package_id = resolve_effective_package_id(name, &canonical)?;
            post_install = Some((package_id.clone(), catalog_only));
            let q_args = vec![
                "install".to_string(),
                "--name".to_string(),
                package_id,
                CLI_IMPORT_MOUNT_PATH.to_string(),
            ];
            (Some(canonical), q_args)
        }
        QAction::List { json: false } => (None, vec!["list".to_string()]),
        QAction::List { json: true }
        | QAction::Inspect { .. }
        | QAction::Enable { .. }
        | QAction::Disable { .. }
        | QAction::SetSecret { .. } => {
            unreachable!("handled above")
        }
        QAction::Upgrade { package_id, path } => {
            validate_package_id(&package_id)?;
            let canonical = canonical_package_source_dir(&path)?;
            let q_args = vec![
                "upgrade".to_string(),
                package_id,
                CLI_IMPORT_MOUNT_PATH.to_string(),
            ];
            (Some(canonical), q_args)
        }
        QAction::Uninstall { package_id } => {
            validate_package_id(&package_id)?;
            (None, vec!["uninstall".to_string(), package_id])
        }
        QAction::Sync { name, path } => match path {
            Some(path) => {
                let canonical = canonical_package_source_dir(&path)?;
                let package_id = resolve_effective_package_id(name, &canonical)?;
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
        },
    };

    let result =
        run_q_command_with_package_service(service, host_source_dir.as_deref(), &q_args).await?;
    let mut text = String::from_utf8_lossy(&result.output).to_string();
    if result.exit_code != 0 {
        bail!("{}", text.trim_end());
    }
    if let Some((package_id, catalog_only)) = post_install {
        text.push_str(&apply_post_install_binding(
            service,
            &package_id,
            catalog_only,
        )?);
    } else if is_list {
        text = annotate_list_with_root_bindings(service, &text)?;
    }
    Ok(text)
}

mod binding;
use binding::{comma_skill_ids, emit_inactive_runtime_hint, format_root_binding_label};

fn apply_post_install_binding(
    service: &Arc<PackageService>,
    package_id: &str,
    catalog_only: bool,
) -> Result<String> {
    use std::fmt::Write;
    let record = service.resolve(package_id)?;
    let mut note = String::new();

    if let Some(existing) = service.root_binding(package_id)? {
        let label = format_root_binding_label(Some(&existing));
        let _ = writeln!(note, "root_binding: preserved ({label})");
        if existing.mode == RootBindingMode::SkillsOnly {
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

    if !record.exports.is_empty() {
        match service.bind_for_root(package_id, RootBindingMode::SkillsOnly, None) {
            Ok(_) => {
                let _ = writeln!(note, "root_skills: attached ({})", comma_skill_ids(&record));
            }
            Err(err) => {
                let _ = writeln!(
                    note,
                    "warning: installed to catalog only; Companion Skills were not auto-attached: {err:#}"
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
        .collect::<std::collections::BTreeMap<_, _>>();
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
        let root_label = match record.kind {
            PackageKind::Preinstalled => "preinstalled".to_string(),
            PackageKind::Installed => format_root_binding_label(bindings.get(package_id)),
        };
        out.push_str(line);
        out.push_str(&format!(" root={root_label}"));
        if record.export_kind != PackageExportKind::Skill && !record.exports.is_empty() {
            let skills = record
                .exports
                .iter()
                .map(|export| export.skill_id.as_str())
                .collect::<Vec<_>>()
                .join(",");
            out.push_str(&format!(" companion_skills={skills}"));
        }
        out.push('\n');
    }
    Ok(out)
}

fn canonical_package_source_dir(path: &Path) -> Result<PathBuf> {
    let canonical = std::fs::canonicalize(path)
        .with_context(|| format!("inspect package source `{}`", path.display()))?;
    ensure!(
        canonical.is_dir(),
        "package source `{}` must be a directory",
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

fn render_package_inspection(
    record: &PackageRecord,
    binding: Option<&RootPackageBinding>,
) -> String {
    use std::fmt::Write;

    let mut out = String::new();
    let kind = match record.kind {
        PackageKind::Preinstalled => "preinstalled",
        PackageKind::Installed => "installed",
    };
    let state = match record.state {
        PackageState::Installed => "installed",
        PackageState::Retiring => "retiring",
    };
    let _ = writeln!(out, "package: {}", record.id);
    let _ = writeln!(out, "revision: {}", record.revision);
    let _ = writeln!(out, "ownership: {kind}");
    let _ = writeln!(out, "state: {state}");
    let _ = writeln!(out, "export_kind: {}", record.export_kind.as_str());
    let root_binding = match record.kind {
        PackageKind::Preinstalled => "preinstalled",
        PackageKind::Installed => match binding {
            None => "catalog-only",
            Some(b) => b.mode.as_str(),
        },
    };
    let _ = writeln!(out, "root_binding: {root_binding}");
    if let Some(fs) = binding.and_then(|b| b.fileserver.as_ref()) {
        let _ = writeln!(out, "root_fileserver_access: {}", fs.access.as_str());
        let _ = writeln!(out, "root_fileserver_allow_network: {}", fs.allow_network);
        if fs.allow_local_unix_sockets {
            let _ = writeln!(
                out,
                "root_fileserver_allow_local_unix_sockets: {}",
                fs.allow_local_unix_sockets
            );
        }
        if !fs.grant_dirs.is_empty() {
            let formatted = fs
                .grant_dirs
                .iter()
                .map(|g| format!("{}:{}", g.path.display(), g.access.as_short_str()))
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(out, "root_fileserver_grant_dirs: {formatted}");
        }
    }
    let _ = writeln!(out, "refs: {}", record.reference_count);
    if let Some(version) = record.manifest_version.as_deref() {
        let _ = writeln!(out, "version: {version}");
    }
    if let Some(description) = record.description.as_deref() {
        let _ = writeln!(out, "description: {description}");
    }

    match record.export_kind {
        PackageExportKind::Skill => {
            let skills = record
                .exports
                .iter()
                .map(|export| export.skill_id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(out, "skills: {skills}");
        }
        PackageExportKind::Tool => {
            let tools = record
                .tool_exports
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(out, "tools: {tools}");
        }
        PackageExportKind::Mcp => {
            let servers = record
                .mcp_exports
                .iter()
                .map(|mcp| mcp.server_id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(out, "mcps: {servers}");
        }
        PackageExportKind::Provider => {
            if let Some(provider) = record.provider_export.as_ref() {
                let _ = writeln!(
                    out,
                    "provider: {} ({})",
                    provider.provider_id, provider.protocol
                );
            }
        }
        PackageExportKind::Fileserver => {
            if let Some(fs) = record.fileserver_export.as_ref() {
                let _ = writeln!(out, "service_id: {}", fs.service_id);
                let _ = writeln!(out, "srv_handle: /srv/{}", fs.service_id);
                let _ = writeln!(out, "mount_path: /mnt/{}", fs.service_id);
                let _ = writeln!(out, "entrypoint: {}", fs.entrypoint);
                match &fs.transport {
                    FileserverTransportSpec::Stdio { command, args, .. } => {
                        let _ = writeln!(
                            out,
                            "transport: stdio (command={}, args={:?})",
                            command, args
                        );
                    }
                    FileserverTransportSpec::UnixSocket { socket_name } => {
                        let _ = writeln!(out, "transport: unix_socket (socket={socket_name})");
                    }
                }
                let _ = writeln!(out, "allow_network: {}", fs.allow_network);
                if !fs.network_domains.is_empty() {
                    let _ = writeln!(out, "network_domains: {}", fs.network_domains.join(", "));
                }
                let _ = writeln!(out, "timeout_secs: {}", fs.timeout_secs);
                let _ = writeln!(out, "max_message_bytes: {}", fs.max_message_bytes);
            }
        }
    }
    if record.export_kind != PackageExportKind::Skill && !record.exports.is_empty() {
        let _ = writeln!(out, "companion_skills: {}", comma_skill_ids(record));
    }

    out
}

#[cfg(test)]
#[path = "q/tests.rs"]
mod tests;
