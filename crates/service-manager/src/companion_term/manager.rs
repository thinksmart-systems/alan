//! Workstation-Host owner of `Personal` Root's opt-in `/mnt/term` companion projection.
//!
//! Shared by both production transport callers:
//! - local Unix socket attachments (`crates/os-host/src/local/companion_term.rs`), and
//! - ADR-0072 Iroh QUIC attachments (`crates/os-host/src/remote_iroh/companion_term.rs`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use alan_ap::{ErrorCode, FileServer, InProcessTransport};
use alan_kernel::{LiveNamespace, Pid};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::RemoteTransportRevocationHook;

use super::boundary::CompanionTermBoundary;
use super::types::{
    COMPANION_TERM_MOUNT_PATH, CompanionMountSpec, CompanionMountStatus, CompanionRevocationReason,
    CompanionTier, CompanionTransportKind, validate_idle_timeout,
};

struct ActiveCompanionMount {
    mount_gen: u64,
    session_id: String,
    target_pid: Pid,
    target_namespace: LiveNamespace,
    tier: CompanionTier,
    transport: CompanionTransportKind,
    peer_id: Option<String>,
    device_label: String,
    lease_id: Option<String>,
    mounted_at: DateTime<Utc>,
    idle_timeout: Duration,
    deadline_tx: watch::Sender<Instant>,
    expires_at_utc: DateTime<Utc>,
    revoked_flag: Arc<AtomicBool>,
    cancel_tx: watch::Sender<Option<CompanionRevocationReason>>,
    expiry_task: JoinHandle<()>,
}

impl ActiveCompanionMount {
    fn teardown(self, reason: CompanionRevocationReason) {
        self.revoked_flag.store(true, Ordering::Release);
        self.target_namespace.unmount(COMPANION_TERM_MOUNT_PATH);
        let _ = self.cancel_tx.send_replace(Some(reason));
        self.expiry_task.abort();
    }

    fn status(&self) -> CompanionMountStatus {
        CompanionMountStatus {
            mounted: true,
            mount_path: COMPANION_TERM_MOUNT_PATH.to_string(),
            target_pid: Some(self.target_pid.as_u64()),
            session_id: Some(self.session_id.clone()),
            tier: Some(self.tier),
            transport: Some(self.transport),
            peer_id: self.peer_id.clone(),
            device_label: Some(self.device_label.clone()),
            lease_id: self.lease_id.clone(),
            lease_expires_at: Some(self.expires_at_utc.to_rfc3339()),
            idle_timeout_ms: Some(u64::try_from(self.idle_timeout.as_millis()).unwrap_or(u64::MAX)),
            mounted_at: Some(self.mounted_at.to_rfc3339()),
            last_revocation_reason: None,
        }
    }
}

#[derive(Default)]
struct ManagerState {
    next_gen: u64,
    active: Option<ActiveCompanionMount>,
    last_revocation_reason: Option<String>,
}

/// Handle returned to the transport task that installed an active `/mnt/term` companion mount.
pub struct ActiveCompanionMountHandle {
    pub mount_gen: u64,
    pub session_id: String,
    pub tier: CompanionTier,
    pub lease_expires_at: String,
    pub status: CompanionMountStatus,
    cancel_rx: watch::Receiver<Option<CompanionRevocationReason>>,
}

impl ActiveCompanionMountHandle {
    /// Resolves immediately when this companion mount is revoked, superseded, or idle-expired.
    pub async fn cancelled(&mut self) -> CompanionRevocationReason {
        if let Some(reason) = self.cancel_rx.borrow().clone() {
            return reason;
        }
        while self.cancel_rx.changed().await.is_ok() {
            if let Some(reason) = self.cancel_rx.borrow().clone() {
                return reason;
            }
        }
        CompanionRevocationReason::TransportDisconnected
    }
}

/// Service-Manager-owned controller managing `Personal` Root's exclusive `/mnt/term` companion
/// projection and enforcing immediate revocation + idle timeout expiry.
#[derive(Default)]
pub struct OwnerCompanionManager {
    state: Mutex<ManagerState>,
}

