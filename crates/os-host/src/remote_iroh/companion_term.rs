//! Owner Companion `/mnt/term` reverse `aP` channel over ADR-0072 Iroh QUIC (`alan/ap/1`,
//! ADR-0073 §3, Phase C PR C1).
//!
//! Preserves M4's strict lease-only isolation for ordinary `export <lease_id> <name> <ro|rw>`
//! peer mounts. Only an explicitly authorized `PeerRole::OwnerCompanion` peer may open a
//! `companion <lease_id> <tier1|tier2> <idle_timeout_ms>\n` bidirectional stream on its
//! authenticated `alan/ap/1` connection to project a bounded [`CompanionTermFs`] exclusively
//! into `Personal` Root's `/mnt/term`.

use std::sync::Arc;
use std::time::Duration;

use alan_ap::{ErrorCode, FileServer, ImportedFileServer};
use alan_service_manager::{
    CompanionActivityRefresher, CompanionExportHandle, CompanionMountSpec,
    CompanionRevocationReason, CompanionTermFs, CompanionTier, CompanionTransportKind,
    MAX_COMPANION_IDLE_TIMEOUT, MIN_COMPANION_IDLE_TIMEOUT, PeerRole, RemoteAccessService,
    RemotePeerProvenance, spawn_companion_export,
};
use anyhow::{Context, Result, ensure};
use tokio::io::{AsyncWriteExt, BufReader};

use super::IrohRelayConfig;
use super::pairing::PairingToken;
use super::read_stream_header;
use super::store::{PairedPeerRecord, RemoteHostStore};
use super::transport::{IrohRemoteClient, RemoteAttachedNamespace};

impl IrohRemoteClient {
    /// Complete zero-account mutual Ed25519 pairing as an authorized `owner_companion`
    /// primary Mac (`Alan.app`), permitting opt-in human-present `/mnt/term` projection
    /// into the remote Workstation Host's `Personal` Root.
    pub async fn pair_companion_with_token(
        store: &RemoteHostStore,
        token: &PairingToken,
        device_label: &str,
        relay: IrohRelayConfig,
        timeout: Duration,
    ) -> Result<PairedPeerRecord> {
        Self::pair_companion_with_token_relay_only(
            store,
            token,
            device_label,
            relay,
            false,
            timeout,
        )
        .await
    }

    /// Complete zero-account mutual Ed25519 pairing as an authorized `owner_companion`
    /// primary Mac (`Alan.app`), optionally dialing strictly over the configured relay.
    pub async fn pair_companion_with_token_relay_only(
        store: &RemoteHostStore,
        token: &PairingToken,
        device_label: &str,
        relay: IrohRelayConfig,
        relay_only: bool,
        timeout: Duration,
    ) -> Result<PairedPeerRecord> {
        Self::pair_with_role_and_mobile(
            store,
            token,
            device_label,
            PeerRole::OwnerCompanion,
            None,
            relay,
            relay_only,
            timeout,
        )
        .await
    }
}

