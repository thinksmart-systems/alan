//! Thin `nsh` (`nsh-core`) Two-Layer Apple HIG × Authentic Alan Liquid Glass views.
//!
//! Architecture:
//! - **Level 1 (Home)**: ONE unified Apple Inset Grouped List (`Needs You` → `Active` → `Quiet`)
//!   + ONE floating Liquid Glass Quick Dispatch capsule (`Ask Alan…` + mic + Klein Blue send).
//! - **Level 2 (Workstream Detail)**: ONE pure continuous editorial Tape (right-aligned soft well
//!   user bubbles, single collapsible quiet mono tool-steps line, crisp assistant prose directly
//!   on the Paper/Slate canvas) + ONE in-place morphing Liquid Glass bottom dock (Decision Dock
//!   when a blocking Yield is pending, or Reply Composer Capsule when clear).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use nsh_core::element::input;
use nsh_core::prelude::*;
use nsh_core::{GlassEffect, LineHeight};

use crate::ap_model::{
    MobileSnapshot, TapeEntry, WorkstreamActivity, WorkstreamSummary, YieldCard,
};
pub use crate::chrome::{
    content_top_clearance, detail_top_chrome, detail_top_clearance, home_top_chrome,
    status_dot_color,
};
use crate::controller::{MobileRoute, UiAction};
use crate::mascot::{self, MascotMood};
use crate::ota_update::UpdateStatus;
use crate::remote_client::TransportState;
use crate::sheets::capitalize_label;
pub use crate::theme::{
    CARD_PADDING_PT, CARD_RADIUS_PT, DETAIL_BOTTOM_CLEARANCE_PT, HIG_CONTROL_GAP_PT,
    HIG_HORIZONTAL_MARGIN_PT, HIG_IOS_FALLBACK_BOTTOM_INSET_PT, HIG_IOS_FALLBACK_TOP_INSET_PT,
    HIG_MIN_TAP_TARGET_PT, HOME_BOTTOM_CLEARANCE_PT, INNER_PREVIEW_RADIUS_PT, PILL_RADIUS_PT,
    TOP_CHROME_HEIGHT_PT, ThemePalette, icons,
};

/// Resolved safe-area insets in logical points applied around the root iOS shell.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SafeAreaInsets {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

/// Resolve effective safe-area insets from `nsh`'s reported [`EdgeInsets`].
///
/// On iOS (`is_ios == true`), uses UIKit's real insets when non-zero and falls back to
/// modern iPhone Dynamic Island / Home Indicator insets (`62pt` top, `34pt` bottom)
/// so interactive controls are never rendered underneath system chrome on first frame.
/// On non-iOS platforms (macOS preview / headless tests), preserves reported insets.
pub fn effective_safe_area_insets(reported: EdgeInsets, is_ios: bool) -> SafeAreaInsets {
    let top = reported.top.0.max(0.0);
    let right = reported.right.0.max(0.0);
    let bottom = reported.bottom.0.max(0.0);
    let left = reported.left.0.max(0.0);
    if is_ios {
        SafeAreaInsets {
            top: if top > 0.0 {
                top
            } else {
                HIG_IOS_FALLBACK_TOP_INSET_PT
            },
            right,
            bottom: if bottom > 0.0 {
                bottom
            } else {
                HIG_IOS_FALLBACK_BOTTOM_INSET_PT
            },
            left,
        }
    } else {
        SafeAreaInsets {
            top,
            right,
            bottom,
            left,
        }
    }
}

/// Callback invoked by thin NSH views whenever the user triggers an interactive mobile action.
pub type ActionCallback = Arc<dyn Fn(UiAction) + Send + Sync>;

/// Pure view model passed into the thin NSH root component.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MobileUiState {
    pub route: MobileRoute,
    pub host_label: String,
    pub transport_state: TransportState,
    pub focused_yield_id: Option<String>,
    pub snapshot: MobileSnapshot,
    pub tape_by_agent: BTreeMap<String, Vec<TapeEntry>>,
    pub pairing_token_draft: String,
    pub yield_drafts: BTreeMap<(String, String), String>,
    pub guidance_drafts: BTreeMap<String, String>,
    pub capture_draft: String,
    pub selected_capture_agent: Option<String>,
    pub status_banner: Option<String>,
    pub update_status: UpdateStatus,
    pub installed_version: String,
}

fn hstack() -> View {
    view().flex().flex_row().items_center()
}

fn vstack() -> View {
    view().flex().flex_col()
}

