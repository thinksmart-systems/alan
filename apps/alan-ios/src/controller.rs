//! UI-agnostic mobile HITE controller for `apps/alan-ios`.
//!
//! Coordinates `PlatformIos`, `RemoteNamespaceConnector`, and `MobileApClient`
//! so every mobile workflow (QR pairing, APNs wake deep-linking, foreground/
//! background lease recovery without replay, biometric-gated Yield triage,
//! Workstream steering/interrupt/takeover, and Quick Capture) is testable
//! headlessly without UI coupling.

mod actions;
mod continuity;
pub mod history;
pub mod recent;
mod submission;

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

use alan_agent_protocol::InputMode;
use anyhow::{Context, Result, anyhow, bail, ensure};

use crate::ap_model::{
    CaptureTarget, MAX_TAPE_BYTES_PER_AGENT, MessageStatus, MobileApClient, MobileSnapshot,
    TapeEntry, TitleSource, WorkstreamActivity, YieldCard, append_output_delta_to_tape,
    enforce_tape_memory_cap,
};
use crate::ota_update::{
    OtaManifest, UpdateStatus, configured_manifest_url, installed_app_version,
};
use crate::platform_ios::{
    AppLifecycleEvent, BiometricDecision, BiometricPrompt, PlatformIos, WakeDeepLink,
    parse_apns_user_info,
};
use crate::remote_client::{
    LeaseSessionState, MobilePairRequest, PairedHost, PairingToken, RemoteAttachment,
    RemoteNamespaceConnector, TransportState,
};

/// Interactive action emitted by the thin NSH view layer or native iOS callbacks and executed by [`AlanIosController`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiAction {
    NavigateHome,
    History(history::HistoryAction),
    OpenWorkstream(String),
    UpdatePairingTokenDraft(String),
    PairWithToken(String),
    PairViaQr,
    QrScanCompleted(std::result::Result<Option<String>, String>),
    DisconnectHost,
    NetworkChanged,
    Refresh,
    UpdateYieldDraft {
        agent_path: String,
        request_id: String,
        draft: String,
    },
    ResolveYield {
        review: Option<String>,
        agent_path: String,
        request_id: String,
        answer: String,
    },
    UpdateGuidanceDraft {
        agent_path: String,
        draft: String,
    },
    SteerWorkstream {
        agent_path: String,
    },
    InterruptWorkstream {
        agent_path: String,
    },
    TakeoverWorkstream {
        agent_path: String,
    },
    HandbackWorkstream {
        agent_path: String,
    },
    SelectCaptureTarget(String),
    UpdateCaptureDraft(String),
    CaptureVoice,
    SubmitCapture,
    Lifecycle(AppLifecycleEvent),
    WakeNotification(String),
    CheckForUpdate,
    UpdateCheckCompleted(std::result::Result<OtaManifest, String>),
    InstallUpdate,
}

/// Two-layer Apple HIG navigation route: Master Home list -> Workstream Detail push.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum MobileRoute {
    #[default]
    Home,
    WorkstreamDetail {
        agent_path: String,
    },
}

/// Outcome of attempting to resolve a pending Yield card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum YieldCommitOutcome {
    /// Response bytes were written to `{agent}/requests/{id}/response` over `aP`.
    Committed { request_id: String, answer: String },
    /// FaceID/TouchID was cancelled or unavailable; ZERO writes were sent and Yield stays pending.
    BlockedByBiometric { request_id: String, reason: String },
}

impl MobileSnapshot {
    /// Home can address the verified Root and named live work only. A role
    /// or fallback display label alone never makes a process a destination.
    pub(crate) fn capture_destination(&self, path: &str) -> Option<&CaptureTarget> {
        let source = self
            .workstreams
            .iter()
            .find(|ws| ws.agent_path == path)?
            .title_source;
        let expected = if self.root_agent.as_deref() == Some(path) {
            TitleSource::Root
        } else {
            TitleSource::StreamName
        };
        if source != expected {
            return None;
        }
        self.capture_targets.iter().find(|t| t.agent_path == path)
    }
}

enum Retry {
    Stopped,
    At(Instant),
    AwaitNetwork,
    Denied,
}

