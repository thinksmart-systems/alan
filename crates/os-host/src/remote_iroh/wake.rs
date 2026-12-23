//! Host-side content-free APNs wake dispatch for blocking Yields and ADR-0070 Proposals.
//!
//! Sends only opaque handles (`peer_id`, `request_id`, `kind`) and per-pair wake
//! credentials (`apns_token`, `wake_secret`) to the stateless APNs wake bridge.
//! Never transmits prompts, diffs, repository paths, or conversation plaintext.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use super::store::{RemoteHostConfig, RemoteHostStore, validate_wake_bridge_url};

/// Fixed generic content-free push alert title delivered by the APNs wake bridge.
pub const WAKE_GENERIC_TITLE: &str = "Action needed in Alan";

/// Default stateless APNs wake bridge endpoint.
pub const DEFAULT_WAKE_BRIDGE_URL: &str = "https://wake.alan.thinksmart.systems/v1/wake";

/// Default debounce window (seconds) for repeated alerts on the same Yield/Proposal.
pub const DEFAULT_WAKE_DEBOUNCE_SECS: u64 = 30;

const DEFAULT_PEER_COOLDOWN_SECS: u64 = 3;
const DEFAULT_WAKE_REQUEST_TIMEOUT_SECS: u64 = 10;
const MAX_OPAQUE_ID_LEN: usize = 128;

/// Category of host event that triggered a content-free mobile wake signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeTriggerKind {
    /// A blocking Yield (approval, Host Mount grant, or structured question).
    Yield,
    /// An ADR-0070 proactive Proposal awaiting human review.
    Proposal,
}

/// Target APNs environment forwarded to the stateless wake bridge.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApnsEnvironment {
    /// Apple production APNs (`api.push.apple.com`).
    #[default]
    Production,
    /// Apple sandbox APNs (`api.sandbox.push.apple.com`).
    Sandbox,
}

/// Content-free wake trigger emitted by the host on blocking Yields or Proposals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WakeSignal {
    /// Event category (`yield` or `proposal`).
    pub kind: WakeTriggerKind,
    /// Opaque Yield `request_id` or Proposal ID (strict ASCII identifier characters only).
    pub request_id: String,
}

impl WakeSignal {
    /// Construct a wake signal for a blocking Yield.
    pub fn blocking_yield(request_id: impl Into<String>) -> Result<Self> {
        let request_id = request_id.into();
        validate_opaque_id(&request_id)?;
        Ok(Self {
            kind: WakeTriggerKind::Yield,
            request_id,
        })
    }

    /// Construct a wake signal for an ADR-0070 Proposal.
    pub fn proposal(proposal_id: impl Into<String>) -> Result<Self> {
        let request_id = proposal_id.into();
        validate_opaque_id(&request_id)?;
        Ok(Self {
            kind: WakeTriggerKind::Proposal,
            request_id,
        })
    }
}

/// Validate that a `request_id` is a bounded, opaque identifier with no paths, spaces, or text.
pub fn validate_opaque_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty() && id.len() <= MAX_OPAQUE_ID_LEN,
        "wake request_id must be 1..={MAX_OPAQUE_ID_LEN} bytes"
    );
    ensure!(
        id.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':')),
        "wake request_id must be an opaque identifier ([A-Za-z0-9._:-] only; no paths or plaintext)"
    );
    Ok(())
}

/// Strict content-free JSON body posted from the host to the stateless APNs wake bridge.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WakeBridgePayload {
    /// Hex-encoded APNs device token for the paired `owner_mobile` iPhone.
    pub apns_token: String,
    /// Opaque host Ed25519 `NodeId` (`iroh::EndpointId`) so `alan-ios` knows which Mac to reconnect to.
    pub peer_id: String,
    /// Opaque Yield `request_id` or Proposal ID for deep-linking inside `alan-ios`.
    pub request_id: String,
    /// Trigger category (`yield` or `proposal`).
    pub kind: WakeTriggerKind,
    /// Optional APNs environment override (`production` or `sandbox`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apns_environment: Option<ApnsEnvironment>,
}

impl std::fmt::Debug for WakeBridgePayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WakeBridgePayload")
            .field("apns_token", &"[REDACTED]")
            .field("peer_id", &self.peer_id)
            .field("request_id", &self.request_id)
            .field("kind", &self.kind)
            .field("apns_environment", &self.apns_environment)
            .finish()
    }
}

