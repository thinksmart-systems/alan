//! Headless Apple HIG layout, authentic Alan Paper/Slate adaptive theme,
//! Two-Layer navigation, morphing bottom dock, and OTA update tests for `apps/alan-ios`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test assertions and fixture setup"
)]

use std::collections::BTreeSet;
use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use nsh_core::prelude::{EdgeInsets, Points};

use crate::ap_model::{
    ExternalAccess, TapeEntry, WorkstreamActivity, WorkstreamSummary, YieldCard,
    append_output_delta_to_tape,
};
use crate::controller::{AlanIosController, MobileRoute, UiAction};
use crate::ota_update::{CURRENT_APP_VERSION, OtaManifest, UpdateStatus, build_itms_services_url};

const TEST_OTA_MANIFEST_URL: &str = "https://ota.example.test/alan-ios/manifest.plist";
const TEST_OTA_IPA_URL: &str = "https://ota.example.test/alan-ios/alan-ios.ipa";
use crate::platform_ios::HostStubPlatform;
use crate::remote_client::{
    MobilePairRequest, PairedHost, PairingToken, RemoteAttachment, RemoteNamespaceConnector,
    TransportState,
};
use crate::sheets::{
    ActiveSheet, diff_evidence_sheet, host_settings_sheet, workstream_actions_sheet,
};
use crate::theme::{
    CARD_PADDING_PT, CARD_RADIUS_PT, DETAIL_BOTTOM_CLEARANCE_PT, HOME_BOTTOM_CLEARANCE_PT,
    INNER_PREVIEW_RADIUS_PT, PILL_RADIUS_PT, TOP_CHROME_HEIGHT_PT, ThemePalette,
    core_adaptive_tokens, icons,
};
use crate::views::{
    ActionCallback, HIG_CONTROL_GAP_PT, HIG_HORIZONTAL_MARGIN_PT, HIG_IOS_FALLBACK_BOTTOM_INSET_PT,
    HIG_IOS_FALLBACK_TOP_INSET_PT, HIG_MIN_TAP_TARGET_PT, MobileUiState, SafeAreaInsets,
    content_top_clearance, detail_top_chrome, detail_top_clearance, effective_safe_area_insets,
    group_workstreams, home_list_view, home_quick_dispatch_dock, home_top_chrome,
    prioritized_yields, select_blocking_yield, workstream_detail_bottom_dock,
    workstream_detail_tape_view,
};

struct NoopConnector;

#[async_trait]
impl RemoteNamespaceConnector for NoopConnector {
    async fn provision_wake_secret(&self, _: &str, _: &str) -> Result<Option<String>> {
        Ok(None)
    }

    async fn pair(
        &self,
        _: [u8; 32],
        _: &PairingToken,
        _: MobilePairRequest,
    ) -> Result<PairedHost> {
        anyhow::bail!("unused in OTA unit test")
    }

    async fn attach(
        &self,
        _: [u8; 32],
        _: &PairedHost,
        _: Option<&str>,
    ) -> Result<RemoteAttachment> {
        anyhow::bail!("unused in OTA unit test")
    }
}

#[test]
fn all_vector_icons_parse_to_non_empty_canvas_paths() {
    for (name, spec) in icons::ALL {
        let ops = nsh_core::canvas::parse_svg_path(spec.path);
        assert!(
            !ops.is_empty(),
            "icon `{name}` must parse into non-empty SVG path operations"
        );
        let _canvas = icons::symbol_svg(spec, 18.0, ThemePalette::TEXT_PRIMARY);
    }
    let wordmark_ops = nsh_core::canvas::parse_svg_path(icons::ALAN_WORDMARK_PATH);
    assert!(
        !wordmark_ops.is_empty(),
        "desktop Alan wordmark SVG path must parse cleanly"
    );
    let _wordmark = icons::alan_wordmark(21.0, ThemePalette::TEXT_PRIMARY);
}

