//! Zero-account remote pairing and peer management CLI (`alan remote pair|peers|revoke`).

use std::path::PathBuf;
use std::time::Duration;

use alan_os_host::HostCommandPlane;
use alan_os_host::remote_iroh::{
    DEFAULT_PAIR_TTL_SECS, IrohRelayConfig, IrohRemoteClient, PairingToken, RemoteHostStore,
    default_device_label,
};
use anyhow::{Context, Result};
use clap::{Args, Subcommand};

const PAIR_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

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
            runtime_dir,
            json,
        } => {
            if let Some(raw_token) = join {
                let token = PairingToken::parse(&raw_token)?;
                let device_label = label.unwrap_or_else(default_device_label);
                let relay_cfg = resolve_relay_config(store, relays)?;
                let paired = IrohRemoteClient::pair_with_token(
                    store,
                    &token,
                    &device_label,
                    relay_cfg,
                    PAIR_CONNECT_TIMEOUT,
                )
                .await?;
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

            let paths = super::attach::resolve_runtime_paths(runtime_dir.as_deref())?;
            let token = HostCommandPlane::new(paths)
                .issue_remote_pair_token(ttl, label)
                .await
                .context(
                    "failed to issue pairing token from live host (ensure `alan host serve --remote` is running)",
                )?;
            let encoded = token.encode();
            if json {
                let payload = serde_json::json!({
                    "token": encoded,
                    "host_node_id": token.host_node_id,
                    "relay_hint": token.relay_hint,
                    "direct_addrs": token.direct_addrs,
                    "ttl_secs": ttl.clamp(15, 3600),
                });
                println!("{}", super::encode_cli_json(&payload)?);
            } else {
                if let Ok(qr) = token.render_terminal_qr() {
                    print!("{qr}");
                }
                println!(
                    "Pairing token (single-use, expires in {}s):",
                    ttl.clamp(15, 3600)
                );
                println!("{encoded}");
                println!();
                println!("On the joining Mac, run:");
                println!("  alan remote pair --join \"{encoded}\"");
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
                        let role = match peer.role {
                            alan_os_host::remote_iroh::PeerRole::Standard => "standard",
                            alan_os_host::remote_iroh::PeerRole::OwnerMobile => "owner_mobile",
                        };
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
}