/// Runtime configuration for host-side content-free APNs wake dispatch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WakeDispatchConfig {
    /// Explicit opt-in toggle; when `false`, no wake signals are sent.
    pub enabled: bool,
    /// Default stateless wake bridge URL used when a paired mobile record has no override.
    pub default_bridge_url: String,
    /// Minimum interval between repeated wakes for the same `(mobile_peer_id, kind, request_id)`.
    pub debounce_window: Duration,
    /// Minimum interval between distinct wakes sent to the same mobile device.
    pub peer_cooldown: Duration,
    /// HTTP timeout for posting to the stateless wake bridge.
    pub request_timeout: Duration,
    /// Optional APNs environment override.
    pub apns_environment: Option<ApnsEnvironment>,
}

impl Default for WakeDispatchConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            default_bridge_url: DEFAULT_WAKE_BRIDGE_URL.to_string(),
            debounce_window: Duration::from_secs(DEFAULT_WAKE_DEBOUNCE_SECS),
            peer_cooldown: Duration::from_secs(DEFAULT_PEER_COOLDOWN_SECS),
            request_timeout: Duration::from_secs(DEFAULT_WAKE_REQUEST_TIMEOUT_SECS),
            apns_environment: None,
        }
    }
}

impl WakeDispatchConfig {
    /// Build a `WakeDispatchConfig` from persisted `RemoteHostConfig` preferences.
    pub fn from_host_config(cfg: &RemoteHostConfig) -> Self {
        Self {
            enabled: cfg.wake_notifications_enabled,
            default_bridge_url: cfg
                .wake_bridge_url
                .clone()
                .unwrap_or_else(|| DEFAULT_WAKE_BRIDGE_URL.to_string()),
            debounce_window: Duration::from_secs(cfg.wake_debounce_secs),
            ..Self::default()
        }
    }
}

/// Observable summary returned by `HostWakeDispatcher::dispatch`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WakeDispatchOutcome {
    /// Number of eligible `owner_mobile` peers inspected.
    pub attempted: usize,
    /// Number of wake signals delivered to the stateless wake bridge.
    pub sent: usize,
    /// Number of wake signals suppressed by per-request debounce or per-peer cooldown.
    pub debounced: usize,
    /// Number of wake signals whose HTTP delivery failed (degrades gracefully).
    pub failed: usize,
    /// True when wake dispatch is opted out (`config.enabled == false`).
    pub skipped_disabled: bool,
}

/// Transport abstraction for delivering content-free wake requests to the stateless bridge.
#[async_trait]
pub trait WakeTransport: Send + Sync {
    /// Post a content-free wake payload authenticated by `Authorization: Bearer <wake_secret>`.
    async fn send_wake(
        &self,
        bridge_url: &str,
        wake_secret: &str,
        payload: &WakeBridgePayload,
    ) -> Result<()>;
}

/// Production HTTPS transport posting content-free wake signals to the stateless wake bridge.
#[derive(Clone, Debug)]
pub struct HttpWakeTransport {
    client: reqwest::Client,
}

impl HttpWakeTransport {
    /// Create a new `HttpWakeTransport` with an explicit request timeout.
    pub fn new(timeout: Duration) -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .context("build HTTP client for APNs wake bridge")?;
        Ok(Self { client })
    }
}

#[async_trait]
impl WakeTransport for HttpWakeTransport {
    async fn send_wake(
        &self,
        bridge_url: &str,
        wake_secret: &str,
        payload: &WakeBridgePayload,
    ) -> Result<()> {
        validate_wake_bridge_url(bridge_url)?;
        let response = self
            .client
            .post(bridge_url)
            .bearer_auth(wake_secret)
            .json(payload)
            .send()
            .await
            .context("send request to APNs wake bridge")?;
        let status = response.status();
        if !status.is_success() {
            anyhow::bail!(
                "APNs wake bridge rejected request with HTTP {}",
                status.as_u16()
            );
        }
        Ok(())
    }
}

#[derive(Default)]
struct DebounceState {
    by_request: HashMap<(String, WakeTriggerKind, String), Instant>,
    by_peer: HashMap<String, Instant>,
}

/// Host-side dispatcher that sends content-free wake signals to paired `owner_mobile` peers.
pub struct HostWakeDispatcher {
    host_node_id: String,
    store: RemoteHostStore,
    config: WakeDispatchConfig,
    transport: Arc<dyn WakeTransport>,
    debounce: Mutex<DebounceState>,
}

