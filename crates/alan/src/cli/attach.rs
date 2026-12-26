//! Symmetric non-owning client TUI attach (`alan attach [--agent <PATH>]`).
//!
//! Connects via `LocalAttachment::connect()` (`AttachClient` / `AgentActorView::Client`)
//! to a live instance selected by `--runtime-dir` or `ALAN_INSTANCE_RUNTIME_DIR`.
//! Exiting the attached TUI only disconnects the client without stopping the remote
//! `AlanOsHost` (ADR-0047).

use std::path::{Path, PathBuf};
#[cfg(any(feature = "tui", test))]
use std::sync::Arc;

use alan_os_host::HostEndpointPaths;
#[cfg(feature = "tui")]
use alan_os_host::remote_iroh::ReverseExportHandle;
use alan_os_host::remote_iroh::{ReverseExportAccess, validate_export_name};
#[cfg(any(feature = "tui", test))]
use alan_os_host::{AttachedNamespace, LocalAttachment};
use alan_service_manager::desktopfs::valid_app_id;
#[cfg(any(feature = "tui", test))]
use alan_service_manager::desktopfs::{
    DesktopFs, DesktopFsConfig, UnixNshAgentBridge, default_platform,
};
#[cfg(any(feature = "tui", test))]
use alan_shell::Shell;
use anyhow::{Context, Result};
use clap::Args;

/// Parsed `--export <name>=<local-dir>[:ro|:rw]` specification for `alan attach --remote`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReverseExportSpec {
    pub name: String,
    pub local_dir: PathBuf,
    pub access: ReverseExportAccess,
}

/// Parse one `--export <name>=<local-dir>[:ro|:rw]` argument.
///
/// Defaults to fail-closed read-only (`:ro`) when no access suffix is specified.
pub fn parse_reverse_export_spec(raw: &str) -> Result<ReverseExportSpec> {
    let (raw_name, raw_target) = raw.split_once('=').with_context(|| {
        format!("invalid `--export` value `{raw}`: expected `<name>=<local-dir>[:ro|:rw]`")
    })?;
    let name = validate_export_name(raw_name)
        .map_err(|_| anyhow::anyhow!("invalid `--export` mount name `{raw_name}` in `{raw}`"))?;
    let (raw_path, access) = if let Some(path) = raw_target.strip_suffix(":ro") {
        (path, ReverseExportAccess::ReadOnly)
    } else if let Some(path) = raw_target.strip_suffix(":rw") {
        (path, ReverseExportAccess::ReadWrite)
    } else {
        (raw_target, ReverseExportAccess::ReadOnly)
    };
    let trimmed_path = raw_path.trim();
    anyhow::ensure!(
        !trimmed_path.is_empty(),
        "invalid `--export` value `{raw}`: local directory path must not be empty"
    );
    Ok(ReverseExportSpec {
        name,
        local_dir: PathBuf::from(trimmed_path),
        access,
    })
}

/// Parse and validate repeatable `--export-desktop-app <APP_ID>` arguments for
/// reverse-exporting allowlisted local desktop apps at `/mnt/term/desktop`.
pub fn parse_export_desktop_apps(raw: &[String]) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for entry in raw {
        for part in entry.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            anyhow::ensure!(
                valid_app_id(trimmed),
                "invalid `--export-desktop-app` identifier `{trimmed}`"
            );
            if !out.iter().any(|existing| existing == trimmed) {
                out.push(trimmed.to_string());
            }
        }
    }
    Ok(out)
}

#[cfg(any(feature = "tui", test))]
fn build_reverse_desktop_fs(
    desktop_apps: Vec<String>,
    explicit_nsh_dirs: &[PathBuf],
    env_nsh_dirs: Option<&std::ffi::OsStr>,
) -> Arc<DesktopFs> {
    // Reverse-exported CLI desktop mounts stay strictly read-only until an interactive
    // host-side Yield approval UI (Phase C3 `Alan.app`) is attached.
    let discovery_dirs =
        super::fileserver_desktop::resolve_discovery_dirs(explicit_nsh_dirs, env_nsh_dirs);
    let desktop_cfg = DesktopFsConfig::new()
        .with_read_only(true)
        .with_allowlisted_apps(desktop_apps);
    Arc::new(DesktopFs::new(
        default_platform(),
        Arc::new(UnixNshAgentBridge::new(discovery_dirs)),
        desktop_cfg,
    ))
}