impl RemoteAttachedNamespace {
    /// Open an opt-in, human-present Owner Companion reverse `aP` channel on this
    /// authenticated `alan/ap/1` Iroh QUIC connection, projecting `term_fs` exclusively at
    /// `/mnt/term` inside the remote Workstation Host's `Personal` Root.
    ///
    /// Fails closed on the remote host if this peer does not hold `PeerRole::OwnerCompanion`,
    /// or if the lease is no longer active.
    pub async fn export_companion_term(
        &self,
        term_fs: Arc<CompanionTermFs>,
    ) -> Result<CompanionExportHandle> {
        ensure!(
            !term_fs.is_revoked_or_expired(),
            "cannot export a CompanionTermFs that is already revoked or expired"
        );
        let idle_timeout_ms = u64::try_from(term_fs.idle_timeout().as_millis()).unwrap_or(u64::MAX);

        let (mut send, recv) = self
            .connection()
            .open_bi()
            .await
            .context("open Owner Companion /mnt/term stream on alan/ap/1")?;
        let header = format!(
            "companion {} {} {}\n",
            self.lease_id,
            term_fs.tier().as_wire_token(),
            idle_timeout_ms,
        );
        send.write_all(header.as_bytes())
            .await
            .context("write Owner Companion stream header")?;
        send.flush()
            .await
            .context("flush Owner Companion stream header")?;

        let mut reader = BufReader::new(recv);
        let status_line = read_stream_header(&mut reader).await?;
        let Some(rest) = status_line.strip_prefix("ok ") else {
            anyhow::bail!("remote Owner Companion /mnt/term rejected: {status_line}");
        };
        let mut parts = rest.split_whitespace();
        let (Some(session_id), Some(lease_expires_at), None) =
            (parts.next(), parts.next(), parts.next())
        else {
            anyhow::bail!("malformed Owner Companion acknowledgement: {status_line}");
        };

        let refresh_conn = self.connection().clone();
        let refresh_lease_id = self.lease_id.clone();
        let on_refresh: CompanionActivityRefresher = Arc::new(move |sid: String| {
            let conn = refresh_conn.clone();
            let lease_id = refresh_lease_id.clone();
            Box::pin(async move {
                let (mut send, recv) = conn.open_bi().await.map_err(|_| ErrorCode::Io)?;
                let line = format!("companion-refresh {lease_id} {sid}\n");
                send.write_all(line.as_bytes())
                    .await
                    .map_err(|_| ErrorCode::Io)?;
                send.flush().await.map_err(|_| ErrorCode::Io)?;
                let _ = send.finish();
                let mut reader = BufReader::new(recv);
                let reply = read_stream_header(&mut reader)
                    .await
                    .map_err(|_| ErrorCode::Io)?;
                reply
                    .strip_prefix("ok ")
                    .map(str::to_string)
                    .ok_or(ErrorCode::NoAccess)
            })
        });

        Ok(spawn_companion_export(
            term_fs,
            reader,
            send,
            session_id.to_string(),
            lease_expires_at.to_string(),
            on_refresh,
        ))
    }
}

/// Server-side handler for `companion-refresh <lease_id> <session_id>\n` human-presence
/// sliding idle-timeout renewal streams on `alan/ap/1`.
pub(super) async fn handle_companion_refresh_stream(
    service: Arc<RemoteAccessService>,
    provenance: RemotePeerProvenance,
    args: &str,
    mut send: iroh::endpoint::SendStream,
) -> Result<()> {
    let mut parts = args.split_whitespace();
    let (Some(lease_id), Some(session_id), None) = (parts.next(), parts.next(), parts.next())
    else {
        let _ = send.write_all(b"err invalid_refresh_header\n").await;
        let _ = send.finish();
        return Ok(());
    };
    if let Err(code) = service
        .verify_active_companion_lease(&provenance, lease_id)
        .await
    {
        let _ = send.write_all(format!("err {code:?}\n").as_bytes()).await;
        let _ = send.finish();
        return Ok(());
    }
    let (_, _, companion) = match service.owner_companion_target().await {
        Ok(target) => target,
        Err(code) => {
            let _ = send.write_all(format!("err {code:?}\n").as_bytes()).await;
            let _ = send.finish();
            return Ok(());
        }
    };
    match companion
        .refresh_activity(
            session_id,
            CompanionTransportKind::IrohQuic,
            Some(&provenance.peer_id),
        )
        .await
    {
        Ok(status) => {
            let expires = status.lease_expires_at.unwrap_or_default();
            let _ = send.write_all(format!("ok {expires}\n").as_bytes()).await;
        }
        Err(code) => {
            let _ = send.write_all(format!("err {code:?}\n").as_bytes()).await;
        }
    }
    let _ = send.finish();
    Ok(())
}