impl HostWakeDispatcher {
    /// Create a dispatcher backed by `HttpWakeTransport`.
    pub fn new(
        host_node_id: String,
        store: RemoteHostStore,
        config: WakeDispatchConfig,
    ) -> Result<Self> {
        let transport = Arc::new(HttpWakeTransport::new(config.request_timeout)?);
        Ok(Self::with_transport(host_node_id, store, config, transport))
    }

    /// Create a dispatcher with an explicit `WakeTransport` (for tests or custom adapters).
    pub fn with_transport(
        host_node_id: String,
        store: RemoteHostStore,
        config: WakeDispatchConfig,
        transport: Arc<dyn WakeTransport>,
    ) -> Self {
        Self {
            host_node_id,
            store,
            config,
            transport,
            debounce: Mutex::new(DebounceState::default()),
        }
    }

    /// Dispatch a content-free wake signal for a blocking Yield.
    pub async fn dispatch_blocking_yield(&self, request_id: &str) -> Result<WakeDispatchOutcome> {
        let signal = WakeSignal::blocking_yield(request_id)?;
        self.dispatch(&signal).await
    }

    /// Dispatch a content-free wake signal for an ADR-0070 Proposal.
    pub async fn dispatch_proposal(&self, proposal_id: &str) -> Result<WakeDispatchOutcome> {
        let signal = WakeSignal::proposal(proposal_id)?;
        self.dispatch(&signal).await
    }

    /// Dispatch a content-free wake signal to all eligible `owner_mobile` peers,
    /// respecting the opt-in toggle and per-request/per-peer debouncing.
    pub async fn dispatch(&self, signal: &WakeSignal) -> Result<WakeDispatchOutcome> {
        self.dispatch_at(signal, Instant::now()).await
    }

    /// Deterministic dispatch entry point accepting an explicit monotonic timestamp (used by tests).
    pub async fn dispatch_at(
        &self,
        signal: &WakeSignal,
        now: Instant,
    ) -> Result<WakeDispatchOutcome> {
        if !self.config.enabled {
            return Ok(WakeDispatchOutcome {
                skipped_disabled: true,
                ..Default::default()
            });
        }
        validate_opaque_id(&signal.request_id)?;

        let mobile_peers = self.store.owner_mobile_wake_peers()?;
        let mut outcome = WakeDispatchOutcome::default();

        for peer in mobile_peers {
            let (Some(apns_token), Some(wake_secret)) = (peer.apns_token, peer.wake_secret) else {
                continue;
            };
            outcome.attempted += 1;

            if self.is_debounced(&peer.peer_id, signal.kind, &signal.request_id, now) {
                outcome.debounced += 1;
                continue;
            }

            let bridge_url = peer
                .wake_bridge_url
                .as_deref()
                .unwrap_or(&self.config.default_bridge_url);
            if let Err(error) = validate_wake_bridge_url(bridge_url) {
                tracing::warn!(
                    peer_id = %peer.peer_id,
                    %error,
                    "skipping wake dispatch due to invalid wake_bridge_url"
                );
                outcome.failed += 1;
                continue;
            }

            let payload = WakeBridgePayload {
                apns_token,
                peer_id: self.host_node_id.clone(),
                request_id: signal.request_id.clone(),
                kind: signal.kind,
                apns_environment: self.config.apns_environment,
            };

            match self
                .transport
                .send_wake(bridge_url, &wake_secret, &payload)
                .await
            {
                Ok(()) => {
                    self.record_sent(&peer.peer_id, signal.kind, &signal.request_id, now);
                    outcome.sent += 1;
                }
                Err(error) => {
                    tracing::warn!(
                        peer_id = %peer.peer_id,
                        kind = ?signal.kind,
                        request_id = %signal.request_id,
                        %error,
                        "content-free APNs wake dispatch failed; foreground Iroh aP remains unaffected"
                    );
                    outcome.failed += 1;
                }
            }
        }

        Ok(outcome)
    }

    fn is_debounced(
        &self,
        mobile_peer_id: &str,
        kind: WakeTriggerKind,
        request_id: &str,
        now: Instant,
    ) -> bool {
        let guard = self
            .debounce
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let key = (mobile_peer_id.to_string(), kind, request_id.to_string());
        if let Some(&last_req) = guard.by_request.get(&key)
            && now.saturating_duration_since(last_req) < self.config.debounce_window
        {
            return true;
        }
        if let Some(&last_peer) = guard.by_peer.get(mobile_peer_id)
            && now.saturating_duration_since(last_peer) < self.config.peer_cooldown
        {
            return true;
        }
        false
    }