#[test]
fn hig_constants_and_radii_satisfy_apple_ios_guidelines() {
    const {
        assert!(HIG_MIN_TAP_TARGET_PT >= 44.0);
        assert!(HIG_CONTROL_GAP_PT >= 8.0);
        assert!(HIG_HORIZONTAL_MARGIN_PT >= 16.0);
        assert!(HIG_IOS_FALLBACK_TOP_INSET_PT >= 59.0);
        assert!(HIG_IOS_FALLBACK_BOTTOM_INSET_PT >= 34.0);
        assert!(TOP_CHROME_HEIGHT_PT >= 44.0);
        assert!(CARD_RADIUS_PT == 18.0);
        assert!(CARD_PADDING_PT == 14.0);
        assert!(INNER_PREVIEW_RADIUS_PT == 12.0);
        assert!(PILL_RADIUS_PT >= 999.0);
        assert!(HOME_BOTTOM_CLEARANCE_PT >= 96.0);
        assert!(DETAIL_BOTTOM_CLEARANCE_PT >= 140.0);
    }
}

#[test]
fn authentic_alan_paper_and_slate_palette_adapts_cleanly() {
    for (name, token) in core_adaptive_tokens() {
        assert_ne!(
            token.light, token.dark,
            "adaptive token `{name}` must adapt between Paper (Light) and Slate (Dark)"
        );
    }
    const {
        // Light mode: crisp black ink (#000000) on pure white canvas (#FFFFFF).
        assert!(
            ThemePalette::TEXT_PRIMARY.light.l < 0.05 && ThemePalette::BG_CANVAS.light.l > 0.99,
            "Light mode text/canvas contrast invariant"
        );
        // Dark mode: pure white ink (#FFFFFF) on true OLED black canvas (#000000); elevated sheets lift.
        assert!(
            ThemePalette::TEXT_PRIMARY.dark.l > 0.99 && ThemePalette::BG_CANVAS.dark.l < 0.01,
            "OLED Dark mode text/canvas contrast invariant"
        );
        assert!(
            ThemePalette::SURFACE_CARD.dark.l > ThemePalette::BG_CANVAS.dark.l,
            "Dark mode elevated sheets lift above OLED black canvas"
        );
    }
}

#[test]
fn yields_prioritize_biometric_approvals_and_home_groups_needs_you_active_quiet() {
    let question = YieldCard::from_files(
        "/agent/201",
        "q1",
        "input",
        "Which branch?",
        r#"{"title":"Branch name"}"#,
        None,
    );
    let approval = YieldCard::from_files(
        "/agent/200",
        "a1",
        "confirmation",
        "Approve git push?",
        r#"{"title":"Approve push","options":["approve","reject"]}"#,
        Some("+push main".to_string()),
    );
    let cards = [question, approval];
    let ordered = prioritized_yields(&cards);
    assert_eq!(ordered.len(), 2);
    assert!(ordered[0].requires_biometric);
    assert_eq!(ordered[0].id, "a1");
    assert_eq!(ordered[1].id, "q1");

    // Notification-focused Yield overrides default priority order when present on the workstream.
    let focused = select_blocking_yield(&cards, Some("q1")).expect("focused yield");
    assert_eq!(focused.id, "q1");
    let fallback = select_blocking_yield(&cards, Some("other")).expect("fallback yield");
    assert_eq!(fallback.id, "a1");

    let ws_quiet = WorkstreamSummary {
        pid: 1,
        agent_path: "/agent/1".to_string(),
        title: "Alan".to_string(),
        title_source: crate::ap_model::TitleSource::Root,
        no_model: false,
        activity: WorkstreamActivity::Idle,
        external_progress: None,
        delegation: None,
        continuity: None,
        pending_yield_count: 0,
        stream_offset: 0,
        new_output_delta: String::new(),
    };
    let ws_active = WorkstreamSummary {
        pid: 2,
        agent_path: "/agent/2".to_string(),
        title: "cadio · fillet-g1".to_string(),
        title_source: crate::ap_model::TitleSource::StreamName,
        no_model: false,
        activity: WorkstreamActivity::Running,
        external_progress: None,
        delegation: None,
        continuity: None,
        pending_yield_count: 0,
        stream_offset: 0,
        new_output_delta: "Running proptest...".to_string(),
    };
    let ws_needs = WorkstreamSummary {
        pid: 3,
        agent_path: "/agent/3".to_string(),
        title: "alan · fix/ios-ota".to_string(),
        title_source: crate::ap_model::TitleSource::StreamName,
        no_model: false,
        activity: WorkstreamActivity::Paused,
        external_progress: None,
        delegation: None,
        continuity: None,
        pending_yield_count: 1,
        stream_offset: 0,
        new_output_delta: String::new(),
    };
    let items = [ws_quiet, ws_active, ws_needs];
    let (needs_you, active, quiet) = group_workstreams(&items);
    assert_eq!(needs_you.len(), 1);
    assert_eq!(needs_you[0].title, "alan · fix/ios-ota");
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].title, "cadio · fillet-g1");
    assert_eq!(quiet.len(), 1);
    assert_eq!(quiet[0].title, "Alan");
}

