//! Headless unit & bridge tests for Primary-Mac Two-Tier Companion (`/mnt/term`, Task 3.1 & 3.2).
//!
//! Covers Tier 1/Tier 2 activation, macOS TCC status gating & Linux non-blocking fallback,
//! prohibited primary-Mac shell/credential blocking, click-through overlay state & secure-input
//! automatic suspension, configurable idle timeout (human presence vs agent traffic), screen
//! lock/sleep revocation, global Takeover shortcut parsing & immediate teardown, and headless
//! Settings → Companion UI + `nsh-agent/0.3` semantic control sync.
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "unit tests fail fast on unexpected state"
)]

use std::path::PathBuf;

use nsh_core::desktop::Shortcut;
use nsh_core::prelude::view;
use nsh_ui_sdk::AgentChoice;
use nsh_ui_sdk::nsh_ui_agent::{AgentSnapshotOptions, AgentStep};
use serde_json::{Value, json};

use super::bridge::{
    BridgeOverlayWire, BridgePointWire, BridgeTccPayload, CompanionBridgeCommand,
    CompanionBridgeEvent, encode_bridge_command, parse_bridge_event_line, parse_bridge_tier,
};
use super::platform::{PlatformAppSummary, PresenceOverlayController};
use super::*;
use crate::agent_bridge::{ids, install_agent_bridge};
use crate::remote::{PairedPeerDto, RemoteAttachPhase};
use crate::state::{Link, SettingsTab, Store};
use crate::worker::Update;

fn local_transport() -> CompanionTransport {
    CompanionTransport::LocalUnix {
        boot_id: "boot-local-1".into(),
        runtime_dir: PathBuf::from("/tmp/alan-local-test"),
        label: "Local Workstation".into(),
    }
}

fn remote_transport() -> CompanionTransport {
    CompanionTransport::IrohQuic {
        boot_id: "boot-remote-macmini".into(),
        peer_id: "peer-macmini-1234".into(),
        device_label: "Mac Mini Workstation".into(),
        transport_path: "direct".into(),
    }
}

#[test]
fn mode_b_default_two_tier_tcc_gating_and_linux_unavailable_are_truthful() {
    let mut state = CompanionState::default();
    // Mode B default: Companion is Off, /mnt/term unmounted, default 15-min idle timeout.
    assert_eq!(state.tier, CompanionTier::Off);
    assert!(!state.tier.is_active());
    assert_eq!(state.idle_timeout_secs, DEFAULT_IDLE_TIMEOUT_SECS);
    assert!(!state.overlay.effective_visible(state.tier));

    // Activation fails closed when no Workstation attachment is available.
    let err = state
        .validate_activation(CompanionTier::Tier1ReadOnly, None)
        .expect_err("must require live Workstation attachment");
    assert!(err.contains("No live local or remote Workstation Host"));

    // On Linux/non-macOS, TCC is truthfully Unavailable (non-blocking for Tier 1, gated for Tier 2).
    state.tcc = CompanionTccStatus::unavailable();
    assert!(!state.tcc.platform_supported);
    assert_eq!(state.tcc.screen_recording, TccPermissionState::Unavailable);
    assert_eq!(state.tcc.accessibility, TccPermissionState::Unavailable);
    assert!(
        state
            .validate_activation(CompanionTier::Tier1ReadOnly, Some(&local_transport()))
            .is_ok(),
        "Tier 1 selection/status stays available without crashing on Linux"
    );
    let linux_t2 = state
        .validate_activation(CompanionTier::Tier2Interactive, Some(&local_transport()))
        .expect_err("Tier 2 requires macOS TCC");
    assert!(linux_t2.contains("macOS"));

    // On macOS, missing either Screen Recording or Accessibility blocks Tier 2 fail-closed.
    state.tcc = CompanionTccStatus::macos(true, false);
    assert!(!state.tcc.can_activate_tier2());
    let missing_ax = state
        .validate_activation(CompanionTier::Tier2Interactive, Some(&remote_transport()))
        .expect_err("missing Accessibility TCC must fail closed");
    assert!(missing_ax.contains("Accessibility"));

    state.tcc = CompanionTccStatus::macos(false, true);
    let missing_sr = state
        .validate_activation(CompanionTier::Tier2Interactive, Some(&remote_transport()))
        .expect_err("missing Screen Recording TCC must fail closed");
    assert!(missing_sr.contains("Screen Recording"));

    // Even with both TCC grants, Tier 2 requires explicit per-app allowlist selection.
    state.tcc = CompanionTccStatus::macos(true, true);
    assert!(state.tcc.can_activate_tier2());
    let empty_allowlist = state
        .validate_activation(CompanionTier::Tier2Interactive, Some(&remote_transport()))
        .expect_err("Tier 2 must require at least one allowlisted app");
    assert!(empty_allowlist.contains("allowed app"));

    // Adding an allowed app unlocks Tier 2 cleanly.
    state
        .toggle_app("com.apple.TextEdit", true)
        .expect("allow TextEdit");
    let apps = state
        .validate_activation(CompanionTier::Tier2Interactive, Some(&remote_transport()))
        .expect("Tier 2 valid with TCC + explicit allowlist");
    assert_eq!(apps, vec!["com.apple.TextEdit".to_string()]);
}

