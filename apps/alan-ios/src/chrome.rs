//! Floating Liquid Glass top chrome and native iOS 26 `TabBar` helpers for `apps/alan-ios`.

use std::sync::Arc;

use nsh_core::GlassEffect;
use nsh_core::mobile::{TabBarItem, TabIcon};
use nsh_core::prelude::*;

use crate::controller::{MobileTab, UiAction};
use crate::ota_update::UpdateStatus;
use crate::remote_client::TransportState;
use crate::theme::{
    HIG_CONTROL_GAP_PT, HIG_HORIZONTAL_MARGIN_PT, HIG_MIN_TAP_TARGET_PT, HIG_TAB_BAR_HEIGHT_PT,
    PILL_RADIUS_PT, TOP_CHROME_HEIGHT_PT, ThemePalette, icons,
};
use crate::views::{ActionCallback, SafeAreaInsets};

fn hstack() -> View {
    view().flex().flex_row().items_center()
}

fn vstack() -> View {
    view().flex().flex_col()
}

/// Semantic connection status dot color (green live / amber connecting / red offline).
pub fn status_dot_color(state: &TransportState) -> AdaptiveColor {
    match state {
        TransportState::Connected { .. } => ThemePalette::STATUS_LIVE,
        TransportState::Connecting | TransportState::Suspended { .. } => ThemePalette::STATUS_AMBER,
        TransportState::Offline { .. } | TransportState::Disconnected => {
            ThemePalette::STATUS_DANGER
        }
    }
}

/// Build the 3 native iOS 26 Liquid Glass `TabBar` items with SF Symbols and live Yield badge.
pub fn native_tab_bar_items(pending_yield_count: usize) -> Vec<TabBarItem> {
    let mut inbox = TabBarItem::new("Inbox")
        .icon(TabIcon::symbol("tray.and.arrow.down"))
        .selected_icon(TabIcon::symbol("tray.and.arrow.down.fill"));
    if pending_yield_count > 0 {
        inbox = inbox.badge(pending_yield_count.to_string());
    }
    let workstreams = TabBarItem::new("Workstreams")
        .icon(TabIcon::symbol("cpu"))
        .selected_icon(TabIcon::symbol("cpu.fill"));
    let capture = TabBarItem::new("Capture")
        .icon(TabIcon::symbol("mic.circle"))
        .selected_icon(TabIcon::symbol("mic.circle.fill"));
    vec![inbox, workstreams, capture]
}

/// Map a [`MobileTab`] to its 0-based `UITabBar` index.
pub fn tab_to_index(tab: MobileTab) -> u32 {
    match tab {
        MobileTab::Yields => 0,
        MobileTab::Workstreams => 1,
        MobileTab::Capture => 2,
    }
}

/// Map a 0-based `UITabBar` index back to [`MobileTab`].
pub fn index_to_tab(index: u32) -> MobileTab {
    match index {
        1 => MobileTab::Workstreams,
        2 => MobileTab::Capture,
        _ => MobileTab::Yields,
    }
}

/// Top padding inside scrollable screens so content begins cleanly below the floating chrome
/// while scrolling edge-to-edge behind it.
pub fn content_top_clearance(insets: SafeAreaInsets) -> f32 {
    insets.top + TOP_CHROME_HEIGHT_PT + 20.0
}

