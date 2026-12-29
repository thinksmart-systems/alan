//! Reactive `Store` orchestration for Primary-Mac Companion `/mnt/term`, click-through
//! presence overlay lifecycle, global Takeover shortcut, screen-lock/sleep revocation,
//! and human-presence idle lease ticking.

use std::sync::Arc;
use std::time::Duration;

use nsh_core::keymap::{OverFocused, When};
use nsh_core::prelude::*;
use tokio::sync::mpsc;

use crate::remote::RemoteAttachPhase;
use crate::state::{Link, Store, spawn_detached};

use super::bridge::{
    ActiveBridge, BridgeOverlayWire, BridgeSelectionPayload, BridgeTccPayload,
    CompanionBridgeCommand, CompanionBridgeEvent, CompanionInbound, LocalCompanionBridge,
    parse_bridge_tier,
};
use super::platform::{
    hid_idle_sample, install_system_revocation_monitor, open_tcc_settings, probe_environment,
    secure_input_state,
};
use super::policy::{
    current_device_label, now_rfc3339, now_unix_ms, reconcile_allowlist_delta,
    takeover_shortcut_display,
};
use super::{
    CompanionOverlayState, CompanionRevocationReason, CompanionTier, CompanionTransport,
    TAKEOVER_SHORTCUT_SPEC, TccPaneKind,
};

impl Store {
    /// Initialize Companion TCC pre-flight, OS lock/sleep observer, global Takeover hotkey,
    /// inbound event pump, and 1-second idle-lease watchdog.
    ///
    /// Always starts in Mode B (`CompanionTier::Off`) with `/mnt/term` unmounted.
    pub(crate) fn install_companion_runtime(&self) {
        if self.companion_runtime.with(|rt| {
            let was = rt.installed;
            rt.installed = true;
            was
        }) {
            return;
        }
        let (tx, mut rx) = mpsc::unbounded_channel::<CompanionInbound>();
        let lock_tx = tx.clone();
        let lock_guard = install_system_revocation_monitor(Arc::new(move |event| {
            let _ = lock_tx.send(CompanionInbound::SystemRevocation(event));
        }));
        let lock_armed = lock_guard.is_armed();
        let (tcc, apps, secure_state) = probe_environment();
        self.companion
            .update(|c| c.apply_environment_probe(tcc, apps, secure_state, Some(lock_armed)));
        let overlay_tx = tx.clone();
        self.companion_runtime.with(|rt| {
            rt.inbound_tx = Some(tx);
            rt.lock_guard = Some(lock_guard);
            rt.overlay.set_window_id_listener(Arc::new(move |wid| {
                let _ = overlay_tx.send(CompanionInbound::OverlayWindowChanged(wid));
            }));
        });
        let store = *self;
        let global_answer = nsh_core::element::desktop::register_global_shortcut(
            TAKEOVER_SHORTCUT_SPEC,
            move || store.trigger_companion_takeover("global Takeover shortcut"),
        );
        spawn_detached(async move {
            let registered = global_answer.await;
            if store.companion.try_get().is_some() {
                store
                    .companion
                    .update(|c| c.takeover_shortcut_registered = registered);
            }
        });
        on_key_with(
            TAKEOVER_SHORTCUT_SPEC,
            KeyOptions {
                when: When::Always,
                over_focused: OverFocused::Always,
                ..Default::default()
            },
            move |_| store.trigger_companion_takeover("Takeover shortcut"),
        );
        spawn_detached(async move {
            while let Some(msg) = rx.recv().await {
                if store.quitting.try_get().unwrap_or(true) {
                    break;
                }
                store.handle_companion_inbound(msg);
            }
        });
        spawn_detached(async move {
            loop {
                nsh_core::element::timer(Duration::from_secs(1)).await;
                if store.quitting.try_get().unwrap_or(true) {
                    break;
                }
                store.tick_companion();
            }
        });
    }

