//! Pure-Rust Iroh QUIC byte transport, zero-account mutual Ed25519 pairing,
//! and macOS Remote Reachability sleep-prevention adapter for Alan OS Host.
//!
//! This module implements ADR-0028 D11 and ADR-0072 M2 while keeping
//! `alan-kernel` and `alan-ap` completely free of `iroh` dependencies.

pub(crate) mod client;
pub mod companion_term;
pub(crate) mod dial;
pub mod pairing;
pub mod reverse_export;
pub mod sleep_guard;
pub mod store;
pub mod transport;
pub mod wake;
mod wake_register;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, ensure};
use iroh::endpoint::{Connection, VarInt};
use iroh::{RelayMode, RelayUrl};
use tokio::io::{AsyncBufReadExt, AsyncReadExt};

pub(super) const QUIC_CLOSE_REVOKED: u32 = 410;

/// Active connections registry shared between the Iroh accept loop, revocation hook, and stop path.
#[derive(Clone, Default)]
pub(super) struct ActiveConnections {
    by_peer: Arc<Mutex<HashMap<String, Vec<Connection>>>>,
}

impl ActiveConnections {
    pub(super) fn register(&self, peer_id: &str, conn: Connection) {
        let mut guard = self
            .by_peer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.entry(peer_id.to_string()).or_default().push(conn);
    }

    pub(super) fn unregister(&self, peer_id: &str, stable_id: usize) {
        let mut guard = self
            .by_peer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(list) = guard.get_mut(peer_id) {
            list.retain(|conn| conn.stable_id() != stable_id);
            if list.is_empty() {
                guard.remove(peer_id);
            }
        }
    }

    pub(super) fn close_peer(&self, peer_id: &str, reason: &[u8]) {
        let conns = {
            let mut guard = self
                .by_peer
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.remove(peer_id).unwrap_or_default()
        };
        for conn in conns {
            conn.close(VarInt::from_u32(QUIC_CLOSE_REVOKED), reason);
        }
    }

    pub(super) fn close_all(&self, reason: &[u8]) {
        let all: Vec<Connection> = {
            let mut guard = self
                .by_peer
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.drain().flat_map(|(_, conns)| conns).collect()
        };
        for conn in all {
            conn.close(VarInt::from_u32(0), reason);
        }
    }

    pub(super) fn connected_peer_ids(&self) -> Vec<String> {
        let guard = self
            .by_peer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.keys().cloned().collect()
    }
}

#[derive(Clone, Default)]
pub(super) struct RevocationListenerList(Arc<Mutex<Vec<Arc<dyn RemoteTransportRevocationHook>>>>);

impl RevocationListenerList {
    pub(super) fn push(&self, listener: Arc<dyn RemoteTransportRevocationHook>) {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(listener);
    }

    pub(super) async fn notify(&self, peer_id: &str) -> Result<(), alan_ap::ErrorCode> {
        let listeners = self.0.lock().unwrap_or_else(|p| p.into_inner()).clone();
        for listener in listeners {
            listener.on_peer_revoked(peer_id).await?;
        }
        Ok(())
    }
}

const MAX_STREAM_HEADER_BYTES: usize = 512;

pub(super) async fn read_stream_header<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
) -> Result<String> {
    let mut line = String::new();
    let mut limited = reader.take(MAX_STREAM_HEADER_BYTES as u64);
    let read = limited
        .read_line(&mut line)
        .await
        .context("read stream header line")?;
    ensure!(read > 0, "remote stream closed before header");
    ensure!(line.ends_with('\n'), "stream header exceeded max length");
    Ok(line.trim().to_string())
}

/// Installed reverse-mount state returned by the `install` step of [`serve_imported_mount`].
pub(crate) struct InstalledImportedMount<T, F> {
    pub(crate) ack_bytes: Vec<u8>,
    pub(crate) teardown_state: T,
    pub(crate) revoked: F,
}

/// Stream writer abstraction for [`serve_imported_mount`] so QUIC streams can call
/// `SendStream::finish()` on install failure while Unix streams simply flush.
pub(crate) trait ImportedMountWriter:
    tokio::io::AsyncWrite + Send + Unpin + 'static
{
    fn finish_after_error(&mut self) {}
}

impl ImportedMountWriter for iroh::endpoint::SendStream {
    fn finish_after_error(&mut self) {
        let _ = self.finish();
    }
}

impl ImportedMountWriter for tokio::net::unix::OwnedWriteHalf {}

