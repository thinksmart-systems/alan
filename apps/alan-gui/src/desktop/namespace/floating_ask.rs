//! Contextual floating `Ask Alan` pill, anchored destination picker, and status-bar
//! fallback inside the Files preview surface.

use super::{Page, Target, reference};
use crate::agent_bridge::base_state;
use crate::components::*;
use crate::model::FsPreview;
use crate::platform_chrome::PlatformChrome;
use crate::state::Store;
use nsh_core::prelude::*;
use nsh_ui_sdk::{
    ButtonPartsConfig, DisclosurePartsConfig, use_button_parts, use_disclosure_parts,
    use_layer_stack,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) const ASK_CONTROL_ID: &str = "alan.files.ask_alan";
pub(super) const DESTINATIONS_CONTROL_ID: &str = "alan.files.ask_destinations";

pub(super) const LINE_HEIGHT: f32 = 21.0;
pub(super) const CONTENT_TOP_PAD: f32 = 10.0;
pub(super) const GUTTER_WIDTH: f32 = 46.0;
pub(super) const PILL_HEIGHT: f32 = 30.0;
pub(super) const EDGE_MARGIN: f32 = 8.0;
pub(super) const PILL_GAP_Y: f32 = 6.0;
pub(super) const PICKER_PREFERRED_WIDTH: f32 = 312.0;
pub(super) const PICKER_MAX_HEIGHT: f32 = 324.0;
const PICKER_MIN_BELOW_ROOM: f32 = 172.0;
const CHEVRON_DOWN: &str = include_str!("../../../assets/iconmcp/chevron-down.path");

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct ViewportMetrics {
    pub width: f32,
    pub height: f32,
    pub scroll_y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct PillPlacement {
    pub left: f32,
    pub top: f32,
    pub visible: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum VerticalAnchor {
    Top(f32),
    Bottom(f32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct PickerPlacement {
    pub left: f32,
    pub vertical: VerticalAnchor,
    pub width: f32,
    pub max_height: f32,
}

pub(super) fn floating_ask_label(range: Option<&str>) -> String {
    match range {
        Some(r) if !r.is_empty() => format!("Ask Alan {r}"),
        _ => "Ask Alan".to_owned(),
    }
}

pub(super) fn estimate_pill_width(range: &str, shortcut: &str) -> f32 {
    126.0 + range.chars().count() as f32 * 7.0 + shortcut.chars().count() as f32 * 8.0
}

pub(super) fn compute_pill_placement(
    viewport: ViewportMetrics,
    frames: &[(f32, f32)],
    lines: (usize, usize),
    pointer_x: Option<f32>,
    pill_w: f32,
    pill_h: f32,
) -> PillPlacement {
    let frame_at = |line: usize| -> (f32, f32) {
        let idx = line.saturating_sub(1);
        frames
            .get(idx)
            .copied()
            .unwrap_or((CONTENT_TOP_PAD + idx as f32 * LINE_HEIGHT, LINE_HEIGHT))
    };
    let (sel_top, _) = frame_at(lines.0.min(lines.1));
    let (hi_top, hi_h) = frame_at(lines.0.max(lines.1));
    let sel_bottom = hi_top + hi_h;
    let (anchor_top, anchor_h) = frame_at(lines.1);
    let anchor_bottom = anchor_top + anchor_h;

    let desired_left =
        pointer_x.map_or(GUTTER_WIDTH + 10.0, |x| (x + 12.0).max(GUTTER_WIDTH + 10.0));
    if viewport.width <= 0.0 || viewport.height <= 0.0 {
        return PillPlacement {
            left: desired_left.max(EDGE_MARGIN),
            top: (anchor_bottom - viewport.scroll_y + PILL_GAP_Y).max(EDGE_MARGIN),
            visible: true,
        };
    }

    let sel_top_vp = sel_top - viewport.scroll_y;
    let sel_bottom_vp = sel_bottom - viewport.scroll_y;
    let max_left = (viewport.width - pill_w - EDGE_MARGIN).max(EDGE_MARGIN);
    let left = desired_left.clamp(EDGE_MARGIN, max_left);
    let max_top = (viewport.height - pill_h - EDGE_MARGIN).max(EDGE_MARGIN);
    if sel_bottom_vp <= 0.0 || sel_top_vp >= viewport.height {
        return PillPlacement {
            left,
            top: EDGE_MARGIN,
            visible: false,
        };
    }

    let anchor_top_vp = anchor_top - viewport.scroll_y;
    let anchor_bottom_vp = anchor_bottom - viewport.scroll_y;
    let (ref_top, ref_bottom) = if anchor_bottom_vp > 0.0 && anchor_top_vp < viewport.height {
        (anchor_top_vp, anchor_bottom_vp)
    } else {
        (sel_top_vp.max(0.0), sel_bottom_vp.min(viewport.height))
    };

    let below = ref_bottom + PILL_GAP_Y;
    let above = ref_top - pill_h - PILL_GAP_Y;
    let raw_top = if below <= max_top {
        below
    } else if above >= EDGE_MARGIN {
        above
    } else {
        below
    };
    PillPlacement {
        left,
        top: raw_top.clamp(EDGE_MARGIN, max_top),
        visible: true,
    }
}

pub(super) fn compute_picker_placement(
    viewport: ViewportMetrics,
    pill: PillPlacement,
    pill_h: f32,
    from_footer: bool,
) -> PickerPlacement {
    let vw = if viewport.width > 0.0 {
        viewport.width
    } else {
        480.0
    };
    let vh = if viewport.height > 0.0 {
        viewport.height
    } else {
        360.0
    };
    let width = (vw - 2.0 * EDGE_MARGIN).clamp(0.0, PICKER_PREFERRED_WIDTH);
    let max_left = (vw - width - EDGE_MARGIN).max(EDGE_MARGIN);

    if from_footer || !pill.visible {
        return PickerPlacement {
            left: max_left,
            vertical: VerticalAnchor::Bottom(EDGE_MARGIN),
            width,
            max_height: PICKER_MAX_HEIGHT.min((vh - 2.0 * EDGE_MARGIN).max(120.0)),
        };
    }

    let left = pill.left.clamp(EDGE_MARGIN, max_left);
    let below_top = pill.top + pill_h + PILL_GAP_Y;
    let room_below = (vh - below_top - EDGE_MARGIN).max(0.0);
    let room_above = (pill.top - PILL_GAP_Y - EDGE_MARGIN).max(0.0);
    if room_below >= PICKER_MIN_BELOW_ROOM || room_below >= room_above {
        let clamped_top = below_top.clamp(EDGE_MARGIN, (vh - 120.0).max(EDGE_MARGIN));
        PickerPlacement {
            left,
            vertical: VerticalAnchor::Top(clamped_top),
            width,
            max_height: PICKER_MAX_HEIGHT.min(room_below.max(120.0)),
        }
    } else {
        PickerPlacement {
            left,
            vertical: VerticalAnchor::Bottom((vh - pill.top + PILL_GAP_Y).max(EDGE_MARGIN)),
            width,
            max_height: PICKER_MAX_HEIGHT.min(room_above.max(120.0)),
        }
    }
}

fn activate_files_tile(store: Store, key: &str) {
    if store.active_target() != Some(Target::Namespace(key.to_owned())) {
        store.open_tile(Target::Namespace(key.to_owned()), false);
    }
}

#[derive(Clone, Copy)]
struct PickerSignals {
    open: Signal<bool>,
    from_footer: Signal<bool>,
}

fn toggle_picker(store: Store, key: &str, picker: PickerSignals, from_footer: bool) {
    activate_files_tile(store, key);
    if picker.open.get_untracked() && picker.from_footer.get_untracked() == from_footer {
        picker.open.set(false);
    } else {
        picker.from_footer.set(from_footer);
        picker.open.set(true);
    }
}

fn update_viewport(viewport: Signal<ViewportMetrics>, w: f32, h: f32, scroll_y: Option<f32>) {
    let cur = viewport.get_untracked();
    let next = ViewportMetrics {
        width: if w > 0.0 { w } else { cur.width },
        height: if h > 0.0 { h } else { cur.height },
        scroll_y: scroll_y.unwrap_or(cur.scroll_y),
    };
    if (cur.scroll_y - next.scroll_y).abs() > 0.5
        || (cur.width - next.width).abs() > 1.0
        || (cur.height - next.height).abs() > 1.0
    {
        viewport.set(next);
    }
}

fn insert_page_state(map: &mut BTreeMap<String, Value>, store: Store, key: &str) {
    let (lines, reference) = untracked(|| {
        store.desktop.pages.with(|m| {
            m.get(key).map_or((None, None), |p| {
                (p.selected_lines(), p.can_reference().then(|| p.reference()))
            })
        })
    });
    map.insert("lines".into(), lines.map_or(Value::Null, Value::String));
    map.insert(
        "reference".into(),
        reference.map_or(Value::Null, Value::String),
    );
}

fn setup_picker_lifecycle(store: Store, key: String, seq: u64, picker: PickerSignals) {
    if let Some(layers) = use_layer_stack() {
        layers.register_layer(
            format!("alan.files.ask_destinations.{key}.{seq}"),
            picker.open,
            move |_reason| {
                let _ = picker.open.try_set(false);
            },
        );
    }
    effect(move || {
        let active = store.active_target() == Some(Target::Namespace(key.clone()));
        let has_lines = store
            .desktop
            .pages
            .with(|m| m.get(&key).is_some_and(|p| p.lines.is_some()));
        if !active || (!has_lines && !picker.from_footer.get_untracked()) {
            let _ = picker.open.try_set(false);
        }
    });
}

fn register_ask_controls(
    store: Store,
    key: String,
    picker: PickerSignals,
    pill_placement: Memo<PillPlacement>,
    from_error: bool,
) -> View {
    let active_key = key.clone();
    let is_active = move || {
        store.active_target() == Some(Target::Namespace(active_key.clone()))
            && store
                .desktop
                .pages
                .with(|m| m.get(&active_key).is_some_and(Page::can_reference))
    };
    view().child(when(is_active, move || {
        on_key("mod+enter", move |_| store.ask_alan());
        let state_key = key.clone();
        let _ask = use_button_parts(
            ButtonPartsConfig::new(ASK_CONTROL_ID, "Ask Alan", move || {
                let _ = picker.open.try_set(false);
                store.ask_alan();
                Ok(())
            })
            .section("Files")
            .extra_state_fn(move || {
                let mut map = base_state(ASK_CONTROL_ID);
                insert_page_state(&mut map, store, &state_key);
                let p = untracked(|| pill_placement.try_get()).unwrap_or(PillPlacement {
                    left: EDGE_MARGIN,
                    top: EDGE_MARGIN,
                    visible: false,
                });
                map.insert("floating_visible".into(), Value::Bool(p.visible));
                map.insert("pill_left".into(), json!(p.left));
                map.insert("pill_top".into(), json!(p.top));
                map.insert("from_error".into(), Value::Bool(from_error));
                map
            }),
        );
        let dest_key = key.clone();
        let _destinations = use_disclosure_parts(
            DisclosurePartsConfig::new(
                DESTINATIONS_CONTROL_ID,
                "Ask Alan destinations",
                move || untracked(|| picker.open.try_get()).unwrap_or(false),
                move |open| {
                    if open {
                        let visible =
                            untracked(|| pill_placement.try_get()).is_some_and(|p| p.visible);
                        let _ = picker.from_footer.try_set(!visible);
                    }
                    let _ = picker.open.try_set(open);
                    Ok(())
                },
            )
            .section("Files")
            .reveals(true)
            .extra_state_fn(move || {
                let mut map = base_state(DESTINATIONS_CONTROL_ID);
                insert_page_state(&mut map, store, &dest_key);
                map.insert(
                    "from_footer".into(),
                    Value::Bool(untracked(|| picker.from_footer.try_get()).unwrap_or(false)),
                );
                map
            }),
        );
        view()
    }))
}

fn dismiss_backdrop(picker_open: Signal<bool>) -> impl IntoElement {
    when(
        move || picker_open.get(),
        move || {
            view()
                .absolute()
                .inset_0()
                .on_press(move || picker_open.set(false))
        },
    )
}

fn ask_pill_view(
    store: Store,
    key: String,
    range_text: impl Fn() -> Option<String> + Clone + 'static,
    picker: PickerSignals,
    on_measure_width: Option<Signal<f32>>,
) -> View {
    let chrome = PlatformChrome::current();
    let shortcut = chrome.mod_return();
    let ask_key = key.clone();
    let chevron_key = key;
    let label_range = range_text.clone();
    let display_range = range_text;

    let mut pill = row()
        .h(px(PILL_HEIGHT))
        .gap(px(0.))
        .rounded(px(PILL_HEIGHT / 2.0))
        .overflow_hidden()
        .bg(ink::action)
        .border_1()
        .border_color(ink::accent_border)
        .shadow(floating())
        .child(
            row()
                .h_full()
                .pl(px(12.))
                .pr(px(10.))
                .gap(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(hexa(0xffffff1f)))
                .active(|s| s.bg(hexa(0xffffff2e)))
                .accessible(true)
                .role(AccessibilityRole::Button)
                .label(move || floating_ask_label(label_range().as_deref()))
                .tooltip(crate::desktop::hint(chrome.hint_with_shortcut(
                    "Add reference to the original draft",
                    shortcut,
                )))
                .on_press(move || {
                    activate_files_tile(store, &ask_key);
                    picker.open.set(false);
                    store.ask_alan();
                })
                .child(
                    styled("Ask Alan", ts::SMALL, 17., || hex(0xffffff))
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(
                    mono_small(move || display_range().unwrap_or_default())
                        .text_color(|| hexa(0xffffffdb)),
                )
                .child(styled(shortcut, ts::CAPTION, 15., || hexa(0xffffffa8))),
        )
        .child(view().w(px(1.)).h(px(14.)).bg(|| hexa(0xffffff38)))
        .child(
            row()
                .h_full()
                .px(px(8.))
                .justify_center()
                .cursor_pointer()
                .bg(move || {
                    if picker.open.get() && !picker.from_footer.get() {
                        hexa(0xffffff26)
                    } else {
                        ink::clear()
                    }
                })
                .hover(|s| s.bg(hexa(0xffffff1f)))
                .active(|s| s.bg(hexa(0xffffff2e)))
                .accessible(true)
                .role(AccessibilityRole::Button)
                .label("Choose conversation for Ask Alan")
                .accessibility_state(move || AccessibilityState {
                    expanded: Some(picker.open.get()),
                    ..Default::default()
                })
                .tooltip(crate::desktop::hint("Choose destination conversation"))
                .on_press(move || toggle_picker(store, &chevron_key, picker, false))
                .child(symbol_sized(CHEVRON_DOWN, 13., || hex(0xffffff))),
        );

    if let Some(measured_w) = on_measure_width {
        pill = pill.on_layout(move |bounds: &Bounds<Points>| {
            let w = bounds.size.width.0;
            if w > 0.0 && (measured_w.get_untracked() - w).abs() > 1.0 {
                measured_w.set(w);
            }
        });
    }
    pill
}

fn destination_picker_overlay(
    store: Store,
    key: String,
    picker_open: Signal<bool>,
    picker_placement: Memo<PickerPlacement>,
) -> View {
    view().child(when(
        move || picker_open.get(),
        move || {
            let list = column()
                .gap(px(0.))
                .w(move || px(picker_placement.get().width))
                .p(px(4.))
                .rounded(px(R_MD))
                .bg(ink::card)
                .border_1()
                .border_color(ink::line_strong)
                .shadow(floating());
            let populated = reference::destinations_for_key(
                store,
                key.clone(),
                list,
                Some(picker_open),
                move || picker_placement.get().max_height,
            );
            populated
                .absolute()
                .left(move || px(picker_placement.get().left))
                .top(move || match picker_placement.get().vertical {
                    VerticalAnchor::Top(top) => Length::from(px(top)),
                    VerticalAnchor::Bottom(_) => Length::Auto,
                })
                .bottom(move || match picker_placement.get().vertical {
                    VerticalAnchor::Bottom(bottom) => Length::from(px(bottom)),
                    VerticalAnchor::Top(_) => Length::Auto,
                })
        },
    ))
}

fn status_footer_bar(
    store: Store,
    key: String,
    truncated: bool,
    lines: impl Fn() -> Option<(usize, usize)> + Clone + 'static,
    range_text: impl Fn() -> Option<String> + Clone + 'static,
    pill_placement: Memo<PillPlacement>,
    picker: PickerSignals,
) -> View {
    let chrome = PlatformChrome::current();
    let shortcut = chrome.mod_return();
    let status_lines = lines.clone();
    let scrolled_away = move || lines().is_some() && !pill_placement.get().visible;
    let scrolled_bg = scrolled_away.clone();
    let scrolled_border = scrolled_away.clone();
    let scrolled_text = scrolled_away.clone();
    let ask_key = key.clone();
    let chevron_key = key;
    let label_range = range_text.clone();
    let badge_range = range_text;

    row()
        .h(px(30.))
        .px(px(12.))
        .gap(px(8.))
        .child(
            caption(move || match status_lines() {
                Some((a, b)) if a == b => format!("Line {a}   ·   Read only"),
                Some((a, b)) => format!("{} lines selected   ·   Read only", a.abs_diff(b) + 1),
                None if truncated => "Preview limited to 16 KiB".into(),
                None => "Select line numbers   ·   Shift-click for a range".into(),
            })
            .flex_1()
            .min_w(px(0.))
            .truncate(),
        )
        .child(
            row()
                .h(px(22.))
                .gap(px(0.))
                .rounded(px(R_SM))
                .overflow_hidden()
                .border_1()
                .border_color(move || {
                    if scrolled_border() {
                        ink::accent_border()
                    } else {
                        ink::clear()
                    }
                })
                .bg(move || {
                    if scrolled_bg() {
                        ink::accent_wash()
                    } else {
                        ink::clear()
                    }
                })
                .child(
                    row()
                        .h_full()
                        .px(px(7.))
                        .gap(px(5.))
                        .cursor_pointer()
                        .hover(|s| s.bg(ink::hover()))
                        .active(|s| s.bg(ink::select()))
                        .accessible(true)
                        .role(AccessibilityRole::Button)
                        .label(move || floating_ask_label(label_range().as_deref()))
                        .tooltip(crate::desktop::hint(chrome.hint_with_shortcut(
                            "Add reference to the original draft",
                            shortcut,
                        )))
                        .on_press(move || {
                            activate_files_tile(store, &ask_key);
                            picker.open.set(false);
                            store.ask_alan();
                        })
                        .child(
                            styled("Ask Alan", ts::CAPTION, 15., move || {
                                if scrolled_text() {
                                    ink::accent()
                                } else {
                                    ink::muted()
                                }
                            })
                            .font_weight(FontWeight::MEDIUM),
                        )
                        .child(when(scrolled_away, move || {
                            let range = badge_range.clone();
                            mono_small(move || range().unwrap_or_default()).text_color(ink::accent)
                        }))
                        .child(styled(shortcut, ts::CAPTION, 15., ink::faint)),
                )
                .child(
                    row()
                        .h_full()
                        .px(px(5.))
                        .justify_center()
                        .cursor_pointer()
                        .bg(move || {
                            if picker.open.get() && picker.from_footer.get() {
                                ink::select()
                            } else {
                                ink::clear()
                            }
                        })
                        .hover(|s| s.bg(ink::hover()))
                        .accessible(true)
                        .role(AccessibilityRole::Button)
                        .label("Choose conversation for Ask Alan")
                        .accessibility_state(move || AccessibilityState {
                            expanded: Some(picker.open.get()),
                            ..Default::default()
                        })
                        .tooltip(crate::desktop::hint("Choose destination conversation"))
                        .on_press(move || toggle_picker(store, &chevron_key, picker, true))
                        .child(symbol_sized(CHEVRON_DOWN, 11., ink::muted)),
                ),
        )
}

pub(super) fn file_preview(store: Store, key: String, seq: u64, f: FsPreview) -> View {
    let shortcut = PlatformChrome::current().mod_return();
    let file_lines: Vec<&str> = f.content.lines().collect();
    let initial_frames: Vec<(f32, f32)> = (0..file_lines.len())
        .map(|i| (CONTENT_TOP_PAD + i as f32 * LINE_HEIGHT, LINE_HEIGHT))
        .collect();
    let row_frames = stored(initial_frames);
    let layout_rev = signal(0u64);
    let viewport = signal(ViewportMetrics::default());
    let pointer_x = signal(None::<f32>);
    let measured_pill_w = signal(0.0f32);
    let picker = PickerSignals {
        open: signal(false),
        from_footer: signal(false),
    };

    setup_picker_lifecycle(store, key.clone(), seq, picker);

    let read_key = key.clone();
    let lines = move || {
        store
            .desktop
            .pages
            .with(|m| m.get(&read_key).and_then(|p| p.lines))
    };
    let range_key = key.clone();
    let range_text = move || {
        store
            .desktop
            .pages
            .with(|m| m.get(&range_key).and_then(Page::selected_lines))
    };

    let placement_lines = lines.clone();
    let placement_range = range_text.clone();
    let pill_placement = computed(move || {
        layout_rev.get();
        let Some(sel) = placement_lines() else {
            return PillPlacement {
                left: EDGE_MARGIN,
                top: EDGE_MARGIN,
                visible: false,
            };
        };
        let w = measured_pill_w.get();
        let pill_w = if w > 0.0 {
            w
        } else {
            estimate_pill_width(&placement_range().unwrap_or_default(), shortcut)
        };
        row_frames.with(|frames| {
            compute_pill_placement(
                viewport.get(),
                frames,
                sel,
                pointer_x.get(),
                pill_w,
                PILL_HEIGHT,
            )
        })
    });

    let k = key.clone();
    let initial = store
        .desktop
        .pages
        .with_untracked(|m| m.get(&k).and_then(|p| p.lines.map(|(a, _)| a)));
    let select = move |n: usize, extend: bool, click_x: f32| {
        pointer_x.set(Some(click_x.clamp(0.0, GUTTER_WIDTH)));
        let mut cleared = false;
        store.desktop.pages.update(|m| {
            if let Some(p) = m.get_mut(&k)
                && p.seq == seq
            {
                p.lines = match p.lines {
                    Some((a, _)) if extend => Some((a, n)),
                    Some((a, b)) if a == n && a == b => None,
                    _ => Some((n, n)),
                };
                cleared = p.lines.is_none();
            }
        });
        if cleared {
            picker.open.set(false);
        }
        activate_files_tile(store, &k);
    };

    let mut body = column().py(px(CONTENT_TOP_PAD)).gap(px(0.));
    for (i, line) in file_lines.into_iter().enumerate() {
        let n = i + 1;
        let click = select.clone();
        let read = lines.clone();
        let selected = move || read().is_some_and(|(a, b)| (a.min(b)..=a.max(b)).contains(&n));
        let number_selected = selected.clone();
        let layout_key = key.clone();
        let mut line_row = row().on_layout(move |bounds: &Bounds<Points>| {
            let top = bounds.origin.y.0;
            let height = bounds.size.height.0.max(LINE_HEIGHT);
            let changed = row_frames.with(|frames| {
                if let Some(slot) = frames.get_mut(i)
                    && ((slot.0 - top).abs() > 0.5 || (slot.1 - height).abs() > 0.5)
                {
                    *slot = (top, height);
                    return true;
                }
                false
            });
            if changed
                && store.desktop.pages.with_untracked(|m| {
                    m.get(&layout_key)
                        .and_then(|p| p.lines)
                        .is_some_and(|(a, b)| n == a.min(b) || n == a.max(b) || n == b)
                })
            {
                layout_rev.update(|v| *v = v.wrapping_add(1));
            }
        });
        if initial == Some(n) {
            let anchor = element_ref();
            line_row = line_row.element_ref(&anchor);
            effect(move || anchor.reveal(nsh_core::RevealOptions::default()));
        }
        body = body.child(
            line_row
                .items_start()
                .pr(px(12.))
                .bg(move || {
                    if selected() {
                        ink::accent_wash()
                    } else {
                        ink::clear()
                    }
                })
                .child(
                    view()
                        .w(px(GUTTER_WIDTH))
                        .h(px(LINE_HEIGHT))
                        .flex_shrink_0()
                        .cursor_pointer()
                        .hover(|s| s.bg(ink::select()))
                        .on_press(move |event: &nsh_core::element::PressEvent| {
                            click(n, event.modifiers.shift, event.position.x.0)
                        })
                        .child(
                            mono_small(format!("{n:>5}"))
                                .line_height(px(LINE_HEIGHT))
                                .text_color(move || {
                                    if number_selected() {
                                        ink::accent()
                                    } else {
                                        ink::muted()
                                    }
                                }),
                        ),
                )
                .child(
                    view().flex_1().min_w(px(0.)).child(
                        mono(line.to_owned())
                            .text_size(px(ts::CODE))
                            .line_height(px(LINE_HEIGHT))
                            .selectable(true),
                    ),
                ),
        );
    }

    let pill_key = key.clone();
    let pill_range = range_text.clone();
    let floating_pill = when(
        move || pill_placement.get().visible,
        move || {
            view()
                .absolute()
                .left(move || px(pill_placement.get().left))
                .top(move || px(pill_placement.get().top))
                .child(ask_pill_view(
                    store,
                    pill_key.clone(),
                    pill_range.clone(),
                    picker,
                    Some(measured_pill_w),
                ))
        },
    );

    let picker_placement = computed(move || {
        compute_picker_placement(
            viewport.get(),
            pill_placement.get(),
            PILL_HEIGHT,
            picker.from_footer.get(),
        )
    });
    let picker_view = destination_picker_overlay(store, key.clone(), picker.open, picker_placement);

    let preview_viewport = view()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.))
        .on_layout(move |bounds: &Bounds<Points>| {
            update_viewport(viewport, bounds.size.width.0, bounds.size.height.0, None);
        })
        .child(
            scroll()
                .flex_1()
                .min_h(px(0.))
                .on_scroll(move |ev: &nsh_core::element::ScrollEvent| {
                    update_viewport(
                        viewport,
                        ev.size.width.0,
                        ev.size.height.0,
                        Some(ev.offset.y.0),
                    );
                })
                .child(body),
        )
        .child(dismiss_backdrop(picker.open))
        .child(floating_pill)
        .child(picker_view);

    let footer_bar = status_footer_bar(
        store,
        key.clone(),
        f.truncated,
        lines,
        range_text,
        pill_placement,
        picker,
    );

    column()
        .flex_1()
        .min_h(px(0.))
        .gap(px(0.))
        .child(register_ask_controls(
            store,
            key,
            picker,
            pill_placement,
            false,
        ))
        .child(preview_viewport)
        .child(divider_h())
        .child(footer_bar)
}

pub(super) fn error_with_lines(store: Store, key: String, seq: u64) -> View {
    let viewport = signal(ViewportMetrics::default());
    let anchor = signal((18.0f32, 92.0f32));
    let picker = PickerSignals {
        open: signal(false),
        from_footer: signal(false),
    };

    setup_picker_lifecycle(store, key.clone(), seq, picker);

    let range_key = key.clone();
    let range_text = move || {
        store
            .desktop
            .pages
            .with(|m| m.get(&range_key).and_then(Page::selected_lines))
    };
    let placement_range = range_text.clone();
    let pill_placement = computed(move || {
        let (left, top) = anchor.get();
        PillPlacement {
            left,
            top,
            visible: placement_range().is_some(),
        }
    });

    let picker_placement = computed(move || {
        compute_picker_placement(viewport.get(), pill_placement.get(), PILL_HEIGHT, false)
    });
    let picker_view = destination_picker_overlay(store, key.clone(), picker.open, picker_placement);

    view()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.))
        .on_layout(move |bounds: &Bounds<Points>| {
            update_viewport(
                viewport,
                bounds.size.width.0,
                bounds.size.height.0,
                Some(0.0),
            );
        })
        .child(register_ask_controls(
            store,
            key.clone(),
            picker,
            pill_placement,
            true,
        ))
        .child(dismiss_backdrop(picker.open))
        .child(
            column()
                .p(px(18.))
                .gap(px(8.))
                .child(body("Preview unavailable in this window"))
                .child(small(
                    "Ask Alan adds only the reported path and line to a draft. Access is checked again for the selected chat.",
                ))
                .child(
                    row()
                        .pt(px(4.))
                        .on_layout(move |bounds: &Bounds<Points>| {
                            let next = (bounds.origin.x.0.max(EDGE_MARGIN), bounds.origin.y.0 + 4.0);
                            let cur = anchor.get_untracked();
                            if (cur.0 - next.0).abs() > 1.0 || (cur.1 - next.1).abs() > 1.0 {
                                anchor.set(next);
                            }
                        })
                        .child(ask_pill_view(store, key, range_text, picker, None)),
                ),
        )
        .child(picker_view)
}
