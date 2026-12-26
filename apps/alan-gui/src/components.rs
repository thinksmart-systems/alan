//! Design system for Alan.app.
//!
//! One neutral SF Pro–based system that follows macOS appearance, a single
//! accent, a semantic type scale, a 4px spacing grid and two corner radii.
//! Monospace is reserved for machine data (paths, PIDs, token counts, costs,
//! durations, commands and diffs). Views take sizes, radii and colors from
//! here instead of hard-coding them.

use std::sync::atomic::{AtomicBool, Ordering};

use nsh_core::prelude::*;

pub const MONO: &str = "ui-monospace, SFMono-Regular, SF Mono, Menlo, monospace";

/// Semantic type scale (font size in points).
pub mod ts {
    pub const CAPTION: f32 = 11.0;
    pub const SMALL: f32 = 12.0;
    pub const PATH: f32 = 12.5;
    pub const READING: f32 = 14.;
    pub const BODY: f32 = 13.0;
    pub const TITLE: f32 = 15.0;
    pub const CODE: f32 = 14.;
    pub const PROMPT: f32 = 17.;
    pub const HERO: f32 = 34.;
    pub const DISPLAY: f32 = 20.0;

    /// Every size a view may pass to `text_size`.
    #[cfg(test)]
    pub const ALL: [f32; 10] = [
        CAPTION, SMALL, PATH, BODY, CODE, TITLE, READING, PROMPT, DISPLAY, HERO,
    ];
}

/// Corner radius for controls (buttons, segments, chips, inputs).
pub const R_SM: f32 = 6.0;
/// Corner radius for surfaces (cards, panels, composer, dialogs).
pub const R_MD: f32 = 9.0;

static DARK_MODE: AtomicBool = AtomicBool::new(false);

thread_local! {
    static DARK_SIGNAL: std::cell::RefCell<Option<Signal<bool>>> = const { std::cell::RefCell::new(None) };
}

/// Binds a reactive UI-thread signal so `ink::*` closures repaint in place on theme switches.
pub fn bind_dark_signal(sig: Signal<bool>) {
    DARK_SIGNAL.with(|cell| *cell.borrow_mut() = Some(sig));
}

/// Records the resolved appearance the next render reads through [`ink`].
pub fn set_dark(dark: bool) {
    DARK_MODE.store(dark, Ordering::Relaxed);
    DARK_SIGNAL.with(|cell| {
        if let Some(sig) = *cell.borrow() {
            let _ = sig.try_set(dark);
        }
    });
}

pub fn is_dark() -> bool {
    DARK_SIGNAL
        .with(|cell| cell.borrow().and_then(|sig| sig.try_get()))
        .unwrap_or_else(|| DARK_MODE.load(Ordering::Relaxed))
}

pub fn hex(rgb: u32) -> Hsla {
    nsh_core::prelude::rgb(rgb).into()
}

pub fn hexa(rgba: u32) -> Hsla {
    nsh_core::prelude::rgba(rgba).into()
}

pub mod ink {
    use super::{Hsla, hex, hexa, is_dark};

    fn pick(light: u32, dark: u32) -> Hsla {
        hex(if is_dark() { dark } else { light })
    }
    fn pick_a(light: u32, dark: u32) -> Hsla {
        hexa(if is_dark() { dark } else { light })
    }

