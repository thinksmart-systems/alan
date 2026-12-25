//! Shared client-side reverse `aP` export handle for Owner Companion `/mnt/term`
//! (used by both local Unix socket and ADR-0072 Iroh QUIC transports).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use alan_ap::{ErrorCode, FileServer, export_file_server};
use tokio::io::{AsyncBufRead, AsyncWrite};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::term_fs::CompanionTermFs;
use super::types::{COMPANION_TERM_MOUNT_PATH, CompanionRevocationReason, CompanionTier};

/// Transport-provided async callback that notifies the Workstation Host of authenticated
/// primary-Mac human presence so the server-side sliding idle deadline extends in lockstep.
pub type CompanionActivityRefresher = Arc<
    dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<String, ErrorCode>> + Send>> + Send + Sync,
>;

/// Client-side handle to an active Owner Companion `/mnt/term` reverse export stream
/// (shared across local Unix socket and ADR-0072 Iroh QUIC transports).
///
/// Closing, revoking, or dropping this handle immediately stops the reverse `aP` server
/// and closes the underlying stream so the Workstation Host unmounts `/mnt/term` immediately.
pub struct CompanionExportHandle {
    /// Server-assigned companion session identifier.
    pub session_id: String,
    /// Remote mount path (always `/mnt/term`).
    pub mount_path: String,
    /// Active activation tier.
    pub tier: CompanionTier,
    /// Initial RFC-3339 idle-expiry timestamp reported by the Workstation Host.
    pub lease_expires_at: String,
    term_fs: Arc<CompanionTermFs>,
    on_refresh: CompanionActivityRefresher,
    stop_tx: Option<watch::Sender<bool>>,
    task: Option<JoinHandle<()>>,
}

impl CompanionExportHandle {
    /// Underlying [`CompanionTermFs`] being exported over this stream.
    pub fn term_fs(&self) -> &Arc<CompanionTermFs> {
        &self.term_fs
    }

    /// Record authenticated primary-Mac human presence, extending both the local
    /// [`CompanionTermFs`] idle timer and the Workstation Host's sliding idle deadline.
    ///
    /// Returns `Ok(false)` if this handle was already revoked or idle-expired locally,
    /// or `Err(ErrorCode)` if the Workstation Host rejected/revoked the companion session.
    pub async fn touch_activity(&self) -> Result<bool, ErrorCode> {
        if !self.term_fs.touch_activity() {
            return Ok(false);
        }
        let _updated_expires_at = (self.on_refresh)(self.session_id.clone()).await?;
        Ok(true)
    }

    /// Build a standalone `'static` future that notifies the Workstation Host to extend the
    /// sliding idle deadline without borrowing [`CompanionExportHandle`], so callers can run
    /// refresh I/O in a cancellable background task without blocking revocation commands.
    pub fn refresh_host_future(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<String, ErrorCode>> + Send>> {
        (self.on_refresh)(self.session_id.clone())
    }

    /// Immediately tear down the reverse export stream and wait for the exporter task to exit.
    pub async fn close(mut self) {
        self.term_fs
            .revoke(CompanionRevocationReason::ClientToggleOff)
            .await;
        self.stop_task().await;
    }

    /// Toggle companion mode off cleanly and tear down the reverse stream immediately.
    pub async fn toggle_off(mut self) {
        self.term_fs.toggle_off().await;
        self.stop_task().await;
    }

    /// Handle primary-Mac screen lock / sleep: revoke immediately and close the reverse stream.
    pub async fn on_screen_lock(mut self) {
        self.term_fs.on_screen_lock().await;
        self.stop_task().await;
    }

    /// Handle global Takeover hotkey: halt GUI actuation, revoke immediately, and close stream.
    pub async fn on_takeover(mut self) {
        self.term_fs.on_takeover().await;
        self.stop_task().await;
    }

    /// Whether the underlying reverse export task has exited (for example, after Host-side
    /// revocation, Root session reset, or idle expiry).
    pub fn is_finished(&self) -> bool {
        self.task.as_ref().is_none_or(JoinHandle::is_finished)
    }

    async fn stop_task(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send_replace(true);
        }
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for CompanionExportHandle {
    fn drop(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send_replace(true);
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// Spawn the client-side reverse `aP` exporter for `term_fs` over `(reader, writer)`,
/// automatically stopping on explicit handle close, revocation, screen lock, Takeover, or
/// client-side idle-timeout expiry.
pub fn spawn_companion_export<R, W>(
    term_fs: Arc<CompanionTermFs>,
    reader: R,
    writer: W,
    session_id: String,
    lease_expires_at: String,
    on_refresh: CompanionActivityRefresher,
) -> CompanionExportHandle
where
    R: AsyncBufRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin + 'static,
{
    let tier = term_fs.tier();
    let (stop_tx, mut stop_rx) = watch::channel(false);
    let fs_for_task = Arc::clone(&term_fs);
    let task = tokio::spawn(async move {
        let server: Arc<dyn FileServer> = fs_for_task.clone();
        let export_fut = export_file_server(server, reader, writer);
        tokio::pin!(export_fut);
        tokio::select! {
            biased;
            _ = stop_rx.changed() => {}
            _ = fs_for_task.wait_until_revoked_or_idle_expired() => {}
            _ = &mut export_fut => {
                fs_for_task
                    .revoke(CompanionRevocationReason::TransportDisconnected)
                    .await;
            }
        }
    });
    CompanionExportHandle {
        session_id,
        mount_path: COMPANION_TERM_MOUNT_PATH.to_string(),
        tier,
        lease_expires_at,
        term_fs,
        on_refresh,
        stop_tx: Some(stop_tx),
        task: Some(task),
    }
}