    /// Resolve the active local Unix socket or remote Iroh QUIC Workstation attachment
    /// eligible to receive `/mnt/term`.
    pub fn resolve_companion_target(&self) -> Option<CompanionTransport> {
        let focused_key = self.focus.get_untracked();
        let instances = self.instances.get_untracked();
        let target_inst = focused_key
            .as_deref()
            .and_then(|k| {
                instances
                    .iter()
                    .find(|i| i.key() == k && !matches!(i.link, Link::Lost(_)))
            })
            .or_else(|| instances.iter().find(|i| !matches!(i.link, Link::Lost(_))))?;

        let boot_id = target_inst.key().to_string();
        if let Some(remote) = self.remote_attachment_for_boot(&boot_id)
            && let RemoteAttachPhase::Attached { transport_path, .. } = remote.phase
        {
            return Some(CompanionTransport::IrohQuic {
                boot_id,
                peer_id: remote.peer_id,
                device_label: remote.device_label,
                transport_path,
            });
        }

        Some(CompanionTransport::LocalUnix {
            boot_id,
            runtime_dir: target_inst.candidate.runtime_dir.clone(),
            label: target_inst.label(),
        })
    }

    /// Refresh OS Companion capabilities, running apps, and secure-input posture.
    pub fn refresh_companion_environment(&self) {
        let store = *self;
        spawn_detached(async move {
            if let Ok((tcc, apps, secure_state)) = blocking(probe_environment).await
                && store.companion.try_get().is_some()
            {
                store
                    .companion
                    .update(|c| c.apply_environment_probe(tcc, apps, secure_state, None));
            }
        });
    }

    pub fn open_companion_tcc_settings(&self, kind: TccPaneKind) {
        open_tcc_settings(kind);
    }

    /// Explicit human-only per-session opt-in for unverified Wayland secure-input posture.
    pub fn set_allow_unverified_wayland_session(&self, allow: bool) {
        if allow && nsh_ui_sdk::is_agent_action_in_progress() {
            return;
        }
        let mut changed = false;
        self.companion
            .update(|c| changed = c.set_allow_unverified_wayland_session(allow));
        if changed {
            self.sync_native_overlay();
        }
    }

    /// One-click toggle for Tier 1 Read-Only Companion (turns off if currently active).
    pub fn toggle_companion_tier1(&self) {
        if self.companion.with_untracked(|c| c.tier.is_active()) {
            self.revoke_companion(CompanionRevocationReason::ClientToggleOff, None);
        } else {
            self.activate_companion(CompanionTier::Tier1ReadOnly);
        }
    }