    pub fn window() -> Hsla {
        pick(0xffffff, 0x16191e)
    }
    pub fn sidebar() -> Hsla {
        pick(0xf7f8fa, 0x12151a)
    }
    /// Raised surface: cards, composer, popovers.
    pub fn card() -> Hsla {
        pick(0xffffff, 0x1d2128)
    }
    /// Inset rows, code and readouts.
    pub fn well() -> Hsla {
        pick(0xeceef2, 0x101217)
    }
    pub fn line() -> Hsla {
        pick(0xe4e7ec, 0x292d35)
    }
    pub fn line_strong() -> Hsla {
        pick(0xcfd4dc, 0x3c414d)
    }
    pub fn text() -> Hsla {
        pick(0x1f2328, 0xe7edf3)
    }
    pub fn muted() -> Hsla {
        pick(0x565f6c, 0xa3acba)
    }
    pub fn faint() -> Hsla {
        pick(0x6c737f, 0x929aa7)
    }
    /// The single accent: primary action, current selection, "act here".
    pub fn accent() -> Hsla {
        pick(0x002fa7, 0x97baff)
    }
    pub fn action() -> Hsla {
        pick(0x002fa7, 0x194caf)
    }
    pub fn accent_wash() -> Hsla {
        pick_a(0x002fa714, 0x97baff24)
    }
    pub fn accent_border() -> Hsla {
        pick_a(0x002fa766, 0x97baff73)
    }
    pub fn select() -> Hsla {
        pick_a(0x1f232811, 0xe7edf311)
    }
    pub fn hover() -> Hsla {
        pick_a(0x1f232809, 0xe7edf309)
    }
    pub fn run() -> Hsla {
        pick(0x00654f, 0x22c55e)
    }
    pub fn run_wash() -> Hsla {
        pick_a(0x00654f14, 0x22c55e1f)
    }
    pub fn run_border() -> Hsla {
        pick_a(0x00654f40, 0x22c55e44)
    }
    /// Attention: needs you, starting, warnings.
    pub fn wait() -> Hsla {
        pick(0xd97706, 0xf59e0b)
    }
    pub fn warn_wash() -> Hsla {
        pick_a(0xd9770614, 0xf59e0b1f)
    }
    pub fn danger() -> Hsla {
        pick(0xdc2626, 0xef4444)
    }
    pub fn danger_wash() -> Hsla {
        pick_a(0xdc262612, 0xef44441f)
    }
    pub fn backdrop() -> Hsla {
        pick_a(0x00000033, 0x00000080)
    }
    pub fn clear() -> Hsla {
        hexa(0x00000000)
    }
}

/// Floating layers (palette, dialogs, popovers): soft shadow + dark top rim.
pub fn floating() -> Vec<BoxShadow> {
    crate::tactile::floating()
}

pub fn draft_font(text: &str) -> &'static str {
    if text.trim_start().starts_with('!') {
        MONO
    } else {
        "system-ui"
    }
}

// IconMCP paths stay on their native 16 pt grid. See assets/iconmcp/LICENSE.
pub(crate) fn symbol(path: &'static str, tint: impl Fn() -> Hsla + 'static) -> View {
    symbol_sized(path, 16., tint)
}

pub(crate) fn symbol_sized(
    path: &'static str,
    size: f32,
    tint: impl Fn() -> Hsla + 'static,
) -> View {
    let scale = size / 16.;
    view().flex_shrink_0().child(
        canvas(move || {
            let mut painter = Painter::new();
            if (scale - 1.0).abs() > f32::EPSILON {
                painter = painter.scale(scale, scale);
            }
            painter
                .stroke_color(tint())
                .line_cap(nsh_core::canvas::LineCap::Round)
                .line_join(nsh_core::canvas::LineJoin::Round)
                .line_width(1.25 / scale)
                .stroke_svg(path)
        })
        .w(px(size))
        .h(px(size)),
    )
}

/// Shared indicator for the composer model and approval menus.
pub fn dropdown_chevron(compact: bool) -> View {
    let color = if compact { ink::muted } else { ink::text };
    let size = if compact { 12. } else { 14. };
    symbol_sized(
        include_str!("../assets/iconmcp/chevron-down.path"),
        size,
        color,
    )
}

pub(crate) fn line_glyph(
    path: &'static str,
    color: fn() -> Hsla,
    compact: bool,
) -> impl IntoElement {
    let (size, scale, weight) = if compact {
        (ts::SMALL, 0.5, 2.)
    } else {
        (17., 0.7, 1.7)
    };
    canvas(move || {
        Painter::new()
            .scale(scale, scale)
            .stroke_color(color())
            .line_width(weight)
            .stroke_svg(path)
    })
    .w(px(size))
    .h(px(size))
}

pub fn column() -> View {
    view().flex().flex_col().gap(px(8.0))
}

pub fn row() -> View {
    view().flex().flex_row().items_center().gap(px(8.0))
}

pub(crate) fn styled(
    value: impl IntoReactive<SharedString>,
    size: f32,
    line: f32,
    color: impl IntoReactive<nsh_core::prelude::AdaptiveColor>,
) -> Text {
    text(value)
        .text_size(px(size))
        .line_height(px(line))
        .text_color(color)
}

