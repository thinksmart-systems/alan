//! Thin `nsh` (`nsh-core`) iOS 26 Liquid Glass HITE view layer for `apps/alan-ios`.
//!
//! Design architecture:
//! - Adaptive System Light + Dark semantic tokens ([`crate::theme::ThemePalette`]).
//! - Liquid Glass (`GlassEffect::Regular` / `.interactive()`) strictly on floating
//!   navigation/control chrome (top pills, native iOS 26 `UITabBar`, floating Capture
//!   composer capsule) — never glass-on-glass.
//! - Content surfaces stay crisp and elevated with concentric corners (`r = 20pt` cards,
//!   `14pt` padding, `r = 10pt` inner chips, `999pt` capsule pills, `BorderCurve::Continuous`).
//! - Progressive disclosure via native iOS detent sheets ([`crate::sheets`]).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use nsh_core::element::input;
use nsh_core::prelude::*;
use nsh_core::{GlassEffect, LineHeight};

use crate::ap_model::{
    CaptureTarget, MobileSnapshot, WorkstreamActivity, WorkstreamSummary, YieldCard,
};
pub use crate::chrome::{
    content_top_clearance, fallback_tab_bar, floating_top_chrome, index_to_tab,
    native_tab_bar_items, status_dot_color, tab_to_index,
};
use crate::controller::{MobileTab, UiAction};
use crate::ota_update::UpdateStatus;
use crate::remote_client::TransportState;
use crate::sheets::{capitalize_label, workstream_badge_style};
pub use crate::theme::{
    CARD_PADDING_PT, CARD_RADIUS_PT, FLOATING_TAB_CLEARANCE_PT, HIG_CONTROL_GAP_PT,
    HIG_HORIZONTAL_MARGIN_PT, HIG_IOS_FALLBACK_BOTTOM_INSET_PT, HIG_IOS_FALLBACK_TOP_INSET_PT,
    HIG_MIN_TAP_TARGET_PT, HIG_TAB_BAR_HEIGHT_PT, INNER_PREVIEW_RADIUS_PT, PILL_RADIUS_PT,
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
    pub active_tab: MobileTab,
    pub host_label: String,
    pub transport_state: TransportState,
    pub focused_yield_id: Option<String>,
    pub snapshot: MobileSnapshot,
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

/// HIG-compliant capsule pill button guaranteed >= 44×44pt with optional monochrome SVG icon.
pub(crate) fn pill_button(
    label: impl Into<SharedString>,
    icon_svg: Option<&'static str>,
    bg_color: AdaptiveColor,
    text_color: AdaptiveColor,
    on_press: impl Fn() + 'static,
) -> View {
    let mut btn = hstack()
        .min_w(px(HIG_MIN_TAP_TARGET_PT))
        .min_h(px(HIG_MIN_TAP_TARGET_PT))
        .px(px(16.0))
        .py(px(10.0))
        .gap(px(6.0))
        .justify_center()
        .rounded(px(PILL_RADIUS_PT))
        .border_curve(BorderCurve::Continuous)
        .bg(bg_color)
        .cursor_pointer()
        .on_press(on_press);
    if let Some(svg_markup) = icon_svg {
        btn = btn.child(icons::symbol_svg(svg_markup, 16.0, text_color));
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

/// Screen 1: Inbox / Yields triage stream with prioritized cards, concentric corners,
/// collapsible Diff/Evidence chip opening the native Diff Sheet, and calm empty state.
#[allow(
    clippy::too_many_arguments,
    reason = "pure view projection taking snapshot slices, layout insets, and sheet/action callbacks"
)]
pub fn yields_view(
    yields: &[YieldCard],
    workstreams: &[WorkstreamSummary],
    host_label: &str,
    focused_yield_id: Option<&str>,
    yield_drafts: &BTreeMap<(String, String), String>,
    insets: SafeAreaInsets,
    on_open_diff: Arc<dyn Fn(String, String) + Send + Sync>,
    on_open_host_sheet: Arc<dyn Fn() + Send + Sync>,
    on_action: &ActionCallback,
) -> View {
    let mut list = vstack()
        .w_full()
        .gap(px(14.0))
        .pt(px(content_top_clearance(insets)))
        .pb(px(insets.bottom + FLOATING_TAB_CLEARANCE_PT))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT));

    if yields.is_empty() {
        let running_count = workstreams
            .iter()
            .filter(|w| w.activity == WorkstreamActivity::Running)
            .count();
        let subtitle = if host_label.is_empty() {
            "Pair your Mac to triage approvals and questions here.".to_string()
        } else {
            let noun = if running_count == 1 {
                "workstream"
            } else {
                "workstreams"
            };
            format!("All clear · {running_count} {noun} running on {host_label}")
        };

        let cta = if host_label.is_empty() {
            pill_button(
                "Pair Mac",
                Some(icons::QR_CODE),
                ThemePalette::ACCENT_BLUE,
                ThemePalette::TEXT_ON_ACCENT,
                move || {
                    haptic(Haptic::Selection);
                    on_open_host_sheet();
                },
            )
        } else {
            let jump_cb = Arc::clone(on_action);
            pill_button(
                "View Workstreams",
                None,
                ThemePalette::ACCENT_BLUE_TINT,
                ThemePalette::ACCENT_BLUE,
                move || {
                    haptic(Haptic::Selection);
                    jump_cb(UiAction::SelectTab(MobileTab::Workstreams));
                },
            )
        };

        return list.child(
            vstack()
                .w_full()
                .items_center()
                .gap(px(12.0))
                .py(px(48.0))
                .px(px(20.0))
                .bg(ThemePalette::SURFACE_CARD)
                .border_1()
                .border_color(ThemePalette::BORDER_HAIRLINE)
                .rounded(px(CARD_RADIUS_PT))
                .border_curve(BorderCurve::Continuous)
                .child(icons::symbol_svg(
                    icons::CHECK_CIRCLE,
                    36.0,
                    ThemePalette::STATUS_LIVE,
                ))
                .child(
                    text("Inbox Clear")
                        .text_size(px(19.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .letter_spacing(px(-0.3))
                        .text_color(ThemePalette::TEXT_PRIMARY),
                )
                .child(
                    text(subtitle)
                        .text_size(px(15.0))
                        .text_color(ThemePalette::TEXT_SECONDARY),
                )
                .child(cta),
        );
    }

    for card in prioritized_yields(yields) {
        let is_focused = focused_yield_id
            .is_some_and(|target| crate::controller::yield_matches_focus(card, target));
        let border_color = if is_focused {
            ThemePalette::ACCENT_BLUE
        } else {
            ThemePalette::BORDER_HAIRLINE
        };
        let (kind_label, kind_bg, kind_fg) = if card.requires_biometric {
            (
                "Approval · FaceID",
                ThemePalette::STATUS_AMBER_TINT,
                ThemePalette::STATUS_AMBER,
            )
        } else {
            (
                "Question",
                ThemePalette::ACCENT_BLUE_TINT,
                ThemePalette::ACCENT_BLUE,
            )
        };

        let overline = hstack()
            .w_full()
            .justify_between()
            .gap(px(HIG_CONTROL_GAP_PT))
            .child(
                text(card.agent_path.clone())
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ThemePalette::TEXT_TERTIARY)
                    .truncate(),
            )
            .child(
                hstack()
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(PILL_RADIUS_PT))
                    .border_curve(BorderCurve::Continuous)
                    .bg(kind_bg)
                    .child(
                        text(kind_label)
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(kind_fg),
                    ),
            );

        let mut container = vstack()
            .w_full()
            .gap(px(10.0))
            .p(px(CARD_PADDING_PT))
            .bg(ThemePalette::SURFACE_CARD)
            .border_1()
            .border_color(border_color)
            .rounded(px(CARD_RADIUS_PT))
            .border_curve(BorderCurve::Continuous)
            .child(overline)
            .child(
                text(card.title.clone())
                    .text_size(px(17.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .letter_spacing(px(-0.3))
                    .text_color(ThemePalette::TEXT_PRIMARY),
            );

        if let Some(detail) = &card.detail {
            container = container.child(
                text(detail.clone())
                    .text_size(px(15.0))
                    .line_height(LineHeight::Multiple(1.35))
                    .number_of_lines(2)
                    .text_color(ThemePalette::TEXT_SECONDARY),
            );
        }

        if let Some(diff) = &card.diff_preview {
            let preview_line = diff
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("Inspect diff & evidence")
                .trim()
                .to_string();
            let open_diff = Arc::clone(&on_open_diff);
            let diff_agent = card.agent_path.clone();
            let diff_id = card.id.clone();
            container = container.child(
                hstack()
                    .w_full()
                    .min_h(px(HIG_MIN_TAP_TARGET_PT))
                    .px(px(12.0))
                    .py(px(8.0))
                    .gap(px(8.0))
                    .bg(ThemePalette::SURFACE_CODE)
                    .border_1()
                    .border_color(ThemePalette::BORDER_HAIRLINE)
                    .rounded(px(INNER_PREVIEW_RADIUS_PT))
                    .border_curve(BorderCurve::Continuous)
                    .cursor_pointer()
                    .on_press(move || {
                        haptic(Haptic::Impact(HapticImpact::Light));
                        open_diff(diff_agent.clone(), diff_id.clone());
                    })
                    .child(icons::symbol_svg(
                        icons::DIFF,
                        16.0,
                        ThemePalette::ACCENT_BLUE,
                    ))
                    .child(
                        text(preview_line)
                            .flex_1()
                            .text_size(px(13.0))
                            .font_family("Menlo")
                            .number_of_lines(1)
                            .text_color(ThemePalette::CODE_INK),
                    )
                    .child(
                        text("View Diff")
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ThemePalette::ACCENT_BLUE),
                    )
                    .child(icons::symbol_svg(
                        icons::CHEVRON_RIGHT,
                        13.0,
                        ThemePalette::ACCENT_BLUE,
                    )),
            );
        }

        let quick_answers = card.quick_answers();
        if !quick_answers.is_empty() {
            let mut actions = hstack().w_full().flex_wrap().gap(px(HIG_CONTROL_GAP_PT));
            for choice in quick_answers {
                let cb = Arc::clone(on_action);
                let agent_path = card.agent_path.clone();
                let request_id = card.id.clone();
                let answer = choice.clone();
                let is_reject = YieldCard::is_reject_choice(&choice);
                let (bg, fg, icon_svg) = if is_reject {
                    (
                        ThemePalette::STATUS_DANGER_TINT,
                        ThemePalette::STATUS_DANGER,
                        None,
                    )
                } else {
                    (
                        ThemePalette::ACCENT_BLUE,
                        ThemePalette::TEXT_ON_ACCENT,
                        card.requires_biometric.then_some(icons::FACE_ID),
                    )
                };
                actions = actions.child(
                    pill_button(capitalize_label(&choice), icon_svg, bg, fg, move || {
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
                    })
                    .flex_1(),
                );
            }
            container = container.child(actions);
        }

        if !card.answerable_here() {
            container = container.child(
                text("Multi-field structured form — answer on your paired Mac.")
                    .text_size(px(13.0))
                    .text_color(ThemePalette::TEXT_TERTIARY),
            );
        } else if card.accepts_free_text() {
            let draft_key = (card.agent_path.clone(), card.id.clone());
            let initial_draft = yield_drafts.get(&draft_key).cloned().unwrap_or_default();
            let draft_buf = Arc::new(Mutex::new(initial_draft.clone()));
            let draft_buf_change = Arc::clone(&draft_buf);
            let draft_cb = Arc::clone(on_action);
            let draft_agent = card.agent_path.clone();
            let draft_req_id = card.id.clone();
            let submit_cb = Arc::clone(on_action);
            let submit_agent = card.agent_path.clone();
            let submit_req_id = card.id.clone();
            container = container.child(
                hstack()
                    .w_full()
                    .gap(px(HIG_CONTROL_GAP_PT))
                    .child(
                        input()
                            .placeholder("Reply…")
                            .value(initial_draft)
                            .on_change(move |next: &str| {
                                *draft_buf_change.lock().unwrap_or_else(|p| p.into_inner()) =
                                    next.to_owned();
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
                            .border_1()
                            .border_color(ThemePalette::BORDER_HAIRLINE)
                            .rounded(px(PILL_RADIUS_PT))
                            .border_curve(BorderCurve::Continuous),
                    )
                    .child(pill_button(
                        "Send",
                        None,
                        ThemePalette::ACCENT_BLUE,
                        ThemePalette::TEXT_ON_ACCENT,
                        move || {
                            let answer =
                                draft_buf.lock().unwrap_or_else(|p| p.into_inner()).clone();
                            haptic(Haptic::Notification(HapticNotification::Success));
                            submit_cb(UiAction::ResolveYield {
                                agent_path: submit_agent.clone(),
                                request_id: submit_req_id.clone(),
                                answer,
                            });
                        },
                    )),
            );
        }

        list = list.child(container);
    }

    list
}

/// Group workstreams strictly into `(Needs You, Working, Idle)` for scannable triage.
pub fn group_workstreams(
    workstreams: &[WorkstreamSummary],
) -> (
    Vec<&WorkstreamSummary>,
    Vec<&WorkstreamSummary>,
    Vec<&WorkstreamSummary>,
) {
    let mut needs_you = Vec::new();
    let mut working = Vec::new();
    let mut idle = Vec::new();
    for ws in workstreams {
        if ws.pending_yield_count > 0 || ws.activity == WorkstreamActivity::Paused {
            needs_you.push(ws);
        } else if ws.activity == WorkstreamActivity::Running {
            working.push(ws);
        } else {
            idle.push(ws);
        }
    }
    (needs_you, working, idle)
}

/// Screen 2: Workstreams grouped `Needs You` → `Working` → `Idle` with compact scannable rows.
/// Tapping any row opens the native Workstream Detail Sheet (no inline textboxes cluttering the list).
pub fn workstreams_view(
    workstreams: &[WorkstreamSummary],
    insets: SafeAreaInsets,
    on_open_workstream: Arc<dyn Fn(String) + Send + Sync>,
) -> View {
    let mut list = vstack()
        .w_full()
        .gap(px(16.0))
        .pt(px(content_top_clearance(insets)))
        .pb(px(insets.bottom + FLOATING_TAB_CLEARANCE_PT))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT));

    if workstreams.is_empty() {
        return list.child(
            vstack()
                .w_full()
                .items_center()
                .gap(px(8.0))
                .py(px(44.0))
                .px(px(20.0))
                .bg(ThemePalette::SURFACE_CARD)
                .border_1()
                .border_color(ThemePalette::BORDER_HAIRLINE)
                .rounded(px(CARD_RADIUS_PT))
                .border_curve(BorderCurve::Continuous)
                .child(
                    text("No Active Workstreams")
                        .text_size(px(17.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ThemePalette::TEXT_PRIMARY),
                )
                .child(
                    text("Start a task from Capture or on your paired Mac.")
                        .text_size(px(14.0))
                        .text_color(ThemePalette::TEXT_SECONDARY),
                ),
        );
    }

    let (needs_you, working, idle) = group_workstreams(workstreams);
    let sections = [
        ("NEEDS YOU", needs_you),
        ("WORKING", working),
        ("IDLE", idle),
    ];

    for (heading, items) in sections {
        if items.is_empty() {
            continue;
        }
        let mut section = vstack().w_full().gap(px(10.0)).child(
            text(heading)
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .letter_spacing(px(0.5))
                .text_color(ThemePalette::TEXT_TERTIARY),
        );
        for ws in items {
            let (badge_label, badge_bg, badge_fg) = workstream_badge_style(ws);
            let snippet = if !ws.new_output_delta.trim().is_empty() {
                ws.new_output_delta.trim().to_string()
            } else if ws.pending_yield_count > 0 {
                format!(
                    "{} pending decision(s) waiting for you",
                    ws.pending_yield_count
                )
            } else {
                ws.agent_path.clone()
            };
            let open_cb = Arc::clone(&on_open_workstream);
            let agent_path = ws.agent_path.clone();

            let row = vstack()
                .w_full()
                .min_h(px(HIG_MIN_TAP_TARGET_PT))
                .gap(px(6.0))
                .p(px(CARD_PADDING_PT))
                .bg(ThemePalette::SURFACE_CARD)
                .border_1()
                .border_color(ThemePalette::BORDER_HAIRLINE)
                .rounded(px(CARD_RADIUS_PT))
                .border_curve(BorderCurve::Continuous)
                .cursor_pointer()
                .on_press(move || {
                    haptic(Haptic::Selection);
                    open_cb(agent_path.clone());
                })
                .child(
                    hstack()
                        .w_full()
                        .justify_between()
                        .gap(px(HIG_CONTROL_GAP_PT))
                        .child(
                            hstack()
                                .flex_1()
                                .gap(px(8.0))
                                .child(
                                    view()
                                        .w(px(8.0))
                                        .h(px(8.0))
                                        .rounded(px(PILL_RADIUS_PT))
                                        .bg(badge_fg),
                                )
                                .child(
                                    text(ws.title.clone())
                                        .text_size(px(17.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .letter_spacing(px(-0.25))
                                        .text_color(ThemePalette::TEXT_PRIMARY)
                                        .truncate(),
                                ),
                        )
                        .child(
                            hstack()
                                .gap(px(6.0))
                                .child(
                                    hstack()
                                        .px(px(10.0))
                                        .py(px(4.0))
                                        .rounded(px(PILL_RADIUS_PT))
                                        .border_curve(BorderCurve::Continuous)
                                        .bg(badge_bg)
                                        .child(
                                            text(badge_label)
                                                .text_size(px(12.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(badge_fg),
                                        ),
                                )
                                .child(icons::symbol_svg(
                                    icons::CHEVRON_RIGHT,
                                    14.0,
                                    ThemePalette::TEXT_TERTIARY,
                                )),
                        ),
                )
                .child(
                    text(snippet)
                        .text_size(px(14.0))
                        .line_height(LineHeight::Multiple(1.35))
                        .number_of_lines(2)
                        .text_color(ThemePalette::TEXT_SECONDARY),
                );
            section = section.child(row);
        }
        list = list.child(section);
    }

    list
}

/// Screen 3: Quick Capture with horizontal scrolling target chips and a ChatGPT-inspired
/// floating Liquid Glass bottom composer capsule (multiline input + Voice Orb + Send button).
pub fn capture_view(
    targets: &[CaptureTarget],
    selected_agent: Option<&str>,
    draft_value: impl IntoReactive<String>,
    insets: SafeAreaInsets,
    scroll_ref: Option<ElementRef>,
    on_action: &ActionCallback,
) -> View {
    let mut chip_row = hstack().gap(px(HIG_CONTROL_GAP_PT)).py(px(2.0));
    for target in targets {
        let selected = selected_agent == Some(target.agent_path.as_str());
        let cb = Arc::clone(on_action);
        let agent_path = target.agent_path.clone();
        let (bg, fg) = if selected {
            (ThemePalette::ACCENT_BLUE, ThemePalette::TEXT_ON_ACCENT)
        } else {
            (ThemePalette::SURFACE_CARD, ThemePalette::TEXT_PRIMARY)
        };
        chip_row = chip_row.child(
            pill_button(target.label.clone(), None, bg, fg, move || {
                haptic(Haptic::Selection);
                cb(UiAction::SelectCaptureTarget(agent_path.clone()));
            })
            .border_1()
            .border_color(if selected {
                ThemePalette::ACCENT_BLUE
            } else {
                ThemePalette::BORDER_HAIRLINE
            }),
        );
    }

    let draft_cb = Arc::clone(on_action);
    let voice_cb = Arc::clone(on_action);
    let submit_cb = Arc::clone(on_action);

    let mut composer_capsule = hstack()
        .w_full()
        .gap(px(HIG_CONTROL_GAP_PT))
        .p(px(8.0))
        .pl(px(16.0))
        .rounded(px(28.0))
        .border_curve(BorderCurve::Continuous)
        .bg(ThemePalette::glass_chrome_tint())
        .backdrop_blur(px(24.0))
        .glass_effect(GlassEffect::Regular)
        .border_1()
        .border_color(ThemePalette::BORDER_HAIRLINE)
        .child(
            input()
                .multiline(true)
                .placeholder("Capture a task or dictate…")
                .value(draft_value)
                .on_change(move |next: &str| {
                    draft_cb(UiAction::UpdateCaptureDraft(next.to_owned()));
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
                .bg(ThemePalette::glass_accent_tint())
                .glass_effect(GlassEffect::Regular.interactive())
                .glass_tint_color(Some(ThemePalette::glass_accent_tint()))
                .cursor_pointer()
                .on_press(move || {
                    haptic(Haptic::Impact(HapticImpact::Medium));
                    voice_cb(UiAction::CaptureVoice);
                })
                .child(icons::symbol_svg(
                    icons::MIC,
                    19.0,
                    ThemePalette::ACCENT_BLUE,
                )),
        )
        .child(
            hstack()
                .w(px(HIG_MIN_TAP_TARGET_PT))
                .h(px(HIG_MIN_TAP_TARGET_PT))
                .justify_center()
                .rounded(px(PILL_RADIUS_PT))
                .border_curve(BorderCurve::Continuous)
                .bg(ThemePalette::ACCENT_BLUE)
                .cursor_pointer()
                .on_press(move || {
                    haptic(Haptic::Notification(HapticNotification::Success));
                    submit_cb(UiAction::SubmitCapture);
                })
                .child(icons::symbol_svg(
                    icons::ARROW_UP,
                    19.0,
                    ThemePalette::TEXT_ON_ACCENT,
                )),
        );

    if let Some(scroll_handle) = scroll_ref {
        composer_capsule =
            composer_capsule.scroll_edge_element(Some(scroll_handle), ScrollEdge::Bottom);
    }

    vstack()
        .w_full()
        .gap(px(16.0))
        .pt(px(content_top_clearance(insets)))
        .pb(px(insets.bottom + FLOATING_TAB_CLEARANCE_PT))
        .pl(px(insets.left + HIG_HORIZONTAL_MARGIN_PT))
        .pr(px(insets.right + HIG_HORIZONTAL_MARGIN_PT))
        .child(
            vstack()
                .w_full()
                .gap(px(4.0))
                .child(
                    text("Quick Capture")
                        .text_size(px(22.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .letter_spacing(px(-0.4))
                        .text_color(ThemePalette::TEXT_PRIMARY),
                )
                .child(
                    text("Route a thought or voice note straight to Personal or an active Workstream.")
                        .text_size(px(14.0))
                        .text_color(ThemePalette::TEXT_SECONDARY),
                ),
        )
        .child(scroll().horizontal().w_full().child(chip_row))
        .child(composer_capsule)
}