/// HIG-compliant capsule pill button guaranteed >= 44×44pt with optional monochrome vector icon.
pub(crate) fn pill_button(
    label: impl Into<SharedString>,
    icon_svg: Option<icons::IconSpec>,
    bg_color: AdaptiveColor,
    text_color: AdaptiveColor,
    on_press: impl Fn() + 'static,
) -> View {
    let mut btn = hstack()
        .min_w(px(HIG_MIN_TAP_TARGET_PT))
        .min_h(px(HIG_MIN_TAP_TARGET_PT))
        .px(px(18.0))
        .py(px(10.0))
        .gap(px(8.0))
        .justify_center()
        .rounded(px(PILL_RADIUS_PT))
        .border_curve(BorderCurve::Continuous)
        .bg(bg_color)
        .cursor_pointer()
        .on_press(on_press);
    if let Some(icon_spec) = icon_svg {
        btn = btn.child(icons::symbol_svg(icon_spec, 16.0, text_color));
    }
    btn.child(
        text(label.into())
            .text_size(px(15.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(text_color),
    )
}

/// Prioritize Yield cards with FaceID Approvals first, then Questions/Input.
pub fn prioritized_yields(yields: &[YieldCard]) -> Vec<&YieldCard> {
    let mut ordered: Vec<&YieldCard> = yields.iter().collect();
    ordered.sort_by_key(|card| if card.requires_biometric { 0_u8 } else { 1_u8 });
    ordered
}

/// Select the blocking Yield to display on a Workstream Detail screen:
/// prefers the notification-focused Yield (`focused_yield_id`) when it belongs to this
/// workstream, otherwise falls back to the highest-priority pending Yield.
pub fn select_blocking_yield<'a>(
    ws_yields: &'a [YieldCard],
    focused_yield_id: Option<&str>,
) -> Option<&'a YieldCard> {
    if let Some(target) = focused_yield_id
        && let Some(matched) = ws_yields
            .iter()
            .find(|card| crate::controller::yield_matches_focus(card, target))
    {
        return Some(matched);
    }
    prioritized_yields(ws_yields).into_iter().next()
}

/// Group workstreams strictly into `(Needs You, Active, Quiet)` for the Home Inset Grouped List.
pub fn group_workstreams(
    workstreams: &[WorkstreamSummary],
) -> (
    Vec<&WorkstreamSummary>,
    Vec<&WorkstreamSummary>,
    Vec<&WorkstreamSummary>,
) {
    let mut needs_you = Vec::new();
    let mut active = Vec::new();
    let mut quiet = Vec::new();
    for ws in workstreams {
        if ws.pending_yield_count > 0 || ws.activity == WorkstreamActivity::Paused {
            needs_you.push(ws);
        } else if ws.activity == WorkstreamActivity::Running {
            active.push(ws);
        } else {
            quiet.push(ws);
        }
    }
    (needs_you, active, quiet)
}

fn workstream_row_cue(ws: &WorkstreamSummary) -> &'static str {
    if ws.pending_yield_count > 0 || ws.activity == WorkstreamActivity::Paused {
        "Needs you"
    } else if ws.activity == WorkstreamActivity::Running {
        "Live"
    } else {
        "Ready"
    }
}

