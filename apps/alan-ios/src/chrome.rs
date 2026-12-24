//! Floating iOS 26 Liquid Glass top chrome for the Two-Layer Apple HIG shell:
//! - **Level 1 (Home)**: 3 crisp elements in 1 row below top safe area:
//!   minimal `Alan` monogram · Floating Liquid Glass Host Switcher Pill (`laptop` + live dot + host + `⌄`)
//!   · Paired Liquid Glass Pill (Filter toggle + Settings gear with amber OTA dot).
//! - **Level 2 (Workstream Detail)**: `< Alan` Liquid Glass back pill · title/subtitle · `···` Actions button.

use std::sync::Arc;

use nsh_core::GlassEffect;
use nsh_core::prelude::*;

use crate::ota_update::UpdateStatus;
use crate::remote_client::TransportState;
use crate::theme::{
    HIG_CONTROL_GAP_PT, HIG_HORIZONTAL_MARGIN_PT, HIG_MIN_TAP_TARGET_PT, PILL_RADIUS_PT,
    TOP_CHROME_HEIGHT_PT, ThemePalette, icons,
};
use crate::views::SafeAreaInsets;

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

/// Top padding inside the Home scrollable list so content begins cleanly below
/// the floating Liquid Glass top bar while scrolling edge-to-edge behind it.
pub fn content_top_clearance(insets: SafeAreaInsets) -> f32 {
    insets.top + TOP_CHROME_HEIGHT_PT + 20.0
}

/// Top padding inside the Workstream Detail Tape so content begins cleanly below
/// the floating `< Alan · Title · ···` navigation bar.
pub fn detail_top_clearance(insets: SafeAreaInsets) -> f32 {
    insets.top + TOP_CHROME_HEIGHT_PT + 16.0
}