/// Stateful UI-agnostic controller driving `apps/alan-ios`.
pub struct AlanIosController {
    platform: Arc<dyn PlatformIos>,
    connector: Arc<dyn RemoteNamespaceConnector>,
    device_label: String,
    wake_bridge_url: Option<String>,
    paired_host_path: Option<PathBuf>,
    paired_host: Option<PairedHost>,
    attachment: Option<RemoteAttachment>,
    session: LeaseSessionState,
    host_boot_id: Option<String>,
    root: continuity::RootContinuity,
    last_sync: Option<std::time::SystemTime>,
    in_background: bool,
    retry: Retry,
    retry_attempts: usize,
    snapshot: MobileSnapshot,
    route: MobileRoute,
    history: history::HistoryPanel,
    focused_yield_id: Option<String>,
    tape_by_agent: BTreeMap<String, Vec<TapeEntry>>,
    tape_seq: usize,
    pairing_token_draft: String,
    yield_drafts: BTreeMap<(String, String), String>,
    guidance_drafts: BTreeMap<String, String>,
    capture_draft: String,
    capture_target_override: Option<String>,
    last_status: Option<String>,
    installed_version: String,
    ota_manifest_url: Option<String>,
    update_status: UpdateStatus,
}

impl AlanIosController {
    /// Construct a new controller bound to the provided platform adapter and remote connector.
    pub fn new(
        platform: Arc<dyn PlatformIos>,
        connector: Arc<dyn RemoteNamespaceConnector>,
        device_label: impl Into<String>,
        wake_bridge_url: Option<String>,
    ) -> Self {
        Self {
            platform,
            connector,
            device_label: device_label.into(),
            wake_bridge_url,
            paired_host_path: None,
            paired_host: None,
            attachment: None,
            session: LeaseSessionState::default(),
            host_boot_id: None,
            root: Default::default(),
            last_sync: None,
            in_background: false,
            retry: Retry::Stopped,
            retry_attempts: 0,
            snapshot: MobileSnapshot::default(),
            route: MobileRoute::Home,
            history: Default::default(),
            focused_yield_id: None,
            tape_by_agent: BTreeMap::new(),
            tape_seq: 0,
            pairing_token_draft: String::new(),
            yield_drafts: BTreeMap::new(),
            guidance_drafts: BTreeMap::new(),
            capture_draft: String::new(),
            capture_target_override: None,
            last_status: None,
            installed_version: installed_app_version(),
            ota_manifest_url: configured_manifest_url(),
            update_status: UpdateStatus::Idle,
        }
    }

    /// Override the OTA `manifest.plist` URL (useful for custom hosts and tests).
    pub fn with_ota_manifest_url(mut self, manifest_url: impl Into<String>) -> Self {
        let raw = manifest_url.into();
        let trimmed = raw.trim();
        self.ota_manifest_url = (!trimmed.is_empty()).then(|| trimmed.to_string());
        self
    }

    /// Override the installed bundle version used for OTA comparisons (useful for tests).
    pub fn with_installed_version(mut self, version: impl Into<String>) -> Self {
        self.installed_version = version.into();
        self
    }

    /// Current OTA update check status.
    pub fn update_status(&self) -> &UpdateStatus {
        &self.update_status
    }

    /// Enable automatic `0600` persistence and startup restoration of the paired Mac host.
    pub fn with_paired_host_storage(mut self, path: PathBuf) -> Self {
        if let Ok(raw) = std::fs::read_to_string(&path)
            && let Ok(host) = serde_json::from_str::<PairedHost>(&raw)
        {
            self.set_paired_host(host);
        }
        self.paired_host_path = Some(path);
        self
    }

    /// Configure an already-paired Mac host (for startup restore or tests).
    pub fn set_paired_host(&mut self, host: PairedHost) {
        self.session.peer_id = Some(host.peer_id.clone());
        self.paired_host = Some(host);
    }

    pub fn paired_host(&self) -> Option<&PairedHost> {
        self.paired_host.as_ref()
    }

    pub fn session(&self) -> &LeaseSessionState {
        &self.session
    }

    pub fn snapshot(&self) -> &MobileSnapshot {
        &self.snapshot
    }

    pub fn route(&self) -> &MobileRoute {
        &self.route
    }

    pub fn set_route(&mut self, route: MobileRoute) {
        self.route = route;
    }

    pub fn focused_yield_id(&self) -> Option<&str> {
        self.focused_yield_id.as_deref()
    }

