//! Zero-account remote pairing, peer management, and directional peer mounting CLI
//! (`alan remote pair|peers|revoke|mount|unmount|mounts`).

use std::path::PathBuf;
use std::time::Duration;

use alan_os_host::remote_iroh::{
    DEFAULT_PAIR_TTL_SECS, DEFAULT_REMOTE_CONNECT_TIMEOUT, IrohRelayConfig, IrohRemoteClient,
    PairingToken, PeerRole, RemoteHostStore, SleepAssertionStatus, default_device_label,
};
use alan_os_host::{HostCommandPlane, MountPeerRequest, RemoteReachabilityStatus};
use anyhow::{Context, Result};
use clap::{Args, Subcommand, ValueEnum};

const PAIR_CONNECT_TIMEOUT: Duration = DEFAULT_REMOTE_CONNECT_TIMEOUT;

/// Host-authorized peer role bound to an issued pairing token (`--role`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum PairRoleArg {
    /// Standard remote peer (cannot resolve human-only Yields or mount Owner Companion `/mnt/term`).
    #[default]
    #[value(name = "standard")]
    Standard,
    /// Biometric-gated owner mobile device (`alan-ios`).
    #[value(name = "owner-mobile", alias = "owner_mobile")]
    OwnerMobile,
    /// Primary-Mac Owner Companion permitted to project `/mnt/term` into the Root Agent's namespace.
    #[value(name = "owner-companion", alias = "owner_companion")]
    OwnerCompanion,
}

impl From<PairRoleArg> for PeerRole {
    fn from(value: PairRoleArg) -> Self {
        match value {
            PairRoleArg::Standard => Self::Standard,
            PairRoleArg::OwnerMobile => Self::OwnerMobile,
            PairRoleArg::OwnerCompanion => Self::OwnerCompanion,
        }
    }
}

/// Top-level `alan remote ...` arguments.
#[derive(Args, Debug, Clone)]
pub struct RemoteArgs {
    #[command(subcommand)]
    pub action: RemoteAction,
}