/// 20pt semibold screen titles.
pub fn display(value: impl IntoReactive<SharedString>) -> Text {
    styled(value, ts::DISPLAY, 26.0, ink::text).font_weight(FontWeight::SEMIBOLD)
}

/// 15pt semibold section and card titles.
pub fn title(value: impl IntoReactive<SharedString>) -> Text {
    styled(value, ts::TITLE, 21.0, ink::text).font_weight(FontWeight::SEMIBOLD)
}

/// 13pt primary reading text.
pub fn body(value: impl IntoReactive<SharedString>) -> Text {
    styled(value, ts::BODY, 19.0, ink::text)
}

/// 12pt secondary text.
pub fn small(value: impl IntoReactive<SharedString>) -> Text {
    styled(value, ts::SMALL, 17.0, ink::muted)
}

/// 11pt tertiary text and metadata.
pub fn caption(value: impl IntoReactive<SharedString>) -> Text {
    styled(value, ts::CAPTION, 15.0, ink::faint)
}

/// 12pt tabular monospace for machine data.
pub fn mono(value: impl IntoReactive<SharedString>) -> Text {
    styled(value, ts::SMALL, 17.0, ink::text)
        .font_family(MONO)
        .tabular_nums()
}

/// 11pt tabular monospace for dense machine data.
pub fn mono_small(value: impl IntoReactive<SharedString>) -> Text {
    styled(value, ts::CAPTION, 15.0, ink::muted)
        .font_family(MONO)
        .tabular_nums()
}

/// Host or namespace path.
pub fn path(value: impl IntoReactive<SharedString>) -> Text {
    mono_small(value).text_color(ink::faint)
}

/// Sentence-case group label inside panels and pages.
pub fn section(value: impl IntoReactive<SharedString>) -> Text {
    styled(value, ts::CAPTION, 15.0, ink::faint).font_weight(FontWeight::SEMIBOLD)
}

/// Uppercase sidebar group heading (the only uppercase chrome in the app).
pub fn group_label(value: impl IntoReactive<SharedString>) -> Text {
    styled(value, ts::CAPTION, 15.0, ink::faint)
        .font_weight(FontWeight::SEMIBOLD)
        .uppercase()
        .letter_spacing(px(0.4))
}

pub fn divider_h() -> View {
    view().w_full().h(px(1.0)).bg(ink::line)
}

pub fn hairline() -> View {
    divider_h()
}

pub fn divider_v() -> View {
    view().h_full().w(px(1.0)).bg(ink::line)
}