    /// Activate Tier 1 or Tier 2 Companion (or revoke if `CompanionTier::Off`).
    pub fn activate_companion(&self, tier: CompanionTier) {
        if self.quitting.get_untracked() {
            return;
        }
        if tier == CompanionTier::Off {
            self.revoke_companion(CompanionRevocationReason::ClientToggleOff, None);
            return;
        }

        // Refresh TCC synchronously on macOS before Tier 2 validation so newly granted
        // permissions take effect without restarting Alan.app.
        #[cfg(not(test))]
        {
            let live_tcc = super::platform::probe_tcc_status();
            self.companion.update(|c| {
                if c.tcc.platform_supported || live_tcc.platform_supported {
                    c.tcc = live_tcc;
                }
            });
        }

        let target = self.resolve_companion_target();
        let validation = self
            .companion
            .with_untracked(|c| c.validate_activation(tier, target.as_ref()));
        let allow_apps = match validation {
            Ok(apps) => apps,
            Err(msg) => {
                self.companion.update(|c| c.last_error = Some(msg.clone()));
                self.toast.set(Some((msg, false)));
                return;
            }
        };
        let Some(target) = target else {
            return;
        };

        let (idle_timeout_secs, tcc) = self
            .companion
            .with_untracked(|c| (c.idle_timeout_secs, c.tcc));
        let Some(tier_wire) = tier.bridge_wire_token() else {
            return;
        };
        let mut secure_input = true;
        self.companion.update(|c| {
            secure_input = c.record_secure_input_probe(secure_input_state());
            c.activating = true;
            c.last_error = None;
        });
        let initial_selection = self
            .companion_runtime
            .with(|rt| rt.poll_selection(secure_input, true))
            .map(|sel| BridgeSelectionPayload::from_selection(sel, now_rfc3339()));

        let (generation, inbound_tx) = self.companion_runtime.with(|rt| {
            rt.active_generation = rt.active_generation.saturating_add(1);
            rt.pending_transport = Some(target.clone());
            rt.last_clipboard = initial_selection
                .as_ref()
                .and_then(|sel| sel.clipboard_text.clone());
            (rt.active_generation, rt.inbound_tx.clone())
        });

        let overlay_connected = tcc.has_native_overlay() && tier == CompanionTier::Tier2Interactive;
        let cmd = CompanionBridgeCommand::CompanionActivate {
            request_id: Some(generation),
            tier: tier_wire.to_string(),
            idle_timeout_secs,
            allow_apps,
            device_label: Some(current_device_label()),
            tcc: BridgeTccPayload {
                screen_recording: tcc.screen_recording.is_granted(),
                accessibility: tcc.accessibility.is_granted(),
            },
            overlay_connected,
            overlay_owner_pid: overlay_connected.then(std::process::id),
            selection: initial_selection,
        };

        match target {
            CompanionTransport::IrohQuic {
                boot_id,
                device_label,
                ..
            } => {
                // Close any prior local bridge before switching to remote Iroh transport.
                if let Some(old_local) = self.companion_runtime.with(|rt| rt.take_local_bridge()) {
                    self.clear_live_state_for_transport_switch();
                    self.drain_local_companion(old_local);
                }
                // Switching to a different remote peer also stops any prior remote stream first.
                let switching_remote_peer = self.companion_runtime.with(|rt| {
                    matches!(
                        &rt.active_bridge,
                        Some(ActiveBridge::Remote { boot_id: prev }) if prev != &boot_id
                    )
                });
                if switching_remote_peer {
                    self.stop_active_remote_companion_stream("client_toggle_off");
                    self.clear_live_state_for_transport_switch();
                }
                let listener: Option<Arc<dyn Fn(CompanionBridgeEvent) + Send + Sync>> = inbound_tx
                    .map(|tx| {
                        let cb: Arc<dyn Fn(CompanionBridgeEvent) + Send + Sync> =
                            Arc::new(move |event| {
                                let _ =
                                    tx.send(CompanionInbound::BridgeEvent { generation, event });
                            });
                        cb
                    });
                let send_res = self.remote_proxies.with(|map| {
                    let Some(proxy) = map.get_mut(&boot_id) else {
                        return Err(anyhow::anyhow!(
                            "remote proxy for `{device_label}` is not connected"
                        ));
                    };
                    if let Some(cb) = listener {
                        proxy.set_companion_listener(Some(cb));
                    }
                    proxy.send_companion_command(&cmd)
                });
                match send_res {
                    Ok(()) => {
                        self.companion_runtime.with(|rt| {
                            rt.active_bridge = Some(ActiveBridge::Remote { boot_id });
                        });
                    }
                    Err(err) => {
                        let msg = format!("{err:#}");
                        self.fail_activation_and_reset(msg);
                    }
                }
            }
            CompanionTransport::LocalUnix { runtime_dir, .. } => {
                // Stop any prior remote companion stream if switching from remote -> local.
                if self.stop_active_remote_companion_stream("client_toggle_off") {
                    self.clear_live_state_for_transport_switch();
                }
                let (existing_local_reused, displaced_local) = self.companion_runtime.with(|rt| {
                    let same_target = matches!(
                        rt.active_bridge.as_ref(),
                        Some(ActiveBridge::Local(bridge))
                            if bridge.runtime_dir() == runtime_dir.as_path()
                    );
                    if same_target
                        && let Some(ActiveBridge::Local(bridge)) = rt.active_bridge.as_ref()
                    {
                        bridge.set_generation(generation);
                        if bridge.send_command(&cmd).is_ok() {
                            return (true, None);
                        }
                    }
                    (false, rt.take_local_bridge())
                });
                if let Some(old_local) = displaced_local {
                    self.clear_live_state_for_transport_switch();
                    self.drain_local_companion(old_local);
                }
                if existing_local_reused {
                    return;
                }
                let store = *self;
                let tx_opt = inbound_tx;
                spawn_detached(async move {
                    let on_event: Arc<dyn Fn(u64, CompanionBridgeEvent) + Send + Sync> =
                        Arc::new(move |ev_gen, event| {
                            if let Some(tx) = &tx_opt {
                                let _ = tx.send(CompanionInbound::BridgeEvent {
                                    generation: ev_gen,
                                    event,
                                });
                            }
                        });
                    let spawned = blocking(move || -> anyhow::Result<LocalCompanionBridge> {
                        LocalCompanionBridge::spawn(&runtime_dir, generation, on_event)
                    })
                    .await;
                    let stale = store.quitting.get_untracked()
                        || store
                            .companion_runtime
                            .with(|rt| rt.active_generation != generation);
                    if stale {
                        if let Ok(Ok(bridge)) = spawned {
                            let _ = blocking(move || bridge.shutdown()).await;
                        }
                        return;
                    }
                    match spawned {
                        Ok(Ok(bridge)) => {
                            let mut cmd = cmd;
                            if let CompanionBridgeCommand::CompanionActivate {
                                ref mut allow_apps,
                                ..
                            } = cmd
                                && tier == CompanionTier::Tier2Interactive
                            {
                                let latest =
                                    store.companion.with_untracked(|c| c.allowlisted_app_ids());
                                if latest.is_empty() {
                                    let _ = blocking(move || bridge.shutdown()).await;
                                    store.fail_activation_and_reset(
                                        "Tier 2 activation cancelled: all allowlisted apps were unchecked."
                                            .into(),
                                    );
                                    return;
                                }
                                *allow_apps = latest;
                            }
                            let send_res = bridge.send_command(&cmd);
                            let prev = store.companion_runtime.with(|rt| {
                                let old = rt.take_local_bridge();
                                rt.active_bridge = Some(ActiveBridge::Local(bridge));
                                old
                            });
                            if let Some(old) = prev {
                                let _ = blocking(move || old.shutdown()).await;
                            }
                            if let Err(err) = send_res {
                                store.fail_activation_and_reset(format!("{err:#}"));
                            }
                        }
                        Ok(Err(err)) => {
                            store.fail_activation_and_reset(format!("{err:#}"));
                        }
                        Err(err) => {
                            store.fail_activation_and_reset(format!("{err}"));
                        }
                    }
                });
            }
        }
    }

