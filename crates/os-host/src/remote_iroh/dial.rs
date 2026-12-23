//! Resilient Iroh QUIC dialing with automatic relay fallback under TUN / unreachable
//! `direct_addrs` and explicit `--relay-only` override.

use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;

use alan_ap::{ImportedFileServer, InProcessTransport};
use alan_service_manager::{RemoteBootstrapRequest, RemoteHandoffReceipt};
use alan_shell::Shell;
use anyhow::{Context, Result, ensure};
use iroh::endpoint::{Connection, presets};
use iroh::{Endpoint, EndpointAddr};
use tokio::io::{AsyncWriteExt, BufReader};

use super::transport::RemoteHostOffline;
use super::{IrohRelayConfig, read_stream_header};

/// Default connect/pairing timeout for remote Iroh operations.
pub const DEFAULT_REMOTE_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Grace period before starting a clean relay-only fallback attempt when a target
/// advertises both `direct_addrs` and a `relay_url`.
pub(crate) const RELAY_FALLBACK_GRACE: Duration = Duration::from_secs(2);

/// Build an Iroh QUIC `Endpoint` matching the requested `IrohRelayConfig`.
pub(crate) async fn build_endpoint(
    secret_key: iroh::SecretKey,
    alpns: Vec<Vec<u8>>,
    relay_cfg: &IrohRelayConfig,
    relay_mode: iroh::RelayMode,
) -> Result<Endpoint> {
    let builder = match relay_cfg {
        IrohRelayConfig::Disabled => Endpoint::builder(presets::Minimal)
            .clear_ip_transports()
            .bind_addr(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .context("bind localhost UDP socket for disabled-relay Iroh endpoint")?,
        IrohRelayConfig::Default | IrohRelayConfig::Custom(_) => Endpoint::builder(presets::N0),
    };
    builder
        .secret_key(secret_key)
        .alpns(alpns)
        .relay_mode(relay_mode)
        .bind()
        .await
        .context("bind Iroh QUIC endpoint")
}

/// Strip all direct IP addresses from `addr`, retaining only its `EndpointId` and relay URLs.
///
/// Returns `None` if `addr` does not carry any relay URL.
pub(crate) fn relay_only_endpoint_addr(addr: &EndpointAddr) -> Option<EndpointAddr> {
    let mut relays = addr.relay_urls().peekable();
    relays.peek()?;
    let mut out = EndpointAddr::new(addr.id);
    for relay in relays {
        out = out.with_relay_url(relay.clone());
    }
    Some(out)
}

/// Dial `dest_addr` over `alpn`, racing a clean relay-only fallback endpoint after
/// [`RELAY_FALLBACK_GRACE`] whenever both `direct_addrs` and a `relay_url` are present.
///
/// When `relay_only` is `true`, direct IP addresses are stripped up front and only the
/// relay URL is dialed.
pub(crate) async fn connect_with_relay_fallback(
    secret_key: iroh::SecretKey,
    dest_addr: EndpointAddr,
    alpn: &[u8],
    relay_cfg: &IrohRelayConfig,
    relay_only: bool,
    peer_label: &str,
    timeout: Duration,
) -> Result<(Endpoint, Connection)> {
    let relay_mode = relay_cfg.to_relay_mode()?;
    let relay_addr = relay_only_endpoint_addr(&dest_addr);

    if relay_only {
        if matches!(relay_cfg, IrohRelayConfig::Disabled) {
            return Err(RemoteHostOffline {
                peer: peer_label.to_string(),
                reason: "relay-only mode requested, but relays are disabled".to_string(),
            }
            .into());
        }
        let Some(relay_addr) = relay_addr else {
            return Err(RemoteHostOffline {
                peer: peer_label.to_string(),
                reason: "relay-only mode requested, but target has no relay URL".to_string(),
            }
            .into());
        };
        return connect_single_endpoint(
            secret_key, relay_cfg, relay_mode, relay_addr, alpn, peer_label, timeout,
        )
        .await;
    }

    let has_direct = dest_addr.ip_addrs().next().is_some();
    if has_direct
        && !matches!(relay_cfg, IrohRelayConfig::Disabled)
        && let Some(relay_addr) = relay_addr
    {
        return connect_race_endpoints(
            secret_key,
            relay_cfg,
            dest_addr,
            relay_addr,
            alpn,
            peer_label,
            RELAY_FALLBACK_GRACE,
            timeout,
        )
        .await;
    }

    connect_single_endpoint(
        secret_key, relay_cfg, relay_mode, dest_addr, alpn, peer_label, timeout,
    )
    .await
}

async fn connect_single_endpoint(
    secret_key: iroh::SecretKey,
    relay_cfg: &IrohRelayConfig,
    relay_mode: iroh::RelayMode,
    dest_addr: EndpointAddr,
    alpn: &[u8],
    peer_label: &str,
    timeout: Duration,
) -> Result<(Endpoint, Connection)> {
    let endpoint = build_endpoint(secret_key, vec![], relay_cfg, relay_mode).await?;
    match tokio::time::timeout(timeout, endpoint.connect(dest_addr, alpn)).await {
        Ok(Ok(conn)) => Ok((endpoint, conn)),
        Ok(Err(error)) => {
            endpoint.close().await;
            Err(RemoteHostOffline {
                peer: peer_label.to_string(),
                reason: error.to_string(),
            }
            .into())
        }
        Err(_) => {
            endpoint.close().await;
            Err(RemoteHostOffline {
                peer: peer_label.to_string(),
                reason: format!("connection timed out after {}s", timeout.as_secs()),
            }
            .into())
        }
    }
}

/// Race a primary `EndpointAddr` against a fallback `EndpointAddr` on a fresh `Endpoint`
/// started after `grace` (or immediately if the primary attempt fails early).
#[allow(
    clippy::too_many_arguments,
    reason = "internal dial race helper threading endpoint and timing inputs"
)]
pub(crate) async fn connect_race_endpoints(
    secret_key: iroh::SecretKey,
    relay_cfg: &IrohRelayConfig,
    primary_addr: EndpointAddr,
    fallback_addr: EndpointAddr,
    alpn: &[u8],
    peer_label: &str,
    grace: Duration,
    timeout: Duration,
) -> Result<(Endpoint, Connection)> {
    let deadline = tokio::time::Instant::now() + timeout;
    let primary_mode = relay_cfg.to_relay_mode()?;
    let primary_ep = build_endpoint(secret_key.clone(), vec![], relay_cfg, primary_mode).await?;
    let primary_dialer = primary_ep.clone();
    let primary_fut = primary_dialer.connect(primary_addr, alpn);
    tokio::pin!(primary_fut);

    // Phase 1: give the primary (full address) attempt a short grace window so fast LAN/direct
    // paths never pay the cost of creating a second endpoint.
    let grace_deadline = (tokio::time::Instant::now() + grace).min(deadline);
    let primary_err = match tokio::time::timeout_at(grace_deadline, &mut primary_fut).await {
        Ok(Ok(conn)) => return Ok((primary_ep, conn)),
        Ok(Err(err)) => Some(err.to_string()),
        Err(_) => {
            if tokio::time::Instant::now() >= deadline {
                primary_ep.close().await;
                return Err(RemoteHostOffline {
                    peer: peer_label.to_string(),
                    reason: format!("connection timed out after {}s", timeout.as_secs()),
                }
                .into());
            }
            None
        }
    };

    // Phase 2: start a clean fallback endpoint without cached unreachable direct_addrs.
    let fallback_mode = relay_cfg.to_relay_mode()?;
    let fallback_ep = match tokio::time::timeout_at(
        deadline,
        build_endpoint(secret_key, vec![], relay_cfg, fallback_mode),
    )
    .await
    {
        Ok(Ok(ep)) => ep,
        Ok(Err(err)) => {
            primary_ep.close().await;
            return Err(err);
        }
        Err(_) => {
            primary_ep.close().await;
            return Err(RemoteHostOffline {
                peer: peer_label.to_string(),
                reason: format!("connection timed out after {}s", timeout.as_secs()),
            }
            .into());
        }
    };

    if let Some(p_err) = primary_err {
        primary_ep.close().await;
        return match tokio::time::timeout_at(deadline, fallback_ep.connect(fallback_addr, alpn))
            .await
        {
            Ok(Ok(conn)) => Ok((fallback_ep, conn)),
            Ok(Err(f_err)) => {
                fallback_ep.close().await;
                Err(RemoteHostOffline {
                    peer: peer_label.to_string(),
                    reason: format!(
                        "primary connect failed ({p_err}); relay fallback failed ({f_err})"
                    ),
                }
                .into())
            }
            Err(_) => {
                fallback_ep.close().await;
                Err(RemoteHostOffline {
                    peer: peer_label.to_string(),
                    reason: format!(
                        "primary connect failed ({p_err}); relay fallback timed out after {}s",
                        timeout.as_secs()
                    ),
                }
                .into())
            }
        };
    }

    // Phase 3: race both endpoints until one succeeds, both fail, or the overall deadline expires.
    let fallback_dialer = fallback_ep.clone();
    let fallback_fut = fallback_dialer.connect(fallback_addr, alpn);
    tokio::pin!(fallback_fut);
    let sleep = tokio::time::sleep_until(deadline);
    tokio::pin!(sleep);

    let mut primary_failed: Option<String> = None;
    let mut fallback_failed: Option<String> = None;

    loop {
        tokio::select! {
            res = &mut primary_fut, if primary_failed.is_none() => {
                match res {
                    Ok(conn) => {
                        tokio::spawn(async move {
                            fallback_ep.close().await;
                        });
                        return Ok((primary_ep, conn));
                    }
                    Err(err) => {
                        primary_failed = Some(err.to_string());
                        if let Some(f_err) = fallback_failed {
                            primary_ep.close().await;
                            fallback_ep.close().await;
                            return Err(RemoteHostOffline {
                                peer: peer_label.to_string(),
                                reason: format!(
                                    "primary connect failed ({err}); relay fallback failed ({f_err})"
                                ),
                            }
                            .into());
                        }
                    }
                }
            }
            res = &mut fallback_fut, if fallback_failed.is_none() => {
                match res {
                    Ok(conn) => {
                        tokio::spawn(async move {
                            primary_ep.close().await;
                        });
                        return Ok((fallback_ep, conn));
                    }
                    Err(err) => {
                        fallback_failed = Some(err.to_string());
                        if let Some(p_err) = primary_failed {
                            primary_ep.close().await;
                            fallback_ep.close().await;
                            return Err(RemoteHostOffline {
                                peer: peer_label.to_string(),
                                reason: format!(
                                    "primary connect failed ({p_err}); relay fallback failed ({err})"
                                ),
                            }
                            .into());
                        }
                    }
                }
            }
            _ = &mut sleep => {
                primary_ep.close().await;
                fallback_ep.close().await;
                return Err(RemoteHostOffline {
                    peer: peer_label.to_string(),
                    reason: format!("connection timed out after {}s", timeout.as_secs()),
                }
                .into());
            }
        }
    }
}