impl OwnerCompanionManager {
    /// Create an empty Owner Companion manager (Mode B default: `/mnt/term` unmounted).
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Mount an authorized Owner Companion reverse `FileServer` exclusively at `/mnt/term`
    /// inside `Personal` Root's [`LiveNamespace`].
    ///
    /// Atomically revokes any prior companion mount, installs [`CompanionTermBoundary`] with
    /// tier-appropriate kernel access (`ReadOnly` for Tier 1, `ReadWrite` for Tier 2), and
    /// arms the server-side idle-timeout reaper.
    pub async fn mount_companion(
        self: &Arc<Self>,
        root_pid: Pid,
        root_namespace: LiveNamespace,
        spec: CompanionMountSpec,
        inner_server: Arc<dyn FileServer>,
    ) -> Result<ActiveCompanionMountHandle, ErrorCode> {
        let idle_timeout = validate_idle_timeout(spec.idle_timeout)?;
        let now_instant = Instant::now();
        let mounted_at = Utc::now();
        let deadline_instant = now_instant + idle_timeout;
        let expires_at_utc =
            mounted_at + chrono::Duration::from_std(idle_timeout).unwrap_or_default();

        let revoked_flag = Arc::new(AtomicBool::new(false));
        let (deadline_tx, deadline_rx) = watch::channel(deadline_instant);
        let (cancel_tx, cancel_rx) = watch::channel(None);

        let boundary = Arc::new(CompanionTermBoundary::new(
            inner_server,
            spec.tier,
            Arc::clone(&revoked_flag),
            deadline_rx,
            cancel_tx.clone(),
        ));
        let transport = InProcessTransport::new(boundary);

        let mut guard = self.state.lock().await;
        if let Some(previous) = guard.active.take() {
            previous.teardown(CompanionRevocationReason::ReplacedByNewMount);
        }

        guard.next_gen = guard.next_gen.saturating_add(1);
        let mount_gen = guard.next_gen;
        let session_id = format!("companion-{mount_gen}");
        let device_label = if spec.device_label.trim().is_empty() {
            "owner-companion".to_string()
        } else {
            spec.device_label.trim().to_string()
        };

        root_namespace.replace_mount(
            COMPANION_TERM_MOUNT_PATH,
            transport,
            spec.tier.to_kernel_access(),
        );

        let manager = Arc::clone(self);
        let mut reaper_rx = deadline_tx.subscribe();
        let expiry_task = tokio::spawn(async move {
            loop {
                let target = *reaper_rx.borrow_and_update();
                if Instant::now() >= target {
                    manager
                        .unmount_if_gen(mount_gen, CompanionRevocationReason::IdleTimeout)
                        .await;
                    break;
                }
                tokio::select! {
                    biased;
                    changed = reaper_rx.changed() => {
                        if changed.is_err() {
                            break;
                        }
                    }
                    () = tokio::time::sleep_until(target) => {
                        let latest = *reaper_rx.borrow();
                        if Instant::now() >= latest {
                            manager
                                .unmount_if_gen(mount_gen, CompanionRevocationReason::IdleTimeout)
                                .await;
                            break;
                        }
                    }
                }
            }
        });

        let active = ActiveCompanionMount {
            mount_gen,
            session_id: session_id.clone(),
            target_pid: root_pid,
            target_namespace: root_namespace,
            tier: spec.tier,
            transport: spec.transport,
            peer_id: spec.peer_id,
            device_label,
            lease_id: spec.lease_id,
            mounted_at,
            idle_timeout,
            deadline_tx,
            expires_at_utc,
            revoked_flag,
            cancel_tx,
            expiry_task,
        };
        let status = active.status();
        guard.active = Some(active);

        Ok(ActiveCompanionMountHandle {
            mount_gen,
            session_id,
            tier: spec.tier,
            lease_expires_at: expires_at_utc.to_rfc3339(),
            status,
            cancel_rx,
        })
    }

    /// Unmount `/mnt/term` and invalidate all open fids if the active generation matches `mount_gen`.
    pub async fn unmount_if_gen(&self, mount_gen: u64, reason: CompanionRevocationReason) -> bool {
        let mut guard = self.state.lock().await;
        let matches = guard
            .active
            .as_ref()
            .is_some_and(|entry| entry.mount_gen == mount_gen);
        if matches && let Some(entry) = guard.active.take() {
            guard.last_revocation_reason = Some(reason.to_string());
            entry.teardown(reason);
            return true;
        }
        false
    }

