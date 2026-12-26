//! Lease-scoped, revocable reverse export (`/mnt/term/<name>`) for
//! [`super::RemoteAccessService`] (ADR-0028 D12 & ADR-0072 M4).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use alan_ap::{ErrorCode, InProcessTransport};
use alan_kernel::{Access, LiveNamespace, Pid};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use super::{
    LeaseEntry, RemoteAccessService, RemoteLeaseStatus, RemotePeerProvenance,
    RemoteRevocationSignal,
};

/// Mount root prefix for explicit reverse-exported client trees inside a remote lease.
pub const REVERSE_EXPORT_MOUNT_PREFIX: &str = "/mnt/term";

const MAX_EXPORT_NAME_LEN: usize = 64;

/// Explicit access mode requested for a reverse-exported `/mnt/term/<name>` tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReverseExportAccess {
    /// Fail-closed read-only projection (`:ro` / `"read-only"`).
    #[default]
    ReadOnly,
    /// Explicit read-write projection (`:rw` / `"read-write"`).
    ReadWrite,
}

impl ReverseExportAccess {
    /// Parse wire token (`"read-only"` or `"read-write"`).
    pub fn parse_wire_token(token: &str) -> Result<Self, ErrorCode> {
        match token.trim() {
            "read-only" => Ok(Self::ReadOnly),
            "read-write" => Ok(Self::ReadWrite),
            _ => Err(ErrorCode::BadRequest),
        }
    }

    /// Canonical wire token for `alan/ap/1` `export` stream headers.
    pub fn as_wire_token(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::ReadWrite => "read-write",
        }
    }

    /// Convert to kernel [`Access`] enforced by `MountFs` on the remote host.
    pub fn to_kernel_access(self) -> Access {
        match self {
            Self::ReadOnly => Access::ReadOnly,
            Self::ReadWrite => Access::ReadWrite,
        }
    }
}

/// Validate a reverse-export mount segment `<name>` for `/mnt/term/<name>`.
pub fn validate_export_name(raw: &str) -> Result<String, ErrorCode> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_EXPORT_NAME_LEN
        || trimmed == "."
        || trimmed.contains("..")
    {
        return Err(ErrorCode::BadRequest);
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(ErrorCode::BadRequest);
    }
    Ok(trimmed.to_string())
}

/// Internal tracking entry for one active `/mnt/term/<name>` mount on a lease.
pub(crate) struct ActiveReverseExport {
    pub(crate) mount_gen: u64,
    pub(crate) mount_path: String,
    pub(crate) cancel_tx: watch::Sender<bool>,
}

/// Handle returned when a reverse-exported `FileServer` is mounted at `/mnt/term/<name>`
/// inside a remote lease's private namespace.
pub struct ReverseExportMount {
    pub lease_id: String,
    pub name: String,
    pub mount_path: String,
    pub mount_gen: u64,
    pub access: ReverseExportAccess,
    pub revoked: RemoteRevocationSignal,
}

pub(crate) fn clear_lease_reverse_exports(lease: &mut LeaseEntry) {
    let exports = std::mem::take(&mut lease.reverse_exports);
    for (_, entry) in exports {
        let _ = entry.cancel_tx.send_replace(true);
        lease.namespace.unmount(&entry.mount_path);
    }
    let companions = std::mem::take(&mut lease.companion_cancels);
    for (_, cancel_tx) in companions {
        let _ = cancel_tx.send_replace(true);
    }
}

impl RemoteAccessService {
    /// Validate that `peer` owns an active/reattachable `lease_id` and that `name`
    /// is a valid `/mnt/term/<name>` segment before opening the reverse-export `aP` stream.
    pub async fn validate_reverse_export_target(
        &self,
        peer: &RemotePeerProvenance,
        lease_id: &str,
        name: &str,
    ) -> Result<String, ErrorCode> {
        self.expire_due_leases().await;
        let clean_name = validate_export_name(name)?;
        let state = self.state.lock().await;
        let lease = state.leases.get(lease_id).ok_or(ErrorCode::NotFound)?;
        if lease.peer_id != peer.peer_id || !lease.status.is_reattachable() {
            return Err(ErrorCode::NoAccess);
        }
        Ok(clean_name)
    }

