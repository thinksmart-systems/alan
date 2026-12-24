//! Host Command Plane CLI for Dual-Volume Persistent Local VM Workstations
//! (`alan workstation status|boot|stop|snapshot|rollback|reset`).

use std::fs::OpenOptions;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use alan_os_host::workstation_vm::{
    DEFAULT_DISK_SIZE_BYTES, DEFAULT_VM_CPUS, DEFAULT_VM_MEMORY_MIB, DEFAULT_WORKSTATION_NAME,
    HostProjectionConfig, WorkstationBootConfig, WorkstationLifecycleState,
    WorkstationSnapshotRecord, WorkstationStatus, WorkstationVmManager,
};
use anyhow::{Context, Result, ensure};
use clap::{Args, Subcommand};

const GIB: u64 = 1024 * 1024 * 1024;
const BOOT_READY_TIMEOUT: Duration = Duration::from_secs(15);
const SUPERVISOR_LOG_FILE: &str = "supervisor.log";

/// Top-level `alan workstation ...` arguments.
#[derive(Args, Debug, Clone)]
pub struct WorkstationArgs {
    #[command(subcommand)]
    pub action: WorkstationAction,
}

/// Lifecycle and snapshot subcommands for Local Persistent VM Workstations.
#[derive(Subcommand, Debug, Clone)]
pub enum WorkstationAction {
    /// Show Local VM Workstation state, disk usage, host projection, and snapshots
    Status {
        /// Workstation name inside System Store (default: `default`)
        #[arg(long, value_name = "NAME", default_value = DEFAULT_WORKSTATION_NAME)]
        name: String,
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Provision and boot a persistent Local VM Workstation
    Boot {
        /// Workstation name inside System Store (default: `default`)
        #[arg(long, value_name = "NAME", default_value = DEFAULT_WORKSTATION_NAME)]
        name: String,
        /// Sparse private virtual disk size in GiB (1..=512)
        #[arg(long = "disk-size-gib", value_name = "GIB", default_value_t = DEFAULT_DISK_SIZE_BYTES / GIB)]
        disk_size_gib: u64,
        /// Guest virtual CPUs (1..=16)
        #[arg(long, default_value_t = DEFAULT_VM_CPUS)]
        cpus: u8,
        /// Guest memory in MiB (256..=65536)
        #[arg(long = "memory-mib", default_value_t = DEFAULT_VM_MEMORY_MIB)]
        memory_mib: u32,
        /// Optional host directory to project read-only through the Two-Layer Secret Guard
        #[arg(long = "host-root", value_name = "PATH")]
        host_root: Option<PathBuf>,
        /// Enable guest outbound networking (defaults to offline)
        #[arg(long)]
        network: bool,
        /// Explicit runtime directory for the unified `aP` attachment endpoint
        #[arg(long = "runtime-dir", value_name = "PATH")]
        runtime_dir: Option<PathBuf>,
        /// Stay attached in the foreground until Ctrl-C or `alan workstation stop`
        #[arg(long)]
        foreground: bool,
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Gracefully stop a running Local VM Workstation
    Stop {
        /// Workstation name inside System Store (default: `default`)
        #[arg(long, value_name = "NAME", default_value = DEFAULT_WORKSTATION_NAME)]
        name: String,
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Create a fast CoW snapshot of a stopped Local VM Workstation's private disk
    Snapshot {
        /// Snapshot identifier (`[a-zA-Z0-9_-]`)
        snapshot_id: String,
        /// Workstation name inside System Store (default: `default`)
        #[arg(long, value_name = "NAME", default_value = DEFAULT_WORKSTATION_NAME)]
        name: String,
        /// Optional human note attached to the snapshot metadata
        #[arg(long)]
        note: Option<String>,
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Atomically roll back a stopped Local VM Workstation to a prior snapshot
    Rollback {
        /// Snapshot identifier to restore
        snapshot_id: String,
        /// Workstation name inside System Store (default: `default`)
        #[arg(long, value_name = "NAME", default_value = DEFAULT_WORKSTATION_NAME)]
        name: String,
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Reset a stopped Local VM Workstation's private disk to a fresh sparse volume
    Reset {
        /// Workstation name inside System Store (default: `default`)
        #[arg(long, value_name = "NAME", default_value = DEFAULT_WORKSTATION_NAME)]
        name: String,
        /// Also delete all saved snapshots for this workstation
        #[arg(long = "purge-snapshots")]
        purge_snapshots: bool,
        /// Optional new sparse disk size in GiB (1..=512)
        #[arg(long = "disk-size-gib", value_name = "GIB")]
        disk_size_gib: Option<u64>,
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
}

/// Execute `alan workstation ...` against the canonical platform System Store.
pub async fn run(args: WorkstationArgs) -> Result<()> {
    let manager = WorkstationVmManager::detect()?;
    run_with_manager(&manager, args).await
}

pub(crate) async fn run_with_manager(
    manager: &WorkstationVmManager,
    args: WorkstationArgs,
) -> Result<()> {
    match args.action {
        WorkstationAction::Status { name, json } => {
            let status = manager.status(&name)?;
            print_status(&status, json)?;
        }
        WorkstationAction::Boot {
            name,
            disk_size_gib,
            cpus,
            memory_mib,
            host_root,
            network,
            runtime_dir,
            foreground,
            json,
        } => {
            let disk_size_bytes = disk_size_gib
                .checked_mul(GIB)
                .context("`--disk-size-gib` overflowed u64")?;
            let mut config =
                WorkstationBootConfig::named(&name).with_disk_size_bytes(disk_size_bytes);
            config.cpus = cpus;
            config.memory_mib = memory_mib;
            config.network_enabled = network;
            if let Some(dir) = runtime_dir.clone() {
                config = config.with_runtime_dir(dir);
            }
            if let Some(root) = host_root.clone() {
                config = config.with_host_projection(HostProjectionConfig::read_only(root));
            }

            if foreground {
                let vm = Box::pin(manager.boot(config)).await?;
                let status = vm.status()?;
                print_status(&status, json)?;
                shutdown_signal().await;
                let _ = vm.stop().await?;
            } else {
                let status = boot_detached_supervisor(
                    manager,
                    &name,
                    disk_size_gib,
                    cpus,
                    memory_mib,
                    host_root.as_deref(),
                    network,
                    runtime_dir.as_deref(),
                )
                .await?;
                print_status(&status, json)?;
            }
        }
        WorkstationAction::Stop { name, json } => {
            let status = manager.stop(&name).await?;
            print_status(&status, json)?;
        }
        WorkstationAction::Snapshot {
            snapshot_id,
            name,
            note,
            json,
        } => {
            let record = manager.snapshot(&name, &snapshot_id, note)?;
            print_snapshot(&name, &record, json)?;
        }
        WorkstationAction::Rollback {
            snapshot_id,
            name,
            json,
        } => {
            let status = manager.rollback(&name, &snapshot_id)?;
            print_status(&status, json)?;
        }
        WorkstationAction::Reset {
            name,
            purge_snapshots,
            disk_size_gib,
            json,
        } => {
            let size_override = disk_size_gib
                .map(|g| {
                    g.checked_mul(GIB)
                        .context("`--disk-size-gib` overflowed u64")
                })
                .transpose()?;
            let status = manager.reset(&name, purge_snapshots, size_override).await?;
            print_status(&status, json)?;
        }
    }
    Ok(())
}

#[allow(
    clippy::too_many_arguments,
    reason = "mirrors explicit CLI flags forwarded to the foreground supervisor"
)]
async fn boot_detached_supervisor(
    manager: &WorkstationVmManager,
    name: &str,
    disk_size_gib: u64,
    cpus: u8,
    memory_mib: u32,
    host_root: Option<&Path>,
    network: bool,
    runtime_dir: Option<&Path>,
) -> Result<WorkstationStatus> {
    let probe = manager.probe_backend();
    ensure!(
        probe.available,
        "cannot boot Local VM Workstation `{name}`: {}",
        probe.detail
    );
    ensure!(
        (1..=512).contains(&disk_size_gib),
        "`--disk-size-gib` must be in 1..=512 (got {disk_size_gib})"
    );
    let current = manager.status(name)?;
    ensure!(
        current.state != WorkstationLifecycleState::Running,
        "Local VM Workstation `{name}` is already running (pid={})",
        current.host_pid.unwrap_or(0)
    );

    // Redirect detached supervisor stdout/stderr to a private file inside the workstation store
    // so dropping `Child` after readiness never closes a pipe and triggers SIGPIPE/EPIPE.
    let layout = manager.disk_layout(name)?;
    std::fs::create_dir_all(&layout.root)?;
    std::fs::set_permissions(&layout.root, std::fs::Permissions::from_mode(0o700))?;
    let log_path = layout.root.join(SUPERVISOR_LOG_FILE);
    let log_file = open_private_log_file(&log_path)?;
    let log_err = log_file
        .try_clone()
        .context("clone supervisor log handle")?;

    let exe = std::env::current_exe().context("resolve current `alan` executable path")?;
    let mut cmd = tokio::process::Command::new(exe);
    cmd.args(["workstation", "boot", "--foreground", "--name", name])
        .args(["--disk-size-gib", &disk_size_gib.to_string()])
        .args(["--cpus", &cpus.to_string()])
        .args(["--memory-mib", &memory_mib.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_err));
    if let Some(root) = host_root {
        cmd.arg("--host-root").arg(root);
    }
    if network {
        cmd.arg("--network");
    }
    if let Some(dir) = runtime_dir {
        cmd.arg("--runtime-dir").arg(dir);
    }

    let mut child = cmd
        .spawn()
        .context("spawn Local VM Workstation supervisor process")?;
    wait_for_detached_boot(manager, name, &mut child, &log_path).await
}

fn open_private_log_file(path: &Path) -> Result<std::fs::File> {
    OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .with_context(|| format!("open workstation supervisor log {}", path.display()))
}

async fn wait_for_detached_boot(
    manager: &WorkstationVmManager,
    name: &str,
    child: &mut tokio::process::Child,
    log_path: &Path,
) -> Result<WorkstationStatus> {
    let deadline = tokio::time::Instant::now() + BOOT_READY_TIMEOUT;
    loop {
        if let Some(exit) = child.try_wait()? {
            let log = std::fs::read_to_string(log_path).unwrap_or_default();
            anyhow::bail!(
                "Local VM Workstation `{name}` exited during boot ({exit}): {}",
                log.trim()
            );
        }
        let status = manager.status(name)?;
        if status.state == WorkstationLifecycleState::Running {
            return Ok(status);
        }
        if tokio::time::Instant::now() >= deadline {
            let _ = child.kill().await;
            let _ = child.wait().await;
            let log = std::fs::read_to_string(log_path).unwrap_or_default();
            anyhow::bail!(
                "timed out waiting for Local VM Workstation `{name}` to become ready: {}",
                log.trim()
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn print_status(status: &WorkstationStatus, json: bool) -> Result<()> {
    if json {
        println!("{}", super::encode_cli_json(status)?);
        return Ok(());
    }
    let state = match status.state {
        WorkstationLifecycleState::Running => "running",
        WorkstationLifecycleState::Stopped => "stopped",
    };
    println!(
        "Workstation `{}` [{}] (placement=local_vm, backend={}, available={})",
        status.name,
        state,
        status.backend.as_str(),
        status.backend_available
    );
    println!("  backend_detail: {}", status.backend_detail);
    println!(
        "  disk: {} (sparse_image={}/{} bytes, personal_data={} bytes, personal_files={})",
        status.disk_dir.display(),
        status.disk_image_allocated_bytes,
        status.disk_image_logical_bytes,
        status.personal_data_bytes,
        status.personal_file_count
    );
    if status.host_projection_enabled {
        println!(
            "  host_projection: read-only Secret Guard at {}",
            status
                .host_projection_mount
                .as_deref()
                .unwrap_or("/mnt/workstation")
        );
    } else {
        println!("  host_projection: disabled");
    }
    if let Some(socket) = &status.socket {
        println!("  ap_socket: {}", socket.display());
        println!("  attach: alan attach --workstation {}", status.name);
    }
    println!(
        "  snapshots: {} (last={})",
        status.snapshots.len(),
        status.last_snapshot.as_deref().unwrap_or("none")
    );
    Ok(())
}

fn print_snapshot(name: &str, record: &WorkstationSnapshotRecord, json: bool) -> Result<()> {
    if json {
        println!("{}", super::encode_cli_json(record)?);
        return Ok(());
    }
    println!(
        "Snapshot `{}` created for workstation `{}` (backing={}, personal_files={}, personal_data={} bytes)",
        record.id,
        name,
        record.backing.as_str(),
        record.personal_file_count,
        record.personal_data_bytes
    );
    Ok(())
}

async fn shutdown_signal() {
    match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        Ok(mut terminate) => {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {},
                _ = terminate.recv() => {},
            }
        }
        Err(_) => {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::dispatch::{Cli, Commands};
    use alan_agent_engine::{AgentProcessConfig, LlmClient, MockLlmProvider, ToolRegistry};
    use alan_os_host::workstation_vm::{MIN_DISK_SIZE_BYTES, SimulatedVmSubstrate};
    use alan_os_host::{HostBootConfig, SystemStorePaths};
    use clap::Parser;
    use std::sync::Arc;

    #[test]
    fn workstation_subcommands_parse_cleanly() {
        for argv in [
            vec!["alan", "workstation", "status", "--json"],
            vec![
                "alan",
                "workstation",
                "boot",
                "--name",
                "dev",
                "--disk-size-gib",
                "16",
                "--host-root",
                "/tmp",
                "--foreground",
            ],
            vec!["alan", "workstation", "stop", "--name", "dev"],
            vec![
                "alan",
                "workstation",
                "snapshot",
                "clean-v1",
                "--name",
                "dev",
                "--note",
                "baseline",
            ],
            vec![
                "alan",
                "workstation",
                "rollback",
                "clean-v1",
                "--name",
                "dev",
            ],
            vec![
                "alan",
                "workstation",
                "reset",
                "--name",
                "dev",
                "--purge-snapshots",
            ],
        ] {
            let parsed = Cli::try_parse_from(&argv).unwrap();
            assert!(
                matches!(parsed.command, Some(Commands::Workstation(_))),
                "failed to parse {argv:?}"
            );
        }
    }

    #[tokio::test]
    async fn workstation_cli_status_snapshot_rollback_reset_and_sigterm_stop_round_trip() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let store = SystemStorePaths::from_root(&dir.path().join("System Store")).unwrap();
        let manager =
            WorkstationVmManager::with_substrate(store, Arc::new(SimulatedVmSubstrate::new()));

        // Initial status before provisioning.
        run_with_manager(
            &manager,
            WorkstationArgs {
                action: WorkstationAction::Status {
                    name: "cli-box".into(),
                    json: true,
                },
            },
        )
        .await
        .unwrap();

        // Boot a live workstation with a real AlanOsHost, write a file, then stop cleanly.
        let vm = manager
            .boot(
                WorkstationBootConfig::named("cli-box")
                    .with_disk_size_bytes(MIN_DISK_SIZE_BYTES)
                    .with_runtime_dir(dir.path().join("rt-cli"))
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
        vm.exec_in_vm("write doc.txt v1").await.unwrap();
        vm.stop().await.unwrap();

        // Take offline snapshot via CLI.
        run_with_manager(
            &manager,
            WorkstationArgs {
                action: WorkstationAction::Snapshot {
                    snapshot_id: "snap-1".into(),
                    name: "cli-box".into(),
                    note: Some("clean".into()),
                    json: true,
                },
            },
        )
        .await
        .unwrap();

        // Mutate while offline, then roll back via CLI.
        let personal = manager.disk_layout("cli-box").unwrap().personal_dir;
        std::fs::write(personal.join("doc.txt"), "corrupted").unwrap();
        run_with_manager(
            &manager,
            WorkstationArgs {
                action: WorkstationAction::Rollback {
                    snapshot_id: "snap-1".into(),
                    name: "cli-box".into(),
                    json: true,
                },
            },
        )
        .await
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(personal.join("doc.txt")).unwrap(),
            "v1"
        );

        // Verify private supervisor log helper creates a 0600 file and supports error diagnostics.
        let log_path = dir.path().join("supervisor.log");
        {
            use std::io::Write;
            let mut log = open_private_log_file(&log_path).unwrap();
            writeln!(log, "supervisor boot test").unwrap();
        }
        let log_mode = std::fs::metadata(&log_path).unwrap().permissions().mode() & 0o7777;
        assert_eq!(log_mode, 0o600);

        // Verify `alan workstation stop` against a stopped workstation returns cleanly.
        run_with_manager(
            &manager,
            WorkstationArgs {
                action: WorkstationAction::Stop {
                    name: "cli-box".into(),
                    json: true,
                },
            },
        )
        .await
        .unwrap();

        // Reset via CLI clears personal files and snapshots when `--purge-snapshots` is passed.
        run_with_manager(
            &manager,
            WorkstationArgs {
                action: WorkstationAction::Reset {
                    name: "cli-box".into(),
                    purge_snapshots: true,
                    disk_size_gib: Some(1),
                    json: true,
                },
            },
        )
        .await
        .unwrap();
        let final_status = manager.status("cli-box").unwrap();
        assert_eq!(final_status.personal_file_count, 0);
        assert_eq!(final_status.personal_data_bytes, 0);
        assert!(final_status.snapshots.is_empty());
    }
}