#[test]
fn output_delta_preserves_partial_lines_whitespace_and_prose_order() {
    let mut tape = Vec::new();
    append_output_delta_to_tape(&mut tape, "Hello ");
    append_output_delta_to_tape(&mut tape, "world\n  indented\nRead the docs\n• item");
    assert_eq!(tape.len(), 1);
    match &tape[0] {
        TapeEntry::Assistant { text } => {
            assert_eq!(text, "Hello world\n  indented\nRead the docs\n• item");
        }
        other => panic!("expected coalesced TapeEntry::Assistant, got {other:?}"),
    }
}

#[test]
fn safe_area_insets_apply_ios_fallbacks_when_zero_and_preserve_real_insets() {
    let zero = EdgeInsets::default();
    let ios_fallback = effective_safe_area_insets(zero, true);
    assert_eq!(ios_fallback.top, HIG_IOS_FALLBACK_TOP_INSET_PT);
    assert_eq!(ios_fallback.bottom, HIG_IOS_FALLBACK_BOTTOM_INSET_PT);
    assert_eq!(ios_fallback.left, 0.0);
    assert_eq!(ios_fallback.right, 0.0);
    assert!(content_top_clearance(ios_fallback) > ios_fallback.top + TOP_CHROME_HEIGHT_PT);
    assert!(detail_top_clearance(ios_fallback) > ios_fallback.top + TOP_CHROME_HEIGHT_PT);

    let desktop = effective_safe_area_insets(zero, false);
    assert_eq!(desktop, SafeAreaInsets::default());

    let hardware = EdgeInsets {
        top: Points(59.0),
        right: Points(12.0),
        bottom: Points(34.0),
        left: Points(12.0),
    };
    let ios_real = effective_safe_area_insets(hardware, true);
    assert_eq!(
        ios_real,
        SafeAreaInsets {
            top: 59.0,
            right: 12.0,
            bottom: 34.0,
            left: 12.0,
        }
    );
}