pub(crate) async fn perform_remote_bootstrap(conn: &Connection) -> Result<RemoteHandoffReceipt> {
    let (mut send, recv) = conn
        .open_bi()
        .await
        .context("open bootstrap stream on alan/ap/1")?;
    send.write_all(b"bootstrap\n")
        .await
        .context("write bootstrap header")?;
    send.flush().await.context("flush bootstrap header")?;
    let mut reader = BufReader::new(recv);
    let status_line = read_stream_header(&mut reader).await?;
    ensure!(
        status_line == "ok",
        "remote bootstrap stream rejected: {status_line}"
    );

    let imported = Arc::new(ImportedFileServer::new(reader, send));
    let shell = Shell::new(InProcessTransport::new(imported));

    let raw_id = shell
        .cat("/new/clone")
        .await
        .map_err(|code| anyhow::anyhow!("remote /new/clone failed: {code:?}"))?;
    let bootstrap_id = String::from_utf8(raw_id)
        .context("bootstrap id is not UTF-8")?
        .trim()
        .to_string();
    ensure!(
        !bootstrap_id.is_empty(),
        "empty bootstrap id from /new/clone"
    );

    let req_bytes = serde_json::to_vec(&RemoteBootstrapRequest::default())
        .context("serialize bootstrap req")?;
    shell
        .write(&format!("/new/{bootstrap_id}/request"), &req_bytes)
        .await
        .map_err(|code| anyhow::anyhow!("write bootstrap request failed: {code:?}"))?;

    let receipt_bytes = shell
        .cat(&format!("/new/{bootstrap_id}/handoff"))
        .await
        .map_err(|code| anyhow::anyhow!("remote handoff failed: {code:?}"))?;
    serde_json::from_slice(&receipt_bytes).context("parse RemoteHandoffReceipt")
}