#[cfg(feature = "tui")]
async fn teardown_reverse_exports(
    desktop_export: Option<Arc<DesktopFs>>,
    export_handles: Vec<ReverseExportHandle>,
) {
    if let Some(desktop) = desktop_export {
        let _ = desktop
            .trigger_takeover("remote attach session closed")
            .await;
    }
    for handle in export_handles {
        handle.close().await;
    }
}

/// Arguments for `alan attach`.
#[derive(Args, Debug, Clone)]
pub struct AttachArgs {
    /// Target Agent Process path inside the mounted namespace (e.g. `/agent/root` or `/agent/8`).
    #[arg(long, value_name = "PATH", default_value = "/agent/root")]
    pub agent: String,
    /// Runtime directory of the live Alan instance (overrides `ALAN_INSTANCE_RUNTIME_DIR`).
    #[arg(long = "runtime-dir", value_name = "PATH")]
    pub runtime_dir: Option<PathBuf>,
    /// Require this Host boot and a concrete `--agent /agent/<pid>` for a copied handoff.
    #[arg(long, value_name = "UUID")]
    pub boot_id: Option<uuid::Uuid>,
    /// List live attachable Alan instances instead of attaching.
    #[arg(long)]
    pub list: bool,
    /// Emit structured JSON (used with `--list`).
    #[arg(long, requires = "list")]
    pub json: bool,
    /// Attach remotely over Iroh `aP` to a paired peer (device label or Ed25519 `NodeId`).
    #[arg(long, value_name = "PEER", conflicts_with_all = ["runtime_dir", "boot_id", "list", "workstation"])]
    pub remote: Option<String>,
    /// Attach over `aP` to a running Local Persistent VM Workstation (defaults to `default`).
    #[arg(
        long,
        value_name = "NAME",
        num_args = 0..=1,
        default_missing_value = "default",
        conflicts_with_all = ["remote", "runtime_dir", "boot_id", "list"]
    )]
    pub workstation: Option<String>,
    /// Optional existing Remote Attachment Lease ID to reattach without creating a new entry process.
    #[arg(long, value_name = "LEASE_ID", requires = "remote")]
    pub lease: Option<String>,
    /// Custom self-hosted `iroh-relay` URLs for `--remote` (repeatable).
    #[arg(long = "relay", value_name = "URL", requires = "remote")]
    pub relays: Vec<String>,
    /// Bypass direct IP addresses and dial `--remote` strictly over relay.
    #[arg(long = "relay-only", requires = "remote")]
    pub relay_only: bool,
    /// Explicitly reverse-export a local directory into `/mnt/term/<name>` on the remote lease (`<name>=<dir>[:ro|:rw]`, repeatable).
    #[arg(long = "export", value_name = "NAME=DIR[:ro|:rw]", requires = "remote")]
    pub exports: Vec<String>,
    /// Explicitly reverse-export allowlisted local desktop apps read-only into `/mnt/term/desktop` on the remote lease (repeatable).
    #[arg(
        long = "export-desktop-app",
        value_name = "APP_ID",
        requires = "remote"
    )]
    pub export_desktop_apps: Vec<String>,
    /// Explicit `nsh-agent/0.3` discovery directory for reverse-exported desktop apps (repeatable; also `ALAN_DESKTOPFS_NSH_DISCOVERY_DIRS`).
    #[arg(
        long = "export-desktop-nsh-dir",
        value_name = "DIR",
        requires = "export_desktop_apps"
    )]
    pub export_desktop_nsh_dirs: Vec<PathBuf>,
}

/// Validate and normalize an in-namespace `--agent` target path.
pub fn validate_agent_path(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    anyhow::ensure!(!trimmed.is_empty(), "`--agent` path must not be empty");
    anyhow::ensure!(
        trimmed.starts_with("/agent/"),
        "`--agent` path must start with `/agent/` (got `{trimmed}`)"
    );
    let normalized = trimmed.trim_end_matches('/');
    let rest = normalized
        .strip_prefix("/agent/")
        .context("`--agent` path must target a process under `/agent/`")?;
    anyhow::ensure!(
        !rest.is_empty(),
        "`--agent` path must include a target process (e.g. `/agent/root`)"
    );
    for segment in rest.split('/') {
        anyhow::ensure!(
            !segment.is_empty() && segment != "." && segment != "..",
            "invalid `--agent` path `{trimmed}`"
        );
        anyhow::ensure!(
            !segment.chars().any(|c| c.is_control() || c.is_whitespace()),
            "`--agent` path contains invalid whitespace or control characters"
        );
    }
    Ok(normalized.to_string())
}