    /// Mount a client-served `aP` tree at `/mnt/term/<name>` strictly inside the
    /// verified remote lease's private [`alan_kernel::LiveNamespace`].
    ///
    /// Enforces peer ownership, active/reattachable lease state, safe mount segment
    /// validation, and kernel-level [`Access::ReadOnly`] / [`Access::ReadWrite`].
    pub async fn mount_reverse_export(
        &self,
        peer: &RemotePeerProvenance,
        lease_id: &str,
        name: &str,
        access: ReverseExportAccess,
        transport: InProcessTransport,
    ) -> Result<ReverseExportMount, ErrorCode> {
        self.expire_due_leases().await;
        let clean_name = validate_export_name(name)?;
        let mount_path = format!("{REVERSE_EXPORT_MOUNT_PREFIX}/{clean_name}");

        let mut state = self.state.lock().await;
        let mount_gen = {
            state.next_reverse_export_gen = state.next_reverse_export_gen.saturating_add(1);
            state.next_reverse_export_gen
        };
        let lease = state.leases.get_mut(lease_id).ok_or(ErrorCode::NotFound)?;
        if lease.peer_id != peer.peer_id || !lease.status.is_reattachable() {
            return Err(ErrorCode::NoAccess);
        }

        let (cancel_tx, cancel_rx) = watch::channel(false);
        if let Some(previous) = lease.reverse_exports.insert(
            clean_name.clone(),
            ActiveReverseExport {
                mount_gen,
                mount_path: mount_path.clone(),
                cancel_tx,
            },
        ) {
            let _ = previous.cancel_tx.send_replace(true);
        }

        lease
            .namespace
            .replace_mount(&mount_path, transport, access.to_kernel_access());

        Ok(ReverseExportMount {
            lease_id: lease.lease_id.clone(),
            name: clean_name,
            mount_path,
            mount_gen,
            access,
            revoked: RemoteRevocationSignal::new(cancel_rx),
        })
    }

    /// Unmount a lease-scoped `/mnt/term/<name>` reverse export if its generation matches.
    pub async fn unmount_reverse_export(
        &self,
        lease_id: &str,
        name: &str,
        expected_gen: Option<u64>,
    ) {
        let mut state = self.state.lock().await;
        if let Some(lease) = state.leases.get_mut(lease_id) {
            let should_remove = lease.reverse_exports.get(name).is_some_and(|entry| {
                expected_gen.is_none_or(|expected| entry.mount_gen == expected)
            });
            if should_remove && let Some(entry) = lease.reverse_exports.remove(name) {
                let _ = entry.cancel_tx.send_replace(true);
                lease.namespace.unmount(&entry.mount_path);
            }
        }
    }

    /// Bind an Owner Companion `/mnt/term` stream to an active remote attachment lease.
    ///
    /// Strictly requires `peer.is_owner_companion()` (`PeerRole::OwnerCompanion`) so ordinary
    /// `Standard` peers and `OwnerMobile` peers can never project into `Personal` Root.
    /// Returns a cancellation signal fired immediately on lease detach, expiry, revocation,
    /// or peer revocation.
    pub async fn bind_companion_lease(
        &self,
        peer: &RemotePeerProvenance,
        lease_id: &str,
    ) -> Result<(u64, RemoteRevocationSignal), ErrorCode> {
        if !peer.is_owner_companion() {
            return Err(ErrorCode::NoAccess);
        }
        self.expire_due_leases().await;
        let mut state = self.state.lock().await;
        state.next_reverse_export_gen = state.next_reverse_export_gen.saturating_add(1);
        let bind_id = state.next_reverse_export_gen;
        let lease = state.leases.get_mut(lease_id).ok_or(ErrorCode::NotFound)?;
        if lease.peer_id != peer.peer_id || lease.status != RemoteLeaseStatus::Active {
            return Err(ErrorCode::NoAccess);
        }
        let (cancel_tx, cancel_rx) = watch::channel(false);
        lease.companion_cancels.insert(bind_id, cancel_tx);
        Ok((bind_id, RemoteRevocationSignal::new(cancel_rx)))
    }

