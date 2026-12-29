//! OTA update lifecycle, UI state projection, and `UiAction` dispatch for [`AlanIosController`].

use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail, ensure};

use crate::ota_update::{
    OtaManifest, UpdateStatus, build_itms_services_url, fetch_manifest, is_newer_version,
};
use crate::remote_client::LeaseSessionState;

use super::{AlanIosController, MobileRoute, UiAction, YieldCommitOutcome};

const NO_DESTINATION: &str = "Not sent. Destination unavailable. Draft kept.";

impl AlanIosController {
    /// Transition into [`UpdateStatus::Checking`] and return the manifest URL to fetch,
    /// or `None` if an update check is already in flight or OTA updates are unconfigured.
    pub fn begin_update_check(&mut self) -> Option<String> {
        if self.update_status == UpdateStatus::Checking {
            return None;
        }
        let Some(url) = self.ota_manifest_url.clone() else {
            let msg = "OTA update URL is not configured".to_string();
            self.update_status = UpdateStatus::Error(msg.clone());
            self.last_status = Some(msg);
            return None;
        };
        self.update_status = UpdateStatus::Checking;
        self.last_status = Some("Checking for updates…".to_string());
        Some(url)
    }

    /// Apply the result of an asynchronous OTA manifest fetch.
    pub fn finish_update_check(
        &mut self,
        outcome: std::result::Result<OtaManifest, String>,
    ) -> Result<UpdateStatus> {
        match outcome {
            Ok(manifest) => match self.apply_ota_manifest(&manifest) {
                Ok(status) => Ok(status),
                Err(err) => {
                    let message = format!("Update check failed: {err}");
                    self.update_status = UpdateStatus::Error(message.clone());
                    self.last_status = Some(message);
                    Err(err)
                }
            },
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
        ensure!(
            manifest.bundle_identifier == crate::APP_ID,
            "OTA manifest bundle-identifier `{}` does not match `{}`",
            manifest.bundle_identifier,
            crate::APP_ID
        );
        let next = if is_newer_version(&self.installed_version, &manifest.bundle_version) {
            let manifest_url = self
                .ota_manifest_url
                .as_deref()
                .context("OTA update URL is not configured")?;
            let install_url = build_itms_services_url(manifest_url)?;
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
            if let UpdateStatus::Error(ref msg) = self.update_status {
                bail!("{msg}");
            }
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

    fn display_status(&self) -> Option<String> {
        use crate::remote_client::TransportState;

        if self.root.needs_choice && self.route == MobileRoute::Home && self.is_connected() {
            return Some("Not sent. Session changed. Choose where to send your draft.".into());
        }
        if self
            .last_status
            .as_deref()
            .is_some_and(|s| s.starts_with("Not sent"))
        {
            return self.last_status.clone();
        }
        if let Some(when) = self.last_sync
            && let Ok(age) = when.duration_since(std::time::UNIX_EPOCH)
            && !self.is_connected()
        {
            let reason = match (&self.session.transport_state, &self.retry) {
                (_, super::Retry::Denied) => "Access denied",
                (TransportState::Connecting, _) => "Reconnecting…",
                (_, super::Retry::At(_)) => "Offline · Retrying",
                _ => "Offline",
            };
            let secs = age.as_secs() % 86400;
            return Some(format!(
                "{reason} · Last sync {:02}:{:02}:{:02} UTC",
                secs / 3600,
                secs / 60 % 60,
                secs % 60
            ));
        }
        self.last_status.clone()
    }

    /// Project the controller's live state into the pure [`crate::views::MobileUiState`]
    /// rendered by the thin NSH root component.
    pub fn ui_state(&self) -> crate::views::MobileUiState {
        crate::views::MobileUiState {
            route: self.route.clone(),
            paired: self.paired_host.clone(),
            machines: Default::default(),
            selection: 0,
            pairing_in_progress: false,
            history: self.history.clone(),
            host_label: self
                .paired_host
                .as_ref()
                .map(|h| h.host_label.clone())
                .unwrap_or_default(),
            transport_state: self.session.transport_state.clone(),
            focused_yield_id: self.focused_yield_id.clone(),
            snapshot: self.snapshot.clone(),
            tape_by_agent: self.tape_by_agent.clone(),
            pairing_status: None,
            pairing_token_draft: self.pairing_token_draft.clone(),
            yield_drafts: self.yield_drafts.clone(),
            guidance_drafts: self.guidance_drafts.clone(),
            capture_draft: self.capture_draft.clone(),
            selected_capture_agent: self.selected_capture_agent().map(str::to_owned),
            status_banner: self.display_status(),
            last_sync: self.last_sync,
            update_status: if self.ota_manifest_url.is_some() {
                self.update_status.clone()
            } else {
                UpdateStatus::Unconfigured
            },
            installed_version: self.installed_version.clone(),
        }
    }

    /// Execute one UI action from the NSH view layer or native iOS callback and return the updated [`crate::views::MobileUiState`].
    pub async fn handle_action(&mut self, action: UiAction) -> crate::views::MobileUiState {
        let sending = matches!(
            action,
            UiAction::SubmitCapture | UiAction::SteerWorkstream { .. }
        );
        if sending && !self.is_connected() {
            self.last_status = Some("Not sent. Draft kept. Reconnect before sending.".into());
            return self.ui_state();
        }
        let result: Result<()> = match action {
            UiAction::History(action) => {
                self.history_action(action).await;
                Ok(())
            }
            UiAction::NavigateHome => {
                self.route = MobileRoute::Home;
                self.recover_retired_guidance();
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
            UiAction::PairViaQr => {
                let platform = Arc::clone(&self.platform);
                let scanned = tokio::task::spawn_blocking(move || platform.scan_pairing_qr())
                    .await
                    .context("QR scanner task failed")
                    .and_then(|res| res);
                match scanned {
                    Ok(Some(raw_qr)) => match self.pair_with_raw_token(&raw_qr).await {
                        Ok(_) => self.connect_or_reattach().await.map(|_| ()),
                        Err(err) => Err(err),
                    },
                    Ok(None) => Ok(()),
                    Err(err) => Err(err),
                }
            }
            UiAction::QrScanCompleted(outcome) => match outcome {
                Ok(Some(raw_qr)) => match self.pair_with_raw_token(&raw_qr).await {
                    Ok(_) => self.connect_or_reattach().await.map(|_| ()),
                    Err(err) => Err(err),
                },
                Ok(None) => Ok(()),
                Err(err) => Err(anyhow!(err)),
            },
            UiAction::SelectMachine(_) => Err(anyhow!("Select a saved machine from Home")),
            UiAction::DisconnectHost => {
                if let Some(old) = self.attachment.take() {
                    old.suspend();
                }
                self.paired_host = None;
                self.retry = super::Retry::Stopped;
                self.retry_attempts = 0;
                self.session = LeaseSessionState::default();
                self.clear_workstream_state();
                self.pairing_token_draft.clear();
                self.last_status = Some("Disconnected from paired Mac".to_string());
                Ok(())
            }
            UiAction::NetworkChanged => {
                if self.network_changed() {
                    self.poll_refresh_once().await.map(|_| ())
                } else {
                    Ok(())
                }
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
                review,
                agent_path,
                request_id,
                answer,
            } => {
                if !self.is_connected()
                    || !self.snapshot.yields.iter().any(|card| {
                        card.agent_path == agent_path
                            && card.id == request_id
                            && card.review == review
                    })
                {
                    self.last_status = Some("Request changed. Review the latest decision.".into());
                    return self.ui_state();
                }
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
                    .await;
                if matches!(res, Ok(YieldCommitOutcome::Committed { .. })) {
                    self.yield_drafts.remove(&(agent_path, request_id));
                }
                if !matches!(res, Ok(YieldCommitOutcome::BlockedByBiometric { .. })) {
                    let _ = self.refresh().await;
                }
                res.map(|_| ())
            }
            UiAction::UpdateGuidanceDraft { agent_path, draft } => {
                self.guidance_drafts.insert(agent_path, draft);
                Ok(())
            }
            // Consume the draft owned by this queue, not a second copy from
            // the rendered button. A second tap sees the already-cleared draft.
            UiAction::SteerWorkstream { agent_path } => {
                let Some(guidance) = self
                    .guidance_drafts
                    .get(&agent_path)
                    .filter(|draft| !draft.trim().is_empty())
                    .cloned()
                else {
                    return self.ui_state();
                };
                let res = self
                    .send_workstream_guidance(&agent_path, &guidance)
                    .await
                    .map(|_| ());
                if res.is_ok() {
                    self.guidance_drafts.remove(&agent_path);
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
            UiAction::ChangeDelegation {
                agent_path,
                control,
            } => {
                let current = self
                    .snapshot
                    .workstreams
                    .iter()
                    .find(|w| w.agent_path == agent_path)
                    .and_then(|w| w.delegation);
                if !self.is_connected() || current != Some(control) {
                    self.last_status = Some("Control changed. Reopen Actions to check.".into());
                    return self.ui_state();
                }
                let res = match control.action {
                    "takeover" => self.takeover_workstream(&agent_path).await,
                    "handback" => self.handback_workstream(&agent_path).await,
                    _ => Err(anyhow!("This action is unavailable.")),
                };
                if res.is_ok() {
                    let _ = self.refresh().await;
                }
                res
            }
            UiAction::SelectCaptureTarget(agent_path) => {
                self.set_selected_capture_agent(Some(agent_path));
                if self.selected_capture_agent().is_some()
                    && self
                        .last_status
                        .as_deref()
                        .is_some_and(|s| s.starts_with("Not sent."))
                {
                    self.last_status = None;
                }
                Ok(())
            }
            UiAction::UpdateCaptureDraft(draft) => {
                self.set_capture_draft(draft);
                Ok(())
            }
            UiAction::CaptureVoice => self.dictate_quick_capture().map(|_| ()),
            UiAction::SubmitCapture if self.capture_draft.trim().is_empty() => Ok(()),
            UiAction::SubmitCapture => {
                let Some(target) = self.selected_capture_agent().map(str::to_owned) else {
                    self.last_status = Some(NO_DESTINATION.into());
                    return self.ui_state();
                };
                let draft = self.capture_draft.clone();
                self.submit_quick_capture(&target, &draft).await.map(|_| ())
            }
            UiAction::Lifecycle(event) => self.handle_lifecycle(event).await,
            UiAction::WakeNotification(raw_json) => {
                self.handle_wake_notification(&raw_json).await.map(|_| ())
            }
            UiAction::CheckForUpdate => {
                let _ = self.check_for_update().await;
                Ok(())
            }
            UiAction::UpdateCheckCompleted(outcome) => {
                let _ = self.finish_update_check(outcome);
                Ok(())
            }
            UiAction::InstallUpdate => self.install_available_update().map(|_| ()),
        };
        if let Err(err) = result {
            self.last_status = Some(if sending {
                "Not sent. Check your connection and task. Draft kept.".into()
            } else {
                super::humanize_pairing_error(&err)
            });
        }
        self.ui_state()
    }
}
