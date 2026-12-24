//! Local Unix socket reverse `aP` channel for Owner Companion `/mnt/term` projection
//! (ADR-0073 §3, Phase C PR C1).
//!
//! Enables local `Alan.app` / Phase B Local VM Workstation attachments over the private
//! same-user Unix socket (`namespace.ap.sock`) to export a bounded [`CompanionTermFs`]
//! exclusively into `Personal` Root's `/mnt/term`, reusing M4's [`ImportedFileServer`] /
//! [`alan_ap::export_file_server`] pattern and [`alan_service_manager::OwnerCompanionManager`].

use std::sync::Arc;

use alan_ap::{ErrorCode, FileServer, ImportedFileServer};
use alan_service_manager::{
    CompanionActivityRefresher, CompanionExportHandle, CompanionMountRequest, CompanionMountSpec,
    CompanionMountStatus, CompanionRevocationReason, CompanionTermFs, CompanionTransportKind,
    ServiceManager, spawn_companion_export,
};
use anyhow::{Context, Result, ensure};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use uuid::Uuid;

use super::connections::{read_local_response, write_local_request, write_local_response};
use super::{
    ATTACHMENT_CONNECT_TIMEOUT, HostCommandPlane, HostReadiness, LocalAttachment, LocalRequest,
    LocalResponse,
};

impl LocalAttachment {
    /// Open an opt-in, human-present Owner Companion reverse `aP` channel over the local
    /// Unix socket, projecting `term_fs` exclusively at `/mnt/term` inside `Personal` Root.
    ///
    /// Closing, revoking, locking the screen, triggering Takeover, hitting the idle timeout,
    /// or dropping the returned [`CompanionExportHandle`] immediately tears down the stream
    /// and unmounts `/mnt/term` on the Host without disrupting background Workstreams.
    pub async fn export_companion_term(
        &self,
        term_fs: Arc<CompanionTermFs>,
        device_label: impl Into<String>,
    ) -> Result<CompanionExportHandle> {
        ensure!(
            !term_fs.is_revoked_or_expired(),
            "cannot export a CompanionTermFs that is already revoked or expired"
        );
        let idle_timeout_ms = u64::try_from(term_fs.idle_timeout().as_millis()).unwrap_or(u64::MAX);
        let request = LocalRequest::MountCompanionTerm(CompanionMountRequest {
            tier: term_fs.tier(),
            idle_timeout_ms: Some(idle_timeout_ms),
            device_label: device_label.into(),
        });

        let (stream, status) = tokio::time::timeout(ATTACHMENT_CONNECT_TIMEOUT, async {
            let mut stream = UnixStream::connect(&self.paths.socket)
                .await
                .with_context(|| {
                    format!(
                        "connect companion reverse channel to Alan OS Host at {}",
                        self.paths.socket.display()
                    )
                })?;
            let host_status = self.paths.read_status()?;
            ensure!(
                host_status.readiness == HostReadiness::Ready,
                "Alan OS Host is not ready"
            );
            write_local_request(&mut stream, &request).await?;
            let response = read_local_response(&mut stream).await?;
            ensure!(
                response.boot_id == host_status.boot_id,
                "Host companion response belongs to another boot"
            );
            if let Some(error) = response.error.as_deref() {
                anyhow::bail!("{error}");
            }
            let status = response
                .companion_term
                .context("Host response did not include companion mount status")?;
            Ok::<_, anyhow::Error>((stream, status))
        })
        .await
        .with_context(|| {
            format!(
                "timed out mounting Owner Companion /mnt/term at {}",
                self.paths.socket.display()
            )
        })??;

        let session_id = status
            .session_id
            .unwrap_or_else(|| "companion-local".to_string());
        let lease_expires_at = status.lease_expires_at.unwrap_or_default();
        let refresh_paths = self.paths.clone();
        let on_refresh: CompanionActivityRefresher = Arc::new(move |sid: String| {
            let paths = refresh_paths.clone();
            Box::pin(async move {
                let updated = HostCommandPlane::new(paths)
                    .refresh_companion_term(&sid)
                    .await
                    .map_err(|_| ErrorCode::NoAccess)?;
                Ok(updated.lease_expires_at.unwrap_or_default())
            })
        });
        let (read, write) = stream.into_split();
        Ok(spawn_companion_export(
            term_fs,
            BufReader::new(read),
            write,
            session_id,
            lease_expires_at,
            on_refresh,
        ))
    }
}

impl HostCommandPlane {
    /// Query live server-side Owner Companion `/mnt/term` status on the running Host.
    pub async fn companion_term_status(&self) -> Result<CompanionMountStatus> {
        let response = self.call(LocalRequest::CompanionTermStatus).await?;
        response
            .companion_term
            .context("Host response did not include companion mount status")
    }

    /// Extend the active local Owner Companion `/mnt/term` sliding idle deadline on authenticated
    /// human presence activity.
    pub async fn refresh_companion_term(&self, session_id: &str) -> Result<CompanionMountStatus> {
        let response = self
            .call(LocalRequest::RefreshCompanionTerm {
                session_id: session_id.to_string(),
            })
            .await?;
        response
            .companion_term
            .context("Host response did not include refreshed companion mount status")
    }