/// Level 1 Home floating Liquid Glass top bar (3 crisp elements in 1 row below top safe area):
/// - Left: minimal `Alan` monogram mark.
/// - Center-left: Floating Liquid Glass Host Switcher Pill (`laptop` + live dot + host name + `⌄`).
/// - Right: Paired Liquid Glass Pill containing Filter (`needs_you_only` toggle) + Settings gear
///   (with subtle amber dot when an OTA update is available) inside ONE shared glass capsule.
#[allow(
    clippy::too_many_arguments,
    reason = "pure top chrome projection taking host/transport/update/filter state, insets, scroll ref, and callbacks"
)]
pub fn home_top_chrome(
    host_label: &str,
    transport_state: &TransportState,
    update_status: &UpdateStatus,
    needs_you_filter: bool,
    status_banner: Option<&str>,
    insets: SafeAreaInsets,
    scroll_ref: Option<ElementRef>,
    on_toggle_filter: Arc<dyn Fn() + Send + Sync>,
    on_open_settings: Arc<dyn Fn() + Send + Sync>,
) -> View {
    let has_ota_update = matches!(update_status, UpdateStatus::Available { .. });
    let dot_color = status_dot_color(transport_state);
    let host_title = if host_label.is_empty() {
        "Pair Mac".to_string()
    } else {
        host_label.to_string()
    };
    let open_host_sheet = Arc::clone(&on_open_settings);

    // 1. Minimal Alan brand monogram on the left.
    let brand_mark = hstack().min_h(px(HIG_MIN_TAP_TARGET_PT)).pr(px(2.0)).child(
        text("Alan")
            .text_size(px(19.0))
            .font_weight(FontWeight::BOLD)
            .letter_spacing(px(-0.6))
            .text_color(ThemePalette::TEXT_PRIMARY),
    );

    // 2. Center-left Floating Liquid Glass Host Switcher Pill (laptop + dot + host + ⌄).
    let host_pill = hstack()
        .min_w(px(HIG_MIN_TAP_TARGET_PT))
        .min_h(px(HIG_MIN_TAP_TARGET_PT))
        .px(px(13.0))
        .gap(px(7.0))
        .rounded(px(PILL_RADIUS_PT))
        .border_curve(BorderCurve::Continuous)
        .bg(ThemePalette::glass_chrome_tint())
        .backdrop_blur(px(24.0))
        .glass_effect(GlassEffect::Regular.interactive())
        .border_1()
        .border_color(ThemePalette::BORDER_HAIRLINE)
        .cursor_pointer()
        .on_press(move || {
            haptic(Haptic::Selection);
            open_host_sheet();
        })
        .child(icons::symbol_svg(
            icons::LAPTOP,
            15.0,
            ThemePalette::TEXT_SECONDARY,
        ))
        .child(
            view()
                .w(px(7.0))
                .h(px(7.0))
                .rounded(px(PILL_RADIUS_PT))
                .bg(dot_color),
        )
        .child(
            text(host_title)
                .text_size(px(14.5))
                .font_weight(FontWeight::SEMIBOLD)
                .letter_spacing(px(-0.2))
                .text_color(ThemePalette::TEXT_PRIMARY)
                .truncate(),
        )
        .child(icons::symbol_svg(
            icons::CHEVRON_DOWN,
            13.0,
            ThemePalette::TEXT_TERTIARY,
        ));

    // 3. Right Paired Liquid Glass Pill: Filter toggle + Settings gear inside ONE shared capsule.
    let filter_color = if needs_you_filter {
        ThemePalette::ACCENT_BLUE
    } else {
        ThemePalette::TEXT_PRIMARY
    };
    let mut filter_btn = hstack()
        .w(px(40.0))
        .h(px(HIG_MIN_TAP_TARGET_PT))
        .justify_center()
        .rounded(px(PILL_RADIUS_PT))
        .cursor_pointer()
        .on_press(move || {
            haptic(Haptic::Selection);
            on_toggle_filter();
        })
        .child(icons::symbol_svg(icons::FILTER, 17.0, filter_color));
    if needs_you_filter {
        filter_btn = filter_btn.bg(ThemePalette::ACCENT_BLUE_TINT);
    }

    let mut gear_btn = hstack()
        .relative()
        .w(px(40.0))
        .h(px(HIG_MIN_TAP_TARGET_PT))
        .justify_center()
        .rounded(px(PILL_RADIUS_PT))
        .cursor_pointer()
        .on_press(move || {
            haptic(Haptic::Selection);
            on_open_settings();
        })
        .child(icons::symbol_svg(
            icons::GEAR,
            18.0,
            ThemePalette::TEXT_PRIMARY,
        ));
    if has_ota_update {
        gear_btn = gear_btn.child(
            view()
                .absolute()
                .top(px(8.0))
                .right(px(7.0))
                .w(px(7.0))
                .h(px(7.0))
                .rounded(px(PILL_RADIUS_PT))
                .bg(ThemePalette::STATUS_AMBER),
        );
    }

    let paired_right_pill = hstack()
        .min_h(px(HIG_MIN_TAP_TARGET_PT))
        .px(px(4.0))
        .gap(px(2.0))
        .rounded(px(PILL_RADIUS_PT))
        .border_curve(BorderCurve::Continuous)
        .bg(ThemePalette::glass_chrome_tint())
        .backdrop_blur(px(24.0))
        .glass_effect(GlassEffect::Regular.interactive())
        .border_1()
        .border_color(ThemePalette::BORDER_HAIRLINE)
        .child(filter_btn)
        .child(gear_btn);

    let left_group = hstack()
        .flex_1()
        .min_w(px(0.0))
        .gap(px(10.0))
        .pointer_events(PointerEvents::BoxNone)
        .child(brand_mark)
        .child(host_pill);

    let mut row = hstack()
        .w_full()
        .justify_between()
        .gap(px(HIG_CONTROL_GAP_PT))
        .pointer_events(PointerEvents::BoxNone)
        .child(left_group)
        .child(paired_right_pill);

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
                .py(px(5.0))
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

/// Level 2 Workstream Detail push navigation bar:
/// - Left: `< Alan` Liquid Glass back pill.
/// - Center: Workstream title + mono `host · /agent/<pid>` subtitle.
/// - Right: `···` circular Liquid Glass button opening the Actions sheet (`Takeover` / `Hand Back`, `Interrupt`).
#[allow(
    clippy::too_many_arguments,
    reason = "pure detail top chrome projection taking title, subtitle, optional banner, insets, scroll ref, and callbacks"
)]
pub fn detail_top_chrome(
    title: &str,
    subtitle: &str,
    status_banner: Option<&str>,
    insets: SafeAreaInsets,
    scroll_ref: Option<ElementRef>,
    on_back: Arc<dyn Fn() + Send + Sync>,
    on_open_actions: Arc<dyn Fn() + Send + Sync>,
) -> View {
    let back_pill = hstack()
        .min_w(px(HIG_MIN_TAP_TARGET_PT))
        .min_h(px(HIG_MIN_TAP_TARGET_PT))
        .pl(px(10.0))
        .pr(px(14.0))
        .gap(px(4.0))
        .rounded(px(PILL_RADIUS_PT))
        .border_curve(BorderCurve::Continuous)
        .bg(ThemePalette::glass_chrome_tint())
        .backdrop_blur(px(24.0))
        .glass_effect(GlassEffect::Regular.interactive())
        .border_1()
        .border_color(ThemePalette::BORDER_HAIRLINE)
        .cursor_pointer()
        .on_press(move || {
            haptic(Haptic::Selection);
            on_back();
        })
        .child(icons::symbol_svg(
            icons::CHEVRON_LEFT,
            17.0,
            ThemePalette::TEXT_PRIMARY,
        ))
        .child(
            text("Alan")
                .text_size(px(15.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(ThemePalette::TEXT_PRIMARY),
        );

    let center_title = vstack()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .gap(px(1.0))
        .px(px(6.0))
        .child(
            text(title.to_string())
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .letter_spacing(px(-0.25))
                .text_color(ThemePalette::TEXT_PRIMARY)
                .truncate(),
        )
        .child(
            text(subtitle.to_string())
                .text_size(px(11.0))
                .font_family("Menlo")
                .text_color(ThemePalette::TEXT_SECONDARY)
                .truncate(),
        );

    let actions_btn = hstack()
        .w(px(HIG_MIN_TAP_TARGET_PT))
        .h(px(HIG_MIN_TAP_TARGET_PT))
        .justify_center()
        .rounded(px(PILL_RADIUS_PT))
        .border_curve(BorderCurve::Continuous)
        .bg(ThemePalette::glass_chrome_tint())
        .backdrop_blur(px(24.0))
        .glass_effect(GlassEffect::Regular.interactive())
        .border_1()
        .border_color(ThemePalette::BORDER_HAIRLINE)
        .cursor_pointer()
        .on_press(move || {
            haptic(Haptic::Selection);
            on_open_actions();
        })
        .child(icons::symbol_svg(
            icons::ELLIPSIS,
            18.0,
            ThemePalette::TEXT_PRIMARY,
        ));

    let mut row = hstack()
        .w_full()
        .justify_between()
        .gap(px(HIG_CONTROL_GAP_PT))
        .pointer_events(PointerEvents::BoxNone)
        .child(back_pill)
        .child(center_title)
        .child(actions_btn);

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
                .py(px(5.0))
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