    fn record_sent(
        &self,
        mobile_peer_id: &str,
        kind: WakeTriggerKind,
        request_id: &str,
        now: Instant,
    ) {
        let mut guard = self
            .debounce
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // Prune expired request entries so the map stays bounded over long host lifetimes.
        let window = self.config.debounce_window;
        guard
            .by_request
            .retain(|_, ts| now.saturating_duration_since(*ts) < window);
        guard.by_request.insert(
            (mobile_peer_id.to_string(), kind, request_id.to_string()),
            now,
        );
        guard.by_peer.insert(mobile_peer_id.to_string(), now);
    }
}

/// Default polling interval for the host-side `/agent/` wake observer.
pub const DEFAULT_WAKE_OBSERVER_POLL: Duration = Duration::from_secs(2);

/// Observe `/agent/<id>/{requests,proposals}` over `root_transport` and automatically
/// invoke [`HostWakeDispatcher`] whenever a new pending blocking Yield or Proposal appears.
pub fn spawn_host_wake_observer(
    dispatcher: Arc<HostWakeDispatcher>,
    root_transport: alan_ap::InProcessTransport,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
    poll_interval: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let shell = alan_shell::Shell::new(root_transport);
        let mut seen: std::collections::HashSet<(String, WakeTriggerKind, String)> =
            std::collections::HashSet::new();
        let mut tick = tokio::time::interval(poll_interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                    continue;
                }
                _ = tick.tick() => {
                    poll_agent_namespace_for_wakes(&shell, &dispatcher, &mut seen).await;
                }
            }
        }
    })
}

async fn poll_agent_namespace_for_wakes(
    shell: &alan_shell::Shell,
    dispatcher: &HostWakeDispatcher,
    seen: &mut std::collections::HashSet<(String, WakeTriggerKind, String)>,
) {
    let Ok(agents_raw) = shell.ls("/agent").await else {
        return;
    };
    let mut active_now = std::collections::HashSet::new();

    for agent_id in agents_raw
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != "history")
    {
        scan_agent_subdir(
            shell,
            dispatcher,
            &agent_id,
            "requests",
            WakeTriggerKind::Yield,
            seen,
            &mut active_now,
        )
        .await;
        scan_agent_subdir(
            shell,
            dispatcher,
            &agent_id,
            "proposals",
            WakeTriggerKind::Proposal,
            seen,
            &mut active_now,
        )
        .await;
    }

    seen.retain(|entry| active_now.contains(entry));
}

async fn scan_agent_subdir(
    shell: &alan_shell::Shell,
    dispatcher: &HostWakeDispatcher,
    agent_id: &str,
    subdir: &str,
    kind: WakeTriggerKind,
    seen: &mut std::collections::HashSet<(String, WakeTriggerKind, String)>,
    active_now: &mut std::collections::HashSet<(String, WakeTriggerKind, String)>,
) {
    let dir_path = format!("/agent/{agent_id}/{subdir}");
    let Ok(entries) = shell.ls(&dir_path).await else {
        return;
    };
    for raw_id in entries {
        let item_id = raw_id.trim();
        if item_id.is_empty() || item_id == "clone" || item_id == "events" {
            continue;
        }
        let status_path = format!("{dir_path}/{item_id}/status");
        if let Ok(raw_status) = shell.cat(&status_path).await {
            let status = String::from_utf8_lossy(&raw_status)
                .trim()
                .to_ascii_lowercase();
            if matches!(
                status.as_str(),
                "answered"
                    | "resolved"
                    | "completed"
                    | "cancelled"
                    | "canceled"
                    | "closed"
                    | "rejected"
            ) {
                continue;
            }
        }
        let key = (agent_id.to_string(), kind, item_id.to_string());
        active_now.insert(key.clone());
        if !seen.contains(&key) {
            let res = match kind {
                WakeTriggerKind::Yield => dispatcher.dispatch_blocking_yield(item_id).await,
                WakeTriggerKind::Proposal => dispatcher.dispatch_proposal(item_id).await,
            };
            match res {
                Ok(outcome) => {
                    // Only mark as delivered when no target was suppressed by cooldown
                    // or failed transiently; otherwise leave unseen so subsequent polls
                    // retry once the cooldown expires or the bridge recovers.
                    if outcome.debounced == 0 && outcome.failed == 0 {
                        seen.insert(key);
                    }
                }
                Err(error) => {
                    tracing::debug!(
                        %error,
                        agent_id = %agent_id,
                        item_id = %item_id,
                        "host wake observer skipped non-dispatchable event"
                    );
                }
            }
        }
    }
}
