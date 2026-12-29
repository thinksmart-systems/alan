//! Isolated Linux Companion backend seam (`ADR-0076`, OpenSpec `define-alan-os-and-compositor-boundary`).
//!
//! Defines [`LinuxCompanionDriver`] and [`LinuxCompanionOverlay`] so `Alan.app` can prefer
//! `/mnt/sys/*` (`SysFsCompanionDriver`, Slice 4) when mounted and fall back to pure-Rust
//! Wayland/D-Bus (`DirectWaylandDriver`, Slice 3b) or fail-closed [`UnavailableLinuxDriver`]
//! without linking GTK4 C layer-shell bindings or altering macOS TCC paths.

#[cfg(target_os = "linux")]
mod layer_shell;
mod logind;
mod overlay_shm;
#[cfg(unix)]
pub(crate) mod sysfs;
mod wayland;
#[cfg(target_os = "linux")]
mod wayland_session;

use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{
    CompanionTccStatus, HidIdleSample, OverlayAckCallback, OverlayRenderSpec, PlatformAppSummary,
    SecureInputState, SelectionPayload, SystemRevocationEvent,
};

/// Owned Linux revocation watcher guard whose live `is_armed()` flag flips to `false` if the
/// underlying D-Bus/aP subscription ever terminates unexpectedly.
pub(crate) struct LinuxRevocationGuard {
    armed: Arc<AtomicBool>,
    _inner: Box<dyn Send + Sync>,
}

impl LinuxRevocationGuard {
    pub(crate) fn new(armed: Arc<AtomicBool>, inner: Box<dyn Send + Sync>) -> Self {
        Self {
            armed,
            _inner: inner,
        }
    }

    pub(crate) fn is_armed(&self) -> bool {
        self.armed.load(Ordering::Acquire)
    }
}

/// Owned Linux click-through presence overlay surface controller (`zwlr-layer-shell-v1` or
/// `/mnt/sys/security/ctl` native compositor overlay).
pub(crate) trait LinuxCompanionOverlay: Send {
    /// Synchronize the overlay render spec and confirm visibility asynchronously via `on_ack`.
    fn sync_with_ack(&mut self, spec: &OverlayRenderSpec, on_ack: Option<OverlayAckCallback>);

    /// Unconditionally hide and destroy the overlay surface on revocation or shutdown.
    fn hide_and_close(&mut self);
}

/// Pluggable Linux Companion OS driver (`SysFsCompanionDriver` or `DirectWaylandDriver`).
pub(crate) trait LinuxCompanionDriver: Send + Sync {
    /// Probe Linux capability posture (`LinuxSysFs`, `LinuxDirectWayland`, or `Unsupported`).
    fn probe_capabilities(&self) -> CompanionTccStatus;

    /// Report authoritative secure-input posture (generic Wayland MUST report `Unverifiable`).
    fn secure_input_state(&self) -> SecureInputState;

    /// Return elapsed human-presence idle duration paired with its provenance, if available.
    fn hid_idle_sample(&self) -> Option<HidIdleSample>;

    /// Enumerate visible desktop applications for the Tier 2 allowlist picker.
    fn list_running_apps(&self) -> Vec<PlatformAppSummary>;

    /// Read current clipboard / active selection snapshot when `secure_input_blocks` is false.
    fn read_selection_snapshot(
        &self,
        secure_input_blocks: bool,
        last_serial: &mut Option<isize>,
    ) -> Option<SelectionPayload>;

    /// Subscribe to OS screen-lock / sleep / session-resign events; returns `Some(guard)` when armed.
    fn install_revocation_monitor(
        &self,
        on_event: Arc<dyn Fn(SystemRevocationEvent) + Send + Sync>,
    ) -> Option<LinuxRevocationGuard>;

    /// Create a click-through presence overlay controller if supported by this Linux session.
    fn create_overlay_controller(&self) -> Option<Box<dyn LinuxCompanionOverlay>>;
}

/// Fail-closed fallback when neither `/mnt/sys/*` nor a supported Linux Wayland session is active.
pub(crate) struct UnavailableLinuxDriver;

impl LinuxCompanionDriver for UnavailableLinuxDriver {
    fn probe_capabilities(&self) -> CompanionTccStatus {
        CompanionTccStatus::unavailable()
    }

    fn secure_input_state(&self) -> SecureInputState {
        SecureInputState::Unverifiable
    }

    fn hid_idle_sample(&self) -> Option<HidIdleSample> {
        None
    }