    /// Immediately revoke and unmount any active `/mnt/term` companion projection.
    pub async fn revoke_active(&self, reason: CompanionRevocationReason) -> bool {
        let mut guard = self.state.lock().await;
        if let Some(entry) = guard.active.take() {
            guard.last_revocation_reason = Some(reason.to_string());
            entry.teardown(reason);
            return true;
        }
        false
    }

    /// Revoke active `/mnt/term` if it belongs to `peer_id`.
    pub async fn revoke_for_peer(&self, peer_id: &str, reason: CompanionRevocationReason) -> bool {
        let mut guard = self.state.lock().await;
        let matches = guard
            .active
            .as_ref()
            .is_some_and(|entry| entry.peer_id.as_deref() == Some(peer_id));
        if matches && let Some(entry) = guard.active.take() {
            guard.last_revocation_reason = Some(reason.to_string());
            entry.teardown(reason);
            return true;
        }
        false
    }

    /// Revoke active `/mnt/term` if it is carried over ADR-0072 Iroh QUIC.
    pub async fn revoke_remote_companions(&self, reason: CompanionRevocationReason) -> bool {
        let mut guard = self.state.lock().await;
        let matches = guard
            .active
            .as_ref()
            .is_some_and(|entry| entry.transport == CompanionTransportKind::IrohQuic);
        if matches && let Some(entry) = guard.active.take() {
            guard.last_revocation_reason = Some(reason.to_string());
            entry.teardown(reason);
            return true;
        }
        false
    }

    /// Extend the active `/mnt/term` sliding idle-timeout deadline on authenticated human
    /// presence activity from the owning companion client.
    ///
    /// Fails closed if no matching active mount exists, if the caller transport/peer does not
    /// match the active owner, or if the mount has already been revoked or idle-expired.
    pub async fn refresh_activity(
        &self,
        session_id: &str,
        expected_transport: CompanionTransportKind,
        expected_peer_id: Option<&str>,
    ) -> Result<CompanionMountStatus, ErrorCode> {
        let mut guard = self.state.lock().await;
        let Some(entry) = guard.active.as_mut() else {
            return Err(ErrorCode::NotFound);
        };
        if entry.session_id != session_id
            || entry.transport != expected_transport
            || entry.peer_id.as_deref() != expected_peer_id
        {
            return Err(ErrorCode::NoAccess);
        }
        let now_instant = Instant::now();
        if entry.revoked_flag.load(Ordering::Acquire) || now_instant >= *entry.deadline_tx.borrow()
        {
            if let Some(expired) = guard.active.take() {
                guard.last_revocation_reason =
                    Some(CompanionRevocationReason::IdleTimeout.to_string());
                expired.teardown(CompanionRevocationReason::IdleTimeout);
            }
            return Err(ErrorCode::NoAccess);
        }
        let next_deadline = now_instant + entry.idle_timeout;
        let next_utc =
            Utc::now() + chrono::Duration::from_std(entry.idle_timeout).unwrap_or_default();
        entry.deadline_tx.send_replace(next_deadline);
        entry.expires_at_utc = next_utc;
        Ok(entry.status())
    }

    /// Return current observable status of `Personal` Root's `/mnt/term` companion mount.
    pub async fn status(&self) -> CompanionMountStatus {
        let guard = self.state.lock().await;
        match &guard.active {
            Some(entry) => entry.status(),
            None => CompanionMountStatus {
                mounted: false,
                mount_path: COMPANION_TERM_MOUNT_PATH.to_string(),
                last_revocation_reason: guard.last_revocation_reason.clone(),
                ..CompanionMountStatus::default()
            },
        }
    }
}

#[async_trait]
impl RemoteTransportRevocationHook for OwnerCompanionManager {
    async fn on_peer_revoked(&self, peer_id: &str) -> Result<(), ErrorCode> {
        self.revoke_for_peer(peer_id, CompanionRevocationReason::PeerRevoked)
            .await;
        Ok(())
    }
}