/// Resolve `HostEndpointPaths` from `--runtime-dir`, `ALAN_INSTANCE_RUNTIME_DIR`, or canonical.
pub(crate) fn resolve_runtime_paths(runtime_dir: Option<&Path>) -> Result<HostEndpointPaths> {
    resolve_runtime_paths_with_env(
        runtime_dir,
        std::env::var_os(super::host::INSTANCE_RUNTIME_DIR_ENV).as_deref(),
    )
}

fn resolve_runtime_paths_with_env(
    runtime_dir: Option<&Path>,
    env_runtime_dir: Option<&std::ffi::OsStr>,
) -> Result<HostEndpointPaths> {
    if let Some(dir) = runtime_dir {
        return HostEndpointPaths::resolve(Some(dir));
    }
    if let Some(env_dir) = env_runtime_dir.filter(|value| !value.is_empty()) {
        return HostEndpointPaths::resolve(Some(&PathBuf::from(env_dir)));
    }
    HostEndpointPaths::canonical()
}

/// Connect via `AttachClient` (`AgentActorView::Client`) and verify the target agent path exists.
#[cfg(any(feature = "tui", test))]
pub(crate) async fn connect_for_attach(
    paths: HostEndpointPaths,
    agent_path: &str,
    boot_id: Option<uuid::Uuid>,
) -> Result<(AttachedNamespace, String)> {
    let normalized = validate_agent_path(agent_path)?;
    let attached = LocalAttachment::new(paths).connect().await?;
    let shell = Shell::new(attached.root.clone());
    if let Some(boot_id) = boot_id {
        let pid = normalized
            .strip_prefix("/agent/")
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|pid| *pid > 0 && normalized == format!("/agent/{pid}"))
            .context("--boot-id requires a concrete --agent /agent/<pid>")?;
        alan_os_host::HostProcessReference { boot_id, pid }.validate(&attached)?;
        let status = shell
            .cat(&format!("/proc/{pid}/status"))
            .await
            .with_context(|| format!("cannot verify Process {pid}"))?;
        anyhow::ensure!(
            status.trim_ascii() == b"running",
            "Process {pid} is no longer running"
        );
    }
    shell
        .ls(&normalized)
        .await
        .map_err(|code| anyhow::anyhow!("target agent `{normalized}` is unavailable: {code:?}"))?;
    Ok((attached, normalized))
}