    fn list_running_apps(&self) -> Vec<PlatformAppSummary> {
        Vec::new()
    }

    fn read_selection_snapshot(
        &self,
        _secure_input_blocks: bool,
        _last_serial: &mut Option<isize>,
    ) -> Option<SelectionPayload> {
        None
    }

    fn install_revocation_monitor(
        &self,
        _on_event: Arc<dyn Fn(SystemRevocationEvent) + Send + Sync>,
    ) -> Option<LinuxRevocationGuard> {
        None
    }

    fn create_overlay_controller(&self) -> Option<Box<dyn LinuxCompanionOverlay>> {
        None
    }
}

#[cfg(target_os = "linux")]
struct DirectWaylandDriver {
    wayland: Option<wayland_session::WaylandSessionClient>,
}

#[cfg(target_os = "linux")]
impl LinuxCompanionDriver for DirectWaylandDriver {
    fn probe_capabilities(&self) -> CompanionTccStatus {
        let logind_lock_guard = logind::probe_logind_available();
        let data_control = self
            .wayland
            .as_ref()
            .is_some_and(wayland_session::WaylandSessionClient::has_data_control);
        let layer_shell_overlay = layer_shell::probe_layer_shell_available();
        if !logind_lock_guard && !data_control && !layer_shell_overlay {
            return CompanionTccStatus::unavailable();
        }
        CompanionTccStatus::linux_direct_wayland(
            logind_lock_guard,
            data_control,
            layer_shell_overlay,
            false,
        )
    }

    fn secure_input_state(&self) -> SecureInputState {
        // Generic Wayland compositors cannot attest other clients' password fields.
        SecureInputState::Unverifiable
    }

    fn hid_idle_sample(&self) -> Option<HidIdleSample> {
        self.wayland
            .as_ref()
            .and_then(wayland_session::WaylandSessionClient::idle_sample)
            .or_else(logind::read_logind_idle_sample)
    }

    fn list_running_apps(&self) -> Vec<PlatformAppSummary> {
        self.wayland.as_ref().map_or_else(
            Vec::new,
            wayland_session::WaylandSessionClient::running_apps,
        )
    }

    fn read_selection_snapshot(
        &self,
        secure_input_blocks: bool,
        last_serial: &mut Option<isize>,
    ) -> Option<SelectionPayload> {
        if secure_input_blocks {
            return None;
        }
        self.wayland
            .as_ref()
            .and_then(|client| client.read_selection_snapshot(last_serial))
    }

    fn install_revocation_monitor(
        &self,
        on_event: Arc<dyn Fn(SystemRevocationEvent) + Send + Sync>,
    ) -> Option<LinuxRevocationGuard> {
        logind::install_logind_revocation_monitor(on_event)
    }

    fn create_overlay_controller(&self) -> Option<Box<dyn LinuxCompanionOverlay>> {
        layer_shell::LayerShellOverlay::try_new()
            .map(|overlay| Box::new(overlay) as Box<dyn LinuxCompanionOverlay>)
    }
}

#[cfg(not(target_os = "linux"))]
static UNAVAILABLE_DRIVER: UnavailableLinuxDriver = UnavailableLinuxDriver;

