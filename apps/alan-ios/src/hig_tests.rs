//! Headless Apple HIG layout, adaptive Light/Dark theme, native TabBar/Sheet,
//! and in-app OTA update tests for `apps/alan-ios`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test assertions and fixture setup"
)]

use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use nsh_core::prelude::{EdgeInsets, Points};

use crate::ap_model::{CaptureTarget, WorkstreamActivity, WorkstreamSummary, YieldCard};
use crate::controller::{AlanIosController, MobileTab, UiAction};
use crate::ota_update::{
    CURRENT_APP_VERSION, DEFAULT_OTA_MANIFEST_URL, OtaManifest, UpdateStatus,
    build_itms_services_url,
};
use crate::platform_ios::HostStubPlatform;
use crate::remote_client::{
    MobilePairRequest, PairedHost, PairingToken, RemoteAttachment, RemoteNamespaceConnector,
    TransportState,
};
use crate::sheets::{
    ActiveSheet, diff_evidence_sheet, host_settings_sheet, workstream_detail_sheet,
};
use crate::theme::{
    CARD_PADDING_PT, CARD_RADIUS_PT, INNER_PREVIEW_RADIUS_PT, PILL_RADIUS_PT, TOP_CHROME_HEIGHT_PT,
    ThemePalette, core_adaptive_tokens,
};
use crate::views::{
    ActionCallback, HIG_CONTROL_GAP_PT, HIG_HORIZONTAL_MARGIN_PT, HIG_IOS_FALLBACK_BOTTOM_INSET_PT,
    HIG_IOS_FALLBACK_TOP_INSET_PT, HIG_MIN_TAP_TARGET_PT, HIG_TAB_BAR_HEIGHT_PT, MobileUiState,
    SafeAreaInsets, capture_view, content_top_clearance, effective_safe_area_insets,
    fallback_tab_bar, floating_top_chrome, group_workstreams, index_to_tab, native_tab_bar_items,
    prioritized_yields, tab_to_index, workstreams_view, yields_view,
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
fn hig_constants_and_concentric_radii_satisfy_apple_ios_guidelines() {
    const {
        assert!(HIG_MIN_TAP_TARGET_PT >= 44.0);
        assert!(HIG_CONTROL_GAP_PT >= 8.0);
        assert!(HIG_HORIZONTAL_MARGIN_PT >= 16.0);
        assert!(HIG_TAB_BAR_HEIGHT_PT >= 49.0);
        assert!(HIG_IOS_FALLBACK_TOP_INSET_PT >= 59.0);
        assert!(HIG_IOS_FALLBACK_BOTTOM_INSET_PT >= 34.0);
        assert!(TOP_CHROME_HEIGHT_PT >= 44.0);
        assert!(CARD_RADIUS_PT == 20.0);
        assert!(CARD_PADDING_PT == 14.0);
        assert!(INNER_PREVIEW_RADIUS_PT == 10.0);
        assert!(PILL_RADIUS_PT >= 999.0);
    }
}

#[test]
fn adaptive_theme_tokens_are_distinct_between_light_and_dark_modes() {
    for (name, token) in core_adaptive_tokens() {
        assert_ne!(
            token.light, token.dark,
            "adaptive token `{name}` must adapt between Light and Dark appearance"
        );
    }
    // Primary ink must be much darker than canvas in Light mode and much lighter in Dark mode.
    const {
        assert!(
            ThemePalette::TEXT_PRIMARY.light.l < 0.25 && ThemePalette::BG_CANVAS.light.l > 0.90,
            "light mode primary text/canvas contrast invariant"
        );
        assert!(
            ThemePalette::TEXT_PRIMARY.dark.l > 0.90 && ThemePalette::BG_CANVAS.dark.l < 0.10,
            "dark mode primary text/canvas contrast invariant"
        );
        assert!(
            ThemePalette::SURFACE_CARD.light.l > ThemePalette::BG_CANVAS.light.l,
            "light mode cards should lift above grouped canvas"
        );
        assert!(
            ThemePalette::SURFACE_CARD.dark.l > ThemePalette::BG_CANVAS.dark.l,
            "dark mode cards should lift above OLED canvas"
        );
    }
}

#[test]
fn native_tab_bar_items_reflect_three_tabs_and_live_pending_yield_badge() {
    let empty_items = native_tab_bar_items(0);
    assert_eq!(empty_items.len(), 3);
    assert_eq!(empty_items[0].title.as_ref(), "Inbox");
    assert_eq!(empty_items[0].badge, None);
    assert_eq!(empty_items[1].title.as_ref(), "Workstreams");
    assert_eq!(empty_items[2].title.as_ref(), "Capture");

    let pending_items = native_tab_bar_items(4);
    assert_eq!(pending_items[0].badge.as_deref(), Some("4"));
    assert_eq!(pending_items[1].badge, None);
    assert_eq!(pending_items[2].badge, None);

    for tab in [
        MobileTab::Yields,
        MobileTab::Workstreams,
        MobileTab::Capture,
    ] {
        assert_eq!(index_to_tab(tab_to_index(tab)), tab);
    }
}

#[test]
fn yields_prioritize_biometric_approvals_and_workstreams_group_needs_you_first() {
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

    let ws_idle = WorkstreamSummary {
        pid: 1,
        agent_path: "/agent/1".to_string(),
        title: "Idle WS".to_string(),
        is_personal: false,
        activity: WorkstreamActivity::Idle,
        delegation: None,
        pending_yield_count: 0,
        stream_offset: 0,
        new_output_delta: String::new(),
    };
    let ws_running = WorkstreamSummary {
        pid: 2,
        agent_path: "/agent/2".to_string(),
        title: "Working WS".to_string(),
        is_personal: false,
        activity: WorkstreamActivity::Running,
        delegation: None,
        pending_yield_count: 0,
        stream_offset: 0,
        new_output_delta: "Compiling...".to_string(),
    };
    let ws_needs = WorkstreamSummary {
        pid: 3,
        agent_path: "/agent/3".to_string(),
        title: "Needs You WS".to_string(),
        is_personal: false,
        activity: WorkstreamActivity::Paused,
        delegation: None,
        pending_yield_count: 1,
        stream_offset: 0,
        new_output_delta: String::new(),
    };
    let items = [ws_idle, ws_running, ws_needs];
    let (needs_you, working, idle) = group_workstreams(&items);
    assert_eq!(needs_you.len(), 1);
    assert_eq!(needs_you[0].title, "Needs You WS");
    assert_eq!(working.len(), 1);
    assert_eq!(working[0].title, "Working WS");
    assert_eq!(idle.len(), 1);
    assert_eq!(idle[0].title, "Idle WS");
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
fn views_and_sheets_construct_cleanly_with_hig_insets_and_update_states() {
    let cb: ActionCallback = Arc::new(|_| {});
    let noop: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let open_diff: Arc<dyn Fn(String, String) + Send + Sync> = Arc::new(|_, _| {});
    let open_ws: Arc<dyn Fn(String) + Send + Sync> = Arc::new(|_| {});
    let insets = SafeAreaInsets {
        top: 62.0,
        right: 0.0,
        bottom: 34.0,
        left: 0.0,
    };
    let state = MobileUiState {
        active_tab: MobileTab::Yields,
        host_label: "Morris's Mac".to_string(),
        transport_state: TransportState::Connected {
            transport_path: "direct-quic".to_string(),
        },
        installed_version: CURRENT_APP_VERSION.to_string(),
        update_status: UpdateStatus::Available {
            latest_version: "9.9.9".to_string(),
            install_url: build_itms_services_url(DEFAULT_OTA_MANIFEST_URL).unwrap(),
        },
        ..MobileUiState::default()
    };

    let _chrome = floating_top_chrome(
        &state.host_label,
        &state.transport_state,
        &state.update_status,
        state.status_banner.as_deref(),
        insets,
        None,
        Arc::clone(&noop),
        &cb,
    );
    let _tab = fallback_tab_bar(MobileTab::Capture, 2, insets, &cb);

    let card = YieldCard::from_files(
        "/agent/200",
        "r1",
        "confirmation",
        "Approve?",
        r#"{"title":"Approve","options":["approve","reject"]}"#,
        Some("+fn liquid_glass() {}".to_string()),
    );
    let ws = WorkstreamSummary {
        pid: 200,
        agent_path: "/agent/200".to_string(),
        title: "HIG Fix".to_string(),
        is_personal: false,
        activity: WorkstreamActivity::Running,
        delegation: None,
        pending_yield_count: 0,
        stream_offset: 0,
        new_output_delta: "cargo test passed".to_string(),
    };
    let _yields = yields_view(
        std::slice::from_ref(&card),
        std::slice::from_ref(&ws),
        "Morris's Mac",
        Some("r1"),
        &BTreeMap::new(),
        insets,
        Arc::clone(&open_diff),
        Arc::clone(&noop),
        &cb,
    );
    let _empty_yields = yields_view(
        &[],
        std::slice::from_ref(&ws),
        "Morris's Mac",
        None,
        &BTreeMap::new(),
        insets,
        open_diff,
        Arc::clone(&noop),
        &cb,
    );
    let _workstreams = workstreams_view(std::slice::from_ref(&ws), insets, open_ws);
    let target = CaptureTarget {
        agent_path: "/agent/100".to_string(),
        label: "Personal".to_string(),
        is_personal: true,
    };
    let _capture = capture_view(
        &[target],
        Some("/agent/100"),
        "Ship HIG".to_string(),
        insets,
        None,
        &cb,
    );

    // Native iOS detent sheets construct cleanly and ActiveSheet state transitions are well-typed.
    let _host_sheet = host_settings_sheet(&state, insets, &cb, Arc::clone(&noop));
    let _diff_sheet = diff_evidence_sheet(&card, insets, &cb, Arc::clone(&noop));
    let _ws_sheet = workstream_detail_sheet(&ws, "Focus on tests".to_string(), insets, &cb, noop);

    assert_eq!(ActiveSheet::default(), ActiveSheet::None);
    assert_ne!(
        ActiveSheet::HostSettings,
        ActiveSheet::WorkstreamDetail {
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
    .with_ota_manifest_url(DEFAULT_OTA_MANIFEST_URL);

    // Same version -> UpToDate, InstallUpdate fails closed without opening a URL.
    let same_manifest = OtaManifest {
        bundle_identifier: crate::APP_ID.to_string(),
        bundle_version: CURRENT_APP_VERSION.to_string(),
        title: "Alan".to_string(),
        ipa_url: "https://officelab.stonecat-goldeye.ts.net/alan-ios/alan-ios.ipa".to_string(),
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
        ipa_url: "https://officelab.stonecat-goldeye.ts.net/alan-ios/alan-ios.ipa".to_string(),
    };
    let available = controller.apply_ota_manifest(&newer_manifest).unwrap();
    let expected_url = build_itms_services_url(DEFAULT_OTA_MANIFEST_URL).unwrap();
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

    // DisconnectHost clears paired state cleanly.
    let disconnected = controller.handle_action(UiAction::DisconnectHost).await;
    assert!(disconnected.host_label.is_empty());
    assert_eq!(disconnected.transport_state, TransportState::Disconnected);

    // begin_update_check publishes Checking immediately and deduplicates repeated taps.
    let first_url = controller.begin_update_check();
    assert_eq!(first_url.as_deref(), Some(DEFAULT_OTA_MANIFEST_URL));
    assert_eq!(controller.update_status(), &UpdateStatus::Checking);
    assert!(controller.begin_update_check().is_none());

    // Installed bundle version override (--version packaging) prevents re-offering same/older bundle.
    let mut packaged = AlanIosController::new(
        Arc::clone(&platform) as Arc<dyn crate::platform_ios::PlatformIos>,
        Arc::new(NoopConnector),
        "Morris iPhone Air",
        None,
    )
    .with_ota_manifest_url(DEFAULT_OTA_MANIFEST_URL)
    .with_installed_version("0.2.0");
    let manifest_020 = OtaManifest {
        bundle_identifier: crate::APP_ID.to_string(),
        bundle_version: "0.2.0".to_string(),
        title: "Alan".to_string(),
        ipa_url: "https://officelab.stonecat-goldeye.ts.net/alan-ios/alan-ios.ipa".to_string(),
    };
    assert_eq!(
        packaged.apply_ota_manifest(&manifest_020).unwrap(),
        UpdateStatus::UpToDate {
            current_version: "0.2.0".to_string(),
        }
    );
}