/// Server-side handler for `companion <lease_id> <tier1|tier2> <idle_timeout_ms>\n`
/// streams arriving on `alan/ap/1`.
pub(super) async fn handle_companion_term_stream(
    service: Arc<RemoteAccessService>,
    provenance: RemotePeerProvenance,
    args: &str,
    reader: BufReader<iroh::endpoint::RecvStream>,
    mut send: iroh::endpoint::SendStream,
) -> Result<()> {
    let mut parts = args.split_whitespace();
    let (Some(lease_id), Some(tier_token), Some(timeout_ms_raw), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        let _ = send.write_all(b"err invalid_companion_header\n").await;
        let _ = send.finish();
        return Ok(());
    };

    let tier = match CompanionTier::parse_wire_token(tier_token) {
        Ok(tier) => tier,
        Err(_) => {
            let _ = send.write_all(b"err invalid_companion_tier\n").await;
            let _ = send.finish();
            return Ok(());
        }
    };

    let idle_timeout = match timeout_ms_raw.parse::<u64>().map(Duration::from_millis) {
        Ok(d) if d >= MIN_COMPANION_IDLE_TIMEOUT && d <= MAX_COMPANION_IDLE_TIMEOUT => d,
        _ => {
            let _ = send.write_all(b"err invalid_idle_timeout\n").await;
            let _ = send.finish();
            return Ok(());
        }
    };

    // Enforce `PeerRole::OwnerCompanion` and active lease ownership BEFORE touching Personal Root.
    let (bind_id, mut lease_revoked) =
        match service.bind_companion_lease(&provenance, lease_id).await {
            Ok(bound) => bound,
            Err(code) => {
                let _ = send.write_all(format!("err {code:?}\n").as_bytes()).await;
                let _ = send.finish();
                return Ok(());
            }
        };

    let (root_pid, root_ns, companion) = match service.owner_companion_target().await {
        Ok(target) => target,
        Err(code) => {
            service.unbind_companion_lease(lease_id, bind_id).await;
            let _ = send.write_all(format!("err {code:?}\n").as_bytes()).await;
            let _ = send.finish();
            return Ok(());
        }
    };

    if lease_revoked.is_cancelled() {
        service.unbind_companion_lease(lease_id, bind_id).await;
        let _ = send.write_all(b"err NoAccess\n").await;
        let _ = send.finish();
        return Ok(());
    }

    let imported = Arc::new(ImportedFileServer::new(reader, send));
    let spec = CompanionMountSpec {
        tier,
        transport: CompanionTransportKind::IrohQuic,
        peer_id: Some(provenance.peer_id.clone()),
        device_label: provenance.device_label.clone(),
        lease_id: Some(lease_id.to_string()),
        idle_timeout,
    };

    // Hold the imported writer lock across mount installation and `"ok ..."` ACK so zero
    // `aP` request frames can race ahead of the stream header acknowledgement.
    let inner_server: Arc<dyn FileServer> = imported.clone();
    let mut writer_guard = imported.lock_writer().await;
    let mut mount = match companion
        .mount_companion(root_pid, root_ns, spec, inner_server)
        .await
    {
        Ok(handle) => handle,
        Err(code) => {
            if let Some(send) = writer_guard.as_mut() {
                let _ = send.write_all(format!("err {code:?}\n").as_bytes()).await;
                let _ = send.finish();
            }
            drop(writer_guard);
            imported.close().await;
            service.unbind_companion_lease(lease_id, bind_id).await;
            return Ok(());
        }
    };

    let ack_line = format!("ok {} {}\n", mount.session_id, mount.lease_expires_at);
    let ack_result: Result<()> = match writer_guard.as_mut() {
        Some(send) => match send.write_all(ack_line.as_bytes()).await {
            Ok(()) => send.flush().await.map_err(anyhow::Error::from),
            Err(error) => Err(error.into()),
        },
        None => Err(anyhow::anyhow!(
            "Owner Companion writer closed before acknowledgement"
        )),
    };
    drop(writer_guard);
    if let Err(error) = ack_result {
        imported.close().await;
        companion
            .unmount_if_gen(
                mount.mount_gen,
                CompanionRevocationReason::TransportDisconnected,
            )
            .await;
        service.unbind_companion_lease(lease_id, bind_id).await;
        return Err(error);
    }

    let exit_reason = tokio::select! {
        biased;
        () = lease_revoked.cancelled() => CompanionRevocationReason::LeaseRevoked,
        reason = mount.cancelled() => reason,
        () = imported.closed() => CompanionRevocationReason::TransportDisconnected,
    };

    imported.close().await;
    companion.unmount_if_gen(mount.mount_gen, exit_reason).await;
    service.unbind_companion_lease(lease_id, bind_id).await;
    Ok(())
}
