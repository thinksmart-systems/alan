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

/// Grace period before closing a stalled primary attempt and retrying with a clean
/// relay-only endpoint (with IP transports disabled) when both `direct_addrs` and a
/// `relay_url` are present.
pub(crate) const RELAY_FALLBACK_GRACE: Duration = Duration::from_secs(3);

/// Build an Iroh QUIC `Endpoint` matching the requested `IrohRelayConfig`.
pub(crate) async fn build_endpoint(
    secret_key: iroh::SecretKey,
    alpns: Vec<Vec<u8>>,
    relay_cfg: &IrohRelayConfig,
    relay_mode: iroh::RelayMode,
) -> Result<Endpoint> {
    build_endpoint_with_transport_policy(secret_key, alpns, relay_cfg, relay_mode, false).await
}

async fn build_endpoint_with_transport_policy(
    secret_key: iroh::SecretKey,
    alpns: Vec<Vec<u8>>,
    relay_cfg: &IrohRelayConfig,
    relay_mode: iroh::RelayMode,
    disable_ip_transports: bool,
) -> Result<Endpoint> {
    let mut builder = match relay_cfg {
        IrohRelayConfig::Disabled => Endpoint::builder(presets::Minimal)
            .clear_ip_transports()
            .bind_addr(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .context("bind localhost UDP socket for disabled-relay Iroh endpoint")?,
        IrohRelayConfig::Default | IrohRelayConfig::Custom(_) => Endpoint::builder(presets::N0),
    };
    if disable_ip_transports && !matches!(relay_cfg, IrohRelayConfig::Disabled) {
        builder = builder.clear_ip_transports();
    }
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

/// Dial `dest_addr` over `alpn`, falling back after [`RELAY_FALLBACK_GRACE`] to a fresh
/// relay-only endpoint (with IP transports disabled) whenever both `direct_addrs` and a
/// `relay_url` are present.
///
/// The primary endpoint is always closed before starting the fallback endpoint so two
/// endpoints with the same `EndpointId` never hold simultaneous relay registrations.
///
/// When `relay_only` is `true`, direct IP addresses and IP transports are disabled up front.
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
            secret_key, relay_cfg, relay_mode, relay_addr, alpn, true, peer_label, timeout,
        )
        .await;
    }

    let has_direct = dest_addr.ip_addrs().next().is_some();
    if has_direct
        && !matches!(relay_cfg, IrohRelayConfig::Disabled)
        && let Some(relay_addr) = relay_addr
    {
        return connect_with_fallback_retry(
            secret_key,
            relay_cfg,
            dest_addr,
            relay_addr,
            alpn,
            true,
            peer_label,
            RELAY_FALLBACK_GRACE,
            timeout,
        )
        .await;
    }

    connect_single_endpoint(
        secret_key, relay_cfg, relay_mode, dest_addr, alpn, false, peer_label, timeout,
    )
    .await
}

#[allow(
    clippy::too_many_arguments,
    reason = "internal dial helper threading endpoint config, transport policy, and timeout"
)]
async fn connect_single_endpoint(
    secret_key: iroh::SecretKey,
    relay_cfg: &IrohRelayConfig,
    relay_mode: iroh::RelayMode,
    dest_addr: EndpointAddr,
    alpn: &[u8],
    disable_ip_transports: bool,
    peer_label: &str,
    timeout: Duration,
) -> Result<(Endpoint, Connection)> {
    let endpoint = build_endpoint_with_transport_policy(
        secret_key,
        vec![],
        relay_cfg,
        relay_mode,
        disable_ip_transports,
    )
    .await?;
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

/// Attempt `primary_addr` up to `grace`, then close the primary endpoint cleanly before
/// retrying `fallback_addr` on a fresh endpoint so the same `EndpointId` never holds two
/// simultaneous relay registrations.
#[allow(
    clippy::too_many_arguments,
    reason = "internal dial fallback helper threading endpoint and timing inputs"
)]
pub(crate) async fn connect_with_fallback_retry(
    secret_key: iroh::SecretKey,
    relay_cfg: &IrohRelayConfig,
    primary_addr: EndpointAddr,
    fallback_addr: EndpointAddr,
    alpn: &[u8],
    fallback_disable_ip_transports: bool,
    peer_label: &str,
    grace: Duration,
    timeout: Duration,
) -> Result<(Endpoint, Connection)> {
    let deadline = tokio::time::Instant::now() + timeout;
    let primary_mode = relay_cfg.to_relay_mode()?;
    let primary_ep = build_endpoint_with_transport_policy(
        secret_key.clone(),
        vec![],
        relay_cfg,
        primary_mode,
        false,
    )
    .await?;

    // Phase 1: give the primary (full address) attempt a short grace window so fast LAN/direct
    // paths succeed immediately without paying for a fallback endpoint.
    let grace_deadline = (tokio::time::Instant::now() + grace).min(deadline);
    let primary_failure =
        match tokio::time::timeout_at(grace_deadline, primary_ep.connect(primary_addr, alpn)).await
        {
            Ok(Ok(conn)) => return Ok((primary_ep, conn)),
            Ok(Err(err)) => Some(err.to_string()),
            Err(_) => None,
        };

    // Always close the primary endpoint before opening the fallback endpoint with the same
    // EndpointId so Iroh relay registrations never collide or divert in-flight packets.
    primary_ep.close().await;

    let now = tokio::time::Instant::now();
    if now >= deadline {
        return Err(RemoteHostOffline {
            peer: peer_label.to_string(),
            reason: format!("connection timed out after {}s", timeout.as_secs()),
        }
        .into());
    }

    // Phase 2: dial the clean fallback address (e.g. relay-only with IP transports disabled)
    // using the remaining timeout budget.
    let remaining = deadline.saturating_duration_since(now);
    let fallback_mode = relay_cfg.to_relay_mode()?;
    match connect_single_endpoint(
        secret_key,
        relay_cfg,
        fallback_mode,
        fallback_addr,
        alpn,
        fallback_disable_ip_transports,
        peer_label,
        remaining,
    )
    .await
    {
        Ok(result) => Ok(result),
        Err(fallback_err) => {
            if let Some(p_err) = primary_failure {
                Err(RemoteHostOffline {
                    peer: peer_label.to_string(),
                    reason: format!(
                        "primary connect failed ({p_err}); relay fallback failed ({fallback_err})"
                    ),
                }
                .into())
            } else {
                Err(fallback_err)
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
        let (ep, conn) = connect_with_fallback_retry(
            client_key,
            &IrohRelayConfig::Disabled,
            blackhole_addr,
            reachable_addr,
            super::super::ALPN_PAIR_V1,
            false,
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

    #[tokio::test]
    async fn relay_only_endpoint_disables_ip_transports() {
        let key = SecretKey::generate();
        let relay_cfg = IrohRelayConfig::Custom(vec!["https://relay.example.com/".to_string()]);
        let relay_mode = relay_cfg.to_relay_mode().unwrap();
        let ep = build_endpoint_with_transport_policy(key, vec![], &relay_cfg, relay_mode, true)
            .await
            .expect("bind relay-only endpoint");
        assert!(
            ep.bound_sockets().is_empty(),
            "relay-only endpoint must not bind IP transports (got {:?})",
            ep.bound_sockets()
        );
        ep.close().await;
    }
}