/// Level 1 Home content: ZERO boxed cards / ZERO inset borders on the full-bleed canvas.
/// Collapsible muted section headers (`folder` icon + group name + `⌄` chevron, with
/// `Needs You` pinned at top only when blocking Yields exist) and generous borderless
/// single-line rows (`~46pt` tall, clean `16pt` title on left, subtle activity dot or
/// muted relative status on right).
#[allow(
    clippy::too_many_arguments,
    reason = "pure borderless Home list projection taking workstreams, yields, filter/collapse state, insets, and callbacks"
)]
pub fn home_list_view(
    workstreams: &[WorkstreamSummary],
    _yields: &[YieldCard],
    host_label: &str,
    needs_you_only: bool,
    collapsed_groups: &BTreeSet<String>,
    insets: SafeAreaInsets,
    on_toggle_group: Arc<dyn Fn(String) + Send + Sync>,
    on_open_workstream: Arc<dyn Fn(String) + Send + Sync>,
    on_open_settings: Arc<dyn Fn() + Send + Sync>,
    on_clear_filter: Arc<dyn Fn() + Send + Sync>,
) -> View {
    let mut list = vstack()
        .w_full()
        .gap(px(20.0))
        .pt(px(content_top_clearance(insets)))
        .pb(px(insets.bottom + HOME_BOTTOM_CLEARANCE_PT))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT + 4.0))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT + 4.0));

    if workstreams.is_empty() {
        let (headline, subtitle) = if host_label.is_empty() {
            (
                "Pair Your Machine",
                "Connect a paired Mac or Linux host over Iroh to triage workstreams and approvals.",
            )
        } else {
            (
                "All Quiet",
                "Start a new task below or check your host connection in Settings.",
            )
        };
        let mut empty = vstack()
            .w_full()
            .items_center()
            .gap(px(12.0))
            .pt(px(80.0))
            .pb(px(56.0))
            .px(px(24.0))
            .child(mascot::hero_view(112.0))
            .child(
                text(headline)
                    .text_size(px(20.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .letter_spacing(px(-0.35))
                    .text_center()
                    .text_color(ThemePalette::TEXT_PRIMARY),
            )
            .child(
                text(subtitle)
                    .max_w(px(300.0))
                    .text_size(px(14.5))
                    .line_height(LineHeight::Multiple(1.42))
                    .text_center()
                    .text_color(ThemePalette::TEXT_SECONDARY),
            );
        if host_label.is_empty() {
            empty = empty.child(view().pt(px(8.0)).child(pill_button(
                "Pair Machine",
                Some(icons::QR_CODE),
                ThemePalette::ACTION_PRIMARY,
                ThemePalette::TEXT_ON_ACCENT,
                move || {
                    haptic(Haptic::Selection);
                    on_open_settings();
                },
            )));
        }
        return list.child(empty);
    }

    let (needs_you, active, quiet) = group_workstreams(workstreams);
    let running_total = active.len();
    if needs_you_only {
        let clear_cb = Arc::clone(&on_clear_filter);
        list = list.child(
            hstack()
                .w_full()
                .justify_between()
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(INNER_PREVIEW_RADIUS_PT))
                .border_curve(BorderCurve::Continuous)
                .bg(ThemePalette::ACCENT_BLUE_TINT)
                .child(
                    text("Filtered · Needs You")
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ThemePalette::ACCENT_BLUE),
                )
                .child(
                    hstack()
                        .min_h(px(28.0))
                        .px(px(8.0))
                        .cursor_pointer()
                        .on_press(move || {
                            haptic(Haptic::Selection);
                            clear_cb();
                        })
                        .child(
                            text("Show All")
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(ThemePalette::ACCENT_BLUE),
                        ),
                ),
        );
    }
    let sections: Vec<(&str, &str, Vec<&WorkstreamSummary>)> = if needs_you_only {
        vec![("needs_you", "Needs You", needs_you)]
    } else {
        vec![
            ("needs_you", "Needs You", needs_you),
            ("active", "Active", active),
            ("quiet", "Quiet", quiet),
        ]
    };

    let mut rendered_any = false;
    for (group_key, heading, items) in sections {
        if items.is_empty() {
            continue;
        }
        rendered_any = true;
        let is_collapsed = collapsed_groups.contains(group_key);
        let toggle_cb = Arc::clone(&on_toggle_group);
        let key_owned = group_key.to_string();
        let chevron_svg = if is_collapsed {
            icons::CHEVRON_RIGHT
        } else {
            icons::CHEVRON_DOWN
        };
        let header_icon_color = if group_key == "needs_you" {
            ThemePalette::STATUS_AMBER
        } else {
            ThemePalette::TEXT_TERTIARY
        };

        let mut section = vstack().w_full().gap(px(2.0)).child(
            hstack()
                .w_full()
                .min_h(px(34.0))
                .py(px(6.0))
                .gap(px(8.0))
                .cursor_pointer()
                .on_press(move || {
                    haptic(Haptic::Selection);
                    toggle_cb(key_owned.clone());
                })
                .child(icons::symbol_svg(icons::FOLDER, 14.0, header_icon_color))
                .child(
                    text(heading)
                        .text_size(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ThemePalette::TEXT_SECONDARY),
                )
                .child(icons::symbol_svg(
                    chevron_svg,
                    12.0,
                    ThemePalette::TEXT_TERTIARY,
                )),
        );

        if !is_collapsed {
            for ws in items {
                let open_cb = Arc::clone(&on_open_workstream);
                let agent_path = ws.agent_path.clone();
                let is_running =
                    ws.pending_yield_count == 0 && ws.activity == WorkstreamActivity::Running;
                let is_needs_you =
                    ws.pending_yield_count > 0 || ws.activity == WorkstreamActivity::Paused;

                let row_mood = mascot::mood_for_workstream(ws, running_total);
                let right_indicator = if is_running {
                    let cue_label = if row_mood == MascotMood::TurboGallop {
                        "Turbo"
                    } else {
                        "Live"
                    };
                    hstack()
                        .gap(px(6.0))
                        .child(mascot::silhouette_view(row_mood, 20.0))
                        .child(
                            text(cue_label)
                                .text_size(px(13.0))
                                .text_color(ThemePalette::TEXT_TERTIARY),
                        )
                } else if is_needs_you {
                    hstack()
                        .gap(px(6.0))
                        .child(mascot::silhouette_view(MascotMood::NeedsYou, 20.0))
                        .child(
                            text(workstream_row_cue(ws))
                                .text_size(px(13.0))
                                .text_color(ThemePalette::STATUS_AMBER),
                        )
                } else {
                    hstack().child(
                        text(workstream_row_cue(ws))
                            .text_size(px(13.0))
                            .text_color(ThemePalette::TEXT_TERTIARY),
                    )
                };

                let row = hstack()
                    .w_full()
                    .min_h(px(46.0))
                    .py(px(10.0))
                    .justify_between()
                    .gap(px(12.0))
                    .cursor_pointer()
                    .on_press(move || {
                        haptic(Haptic::Selection);
                        open_cb(agent_path.clone());
                    })
                    .child(
                        text(ws.title.clone())
                            .flex_1()
                            .text_size(px(16.0))
                            .letter_spacing(px(-0.2))
                            .text_color(ThemePalette::TEXT_PRIMARY)
                            .truncate(),
                    )
                    .child(right_indicator);

                section = section.child(row);
            }
        }

        list = list.child(section);
    }

    if !rendered_any && needs_you_only {
        list = list.child(
            vstack().w_full().items_center().py(px(48.0)).child(
                text("Nothing needs your attention")
                    .text_size(px(15.0))
                    .text_color(ThemePalette::TEXT_SECONDARY),
            ),
        );
    }

    list
}