pub(crate) async fn verify_reattachable_lease(conn: &Connection, lease_id: &str) -> Result<u64> {
    let (mut send, recv) = conn
        .open_bi()
        .await
        .context("open bootstrap stream for lease discovery")?;
    send.write_all(b"bootstrap\n")
        .await
        .context("write bootstrap header")?;
    send.flush().await.context("flush bootstrap header")?;
    let mut reader = BufReader::new(recv);
    let status_line = read_stream_header(&mut reader).await?;
    ensure!(
        status_line == "ok",
        "remote bootstrap stream rejected: {status_line}"
    );

    let imported = Arc::new(ImportedFileServer::new(reader, send));
    let shell = Shell::new(InProcessTransport::new(imported));
    let raw_pid = shell
        .cat(&format!("/leases/{lease_id}/pid"))
        .await
        .map_err(|code| anyhow::anyhow!("lease `{lease_id}` not reattachable: {code:?}"))?;
    let pid = String::from_utf8(raw_pid)
        .context("lease pid is not UTF-8")?
        .trim()
        .parse::<u64>()
        .context("parse lease entry_pid")?;
    Ok(pid)
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::str::FromStr;

    use iroh::{RelayUrl, SecretKey};

    use super::*;

    #[test]
    fn relay_only_endpoint_addr_strips_direct_ips_and_preserves_relays() {
        let id = SecretKey::generate().public();
        let relay = RelayUrl::from_str("https://relay.example.com/").unwrap();
        let direct: SocketAddr = "198.18.0.1:4242".parse().unwrap();
        let full = EndpointAddr::new(id)
            .with_relay_url(relay.clone())
            .with_ip_addr(direct);

        let stripped = relay_only_endpoint_addr(&full).expect("should keep relay URL");
        assert_eq!(stripped.id, id);
        assert_eq!(stripped.ip_addrs().count(), 0);
        assert_eq!(
            stripped.relay_urls().cloned().collect::<Vec<_>>(),
            vec![relay]
        );

        let direct_only = EndpointAddr::new(id).with_ip_addr(direct);
        assert!(relay_only_endpoint_addr(&direct_only).is_none());
    }

    #[tokio::test]
    async fn relay_only_without_relay_url_fails_closed_immediately() {
        let key = SecretKey::generate();
        let peer_id = SecretKey::generate().public();
        let direct_only = EndpointAddr::new(peer_id).with_ip_addr("198.18.0.1:1".parse().unwrap());

        let start = std::time::Instant::now();
        let err = connect_with_relay_fallback(
            key,
            direct_only,
            super::super::ALPN_PAIR_V1,
            &IrohRelayConfig::Default,
            true,
            "test-peer",
            Duration::from_secs(30),
        )
        .await
        .expect_err("relay-only without relay URL must fail closed");
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(err.to_string().contains("no relay URL"), "{err}");
    }

    #[tokio::test]
    async fn blackhole_primary_falls_back_to_reachable_endpoint_without_timeout() {
        let server_key = SecretKey::generate();
        let server_ep = build_endpoint(
            server_key,
            vec![super::super::ALPN_PAIR_V1.to_vec()],
            &IrohRelayConfig::Disabled,
            iroh::RelayMode::Disabled,
        )
        .await
        .unwrap();
        let server_id = server_ep.id();
        let mut reachable_addr = server_ep.addr();
        if reachable_addr.ip_addrs().next().is_none() {
            for sock in server_ep.bound_sockets() {
                reachable_addr = reachable_addr
                    .with_ip_addr(super::super::store::normalize_dialable_socket(sock));
            }
        }
        let accept_task = tokio::spawn({
            let server_ep = server_ep.clone();
            async move {
                if let Some(incoming) = server_ep.accept().await {
                    let _conn = incoming.await;
                }
            }
        });

        let blackhole_addr =
            EndpointAddr::new(server_id).with_ip_addr("198.18.0.1:1".parse().unwrap());

        let client_key = SecretKey::generate();
        let start = std::time::Instant::now();
        let (ep, conn) = connect_race_endpoints(
            client_key,
            &IrohRelayConfig::Disabled,
            blackhole_addr,
            reachable_addr,
            super::super::ALPN_PAIR_V1,
            "fallback-target",
            Duration::from_millis(100),
            Duration::from_secs(10),
        )
        .await
        .expect("fallback endpoint should connect despite blackhole primary");

        assert!(
            start.elapsed() < Duration::from_secs(5),
            "fallback should succeed well before the 10s timeout (took {:?})",
            start.elapsed()
        );
        assert_eq!(conn.remote_id(), server_id);
        ep.close().await;
        server_ep.close().await;
        let _ = accept_task.await;
    }
}
