//! UI-agnostic mobile HITE controller for `apps/alan-ios`.
//!
//! Coordinates `PlatformIos`, `RemoteNamespaceConnector`, and `MobileApClient`
//! so every mobile workflow (QR pairing, APNs wake deep-linking, foreground/
//! background lease recovery without replay, biometric-gated Yield triage,
//! Workstream steering/interrupt/takeover, and Quick Capture) is testable
//! headlessly without UI coupling.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use alan_agent_protocol::InputMode;
use anyhow::{Context, Result, anyhow, bail, ensure};

use crate::ap_model::{
    CaptureTarget, MobileApClient, MobileSnapshot, TapeEntry, WorkstreamActivity, YieldCard,
    append_output_delta_to_tape,
};
use crate::ota_update::{
    OtaManifest, UpdateStatus, build_itms_services_url, configured_manifest_url, fetch_manifest,
    installed_app_version, is_newer_version,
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
    OpenWorkstream(String),
    UpdatePairingTokenDraft(String),
    PairWithToken(String),
    PairViaQr,
    QrScanCompleted(std::result::Result<Option<String>, String>),
    DisconnectHost,
    Refresh,
    UpdateYieldDraft {
        agent_path: String,
        request_id: String,
        draft: String,
    },
    ResolveYield {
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
        guidance: String,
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
    snapshot: MobileSnapshot,
    route: MobileRoute,
    focused_yield_id: Option<String>,
    tape_by_agent: BTreeMap<String, Vec<TapeEntry>>,
    tape_seq: usize,
    pairing_token_draft: String,
    yield_drafts: BTreeMap<(String, String), String>,
    guidance_drafts: BTreeMap<String, String>,
    capture_draft: String,
    selected_capture_agent: Option<String>,
    last_status: Option<String>,
    installed_version: String,
    ota_manifest_url: String,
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
            snapshot: MobileSnapshot::default(),
            route: MobileRoute::Home,
            focused_yield_id: None,
            tape_by_agent: BTreeMap::new(),
            tape_seq: 0,
            pairing_token_draft: String::new(),
            yield_drafts: BTreeMap::new(),
            guidance_drafts: BTreeMap::new(),
            capture_draft: String::new(),
            selected_capture_agent: None,
            last_status: None,
            installed_version: installed_app_version(),
            ota_manifest_url: configured_manifest_url(),
            update_status: UpdateStatus::Idle,
        }
    }

    /// Override the OTA `manifest.plist` URL (useful for custom hosts and tests).
    pub fn with_ota_manifest_url(mut self, manifest_url: impl Into<String>) -> Self {
        self.ota_manifest_url = manifest_url.into();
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

    pub fn selected_capture_agent(&self) -> Option<&str> {
        self.selected_capture_agent.as_deref()
    }

    pub fn set_selected_capture_agent(&mut self, agent_path: Option<String>) {
        self.selected_capture_agent = agent_path;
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

    /// Scan an `alan-pair-v1:...` QR code via `platform_ios`, attach APNs token + random
    /// `wake_secret`, and pair as `owner_mobile` over `alan/pair/1`.
    pub async fn pair_via_qr(&mut self) -> Result<PairedHost> {
        let raw_qr = self
            .platform
            .scan_pairing_qr()?
            .context("QR scan cancelled")?;
        self.pair_with_raw_token(&raw_qr).await
    }

    /// Pair directly using a scanned or pasted `alan-pair-v1:...` token string.
    pub async fn pair_with_raw_token(&mut self, raw_token: &str) -> Result<PairedHost> {
        let token = PairingToken::parse(raw_token)?;
        let device_key = self.platform.load_or_create_device_key()?;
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
        self.snapshot = MobileSnapshot::default();
        self.tape_by_agent.clear();
        self.focused_yield_id = None;
        self.route = MobileRoute::Home;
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
        let host = self
            .paired_host
            .clone()
            .context("no paired Mac host configured")?;
        let device_key = self.platform.load_or_create_device_key()?;
        let existing_lease = self.session.lease_id.clone();
        self.session.transport_state = TransportState::Connecting;

        let attach_attempt = self
            .connector
            .attach(device_key, &host, existing_lease.as_deref())
            .await;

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

        match final_attempt {
            Ok(attached) => {
                self.session.peer_id = Some(attached.peer_id.clone());
                self.session.lease_id = Some(attached.lease_id.clone());
                self.session.entry_pid = Some(attached.entry_pid);
                self.session.transport_state = TransportState::Connected {
                    transport_path: attached.transport_path.clone(),
                };
                self.attachment = Some(attached);
                self.refresh_once().await?;
                self.last_status = None;
                Ok(&self.snapshot)
            }
            Err(err) => {
                let friendly = humanize_pairing_error(&err);
                self.session.transport_state = TransportState::Offline {
                    reason: friendly.clone(),
                };
                self.last_status = Some(friendly);
                Err(err)
            }
        }
    }

    /// Refresh the live `aP` snapshot using caller-held stream offsets (zero replay).
    /// If the retained transport has dropped, clears the dead attachment and reconnects
    /// once through [`Self::connect_or_reattach`].
    pub async fn refresh(&mut self) -> Result<&MobileSnapshot> {
        if let Err(err) = self.refresh_once().await {
            tracing::info!(
                error = %err,
                "retained remote attachment lost transport during refresh; reconnecting"
            );
            self.attachment = None;
            return self.connect_or_reattach().await;
        }
        Ok(&self.snapshot)
    }

    /// Poll the active `aP` attachment once with a bounded 6s timeout (used by the
    /// background foreground poll so a dead QUIC stream never stalls UI actions).
    pub async fn poll_refresh_once(&mut self) -> Result<&MobileSnapshot> {
        match tokio::time::timeout(std::time::Duration::from_secs(6), self.refresh_once()).await {
            Ok(Ok(())) => Ok(&self.snapshot),
            Ok(Err(err)) => {
                if let Some(old) = self.attachment.take() {
                    old.suspend();
                }
                let friendly = humanize_pairing_error(&err);
                self.session.transport_state = TransportState::Offline {
                    reason: friendly.clone(),
                };
                self.last_status = Some(friendly);
                Err(err)
            }
            Err(_) => {
                if let Some(old) = self.attachment.take() {
                    old.suspend();
                }
                let reason = "Connection lost. Tap Reconnect in Settings.".to_string();
                self.session.transport_state = TransportState::Offline {
                    reason: reason.clone(),
                };
                self.last_status = Some(reason.clone());
                Err(anyhow!(reason))
            }
        }
    }

    async fn refresh_once(&mut self) -> Result<()> {
        let client = self.ap_client()?;
        let snap = tokio::time::timeout(
            std::time::Duration::from_secs(6),
            client.refresh_snapshot(&mut self.session.stream_offsets),
        )
        .await
        .map_err(|_| anyhow!("remote host poll timed out"))??;
        if self.selected_capture_agent.is_none() {
            self.selected_capture_agent = snap
                .capture_targets
                .iter()
                .find(|target| target.is_personal)
                .or_else(|| snap.capture_targets.first())
                .map(|target| target.agent_path.clone());
        }
        for ws in &snap.workstreams {
            if !ws.new_output_delta.is_empty() {
                let entry = self.tape_by_agent.entry(ws.agent_path.clone()).or_default();
                append_output_delta_to_tape(entry, &ws.new_output_delta);
            }
        }
        self.snapshot = snap;
        Ok(())
    }

    /// Handle iOS foreground/background lifecycle transitions cleanly.
    ///
    /// - Background suspends Iroh transport without revoking the lease and preserves
    ///   `lease_id` + caller-held `stream_offsets`.
    /// - Foreground reconnects and reattaches `leases/` without replaying prior turns.
    pub async fn handle_lifecycle(&mut self, event: AppLifecycleEvent) -> Result<()> {
        match event {
            AppLifecycleEvent::WillResignActive | AppLifecycleEvent::DidEnterBackground => {
                if let Some(attached) = self.attachment.take() {
                    let lease_id = attached.lease_id.clone();
                    attached.suspend();
                    self.session.transport_state = TransportState::Suspended { lease_id };
                    self.last_status = Some("Transport suspended in background".to_string());
                }
                Ok(())
            }
            AppLifecycleEvent::WillEnterForeground | AppLifecycleEvent::DidBecomeActive => {
                if self.attachment.is_none() && self.paired_host.is_some() {
                    self.connect_or_reattach().await?;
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
            match self.platform.confirm_biometric(&prompt)? {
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

        let payload = card.encode_response(answer);
        let client = self.ap_client()?;
        client
            .respond_yield(&card.agent_path, &card.id, &payload)
            .await?;
        self.tape_seq += 1;
        self.tape_by_agent
            .entry(card.agent_path.clone())
            .or_default()
            .push(TapeEntry::Steps {
                id: format!("yield-{}-{}", self.tape_seq, card.id),
                label: format!("Decision committed · {answer}"),
                items: vec![format!("requests/{}/response -> {answer}", card.id)],
            });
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
        let is_running = self
            .snapshot
            .workstreams
            .iter()
            .find(|w| w.agent_path == agent_path)
            .is_some_and(|w| w.activity == WorkstreamActivity::Running);
        let mode = if is_running {
            InputMode::Steer
        } else {
            InputMode::FollowUp
        };
        let client = self.ap_client()?;
        let sub_id = client
            .send_workstream_input(agent_path, guidance, mode)
            .await?;
        self.tape_by_agent
            .entry(agent_path.to_string())
            .or_default()
            .push(TapeEntry::User {
                text: guidance.trim().to_string(),
            });
        self.last_status = Some(format!("Sent reply to {agent_path}"));
        Ok(sub_id)
    }

    /// Interrupt a running Workstream via `machine/ctl`.
    pub async fn interrupt_workstream(&mut self, agent_path: &str) -> Result<()> {
        let client = self.ap_client()?;
        client.interrupt_workstream(agent_path).await?;
        self.tape_seq += 1;
        self.tape_by_agent
            .entry(agent_path.to_string())
            .or_default()
            .push(TapeEntry::Steps {
                id: format!("interrupt-{}", self.tape_seq),
                label: "Run interrupted".to_string(),
                items: vec![format!("{agent_path}/machine/ctl -> interrupt")],
            });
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
        self.tape_by_agent
            .entry(agent_path.to_string())
            .or_default()
            .push(TapeEntry::Steps {
                id: format!("takeover-{}", self.tape_seq),
                label: "Human takeover active".to_string(),
                items: vec![format!(
                    "{agent_path}/machine/ctl -> takeover {}",
                    delegation.revision
                )],
            });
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
        self.tape_by_agent
            .entry(agent_path.to_string())
            .or_default()
            .push(TapeEntry::Steps {
                id: format!("handback-{}", self.tape_seq),
                label: "Handed back to delegate".to_string(),
                items: vec![format!(
                    "{agent_path}/machine/ctl -> handback {}",
                    delegation.revision
                )],
            });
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

    /// Dispatch Quick Capture text (typed or dictated) to Personal or an authorized
    /// project Workstream over `aP`, never broadening existing mounts or grants.
    pub async fn submit_quick_capture(
        &mut self,
        target_agent_path: &str,
        text: &str,
    ) -> Result<String> {
        let target = self
            .snapshot
            .capture_targets
            .iter()
            .find(|t| t.agent_path == target_agent_path)
            .cloned();
        let Some(target): Option<CaptureTarget> = target else {
            bail!(
                "capture target `{target_agent_path}` is not an authorized Personal or project Workstream"
            );
        };
        let client = self.ap_client()?;
        let sub_id = client.dispatch_quick_capture(&target, text).await?;
        self.tape_by_agent
            .entry(target.agent_path.clone())
            .or_default()
            .push(TapeEntry::User {
                text: text.trim().to_string(),
            });
        self.capture_draft.clear();
        self.route = MobileRoute::WorkstreamDetail {
            agent_path: target.agent_path.clone(),
        };
        self.last_status = Some(format!("Dispatched to {}", target.label));
        Ok(sub_id)
    }

    /// Transition into [`UpdateStatus::Checking`] and return the manifest URL to fetch,
    /// or `None` if an update check is already in flight (deduplicating repeated taps).
    pub fn begin_update_check(&mut self) -> Option<String> {
        if self.update_status == UpdateStatus::Checking {
            return None;
        }
        self.update_status = UpdateStatus::Checking;
        self.last_status = Some("Checking for updates…".to_string());
        Some(self.ota_manifest_url.clone())
    }

    /// Apply the result of an asynchronous OTA manifest fetch.
    pub fn finish_update_check(
        &mut self,
        outcome: std::result::Result<OtaManifest, String>,
    ) -> Result<UpdateStatus> {
        match outcome {
            Ok(manifest) => self.apply_ota_manifest(&manifest),
            Err(err) => {
                let message = format!("Update check failed: {err}");
                self.update_status = UpdateStatus::Error(message.clone());
                self.last_status = Some(message);
                Err(anyhow!(err))
            }
        }
    }

    /// Evaluate a parsed OTA manifest against the installed bundle version and update controller state.
    pub fn apply_ota_manifest(&mut self, manifest: &OtaManifest) -> Result<UpdateStatus> {
        let next = if is_newer_version(&self.installed_version, &manifest.bundle_version) {
            let install_url = build_itms_services_url(&self.ota_manifest_url)?;
            self.last_status = Some(format!(
                "Update available: v{} (current v{})",
                manifest.bundle_version, self.installed_version
            ));
            UpdateStatus::Available {
                latest_version: manifest.bundle_version.clone(),
                install_url,
            }
        } else {
            self.last_status = Some(format!("Alan is up to date (v{})", self.installed_version));
            UpdateStatus::UpToDate {
                current_version: self.installed_version.clone(),
            }
        };
        self.update_status = next.clone();
        Ok(next)
    }

    /// Fetch the configured OTA `manifest.plist` and check whether a newer build is available.
    pub async fn check_for_update(&mut self) -> Result<UpdateStatus> {
        let Some(url) = self.begin_update_check() else {
            return Ok(self.update_status.clone());
        };
        let outcome = fetch_manifest(&url).await.map_err(|err| err.to_string());
        self.finish_update_check(outcome)
    }

    /// Trigger the native iOS `itms-services://` overwrite-install prompt for an available update.
    pub fn install_available_update(&mut self) -> Result<String> {
        let UpdateStatus::Available {
            latest_version,
            install_url,
        } = self.update_status.clone()
        else {
            bail!("No OTA update available; tap Check Update first");
        };
        self.platform.open_url(&install_url)?;
        self.last_status = Some(format!("Opening iOS installer for v{latest_version}…"));
        Ok(install_url)
    }

    /// Project the controller's live state into the pure [`crate::views::MobileUiState`]
    /// rendered by the thin NSH root component.
    pub fn ui_state(&self) -> crate::views::MobileUiState {
        crate::views::MobileUiState {
            route: self.route.clone(),
            host_label: self
                .paired_host
                .as_ref()
                .map(|h| h.host_label.clone())
                .unwrap_or_default(),
            transport_state: self.session.transport_state.clone(),
            focused_yield_id: self.focused_yield_id.clone(),
            snapshot: self.snapshot.clone(),
            tape_by_agent: self.tape_by_agent.clone(),
            pairing_token_draft: self.pairing_token_draft.clone(),
            yield_drafts: self.yield_drafts.clone(),
            guidance_drafts: self.guidance_drafts.clone(),
            capture_draft: self.capture_draft.clone(),
            selected_capture_agent: self.selected_capture_agent.clone().or_else(|| {
                self.snapshot
                    .capture_targets
                    .iter()
                    .find(|t| t.is_personal)
                    .or_else(|| self.snapshot.capture_targets.first())
                    .map(|t| t.agent_path.clone())
            }),
            status_banner: self.last_status.clone(),
            update_status: self.update_status.clone(),
            installed_version: self.installed_version.clone(),
        }
    }

    /// Execute one UI action from the NSH view layer or native iOS callback and return the updated [`crate::views::MobileUiState`].
    pub async fn handle_action(&mut self, action: UiAction) -> crate::views::MobileUiState {
        let result: Result<()> = match action {
            UiAction::NavigateHome => {
                self.route = MobileRoute::Home;
                Ok(())
            }
            UiAction::OpenWorkstream(agent_path) => {
                self.route = MobileRoute::WorkstreamDetail { agent_path };
                Ok(())
            }
            UiAction::UpdatePairingTokenDraft(draft) => {
                self.pairing_token_draft = draft;
                Ok(())
            }
            UiAction::PairWithToken(raw) => match self.pair_with_raw_token(&raw).await {
                Ok(_) => self.connect_or_reattach().await.map(|_| ()),
                Err(err) => Err(err),
            },
            UiAction::PairViaQr => match self.platform.scan_pairing_qr() {
                Ok(Some(raw_qr)) => match self.pair_with_raw_token(&raw_qr).await {
                    Ok(_) => self.connect_or_reattach().await.map(|_| ()),
                    Err(err) => Err(err),
                },
                Ok(None) => Ok(()),
                Err(err) => Err(err),
            },
            UiAction::QrScanCompleted(outcome) => match outcome {
                Ok(Some(raw_qr)) => match self.pair_with_raw_token(&raw_qr).await {
                    Ok(_) => self.connect_or_reattach().await.map(|_| ()),
                    Err(err) => Err(err),
                },
                Ok(None) => Ok(()),
                Err(err) => Err(anyhow!(err)),
            },
            UiAction::DisconnectHost => {
                if let Some(old) = self.attachment.take() {
                    old.suspend();
                }
                self.paired_host = None;
                self.session = LeaseSessionState::default();
                self.snapshot = MobileSnapshot::default();
                self.route = MobileRoute::Home;
                self.focused_yield_id = None;
                self.tape_by_agent.clear();
                self.pairing_token_draft.clear();
                if let Some(path) = &self.paired_host_path {
                    let _ = std::fs::remove_file(path);
                }
                self.last_status = Some("Disconnected from paired Mac".to_string());
                Ok(())
            }
            UiAction::Refresh => {
                if self.attachment.is_some() {
                    self.refresh().await.map(|_| ())
                } else if self.paired_host.is_some() {
                    self.connect_or_reattach().await.map(|_| ())
                } else {
                    Err(anyhow!(
                        "Paste an alan-pair-v1:... token or scan QR to pair"
                    ))
                }
            }
            UiAction::UpdateYieldDraft {
                agent_path,
                request_id,
                draft,
            } => {
                self.yield_drafts.insert((agent_path, request_id), draft);
                Ok(())
            }
            UiAction::ResolveYield {
                agent_path,
                request_id,
                answer,
            } => {
                let effective_answer = if answer.is_empty() {
                    self.yield_drafts
                        .get(&(agent_path.clone(), request_id.clone()))
                        .cloned()
                        .unwrap_or_default()
                } else {
                    answer
                };
                let res = self
                    .submit_yield_decision(&agent_path, &request_id, &effective_answer)
                    .await
                    .map(|_| ());
                if res.is_ok() {
                    self.yield_drafts.remove(&(agent_path, request_id));
                    let _ = self.refresh().await;
                }
                res
            }
            UiAction::UpdateGuidanceDraft { agent_path, draft } => {
                self.guidance_drafts.insert(agent_path, draft);
                Ok(())
            }
            UiAction::SteerWorkstream {
                agent_path,
                guidance,
            } => {
                let res = self
                    .send_workstream_guidance(&agent_path, &guidance)
                    .await
                    .map(|_| ());
                if res.is_ok() {
                    self.guidance_drafts.remove(&agent_path);
                    let _ = self.refresh().await;
                }
                res
            }
            UiAction::InterruptWorkstream { agent_path } => {
                let res = self.interrupt_workstream(&agent_path).await;
                if res.is_ok() {
                    let _ = self.refresh().await;
                }
                res
            }
            UiAction::TakeoverWorkstream { agent_path } => {
                let res = self.takeover_workstream(&agent_path).await;
                if res.is_ok() {
                    let _ = self.refresh().await;
                }
                res
            }
            UiAction::HandbackWorkstream { agent_path } => {
                let res = self.handback_workstream(&agent_path).await;
                if res.is_ok() {
                    let _ = self.refresh().await;
                }
                res
            }
            UiAction::SelectCaptureTarget(agent_path) => {
                self.set_selected_capture_agent(Some(agent_path));
                Ok(())
            }
            UiAction::UpdateCaptureDraft(draft) => {
                self.set_capture_draft(draft);
                Ok(())
            }
            UiAction::CaptureVoice => self.dictate_quick_capture().map(|_| ()),
            UiAction::SubmitCapture => {
                let target = self
                    .selected_capture_agent
                    .clone()
                    .or_else(|| {
                        self.snapshot
                            .capture_targets
                            .iter()
                            .find(|t| t.is_personal)
                            .or_else(|| self.snapshot.capture_targets.first())
                            .map(|t| t.agent_path.clone())
                    })
                    .unwrap_or_else(|| "/agent/root".to_string());
                let draft = self.capture_draft.clone();
                let res = self.submit_quick_capture(&target, &draft).await.map(|_| ());
                if res.is_ok() {
                    let _ = self.refresh().await;
                }
                res
            }
            UiAction::Lifecycle(event) => self.handle_lifecycle(event).await,
            UiAction::WakeNotification(raw_json) => {
                self.handle_wake_notification(&raw_json).await.map(|_| ())
            }
            UiAction::CheckForUpdate => self.check_for_update().await.map(|_| ()),
            UiAction::UpdateCheckCompleted(outcome) => {
                self.finish_update_check(outcome).map(|_| ())
            }
            UiAction::InstallUpdate => self.install_available_update().map(|_| ()),
        };
        if let Err(err) = result {
            self.last_status = Some(err.to_string());
        }
        self.ui_state()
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

fn is_stale_lease_error(err: &anyhow::Error) -> bool {
    let msg = err.to_string().to_ascii_lowercase();
    msg.contains("not reattachable")
        || msg.contains("notfound")
        || msg.contains("not found")
        || msg.contains("noaccess")
        || msg.contains("expired")
        || msg.contains("revoked")
        || msg.contains("lease attachment rejected")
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