/// Level 1 Home floating bottom Liquid Glass bar:
/// - Left/Main: Floating Liquid Glass Pill (`+ New on <host>…` composer input capsule + send).
/// - Right: Separate circular Liquid Glass button (`48×48pt`, Voice mic action).
pub fn home_quick_dispatch_dock(
    host_label: &str,
    draft_value: impl IntoReactive<String>,
    insets: SafeAreaInsets,
    scroll_ref: Option<ElementRef>,
    on_action: &ActionCallback,
) -> View {
    let draft_cb = Arc::clone(on_action);
    let voice_cb = Arc::clone(on_action);
    let submit_cb = Arc::clone(on_action);
    let placeholder = if host_label.is_empty() {
        "New task…".to_string()
    } else {
        format!("New on {host_label}…")
    };

    let composer_pill = hstack()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(48.0))
        .gap(px(8.0))
        .p(px(5.0))
        .pl(px(16.0))
        .rounded(px(PILL_RADIUS_PT))
        .border_curve(BorderCurve::Continuous)
        .bg(ThemePalette::glass_chrome_tint())
        .backdrop_blur(px(26.0))
        .glass_effect(GlassEffect::Regular.interactive())
        .child(icons::symbol_svg(
            icons::PLUS,
            16.0,
            ThemePalette::TEXT_SECONDARY,
        ))
        .child(
            input()
                .placeholder(placeholder)
                .value(draft_value)
                .on_change(move |next: &str| {
                    draft_cb(UiAction::UpdateCaptureDraft(next.to_owned()));
                })
                .flex_1()
                .min_h(px(40.0))
                .px(px(4.0))
                .text_color(ThemePalette::TEXT_PRIMARY),
        )
        .child(
            hstack()
                .w(px(38.0))
                .h(px(38.0))
                .justify_center()
                .rounded(px(PILL_RADIUS_PT))
                .border_curve(BorderCurve::Continuous)
                .bg(ThemePalette::ACTION_PRIMARY)
                .cursor_pointer()
                .on_press(move || {
                    haptic(Haptic::Notification(HapticNotification::Success));
                    submit_cb(UiAction::SubmitCapture);
                })
                .child(icons::symbol_svg(
                    icons::ARROW_UP,
                    15.0,
                    ThemePalette::TEXT_ON_ACCENT,
                )),
        );

    let voice_orb = hstack()
        .w(px(48.0))
        .h(px(48.0))
        .justify_center()
        .rounded(px(PILL_RADIUS_PT))
        .border_curve(BorderCurve::Continuous)
        .bg(ThemePalette::glass_chrome_tint())
        .backdrop_blur(px(26.0))
        .glass_effect(GlassEffect::Regular.interactive())
        .cursor_pointer()
        .on_press(move || {
            haptic(Haptic::Impact(HapticImpact::Light));
            voice_cb(UiAction::CaptureVoice);
        })
        .child(icons::symbol_svg(
            icons::MIC,
            19.0,
            ThemePalette::TEXT_PRIMARY,
        ));

    let mut row = hstack()
        .w_full()
        .gap(px(10.0))
        .pointer_events(PointerEvents::BoxNone)
        .child(composer_pill)
        .child(voice_orb);

    if let Some(scroll_handle) = scroll_ref {
        row = row.scroll_edge_element(Some(scroll_handle), ScrollEdge::Bottom);
    }

    vstack()
        .absolute()
        .bottom(px(0.0))
        .left(px(0.0))
        .right(px(0.0))
        .pb(px(insets.bottom + 14.0))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT))
        .pointer_events(PointerEvents::BoxNone)
        .child(row)
}