/// Serve an imported reverse `aP` mount across its writer-locked installation,
/// acknowledgement handshake, revocation/disconnect select, and teardown.
///
/// Holding [`alan_ap::ImportedFileServer::lock_writer`] across `install` and the
/// acknowledgement write guarantees no `aP` request frame can race ahead of the
/// stream acknowledgement header.
pub(crate) async fn serve_imported_mount<R, W, T, Revoke, InstallFut, RevokeFut, TeardownFut>(
    reader: R,
    writer: W,
    install: impl FnOnce(Arc<dyn alan_ap::FileServer>) -> InstallFut,
    teardown: impl FnOnce(T, Option<Revoke>) -> TeardownFut,
) -> Result<()>
where
    R: tokio::io::AsyncBufRead + Send + Unpin + 'static,
    W: ImportedMountWriter,
    InstallFut: std::future::Future<
            Output = std::result::Result<InstalledImportedMount<T, RevokeFut>, Vec<u8>>,
        >,
    RevokeFut: std::future::Future<Output = Revoke>,
    TeardownFut: std::future::Future<Output = ()>,
{
    use tokio::io::AsyncWriteExt;

    let imported = Arc::new(alan_ap::ImportedFileServer::new(reader, writer));
    let mut writer_guard = imported.lock_writer().await;
    let installed = match install(Arc::clone(&imported) as Arc<dyn alan_ap::FileServer>).await {
        Ok(installed) => installed,
        Err(err_bytes) => {
            if let Some(writer) = writer_guard.as_mut() {
                let _ = writer.write_all(&err_bytes).await;
                let _ = writer.flush().await;
                writer.finish_after_error();
            }
            drop(writer_guard);
            imported.close().await;
            return Ok(());
        }
    };

    let ack_result = match writer_guard.as_mut() {
        Some(writer) => match writer.write_all(&installed.ack_bytes).await {
            Ok(()) => writer.flush().await.map_err(anyhow::Error::from),
            Err(error) => Err(error.into()),
        },
        None => Err(anyhow::anyhow!(
            "imported mount writer closed before acknowledgement"
        )),
    };
    drop(writer_guard);
    if let Err(error) = ack_result {
        imported.close().await;
        teardown(installed.teardown_state, None).await;
        return Err(error);
    }

    let reason = tokio::select! {
        biased;
        reason = installed.revoked => Some(reason),
        () = imported.closed() => None,
    };

    imported.close().await;
    teardown(installed.teardown_state, reason).await;
    Ok(())
}

/// ALPN for raw `aP` remote attachment streams over Iroh QUIC.
pub const ALPN_AP_V1: &[u8] = b"alan/ap/1";

/// ALPN for short-lived single-use zero-account mutual Ed25519 pairing.
pub const ALPN_PAIR_V1: &[u8] = b"alan/pair/1";

/// Prefix for human-pasteable and QR-encoded pairing tokens.
pub const PAIR_TOKEN_PREFIX: &str = "alan-pair-v1:";

/// Default pairing token TTL (5 minutes).
pub const DEFAULT_PAIR_TTL_SECS: u64 = 300;

/// Relay configuration for an Iroh endpoint.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum IrohRelayConfig {
    /// Use Iroh's public default relay map (zero-config bring-up).
    #[default]
    Default,
    /// Use explicit self-hosted stateless `iroh-relay` URLs (ciphertext-only forwarding).
    Custom(Vec<String>),
    /// Disable relays completely (deterministic loopback/LAN tests).
    Disabled,
}

impl IrohRelayConfig {
    /// Build an `IrohRelayConfig` from optional user-supplied relay URLs.
    pub fn from_urls(urls: Vec<String>) -> Self {
        let filtered: Vec<String> = urls
            .into_iter()
            .map(|u| u.trim().to_string())
            .filter(|u| !u.is_empty())
            .collect();
        if filtered.is_empty() {
            Self::Default
        } else {
            Self::Custom(filtered)
        }
    }

    /// Convert into an `iroh::RelayMode`, validating any custom URLs.
    pub fn to_relay_mode(&self) -> Result<RelayMode> {
        match self {
            Self::Default => Ok(RelayMode::Default),
            Self::Disabled => Ok(RelayMode::Disabled),
            Self::Custom(urls) => {
                anyhow::ensure!(
                    !urls.is_empty(),
                    "custom iroh-relay configuration requires at least one URL"
                );
                let mut parsed = Vec::with_capacity(urls.len());
                for raw in urls {
                    let url: RelayUrl = raw
                        .parse()
                        .with_context(|| format!("invalid iroh-relay URL `{raw}`"))?;
                    parsed.push(url);
                }
                Ok(RelayMode::custom(parsed))
            }
        }
    }
}

/// Runtime configuration for starting an `IrohRemoteServer`.
#[derive(Clone, Debug)]
pub struct IrohTransportConfig {
    /// Relay configuration (public default, self-hosted URLs, or disabled for tests).
    pub relay: IrohRelayConfig,
    /// Optional human-readable label advertised during pairing (defaults to hostname).
    pub host_label: String,
    /// Whether to acquire a macOS AC power sleep-prevention assertion while serving.
    pub prevent_idle_sleep_on_ac: bool,
}

impl Default for IrohTransportConfig {
    fn default() -> Self {
        Self {
            relay: IrohRelayConfig::Default,
            host_label: default_device_label(),
            prevent_idle_sleep_on_ac: true,
        }
    }
}

/// Best-effort local machine label for pairing metadata.
///
/// Resolution order: `ALAN_DEVICE_LABEL` override -> OS hostname (`gethostname(2)`) ->
/// `HOSTNAME` env -> OS-specific fallback (`alan-mac` / `alan-linux` / `alan-host`).
pub fn default_device_label() -> String {
    resolve_device_label(
        std::env::var("ALAN_DEVICE_LABEL").ok().as_deref(),
        os_hostname().as_deref(),
        std::env::var("HOSTNAME").ok().as_deref(),
        platform_fallback_device_label(),
    )
}