/// Select the active Linux Companion driver.
///
/// On Linux, prefers [`sysfs::SysFsCompanionDriver`] whenever `/srv/sys-security` is reachable
/// (upgrading automatically from Step 2 `niri` to Steps 3–4 `alan-comp`), then falls back to
/// pure-Rust [`DirectWaylandDriver`] (`zbus` `systemd-logind` + `zwlr-layer-shell-v1` +
/// `ext-{idle-notify,foreign-toplevel-list,data-control}-v1`), and finally fails closed to
/// [`UnavailableLinuxDriver`] in headless containers.
pub(crate) fn select_driver() -> &'static dyn LinuxCompanionDriver {
    #[cfg(target_os = "linux")]
    {
        static DRIVER: OnceLock<Box<dyn LinuxCompanionDriver>> = OnceLock::new();
        DRIVER
            .get_or_init(|| {
                if let Some(sysfs_driver) = sysfs::SysFsCompanionDriver::try_connect() {
                    return Box::new(sysfs_driver);
                }
                let wayland = wayland_session::WaylandSessionClient::try_connect();
                if wayland.is_some()
                    || logind::probe_logind_available()
                    || layer_shell::probe_layer_shell_available()
                {
                    Box::new(DirectWaylandDriver { wayland })
                } else {
                    Box::new(UnavailableLinuxDriver)
                }
            })
            .as_ref()
    }
    #[cfg(not(target_os = "linux"))]
    {
        &UNAVAILABLE_DRIVER
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::companion::{CompanionPlatformKind, HidIdleSource};

    struct MockOverlay {
        hidden: Arc<AtomicBool>,
        last_visible: Arc<AtomicBool>,
    }

    impl LinuxCompanionOverlay for MockOverlay {
        fn sync_with_ack(&mut self, spec: &OverlayRenderSpec, on_ack: Option<OverlayAckCallback>) {
            let displayed = spec.visible && spec.click_through && !spec.suspended_for_secure_input;
            self.last_visible.store(displayed, Ordering::SeqCst);
            if let Some(cb) = on_ack {
                cb(displayed, displayed.then_some(42));
            }
        }

        fn hide_and_close(&mut self) {
            self.last_visible.store(false, Ordering::SeqCst);
            self.hidden.store(true, Ordering::SeqCst);
        }
    }

    struct MockDirectWaylandDriver {
        hidden: Arc<AtomicBool>,
        last_visible: Arc<AtomicBool>,
    }

    impl LinuxCompanionDriver for MockDirectWaylandDriver {
        fn probe_capabilities(&self) -> CompanionTccStatus {
            CompanionTccStatus::linux_direct_wayland(true, true, true, false)
        }

        fn secure_input_state(&self) -> SecureInputState {
            SecureInputState::Unverifiable
        }

        fn hid_idle_sample(&self) -> Option<HidIdleSample> {
            Some(HidIdleSample {
                idle_secs: 4.0,
                source: HidIdleSource::WaylandExtIdle,
            })
        }

        fn list_running_apps(&self) -> Vec<PlatformAppSummary> {
            vec![PlatformAppSummary {
                id: "systems.thinksmart.cadio".into(),
                bundle_id: Some("systems.thinksmart.cadio".into()),
                display_name: "Cadio".into(),
                pid: Some(1234),
            }]
        }

        fn read_selection_snapshot(
            &self,
            secure_input_blocks: bool,
            last_serial: &mut Option<isize>,
        ) -> Option<SelectionPayload> {
            if secure_input_blocks || *last_serial == Some(7) {
                return None;
            }
            *last_serial = Some(7);
            Some(SelectionPayload {
                clipboard_text: Some("hello wayland".into()),
                active_selection: None,
                source_app: Some("cadio".into()),
                source_window_title: None,
            })
        }

        fn install_revocation_monitor(
            &self,
            on_event: Arc<dyn Fn(SystemRevocationEvent) + Send + Sync>,
        ) -> Option<LinuxRevocationGuard> {
            on_event(SystemRevocationEvent::ScreenLocked);
            Some(LinuxRevocationGuard::new(
                Arc::new(AtomicBool::new(true)),
                Box::new(()),
            ))
        }

        fn create_overlay_controller(&self) -> Option<Box<dyn LinuxCompanionOverlay>> {
            Some(Box::new(MockOverlay {
                hidden: Arc::clone(&self.hidden),
                last_visible: Arc::clone(&self.last_visible),
            }))
        }
    }

    #[test]
    fn unavailable_linux_driver_fails_closed_across_every_surface() {
        let driver = UnavailableLinuxDriver;
        let caps = driver.probe_capabilities();
        assert!(!caps.platform_supported);
        assert_eq!(caps.platform, CompanionPlatformKind::Unsupported);
        assert!(!caps.has_native_overlay());
        assert_eq!(driver.secure_input_state(), SecureInputState::Unverifiable);
        assert_eq!(driver.hid_idle_sample(), None);
        assert!(driver.list_running_apps().is_empty());

        let mut serial = None;
        assert_eq!(driver.read_selection_snapshot(false, &mut serial), None);
        assert!(
            driver
                .install_revocation_monitor(Arc::new(|_| {}))
                .is_none()
        );
        assert!(driver.create_overlay_controller().is_none());
    }

    #[test]
    fn selected_linux_driver_always_reports_unverifiable_without_compositor_attestation() {
        let driver = select_driver();
        assert_eq!(driver.secure_input_state(), SecureInputState::Unverifiable);
        let caps = driver.probe_capabilities();
        assert!(matches!(
            caps.platform,
            CompanionPlatformKind::Unsupported | CompanionPlatformKind::LinuxDirectWayland { .. }
        ));
    }

    #[test]
    fn linux_driver_contract_delivers_revocation_selection_and_click_through_overlay_ack() {
        let hidden = Arc::new(AtomicBool::new(false));
        let last_visible = Arc::new(AtomicBool::new(false));
        let driver = MockDirectWaylandDriver {
            hidden: Arc::clone(&hidden),
            last_visible: Arc::clone(&last_visible),
        };

        let caps = driver.probe_capabilities();
        assert!(caps.platform_supported);
        assert!(caps.has_native_overlay());
        assert_eq!(driver.secure_input_state(), SecureInputState::Unverifiable);
        assert_eq!(
            driver.hid_idle_sample().map(|s| s.source),
            Some(HidIdleSource::WaylandExtIdle)
        );
        assert_eq!(driver.list_running_apps().len(), 1);

        let mut serial = None;
        assert_eq!(driver.read_selection_snapshot(true, &mut serial), None);
        assert!(driver.read_selection_snapshot(false, &mut serial).is_some());
        assert_eq!(driver.read_selection_snapshot(false, &mut serial), None);

        let events = Arc::new(Mutex::new(Vec::new()));
        let events_cb = Arc::clone(&events);
        let guard = driver.install_revocation_monitor(Arc::new(move |ev| {
            if let Ok(mut list) = events_cb.lock() {
                list.push(ev);
            }
        }));
        assert!(guard.as_ref().is_some_and(LinuxRevocationGuard::is_armed));
        assert_eq!(
            events.lock().map(|g| g.clone()).unwrap_or_default(),
            vec![SystemRevocationEvent::ScreenLocked]
        );

        let mut overlay = driver
            .create_overlay_controller()
            .unwrap_or_else(|| unreachable!("mock driver provides overlay"));
        let acked = Arc::new(Mutex::new(None));
        let acked_cb = Arc::clone(&acked);
        overlay.sync_with_ack(
            &OverlayRenderSpec {
                visible: true,
                click_through: true,
                suspended_for_secure_input: false,
                ..OverlayRenderSpec::default()
            },
            Some(Box::new(move |displayed, wid| {
                if let Ok(mut slot) = acked_cb.lock() {
                    *slot = Some((displayed, wid));
                }
            })),
        );
        assert!(last_visible.load(Ordering::SeqCst));
        assert_eq!(acked.lock().ok().and_then(|g| *g), Some((true, Some(42))));

        overlay.hide_and_close();
        assert!(hidden.load(Ordering::SeqCst));
        assert!(!last_visible.load(Ordering::SeqCst));
    }

    #[test]
    fn linux_wayland_tier2_validation_and_session_unverified_opt_in_fail_closed() {
        use std::path::PathBuf;

        use crate::companion::{
            CompanionRevocationReason, CompanionState, CompanionTier, CompanionTransport,
        };

        let target = CompanionTransport::LocalUnix {
            boot_id: "boot-linux-1".into(),
            runtime_dir: PathBuf::from("/tmp/alan-linux-test"),
            label: "Local Linux".into(),
        };

        // DirectWayland without layer-shell overlay fails closed for Tier 2 with Linux message.
        let mut state = CompanionState {
            tcc: CompanionTccStatus::linux_direct_wayland(true, true, false, false),
            ..CompanionState::default()
        };
        assert!(state.tcc.platform_supported);
        assert!(!state.tcc.has_native_overlay());
        let err = state
            .validate_activation(CompanionTier::Tier2Interactive, Some(&target))
            .err()
            .unwrap_or_default();
        assert!(err.contains("Linux Wayland"), "unexpected error: {err}");

        // With layer-shell overlay + explicit allowlisted app, Tier 2 validates cleanly.
        state.tcc = CompanionTccStatus::linux_direct_wayland(true, true, true, false);
        assert!(state.tcc.has_native_overlay());
        assert!(state.toggle_app("systems.thinksmart.cadio", true).is_ok());
        let allowed = state
            .validate_activation(CompanionTier::Tier2Interactive, Some(&target))
            .unwrap_or_default();
        assert_eq!(allowed, vec!["systems.thinksmart.cadio".to_string()]);

        // Under Unverifiable, active Tier 2 overlay starts suspended fail-closed until per-session
        // opt-in is enabled, and re-suspends immediately on disable or revocation.
        state.secure_input_state = SecureInputState::Unverifiable;
        state.apply_activated(
            "linux-session-1".into(),
            CompanionTier::Tier2Interactive,
            target,
            "2026-12-29T01:30:00Z".into(),
            900,
            1_700_000_000_000,
            true,
        );
        assert!(state.overlay.suspended_for_secure_input);
        assert!(!state.overlay.effective_visible(state.tier));

        assert!(state.set_allow_unverified_wayland_session(true));
        assert!(state.allow_unverified_wayland_session);
        assert!(!state.overlay.suspended_for_secure_input);
        assert!(state.overlay.effective_visible(state.tier));

        // Positive Active secure input still hard-blocks even when session opt-in is true.
        assert!(state.record_secure_input_probe(SecureInputState::Active));

        state.apply_revoked(
            CompanionRevocationReason::ScreenLocked,
            None,
            "2026-12-29T01:35:00Z".into(),
        );
        assert!(!state.allow_unverified_wayland_session);
    }

    #[test]
    fn store_clears_pending_unverified_opt_in_on_takeover_and_lock_sleep_while_off() {
        use nsh_core::prelude::view;

        use crate::agent_bridge::install_agent_bridge;
        use crate::companion::bridge::CompanionInbound;
        use crate::state::Store;

        let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            install_agent_bridge(store);
            (view(), store)
        });

        harness.with_agent(move |_| {
            // Enable session opt-in while Companion is still Off, then press Takeover.
            store.set_allow_unverified_wayland_session(true);
            assert!(
                store
                    .companion
                    .with_untracked(|c| c.allow_unverified_wayland_session)
            );
            store.trigger_companion_takeover("test takeover while off");
            assert!(
                !store
                    .companion
                    .with_untracked(|c| c.allow_unverified_wayland_session)
            );
            assert!(
                store
                    .companion
                    .with_untracked(|c| c.last_revocation.is_none())
            );

            // Re-enable while Off, then deliver lock/sleep/monitor-lost SystemRevocation events.
            store.companion.update(|c| c.screen_lock_guard_armed = true);
            for event in [
                SystemRevocationEvent::ScreenLocked,
                SystemRevocationEvent::SystemWillSleep,
                SystemRevocationEvent::MonitorLost,
            ] {
                store.set_allow_unverified_wayland_session(true);
                assert!(
                    store
                        .companion
                        .with_untracked(|c| c.allow_unverified_wayland_session)
                );
                store.handle_companion_inbound(CompanionInbound::SystemRevocation(event));
                assert!(
                    !store
                        .companion
                        .with_untracked(|c| c.allow_unverified_wayland_session)
                );
            }
            assert!(
                !store
                    .companion
                    .with_untracked(|c| c.screen_lock_guard_armed)
            );
        });
    }

    #[test]
    fn store_propagates_primary_selection_only_updates_and_clears_to_host() {
        use nsh_core::prelude::view;

        use crate::agent_bridge::install_agent_bridge;
        use crate::companion::bridge::CompanionBridgeCommand;
        use crate::state::Store;

        let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            install_agent_bridge(store);
            (view(), store)
        });

        harness.with_agent(move |_| {
            // 1. Primary-only selection with empty clipboard must propagate.
            store.sync_companion_selection(SelectionPayload {
                clipboard_text: None,
                active_selection: Some("primary-initial".into()),
                source_app: None,
                source_window_title: None,
            });
            // 2. Identical snapshot must be deduplicated.
            store.sync_companion_selection(SelectionPayload {
                clipboard_text: None,
                active_selection: Some("primary-initial".into()),
                source_app: None,
                source_window_title: None,
            });
            // 3. Changing primary selection while clipboard stays unchanged must propagate.
            store.sync_companion_selection(SelectionPayload {
                clipboard_text: None,
                active_selection: Some("primary-updated".into()),
                source_app: None,
                source_window_title: None,
            });
            // 4. Clearing primary selection must propagate.
            store.sync_companion_selection(SelectionPayload::default());

            let sent = store
                .companion_runtime
                .with(|rt| rt.test_sent_commands.clone());
            assert_eq!(sent.len(), 3);
            assert!(matches!(
                &sent[0],
                CompanionBridgeCommand::CompanionSetSelection {
                    clipboard_text: None,
                    active_selection: Some(s),
                    ..
                } if s == "primary-initial"
            ));
            assert!(matches!(
                &sent[1],
                CompanionBridgeCommand::CompanionSetSelection {
                    clipboard_text: None,
                    active_selection: Some(s),
                    ..
                } if s == "primary-updated"
            ));
            assert!(matches!(
                &sent[2],
                CompanionBridgeCommand::CompanionSetSelection {
                    clipboard_text: None,
                    active_selection: None,
                    ..
                }
            ));
        });
    }
}