/// Compact floating ~44pt Liquid Glass top chrome replacing the 3-row debug header.
///
/// - Left interactive glass pill: status dot + host name -> opens **Host & Settings Sheet**.
/// - Right 44×44pt circular interactive glass button: Refresh icon + amber badge dot when OTA available.
#[allow(
    clippy::too_many_arguments,
    reason = "pure chrome projection taking host/transport/update slices, insets, scroll ref, and callbacks"
)]
pub fn floating_top_chrome(
    host_label: &str,
    transport_state: &TransportState,
    update_status: &UpdateStatus,
    status_banner: Option<&str>,
    insets: SafeAreaInsets,
    scroll_ref: Option<ElementRef>,
    on_open_host_sheet: Arc<dyn Fn() + Send + Sync>,
    on_action: &ActionCallback,
) -> View {
    let dot_color = status_dot_color(transport_state);
    let host_title = if host_label.is_empty() {
        "Pair Mac".to_string()
    } else {
        host_label.to_string()
    };
    let has_ota_update = matches!(update_status, UpdateStatus::Available { .. });
    let refresh_cb = Arc::clone(on_action);

    let host_pill = hstack()
        .min_w(px(HIG_MIN_TAP_TARGET_PT))
        .min_h(px(TOP_CHROME_HEIGHT_PT))
        .px(px(14.0))
        .gap(px(8.0))
        .rounded(px(PILL_RADIUS_PT))
        .border_curve(BorderCurve::Continuous)
        .bg(ThemePalette::glass_chrome_tint())
        .backdrop_blur(px(20.0))
        .glass_effect(GlassEffect::Regular.interactive())
        .border_1()
        .border_color(ThemePalette::BORDER_HAIRLINE)
        .cursor_pointer()
        .on_press(move || {
            haptic(Haptic::Selection);
            on_open_host_sheet();
        })
        .child(
            view()
                .w(px(8.0))
                .h(px(8.0))
                .rounded(px(PILL_RADIUS_PT))
                .bg(dot_color),
        )
        .child(
            text(host_title)
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .letter_spacing(px(-0.2))
                .text_color(ThemePalette::TEXT_PRIMARY)
                .truncate(),
        )
        .child(icons::symbol_svg(
            icons::CHEVRON_RIGHT,
            13.0,
            ThemePalette::TEXT_TERTIARY,
        ));

    let mut refresh_btn = hstack()
        .relative()
        .w(px(HIG_MIN_TAP_TARGET_PT))
        .h(px(HIG_MIN_TAP_TARGET_PT))
        .justify_center()
        .rounded(px(PILL_RADIUS_PT))
        .border_curve(BorderCurve::Continuous)
        .bg(ThemePalette::glass_chrome_tint())
        .backdrop_blur(px(20.0))
        .glass_effect(GlassEffect::Regular.interactive())
        .border_1()
        .border_color(ThemePalette::BORDER_HAIRLINE)
        .cursor_pointer()
        .on_press(move || {
            haptic(Haptic::Impact(HapticImpact::Light));
            refresh_cb(UiAction::Refresh);
        })
        .child(icons::symbol_svg(
            icons::REFRESH,
            18.0,
            ThemePalette::TEXT_PRIMARY,
        ));

    if has_ota_update {
        refresh_btn = refresh_btn.child(
            view()
                .absolute()
                .top(px(6.0))
                .right(px(6.0))
                .w(px(8.0))
                .h(px(8.0))
                .rounded(px(PILL_RADIUS_PT))
                .bg(ThemePalette::STATUS_AMBER),
        );
    }

    let mut row = hstack()
        .w_full()
        .justify_between()
        .gap(px(HIG_CONTROL_GAP_PT))
        .pointer_events(PointerEvents::BoxNone)
        .child(host_pill)
        .child(refresh_btn);

    if let Some(scroll_handle) = scroll_ref {
        row = row.scroll_edge_element(Some(scroll_handle), ScrollEdge::Top);
    }

    let mut chrome = vstack()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .right(px(0.0))
        .pt(px(insets.top + 8.0))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT))
        .gap(px(6.0))
        .pointer_events(PointerEvents::BoxNone)
        .child(row);

    if let Some(banner) = status_banner
        && !banner.trim().is_empty()
    {
        chrome = chrome.child(
            hstack()
                .pointer_events(PointerEvents::None)
                .px(px(12.0))
                .py(px(6.0))
                .rounded(px(PILL_RADIUS_PT))
                .border_curve(BorderCurve::Continuous)
                .bg(ThemePalette::SURFACE_CARD)
                .border_1()
                .border_color(ThemePalette::BORDER_HAIRLINE)
                .child(
                    text(banner.to_string())
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ThemePalette::TEXT_SECONDARY)
                        .number_of_lines(1),
                ),
        );
    }

    chrome
}

/// Fallback floating Liquid Glass tab bar rendered on non-iOS hosts (macOS preview / headless tests)
/// where native `UITabBar` is unavailable.
pub fn fallback_tab_bar(
    active: MobileTab,
    pending_yield_count: usize,
    insets: SafeAreaInsets,
    on_action: &ActionCallback,
) -> View {
    let inbox_label = if pending_yield_count > 0 {
        format!("Inbox ({pending_yield_count})")
    } else {
        "Inbox".to_string()
    };
    let tabs = [
        (MobileTab::Yields, inbox_label),
        (MobileTab::Workstreams, "Workstreams".to_string()),
        (MobileTab::Capture, "Capture".to_string()),
    ];
    let mut pill = hstack()
        .w_full()
        .gap(px(HIG_CONTROL_GAP_PT))
        .p(px(6.0))
        .rounded(px(PILL_RADIUS_PT))
        .border_curve(BorderCurve::Continuous)
        .bg(ThemePalette::glass_chrome_tint())
        .backdrop_blur(px(24.0))
        .glass_effect(GlassEffect::Regular)
        .border_1()
        .border_color(ThemePalette::BORDER_HAIRLINE);

    for (tab, label) in tabs {
        let is_active = tab == active;
        let cb = Arc::clone(on_action);
        let mut item = hstack()
            .flex_1()
            .min_w(px(HIG_MIN_TAP_TARGET_PT))
            .min_h(px(HIG_TAB_BAR_HEIGHT_PT))
            .justify_center()
            .rounded(px(PILL_RADIUS_PT))
            .border_curve(BorderCurve::Continuous)
            .cursor_pointer()
            .on_press(move || {
                haptic(Haptic::Selection);
                cb(UiAction::SelectTab(tab));
            })
            .child(
                text(label)
                    .text_size(px(14.0))
                    .font_weight(if is_active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if is_active {
                        ThemePalette::ACCENT_BLUE
                    } else {
                        ThemePalette::TEXT_SECONDARY
                    }),
            );
        if is_active {
            item = item.bg(ThemePalette::ACCENT_BLUE_TINT);
        }
        pill = pill.child(item);
    }

    vstack()
        .w_full()
        .pt(px(6.0))
        .pb(px(insets.bottom + 8.0))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT))
        .child(pill)
}