    /// Immediately revoke and unmount any active Owner Companion `/mnt/term` projection
    /// on `Personal` Root (invalidating all open fids without affecting background Workstreams).
    pub async fn revoke_companion_term(
        &self,
        reason: impl Into<String>,
    ) -> Result<CompanionMountStatus> {
        let response = self
            .call(LocalRequest::RevokeCompanionTerm {
                reason: reason.into(),
            })
            .await?;
        response
            .companion_term
            .context("Host response did not include updated companion mount status")
    }
}

/// Server-side handler for `LocalRequest::MountCompanionTerm` on the private Unix socket.
pub(super) async fn handle_mount_companion_term(
    service_manager: &Arc<ServiceManager>,
    boot_id: Uuid,
    request: CompanionMountRequest,
    read: OwnedReadHalf,
    mut write: OwnedWriteHalf,
) -> Result<()> {
    let idle_timeout = match request.resolved_idle_timeout() {
        Ok(timeout) => timeout,
        Err(code) => {
            write_local_response(
                &mut write,
                LocalResponse {
                    error: Some(format!("invalid companion idle timeout: {code:?}")),
                    ..LocalResponse::empty(boot_id)
                },
            )
            .await?;
            return Ok(());
        }
    };

    let root_pid = service_manager.root_pid();
    let Some(root_ns) = service_manager.live_namespace_for_pid(root_pid).await else {
        write_local_response(
            &mut write,
            LocalResponse {
                error: Some("Personal Root Process has no active live namespace".to_string()),
                ..LocalResponse::empty(boot_id)
            },
        )
        .await?;
        return Ok(());
    };

    let imported = Arc::new(ImportedFileServer::new(BufReader::new(read), write));
    let companion = service_manager.companion_term();
    let spec = CompanionMountSpec {
        tier: request.tier,
        transport: CompanionTransportKind::LocalUnix,
        peer_id: None,
        device_label: request.device_label,
        lease_id: None,
        idle_timeout,
    };

    // Hold the imported writer lock across mount installation and response ACK so zero `aP`
    // request frames can precede the JSON `LocalResponse` handshake on the Unix stream.
    let inner_server: Arc<dyn FileServer> = imported.clone();
    let mut writer_guard = imported.lock_writer().await;
    let mut mount = match companion
        .mount_companion(root_pid, root_ns, spec, inner_server)
        .await
    {
        Ok(handle) => handle,
        Err(code) => {
            if let Some(writer) = writer_guard.as_mut() {
                let _ = write_local_response(
                    writer,
                    LocalResponse {
                        error: Some(format!("failed to mount /mnt/term companion: {code:?}")),
                        ..LocalResponse::empty(boot_id)
                    },
                )
                .await;
                let _ = writer.flush().await;
            }
            drop(writer_guard);
            imported.close().await;
            return Ok(());
        }
    };

    let ack_result: Result<()> = match writer_guard.as_mut() {
        Some(writer) => match write_local_response(
            writer,
            LocalResponse {
                companion_term: Some(mount.status.clone()),
                ..LocalResponse::empty(boot_id)
            },
        )
        .await
        {
            Ok(()) => writer.flush().await.map_err(anyhow::Error::from),
            Err(error) => Err(error),
        },
        None => Err(anyhow::anyhow!(
            "local companion writer closed before acknowledgement"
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
        return Err(error);
    }

    let exit_reason = tokio::select! {
        biased;
        reason = mount.cancelled() => reason,
        () = imported.closed() => CompanionRevocationReason::TransportDisconnected,
    };

    imported.close().await;
    companion.unmount_if_gen(mount.mount_gen, exit_reason).await;
    Ok(())
}

pub(super) async fn handle_companion_term_status(
    service_manager: &ServiceManager,
    boot_id: Uuid,
) -> LocalResponse {
    LocalResponse {
        companion_term: Some(service_manager.companion_term().status().await),
        ..LocalResponse::empty(boot_id)
    }
}

pub(super) async fn handle_refresh_companion_term(
    service_manager: &ServiceManager,
    boot_id: Uuid,
    session_id: &str,
) -> LocalResponse {
    match service_manager
        .companion_term()
        .refresh_activity(session_id, CompanionTransportKind::LocalUnix, None)
        .await
    {
        Ok(status) => LocalResponse {
            companion_term: Some(status),
            ..LocalResponse::empty(boot_id)
        },
        Err(code) => LocalResponse {
            error: Some(format!("companion activity refresh rejected: {code:?}")),
            ..LocalResponse::empty(boot_id)
        },
    }
}

pub(super) async fn handle_revoke_companion_term(
    service_manager: &ServiceManager,
    boot_id: Uuid,
    reason: String,
) -> LocalResponse {
    let companion = service_manager.companion_term();
    let parsed_reason = if reason.eq_ignore_ascii_case("takeover") {
        CompanionRevocationReason::Takeover
    } else if reason.eq_ignore_ascii_case("screen_lock")
        || reason.eq_ignore_ascii_case("screen_locked")
    {
        CompanionRevocationReason::ScreenLocked
    } else {
        CompanionRevocationReason::ExplicitHostRevoke(reason)
    };
    companion.revoke_active(parsed_reason).await;
    LocalResponse {
        companion_term: Some(companion.status().await),
        ..LocalResponse::empty(boot_id)
    }
}
