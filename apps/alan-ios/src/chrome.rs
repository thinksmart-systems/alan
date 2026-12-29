//! Navigation chrome. Home shows the active machine and one entry to Settings.
//! Detail keeps the source machine visible when two agents share a name.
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

/// Home header with an inline machine identity and a single settings button.
#[allow(
    clippy::too_many_arguments,
    reason = "pure top chrome projection taking host/transport/update/filter state, insets, scroll ref, and callbacks"
)]
pub fn home_top_chrome(
    host_label: &str,
    transport_state: Option<&TransportState>,
    update_status: &UpdateStatus,
    needs_you_filter: bool,
    insets: SafeAreaInsets,
    scroll_ref: Option<ElementRef>,
    on_toggle_filter: Arc<dyn Fn() + Send + Sync>,
    on_open_settings: Arc<dyn Fn() + Send + Sync>,
) -> View {
    let has_ota_update = matches!(update_status, UpdateStatus::Available { .. });
    let is_paired = !host_label.is_empty();
    let mut left_group = hstack()
        .flex_1()
        .min_w(px(0.))
        .gap(px(10.))
        .child(icons::alan_wordmark(21., ThemePalette::TEXT_PRIMARY));
    if is_paired {
        if let Some(transport) = transport_state {
            left_group = left_group.child(
                view()
                    .w(px(8.))
                    .h(px(8.))
                    .rounded(px(PILL_RADIUS_PT))
                    .bg(status_dot_color(transport)),
            );
        }
        left_group = left_group.child(
            text(host_label.to_owned())
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .text_size(px(15.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(ThemePalette::TEXT_SECONDARY),
        );
    }
    let mut gear_btn = hstack()
        .role(AccessibilityRole::Button)
        .label("Settings")
        .relative()
        .w(px(HIG_MIN_TAP_TARGET_PT))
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

    let right_pill = if is_paired {
        let filter_icon_color = if needs_you_filter {
            ThemePalette::TEXT_ON_ACCENT
        } else {
            ThemePalette::TEXT_PRIMARY
        };
        let mut filter_badge = hstack()
            .w(px(34.0))
            .h(px(34.0))
            .justify_center()
            .rounded(px(PILL_RADIUS_PT))
            .child(icons::symbol_svg(icons::FILTER, 16.0, filter_icon_color));
        if needs_you_filter {
            filter_badge = filter_badge.bg(ThemePalette::ACTION_PRIMARY);
        }
        let filter_btn = hstack()
            .w(px(HIG_MIN_TAP_TARGET_PT))
            .role(AccessibilityRole::Button)
            .label(if needs_you_filter {
                "Show all workstreams"
            } else {
                "Show only work that needs you"
            })
            .h(px(HIG_MIN_TAP_TARGET_PT))
            .justify_center()
            .rounded(px(PILL_RADIUS_PT))
            .cursor_pointer()
            .on_press(move || {
                haptic(Haptic::Selection);
                on_toggle_filter();
            })
            .child(filter_badge);

        hstack()
            .min_h(px(HIG_MIN_TAP_TARGET_PT))
            .px(px(4.0))
            .gap(px(HIG_CONTROL_GAP_PT))
            .rounded(px(PILL_RADIUS_PT))
            .border_curve(BorderCurve::Continuous)
            .bg(ThemePalette::glass_chrome_tint())
            .backdrop_blur(px(24.0))
            .glass_effect(GlassEffect::Regular.interactive())
            .child(filter_btn)
            .child(gear_btn)
    } else {
        hstack()
            .w(px(HIG_MIN_TAP_TARGET_PT))
            .h(px(HIG_MIN_TAP_TARGET_PT))
            .justify_center()
            .rounded(px(PILL_RADIUS_PT))
            .border_curve(BorderCurve::Continuous)
            .bg(ThemePalette::glass_chrome_tint())
            .backdrop_blur(px(24.0))
            .glass_effect(GlassEffect::Regular.interactive())
            .child(gear_btn)
    };

    let mut row = hstack()
        .w_full()
        .justify_between()
        .gap(px(HIG_CONTROL_GAP_PT))
        .pointer_events(PointerEvents::BoxNone)
        .child(left_group)
        .child(right_pill);

    if let Some(scroll_handle) = scroll_ref {
        row = row.scroll_edge_element(Some(scroll_handle), ScrollEdge::Top);
    }

    vstack()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .right(px(0.0))
        .pt(px(insets.top + 8.0))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT))
        .pointer_events(PointerEvents::BoxNone)
        .child(row)
}

/// Level 2 Workstream Detail push navigation bar:
/// - Left: `< Alan` Liquid Glass back pill.
/// - Center: Workstream title and machine name.
/// - Right: `···` circular Liquid Glass button opening the Actions sheet (`Takeover` / `Hand Back`, `Interrupt`).
pub fn detail_top_chrome(
    title: &str,
    subtitle: &str,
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
                .text_size(px(17.0))
                .font_weight(FontWeight::SEMIBOLD)
                .letter_spacing(px(-0.25))
                .text_color(ThemePalette::TEXT_PRIMARY)
                .truncate(),
        )
        .child(
            text(subtitle.to_string())
                .text_size(px(13.0))
                .text_color(ThemePalette::TEXT_SECONDARY)
                .truncate(),
        );

    let actions_btn = hstack()
        .role(AccessibilityRole::Button)
        .label("Workstream actions")
        .w(px(HIG_MIN_TAP_TARGET_PT))
        .h(px(HIG_MIN_TAP_TARGET_PT))
        .justify_center()
        .rounded(px(PILL_RADIUS_PT))
        .border_curve(BorderCurve::Continuous)
        .bg(ThemePalette::glass_chrome_tint())
        .backdrop_blur(px(24.0))
        .glass_effect(GlassEffect::Regular.interactive())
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

    vstack()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .right(px(0.0))
        .pt(px(insets.top + 8.0))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT))
        .pointer_events(PointerEvents::BoxNone)
        .child(row)
}