#[test]
fn prohibited_shells_terminals_keychain_and_system_settings_are_structurally_blocked() {
    let mut state = CompanionState::default();
    state.merge_discovered_apps(vec![
        PlatformAppSummary {
            id: "com.apple.TextEdit".into(),
            bundle_id: Some("com.apple.TextEdit".into()),
            display_name: "TextEdit".into(),
            pid: Some(101),
        },
        PlatformAppSummary {
            id: "com.apple.Terminal".into(),
            bundle_id: Some("com.apple.Terminal".into()),
            display_name: "Terminal".into(),
            pid: Some(102),
        },
        PlatformAppSummary {
            id: "com.mitchellh.ghostty".into(),
            bundle_id: Some("com.mitchellh.ghostty".into()),
            display_name: "Ghostty".into(),
            pid: Some(103),
        },
        PlatformAppSummary {
            id: "com.apple.keychainaccess".into(),
            bundle_id: Some("com.apple.keychainaccess".into()),
            display_name: "Keychain Access".into(),
            pid: Some(104),
        },
        PlatformAppSummary {
            id: "com.1password.1password".into(),
            bundle_id: Some("com.1password.1password".into()),
            display_name: "1Password".into(),
            pid: Some(105),
        },
        PlatformAppSummary {
            id: "com.apple.systempreferences".into(),
            bundle_id: Some("com.apple.systempreferences".into()),
            display_name: "System Settings".into(),
            pid: Some(106),
        },
        PlatformAppSummary {
            id: "systems.thinksmart.cadio".into(),
            bundle_id: Some("systems.thinksmart.cadio".into()),
            display_name: "Cadio".into(),
            pid: Some(107),
        },
    ]);

    for blocked in [
        "com.apple.Terminal",
        "com.mitchellh.ghostty",
        "com.apple.keychainaccess",
        "com.1password.1password",
        "com.apple.systempreferences",
        "zsh",
        "bash",
        "ssh",
    ] {
        assert!(
            state.toggle_app(blocked, true).is_err(),
            "prohibited app `{blocked}` must fail closed"
        );
        assert!(
            state.add_custom_app(blocked).is_err(),
            "custom prohibited app `{blocked}` must fail closed"
        );
    }

    assert!(state.allowlisted_app_ids().is_empty());
    assert!(state.toggle_app("com.apple.TextEdit", true).unwrap());
    assert!(state.toggle_app("systems.thinksmart.cadio", true).unwrap());
    assert_eq!(
        state.allowlisted_app_ids(),
        vec![
            "com.apple.TextEdit".to_string(),
            "systems.thinksmart.cadio".to_string()
        ]
    );
    let cadio = state
        .apps
        .iter()
        .find(|a| a.id == "systems.thinksmart.cadio")
        .expect("cadio discovered");
    assert_eq!(cadio.driver_label, "nsh-agent/0.3");
}