    pub fn capture_draft(&self) -> &str {
        &self.capture_draft
    }

    pub fn set_capture_draft(&mut self, draft: impl Into<String>) {
        self.capture_draft = draft.into();
    }

    pub fn is_connected(&self) -> bool {
        self.attachment.is_some()
            && matches!(
                self.session.transport_state,
                TransportState::Connected { .. }
            )
    }

    pub fn last_status(&self) -> Option<&str> {
        self.last_status.as_deref()
    }

    /// Return a handle to the underlying platform adapter for non-blocking camera/OS flows.
    pub fn platform(&self) -> Arc<dyn PlatformIos> {
        Arc::clone(&self.platform)
    }

    /// Enter the live `Connecting` state with an immediate status message so the UI
    /// updates before network I/O begins.
    pub fn begin_pairing(&mut self, status: impl Into<String>) {
        self.session.transport_state = TransportState::Connecting;
        self.last_status = Some(status.into());
    }

    /// Record a pairing or camera failure cleanly and restore truthful `transport_state`.
    pub fn finish_pairing_failure(&mut self, err: &anyhow::Error) {
        let friendly = humanize_pairing_error(err);
        if let Some(attached) = &self.attachment {
            self.session.transport_state = TransportState::Connected {
                transport_path: attached.transport_path.clone(),
            };
        } else if self.paired_host.is_none() {
            self.session.transport_state = TransportState::Disconnected;
        } else if matches!(self.session.transport_state, TransportState::Connecting) {
            self.session.transport_state = TransportState::Offline {
                reason: friendly.clone(),
            };
        }
        self.last_status = Some(friendly);
    }

    /// Scan a QR code via `platform_ios` and pair as `owner_mobile` over `alan/pair/1`.
    pub async fn pair_via_qr(&mut self) -> Result<PairedHost> {
        let platform = Arc::clone(&self.platform);
        let raw_qr = tokio::task::spawn_blocking(move || platform.scan_pairing_qr())
            .await
            .context("QR scanner task failed")??
            .context("QR scan cancelled")?;
        self.pair_with_raw_token(&raw_qr).await
    }

    /// Pair directly using a scanned or pasted `alan-pair-v1:...` token string.
    pub async fn pair_with_raw_token(&mut self, raw_token: &str) -> Result<PairedHost> {
        let token = PairingToken::parse(raw_token)?;
        let device_key = self.platform.load_or_create_device_key()?;
        // Native registration runs on the authenticated attachment. This also
        // supports upgrades and keeps notification prompts off the pairing path.
        #[cfg(target_os = "ios")]
        let apns_token: Option<String> = None;
        #[cfg(not(target_os = "ios"))]
        let apns_token = self.platform.register_apns_token()?;
        let (effective_apns, wake_secret) = match apns_token.as_deref() {
            Some(apns) => {
                let bridge_url = self
                    .wake_bridge_url
                    .as_deref()
                    .unwrap_or("https://wake.alan.thinksmart.systems/v1/wake");
                match self
                    .connector
                    .provision_wake_secret(apns, bridge_url)
                    .await?
                {
                    Some(secret) => (Some(apns.to_string()), Some(secret)),
                    None => (None, None),
                }
            }
            None => (None, None),
        };
        let request = MobilePairRequest::for_owner_mobile(
            token.one_time_secret.clone(),
            self.device_label.clone(),
            effective_apns,
            wake_secret,
            self.wake_bridge_url.clone(),
        )?;
        let paired = self.connector.pair(device_key, &token, request).await?;
        if let Some(old) = self.attachment.take() {
            old.suspend();
        }
        self.session = LeaseSessionState {
            peer_id: Some(paired.peer_id.clone()),
            transport_state: TransportState::Connecting,
            ..LeaseSessionState::default()
        };
        self.clear_workstream_state();
        self.retry = Retry::Stopped;
        self.retry_attempts = 0;
        self.paired_host = Some(paired.clone());
        self.pairing_token_draft.clear();
        if let Some(path) = &self.paired_host_path {
            let _ = crate::platform_ios::write_private_json(path, &paired);
        }
        self.last_status = Some(format!("Paired with {}", paired.host_label));
        Ok(paired)
    }