/// Surface with a 1px line and no shadow.
pub fn card() -> View {
    view()
        .flex()
        .flex_col()
        .rounded(px(R_MD))
        .border_1()
        .border_color(ink::line)
        .bg(ink::card)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Quiet,
    Plain,
    Primary,
    Danger,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BtnSize {
    /// 24px compact.
    Xs,
    /// 28px default.
    Sm,
    /// 32px prominent.
    Md,
}

/// Default-sized button.
pub fn button(
    caption: impl IntoReactive<SharedString>,
    tone: Tone,
    action: impl Fn() + 'static,
) -> View {
    button_sized(caption, tone, BtnSize::Sm, action)
}

/// Visual-only button without a press handler, for Headless Parts binding.
pub fn button_sized_view(
    caption: impl IntoReactive<SharedString>,
    tone: Tone,
    size: BtnSize,
) -> View {
    button_view_inner(caption, tone, size, None)
}

pub(crate) fn leading_icon_button(
    icon_path: &'static str,
    caption: impl IntoReactive<SharedString>,
    tone: Tone,
    action: impl Fn() + 'static,
) -> View {
    button_view_inner(caption, tone, BtnSize::Sm, Some(icon_path)).on_press(action)
}

fn button_view_inner(
    caption: impl IntoReactive<SharedString>,
    tone: Tone,
    size: BtnSize,
    leading_icon: Option<&'static str>,
) -> View {
    type ColorFn = fn() -> Hsla;
    let (fg, border, bg): (ColorFn, ColorFn, ColorFn) = match tone {
        Tone::Primary => (|| hex(0xffffff), ink::action, ink::action),
        Tone::Danger => (ink::danger, ink::line_strong, ink::card),
        Tone::Plain => (ink::text, ink::line_strong, ink::card),
        Tone::Quiet => (ink::muted, ink::clear, ink::clear),
    };
    let (height, pad_x, font) = match size {
        BtnSize::Xs => (28.0, 10.0, ts::SMALL),
        BtnSize::Sm => (28.0, 12.0, ts::BODY),
        BtnSize::Md => (32.0, 14.0, ts::BODY),
    };
    let b = view()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .flex_shrink_0()
        .px(px(pad_x))
        .h(px(height))
        .rounded(px(R_SM))
        .border_1()
        .border_color(border)
        .bg(bg)
        .cursor_pointer();
    let mut b = crate::tactile::style_button(b, tone);
    if let Some(icon) = leading_icon {
        b = b.child(symbol_sized(icon, 14., fg));
    }
    b.child(
        text(caption)
            .text_size(px(font))
            .font_weight(FontWeight::MEDIUM)
            .text_color(fg),
    )
}

pub fn button_sized(
    caption: impl IntoReactive<SharedString>,
    tone: Tone,
    size: BtnSize,
    action: impl Fn() + 'static,
) -> View {
    button_sized_view(caption, tone, size).on_press(action)
}

/// Segmented control track.
pub fn segmented_bar() -> View {
    row()
        .relative()
        .gap(px(2.0))
        .p(px(2.0))
        .h(px(28.0))
        .rounded(px(R_MD))
        .bg(ink::well)
        .child(crate::tactile::overlay(R_MD, crate::tactile::well))
}

/// Visual-only segment without a press handler, for Headless Parts binding.
pub fn segment_view(
    label: impl IntoReactive<SharedString>,
    active: impl Fn() -> bool + 'static,
) -> View {
    let selected = computed(active);
    let face = move |idle: fn() -> Hsla| if selected.get() { ink::card() } else { idle() };
    view()
        .relative()
        .h(px(24.0))
        .px(px(10.0))
        .rounded(px(R_SM))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .border_1()
        .focus_visible(|s| s.ring(px(2.)).ring_color(ink::accent))
        .hover(move |s| s.bg(move || face(ink::hover)))
        .border_color(move || {
            if selected.get() {
                hexa(if is_dark() { 0xffffff14 } else { 0x0000000f })
            } else {
                ink::clear()
            }
        })
        .bg(move || face(ink::clear))
        .child(when(
            move || selected.get(),
            || crate::tactile::overlay(R_SM, crate::tactile::thumb),
        ))
        .child(
            text(label)
                .text_size(px(ts::SMALL))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || {
                    if selected.get() {
                        ink::text()
                    } else {
                        ink::muted()
                    }
                }),
        )
}

pub fn segment(
    label: impl IntoReactive<SharedString>,
    active: impl Fn() -> bool + 'static,
    action: impl Fn() + 'static,
) -> View {
    segment_view(label, active).on_press(action)
}

/// Selectable list row without a press handler.
pub fn list_row_view(selected: impl Fn() -> bool + 'static) -> View {
    view()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .px(px(8.0))
        .py(px(6.0))
        .rounded(px(R_SM))
        .bg(move || match (selected(), is_dark()) {
            (true, true) => hex(0x233b63),
            (true, false) => hex(0xe0e9fb),
            (false, _) => ink::clear(),
        })
        .cursor_pointer()
        .hover(|s| s.bg(ink::hover()))
}

pub fn list_row(selected: impl Fn() -> bool + 'static, action: impl Fn() + 'static) -> View {
    list_row_view(selected).on_press(action)
}

/// The shared status vocabulary.
#[cfg(test)]
pub const STATUS_WORDS: [&str; 9] = [
    "idle",
    "starting",
    "running",
    "needs you",
    "disconnected",
    "exited",
    "unavailable",
    "unknown",
    "error",
];

/// Maps any runtime or record state string onto the shared status vocabulary.
pub fn status_word(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "needs you" | "yield" | "paused" | "waiting" => "needs you",
        "working" | "running" | "busy" => "running",
        "attaching" | "switching" | "starting" | "starting…" | "starting..." => "starting",
        "exited" => "exited",
        "unavailable" => "unavailable",
        "disconnected" | "lost" => "disconnected",
        "error" | "paused_error" | "failed" => "error",
        "idle" | "sleeping" => "idle",
        _ => "unknown",
    }
}

/// Fixed status colors; the accent is never a status.
pub fn status_led(state: &str) -> Hsla {
    match status_word(state) {
        "running" => ink::run(),
        "needs you" | "starting" => ink::wait(),
        "disconnected" | "unavailable" | "error" => ink::danger(),
        _ => ink::faint(),
    }
}