#[test]
fn click_through_overlay_auto_suspends_on_secure_input_and_cleans_up_on_revoke() {
    let mut state = CompanionState {
        tcc: CompanionTccStatus::macos(true, true),
        ..Default::default()
    };
    state.toggle_app("com.apple.TextEdit", true).unwrap();

    // Activate Tier 2 with secure input off -> click-through overlay visible.
    let t0 = 1_700_000_000_000i64;
    state.apply_activated(
        "companion-1".into(),
        CompanionTier::Tier2Interactive,
        remote_transport(),
        "2026-12-24T08:15:00Z".into(),
        900,
        t0,
        false,
    );
    let mut controller = PresenceOverlayController::new();
    controller.sync(&state.overlay_render_spec("⌃⌥⇧⎋".into()));
    assert!(controller.last_spec().visible);
    assert!(controller.last_spec().click_through);
    assert!(!controller.last_spec().suspended_for_secure_input);

    // Bridge actuation event updates active app, action, and cursor target while staying click-through.
    state.apply_bridge_overlay(
        BridgeOverlayWire {
            enabled: true,
            visible: true,
            click_through: false, // Even a buggy wire payload must be clamped click_through=true
            suspended_for_secure_input: false,
            active_app_id: Some("com.apple.TextEdit".into()),
            active_action: Some("click(400, 300)".into()),
            cursor_target: Some(BridgePointWire { x: 400, y: 300 }),
            generation: 2,
        }
        .into(),
    );
    controller.sync(&state.overlay_render_spec("⌃⌥⇧⎋".into()));
    assert!(controller.last_spec().visible);
    assert!(controller.last_spec().click_through);
    assert_eq!(controller.last_spec().cursor_target, Some((400, 300)));

    // Secure input detected -> overlay suspends automatically without revoking companion session.
    let outcome = state.tick(t0 + 2_000, Some(5.0), true);
    assert!(outcome.overlay_changed);
    assert!(!outcome.expired);
    assert!(state.overlay.suspended_for_secure_input);
    assert!(!state.overlay.effective_visible(state.tier));
    controller.sync(&state.overlay_render_spec("⌃⌥⇧⎋".into()));
    assert!(!controller.last_spec().visible);
    assert!(controller.last_spec().suspended_for_secure_input);

    // Secure input ends -> overlay automatically resumes while Tier 2 remains active.
    let resumed = state.tick(t0 + 4_000, Some(7.0), false);
    assert!(resumed.overlay_changed);
    assert!(state.overlay.effective_visible(state.tier));
    controller.sync(&state.overlay_render_spec("⌃⌥⇧⎋".into()));
    assert!(controller.last_spec().visible);

    // Revocation hides and destroys the overlay unconditionally.
    state.apply_revoked(
        CompanionRevocationReason::Takeover,
        Some("global shortcut".into()),
        "2026-12-24T08:00:10Z".into(),
    );
    controller.hide_and_close();
    assert!(!controller.last_spec().visible);
    assert_eq!(state.tier, CompanionTier::Off);
}

#[test]
fn idle_timeout_extends_only_on_human_presence_and_expires_deterministically() {
    let mut state = CompanionState::default();
    state.set_idle_timeout_secs(300).unwrap(); // 5 minutes configured
    let t0 = 1_700_000_000_000i64;
    state.apply_activated(
        "companion-2".into(),
        CompanionTier::Tier1ReadOnly,
        local_transport(),
        "2026-12-24T08:05:00Z".into(),
        300,
        t0,
        false,
    );
    assert_eq!(state.remaining_idle_secs, 300);
    assert_eq!(format_countdown(300), "05:00");
    assert_eq!(format_countdown(3665), "01:01:05");

    // 100 seconds pass with monotonically increasing HID idle time (no human input; agent
    // traffic does not drop hardware HID idle time) -> countdown drops, host NOT refreshed.
    let tick1 = state.tick(t0 + 100_000, Some(100.0), false);
    assert!(!tick1.expired);
    assert!(!tick1.should_refresh_host);
    assert_eq!(state.remaining_idle_secs, 200);

    // Human moves mouse / presses key (hardware HID idle drops to 0.2s) -> lease extends to 300s!
    let tick2 = state.tick(t0 + 110_000, Some(0.2), false);
    assert!(!tick2.expired);
    assert!(tick2.should_refresh_host);
    assert_eq!(state.remaining_idle_secs, 300);

    // 300 seconds pass with no further human HID activity -> idle timeout fires immediately.
    let tick3 = state.tick(t0 + 410_000, Some(300.2), false);
    assert!(tick3.expired);
    assert!(!tick3.should_refresh_host);
    assert_eq!(state.remaining_idle_secs, 0);
}

