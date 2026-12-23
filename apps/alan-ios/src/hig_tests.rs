//! Headless Apple HIG layout and in-app OTA update tests for `apps/alan-ios`.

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
};
use crate::views::{
    ActionCallback, HIG_CONTROL_GAP_PT, HIG_HORIZONTAL_MARGIN_PT, HIG_IOS_FALLBACK_BOTTOM_INSET_PT,
    HIG_IOS_FALLBACK_TOP_INSET_PT, HIG_MIN_TAP_TARGET_PT, HIG_TAB_BAR_HEIGHT_PT, MobileUiState,
    SafeAreaInsets, capture_view, effective_safe_area_insets, status_header, tab_bar,
    workstreams_view, yields_view,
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
fn hig_constants_satisfy_apple_ios_guidelines() {
    const {
        assert!(HIG_MIN_TAP_TARGET_PT >= 44.0);
        assert!(HIG_CONTROL_GAP_PT >= 8.0);
        assert!(HIG_HORIZONTAL_MARGIN_PT >= 16.0);
        assert!(HIG_TAB_BAR_HEIGHT_PT >= 49.0);
        assert!(HIG_IOS_FALLBACK_TOP_INSET_PT >= 59.0);
        assert!(HIG_IOS_FALLBACK_BOTTOM_INSET_PT >= 34.0);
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
fn views_construct_cleanly_with_hig_insets_and_update_states() {
    let cb: ActionCallback = Arc::new(|_| {});
    let insets = SafeAreaInsets {
        top: 62.0,
        right: 0.0,
        bottom: 34.0,
        left: 0.0,
    };
    let state = MobileUiState {
        active_tab: MobileTab::Yields,
        update_status: UpdateStatus::Available {
            latest_version: "9.9.9".to_string(),
            install_url: build_itms_services_url(DEFAULT_OTA_MANIFEST_URL).unwrap(),
        },
        ..MobileUiState::default()
    };
    let _header = status_header(&state, insets, &cb);
    let _tab = tab_bar(MobileTab::Capture, insets, &cb);

    let card = YieldCard::from_files(
        "/agent/200",
        "r1",
        "confirmation",
        "Approve?",
        r#"{"title":"Approve","options":["approve","reject"]}"#,
        None,
    );
    let _yields = yields_view(&[card], Some("r1"), &BTreeMap::new(), insets, &cb);
    let ws = WorkstreamSummary {
        pid: 200,
        agent_path: "/agent/200".to_string(),
        title: "HIG Fix".to_string(),
        is_personal: false,
        activity: WorkstreamActivity::Running,
        delegation: None,
        pending_yield_count: 0,
        stream_offset: 0,
        new_output_delta: String::new(),
    };
    let _workstreams = workstreams_view(&[ws], &BTreeMap::new(), insets, &cb);
    let target = CaptureTarget {
        agent_path: "/agent/100".to_string(),
        label: "Personal".to_string(),
        is_personal: true,
    };
    let _capture = capture_view(&[target], Some("/agent/100"), "Ship HIG", insets, &cb);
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