    fn push_tier2_allowlist_change(&self, app_id: &str, allowed: bool) {
        if self
            .companion
            .with_untracked(|c| c.tier == CompanionTier::Tier2Interactive)
        {
            let cmd = if allowed {
                CompanionBridgeCommand::CompanionAllowApp {
                    app_id: app_id.to_string(),
                }
            } else {
                CompanionBridgeCommand::CompanionDisallowApp {
                    app_id: app_id.to_string(),
                }
            };
            self.send_active_companion_command(&cmd);
            self.record_companion_human_presence();
        }
    }

    /// Toggle an app in the Tier 2 allowlist, persisting the allowlist and pushing live updates
    /// when Tier 2 is currently active.
    pub fn toggle_companion_app(&self, app_id: &str, allow: bool) -> Result<bool, String> {
        let mut result = Ok(false);
        self.companion
            .update(|c| result = c.toggle_app(app_id, allow));
        let now_allowed = result.inspect_err(|err| self.toast.set(Some((err.clone(), false))))?;
        self.persist_prefs();
        self.push_tier2_allowlist_change(app_id, now_allowed);
        Ok(now_allowed)
    }

    /// Add a custom app/bundle ID to the Tier 2 allowlist (rejecting prohibited apps fail-closed).
    pub fn add_custom_companion_app(&self, raw: &str) -> Result<String, String> {
        let mut result = Err(String::new());
        self.companion.update(|c| result = c.add_custom_app(raw));
        let added = result.inspect_err(|err| self.toast.set(Some((err.clone(), false))))?;
        self.persist_prefs();
        self.push_tier2_allowlist_change(&added, true);
        self.toast
            .set(Some((format!("Added `{added}` to Tier 2 allowlist"), true)));
        Ok(added)
    }

    /// Update the configurable idle timeout preference (in seconds).
    /// When Companion is already active, the active Workstation Host lease keeps its mount-time
    /// timeout (`active_idle_timeout_secs`) and the saved preference applies on the next activation.
    pub fn set_companion_idle_timeout(&self, secs: u64) -> Result<(), String> {
        let mut result = Ok(());
        let mut active_timeout = None;
        self.companion.update(|c| {
            result = c.set_idle_timeout_secs(secs);
            if result.is_ok() && c.tier.is_active() {
                active_timeout = Some(c.effective_active_idle_timeout_secs());
            }
        });
        result.inspect_err(|err| self.toast.set(Some((err.clone(), false))))?;
        self.persist_prefs();
        if let Some(current_active) = active_timeout
            && current_active != secs
        {
            self.toast.set(Some((
                format!(
                    "Idle timeout saved ({}) · applies on next activation (current lease stays {})",
                    super::format_timeout_preset(secs),
                    super::format_timeout_preset(current_active),
                ),
                true,
            )));
        }
        Ok(())
    }