#[test]
fn global_takeover_shortcut_and_bridge_jsonl_codec_round_trip() {
    assert!(
        Shortcut::parse(TAKEOVER_SHORTCUT_SPEC, true).is_ok(),
        "Takeover shortcut must parse for macOS"
    );
    assert!(
        Shortcut::parse(TAKEOVER_SHORTCUT_SPEC, false).is_ok(),
        "Takeover shortcut must parse for Linux"
    );

    let encoded = encode_bridge_command(&CompanionBridgeCommand::CompanionActivate {
        request_id: Some(7),
        tier: "tier2".into(),
        idle_timeout_secs: 900,
        allow_apps: vec!["com.apple.TextEdit".into()],
        device_label: Some("MacBook Pro".into()),
        tcc: BridgeTccPayload {
            screen_recording: true,
            accessibility: true,
        },
        overlay_connected: true,
        overlay_owner_pid: Some(4242),
        selection: None,
    })
    .expect("encode command");
    assert!(encoded.ends_with('\n'));
    let parsed_cmd: Value = serde_json::from_str(encoded.trim()).unwrap();
    assert_eq!(parsed_cmd["op"], "companion_activate");
    assert_eq!(parsed_cmd["tier"], "tier2");
    assert_eq!(parsed_cmd["overlay_connected"], true);
    assert_eq!(parsed_cmd["overlay_owner_pid"], 4242);

    let set_ov = encode_bridge_command(&CompanionBridgeCommand::CompanionSetOverlayWindow {
        owner_pid: Some(4242),
        window_id: Some(9001),
    })
    .expect("encode set_overlay_window");
    let parsed_ov: Value = serde_json::from_str(set_ov.trim()).unwrap();
    assert_eq!(parsed_ov["op"], "companion_set_overlay_window");
    assert_eq!(parsed_ov["owner_pid"], 4242);
    assert_eq!(parsed_ov["window_id"], 9001);

    let ready_ev = parse_bridge_event_line(
        r#"{"type":"companion_ready","session_id":"companion-7","tier":"tier2_interactive","transport":"iroh_quic","lease_expires_at":"2026-12-24T08:15:00Z","idle_timeout_secs":900,"allowlisted_apps":["com.apple.TextEdit"]}"#,
    )
    .expect("parse companion_ready");
    match ready_ev {
        CompanionBridgeEvent::CompanionReady {
            session_id,
            tier,
            transport,
            idle_timeout_secs,
            allowlisted_apps,
            ..
        } => {
            assert_eq!(session_id, "companion-7");
            assert_eq!(parse_bridge_tier(&tier), CompanionTier::Tier2Interactive);
            assert_eq!(transport, "iroh_quic");
            assert_eq!(idle_timeout_secs, 900);
            assert_eq!(allowlisted_apps, vec!["com.apple.TextEdit".to_string()]);
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // Unrelated proxy lines (e.g. remote_ready) are cleanly ignored by companion event parser.
    assert!(parse_bridge_event_line(r#"{"type":"remote_ready","peer_id":"x"}"#).is_none());

    // OwnerCompanion paired peer role renders cleanly in Settings → Remote.
    let peer = PairedPeerDto {
        peer_id: "peer-mbp".into(),
        device_label: "MacBook Pro".into(),
        relay_url: None,
        direct_addrs: Vec::new(),
        paired_at: String::new(),
        last_seen_at: None,
        role: "owner_companion".into(),
    };
    assert_eq!(peer.role_label(), "Owner Companion");
}

#[test]
fn headless_settings_companion_ui_controls_screen_lock_takeover_and_detach_revocation() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install_agent_bridge(store);
        (view(), store)
    });

    harness.with_agent(move |_| {
        assert_eq!(
            SettingsTab::from_wire("companion"),
            Some(SettingsTab::Companion)
        );
        assert!(
            SettingsTab::agent_items()
                .iter()
                .any(|item| item.value == "companion" && item.label == "Companion")
        );

        // Seed a live remote attachment and reveal Settings → Companion.
        let mut remote_inst = crate::agent_bridge::tests::mock_live_instance(
            "remote-boot-macmini",
            "/agent/10",
            "/agent/10",
        );
        remote_inst.project_name = Some("Mac Mini (remote)".into());
        store.instances.set(vec![remote_inst]);
        store.focus.set(Some("remote-boot-macmini".into()));
        store.remote.update(|r| {
            r.apply_attach_ready(
                "peer-macmini",
                "Mac Mini",
                "remote-boot-macmini".into(),
                "lease-42".into(),
                10,
                "direct".into(),
            );
        });
        assert!(matches!(
            store.resolve_companion_target(),
            Some(CompanionTransport::IrohQuic {
                ref device_label,
                ..
            }) if device_label == "Mac Mini"
        ));

        store.settings_open.set(true);
        store.settings_tab.set(SettingsTab::Companion);
    });

    harness.with_agent(move |registry| {
        // Render Settings → Companion and top-bar companion pill headlessly.
        let _settings_view = crate::settings::render_page(store);
        let _pill_view = crate::desktop::bar(store);

        let snap_for = |id: &str| {
            registry
                .snapshot(&AgentSnapshotOptions {
                    include_off_page: Some(true),
                    limit: Some(0),
                    ..Default::default()
                })
                .into_iter()
                .find(|c| {
                    c.r#ref == id
                        || crate::agent_bridge::resolve_control_id(registry, &c.r#ref).as_deref()
                            == Some(id)
                        || c.state.get("id").and_then(Value::as_str) == Some(id)
                })
                .unwrap_or_else(|| panic!("companion control `{id}` registered"))
        };

        let status_initial = snap_for(ids::SETTINGS_COMPANION_STATUS);
        assert_eq!(status_initial.state.get("tier"), Some(&json!("off")));
        assert_eq!(status_initial.state.get("active"), Some(&json!(false)));
        assert_eq!(
            status_initial.state.get("idle_timeout_secs"),
            Some(&json!(900))
        );

        // Activate Tier 2 state (simulating bridge CompanionReady) and check status + overlay.
        store.companion.update(|c| {
            c.tcc = CompanionTccStatus::macos(true, true);
            c.toggle_app("com.apple.TextEdit", true).unwrap();
            c.apply_activated(
                "companion-9".into(),
                CompanionTier::Tier2Interactive,
                remote_transport(),
                "2026-12-24T08:15:00Z".into(),
                900,
                1_700_000_000_000,
                false,
            );
        });
        let status_active = snap_for(ids::SETTINGS_COMPANION_STATUS);
        assert_eq!(status_active.state.get("tier"), Some(&json!("tier2")));
        assert_eq!(status_active.state.get("active"), Some(&json!(true)));
        assert_eq!(
            status_active.state.get("transport"),
            Some(&json!("iroh_quic"))
        );
        assert_eq!(
            status_active.state.get("overlay_visible"),
            Some(&json!(true))
        );
        assert_eq!(
            status_active.state.get("overlay_click_through"),
            Some(&json!(true))
        );

        // Trigger Takeover via semantic Takeover button control -> immediate revocation & overlay off.
        let takeover_ref = snap_for(ids::SETTINGS_COMPANION_TAKEOVER).r#ref;
        let res = registry.act(&[AgentStep::new(&takeover_ref, "press")], None);
        assert!(res[0].ok);
        let status_after_takeover = snap_for(ids::SETTINGS_COMPANION_STATUS);
        assert_eq!(status_after_takeover.state.get("tier"), Some(&json!("off")));
        assert_eq!(
            status_after_takeover.state.get("overlay_visible"),
            Some(&json!(false))
        );
        assert_eq!(
            status_after_takeover.state.get("last_revocation_reason"),
            Some(&json!("takeover"))
        );
        // Remote Workstation attachment and Workstreams remain completely unaffected by Takeover!
        assert!(matches!(
            store.remote.with_untracked(|r| r
                .attachment_for_peer("peer-macmini")
                .map(|a| a.phase.clone())),
            Some(RemoteAttachPhase::Attached { .. })
        ));
        assert!(
            store
                .instances
                .with_untracked(|list| list[0].link == Link::Live)
        );

        // Re-activate over remote-boot-macmini and verify screen lock / Update::Lost revokes immediately.
        store.companion.update(|c| {
            c.apply_activated(
                "companion-10".into(),
                CompanionTier::Tier1ReadOnly,
                CompanionTransport::IrohQuic {
                    boot_id: "remote-boot-macmini".into(),
                    peer_id: "peer-macmini".into(),
                    device_label: "Mac Mini".into(),
                    transport_path: "direct".into(),
                },
                "2026-12-24T08:15:00Z".into(),
                900,
                1_700_000_000_000,
                false,
            );
        });
        store.revoke_companion(
            CompanionRevocationReason::ScreenLocked,
            Some("macOS screen locked".into()),
        );
        assert_eq!(
            snap_for(ids::SETTINGS_COMPANION_STATUS)
                .state
                .get("last_revocation_reason"),
            Some(&json!("screen_locked"))
        );

        // Attachment drop (`Update::Lost`) immediately revokes companion targeting that boot.
        store.companion.update(|c| {
            c.apply_activated(
                "companion-11".into(),
                CompanionTier::Tier1ReadOnly,
                CompanionTransport::IrohQuic {
                    boot_id: "remote-boot-macmini".into(),
                    peer_id: "peer-macmini".into(),
                    device_label: "Mac Mini".into(),
                    transport_path: "direct".into(),
                },
                "2026-12-24T08:15:00Z".into(),
                900,
                1_700_000_000_000,
                false,
            );
        });
        store.apply_batch(vec![Update::Lost {
            key: "remote-boot-macmini".into(),
            reason: "connection dropped".into(),
        }]);
        assert_eq!(
            store.companion.with_untracked(|c| c.tier),
            CompanionTier::Off
        );
        assert_eq!(
            snap_for(ids::SETTINGS_COMPANION_STATUS)
                .state
                .get("last_revocation_reason"),
            Some(&json!("target_detached"))
        );

        // Regression: failed re-activation while active resets tier to Off, hides overlay,
        // and surfaces error instead of leaving stale active UI / stuck overlay.
        store.companion.update(|c| {
            c.tcc = CompanionTccStatus::macos(true, true);
            c.toggle_app("com.apple.TextEdit", true).unwrap();
            c.apply_activated(
                "companion-12".into(),
                CompanionTier::Tier2Interactive,
                CompanionTransport::IrohQuic {
                    boot_id: "remote-boot-macmini".into(),
                    peer_id: "peer-macmini".into(),
                    device_label: "Mac Mini".into(),
                    transport_path: "direct".into(),
                },
                "2026-12-24T08:15:00Z".into(),
                900,
                1_700_000_000_000,
                false,
            );
        });
        // Re-link remote instance & attachment cleanly, but with no live entry in
        // `store.remote_proxies` so switching to Tier 1 fails on send.
        store.instances.update(|list| {
            list[0].link = Link::Live;
        });
        store.remote.update(|r| {
            r.apply_attach_ready(
                "peer-macmini",
                "Mac Mini",
                "remote-boot-macmini".into(),
                "lease-43".into(),
                10,
                "direct".into(),
            );
        });
        store.activate_companion(CompanionTier::Tier1ReadOnly);
        assert_eq!(
            store.companion.with_untracked(|c| c.tier),
            CompanionTier::Off
        );
        assert!(
            store
                .companion
                .with_untracked(|c| !c.overlay.effective_visible(c.tier))
        );
        assert!(store.companion.with_untracked(|c| {
            c.last_error
                .as_deref()
                .is_some_and(|e| e.contains("not connected"))
        }));
    });
}

#[test]
fn overlay_screen_selection_falls_back_when_unfocused_and_maps_multimonitor_cg_points() {
    use super::platform::{
        ScreenFrame, cg_point_to_overlay_view_point, select_overlay_screen_index,
    };

    // Primary 1440x900 at (0, 0); secondary 1920x1080 to the right (top-aligned: origin y = -180);
    // tertiary 1920x1080 to the left (bottom-aligned: origin x = -1920, y = 0).
    let primary = ScreenFrame {
        origin_x: 0.0,
        origin_y: 0.0,
        width: 1440.0,
        height: 900.0,
    };
    let right = ScreenFrame {
        origin_x: 1440.0,
        origin_y: -180.0,
        width: 1920.0,
        height: 1080.0,
    };
    let left = ScreenFrame {
        origin_x: -1920.0,
        origin_y: 0.0,
        width: 1920.0,
        height: 1080.0,
    };
    let screens = [primary, right, left];

    // When Alan.app is backgrounded (`main_screen_idx == None`) and no cursor target is present,
    // overlay still falls back to primary screen 0 instead of failing to render.
    assert_eq!(select_overlay_screen_index(&screens, None, None), Some(0));
    assert_eq!(
        select_overlay_screen_index(&screens, None, Some(1)),
        Some(1)
    );

    // Primary screen CG (400, 300) -> AppKit view (400, 600).
    assert_eq!(
        select_overlay_screen_index(&screens, Some((400, 300)), None),
        Some(0)
    );
    assert_eq!(
        cg_point_to_overlay_view_point((400, 300), primary.height, primary),
        (400.0, 600.0)
    );

    // Right secondary screen: CG (1540, 100) is 100px from left edge and 100px below top edge.
    assert_eq!(
        select_overlay_screen_index(&screens, Some((1540, 100)), None),
        Some(1)
    );
    assert_eq!(
        cg_point_to_overlay_view_point((1540, 100), primary.height, right),
        (100.0, 980.0)
    );

    // Left secondary screen (taller than primary, bottom-aligned): CG (-1820, -80) is 100px
    // from left edge and 100px below top edge (AppKit global y = 900 - (-80) = 980).
    assert_eq!(
        select_overlay_screen_index(&screens, Some((-1820, -80)), None),
        Some(2)
    );
    assert_eq!(
        cg_point_to_overlay_view_point((-1820, -80), primary.height, left),
        (100.0, 980.0)
    );
}

#[test]
fn changing_idle_timeout_preference_while_active_does_not_desync_active_lease_countdown() {
    let mut state = CompanionState::default();
    state.set_idle_timeout_secs(300).unwrap();
    let t0 = 1_700_000_000_000i64;
    state.apply_activated(
        "companion-timeout-lock".into(),
        CompanionTier::Tier1ReadOnly,
        local_transport(),
        "2026-12-24T08:05:00Z".into(),
        300,
        t0,
        false,
    );
    assert_eq!(state.active_idle_timeout_secs, Some(300));
    assert_eq!(state.remaining_idle_secs, 300);

    // User raises saved preference from 5 min -> 30 min while active.
    state.set_idle_timeout_secs(1800).unwrap();
    assert_eq!(state.idle_timeout_secs, 1800);
    assert_eq!(state.active_idle_timeout_secs, Some(300));

    // Human presence activity refreshes the lease by the HOST-enforced active timeout (300s),
    // never inflating the UI countdown to 1800s while the Host still expires at 300s.
    let tick_move = state.tick(t0 + 60_000, Some(0.1), false);
    assert!(tick_move.should_refresh_host);
    assert_eq!(state.remaining_idle_secs, 300);

    // 300s after that human activity with no further input -> expires at exact Host deadline!
    let tick_expire = state.tick(t0 + 360_000, Some(300.1), false);
    assert!(tick_expire.expired);
    assert_eq!(state.remaining_idle_secs, 0);

    // After revocation and next activation, the saved 1800s preference takes effect.
    state.apply_revoked(
        CompanionRevocationReason::IdleTimeout,
        None,
        "2026-12-24T08:06:00Z".into(),
    );
    assert_eq!(state.active_idle_timeout_secs, None);
    state.apply_activated(
        "companion-timeout-next".into(),
        CompanionTier::Tier1ReadOnly,
        local_transport(),
        "2026-12-24T08:36:00Z".into(),
        state.idle_timeout_secs,
        t0 + 400_000,
        false,
    );
    assert_eq!(state.active_idle_timeout_secs, Some(1800));
    assert_eq!(state.remaining_idle_secs, 1800);
}

#[test]
fn stale_remote_revoked_event_with_prior_request_id_does_not_cancel_new_activation() {
    use super::bridge::CompanionInbound;

    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install_agent_bridge(store);
        (view(), store)
    });

    harness.with_agent(move |_| {
        let mut remote_inst = crate::agent_bridge::tests::mock_live_instance(
            "remote-boot-macmini",
            "/agent/10",
            "/agent/10",
        );
        remote_inst.project_name = Some("Mac Mini (remote)".into());
        store.instances.set(vec![remote_inst]);
        store.focus.set(Some("remote-boot-macmini".into()));
        store.remote.update(|r| {
            r.apply_attach_ready(
                "peer-macmini",
                "Mac Mini",
                "remote-boot-macmini".into(),
                "lease-99".into(),
                10,
                "direct".into(),
            );
        });

        // Simulate rapid remote toggle-off (prior request_id = 1) -> toggle-on (new activation
        // generation = 3) where RemoteProxy's newly installed listener tags a delayed
        // `CompanionRevoked` from activation #1 with listener generation = 3.
        store.companion_runtime.with(|rt| {
            rt.active_generation = 3;
            rt.pending_transport = Some(remote_transport());
        });
        store.companion.update(|c| {
            c.activating = true;
            c.tier = CompanionTier::Off;
        });

        store.handle_companion_inbound(CompanionInbound::BridgeEvent {
            generation: 3,
            event: CompanionBridgeEvent::CompanionRevoked {
                request_id: Some(1),
                reason: "client_toggle_off".into(),
            },
        });
        // Stale revocation from request_id 1 MUST be ignored; activation #3 stays in-flight.
        assert!(store.companion.with_untracked(|c| c.activating));
        assert!(
            store
                .companion
                .with_untracked(|c| c.last_revocation.is_none())
        );

        // Matching `CompanionReady` for request_id 3 completes activation cleanly.
        store.handle_companion_inbound(CompanionInbound::BridgeEvent {
            generation: 3,
            event: CompanionBridgeEvent::CompanionReady {
                request_id: Some(3),
                session_id: "companion-3".into(),
                tier: "tier1_read_only".into(),
                transport: "iroh_quic".into(),
                lease_expires_at: "2026-12-24T08:15:00Z".into(),
                idle_timeout_secs: 900,
                allowlisted_apps: Vec::new(),
            },
        });
        assert_eq!(
            store.companion.with_untracked(|c| c.tier),
            CompanionTier::Tier1ReadOnly
        );
        assert!(!store.companion.with_untracked(|c| c.activating));
    });
}