/// Execute `alan attach`.
pub async fn run(args: AttachArgs) -> Result<()> {
    if args.list {
        return super::host::list_live_instances(args.json);
    }
    #[cfg(not(feature = "tui"))]
    {
        let _ = args;
        anyhow::bail!(
            "`alan attach` interactive TUI is not included in the trimmed `alan-host` bundle; install the full `alan` CLI"
        );
    }
    #[cfg(feature = "tui")]
    {
        let agent_path = validate_agent_path(&args.agent)?;
        if let Some(peer) = args.remote.as_deref() {
            let export_specs: Vec<ReverseExportSpec> = args
                .exports
                .iter()
                .map(|raw| parse_reverse_export_spec(raw))
                .collect::<Result<Vec<_>>>()?;
            let desktop_apps = parse_export_desktop_apps(&args.export_desktop_apps)?;
            if !desktop_apps.is_empty() && export_specs.iter().any(|s| s.name == "desktop") {
                anyhow::bail!(
                    "cannot combine `--export desktop=...` with `--export-desktop-app`: both target `/mnt/term/desktop`"
                );
            }
            for spec in &export_specs {
                anyhow::ensure!(
                    spec.local_dir.is_dir(),
                    "`--export {}={}` path is not an existing directory",
                    spec.name,
                    spec.local_dir.display()
                );
            }
            for dir in &args.export_desktop_nsh_dirs {
                anyhow::ensure!(
                    dir.is_dir(),
                    "`--export-desktop-nsh-dir {}` path is not an existing directory",
                    dir.display()
                );
            }
            let store = alan_os_host::remote_iroh::RemoteHostStore::detect()?;
            let relay_cfg = super::remote::resolve_relay_config(&store, args.relays)?;
            let attached =
                alan_os_host::remote_iroh::IrohRemoteClient::connect_peer_with_relay_only(
                    &store,
                    peer,
                    relay_cfg,
                    args.relay_only,
                    args.lease.as_deref(),
                    alan_os_host::remote_iroh::DEFAULT_REMOTE_CONNECT_TIMEOUT,
                )
                .await?;
            let mut export_handles = Vec::with_capacity(export_specs.len() + 1);
            let mut desktop_export: Option<Arc<DesktopFs>> = None;
            for spec in &export_specs {
                match attached
                    .export_dir(&spec.name, &spec.local_dir, spec.access)
                    .await
                {
                    Ok(handle) => export_handles.push(handle),
                    Err(error) => {
                        teardown_reverse_exports(desktop_export, export_handles).await;
                        attached.disconnect().await;
                        return Err(error);
                    }
                }
            }
            if !desktop_apps.is_empty() {
                let env_nsh_dirs =
                    std::env::var_os(super::fileserver_desktop::ENV_DESKTOPFS_NSH_DISCOVERY_DIRS);
                let desktop_fs = build_reverse_desktop_fs(
                    desktop_apps,
                    &args.export_desktop_nsh_dirs,
                    env_nsh_dirs.as_deref(),
                );
                match attached
                    .export_file_server(
                        "desktop",
                        desktop_fs.clone(),
                        ReverseExportAccess::ReadOnly,
                    )
                    .await
                {
                    Ok(handle) => {
                        desktop_export = Some(desktop_fs);
                        export_handles.push(handle);
                    }
                    Err(error) => {
                        let _ = desktop_fs
                            .trigger_takeover("reverse desktop export failed")
                            .await;
                        teardown_reverse_exports(desktop_export, export_handles).await;
                        attached.disconnect().await;
                        return Err(error);
                    }
                }
            }
            let shell = Shell::new(attached.root.clone());
            if let Err(code) = shell.ls(&agent_path).await {
                let device_label = attached.device_label.clone();
                teardown_reverse_exports(desktop_export, export_handles).await;
                attached.disconnect().await;
                anyhow::bail!(
                    "target remote agent `{agent_path}` on `{device_label}` is unavailable: {code:?}"
                );
            }
            let config = alan_tui::FileBackedRunConfig::new(attached.root.clone(), agent_path);
            let run_result = alan_tui::run_file_backed(config).await;
            teardown_reverse_exports(desktop_export, export_handles).await;
            attached.disconnect().await;
            return run_result;
        }
        let paths = if let Some(ws_name) = args.workstation.as_deref() {
            alan_os_host::workstation_vm::WorkstationVmManager::detect()?
                .running_endpoint_paths(ws_name)?
        } else {
            resolve_runtime_paths(args.runtime_dir.as_deref())?
        };
        let (attached, normalized_agent) =
            connect_for_attach(paths.clone(), &agent_path, args.boot_id).await?;
        let mut config = alan_tui::FileBackedRunConfig::new(attached.root, normalized_agent);
        config.project_control = Some(build_local_project_control_handler(paths, attached.boot_id));
        alan_tui::run_file_backed(config).await
    }
}