    /// Connect (or reattach an existing `lease_id`) to the paired Mac host over Iroh `aP`.
    pub async fn connect_or_reattach(&mut self) -> Result<&MobileSnapshot> {
        self.session.transport_state = TransportState::Connecting;
        self.retry_attempts = 0;
        self.attach_and_refresh(false).await
    }

    async fn attach_and_refresh(&mut self, automatic: bool) -> Result<&MobileSnapshot> {
        // Give one stalled path a quick retry on a known session. Count
        // time already spent dialing toward the first retry delay. Later
        // attempts retain the full allowance for a slow but working relay.
        let first_resume = automatic
            && self.retry_attempts == 0
            && self.last_sync.is_some()
            && self.session.lease_id.is_some();
        let started = Instant::now();
        match self.try_attach(first_resume).await {
            Ok(()) => Ok(&self.snapshot),
            Err(err) => {
                if automatic {
                    self.retry_attempts += 1;
                }
                let backoff_from = if first_resume {
                    started
                } else {
                    Instant::now()
                };
                self.mark_offline(&err, backoff_from);
                Err(err)
            }
        }
    }

    // Automatic attempts are preemptible by user actions. Keep the attachment
    // local until the first read completes, so cancellation leaves no half-open
    // connection and the next poll can retry the same lease.
    async fn try_attach(&mut self, first_resume: bool) -> Result<()> {
        let host = self
            .paired_host
            .clone()
            .context("no paired Mac host configured")?;
        let device_key = self.platform.load_or_create_device_key()?;
        let existing_lease = self.session.lease_id.clone();

        let attach = self
            .connector
            .attach(device_key, &host, existing_lease.as_deref());
        // Bound the combined dial + lookup + attach of an existing lease.
        // A new bootstrap writes a request and retains its own deadline.
        let attach_attempt = if existing_lease.is_some() {
            tokio::time::timeout(
                Duration::from_secs(if first_resume { 6 } else { 12 }),
                attach,
            )
            .await
            .map_err(|_| anyhow!("remote lease reattach timed out"))?
        } else {
            attach.await
        };

        // If a previously saved lease expired or was evicted while backgrounded beyond
        // the lease TTL, clear the stale lease ID and bootstrap a fresh attachment once
        // (caller-held stream offsets remain intact so no work is replayed).
        let final_attempt = match attach_attempt {
            Ok(attached) => Ok(attached),
            Err(err) if existing_lease.is_some() && is_stale_lease_error(&err) => {
                tracing::info!(
                    error = %err,
                    "saved remote attachment lease expired; bootstrapping a fresh lease"
                );
                self.session.lease_id = None;
                self.connector.attach(device_key, &host, None).await
            }
            Err(err) => Err(err),
        };

        let attached = final_attempt?;
        self.session.peer_id = Some(attached.peer_id.clone());
        self.session.lease_id = Some(attached.lease_id.clone());
        self.session.entry_pid = Some(attached.entry_pid);
        self.refresh_new_attachment(&attached).await?;
        self.session.transport_state = TransportState::Connected {
            transport_path: attached.transport_path.clone(),
        };
        self.attachment = Some(attached);
        self.retry = Retry::Stopped;
        self.retry_attempts = 0;
        self.last_status = None;
        Ok(())
    }

    fn mark_offline(&mut self, err: &anyhow::Error, backoff_from: Instant) {
        self.attachment = None;
        let reason = humanize_pairing_error(err);
        self.session.transport_state = TransportState::Offline {
            reason: reason.clone(),
        };
        self.last_status = Some(reason);
        // Never replay UI actions. Allow five foreground attempts, then leave
        // explicit Reconnect available without hammering an unreachable host.
        self.retry = if access_denied(err) {
            Retry::Denied
        } else if let Some(&secs) = [3, 6, 12, 24, 48].get(self.retry_attempts) {
            Retry::At(backoff_from + Duration::from_secs(secs))
        } else {
            Retry::AwaitNetwork
        };
    }

    // Queue work on the cancellable foreground poll. A changed route can
    // revive exhausted retries, but cannot override a revoked pairing.
    pub(crate) fn network_changed(&mut self) -> bool {
        if !self.is_connected() && matches!(self.retry, Retry::Stopped | Retry::Denied) {
            return false;
        }
        self.queue_reconnect()
    }