    /// Record explicit authenticated human interaction in `Alan.app` to refresh the sliding
    /// idle lease (never called by agent traffic).
    pub fn record_companion_human_presence(&self) {
        let now_ms = now_unix_ms();
        let refreshed = self.companion.with_untracked(|c| c.tier.is_active()) && {
            let mut ok = false;
            self.companion.update(|c| {
                ok = c.record_human_activity(now_ms);
                if ok {
                    c.last_host_refresh_unix_ms = Some(now_ms);
                }
            });
            ok
        };
        if refreshed {
            self.send_active_companion_command(&CompanionBridgeCommand::CompanionTouchActivity);
        }
    }

    fn revoke_or_clear_pending_opt_in(&self, reason: CompanionRevocationReason, detail: String) {
        let (active, opt_in) = self.companion.with_untracked(|c| {
            (
                c.tier.is_active() || c.activating,
                c.allow_unverified_wayland_session,
            )
        });
        if active {
            self.revoke_companion(reason, Some(detail));
        } else if opt_in {
            self.companion
                .update(|c| c.allow_unverified_wayland_session = false);
        }
    }

    /// Global Takeover emergency stop: halts actuation, hides overlay, clears opt-in, revokes `/mnt/term`.
    pub fn trigger_companion_takeover(&self, source: &str) {
        self.revoke_or_clear_pending_opt_in(
            CompanionRevocationReason::Takeover,
            source.to_string(),
        );
    }

    /// Immediately revoke `/mnt/term`, close the click-through overlay, and tear down the
    /// active companion reverse export stream.
    pub fn revoke_companion(&self, reason: CompanionRevocationReason, detail: Option<String>) {
        let reason_wire = reason.wire();
        let was_active = self
            .companion
            .with_untracked(|c| c.tier.is_active() || c.activating);
        // 1. Hide and destroy the click-through presence overlay unconditionally first.
        let taken = self
            .companion_runtime
            .with(|rt| rt.reset_for_teardown(false));
        if let Some(local) = self.finalize_detached_bridge(taken, Some(&reason_wire)) {
            self.drain_local_companion(local);
        }
        let summary = reason.label();
        self.companion
            .update(|c| c.apply_revoked(reason, detail, now_rfc3339()));
        if was_active && self.companion.with_untracked(|c| c.last_error.is_none()) {
            self.toast
                .set(Some((format!("Companion stopped · {summary}"), true)));
        }
    }

    fn clear_live_state_for_transport_switch(&self) {
        self.companion_runtime
            .with(|rt| rt.overlay.hide_and_close());
        self.companion.update(|c| {
            if c.tier.is_active() {
                c.apply_revoked(
                    CompanionRevocationReason::ClientToggleOff,
                    Some("switching Companion transport".to_string()),
                    now_rfc3339(),
                );
                c.activating = true;
            }
        });
    }

    fn fail_activation_and_reset(&self, msg: String) {
        let had_active_or_overlay = self
            .companion
            .with_untracked(|c| c.tier.is_active() || c.overlay.visible || c.overlay.enabled);
        let taken = self.companion_runtime.with(|rt| {
            rt.pending_transport = None;
            rt.overlay.hide_and_close();
            rt.active_bridge.take()
        });
        if let Some(local) = self.finalize_detached_bridge(taken, None) {
            self.drain_local_companion(local);
        }
        self.companion.update(|c| {
            if had_active_or_overlay {
                c.apply_revoked(
                    CompanionRevocationReason::TransportDisconnected,
                    Some(msg.clone()),
                    now_rfc3339(),
                );
            } else {
                c.activating = false;
            }
            c.last_error = Some(msg.clone());
        });
        self.toast.set(Some((msg, false)));
    }

    pub(crate) fn on_companion_target_lost(&self, boot_id: &str) {
        let matches = self.companion.with_untracked(|c| {
            c.active_transport
                .as_ref()
                .is_some_and(|t| t.boot_id() == boot_id)
        }) || self.companion_runtime.with(|rt| {
            rt.pending_transport
                .as_ref()
                .is_some_and(|t| t.boot_id() == boot_id)
        });
        if matches {
            self.revoke_companion(
                CompanionRevocationReason::TargetDetached,
                Some(format!("attachment `{boot_id}` closed")),
            );
        }
    }