pub fn status_dot(size: f32, color: impl Fn() -> Hsla + 'static) -> View {
    view()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .rounded(px(size / 2.0))
        .bg(color)
}

/// Status dot plus the shared status word.
pub fn status(state: impl Fn() -> String + 'static) -> View {
    let state = std::rc::Rc::new(state);
    let dot_state = state.clone();
    row()
        .gap(px(6.0))
        .child(status_dot(6.0, move || status_led(&dot_state())))
        .child(small(move || status_word(&state()).to_string()))
}

/// Keyboard shortcut keycap.
pub fn kbd(value: impl IntoReactive<SharedString>) -> View {
    view()
        .px(px(5.0))
        .h(px(18.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .rounded(px(R_MD))
        .border_1()
        .border_color(ink::line)
        .bg(ink::well)
        .child(
            text(value)
                .text_size(px(ts::CAPTION))
                .font_weight(FontWeight::MEDIUM)
                .text_color(ink::muted),
        )
}

/// Drafts and live chats use the same reading column and toolbar geometry.
pub fn composer_frame() -> View {
    column()
        .relative()
        .gap(px(0.))
        .rounded(px(14.))
        .border_1()
        .border_color(ink::line)
        .focus_within(|s| s.border_color(ink::accent_border))
        .bg(|| hex(if is_dark() { 0x15181f } else { 0xfbfcfe }))
        .child(crate::tactile::overlay(14., crate::tactile::composer))
}

pub fn composer_text() -> View {
    view().px(px(12.)).pt(px(8.)).pb(px(1.))
}

pub fn composer_tools() -> View {
    row()
        .h(px(36.))
        .pl(px(7.))
        .pr(px(7.))
        .pb(px(6.))
        .gap(px(8.))
}

pub fn project_tool(
    name: impl Fn() -> String + Copy + 'static,
    tip: impl Into<SharedString>,
    open: impl Fn() + 'static,
) -> View {
    let tip: SharedString = tip.into();
    row()
        .min_w(px(0.))
        .h(px(28.))
        .rounded(px(R_SM))
        .px(px(6.))
        .gap(px(8.))
        .hover(|s| s.bg(ink::hover()))
        .cursor_pointer()
        .tooltip(crate::desktop::hint(move || format!("{} · {tip}", name())))
        .on_press(open)
        .child(symbol(
            include_str!("../assets/iconmcp/plus.path"),
            ink::text,
        ))
        .child(body(name).min_w(px(0.)).truncate())
}

pub fn model_tool(
    store: crate::state::Store,
    command: impl Fn() -> bool + Copy + 'static,
    draft: Option<u64>,
) -> View {
    use crate::settings::routing::{Selection, chooser};
    let selection = move || {
        store.desktop.tile_model(draft).or_else(|| {
            if draft.is_some() {
                return store
                    .routing
                    .with(|r| Selection::from_role(r.as_ref()?, "default"));
            }
            store
                .with_focused(|i| {
                    let m = i.snap.next_model.as_ref()?;
                    (i.link == crate::state::Link::Live && i.snap_current()).then(|| Selection {
                        target: if m.provider == "pool" {
                            format!("pools/{}", m.profile)
                        } else {
                            format!("{}::{}", m.profile, m.model)
                        },
                        effort: m.reasoning.effort,
                    })
                })
                .flatten()
        })
    };
    let label = move || {
        selection().map(|s| s.labels().0).unwrap_or_else(|| {
            if draft.is_some() && store.default_profile().is_none() {
                "Connect".into()
            } else {
                "Model".into()
            }
        })
    };
    let source = move || selection().map(|s| s.labels().1).unwrap_or_default();
    let has_override = move || store.desktop.tile_model(draft).is_some();
    row()
        .gap(px(0.))
        .child(when(command, || {
            row()
                .gap(px(5.))
                .child(symbol(
                    include_str!("../assets/iconmcp/terminal.path"),
                    ink::accent,
                ))
                .child(body("Shell"))
        }))
        .child(when(
            move || !command(),
            move || {
                let trigger = row()
                    .min_w(px(0.))
                    .max_w(px(284.))
                    .gap(px(6.))
                    .h(px(28.))
                    .rounded(px(R_SM))
                    .px(px(7.))
                    .hover(|s| s.bg(ink::hover()))
                    .cursor_pointer()
                    .tooltip(crate::desktop::hint(move || {
                        let src = source();
                        if src.is_empty() {
                            format!("{} · This chat only", label())
                        } else {
                            format!("{} · {src} · This chat only", label())
                        }
                    }))
                    .child(dynamic(move || {
                        let pool = selection().is_some_and(|s| s.target.starts_with("pools/"));
                        crate::settings::routing::symbol(&if pool {
                            "Pool".into()
                        } else {
                            label()
                        })
                    }))
                    .child(body(label).min_w(px(0.)).truncate())
                    .child(small(move || {
                        let mut meta = source();
                        if let Some(e) = selection().and_then(|s| s.effort) {
                            if !meta.is_empty() {
                                meta.push_str(" · ");
                            }
                            meta.push_str(e.as_str());
                        }
                        meta
                    }))
                    .child(when(has_override, || {
                        view()
                            .w(px(5.))
                            .h(px(5.))
                            .rounded(px(999.))
                            .bg(ink::accent)
                            .flex_shrink_0()
                    }))
                    .child(dropdown_chevron(false));
                chooser(store, "chat", selection, trigger, move |pick| {
                    if let Some(id) = draft.or_else(|| store.desktop.active_id()) {
                        store.desktop.set_tile_model(id, Some(pick));
                    }
                })
            },
        ))
}

/// Count badge for needs-you decisions (attention color).
pub fn badge(value: impl IntoReactive<SharedString>) -> View {
    view()
        .px(px(5.0))
        .h(px(16.0))
        .flex()
        .items_center()
        .rounded(px(R_MD))
        .bg(ink::wait)
        .child(
            text(value)
                .tabular_nums()
                .text_size(px(ts::CAPTION))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(hex(0xffffff)),
        )
}

/// Small neutral tag for short machine labels (isolation, `terminal`, `RO`).
pub fn tag(value: impl IntoReactive<SharedString>) -> View {
    tag_toned(value, ink::muted, ink::select)
}

/// Warning-toned pill tag (amber text on soft amber wash).
pub fn warn_pill(label: impl IntoReactive<SharedString>) -> View {
    tag_toned(label, ink::wait, ink::warn_wash)
}

/// Danger-toned pill tag (red text on soft red wash).
pub fn danger_pill(label: impl IntoReactive<SharedString>) -> View {
    tag_toned(label, ink::danger, ink::danger_wash)
}

pub fn tag_toned(
    value: impl IntoReactive<SharedString>,
    fg: impl IntoReactive<nsh_core::prelude::AdaptiveColor>,
    bg: impl IntoReactive<nsh_core::prelude::AdaptiveColor>,
) -> View {
    view()
        .px(px(5.0))
        .h(px(18.0))
        .flex()
        .items_center()
        .flex_shrink_0()
        .rounded(px(R_MD))
        .bg(bg)
        .child(
            text(value)
                .text_size(px(ts::CAPTION))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg),
        )
}

/// Tactile horizontal meter (0.0–1.0).
pub fn meter(ratio: impl Fn() -> f32 + 'static) -> View {
    let ratio = std::rc::Rc::new(ratio);
    let color_ratio = ratio.clone();
    view()
        .relative()
        .w_full()
        .h(px(5.0))
        .rounded(px(999.0))
        .bg(ink::well)
        .overflow_hidden()
        .child(
            view()
                .h_full()
                .rounded(px(999.0))
                .w(move || Length::from(Percentage(ratio().clamp(0.0, 1.0))))
                .bg(move || {
                    let r = color_ratio();
                    if r >= 0.9 {
                        ink::danger()
                    } else if r >= 0.75 {
                        ink::wait()
                    } else {
                        ink::accent()
                    }
                }),
        )
        .child(crate::tactile::overlay(999.0, crate::tactile::well))
}

/// NSH base token palette JSON for the resolved appearance.
pub fn theme_json(dark: bool) -> String {
    let (bg, fg, card, secondary, border, input, muted_fg, primary, accent_bg, destructive) =
        if dark {
            (
                "#25272d", "#e5e7ec", "#2b2e34", "#202227", "#2c2c31", "#34343a", "#acaeba",
                "#97baff", "#1d2747", "#ef4444",
            )
        } else {
            (
                "#ffffff", "#30343d", "#ffffff", "#f8f9fb", "#e2e5eb", "#c6ccd5", "#626b79",
                "#002fa7", "#e8eefd", "#dc2626",
            )
        };
    let scheme = format!(
        r##"{{
      "background": "{bg}",
      "foreground": "{fg}",
      "card": "{card}",
      "card-foreground": "{fg}",
      "popover": "{card}",
      "popover-foreground": "{fg}",
      "primary": "{primary}",
      "primary-foreground": "#ffffff",
      "secondary": "{secondary}",
      "secondary-foreground": "{fg}",
      "muted": "{secondary}",
      "muted-foreground": "{muted_fg}",
      "accent": "{accent_bg}",
      "accent-foreground": "{primary}",
      "destructive": "{destructive}",
      "border": "{border}",
      "input": "{input}",
      "ring": "{primary}",
      "sidebar": "{secondary}",
      "sidebar-foreground": "{fg}",
      "sidebar-primary": "{primary}",
      "sidebar-primary-foreground": "#ffffff",
      "sidebar-accent": "{accent_bg}",
      "sidebar-accent-foreground": "{primary}",
      "sidebar-border": "{border}",
      "sidebar-ring": "{primary}"
    }}"##
    );
    format!(
        r##"{{
  "cssVars": {{
    "theme": {{
      "font-mono": "'SF Mono', ui-monospace",
      "radius": "0.3125rem"
    }},
    "light": {scheme},
    "dark": {scheme}
  }}
}}"##
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_json_parses_cleanly() {
        for dark in [false, true] {
            let tokens = nsh_base::tokens_of(Some(&theme_json(dark)));
            assert!(
                tokens.is_ok(),
                "theme json failed for dark={dark}: {tokens:?}"
            );
        }
    }

    #[test]
    fn status_word_maps_every_runtime_state_into_the_shared_vocabulary() {
        for (raw, want) in [
            ("idle", "idle"),
            ("active", "unknown"),
            ("working", "running"),
            ("running", "running"),
            ("needs you", "needs you"),
            ("yield", "needs you"),
            ("attaching", "starting"),
            ("switching", "starting"),
            ("starting…", "starting"),
            ("disconnected", "disconnected"),
            ("exited", "exited"),
            ("unavailable", "unavailable"),
            ("unknown", "unknown"),
            ("paused_error", "error"),
            ("", "unknown"),
        ] {
            assert_eq!(status_word(raw), want, "{raw}");
            assert!(STATUS_WORDS.contains(&status_word(raw)));
        }
    }

    /// Views may only use sizes from the type scale.
    #[test]
    fn views_use_only_type_scale_sizes() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut stack = vec![dir];
        let mut offenders = Vec::new();
        while let Some(d) = stack.pop() {
            for entry in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let p = entry.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                if p.extension().and_then(|e| e.to_str()) != Some("rs") {
                    continue;
                }
                let src = std::fs::read_to_string(&p).unwrap_or_default();
                for (n, line) in src.lines().enumerate() {
                    let Some(idx) = line.find("text_size(px(") else {
                        continue;
                    };
                    let rest = &line[idx + "text_size(px(".len()..];
                    let lit: String = rest
                        .chars()
                        .take_while(|c| c.is_ascii_digit() || *c == '.')
                        .collect();
                    if lit.is_empty() {
                        continue;
                    }
                    let v: f32 = lit.parse().unwrap_or(-1.0);
                    if !ts::ALL.contains(&v) {
                        offenders.push(format!("{}:{}: {v}", p.display(), n + 1));
                    }
                }
            }
        }
        assert!(offenders.is_empty(), "off-scale text sizes: {offenders:#?}");
    }

    #[test]
    fn reactive_dark_signal_updates_ink_tokens_without_remount() {
        let (mut harness, dark_sig) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let sig = signal(false);
            bind_dark_signal(sig);
            set_dark(false);
            (view(), sig)
        });
        harness.with_agent(move |_| {
            assert!(!is_dark());
            let light_win = ink::window();
            set_dark(true);
            assert!(dark_sig.get_untracked());
            assert!(is_dark());
            assert_ne!(ink::window(), light_win);
            set_dark(false);
            assert!(!is_dark());
            assert_eq!(ink::window(), light_win);
        });
    }
}