    pub(crate) fn queue_reconnect(&mut self) -> bool {
        if self.in_background || self.paired_host.is_none() {
            return false;
        }
        self.attachment = None;
        self.retry_attempts = 0;
        self.retry = Retry::At(Instant::now());
        self.begin_pairing("Reconnecting…");
        true
    }

    pub(crate) fn foreground_poll_due(&self) -> bool {
        !self.in_background
            && self.paired_host.is_some()
            && (self.is_connected() || matches!(self.retry, Retry::At(at) if Instant::now() >= at))
    }

    /// Refresh the live snapshot, reconnecting once on an explicit user request.
    pub async fn refresh(&mut self) -> Result<&MobileSnapshot> {
        if let Err(err) = self.refresh_once().await {
            self.mark_offline(&err, Instant::now());
            if access_denied(&err) {
                return Err(err);
            }
            return self.connect_or_reattach().await;
        }
        Ok(&self.snapshot)
    }

    /// Retry only the transport and snapshot reads, never a previous UI write.
    pub async fn poll_refresh_once(&mut self) -> Result<&MobileSnapshot> {
        if !self.foreground_poll_due() {
            return Ok(&self.snapshot);
        }
        if !self.is_connected() {
            return self.attach_and_refresh(true).await;
        }
        if let Err(err) = self.refresh_once().await {
            self.mark_offline(&err, Instant::now());
            return Err(err);
        }
        Ok(&self.snapshot)
    }

    async fn refresh_once(&mut self) -> Result<()> {
        self.refresh_from(self.ap_client()?).await
    }

    async fn refresh_from(&mut self, client: MobileApClient) -> Result<()> {
        // A user action can cancel receipt I/O after the snapshot finishes.
        // Publish the matching output cursors only once both reads return.
        let mut offsets = self.session.stream_offsets.clone();
        let (snapshot, ()) = tokio::join!(
            client.refresh_snapshot(&mut offsets),
            client.refresh_receipts(&mut self.tape_by_agent),
        );
        let snap = snapshot?;
        self.session.stream_offsets = offsets;
        self.apply_snapshot(snap);
        Ok(())
    }

    fn apply_snapshot(&mut self, snap: MobileSnapshot) {
        self.expire_history(&snap);
        self.observe_root(snap.root_agent.as_deref());
        self.last_sync = Some(std::time::SystemTime::now());
        let live_agents: HashSet<&str> = snap
            .workstreams
            .iter()
            .map(|ws| ws.agent_path.as_str())
            .collect();
        self.tape_by_agent
            .retain(|agent_path, _| live_agents.contains(agent_path.as_str()));
        self.session
            .stream_offsets
            .retain(|agent_path, _| live_agents.contains(agent_path.as_str()));
        self.guidance_drafts.retain(|agent_path, _| {
            live_agents.contains(agent_path.as_str()) || self.root.holds_draft(agent_path)
        });
        self.yield_drafts
            .retain(|(agent_path, _), _| live_agents.contains(agent_path.as_str()));
        for ws in &snap.workstreams {
            if !ws.new_output_delta.is_empty() {
                let entry = self.tape_by_agent.entry(ws.agent_path.clone()).or_default();
                append_output_delta_to_tape(entry, &ws.new_output_delta);
            }
        }
        self.snapshot = snap;
    }

    fn push_tape_entry(&mut self, agent_path: &str, entry: TapeEntry) {
        let tape = self
            .tape_by_agent
            .entry(agent_path.to_string())
            .or_default();
        tape.push(entry);
        enforce_tape_memory_cap(tape, MAX_TAPE_BYTES_PER_AGENT);
    }

    pub(crate) fn resume_foreground(&mut self) -> bool {
        self.in_background = false;
        self.attachment.is_none()
            && self.paired_host.is_some()
            && !matches!(self.retry, Retry::Denied)
    }