/// Level 2 Workstream Detail pure continuous editorial Tape:
/// - User messages: right-aligned soft well bubble (`SURFACE_ELEVATED`).
/// - Tool steps: single collapsible quiet mono line (`N steps ▾`, tap to expand/collapse).
/// - Assistant prose: crisp editorial text directly on the Paper/Slate canvas (NO box).
pub fn workstream_detail_tape_view(
    ws: &WorkstreamSummary,
    blocking_yield: Option<&YieldCard>,
    tape: &[TapeEntry],
    expanded_steps: &BTreeSet<String>,
    insets: SafeAreaInsets,
    on_toggle_steps: Arc<dyn Fn(String) + Send + Sync>,
) -> View {
    let default_mood = if blocking_yield.is_some()
        || ws.pending_yield_count > 0
        || ws.activity == WorkstreamActivity::Paused
    {
        Some(MascotMood::NeedsYou)
    } else if ws.activity == WorkstreamActivity::Running {
        Some(mascot::mood_for_workstream(ws, 1))
    } else {
        None
    };
    workstream_detail_tape_view_with_mood(
        ws,
        blocking_yield,
        tape,
        expanded_steps,
        default_mood,
        insets,
        on_toggle_steps,
    )
}

/// Level 2 Workstream Detail Tape with an explicit transport- and concurrency-aware
/// [`MascotMood`] (enabling Gear 2 turbo gallop and offline error silhouettes).
#[allow(
    clippy::too_many_arguments,
    reason = "pure Detail Tape projection accepting workstream, yield, tape, expanded steps, live mascot mood, insets, and toggle callback"
)]
pub fn workstream_detail_tape_view_with_mood(
    ws: &WorkstreamSummary,
    blocking_yield: Option<&YieldCard>,
    tape: &[TapeEntry],
    expanded_steps: &BTreeSet<String>,
    active_mood: Option<MascotMood>,
    insets: SafeAreaInsets,
    on_toggle_steps: Arc<dyn Fn(String) + Send + Sync>,
) -> View {
    let mut stream = vstack()
        .w_full()
        .gap(px(18.0))
        .pt(px(detail_top_clearance(insets)))
        .pb(px(insets.bottom + DETAIL_BOTTOM_CLEARANCE_PT))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT + 4.0))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT + 4.0));

    if tape.is_empty() {
        let placeholder = if let Some(card) = blocking_yield {
            card.detail.clone().unwrap_or_else(|| card.title.clone())
        } else if !ws.new_output_delta.trim().is_empty() {
            ws.new_output_delta.trim().to_string()
        } else if ws.is_personal {
            "Connected over Iroh. Speak or type below whenever you want to start a task."
                .to_string()
        } else {
            "Listening for live updates from this workstream…".to_string()
        };
        let empty_mark = match active_mood {
            Some(mood) => mascot::silhouette_view(mood, 28.0),
            None => mascot::hero_view(88.0),
        };
        return stream.child(
            vstack()
                .w_full()
                .items_center()
                .gap(px(12.0))
                .pt(px(44.0))
                .child(empty_mark)
                .child(
                    text(placeholder)
                        .max_w(px(300.0))
                        .text_center()
                        .text_size(px(15.5))
                        .line_height(LineHeight::Multiple(1.55))
                        .text_color(ThemePalette::TEXT_PRIMARY),
                ),
        );
    }

    for entry in tape {
        match entry {
            TapeEntry::User { text: body } => {
                stream = stream.child(
                    hstack().w_full().justify_end().child(
                        view()
                            .max_w(relative(0.84))
                            .px(px(14.0))
                            .py(px(10.0))
                            .rounded(px(18.0))
                            .border_curve(BorderCurve::Continuous)
                            .bg(ThemePalette::SURFACE_ELEVATED)
                            .child(
                                text(body.clone())
                                    .text_size(px(15.0))
                                    .line_height(LineHeight::Multiple(1.38))
                                    .text_color(ThemePalette::TEXT_PRIMARY),
                            ),
                    ),
                );
            }
            TapeEntry::Steps { id, label, items } => {
                let is_open = expanded_steps.contains(id);
                let chevron = if is_open { "▴" } else { "▾" };
                let toggle_cb = Arc::clone(&on_toggle_steps);
                let step_id = id.clone();

                let mut block = vstack().w_full().gap(px(6.0)).child(
                    hstack()
                        .min_h(px(32.0))
                        .gap(px(6.0))
                        .cursor_pointer()
                        .on_press(move || {
                            haptic(Haptic::Selection);
                            toggle_cb(step_id.clone());
                        })
                        .child(
                            text(format!("{label} {chevron}"))
                                .text_size(px(12.0))
                                .font_family("Menlo")
                                .text_color(ThemePalette::TEXT_SECONDARY),
                        ),
                );

                if is_open {
                    let mut trace = vstack()
                        .w_full()
                        .pl(px(12.0))
                        .gap(px(4.0))
                        .border_l_1()
                        .border_color(ThemePalette::BORDER_HAIRLINE);
                    for item in items {
                        trace = trace.child(
                            text(item.clone())
                                .text_size(px(11.5))
                                .font_family("Menlo")
                                .line_height(LineHeight::Multiple(1.45))
                                .text_color(ThemePalette::TEXT_TERTIARY),
                        );
                    }
                    block = block.child(trace);
                }
                stream = stream.child(block);
            }
            TapeEntry::Assistant { text: body } => {
                stream = stream.child(
                    text(body.clone())
                        .text_size(px(15.5))
                        .line_height(LineHeight::Multiple(1.58))
                        .letter_spacing(px(-0.15))
                        .text_color(ThemePalette::TEXT_PRIMARY),
                );
            }
        }
    }

    if let Some(mood) = active_mood {
        let label = match mood {
            MascotMood::NeedsYou => "Waiting for your decision",
            MascotMood::TurboGallop => "Running at full speed…",
            MascotMood::RunGear1 => "Working…",
            MascotMood::Error => "Host offline",
            MascotMood::Thinking | MascotMood::Typing => "Thinking…",
            MascotMood::Done => "Done",
            MascotMood::Idle | MascotMood::Chill => "Ready",
        };
        let label_color = if mood == MascotMood::Error {
            ThemePalette::STATUS_DANGER
        } else {
            ThemePalette::TEXT_SECONDARY
        };
        stream = stream.child(
            hstack()
                .gap(px(8.0))
                .pt(px(2.0))
                .child(mascot::silhouette_view(mood, 22.0))
                .child(text(label).text_size(px(13.0)).text_color(label_color)),
        );
    }

    stream
}