#[test]
fn two_layer_views_morphing_dock_and_sheets_construct_cleanly() {
    let cb: ActionCallback = Arc::new(|_| {});
    let noop: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let open_diff: Arc<dyn Fn(String, String) + Send + Sync> = Arc::new(|_, _| {});
    let open_ws: Arc<dyn Fn(String) + Send + Sync> = Arc::new(|_| {});
    let toggle_steps: Arc<dyn Fn(String) + Send + Sync> = Arc::new(|_| {});
    let insets = SafeAreaInsets {
        top: 62.0,
        right: 0.0,
        bottom: 34.0,
        left: 0.0,
    };
    let state = MobileUiState {
        route: MobileRoute::Home,
        host_label: "officelab".to_string(),
        transport_state: TransportState::Connected {
            transport_path: "direct-quic".to_string(),
        },
        installed_version: CURRENT_APP_VERSION.to_string(),
        update_status: UpdateStatus::Available {
            latest_version: "9.9.9".to_string(),
            install_url: build_itms_services_url(TEST_OTA_MANIFEST_URL).unwrap(),
        },
        ..MobileUiState::default()
    };

    // Level 1: Home 3-element floating Liquid Glass top bar, borderless grouped list,
    // and 2-element floating Liquid Glass bottom bar.
    let _home_top = home_top_chrome(
        &state.host_label,
        Some(&state.transport_state),
        &state.update_status,
        false,
        insets,
        None,
        Arc::clone(&noop),
        Arc::clone(&noop),
    );
    let _home_top_unpaired = home_top_chrome(
        "",
        None,
        &UpdateStatus::Idle,
        false,
        insets,
        None,
        Arc::clone(&noop),
        Arc::clone(&noop),
    );
    let _home_dock =
        home_quick_dispatch_dock("Alan", || {}, "Ask Alan".to_string(), insets, None, &cb);

    let card = YieldCard::from_files(
        "/agent/200",
        "r1",
        "confirmation",
        "Push 2 commits?",
        r#"{"title":"Push 2 commits to origin/fix/ios-ota","options":["approve","reject"]}"#,
        Some(
            "@@ apps/alan-ios/src/ota_update.rs @@\n+ensure_crypto_provider();\n-old();"
                .to_string(),
        ),
    );
    let ws = WorkstreamSummary {
        pid: 200,
        agent_path: "/agent/200".to_string(),
        title: "alan · fix/ios-ota".to_string(),
        title_source: crate::ap_model::TitleSource::StreamName,
        no_model: false,
        activity: WorkstreamActivity::Paused,
        external_progress: None,
        delegation: Some(ExternalAccess::Allowed(3)),
        continuity: None,
        pending_yield_count: 1,
        stream_offset: 0,
        new_output_delta: "cargo test passed".to_string(),
    };
    let empty_collapsed = BTreeSet::new();
    let toggle_group: Arc<dyn Fn(String) + Send + Sync> = Arc::new(|_| {});
    let _home_list = home_list_view(
        std::slice::from_ref(&ws),
        &state.home_feedback(),
        "officelab",
        false,
        &empty_collapsed,
        insets,
        Arc::clone(&toggle_group),
        Arc::clone(&open_ws),
        Arc::clone(&noop),
        Arc::clone(&noop),
        Arc::clone(&noop),
        &[],
        Arc::new(|_| {}),
    );
    let _home_list_filtered = home_list_view(
        std::slice::from_ref(&ws),
        &state.home_feedback(),
        "officelab",
        true,
        &empty_collapsed,
        insets,
        Arc::clone(&toggle_group),
        Arc::clone(&open_ws),
        Arc::clone(&noop),
        Arc::clone(&noop),
        Arc::clone(&noop),
        &[],
        Arc::new(|_| {}),
    );
    let _empty_home = home_list_view(
        &[],
        &state.home_feedback(),
        "",
        false,
        &empty_collapsed,
        insets,
        toggle_group,
        open_ws,
        Arc::clone(&noop),
        Arc::clone(&noop),
        Arc::clone(&noop),
        &[],
        Arc::new(|_| {}),
    );

    // Level 2: Detail top chrome, continuous editorial Tape, and morphing Decision/Reply dock.
    let _detail_top = detail_top_chrome(
        &ws.title,
        "officelab · /agent/200",
        insets,
        None,
        Arc::clone(&noop),
        Arc::clone(&noop),
    );
    let tape = vec![
        TapeEntry::User {
            status: crate::ap_model::MessageStatus::Complete,
            text: "Fix Check Update panic".to_string(),
        },
        TapeEntry::Steps {
            id: "s1".to_string(),
            label: "2 steps".to_string(),
            items: vec!["edit ota_update.rs".to_string(), "cargo test".to_string()],
        },
        TapeEntry::Assistant {
            text: "Installed ring CryptoProvider at startup.".to_string(),
        },
    ];
    let mut expanded = BTreeSet::new();
    expanded.insert("s1".to_string());
    let _tape_view =
        workstream_detail_tape_view(&ws, Some(&card), &tape, &expanded, insets, toggle_steps);
    let _decision_dock = workstream_detail_bottom_dock(
        &ws,
        Some(&card),
        Some("Biometric confirmation cancelled"),
        String::new(),
        String::new(),
        insets,
        None,
        Arc::clone(&open_diff),
        &cb,
    );
    let _reply_dock = workstream_detail_bottom_dock(
        &ws,
        None,
        None,
        String::new(),
        "Looks good".to_string(),
        insets,
        None,
        open_diff,
        &cb,
    );

    // Sheets: Settings & Hosts, Diff Evidence, and Workstream Actions.
    let _host_sheet = host_settings_sheet(&state, insets, &cb, Arc::clone(&noop));
    let _diff_sheet = diff_evidence_sheet(&card, insets, &cb, Arc::clone(&noop));
    let _actions_sheet = workstream_actions_sheet(
        &ws,
        Some((ws.activity, None)),
        noop.clone(),
        insets,
        &cb,
        noop,
    );

    assert_eq!(ActiveSheet::default(), ActiveSheet::None);
    assert_ne!(
        ActiveSheet::HostSettings,
        ActiveSheet::WorkstreamActions {
            agent_path: "/agent/200".to_string(),
        }
    );
}