    /// Handle iOS foreground/background lifecycle transitions cleanly.
    ///
    /// - Background suspends Iroh transport without revoking the lease and preserves
    ///   `lease_id` + caller-held `stream_offsets`.
    /// - Foreground reconnects and reattaches `leases/` without replaying prior turns.
    pub async fn handle_lifecycle(&mut self, event: AppLifecycleEvent) -> Result<()> {
        match event {
            AppLifecycleEvent::WillResignActive | AppLifecycleEvent::DidEnterBackground => {
                self.dismiss_history();
                self.in_background = true;
                if let Some(attached) = self.attachment.take() {
                    let lease_id = attached.lease_id.clone();
                    attached.suspend();
                    self.session.transport_state = TransportState::Suspended { lease_id };
                    self.last_status = Some("Transport suspended in background".to_string());
                }
                Ok(())
            }
            AppLifecycleEvent::WillEnterForeground | AppLifecycleEvent::DidBecomeActive => {
                if self.resume_foreground() && self.queue_reconnect() {
                    self.poll_refresh_once().await?;
                    self.last_status = Some("Reattached live lease".to_string());
                }
                Ok(())
            }
        }
    }

    /// Handle an APNs wake notification tap (`userInfo` JSON), reconnecting to the
    /// target host over Iroh `aP`, loading full evidence, and focusing the Yield card.
    pub async fn handle_wake_notification(
        &mut self,
        raw_user_info_json: &str,
    ) -> Result<WakeDeepLink> {
        let link = parse_apns_user_info(raw_user_info_json)?;
        let paired = self
            .paired_host
            .as_ref()
            .context("cannot route wake notification without a paired host")?;
        ensure!(
            paired.peer_id == link.peer_id,
            "wake notification peer_id `{}` does not match paired host `{}`",
            link.peer_id,
            paired.peer_id
        );

        ensure!(
            !matches!(self.retry, Retry::Denied),
            "Access denied. Check pairing on the workstation."
        );
        if self.attachment.is_none() {
            self.connect_or_reattach().await?;
        } else {
            self.refresh().await?;
        }
        self.focused_yield_id = Some(link.request_id.clone());
        if let Some(card) = self.focused_yield() {
            self.route = MobileRoute::WorkstreamDetail {
                agent_path: card.agent_path.clone(),
            };
        } else {
            self.route = MobileRoute::Home;
        }
        self.last_status = Some(format!("Opened Yield {}", link.request_id));
        Ok(link)
    }

    /// Return the currently focused Yield card (if present in the latest `aP` snapshot).
    /// Supports both `<agent_id>:<request_id>` qualified wake handles and bare `<request_id>`.
    pub fn focused_yield(&self) -> Option<&YieldCard> {
        let target_id = self.focused_yield_id.as_deref()?;
        self.snapshot
            .yields
            .iter()
            .find(|y| yield_matches_focus(y, target_id))
    }

    /// Resolve a pending Yield card over `aP`, gating human-only approvals / Host Mount
    /// grants behind FaceID/TouchID confirmation.
    ///
    /// Cancelling biometrics sends ZERO writes to the host and keeps the Yield pending.
    pub async fn submit_yield_decision(
        &mut self,
        agent_path: &str,
        request_id: &str,
        answer: &str,
    ) -> Result<YieldCommitOutcome> {
        let card = self
            .snapshot
            .yields
            .iter()
            .find(|y| y.agent_path == agent_path && y.id == request_id)
            .cloned()
            .ok_or_else(|| anyhow!("Yield `{request_id}` not found on `{agent_path}`"))?;
        ensure!(
            card.answerable_here(),
            "Yield `{request_id}` is a structured form not supported on mobile; answer it on the paired Mac"
        );

        let needs_gate = card.requires_biometric && !YieldCard::is_reject_choice(answer);
        if needs_gate {
            let prompt = BiometricPrompt {
                reason: format!("Confirm '{}' for {}", answer, card.title),
                request_id: card.id.clone(),
                action: answer.to_string(),
            };
            let platform = Arc::clone(&self.platform);
            let decision = tokio::task::spawn_blocking(move || platform.confirm_biometric(&prompt))
                .await
                .context("biometric confirmation task failed")??;
            match decision {
                BiometricDecision::Confirmed { .. } => {}
                BiometricDecision::Cancelled => {
                    self.last_status =
                        Some("Biometric confirmation cancelled; Yield remains pending".to_string());
                    return Ok(YieldCommitOutcome::BlockedByBiometric {
                        request_id: card.id,
                        reason: "cancelled".to_string(),
                    });
                }
                BiometricDecision::Unavailable(reason) => {
                    self.last_status = Some(format!("Biometrics unavailable: {reason}"));
                    return Ok(YieldCommitOutcome::BlockedByBiometric {
                        request_id: card.id,
                        reason,
                    });
                }
            }
        }

        let payload = alan_agent_protocol::continuity::reviewed_response(
            card.review.as_deref(),
            card.encode_response(answer),
        );
        let client = self.ap_client()?;
        client
            .respond_yield(&card.agent_path, &card.id, &payload)
            .await?;
        self.tape_seq += 1;
        let step_id = format!("yield-{}-{}", self.tape_seq, card.id);
        self.push_tape_entry(
            &card.agent_path,
            TapeEntry::Steps {
                id: step_id,
                label: format!("Decision committed · {answer}"),
                items: vec![format!("requests/{}/response -> {answer}", card.id)],
            },
        );
        self.last_status = Some(format!("Submitted '{}' for {}", answer, card.id));
        Ok(YieldCommitOutcome::Committed {
            request_id: card.id,
            answer: answer.to_string(),
        })
    }