fn resolve_device_label(
    env_override: Option<&str>,
    os_host: Option<&str>,
    env_host: Option<&str>,
    platform_fallback: &str,
) -> String {
    if let Some(label) = env_override.and_then(sanitize_explicit_device_label) {
        return label;
    }
    if let Some(label) = os_host.and_then(sanitize_hostname_label) {
        return label;
    }
    if let Some(label) = env_host.and_then(sanitize_hostname_label) {
        return label;
    }
    platform_fallback.to_string()
}

fn sanitize_explicit_device_label(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(64)
        .collect();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn sanitize_hostname_label(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let short = trimmed.split('.').next().unwrap_or(trimmed);
    let cleaned = sanitize_explicit_device_label(short)?;
    if cleaned.eq_ignore_ascii_case("localhost") {
        return None;
    }
    Some(cleaned)
}

#[cfg(unix)]
#[allow(
    unsafe_code,
    reason = "POSIX gethostname query for default device label"
)]
fn os_hostname() -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: `buf` is a valid writable stack buffer of length `buf.len()`.
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast::<libc::c_char>(), buf.len()) };
    if rc != 0 {
        return None;
    }
    let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    std::str::from_utf8(&buf[..len]).ok().map(str::to_string)
}

#[cfg(not(unix))]
fn os_hostname() -> Option<String> {
    std::env::var("COMPUTERNAME").ok()
}

fn platform_fallback_device_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "alan-mac"
    } else if cfg!(target_os = "linux") {
        "alan-linux"
    } else {
        "alan-host"
    }
}

pub use dial::DEFAULT_REMOTE_CONNECT_TIMEOUT;

pub use alan_service_manager::{
    COMPANION_TERM_MOUNT_PATH, CompanionExportHandle, CompanionMountRequest, CompanionMountStatus,
    CompanionRevocationReason, CompanionSelectionSnapshot, CompanionTccPermissions,
    CompanionTermConfig, CompanionTermFs, CompanionTermStatus, CompanionTier,
    CompanionTransportKind, DEFAULT_COMPANION_IDLE_TIMEOUT, REVERSE_EXPORT_MOUNT_PREFIX,
    RemoteAccessService, RemoteBootstrapRequest, RemoteHandoffReceipt, RemoteLeaseMetadata,
    RemoteLeaseStatus, RemoteNamespaceAttachment, RemotePeerProvenance, RemoteRevocationSignal,
    RemoteTransportRevocationHook, ReverseExportAccess, ReverseExportMount, RevocationReport,
    validate_export_name,
};
pub use pairing::{
    MobilePairingCredentials, PairRequest, PairResponse, PairingToken, PendingPairingRegistry,
};
pub use reverse_export::ReverseExportHandle;
pub use sleep_guard::{SleepAssertionGuard, SleepAssertionStatus};
pub use store::{PairedPeerRecord, PeerRole, RemoteHostConfig, RemoteHostStore};
pub use transport::{
    IrohRemoteClient, IrohRemoteServer, RemoteAttachedNamespace, RemoteHostOffline,
};
pub use wake::{
    ApnsEnvironment, DEFAULT_WAKE_BRIDGE_URL, DEFAULT_WAKE_DEBOUNCE_SECS,
    DEFAULT_WAKE_OBSERVER_POLL, HostWakeDispatcher, WAKE_GENERIC_TITLE, WakeBridgePayload,
    WakeDispatchConfig, WakeDispatchOutcome, WakeSignal, WakeTriggerKind, spawn_host_wake_observer,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_device_label_prefers_explicit_then_os_hostname_then_env_then_platform() {
        assert_eq!(
            resolve_device_label(
                Some("  custom-lab\n"),
                Some("officelab.local"),
                Some("env-host"),
                "alan-linux",
            ),
            "custom-lab"
        );
        assert_eq!(
            resolve_device_label(
                None,
                Some("officelab.local"),
                Some("env-host"),
                "alan-linux"
            ),
            "officelab"
        );
        assert_eq!(
            resolve_device_label(None, Some("localhost"), Some("devbox.corp"), "alan-linux"),
            "devbox"
        );
        assert_eq!(
            resolve_device_label(None, None, None, "alan-linux"),
            "alan-linux"
        );
        assert_eq!(
            resolve_device_label(
                None,
                Some("   "),
                Some("localhost.localdomain"),
                "alan-host"
            ),
            "alan-host"
        );
    }

    #[test]
    fn default_device_label_uses_os_hostname_or_platform_fallback() {
        let label = default_device_label();
        assert!(!label.is_empty());
        assert!(!label.chars().any(char::is_control));

        #[cfg(target_os = "linux")]
        assert_eq!(platform_fallback_device_label(), "alan-linux");
        #[cfg(target_os = "macos")]
        assert_eq!(platform_fallback_device_label(), "alan-mac");
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        assert_eq!(platform_fallback_device_label(), "alan-host");
    }
}