#[test]
fn tier2_allowlist_edits_during_activation_reconcile_or_revoke_when_empty() {
    use super::bridge::CompanionInbound;
    use super::policy::reconcile_allowlist_delta;

    // Pure delta check: unchecked apps are disallowed first; newly added apps are allowed.
    let (to_disallow, to_allow) = reconcile_allowlist_delta(
        &["com.apple.TextEdit".into(), "com.apple.Notes".into()],
        &["com.apple.Notes".into(), "systems.thinksmart.cadio".into()],
    );
    assert_eq!(to_disallow, vec!["com.apple.TextEdit".to_string()]);
    assert_eq!(to_allow, vec!["systems.thinksmart.cadio".to_string()]);

    // If the user unchecks EVERY allowlisted app while Tier 2 activation is in flight,
    // `CompanionReady` revokes immediately instead of activating Tier 2 with an empty allowlist.
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install_agent_bridge(store);
        (view(), store)
    });
    harness.with_agent(move |_| {
        store.companion_runtime.with(|rt| {
            rt.active_generation = 5;
            rt.pending_transport = Some(remote_transport());
        });
        store.companion.update(|c| {
            c.tcc = CompanionTccStatus::macos(true, true);
            c.activating = true;
            c.tier = CompanionTier::Off;
            // All apps unchecked while activating.
            c.apps.clear();
        });
        store.handle_companion_inbound(CompanionInbound::BridgeEvent {
            generation: 5,
            event: CompanionBridgeEvent::CompanionReady {
                request_id: Some(5),
                session_id: "companion-5".into(),
                tier: "tier2_interactive".into(),
                transport: "iroh_quic".into(),
                lease_expires_at: "2026-12-24T08:15:00Z".into(),
                idle_timeout_secs: 900,
                allowlisted_apps: vec!["com.apple.TextEdit".into()],
            },
        });
        assert_eq!(
            store.companion.with_untracked(|c| c.tier),
            CompanionTier::Off
        );
        assert!(!store.companion.with_untracked(|c| c.activating));
        assert!(
            store
                .companion
                .with_untracked(|c| c.last_revocation.as_ref().is_some_and(|r| {
                    r.reason == CompanionRevocationReason::ClientToggleOff
                        && r.detail.as_deref().is_some_and(|d| d.contains("unchecked"))
                }))
        );
    });
}