    /// Unconditional cleanup on `Store::quit_now()`: tears down companion export, hides &
    /// closes overlay window, drops lock/sleep monitor, and unregisters global shortcut.
    pub(crate) fn shutdown_companion(&self) {
        nsh_core::element::desktop::unregister_global_shortcut(TAKEOVER_SHORTCUT_SPEC);
        let taken = self
            .companion_runtime
            .with(|rt| rt.reset_for_teardown(true));
        if let Some(local) = self.finalize_detached_bridge(taken, Some("client_toggle_off")) {
            self.drain_local_companion(local);
        }
        if self.companion.try_get().is_some() {
            self.companion.update(|c| {
                c.apply_revoked(
                    CompanionRevocationReason::ClientToggleOff,
                    Some("Alan.app shutting down".to_string()),
                    now_rfc3339(),
                );
            });
        }
    }

    fn finalize_detached_bridge(
        &self,
        bridge: Option<ActiveBridge>,
        revoke_reason: Option<&str>,
    ) -> Option<LocalCompanionBridge> {
        match bridge {
            Some(ActiveBridge::Local(bridge)) => {
                if let Some(reason) = revoke_reason {
                    let _ = bridge.send_command(&CompanionBridgeCommand::CompanionRevoke {
                        reason: reason.to_string(),
                    });
                }
                Some(bridge)
            }
            Some(ActiveBridge::Remote { boot_id }) => {
                self.detach_remote_proxy_stream(&boot_id, revoke_reason);
                None
            }
            None => None,
        }
    }

    fn detach_remote_proxy_stream(&self, boot_id: &str, revoke_reason: Option<&str>) {
        self.remote_proxies.with(|map| {
            if let Some(proxy) = map.get_mut(boot_id) {
                if let Some(reason) = revoke_reason {
                    let cmd = CompanionBridgeCommand::CompanionRevoke {
                        reason: reason.to_string(),
                    };
                    let _ = proxy.send_companion_command(&cmd);
                }
                proxy.set_companion_listener(None);
            }
        });
    }

    fn stop_active_remote_companion_stream(&self, reason: &str) -> bool {
        let remote_boot = self.companion_runtime.with(|rt| {
            if matches!(rt.active_bridge, Some(ActiveBridge::Remote { .. }))
                && let Some(ActiveBridge::Remote { boot_id }) = rt.active_bridge.take()
            {
                return Some(boot_id);
            }
            None
        });
        if let Some(boot_id) = remote_boot {
            self.detach_remote_proxy_stream(&boot_id, Some(reason));
            return true;
        }
        false
    }

    fn send_active_companion_command(&self, cmd: &CompanionBridgeCommand) {
        self.companion_runtime.with(|rt| {
            #[cfg(test)]
            rt.test_sent_commands.push(cmd.clone());
            match &rt.active_bridge {
                Some(ActiveBridge::Local(bridge)) => {
                    let _ = bridge.send_command(cmd);
                }
                Some(ActiveBridge::Remote { boot_id }) => {
                    self.remote_proxies.with(|map| {
                        if let Some(proxy) = map.get_mut(boot_id) {
                            let _ = proxy.send_companion_command(cmd);
                        }
                    });
                }
                None => {}
            }
        });
    }

    fn send_overlay_ack(
        &self,
        generation: u64,
        overlay_generation: u64,
        displayed: bool,
        window_id: Option<u64>,
    ) {
        self.send_active_companion_command(&CompanionBridgeCommand::CompanionOverlayAck {
            request_id: Some(generation),
            generation: overlay_generation,
            displayed,
            owner_pid: displayed.then(std::process::id),
            window_id: displayed.then_some(window_id).flatten(),
        });
    }

    fn sync_native_overlay(&self) {
        let spec = self
            .companion
            .with_untracked(|c| c.overlay_render_spec(takeover_shortcut_display()));
        self.companion_runtime.with(|rt| rt.overlay.sync(&spec));
    }