    /// Submit a reply or steering message into a Workstream (`InputMode::Steer` while the
    /// workstream is actively running, or `InputMode::FollowUp` when idle/paused so a new
    /// turn starts cleanly after a completed answer).
    pub async fn send_workstream_guidance(
        &mut self,
        agent_path: &str,
        guidance: &str,
    ) -> Result<String> {
        let client = self.ap_client()?;
        // A turn can finish while the user is composing. Check the live
        // turn alongside the receipt cursor instead of trusting a cached row.
        let (activity, edge, root) = tokio::join!(
            client.read_activity(agent_path),
            client.receipt_edge(agent_path),
            self.verify_root(&client, agent_path),
        );
        root?;
        let mode = if activity.context("Not sent. Check your connection and try again.")?
            == WorkstreamActivity::Running
        {
            InputMode::Steer
        } else {
            InputMode::FollowUp
        };
        let result = client
            .send_workstream_input(agent_path, guidance, mode)
            .await;
        self.record_submission(agent_path, guidance, edge, result)
    }

    /// Interrupt a running Workstream via `machine/ctl`.
    pub async fn interrupt_workstream(&mut self, agent_path: &str) -> Result<()> {
        let client = self.ap_client()?;
        client.interrupt_workstream(agent_path).await?;
        self.tape_seq += 1;
        let step_id = format!("interrupt-{}", self.tape_seq);
        self.push_tape_entry(
            agent_path,
            TapeEntry::Steps {
                id: step_id,
                label: "Run interrupted".to_string(),
                items: vec![format!("{agent_path}/machine/ctl -> interrupt")],
            },
        );
        self.last_status = Some(format!("Interrupted {agent_path}"));
        Ok(())
    }

    /// Take over an externally delegated Workstream under ADR-0071 using its current revision.
    pub async fn takeover_workstream(&mut self, agent_path: &str) -> Result<()> {
        let ws = self
            .snapshot
            .workstreams
            .iter()
            .find(|w| w.agent_path == agent_path)
            .ok_or_else(|| anyhow!("Workstream `{agent_path}` not found"))?;
        let delegation = ws
            .delegation
            .ok_or_else(|| anyhow!("Workstream `{agent_path}` has no active delegation"))?;
        ensure!(
            delegation.action == "takeover",
            "Workstream `{agent_path}` is not currently delegated for takeover"
        );
        let client = self.ap_client()?;
        client
            .takeover_workstream(agent_path, delegation.revision)
            .await?;
        self.tape_seq += 1;
        let step_id = format!("takeover-{}", self.tape_seq);
        self.push_tape_entry(
            agent_path,
            TapeEntry::Steps {
                id: step_id,
                label: "Human takeover active".to_string(),
                items: vec![format!(
                    "{agent_path}/machine/ctl -> takeover {}",
                    delegation.revision
                )],
            },
        );
        self.last_status = Some(format!("Took over {agent_path}"));
        Ok(())
    }