    /// Verify that `peer` holds `PeerRole::OwnerCompanion` and owns an actively attached
    /// (`RemoteLeaseStatus::Active`) lease for `lease_id`.
    pub async fn verify_active_companion_lease(
        &self,
        peer: &RemotePeerProvenance,
        lease_id: &str,
    ) -> Result<(), ErrorCode> {
        if !peer.is_owner_companion() {
            return Err(ErrorCode::NoAccess);
        }
        self.expire_due_leases().await;
        let state = self.state.lock().await;
        let lease = state.leases.get(lease_id).ok_or(ErrorCode::NotFound)?;
        if lease.peer_id != peer.peer_id || lease.status != RemoteLeaseStatus::Active {
            return Err(ErrorCode::NoAccess);
        }
        Ok(())
    }

    /// Release a previously bound companion lease cancellation slot.
    pub async fn unbind_companion_lease(&self, lease_id: &str, bind_id: u64) {
        let mut state = self.state.lock().await;
        if let Some(lease) = state.leases.get_mut(lease_id) {
            lease.companion_cancels.remove(&bind_id);
        }
    }

    /// Bind `Personal` Root's PID atomic and [`crate::OwnerCompanionManager`] for authorized
    /// `PeerRole::OwnerCompanion` `/mnt/term` projections over ADR-0072 Iroh QUIC.
    pub fn bind_owner_companion(
        &self,
        root_pid: Arc<AtomicU64>,
        manager: Arc<crate::OwnerCompanionManager>,
    ) {
        *self
            .owner_companion
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some((root_pid, manager));
    }

    /// Resolve the live `Personal` Root PID, its [`LiveNamespace`], and [`crate::OwnerCompanionManager`].
    pub async fn owner_companion_target(
        &self,
    ) -> Result<(Pid, LiveNamespace, Arc<crate::OwnerCompanionManager>), ErrorCode> {
        let (root_pid_atomic, manager) = self
            .owner_companion
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .ok_or(ErrorCode::Unsupported)?;
        let raw_pid = root_pid_atomic.load(Ordering::Acquire);
        if raw_pid == 0 {
            return Err(ErrorCode::Io);
        }
        let pid = Pid::new(raw_pid);
        let ns = self.procfs.live_namespace(pid).await.ok_or(ErrorCode::Io)?;
        Ok((pid, ns, manager))
    }

    /// Immediately revoke any remote Iroh Owner Companion `/mnt/term` projection.
    pub async fn revoke_remote_companions(&self, reason: crate::CompanionRevocationReason) {
        let manager = self
            .owner_companion
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map(|(_, manager)| Arc::clone(manager));
        if let Some(manager) = manager {
            manager.revoke_remote_companions(reason).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_export_name_rejects_dotdot_substrings_and_accepts_safe_names() {
        for rejected in [
            "", ".", "..", "..nnn", "...", "a..b", "foo..", "a/b", "a\0b",
        ] {
            assert_eq!(
                validate_export_name(rejected),
                Err(ErrorCode::BadRequest),
                "expected validate_export_name to reject {rejected:?}"
            );
        }

        for accepted in ["workspace", "repo_1", "proj-2", "v1.2.3", "  clean.name  "] {
            assert_eq!(
                validate_export_name(accepted),
                Ok(accepted.trim().to_string())
            );
        }
    }
}