    pub(super) fn handle_companion_inbound(&self, msg: CompanionInbound) {
        match msg {
            CompanionInbound::OverlayWindowChanged(window_id) => {
                if self.companion.with_untracked(|c| c.tier.is_active()) {
                    self.send_active_companion_command(
                        &CompanionBridgeCommand::CompanionSetOverlayWindow {
                            owner_pid: window_id.map(|_| std::process::id()),
                            window_id,
                        },
                    );
                }
            }
            CompanionInbound::OverlayAckReady {
                generation,
                overlay_generation,
                displayed,
                window_id,
            } => {
                if self
                    .companion_runtime
                    .with(|rt| rt.active_generation == generation)
                {
                    self.send_overlay_ack(generation, overlay_generation, displayed, window_id);
                }
            }
            CompanionInbound::SystemRevocation(ev) => {
                self.revoke_or_clear_pending_opt_in(
                    CompanionRevocationReason::ScreenLocked,
                    ev.detail().to_string(),
                );
            }
            CompanionInbound::BridgeEvent { generation, event } => {
                if !self
                    .companion_runtime
                    .with(|rt| rt.is_event_current(generation, &event))
                {
                    return;
                }
                match event {
                    CompanionBridgeEvent::CompanionReady {
                        session_id,
                        tier,
                        lease_expires_at,
                        idle_timeout_secs,
                        allowlisted_apps,
                        ..
                    } => {
                        let parsed_tier = parse_bridge_tier(&tier);
                        let transport = self
                            .companion_runtime
                            .with(|rt| rt.pending_transport.clone())
                            .or_else(|| self.resolve_companion_target());
                        let Some(transport) = transport else {
                            self.revoke_companion(
                                CompanionRevocationReason::TransportDisconnected,
                                None,
                            );
                            return;
                        };
                        // Reconcile any Tier 2 allowlist edits the user made while activation was
                        // in flight before reporting the session active: disallow unchecked apps
                        // first (fail-closed), allow newly checked apps, or revoke if empty.
                        if parsed_tier == CompanionTier::Tier2Interactive {
                            let desired =
                                self.companion.with_untracked(|c| c.allowlisted_app_ids());
                            if desired.is_empty() {
                                self.revoke_companion(
                                    CompanionRevocationReason::ClientToggleOff,
                                    Some(
                                        "all Tier 2 apps were unchecked during activation"
                                            .to_string(),
                                    ),
                                );
                                return;
                            }
                            let (to_disallow, to_allow) =
                                reconcile_allowlist_delta(&allowlisted_apps, &desired);
                            for app_id in to_disallow {
                                self.send_active_companion_command(
                                    &CompanionBridgeCommand::CompanionDisallowApp { app_id },
                                );
                            }
                            for app_id in to_allow {
                                self.send_active_companion_command(
                                    &CompanionBridgeCommand::CompanionAllowApp { app_id },
                                );
                            }
                        }
                        let mut secure_input = true;
                        let now_ms = now_unix_ms();
                        let transport_label = transport.kind_label();
                        self.companion.update(|c| {
                            secure_input = c.record_secure_input_probe(secure_input_state());
                            c.apply_activated(
                                session_id,
                                parsed_tier,
                                transport,
                                lease_expires_at,
                                idle_timeout_secs,
                                now_ms,
                                secure_input,
                            );
                        });
                        self.sync_native_overlay();
                        if !secure_input
                            && let Some(sel) = self
                                .companion_runtime
                                .with(|rt| rt.poll_selection(false, false))
                        {
                            self.sync_companion_selection(sel);
                        }
                        self.toast.set(Some((
                            format!(
                                "Companion active · {} via {transport_label}",
                                parsed_tier.short_label()
                            ),
                            true,
                        )));
                    }
                    CompanionBridgeEvent::CompanionRefreshed {
                        lease_expires_at, ..
                    } => {
                        self.companion.update(|c| {
                            c.lease_expires_at_rfc3339 = Some(lease_expires_at);
                        });
                    }
                    CompanionBridgeEvent::CompanionAllowlist {
                        allowlisted_apps, ..
                    } => {
                        self.companion.update(|c| {
                            for app in &mut c.apps {
                                if !app.is_prohibited() {
                                    app.allowed = allowlisted_apps
                                        .iter()
                                        .any(|id| id.eq_ignore_ascii_case(&app.id));
                                }
                            }
                        });
                    }
                    CompanionBridgeEvent::CompanionOverlay { overlay, .. } => {
                        self.handle_bridge_overlay_event(generation, overlay);
                    }
                    CompanionBridgeEvent::CompanionRevoked { reason, .. } => {
                        let parsed = CompanionRevocationReason::from_wire(&reason);
                        self.revoke_companion(parsed, None);
                    }
                    CompanionBridgeEvent::CompanionError { reason, .. } => {
                        self.companion.update(|c| {
                            c.activating = false;
                            c.last_error = Some(reason.clone());
                        });
                        self.toast.set(Some((reason, false)));
                    }
                }
            }
        }
    }