    /// Hand back a human-held Workstream under ADR-0071 using its current revision.
    pub async fn handback_workstream(&mut self, agent_path: &str) -> Result<()> {
        let ws = self
            .snapshot
            .workstreams
            .iter()
            .find(|w| w.agent_path == agent_path)
            .ok_or_else(|| anyhow!("Workstream `{agent_path}` not found"))?;
        let delegation = ws
            .delegation
            .ok_or_else(|| anyhow!("Workstream `{agent_path}` has no active delegation"))?;
        ensure!(
            delegation.action == "handback",
            "Workstream `{agent_path}` is not currently held for handback"
        );
        let client = self.ap_client()?;
        client
            .handback_workstream(agent_path, delegation.revision)
            .await?;
        self.tape_seq += 1;
        let step_id = format!("handback-{}", self.tape_seq);
        self.push_tape_entry(
            agent_path,
            TapeEntry::Steps {
                id: step_id,
                label: "Handed back to delegate".to_string(),
                items: vec![format!(
                    "{agent_path}/machine/ctl -> handback {}",
                    delegation.revision
                )],
            },
        );
        self.last_status = Some(format!("Handed back {agent_path}"));
        Ok(())
    }

    /// Capture voice dictation via `platform_ios` into the Quick Dispatch composer draft.
    pub fn dictate_quick_capture(&mut self) -> Result<Option<String>> {
        let transcript = self.platform.capture_voice_transcript()?;
        if let Some(ref text) = transcript {
            if self.capture_draft.trim().is_empty() {
                self.capture_draft = text.clone();
            } else {
                self.capture_draft.push(' ');
                self.capture_draft.push_str(text);
            }
        }
        Ok(transcript)
    }

    /// Dispatch Quick Capture text (typed or dictated) to Root or a named live Workstream
    /// over `aP`, never broadening existing mounts or grants.
    pub async fn submit_quick_capture(
        &mut self,
        target_agent_path: &str,
        text: &str,
    ) -> Result<String> {
        ensure!(
            !self.root.needs_choice,
            "choose a destination before sending"
        );
        let Some(target) = self
            .snapshot
            .capture_destination(target_agent_path)
            .cloned()
        else {
            bail!("capture target `{target_agent_path}` is not an authorized destination");
        };
        let client = self.ap_client()?;
        let (edge, root) = tokio::join!(
            client.receipt_edge(&target.agent_path),
            self.verify_root(&client, &target.agent_path),
        );
        root?;
        let result = client.dispatch_quick_capture(&target, text).await;
        let sub_id = self.record_submission(&target.agent_path, text, edge, result)?;
        self.capture_draft.clear();
        self.route = MobileRoute::WorkstreamDetail {
            agent_path: target.agent_path.clone(),
        };
        Ok(sub_id)
    }

    fn ap_client(&self) -> Result<MobileApClient> {
        let attached = self
            .attachment
            .as_ref()
            .context("not connected to remote Alan host")?;
        Ok(MobileApClient::new(attached.shell.clone()))
    }
}

/// Convert raw host/transport pairing errors into concise user-actionable copy.
pub fn humanize_pairing_error(err: &anyhow::Error) -> String {
    let raw = err.to_string();
    let lower = raw.to_ascii_lowercase();
    if lower.contains("already used")
        || lower.contains("expired")
        || lower.contains("unknown pairing")
        || lower.contains("invalid secret")
    {
        "Pairing QR code expired or already used. Run 'alan remote pair' to generate a fresh code."
            .to_string()
    } else if lower.contains("timed out") {
        "Host did not respond in time. Make sure 'alan host serve --remote' is running and try again."
            .to_string()
    } else {
        raw
    }
}

fn access_denied(err: &anyhow::Error) -> bool {
    let message = format!("{err:#}").to_ascii_lowercase();
    [
        "noaccess",
        "revoked",
        "no_access",
        "unpaired peer",
        "unauthorized",
    ]
    .iter()
    .any(|text| message.contains(text))
}

fn is_stale_lease_error(err: &anyhow::Error) -> bool {
    let msg = err.to_string().to_ascii_lowercase();
    !access_denied(err)
        && msg.contains("lease")
        && (msg.contains("notfound") || msg.contains("not found") || msg.contains("expired"))
}

/// Match a Yield card against either a qualified `<agent_id>:<request_id>` wake handle
/// or a bare `<request_id>`.
pub fn yield_matches_focus(card: &YieldCard, target_id: &str) -> bool {
    if let Some((agent_id, req_id)) = target_id.split_once(':') {
        let card_agent_id = card
            .agent_path
            .strip_prefix("/agent/")
            .unwrap_or(&card.agent_path);
        card_agent_id == agent_id && card.id == req_id
    } else {
        card.id == target_id
    }
}
