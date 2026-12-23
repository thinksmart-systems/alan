//! Pure-Rust Iroh QUIC byte transport, zero-account mutual Ed25519 pairing,
//! and macOS Remote Reachability sleep-prevention adapter for Alan OS Host.
//!
//! This module implements ADR-0028 D11 and ADR-0072 M2 while keeping
//! `alan-kernel` and `alan-ap` completely free of `iroh` dependencies.

pub mod pairing;
pub mod reverse_export;
pub mod sleep_guard;
pub mod store;
pub mod transport;
pub mod wake;

use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, ensure};
use iroh::{RelayMode, RelayUrl};
use tokio::io::{AsyncBufReadExt, AsyncReadExt};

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
pub fn default_device_label() -> String {
    if let Ok(name) = std::env::var("ALAN_DEVICE_LABEL") {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Ok(name) = std::env::var("HOSTNAME") {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "alan-mac".to_string()
}

pub use alan_service_manager::{
    REVERSE_EXPORT_MOUNT_PREFIX, RemoteAccessService, RemoteBootstrapRequest, RemoteHandoffReceipt,
    RemoteLeaseMetadata, RemoteLeaseStatus, RemoteNamespaceAttachment, RemotePeerProvenance,
    RemoteRevocationSignal, RemoteTransportRevocationHook, ReverseExportAccess, ReverseExportMount,
    RevocationReport, validate_export_name,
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