/// Build the local Host project/grant control handler shared by bare `alan` and local `alan attach`.
#[cfg(feature = "tui")]
pub fn build_local_project_control_handler(
    paths: HostEndpointPaths,
    project_boot: uuid::Uuid,
) -> alan_tui::ProjectControlHandler {
    std::sync::Arc::new(move |command| {
        let paths = paths.clone();
        Box::pin(async move {
            let host = alan_os_host::HostCommandPlane::new(paths);
            match command {
                alan_tui::ProjectControl::Mount {
                    operation_id,
                    host_path,
                    access,
                } => {
                    let access = match access {
                        alan_tui::ProjectAccess::ReadOnly => {
                            alan_service_manager::HostMountAccess::ReadOnly
                        }
                        alan_tui::ProjectAccess::ReadWrite => {
                            alan_service_manager::HostMountAccess::ReadWrite
                        }
                    };
                    let mounted = match host
                        .mount_project(
                            uuid::Uuid::parse_str(&operation_id)?,
                            project_boot,
                            host_path,
                            access,
                        )
                        .await
                    {
                        Ok(mounted) => mounted,
                        Err(error) => {
                            return Ok(
                                if let Some(rejected) =
                                    error.downcast_ref::<alan_os_host::ProjectMountRejected>()
                                {
                                    alan_tui::ProjectControlResult::MountRejected {
                                        message: rejected.to_string(),
                                    }
                                } else {
                                    alan_tui::ProjectControlResult::MountUncertain {
                                        message: error.to_string(),
                                    }
                                },
                            );
                        }
                    };
                    let label = mounted
                        .host_path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("project")
                        .to_string();
                    Ok(alan_tui::ProjectControlResult::Mounted {
                        receipt: alan_tui::ProjectMountReceipt {
                            grant_id: mounted.grant.id,
                            namespace_path: mounted.grant.namespace_path,
                            label,
                            access: match access {
                                alan_service_manager::HostMountAccess::ReadOnly => {
                                    alan_tui::ProjectAccess::ReadOnly
                                }
                                alan_service_manager::HostMountAccess::ReadWrite => {
                                    alan_tui::ProjectAccess::ReadWrite
                                }
                            },
                        },
                        completion_root: mounted.host_path,
                    })
                }
                alan_tui::ProjectControl::Revoke { grant_id } => {
                    host.revoke_host_mount(grant_id).await?;
                    Ok(alan_tui::ProjectControlResult::Revoked)
                }
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alan_agent_engine::{AgentProcessConfig, LlmClient, MockLlmProvider, ToolRegistry};
    use alan_ap::ErrorCode;
    use alan_os_host::{AlanOsHost, HostBootConfig};

    #[test]
    fn validate_agent_path_accepts_process_paths_and_rejects_invalid_ones() {
        assert_eq!(validate_agent_path("/agent/root").unwrap(), "/agent/root");
        assert_eq!(validate_agent_path("/agent/root/").unwrap(), "/agent/root");
        assert_eq!(validate_agent_path("/agent/8").unwrap(), "/agent/8");
        assert_eq!(
            validate_agent_path("/agent/1/children/2").unwrap(),
            "/agent/1/children/2"
        );

        for invalid in [
            "",
            "   ",
            "agent/root",
            "/agent",
            "/agent/",
            "/proc/1",
            "/agent/../proc",
            "/agent/./root",
            "/agent//root",
            "/agent/root extra",
        ] {
            assert!(
                validate_agent_path(invalid).is_err(),
                "expected `{invalid}` to be rejected"
            );
        }
    }

    #[test]
    fn resolve_runtime_paths_defaults_to_canonical_and_prefers_flag_over_env() {
        let canonical = HostEndpointPaths::canonical().unwrap();
        assert_eq!(
            resolve_runtime_paths_with_env(None, None).unwrap(),
            canonical
        );
        assert_eq!(
            resolve_runtime_paths_with_env(None, Some(std::ffi::OsStr::new(""))).unwrap(),
            canonical
        );

        let explicit = Path::new("/tmp/alan-explicit");
        let env_dir = std::ffi::OsStr::new("/tmp/alan-env");
        let resolved = resolve_runtime_paths_with_env(Some(explicit), Some(env_dir)).unwrap();
        assert_eq!(
            resolved,
            HostEndpointPaths::from_runtime_dir(explicit).unwrap()
        );

        let from_env = resolve_runtime_paths_with_env(None, Some(env_dir)).unwrap();
        assert_eq!(
            from_env,
            HostEndpointPaths::from_runtime_dir(Path::new("/tmp/alan-env")).unwrap()
        );
    }

    #[tokio::test]
    async fn attach_connects_under_client_view_and_detaching_keeps_host_alive() {
        let runtime = tempfile::tempdir().unwrap();
        let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).unwrap();
        let config = HostBootConfig::ephemeral(
            AgentProcessConfig::default(),
            LlmClient::new(MockLlmProvider::new()),
            ToolRegistry::new(),
        );
        let host = AlanOsHost::boot(config, paths.clone()).await.unwrap();
        let target = format!("/agent/{}", host.root_pid().as_u64());
        let boot = host.status().boot_id;
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            host.serve_until(async move {
                let _ = shutdown_rx.await;
            })
            .await
        });

        let (attached, agent_path) = connect_for_attach(paths.clone(), "/agent/root", None)
            .await
            .unwrap();
        assert_eq!(agent_path, "/agent/root");
        let client_shell = Shell::new(attached.root.clone());
        // AgentActorView::Client denies engine-owned writes such as io/output.
        assert_eq!(
            client_shell
                .write("/agent/root/io/output", b"spoof")
                .await
                .unwrap_err(),
            ErrorCode::NoAccess
        );

        // Dropping the attachment detaches without stopping AlanOsHost (ADR-0047).
        drop(client_shell);
        drop(attached);

        let second = LocalAttachment::new(paths.clone()).connect().await.unwrap();
        assert!(Shell::new(second.root).ls("/agent/root").await.is_ok());

        let (client, selected) = connect_for_attach(paths.clone(), &target, Some(boot))
            .await
            .unwrap();
        assert_eq!(client.boot_id, boot);
        assert_eq!(selected, target);
        drop(client);
        let unavailable = connect_for_attach(paths.clone(), "/agent/999999", Some(boot))
            .await
            .err()
            .unwrap();
        assert!(unavailable.to_string().contains("cannot verify Process"));
        let stale = connect_for_attach(paths.clone(), &target, Some(uuid::Uuid::new_v4()))
            .await
            .err()
            .expect("a valid PID on the wrong boot must not open");
        assert!(stale.to_string().contains("earlier Alan OS boot"));
        assert!(
            connect_for_attach(paths.clone(), "/agent/root", Some(boot))
                .await
                .is_err()
        );
        assert!(
            connect_for_attach(paths, "/agent/999999", Some(boot))
                .await
                .is_err()
        );

        let _ = shutdown_tx.send(());
        server.await.unwrap().unwrap();
    }

    #[test]
    fn attach_list_flags_parse_and_require_list_for_json() {
        use crate::cli::dispatch::{Cli, Commands};
        use clap::Parser;

        let parsed = Cli::try_parse_from(["alan", "attach", "--list", "--json"]).unwrap();
        let Some(Commands::Attach(args)) = parsed.command else {
            panic!("expected attach subcommand");
        };
        assert!(args.list);
        assert!(args.json);

        let plain = Cli::try_parse_from(["alan", "attach", "--list"]).unwrap();
        let Some(Commands::Attach(args)) = plain.command else {
            panic!("expected attach subcommand");
        };
        assert!(args.list);
        assert!(!args.json);

        assert!(Cli::try_parse_from(["alan", "attach", "--json"]).is_err());
    }

    #[test]
    fn parse_reverse_export_spec_defaults_to_ro_and_validates_syntax() {
        let ro_default = parse_reverse_export_spec("docs=/tmp/docs").unwrap();
        assert_eq!(ro_default.name, "docs");
        assert_eq!(ro_default.local_dir, PathBuf::from("/tmp/docs"));
        assert_eq!(ro_default.access, ReverseExportAccess::ReadOnly);

        let ro_explicit = parse_reverse_export_spec("docs=/tmp/docs:ro").unwrap();
        assert_eq!(ro_explicit.access, ReverseExportAccess::ReadOnly);
        assert_eq!(ro_explicit.local_dir, PathBuf::from("/tmp/docs"));

        let rw_explicit = parse_reverse_export_spec("scratch=/tmp/scratch:rw").unwrap();
        assert_eq!(rw_explicit.access, ReverseExportAccess::ReadWrite);
        assert_eq!(rw_explicit.local_dir, PathBuf::from("/tmp/scratch"));

        for invalid in [
            "missing-equals",
            "=/tmp/x",
            "../escape=/tmp/x",
            "a/b=/tmp/x",
            "docs=",
            "docs=:ro",
        ] {
            assert!(
                parse_reverse_export_spec(invalid).is_err(),
                "expected `{invalid}` to be rejected"
            );
        }
    }

    #[test]
    fn attach_remote_export_flags_require_remote_and_are_repeatable() {
        use crate::cli::dispatch::{Cli, Commands};
        use clap::Parser;

        assert!(Cli::try_parse_from(["alan", "attach", "--export", "docs=/tmp"]).is_err());
        assert!(Cli::try_parse_from(["alan", "attach", "--relay-only"]).is_err());

        let parsed = Cli::try_parse_from([
            "alan",
            "attach",
            "--remote",
            "studio",
            "--relay-only",
            "--export",
            "docs=/tmp/docs:ro",
            "--export",
            "scratch=/tmp/scratch:rw",
        ])
        .unwrap();
        let Some(Commands::Attach(args)) = parsed.command else {
            panic!("expected attach subcommand");
        };
        assert_eq!(args.remote.as_deref(), Some("studio"));
        assert!(args.relay_only);
        assert_eq!(
            args.exports,
            vec!["docs=/tmp/docs:ro", "scratch=/tmp/scratch:rw"]
        );
        assert!(args.export_desktop_apps.is_empty());
    }

    #[test]
    fn attach_remote_desktop_export_flags_enforce_remote_and_validate_app_ids() {
        use crate::cli::dispatch::{Cli, Commands};
        use clap::Parser;

        assert!(
            Cli::try_parse_from([
                "alan",
                "attach",
                "--export-desktop-app",
                "com.apple.TextEdit"
            ])
            .is_err()
        );

        assert!(
            Cli::try_parse_from([
                "alan",
                "attach",
                "--remote",
                "studio",
                "--export-desktop-nsh-dir",
                "/tmp/nsh",
            ])
            .is_err()
        );

        let parsed = Cli::try_parse_from([
            "alan",
            "attach",
            "--remote",
            "studio",
            "--export-desktop-app",
            "com.apple.TextEdit",
            "--export-desktop-app",
            "alan-gui",
            "--export-desktop-nsh-dir",
            "/tmp/nsh-a",
            "--export-desktop-nsh-dir",
            "/tmp/nsh-b",
        ])
        .unwrap();
        let Some(Commands::Attach(args)) = parsed.command else {
            panic!("expected attach subcommand");
        };
        assert_eq!(
            parse_export_desktop_apps(&args.export_desktop_apps).unwrap(),
            vec!["com.apple.TextEdit", "alan-gui"]
        );
        assert_eq!(
            args.export_desktop_nsh_dirs,
            vec![PathBuf::from("/tmp/nsh-a"), PathBuf::from("/tmp/nsh-b")]
        );
        assert!(parse_export_desktop_apps(&["../escape".to_string()]).is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn reverse_desktop_fs_discovers_nsh_bridge_from_explicit_and_env_dirs() {
        use alan_service_manager::desktopfs::{
            DesktopAppDriver, DesktopSnapshot, NshAppDiscoveryManifest,
        };
        use std::os::unix::fs::MetadataExt;
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio::net::UnixListener;

        let dir = tempfile::Builder::new()
            .prefix("alan-attach-nsh-")
            .tempdir_in("/tmp")
            .unwrap();
        let canonical_dir = std::fs::canonicalize(dir.path()).unwrap();
        let uid = std::fs::metadata(&canonical_dir).unwrap().uid();
        let socket_path = canonical_dir.join("control.sock");
        let listener = UnixListener::bind(&socket_path).unwrap();
        let manifest = NshAppDiscoveryManifest {
            app_id: "cadio".to_string(),
            protocol: "nsh-agent/0.3".to_string(),
            pid: std::process::id(),
            uid,
            boot_id: Some("attach-test-boot".to_string()),
            socket: socket_path.clone(),
            viewport_socket: None,
            started_at: Some(1_700_000_000),
        };
        std::fs::write(
            canonical_dir.join("app.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();

        let bridge_task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let (read_half, mut write_half) = stream.into_split();
                    let mut reader = BufReader::new(read_half);
                    let mut line = String::new();
                    if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                    let resp = serde_json::json!({
                        "id": req["id"],
                        "ok": true,
                        "result": {
                            "app": "cadio",
                            "components": [
                                {"ref": "btn-extrude", "role": "button", "label": "Extrude", "enabled": true}
                            ]
                        }
                    });
                    let mut wire = serde_json::to_vec(&resp).unwrap();
                    wire.push(b'\n');
                    let _ = write_half.write_all(&wire).await;
                    let _ = write_half.flush().await;
                });
            }
        });

        // 1. Discovers via explicit `--export-desktop-nsh-dir`
        let fs_explicit = build_reverse_desktop_fs(
            vec!["cadio".to_string()],
            std::slice::from_ref(&canonical_dir),
            None,
        );
        let shell_explicit = Shell::new(alan_ap::InProcessTransport::new(fs_explicit));
        let snap_explicit: DesktopSnapshot =
            serde_json::from_slice(&shell_explicit.cat("/apps/cadio/snapshot").await.unwrap())
                .unwrap();
        assert_eq!(snap_explicit.driver, DesktopAppDriver::NshAgent);
        assert_eq!(snap_explicit.elements.len(), 1);
        assert_eq!(snap_explicit.elements[0].ref_id, "btn-extrude");
        assert_eq!(
            shell_explicit
                .write(
                    "/apps/cadio/act",
                    br#"{"action":"press","ref":"btn-extrude"}"#
                )
                .await
                .unwrap_err(),
            ErrorCode::NoAccess
        );

        // 2. Discovers via `ALAN_DESKTOPFS_NSH_DISCOVERY_DIRS` env value
        let env_joined = std::env::join_paths([canonical_dir.clone()]).unwrap();
        let fs_env =
            build_reverse_desktop_fs(vec!["cadio".to_string()], &[], Some(env_joined.as_os_str()));
        let shell_env = Shell::new(alan_ap::InProcessTransport::new(fs_env));
        let snap_env: DesktopSnapshot =
            serde_json::from_slice(&shell_env.cat("/apps/cadio/snapshot").await.unwrap()).unwrap();
        assert_eq!(snap_env.driver, DesktopAppDriver::NshAgent);
        assert_eq!(snap_env.elements[0].ref_id, "btn-extrude");

        bridge_task.abort();
    }

    #[cfg(feature = "tui")]
    #[tokio::test]
    async fn local_attach_project_control_revokes_host_mount_grant() {
        let runtime = tempfile::tempdir_in("/tmp").unwrap();
        let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).unwrap();
        let home = tempfile::tempdir_in("/tmp").unwrap();
        std::fs::create_dir_all(home.path().join("Developer/alpha")).unwrap();
        let boot = HostBootConfig::ephemeral(
            AgentProcessConfig::default(),
            LlmClient::new(MockLlmProvider::new()),
            ToolRegistry::new(),
        )
        .with_owner_kind(alan_os_host::HostOwnerKind::Cli)
        .with_workstation_config_for_home(
            alan_os_host::WorkstationConfig::default(),
            home.path().to_path_buf(),
        );
        let host = AlanOsHost::boot(boot, paths.clone()).await.unwrap();
        let host_mount = host.host_mount_service();
        let boot_id = host.status().boot_id;
        assert!(
            host_mount
                .grant_record(alan_os_host::WORKSTATION_GRANT_ID)
                .unwrap()
                .active
        );

        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            host.serve_until(async move {
                let _ = shutdown_rx.await;
            })
            .await
        });

        let handler = build_local_project_control_handler(paths, boot_id);
        let result = handler(alan_tui::ProjectControl::Revoke {
            grant_id: alan_os_host::WORKSTATION_GRANT_ID.to_string(),
        })
        .await
        .unwrap();
        assert!(matches!(result, alan_tui::ProjectControlResult::Revoked));
        assert!(
            !host_mount
                .grant_record(alan_os_host::WORKSTATION_GRANT_ID)
                .unwrap()
                .active
        );

        let _ = shutdown_tx.send(());
        server.await.unwrap().unwrap();
    }

    #[test]
    fn attach_workstation_flag_defaults_and_conflicts_with_remote() {
        use crate::cli::dispatch::{Cli, Commands};
        use clap::Parser;

        let default_ws = Cli::try_parse_from(["alan", "attach", "--workstation"]).unwrap();
        let Some(Commands::Attach(args)) = default_ws.command else {
            panic!("expected attach subcommand");
        };
        assert_eq!(args.workstation.as_deref(), Some("default"));

        let named_ws = Cli::try_parse_from(["alan", "attach", "--workstation", "dev-vm"]).unwrap();
        let Some(Commands::Attach(args)) = named_ws.command else {
            panic!("expected attach subcommand");
        };
        assert_eq!(args.workstation.as_deref(), Some("dev-vm"));

        assert!(
            Cli::try_parse_from([
                "alan",
                "attach",
                "--workstation",
                "dev",
                "--remote",
                "studio"
            ])
            .is_err()
        );
    }

    #[tokio::test]
    async fn attach_workstation_connects_to_real_root_agent_and_hydrates_proc_root_agent() {
        use alan_os_host::SystemStorePaths;
        use alan_os_host::workstation_vm::{
            MIN_DISK_SIZE_BYTES, SimulatedVmSubstrate, WorkstationBootConfig, WorkstationVmManager,
        };
        use std::sync::Arc;

        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let store = SystemStorePaths::from_root(&dir.path().join("System Store")).unwrap();
        let manager =
            WorkstationVmManager::with_substrate(store, Arc::new(SimulatedVmSubstrate::new()));
        let vm = manager
            .boot(
                WorkstationBootConfig::named("tui-ws")
                    .with_disk_size_bytes(MIN_DISK_SIZE_BYTES)
                    .with_runtime_dir(dir.path().join("rt-tui"))
                    .with_host_boot_factory(|| {
                        Ok(HostBootConfig::ephemeral(
                            AgentProcessConfig::default(),
                            LlmClient::new(MockLlmProvider::new()),
                            ToolRegistry::new(),
                        ))
                    }),
            )
            .await
            .unwrap();

        let paths = manager.running_endpoint_paths("tui-ws").unwrap();
        let (attached, agent_path) = connect_for_attach(paths, "/agent/root", None)
            .await
            .unwrap();
        assert_eq!(agent_path, "/agent/root");
        let shell = Shell::new(attached.root);
        // Verify the exact files `alan_tui::file_backed` hydration reads on attach.
        let root_pid = String::from_utf8(
            shell
                .cat("/mnt/service-manager/units/root-agent/pid")
                .await
                .unwrap(),
        )
        .unwrap()
        .trim()
        .parse::<u64>()
        .unwrap();
        assert!(root_pid > 0);
        let root_entries = shell.ls("/agent/root").await.unwrap();
        assert!(root_entries.contains(&"io".to_string()));
        assert!(root_entries.contains(&"machine".to_string()));
        assert!(shell.ls("/mnt/personal").await.is_ok());

        drop(shell);
        vm.stop().await.unwrap();
    }
}