#[tokio::test]
async fn ota_update_controller_detects_newer_version_and_opens_itms_services_url() {
    let platform = Arc::new(HostStubPlatform::default());
    let mut controller = AlanIosController::new(
        Arc::clone(&platform) as Arc<dyn crate::platform_ios::PlatformIos>,
        Arc::new(NoopConnector),
        "Morris iPhone Air",
        None,
    )
    .with_ota_manifest_url(TEST_OTA_MANIFEST_URL);

    // Same version -> UpToDate, InstallUpdate fails closed without opening a URL.
    let same_manifest = OtaManifest {
        bundle_identifier: crate::APP_ID.to_string(),
        bundle_version: CURRENT_APP_VERSION.to_string(),
        title: "Alan".to_string(),
        ipa_url: TEST_OTA_IPA_URL.to_string(),
    };
    let up_to_date = controller.apply_ota_manifest(&same_manifest).unwrap();
    assert_eq!(
        up_to_date,
        UpdateStatus::UpToDate {
            current_version: CURRENT_APP_VERSION.to_string()
        }
    );
    assert!(controller.install_available_update().is_err());
    assert!(platform.recorded_opened_urls().is_empty());

    // Newer version -> Available, tapping InstallUpdate invokes PlatformIos::open_url with itms-services://
    let newer_manifest = OtaManifest {
        bundle_identifier: crate::APP_ID.to_string(),
        bundle_version: "9.9.9".to_string(),
        title: "Alan".to_string(),
        ipa_url: TEST_OTA_IPA_URL.to_string(),
    };
    let available = controller.apply_ota_manifest(&newer_manifest).unwrap();
    let expected_url = build_itms_services_url(TEST_OTA_MANIFEST_URL).unwrap();
    assert_eq!(
        available,
        UpdateStatus::Available {
            latest_version: "9.9.9".to_string(),
            install_url: expected_url.clone(),
        }
    );

    let next_ui = controller.handle_action(UiAction::InstallUpdate).await;
    assert_eq!(next_ui.update_status, available);
    assert_eq!(platform.recorded_opened_urls(), vec![expected_url]);
    assert!(
        next_ui
            .status_banner
            .as_deref()
            .unwrap_or_default()
            .contains("9.9.9")
    );

    // DisconnectHost clears paired state cleanly and returns to Home.
    let disconnected = controller.handle_action(UiAction::DisconnectHost).await;
    assert!(disconnected.host_label.is_empty());
    assert_eq!(disconnected.transport_state, TransportState::Disconnected);
    assert_eq!(disconnected.route, MobileRoute::Home);

    // begin_update_check publishes Checking immediately and deduplicates repeated taps.
    let first_url = controller.begin_update_check();
    assert_eq!(first_url.as_deref(), Some(TEST_OTA_MANIFEST_URL));
    assert_eq!(controller.update_status(), &UpdateStatus::Checking);
    assert!(controller.begin_update_check().is_none());

    // Installed bundle version override (--version packaging) prevents re-offering same/older bundle.
    let mut packaged = AlanIosController::new(
        Arc::clone(&platform) as Arc<dyn crate::platform_ios::PlatformIos>,
        Arc::new(NoopConnector),
        "Morris iPhone Air",
        None,
    )
    .with_ota_manifest_url(TEST_OTA_MANIFEST_URL)
    .with_installed_version("0.2.1");
    let manifest_021 = OtaManifest {
        bundle_identifier: crate::APP_ID.to_string(),
        bundle_version: "0.2.1".to_string(),
        title: "Alan".to_string(),
        ipa_url: TEST_OTA_IPA_URL.to_string(),
    };
    assert_eq!(
        packaged.apply_ota_manifest(&manifest_021).unwrap(),
        UpdateStatus::UpToDate {
            current_version: "0.2.1".to_string(),
        }
    );

    // Dismissing the QR scanner returns cleanly without setting a stale error banner.
    let mut qr_ctrl = AlanIosController::new(
        Arc::new(HostStubPlatform::default()),
        Arc::new(NoopConnector),
        "Morris iPhone Air",
        None,
    );
    let after_cancel = qr_ctrl.handle_action(UiAction::PairViaQr).await;
    assert_eq!(after_cancel.status_banner, None);

    // Pairing progress & human-friendly error copy.
    qr_ctrl.begin_pairing("Pairing with host…");
    let pairing_state = qr_ctrl.ui_state();
    assert_eq!(pairing_state.transport_state, TransportState::Connecting);
    assert_eq!(
        pairing_state.status_banner.as_deref(),
        Some("Pairing with host…")
    );
    let _connecting_cta = crate::sheets::pairing_actions_section(
        (false, true),
        &(Arc::new(|_| {}) as ActionCallback),
    );
    let _offline_cta = crate::sheets::host_connection_section(
        "officelab",
        &TransportState::Offline {
            reason: "timed out".to_string(),
        },
        None,
        &(Arc::new(|_| {}) as ActionCallback),
    );
    qr_ctrl.finish_pairing_failure(&anyhow::anyhow!("one-time secret already used"));
    let failed_state = qr_ctrl.ui_state();
    assert_eq!(failed_state.transport_state, TransportState::Disconnected);
    assert!(
        failed_state
            .status_banner
            .as_deref()
            .unwrap_or_default()
            .contains("alan remote pair")
    );

    // Spoofed/invalid manifest during finish_update_check transitions out of Checking into Error.
    let _ = controller.begin_update_check();
    let spoofed = OtaManifest {
        bundle_identifier: "com.example.wrong".to_string(),
        bundle_version: "9.9.9".to_string(),
        title: "Spoof".to_string(),
        ipa_url: TEST_OTA_IPA_URL.to_string(),
    };
    assert!(controller.finish_update_check(Ok(spoofed)).is_err());
    assert!(matches!(controller.update_status(), UpdateStatus::Error(_)));
}