/// Remote pairing and peer-allowlist subcommands.
#[derive(Subcommand, Debug, Clone)]
pub enum RemoteAction {
    /// Generate a short-lived QR / pairing token on this host, or join another host with `--join`
    Pair {
        /// Paste a host's `alan-pair-v1:...` token to pair this machine as a client
        #[arg(long, value_name = "TOKEN")]
        join: Option<String>,
        /// Human-readable device label advertised to the peer (defaults to machine hostname)
        #[arg(long, value_name = "LABEL")]
        label: Option<String>,
        /// Pairing token lifetime in seconds when issuing on a host (15..=3600)
        #[arg(long, default_value_t = DEFAULT_PAIR_TTL_SECS)]
        ttl: u64,
        /// Custom self-hosted `iroh-relay` URLs (repeatable; defaults to public Iroh relays)
        #[arg(long = "relay", value_name = "URL")]
        relays: Vec<String>,
        /// Bypass direct IP addresses and pair strictly over relay (used with `--join`)
        #[arg(long = "relay-only", requires = "join")]
        relay_only: bool,
        /// Pair as an authorized primary-Mac Owner Companion permitted to project `/mnt/term`
        #[arg(long, requires = "join")]
        companion: bool,
        /// Authorization role bound to a host-issued pairing token (`standard`, `owner-mobile`, `owner-companion`)
        #[arg(long, value_enum, conflicts_with = "join", default_value_t = PairRoleArg::Standard)]
        role: PairRoleArg,
        /// Runtime directory of the live Alan host (defaults to canonical host)
        #[arg(long = "runtime-dir", value_name = "PATH")]
        runtime_dir: Option<PathBuf>,
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// List mutually paired remote peers stored in the local Host Store
    Peers {
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Revoke a paired peer immediately (removes allowlist key, closes Iroh connection, kills lineage)
    Revoke {
        /// Peer `NodeId` or unique device label to revoke
        peer: String,
        /// Runtime directory of the live Alan host (defaults to canonical host)
        #[arg(long = "runtime-dir", value_name = "PATH")]
        runtime_dir: Option<PathBuf>,
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Directionally mount a paired peer's exported `aP` namespace tree at `/mnt/peer/<name>`
    Mount {
        /// Paired peer device label or Ed25519 `NodeId`
        peer: String,
        /// Mount alias under `/mnt/peer/<name>` (defaults to sanitized peer label)
        #[arg(long = "as", value_name = "NAME")]
        alias: Option<String>,
        /// Optional local Process PID whose namespace receives the mount (defaults to canonical host)
        #[arg(long = "target-pid", value_name = "PID")]
        target_pid: Option<u64>,
        /// Custom self-hosted `iroh-relay` URLs (repeatable)
        #[arg(long = "relay", value_name = "URL")]
        relays: Vec<String>,
        /// Bypass direct IP addresses and dial strictly over relay
        #[arg(long = "relay-only")]
        relay_only: bool,
        /// Runtime directory of the live Alan host (defaults to canonical host)
        #[arg(long = "runtime-dir", value_name = "PATH")]
        runtime_dir: Option<PathBuf>,
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Unmount a directional `/mnt/peer/<name>` mount and close its Iroh connection
    Unmount {
        /// Mount alias under `/mnt/peer/<name>`
        name: String,
        /// Target Process PID if mounted into a specific Process namespace
        #[arg(long = "target-pid", value_name = "PID")]
        target_pid: Option<u64>,
        /// Runtime directory of the live Alan host (defaults to canonical host)
        #[arg(long = "runtime-dir", value_name = "PATH")]
        runtime_dir: Option<PathBuf>,
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Report live Remote Reachability, AC sleep-guard status, and paired-peer count
    Status {
        /// Runtime directory of the live Alan host (defaults to canonical host)
        #[arg(long = "runtime-dir", value_name = "PATH")]
        runtime_dir: Option<PathBuf>,
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Enable opt-in Remote Reachability live on the running Alan host
    Enable {
        /// Custom self-hosted `iroh-relay` URLs (repeatable; defaults to public Iroh relays)
        #[arg(long = "relay", value_name = "URL")]
        relays: Vec<String>,
        /// Runtime directory of the live Alan host (defaults to canonical host)
        #[arg(long = "runtime-dir", value_name = "PATH")]
        runtime_dir: Option<PathBuf>,
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Disable Remote Reachability live on the running Alan host and release AC sleep guard
    Disable {
        /// Runtime directory of the live Alan host (defaults to canonical host)
        #[arg(long = "runtime-dir", value_name = "PATH")]
        runtime_dir: Option<PathBuf>,
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
    /// Bridge a paired remote peer's `aP` namespace over a private local Unix socket
    #[command(hide = true)]
    Proxy {
        /// Paired peer device label or Ed25519 `NodeId`
        peer: String,
        /// Optional existing Remote Attachment Lease ID to reattach without re-driving execution
        #[arg(long, value_name = "LEASE_ID")]
        lease: Option<String>,
        /// Custom self-hosted `iroh-relay` URLs (repeatable)
        #[arg(long = "relay", value_name = "URL")]
        relays: Vec<String>,
        /// Connection timeout in seconds (3..=60)
        #[arg(long, default_value_t = 15)]
        timeout: u64,
    },
    /// Bridge Owner Companion `/mnt/term` over a local Unix socket using JSONL stdin/stdout
    #[command(name = "companion-bridge", hide = true)]
    CompanionBridge {
        /// Runtime directory of the live local Alan host (defaults to canonical host)
        #[arg(long = "runtime-dir", value_name = "PATH")]
        runtime_dir: Option<PathBuf>,
        /// Optional device label advertised for `/mnt/term`
        #[arg(long, value_name = "LABEL")]
        label: Option<String>,
    },
    /// List active directional `/mnt/peer/<name>` mounts on the live Alan host
    Mounts {
        /// Runtime directory of the live Alan host (defaults to canonical host)
        #[arg(long = "runtime-dir", value_name = "PATH")]
        runtime_dir: Option<PathBuf>,
        /// Emit structured JSON
        #[arg(long)]
        json: bool,
    },
}

/// Execute `alan remote ...`.
pub async fn run(args: RemoteArgs) -> Result<()> {
    let store = RemoteHostStore::detect()?;
    run_with_store(&store, args).await
}

pub(crate) async fn run_with_store(store: &RemoteHostStore, args: RemoteArgs) -> Result<()> {
    match args.action {
        RemoteAction::Pair {
            join,
            label,
            ttl,
            relays,
            relay_only,
            companion,
            role,
            runtime_dir,
            json,
        } => {
            if let Some(raw_token) = join {
                let token = PairingToken::parse(&raw_token)?;
                let device_label = label.unwrap_or_else(default_device_label);
                let relay_cfg = resolve_relay_config(store, relays)?;
                let paired = if companion {
                    IrohRemoteClient::pair_companion_with_token_relay_only(
                        store,
                        &token,
                        &device_label,
                        relay_cfg,
                        relay_only,
                        PAIR_CONNECT_TIMEOUT,
                    )
                    .await?
                } else {
                    IrohRemoteClient::pair_with_token_relay_only(
                        store,
                        &token,
                        &device_label,
                        relay_cfg,
                        relay_only,
                        PAIR_CONNECT_TIMEOUT,
                    )
                    .await?
                };
                if json {
                    println!("{}", super::encode_cli_json(&paired)?);
                } else {
                    println!(
                        "Paired with host `{}` ({})",
                        paired.device_label, paired.peer_id
                    );
                    println!("Attach with: alan attach --remote {}", paired.device_label);
                }
                return Ok(());
            }

            let allowed_role: PeerRole = role.into();
            let paths = super::attach::resolve_runtime_paths(runtime_dir.as_deref())?;
            let token = HostCommandPlane::new(paths)
                .issue_remote_pair_token_for_role(ttl, label, allowed_role)
                .await
                .context(
                    "failed to issue pairing token from live host (ensure `alan host serve --remote` is running)",
                )?;
            let encoded = token.encode();
            if json {
                let (qr_size, qr_svg_path) = token
                    .render_qr_svg_path()
                    .unwrap_or_else(|_| (0, String::new()));
                let payload = serde_json::json!({
                    "token": encoded,
                    "role": allowed_role.as_str(),
                    "host_node_id": token.host_node_id,
                    "relay_hint": token.relay_hint,
                    "direct_addrs": token.direct_addrs,
                    "ttl_secs": ttl.clamp(15, 3600),
                    "qr_size": qr_size,
                    "qr_svg_path": qr_svg_path,
                });
                println!("{}", super::encode_cli_json(&payload)?);
            } else {
                if let Ok(qr) = token.render_terminal_qr() {
                    print!("{qr}");
                }
                println!(
                    "Pairing token (single-use, role={}, expires in {}s):",
                    allowed_role.as_str(),
                    ttl.clamp(15, 3600)
                );
                println!("{encoded}");
                println!();
                match allowed_role {
                    PeerRole::Standard => {
                        println!("On the joining Mac, run:");
                        println!("  alan remote pair --join \"{encoded}\"");
                    }
                    PeerRole::OwnerCompanion => {
                        println!("On the joining Owner Companion Mac, run:");
                        println!("  alan remote pair --join \"{encoded}\" --companion");
                    }
                    PeerRole::OwnerMobile => {
                        println!("Scan this QR code in Alan iOS to pair as owner_mobile.");
                    }
                }
            }
            Ok(())
        }
        RemoteAction::Peers { json } => {
            let peers: Vec<_> = store
                .list_peers()?
                .into_iter()
                .map(|peer| peer.redacted())
                .collect();
            let local_node_id = store.node_id()?.to_string();
            if json {
                let payload = serde_json::json!({
                    "node_id": local_node_id,
                    "peers": peers,
                });
                println!("{}", super::encode_cli_json(&payload)?);
            } else {
                println!("Local NodeId: {local_node_id}");
                if peers.is_empty() {
                    println!("No paired remote peers.");
                } else {
                    for peer in &peers {
                        let relay = peer.relay_url.as_deref().unwrap_or("default");
                        let role = peer.role.as_str();
                        println!(
                            "  {}  {}  (role={}, relay={}, paired={})",
                            peer.device_label, peer.peer_id, role, relay, peer.paired_at
                        );
                    }
                }
            }
            Ok(())
        }
        RemoteAction::Revoke {
            peer,
            runtime_dir,
            json,
        } => {
            let removed = store.remove_peer(&peer)?;
            let target_id = removed
                .as_ref()
                .map(|r| r.peer_id.as_str())
                .unwrap_or(peer.as_str());

            let paths = super::attach::resolve_runtime_paths(runtime_dir.as_deref())?;
            let (live_report, live_host_warning) = match HostCommandPlane::new(paths)
                .revoke_remote_peer(target_id)
                .await
            {
                Ok(report) => (report, None),
                Err(error) => {
                    tracing::warn!(%error, peer = %target_id, "live host remote revoke could not contact host");
                    (None, Some(error.to_string()))
                }
            };

            anyhow::ensure!(
                removed.is_some() || live_report.is_some(),
                "paired peer `{peer}` was not found in Host Store"
            );

            if json {
                let payload = serde_json::json!({
                    "revoked_peer": removed.as_ref().map(|r| r.redacted()),
                    "live_revocation": live_report,
                    "live_host_warning": live_host_warning,
                });
                println!("{}", super::encode_cli_json(&payload)?);
            } else {
                let label = removed
                    .as_ref()
                    .map(|r| format!("{} ({})", r.device_label, r.peer_id))
                    .unwrap_or_else(|| target_id.to_string());
                println!("Revoked remote peer {label} from Host Store allowlist.");
                if let Some(report) = live_report {
                    println!(
                        "Terminated {} active lease(s) and {} remote process lineage(s).",
                        report.revoked_leases.len(),
                        report.terminated_pids.len()
                    );
                } else if let Some(warning) = live_host_warning {
                    eprintln!(
                        "Warning: could not contact live host to confirm immediate session termination ({warning}); pass `--runtime-dir` if targeting an `--isolated` host."
                    );
                }
            }
            Ok(())
        }
        RemoteAction::Mount {
            peer,
            alias,
            target_pid,
            relays,
            relay_only,
            runtime_dir,
            json,
        } => {
            let paths = super::attach::resolve_runtime_paths(runtime_dir.as_deref())?;
            let record = HostCommandPlane::new(paths)
                .mount_peer(MountPeerRequest {
                    peer,
                    alias,
                    target_pid,
                    relays,
                    relay_only,
                })
                .await?;
            if json {
                println!("{}", super::encode_cli_json(&record)?);
            } else {
                let scope = record
                    .target_pid
                    .map(|pid| format!("pid {pid}"))
                    .unwrap_or_else(|| "host".to_string());
                println!(
                    "Mounted peer `{}` ({}) at {} (scope={}, lease={}, transport={})",
                    record.device_label,
                    record.peer_id,
                    record.mount_path,
                    scope,
                    record.lease_id,
                    record.transport_path
                );
            }
            Ok(())
        }
        RemoteAction::Unmount {
            name,
            target_pid,
            runtime_dir,
            json,
        } => {
            let paths = super::attach::resolve_runtime_paths(runtime_dir.as_deref())?;
            let record = HostCommandPlane::new(paths)
                .unmount_peer(&name, target_pid)
                .await?;
            if json {
                println!("{}", super::encode_cli_json(&record)?);
            } else {
                println!(
                    "Unmounted {} (peer `{}`, lease={})",
                    record.mount_path, record.device_label, record.lease_id
                );
            }
            Ok(())
        }
        RemoteAction::Status { runtime_dir, json } => {
            let paths = super::attach::resolve_runtime_paths(runtime_dir.as_deref())?;
            let (host_running, status) = match HostCommandPlane::new(paths).remote_status().await {
                Ok(status) => (true, status),
                Err(_) => (
                    false,
                    RemoteReachabilityStatus {
                        enabled: false,
                        node_id: store.node_id().ok().map(|id| id.to_string()),
                        sleep_assertion: SleepAssertionStatus::Disabled,
                        connected_peers: Vec::new(),
                        active_lease_count: 0,
                        paired_peer_count: store.list_peers().map_or(0, |peers| peers.len()),
                    },
                ),
            };
            print_remote_status(host_running, &status, json)?;
            Ok(())
        }
        RemoteAction::Enable {
            relays,
            runtime_dir,
            json,
        } => {
            let paths = super::attach::resolve_runtime_paths(runtime_dir.as_deref())?;
            let status = HostCommandPlane::new(paths)
                .set_remote_reachability(true, relays)
                .await
                .context(
                    "failed to enable Remote Reachability on live host (start Alan host first)",
                )?;
            print_remote_status(true, &status, json)?;
            Ok(())
        }
        RemoteAction::Disable { runtime_dir, json } => {
            let paths = super::attach::resolve_runtime_paths(runtime_dir.as_deref())?;
            let status = HostCommandPlane::new(paths)
                .set_remote_reachability(false, Vec::new())
                .await
                .context("failed to disable Remote Reachability on live host")?;
            print_remote_status(true, &status, json)?;
            Ok(())
        }
        RemoteAction::Proxy {
            peer,
            lease,
            relays,
            timeout,
        } => super::remote_proxy::run_proxy(store, peer, lease, relays, timeout).await,
        RemoteAction::CompanionBridge { runtime_dir, label } => {
            super::companion_bridge::run_local_bridge(runtime_dir, label).await
        }
        RemoteAction::Mounts { runtime_dir, json } => {
            let paths = super::attach::resolve_runtime_paths(runtime_dir.as_deref())?;
            let mounts = HostCommandPlane::new(paths).list_peer_mounts().await?;
            if json {
                println!("{}", super::encode_cli_json(&mounts)?);
            } else if mounts.is_empty() {
                println!("No active peer mounts.");
            } else {
                for mount in &mounts {
                    let scope = mount
                        .target_pid
                        .map(|pid| format!("pid={pid}"))
                        .unwrap_or_else(|| "host".to_string());
                    println!(
                        "  {}  <- {} ({})  ({}, lease={}, transport={})",
                        mount.mount_path,
                        mount.device_label,
                        mount.peer_id,
                        scope,
                        mount.lease_id,
                        mount.transport_path
                    );
                }
            }
            Ok(())
        }
    }
}

pub(crate) fn resolve_relay_config(
    store: &RemoteHostStore,
    cli_relays: Vec<String>,
) -> Result<IrohRelayConfig> {
    if !cli_relays.is_empty() {
        return Ok(IrohRelayConfig::from_urls(cli_relays));
    }
    let cfg = store.load_config()?;
    Ok(IrohRelayConfig::from_urls(cfg.relay_urls))
}

fn print_remote_status(
    host_running: bool,
    status: &RemoteReachabilityStatus,
    json: bool,
) -> Result<()> {
    if json {
        let payload = serde_json::json!({
            "host_running": host_running,
            "enabled": status.enabled,
            "node_id": status.node_id,
            "sleep_assertion": status.sleep_assertion,
            "connected_peers": status.connected_peers,
            "active_lease_count": status.active_lease_count,
            "paired_peer_count": status.paired_peer_count,
        });
        println!("{}", super::encode_cli_json(&payload)?);
    } else {
        println!(
            "Remote Reachability: {} (host={}, sleep_guard={:?}, paired={}, connected={}, leases={})",
            if status.enabled {
                "enabled"
            } else {
                "disabled"
            },
            if host_running { "running" } else { "stopped" },
            status.sleep_assertion,
            status.paired_peer_count,
            status.connected_peers.len(),
            status.active_lease_count,
        );
        if let Some(node_id) = &status.node_id {
            println!("Local NodeId: {node_id}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alan_agent_engine::{AgentProcessConfig, LlmClient, MockLlmProvider, ToolRegistry};
    use alan_os_host::remote_iroh::IrohTransportConfig;
    use alan_os_host::{AlanOsHost, HostBootConfig, HostEndpointPaths};
    use alan_shell::Shell;

    #[tokio::test]
    async fn host_remote_pair_attach_and_revoke_cli_flow() {
        let runtime = tempfile::tempdir().expect("runtime tempdir");
        let host_store_dir = tempfile::tempdir().expect("host store tempdir");
        let client_store_dir = tempfile::tempdir().expect("client store tempdir");
        let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).expect("paths");
        let host_store =
            RemoteHostStore::from_root(host_store_dir.path().join("remote")).expect("host store");
        let client_store = RemoteHostStore::from_root(client_store_dir.path().join("remote"))
            .expect("client store");

        let config = HostBootConfig::ephemeral(
            AgentProcessConfig::default(),
            LlmClient::new(MockLlmProvider::new()),
            ToolRegistry::new(),
        );
        let mut host = AlanOsHost::boot(config, paths.clone())
            .await
            .expect("boot host");
        let info = host
            .enable_remote_reachability(
                host_store.clone(),
                IrohTransportConfig {
                    relay: IrohRelayConfig::Disabled,
                    host_label: "office-mac".to_string(),
                    prevent_idle_sleep_on_ac: false,
                },
            )
            .await
            .expect("enable remote reachability");
        assert!(!info.node_id.is_empty());

        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            host.serve_until(async move {
                let _ = shutdown_rx.await;
            })
            .await
        });

        // Issue a short-lived pairing token through HostCommandPlane (as `alan remote pair` does).
        let token = HostCommandPlane::new(paths.clone())
            .issue_remote_pair_token(60, Some("office-mac".to_string()))
            .await
            .expect("issue pairing token");
        assert_eq!(token.host_node_id, info.node_id);

        // Pair client Mac with the host token.
        let paired = IrohRemoteClient::pair_with_token(
            &client_store,
            &token,
            "travel-air",
            IrohRelayConfig::Disabled,
            Duration::from_secs(5),
        )
        .await
        .expect("pair with host");
        assert_eq!(paired.device_label, "office-mac");

        // Attach remotely over Iroh `aP` and inspect `/agent/root`.
        let attached = IrohRemoteClient::connect_peer(
            &client_store,
            "office-mac",
            IrohRelayConfig::Disabled,
            None,
            Duration::from_secs(5),
        )
        .await
        .expect("remote attach");
        let entries = Shell::new(attached.root.clone())
            .ls("/agent/root")
            .await
            .expect("ls /agent/root over Iroh aP");
        assert!(!entries.is_empty());

        // Revoke via `alan remote revoke` CLI path against the live host.
        run_with_store(
            &host_store,
            RemoteArgs {
                action: RemoteAction::Revoke {
                    peer: "travel-air".to_string(),
                    runtime_dir: Some(runtime.path().to_path_buf()),
                    json: true,
                },
            },
        )
        .await
        .expect("revoke peer via CLI");
        assert!(host_store.list_peers().expect("list peers").is_empty());

        // Subsequent reconnect fails closed.
        assert!(
            IrohRemoteClient::connect_peer(
                &client_store,
                "office-mac",
                IrohRelayConfig::Disabled,
                None,
                Duration::from_secs(3),
            )
            .await
            .is_err()
        );

        let _ = shutdown_tx.send(());
        server.await.expect("join host").expect("host shutdown");
    }

    #[test]
    fn remote_mount_unmount_and_mounts_cli_args_parse() {
        use crate::cli::dispatch::{Cli, Commands};
        use clap::Parser;

        let parsed = Cli::try_parse_from([
            "alan",
            "remote",
            "mount",
            "studio",
            "--as",
            "studio-peer",
            "--target-pid",
            "42",
            "--relay",
            "https://relay.example.com",
            "--relay-only",
            "--json",
        ])
        .unwrap();
        let Some(Commands::Remote(RemoteArgs {
            action:
                RemoteAction::Mount {
                    peer,
                    alias,
                    target_pid,
                    relays,
                    relay_only,
                    json,
                    ..
                },
        })) = parsed.command
        else {
            panic!("expected remote mount subcommand");
        };
        assert_eq!(peer, "studio");
        assert_eq!(alias.as_deref(), Some("studio-peer"));
        assert_eq!(target_pid, Some(42));
        assert_eq!(relays, vec!["https://relay.example.com"]);
        assert!(relay_only);
        assert!(json);

        // `alan remote pair --relay-only` requires `--join`.
        assert!(Cli::try_parse_from(["alan", "remote", "pair", "--relay-only"]).is_err());
        let join_relay_only = Cli::try_parse_from([
            "alan",
            "remote",
            "pair",
            "--join",
            "alan-pair-v1:abc:def:",
            "--relay-only",
        ])
        .unwrap();
        assert!(matches!(
            join_relay_only.command,
            Some(Commands::Remote(RemoteArgs {
                action: RemoteAction::Pair {
                    join: Some(_),
                    relay_only: true,
                    ..
                }
            }))
        ));

        let unm = Cli::try_parse_from([
            "alan",
            "remote",
            "unmount",
            "studio-peer",
            "--target-pid",
            "42",
        ])
        .unwrap();
        let Some(Commands::Remote(RemoteArgs {
            action: RemoteAction::Unmount {
                name, target_pid, ..
            },
        })) = unm.command
        else {
            panic!("expected remote unmount subcommand");
        };
        assert_eq!(name, "studio-peer");
        assert_eq!(target_pid, Some(42));

        let ls = Cli::try_parse_from(["alan", "remote", "mounts", "--json"]).unwrap();
        assert!(matches!(
            ls.command,
            Some(Commands::Remote(RemoteArgs {
                action: RemoteAction::Mounts { json: true, .. }
            }))
        ));

        // `--role` configures host-issued pairing token role and conflicts with `--join`.
        let mobile_issue =
            Cli::try_parse_from(["alan", "remote", "pair", "--role", "owner-mobile"]).unwrap();
        assert!(matches!(
            mobile_issue.command,
            Some(Commands::Remote(RemoteArgs {
                action: RemoteAction::Pair {
                    join: None,
                    role: PairRoleArg::OwnerMobile,
                    ..
                }
            }))
        ));
        let companion_issue =
            Cli::try_parse_from(["alan", "remote", "pair", "--role", "owner_companion"]).unwrap();
        assert!(matches!(
            companion_issue.command,
            Some(Commands::Remote(RemoteArgs {
                action: RemoteAction::Pair {
                    join: None,
                    role: PairRoleArg::OwnerCompanion,
                    ..
                }
            }))
        ));
        assert!(
            Cli::try_parse_from([
                "alan",
                "remote",
                "pair",
                "--join",
                "alan-pair-v1:abc:def:",
                "--role",
                "owner-mobile",
            ])
            .is_err()
        );
    }

    #[tokio::test]
    async fn live_reachability_toggle_qr_svg_and_remote_proxy_attach_end_to_end() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let runtime = tempfile::tempdir_in("/tmp").expect("runtime tempdir");
        let host_store_dir = tempfile::tempdir_in("/tmp").expect("host store tempdir");
        let client_store_dir = tempfile::tempdir_in("/tmp").expect("client store tempdir");
        let paths = HostEndpointPaths::from_runtime_dir(runtime.path()).expect("paths");
        let host_store =
            RemoteHostStore::from_root(host_store_dir.path().join("remote")).expect("host store");
        let client_store = RemoteHostStore::from_root(client_store_dir.path().join("remote"))
            .expect("client store");

        let config = HostBootConfig::ephemeral(
            AgentProcessConfig::default(),
            LlmClient::new(MockLlmProvider::new()),
            ToolRegistry::new(),
        );
        let mut host = AlanOsHost::boot(config, paths.clone())
            .await
            .expect("boot host");
        host.set_remote_client_config(host_store.clone(), IrohRelayConfig::Disabled);
        let expected_boot = host.status().boot_id.to_string();

        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            host.serve_until(async move {
                let _ = shutdown_rx.await;
            })
            .await
        });

        let cp = HostCommandPlane::new(paths.clone());
        let initial = cp.remote_status().await.expect("initial remote status");
        assert!(!initial.enabled);
        assert_eq!(initial.paired_peer_count, 0);

        let enabled = cp
            .set_remote_reachability(true, Vec::new())
            .await
            .expect("enable remote reachability live");
        assert!(enabled.enabled);
        let host_node_id = enabled.node_id.clone().expect("host node_id");

        let token = cp
            .issue_remote_pair_token(60, Some("studio-mac".to_string()))
            .await
            .expect("issue pairing token");
        assert_eq!(token.host_node_id, host_node_id);
        let (qr_size, qr_svg) = token.render_qr_svg_path().expect("render QR SVG");
        assert!(qr_size >= 21);
        assert!(qr_svg.starts_with('M'));

        let paired = IrohRemoteClient::pair_with_token(
            &client_store,
            &token,
            "travel-air",
            IrohRelayConfig::Disabled,
            Duration::from_secs(5),
        )
        .await
        .expect("pair client");
        assert_eq!(paired.device_label, "studio-mac");

        let after_pair = cp.remote_status().await.expect("status after pair");
        assert_eq!(after_pair.paired_peer_count, 1);

        let attached = IrohRemoteClient::connect_peer(
            &client_store,
            "studio-mac",
            IrohRelayConfig::Disabled,
            None,
            Duration::from_secs(5),
        )
        .await
        .expect("connect peer over Iroh");

        let (proxy_eof_tx, proxy_eof_rx) = tokio::sync::oneshot::channel::<()>();
        let (mut writer, mut reader) = tokio::io::duplex(4096);
        let proxy_task = tokio::spawn(async move {
            crate::cli::remote_proxy::serve_remote_proxy(attached, &mut writer, async move {
                let _ = proxy_eof_rx.await;
            })
            .await
        });

        let mut buf = Vec::new();
        let mut chunk = [0u8; 512];
        loop {
            let n = reader.read(&mut chunk).await.expect("read proxy readiness");
            assert!(n > 0, "proxy closed before remote_ready");
            buf.extend_from_slice(&chunk[..n]);
            if buf.contains(&b'\n') {
                break;
            }
        }
        let ready: serde_json::Value =
            serde_json::from_slice(&buf).expect("parse remote_ready JSON");
        assert_eq!(ready["type"], "remote_ready");
        assert_eq!(ready["boot_id"], expected_boot);
        assert_eq!(ready["device_label"], "studio-mac");
        let sock_path = PathBuf::from(ready["socket"].as_str().expect("socket"));

        let mut stream = tokio::net::UnixStream::connect(&sock_path)
            .await
            .expect("connect proxy unix socket");
        let req = br#"{"op":"attach_client"}"#;
        stream.write_u32(req.len() as u32).await.expect("write len");
        stream.write_all(req).await.expect("write handshake");
        let (r, w) = stream.into_split();
        let imported = std::sync::Arc::new(alan_ap::ImportedFileServer::new(
            tokio::io::BufReader::new(r),
            w,
        ));
        let shell = Shell::new(alan_ap::InProcessTransport::new(imported));
        let entries = shell
            .ls("/agent/root")
            .await
            .expect("ls /agent/root via proxy");
        assert!(!entries.is_empty());
        let lease_from_ns = String::from_utf8(
            shell
                .cat("/mnt/remote/lease_id")
                .await
                .expect("cat /mnt/remote/lease_id via proxy"),
        )
        .expect("utf8");
        let lease_id = ready["lease_id"].as_str().expect("lease_id").to_string();
        let entry_pid = ready["entry_pid"].as_u64().expect("entry_pid");
        assert_eq!(lease_from_ns.trim(), lease_id);

        // Disabling Remote Reachability closes QUIC (detaching the lease), leaving the
        // remote entry lineage alive until revoked or expired.
        let disabled = cp
            .set_remote_reachability(false, Vec::new())
            .await
            .expect("disable remote reachability live");
        assert!(!disabled.enabled);
        assert_eq!(disabled.sleep_assertion, SleepAssertionStatus::Disabled);

        // Revoking the peer while Remote Reachability is disabled MUST still immediately
        // revoke the detached lease and terminate its remote Process lineage.
        let report = cp
            .revoke_remote_peer("travel-air")
            .await
            .expect("revoke remote peer while disabled")
            .expect("live revocation report while reachability disabled");
        assert!(
            report.revoked_leases.contains(&lease_id),
            "expected detached lease {lease_id} to be revoked, got {:?}",
            report.revoked_leases
        );
        assert!(
            report
                .terminated_pids
                .iter()
                .any(|pid| pid.as_u64() == entry_pid),
            "expected remote entry pid {entry_pid} to be terminated, got {:?}",
            report.terminated_pids
        );
        assert!(host_store.list_peers().expect("list peers").is_empty());

        let _ = proxy_eof_tx.send(());
        proxy_task.await.expect("join proxy").expect("proxy exit");
        let _ = shutdown_tx.send(());
        server.await.expect("join host").expect("host shutdown");
    }
}