    fn handle_bridge_overlay_event(&self, generation: u64, overlay: BridgeOverlayWire) {
        let (overlay_gen, wants_visible) = (overlay.generation, overlay.visible);
        let next_state: CompanionOverlayState = overlay.into();
        let probed = secure_input_state();
        let (tier, already_suspended, probe_blocked) = self.companion.with_untracked(|c| {
            (
                c.tier,
                c.overlay.suspended_for_secure_input,
                c.secure_input_blocks_capture(probed),
            )
        });
        let secure_input =
            already_suspended || next_state.suspended_for_secure_input || probe_blocked;
        if !wants_visible {
            self.companion
                .update(|c| c.apply_bridge_overlay(next_state));
            self.sync_native_overlay();
            return;
        }
        if tier != CompanionTier::Tier2Interactive || secure_input {
            if tier == CompanionTier::Tier2Interactive && secure_input {
                let mut suspended = next_state;
                suspended.suspended_for_secure_input = true;
                self.companion.update(|c| c.apply_bridge_overlay(suspended));
                self.sync_native_overlay();
            }
            self.send_overlay_ack(generation, overlay_gen, false, None);
            return;
        }
        self.companion
            .update(|c| c.apply_bridge_overlay(next_state));
        let spec = self
            .companion
            .with_untracked(|c| c.overlay_render_spec(takeover_shortcut_display()));
        let dispatched = self.companion_runtime.with(|rt| {
            let Some(tx) = rt.inbound_tx.clone() else {
                return false;
            };
            rt.overlay.sync_with_ack(
                &spec,
                Some(Box::new(move |displayed, window_id| {
                    let _ = tx.send(CompanionInbound::OverlayAckReady {
                        generation,
                        overlay_generation: overlay_gen,
                        displayed,
                        window_id,
                    });
                })),
            );
            true
        });
        if !dispatched {
            self.send_overlay_ack(generation, overlay_gen, false, None);
        }
    }

    fn tick_companion(&self) {
        if !self.companion.with_untracked(|c| c.tier.is_active()) {
            return;
        }
        let now_ms = now_unix_ms();
        let (mut secure_input, mut outcome) = (true, super::CompanionTickOutcome::default());
        self.companion.update(|c| {
            secure_input = c.record_secure_input_probe(secure_input_state());
            let hid_idle = c.record_hid_sample(hid_idle_sample());
            outcome = c.tick(now_ms, hid_idle, secure_input);
        });
        if outcome.expired {
            self.revoke_companion(CompanionRevocationReason::IdleTimeout, None);
            return;
        }
        if outcome.overlay_changed {
            self.sync_native_overlay();
        }
        if outcome.should_refresh_host {
            self.send_active_companion_command(&CompanionBridgeCommand::CompanionTouchActivity);
        }
        // Keep Tier 1 `/mnt/term/selection` synced when clipboard changes and secure input is off.
        if !secure_input
            && let Some(sel) = self
                .companion_runtime
                .with(|rt| rt.poll_selection(false, false))
        {
            self.sync_companion_selection(sel);
        }
    }

    pub(super) fn sync_companion_selection(&self, sel: super::platform::SelectionPayload) {
        if self
            .companion_runtime
            .with(|rt| rt.record_clipboard_if_changed(&sel.clipboard_text))
        {
            self.send_active_companion_command(&CompanionBridgeCommand::CompanionSetSelection {
                clipboard_text: sel.clipboard_text,
                active_selection: sel.active_selection,
                source_app: sel.source_app,
                source_window_title: sel.source_window_title,
            });
        }
    }

    fn drain_local_companion(&self, local: LocalCompanionBridge) {
        let store = *self;
        self.stopping.update(|c| *c += 1);
        spawn_detached(async move {
            let _ = blocking(move || local.shutdown()).await;
            if untracked(|| store.stopping.try_get()).is_none() {
                return;
            }
            store.stopping.update(|c| *c = c.saturating_sub(1));
            if store.quitting.get_untracked() {
                store.try_finalize_quit_snapshot();
            }
            store.finish_shutdown();
        });
    }
}