#[tokio::test]
async fn ota_bridge_leaves_checking_and_allows_retry_after_https_failure() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let controller = AlanIosController::new(
        Arc::new(HostStubPlatform::default()),
        Arc::new(NoopConnector),
        "Test iPhone",
        None,
    )
    .with_ota_manifest_url(format!("https://{address}/manifest.plist"));
    let (tx, mut statuses) = tokio::sync::mpsc::unbounded_channel();
    let dispatch = crate::spawn_controller_bridge(
        controller,
        Arc::new(move |state| {
            let _ = tx.send(state.update_status);
        }),
    );

    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        assert_eq!(statuses.recv().await, Some(UpdateStatus::Idle));
        for _ in 0..2 {
            dispatch(UiAction::CheckForUpdate);
            assert_eq!(statuses.recv().await, Some(UpdateStatus::Checking));

            // Keep the port reserved and close each connection during the TLS handshake.
            let (stream, _) = listener.accept().await.unwrap();
            drop(stream);
            let result = statuses.recv().await;
            assert!(
                matches!(&result, Some(UpdateStatus::Error(message)) if !message.is_empty() && !message.contains("https://")),
                "expected a visible update error, got {result:?}"
            );
        }
    })
    .await
    .expect("both update attempts should leave Checking");
}

#[path = "feedback_view_tests.rs"]
mod feedback_view_tests;

#[test]
fn text_contrast_on_home_and_actions_in_both_appearances() {
    use ThemePalette as P;
    fn luminance(c: nsh_core::prelude::Hsla) -> f32 {
        let c = c.to_rgb();
        let linear = |v: f32| {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
    }
    let check = |fg: nsh_core::prelude::AdaptiveColor, bg: nsh_core::prelude::AdaptiveColor| {
        for (a, b) in [(fg.light, bg.light), (fg.dark, bg.dark)] {
            let (x, y) = (luminance(a), luminance(b));
            let ratio = (x.max(y) + 0.05) / (x.min(y) + 0.05);
            assert!(ratio >= 4.5, "{fg:?} on {bg:?} has contrast {ratio}");
        }
    };
    for bg in [
        P::BG_CANVAS,
        P::SURFACE_CARD,
        P::ACCENT_BLUE_TINT,
        P::SURFACE_ELEVATED,
    ] {
        for fg in [
            P::TEXT_SECONDARY,
            P::TEXT_TERTIARY,
            P::ACCENT_BLUE,
            P::STATUS_LIVE,
            P::STATUS_AMBER,
            P::STATUS_DANGER,
        ] {
            check(fg, bg);
        }
    }
    check(P::TEXT_ON_ACCENT, P::ACTION_PRIMARY);
}