/// Level 2 Workstream Detail single bottom element: **In-place Morphing Liquid Glass Dock**.
///
/// - When `blocking_yield` is `Some(card)`: morphs into the Liquid Glass **Decision Dock**
///   (`Approval Required` / `Decision`, title, optional `Diff →` pill opening the Diff Sheet,
///   Klein Blue `Approve · Face ID` + `Decline`, or structured option pills).
/// - When `blocking_yield` is `None`: morphs cleanly back into the Liquid Glass
///   **Reply Composer Capsule** (`Reply to <name>…` + Klein Blue Send button).
#[allow(
    clippy::too_many_arguments,
    reason = "single morphing bottom dock accepting workstream, optional blocking yield, drafts, insets, scroll ref, and callbacks"
)]
pub fn workstream_detail_bottom_dock(
    ws: &WorkstreamSummary,
    blocking_yield: Option<&YieldCard>,
    status_feedback: Option<&str>,
    yield_draft: String,
    guidance_value: impl IntoReactive<String>,
    read_guidance: Arc<dyn Fn() -> String + Send + Sync>,
    insets: SafeAreaInsets,
    scroll_ref: Option<ElementRef>,
    on_open_diff: Arc<dyn Fn(String, String) + Send + Sync>,
    on_action: &ActionCallback,
) -> View {
    let mut dock = if let Some(card) = blocking_yield {
        let (overline, overline_color) = if card.requires_biometric {
            ("APPROVAL REQUIRED", ThemePalette::STATUS_AMBER)
        } else {
            ("DECISION", ThemePalette::ACCENT_BLUE)
        };

        let mut header_row = hstack().w_full().justify_between().gap(px(8.0)).child(
            vstack()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(
                    text(overline)
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .letter_spacing(px(0.5))
                        .text_color(overline_color),
                )
                .child(
                    text(card.title.clone())
                        .text_size(px(14.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .letter_spacing(px(-0.2))
                        .text_color(ThemePalette::TEXT_PRIMARY)
                        .truncate(),
                ),
        );

        if card.diff_preview.is_some() {
            let open_diff = Arc::clone(&on_open_diff);
            let diff_agent = card.agent_path.clone();
            let diff_id = card.id.clone();
            header_row = header_row.child(
                hstack()
                    .min_h(px(36.0))
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded(px(PILL_RADIUS_PT))
                    .border_curve(BorderCurve::Continuous)
                    .bg(ThemePalette::SURFACE_ELEVATED)
                    .cursor_pointer()
                    .on_press(move || {
                        haptic(Haptic::Impact(HapticImpact::Light));
                        open_diff(diff_agent.clone(), diff_id.clone());
                    })
                    .child(
                        text("Diff →")
                            .text_size(px(12.0))
                            .font_family("Menlo")
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(ThemePalette::ACCENT_BLUE),
                    ),
            );
        }

        let mut card_box = vstack()
            .w_full()
            .gap(px(10.0))
            .p(px(14.0))
            .rounded(px(26.0))
            .border_curve(BorderCurve::Continuous)
            .bg(ThemePalette::glass_chrome_tint())
            .backdrop_blur(px(26.0))
            .glass_effect(GlassEffect::Regular.interactive())
            .child(header_row);

        if let Some(detail) = card
            .detail
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty() && *d != card.title.trim())
        {
            card_box = card_box.child(
                text(detail.to_string())
                    .text_size(px(13.5))
                    .line_height(LineHeight::Multiple(1.38))
                    .number_of_lines(3)
                    .text_color(ThemePalette::TEXT_SECONDARY),
            );
        }

        let quick_answers = card.quick_answers();
        if !quick_answers.is_empty() {
            let mut actions = hstack().w_full().flex_wrap().gap(px(HIG_CONTROL_GAP_PT));
            for (idx, choice) in quick_answers.into_iter().enumerate() {
                let cb = Arc::clone(on_action);
                let agent_path = card.agent_path.clone();
                let request_id = card.id.clone();
                let answer = choice.clone();
                let is_reject = YieldCard::is_reject_choice(&choice);
                let label = if is_reject {
                    "Decline".to_string()
                } else if card.requires_biometric && choice.eq_ignore_ascii_case("approve") {
                    "Approve · Face ID".to_string()
                } else {
                    capitalize_label(&choice)
                };
                let (bg, fg, icon_svg) = if is_reject {
                    (
                        ThemePalette::SURFACE_ELEVATED,
                        ThemePalette::TEXT_SECONDARY,
                        None,
                    )
                } else if idx == 0 {
                    (
                        ThemePalette::ACTION_PRIMARY,
                        ThemePalette::TEXT_ON_ACCENT,
                        card.requires_biometric.then_some(icons::FACE_ID),
                    )
                } else {
                    (
                        ThemePalette::SURFACE_ELEVATED,
                        ThemePalette::TEXT_PRIMARY,
                        None,
                    )
                };
                let btn = pill_button(label, icon_svg, bg, fg, move || {
                    haptic(Haptic::Notification(if is_reject {
                        HapticNotification::Warning
                    } else {
                        HapticNotification::Success
                    }));
                    cb(UiAction::ResolveYield {
                        agent_path: agent_path.clone(),
                        request_id: request_id.clone(),
                        answer: answer.clone(),
                    });
                });
                actions = actions.child(if is_reject { btn } else { btn.flex_1() });
            }
            card_box = card_box.child(actions);
        } else if !card.answerable_here() {
            card_box = card_box.child(
                text("Multi-field structured form — answer on your paired Mac.")
                    .text_size(px(13.0))
                    .text_color(ThemePalette::TEXT_TERTIARY),
            );
        } else if card.accepts_free_text() {
            let draft_cb = Arc::clone(on_action);
            let draft_agent = card.agent_path.clone();
            let draft_req_id = card.id.clone();
            let submit_cb = Arc::clone(on_action);
            let submit_agent = card.agent_path.clone();
            let submit_req_id = card.id.clone();
            card_box = card_box.child(
                hstack()
                    .w_full()
                    .gap(px(HIG_CONTROL_GAP_PT))
                    .child(
                        input()
                            .placeholder("Reply…")
                            .value(yield_draft)
                            .on_change(move |next: &str| {
                                draft_cb(UiAction::UpdateYieldDraft {
                                    agent_path: draft_agent.clone(),
                                    request_id: draft_req_id.clone(),
                                    draft: next.to_owned(),
                                });
                            })
                            .flex_1()
                            .min_h(px(HIG_MIN_TAP_TARGET_PT))
                            .px(px(14.0))
                            .bg(ThemePalette::SURFACE_ELEVATED)
                            .text_color(ThemePalette::TEXT_PRIMARY)
                            .rounded(px(PILL_RADIUS_PT))
                            .border_curve(BorderCurve::Continuous),
                    )
                    .child(pill_button(
                        "Send",
                        None,
                        ThemePalette::ACTION_PRIMARY,
                        ThemePalette::TEXT_ON_ACCENT,
                        move || {
                            haptic(Haptic::Notification(HapticNotification::Success));
                            submit_cb(UiAction::ResolveYield {
                                agent_path: submit_agent.clone(),
                                request_id: submit_req_id.clone(),
                                answer: String::new(),
                            });
                        },
                    )),
            );
        }
        card_box
    } else {
        let draft_cb = Arc::clone(on_action);
        let draft_path = ws.agent_path.clone();
        let send_cb = Arc::clone(on_action);
        let send_path = ws.agent_path.clone();
        let placeholder = format!("Reply to {}…", ws.title);

        hstack()
            .w_full()
            .gap(px(6.0))
            .p(px(6.0))
            .pl(px(16.0))
            .rounded(px(28.0))
            .border_curve(BorderCurve::Continuous)
            .bg(ThemePalette::glass_chrome_tint())
            .backdrop_blur(px(26.0))
            .glass_effect(GlassEffect::Regular.interactive())
            .child(
                input()
                    .placeholder(placeholder)
                    .value(guidance_value)
                    .on_change(move |next: &str| {
                        draft_cb(UiAction::UpdateGuidanceDraft {
                            agent_path: draft_path.clone(),
                            draft: next.to_owned(),
                        });
                    })
                    .flex_1()
                    .min_h(px(HIG_MIN_TAP_TARGET_PT))
                    .text_color(ThemePalette::TEXT_PRIMARY),
            )
            .child(
                hstack()
                    .w(px(HIG_MIN_TAP_TARGET_PT))
                    .h(px(HIG_MIN_TAP_TARGET_PT))
                    .justify_center()
                    .rounded(px(PILL_RADIUS_PT))
                    .border_curve(BorderCurve::Continuous)
                    .bg(ThemePalette::ACTION_PRIMARY)
                    .cursor_pointer()
                    .on_press(move || {
                        let guidance = read_guidance();
                        if !guidance.trim().is_empty() {
                            haptic(Haptic::Impact(HapticImpact::Medium));
                            send_cb(UiAction::SteerWorkstream {
                                agent_path: send_path.clone(),
                                guidance,
                            });
                        }
                    })
                    .child(icons::symbol_svg(
                        icons::ARROW_UP,
                        16.0,
                        ThemePalette::TEXT_ON_ACCENT,
                    )),
            )
    };

    if let Some(scroll_handle) = scroll_ref {
        dock = dock.scroll_edge_element(Some(scroll_handle), ScrollEdge::Bottom);
    }

    let mut container = vstack()
        .absolute()
        .bottom(px(0.0))
        .left(px(0.0))
        .right(px(0.0))
        .pb(px(insets.bottom + 14.0))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT))
        .gap(px(8.0))
        .pointer_events(PointerEvents::BoxNone);

    if let Some(msg) = status_feedback.map(str::trim).filter(|m| !m.is_empty()) {
        container = container.child(
            hstack()
                .w_full()
                .justify_center()
                .pointer_events(PointerEvents::None)
                .child(
                    hstack()
                        .px(px(12.0))
                        .py(px(6.0))
                        .rounded(px(PILL_RADIUS_PT))
                        .border_curve(BorderCurve::Continuous)
                        .bg(ThemePalette::SURFACE_GROUPED_CARD)
                        .border_1()
                        .border_color(ThemePalette::BORDER_HAIRLINE)
                        .child(
                            text(msg.to_string())
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(ThemePalette::TEXT_SECONDARY)
                                .number_of_lines(2),
                        ),
                ),
        );
    }

    container.child(dock)
}