#[test]
fn companion_overlay_fails_closed_before_ready_and_acks_after_tier2_ready() {
    use super::bridge::{BridgeOverlayWire, CompanionInbound};

    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install_agent_bridge(store);
        (view(), store)
    });

    harness.with_agent(move |_| {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        store.companion_runtime.with(|rt| {
            rt.active_generation = 7;
            rt.pending_transport = Some(remote_transport());
            rt.inbound_tx = Some(tx);
            rt.test_sent_commands.clear();
        });
        store.companion.update(|c| {
            c.tcc = CompanionTccStatus::macos(true, true);
            c.activating = true;
            c.tier = CompanionTier::Off;
            let _ = c.add_custom_app("com.apple.TextEdit");
        });

        let mk_overlay = |generation: u64| CompanionInbound::BridgeEvent {
            generation: 7,
            event: CompanionBridgeEvent::CompanionOverlay {
                request_id: Some(7),
                overlay: BridgeOverlayWire {
                    enabled: true,
                    visible: true,
                    click_through: true,
                    suspended_for_secure_input: false,
                    active_app_id: Some("com.apple.TextEdit".into()),
                    active_action: Some("click".into()),
                    cursor_target: None,
                    generation,
                },
            },
        };

        // 1. Overlay event before CompanionReady MUST reply `displayed: false` fail-closed.
        let has_ack = |cmds: &[CompanionBridgeCommand], generation: u64, displayed: bool| {
            cmds.iter().any(|c| matches!(c, CompanionBridgeCommand::CompanionOverlayAck { request_id: Some(7), generation: g, displayed: d, .. } if *g == generation && *d == displayed))
        };
        store.handle_companion_inbound(mk_overlay(1));
        assert!(has_ack(&store.companion_runtime.with(|rt| std::mem::take(&mut rt.test_sent_commands)), 1, false));

        // 2. Once Tier 2 is ready, visible overlay sync confirms `displayed: true`.
        store.handle_companion_inbound(CompanionInbound::BridgeEvent {
            generation: 7,
            event: CompanionBridgeEvent::CompanionReady {
                request_id: Some(7),
                session_id: "companion-7".into(),
                tier: "tier2_interactive".into(),
                transport: "iroh_quic".into(),
                lease_expires_at: "2026-12-24T16:15:00Z".into(),
                idle_timeout_secs: 900,
                allowlisted_apps: vec!["com.apple.TextEdit".into()],
            },
        });
        store.handle_companion_inbound(mk_overlay(2));
        store.handle_companion_inbound(rx.try_recv().expect("OverlayAckReady queued"));
        assert!(has_ack(&store.companion_runtime.with(|rt| std::mem::take(&mut rt.test_sent_commands)), 2, true));

        // 3. Clearing clipboard after activation seeded `last_clipboard` clears `/mnt/term/selection`.
        store.companion_runtime.with(|rt| rt.last_clipboard = Some("secret-before-clear".into()));
        store.sync_companion_selection(super::platform::SelectionPayload::default());
        assert!(store.companion_runtime.with(|rt| rt.test_sent_commands.iter().any(|c| matches!(c, CompanionBridgeCommand::CompanionSetSelection { clipboard_text: None, .. }))));
    });
}

#[test]
fn prohibited_app_policy_matches_all_backend_desktopfs_entries() {
    let src = include_str!("../../../../crates/service-manager/src/desktopfs/policy.rs");
    let mut checked = 0usize;
    for list in [
        "SYSTEM_SETTINGS_EXACT",
        "KEYCHAIN_AND_AUTH_EXACT",
        "PASSWORD_MANAGER_TOKENS",
        "TERMINAL_APP_EXACT",
    ] {
        let (_, tail) = src.split_once(list).expect("backend list");
        let (body, _) = tail
            .split_once("&[")
            .expect("open")
            .1
            .split_once("];")
            .expect("close");
        for e in body.split('"').skip(1).step_by(2) {
            checked += 1;
            assert!(
                classify_prohibited_app(e, None, "").is_some()
                    && classify_prohibited_app("x", Some(e), "").is_some()
                    && classify_prohibited_app("x", None, e).is_some(),
                "GUI companion policy drifted from backend desktopfs entry `{e}`"
            );
        }
    }
    assert!(checked >= 50, "parsed only {checked} backend entries");
}
