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
pub const R_SM: f32 = 0.0;
/// Corner radius for surfaces (cards, panels, composer, dialogs).
pub const R_MD: f32 = 2.0;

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
        pick(0xfbfaf4, 0x191f2a)
    }
    pub fn sidebar() -> Hsla {
        pick(0xebefed, 0x242e3b)
    }
    pub fn panel() -> Hsla {
        sidebar()
    }
    /// Raised surface: cards, composer, popovers.
    pub fn card() -> Hsla {
        pick(0xfffef9, 0x171c26)
    }
    /// Inset rows, code and readouts.
    pub fn well() -> Hsla {
        pick(0xeceeea, 0x222c3a)
    }
    pub fn line() -> Hsla {
        pick(0xd8d9d2, 0x343d4c)
    }
    pub fn line_strong() -> Hsla {
        pick(0x9ea6b1, 0x4c596b)
    }
    pub fn text() -> Hsla {
        pick(0x172038, 0xedece2)
    }
    pub fn muted() -> Hsla {
        pick(0x626879, 0xa9b2c7)
    }
    pub fn faint() -> Hsla {
        pick(0x687287, 0x929aad)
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
        pick_a(0x0000000f, 0xffffff12)
    }
    pub fn hover() -> Hsla {
        pick_a(0x00000009, 0xffffff0a)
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

fn layer(x: f32, y: f32, blur: f32, spread: f32, color: u32) -> BoxShadow {
    BoxShadow {
        offset_x: Points(x),
        offset_y: Points(y),
        blur: Points(blur),
        spread: Points(spread),
        color: hexa(color).into(),
        inset: false,
    }
}

/// Floating layers (palette, dialogs, popovers): one soft shadow.
pub fn floating() -> Vec<BoxShadow> {
    if is_dark() {
        vec![layer(0.0, 8.0, 24.0, -4.0, 0x00000080)]
    } else {
        vec![layer(0.0, 8.0, 24.0, -4.0, 0x0000001f)]
    }
}

pub fn draft_font(text: &str) -> &'static str {
    if text.trim_start().starts_with('!') {
        MONO
    } else {
        "system-ui"
    }
}

// IconMCP paths stay on their native 16 pt grid. See assets/iconmcp/LICENSE.
pub(crate) fn icon16(path: &'static str, inverse: bool) -> View {
    view().flex_shrink_0().child(
        canvas(move || {
            Painter::new()
                .stroke_color(if inverse { hex(0xffffff) } else { ink::text() })
                .line_width(1.25)
                .stroke_svg(path)
        })
        .w(px(16.))
        .h(px(16.)),
    )
}

pub fn glyph(path: &'static str) -> impl IntoElement {
    line_glyph(path, ink::text, false)
}

/// Shared indicator for the composer model and approval menus.
pub fn dropdown_chevron(compact: bool) -> View {
    let color = if compact { ink::muted } else { ink::text };
    view()
        .flex_shrink_0()
        .child(line_glyph("M6 9l6 6 6-6", color, compact))
}

pub fn accent_glyph(path: &'static str) -> impl IntoElement {
    line_glyph(path, ink::accent, false)
}

fn line_glyph(path: &'static str, color: fn() -> Hsla, compact: bool) -> impl IntoElement {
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
        .cursor_pointer()
        .child(
            text(caption)
                .text_size(px(font))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg),
        );
    match tone {
        Tone::Quiet => b
            .hover(|s| s.bg(ink::hover()).text_color(ink::text()))
            .active(|s| s.bg(ink::select())),
        Tone::Primary => b.hover(|s| s.opacity(0.9)).active(|s| s.opacity(0.8)),
        Tone::Plain | Tone::Danger => b
            .hover(|s| s.bg(ink::well()))
            .active(|s| s.bg(ink::select())),
    }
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
    view()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .p(px(2.0))
        .h(px(28.0))
        .rounded(px(R_MD))
        .bg(ink::select)
}

/// Visual-only segment without a press handler, for Headless Parts binding.
pub fn segment_view(
    label: impl IntoReactive<SharedString>,
    active: impl Fn() -> bool + 'static,
) -> View {
    let active = std::rc::Rc::new(active);
    let active_bg = active.clone();
    let active_border = active.clone();
    view()
        .h(px(24.0))
        .px(px(10.0))
        .rounded(px(R_SM))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .border_1()
        .border_color(move || {
            if active_border() {
                ink::line()
            } else {
                ink::clear()
            }
        })
        .bg(move || {
            if active_bg() {
                ink::card()
            } else {
                ink::clear()
            }
        })
        .child(
            text(label)
                .text_size(px(ts::SMALL))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || if active() { ink::text() } else { ink::muted() }),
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
        .bg(move || {
            if selected() {
                if is_dark() {
                    hex(0x233b63)
                } else {
                    hex(0xe0e9fb)
                }
            } else {
                ink::clear()
            }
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
        .gap(px(0.))
        .border_1()
        .border_color(ink::line)
        .bg(ink::card)
}

pub fn composer_text() -> View {
    view().px(px(12.)).pt(px(9.)).pb(px(3.))
}

pub fn composer_tools() -> View {
    row()
        .h(px(40.))
        .pl(px(4.))
        .pr(px(7.))
        .pb(px(6.))
        .gap(px(8.))
}

pub fn project_tool(
    name: impl Fn() -> String + Copy + 'static,
    tip: &'static str,
    open: impl Fn() + 'static,
) -> View {
    row()
        .min_w(px(0.))
        .h(px(30.))
        .px(px(6.))
        .gap(px(8.))
        .hover(|s| s.bg(ink::hover()))
        .cursor_pointer()
        .tooltip(crate::desktop::hint(move || format!("{} · {tip}", name())))
        .on_press(open)
        .child(view().flex_shrink_0().child(glyph("M12 2v20M2 12h20")))
        .child(body(name).min_w(px(0.)).truncate())
}

pub(crate) fn draft_model(
    roles: &[String],
) -> Option<(String, Option<alan_agent_protocol::ReasoningEffort>)> {
    let role = roles
        .iter()
        .find_map(|line| line.strip_prefix("default: accounts/"))?;
    let (_, call) = role.split_once("/call/")?;
    let (model, effort) = call
        .split_once(" (effort=")
        .map_or((call, None), |(name, raw)| {
            (name, raw.strip_suffix(')').and_then(|e| e.parse().ok()))
        });
    Some((model.replace("%2F", "/").replace("%25", "%"), effort))
}

pub(crate) fn model_name(model: &str) -> String {
    let slug = model.rsplit('/').next().unwrap_or_default();
    if let Some(version) = slug.strip_prefix("gpt-") {
        let (number, variant) = version.split_once('-').unwrap_or((version, ""));
        let mut label = format!("GPT-{number}");
        if let Some(first) = variant.chars().next() {
            label.push(' ');
            label.push(first.to_ascii_uppercase());
            label.push_str(&variant[first.len_utf8()..]);
        }
        return label;
    }
    slug.to_owned()
}

pub fn model_tool(
    store: crate::state::Store,
    command: impl Fn() -> bool + Copy + 'static,
    live: bool,
    open: impl Fn() + Copy + 'static,
) -> View {
    let selection = computed(move || {
        if live {
            let i = store.focused()?;
            if i.link != crate::state::Link::Live || !i.snap_current() {
                return None;
            }
            let m = i.snap.next_model?;
            Some((m.model, m.reasoning.effort))
        } else {
            store.routing.with(|r| draft_model(&r.as_ref()?.roles))
        }
    });
    let label = move || match selection.get() {
        Some((model, _)) if !model.is_empty() => model_name(&model),
        _ if !live && store.default_profile().is_none() && !store.default_pool() => {
            "Connect".into()
        }
        _ => "Model".into(),
    };
    let effort = move || selection.get().and_then(|(_, effort)| effort);
    row()
        .gap(px(0.))
        .child(when(command, || {
            row()
                .gap(px(5.))
                .tooltip(crate::desktop::hint("Local command · no model call"))
                .child(accent_glyph("M4 5l7 7-7 7M13 19h8"))
                .child(body("Shell"))
        }))
        .child(when(
            move || !command(),
            move || {
                row()
                    .min_w(px(0.))
                    .max_w(px(178.))
                    .gap(px(4.))
                    .h(px(30.))
                    .px(px(5.))
                    .hover(|s| s.bg(ink::hover()))
                    .cursor_pointer()
                    .tooltip(crate::desktop::hint(move || {
                        format!("{} · Model settings", label())
                    }))
                    .on_press(open)
                    .child(body(label).min_w(px(0.)).truncate())
                    .child(when(
                        move || effort().is_some(),
                        move || {
                            small(move || effort().map(|e| e.to_string()).unwrap_or_default())
                                .text_color(ink::muted)
                        },
                    ))
                    .child(dropdown_chevron(false))
            },
        ))
}

pub fn send_control(
    empty: impl Fn() -> bool + Copy + 'static,
    tip: impl IntoReactive<SharedString>,
) -> View {
    row()
        .w(px(32.))
        .h(px(32.))
        .justify_center()
        .flex_shrink_0()
        .bg(move || if empty() { ink::well() } else { ink::action() })
        .cursor_pointer()
        .hover(|s| s.opacity(0.86))
        .tooltip(crate::desktop::hint(tip))
        .child(
            canvas(move || {
                Painter::new()
                    .stroke_color(if empty() { ink::muted() } else { hex(0xffffff) })
                    .line_width(1.8)
                    .stroke_svg("M9 16V2M2.5 8.5L9 2l6.5 6.5")
            })
            .w(px(18.))
            .h(px(18.)),
        )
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

/// Thin horizontal meter (0.0–1.0).
pub fn meter(ratio: impl Fn() -> f32 + 'static) -> View {
    let ratio = std::rc::Rc::new(ratio);
    let color_ratio = ratio.clone();
    view()
        .w_full()
        .h(px(4.0))
        .rounded(px(R_MD))
        .bg(ink::select)
        .overflow_hidden()
        .child(
            view()
                .h_full()
                .rounded(px(R_MD))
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
}

/// NSH base token palette JSON for the resolved appearance.
pub fn theme_json(dark: bool) -> String {
    let (bg, fg, card, secondary, border, input, muted_fg, primary, accent_bg, destructive) =
        if dark {
            (
                "#191f2a", "#edece2", "#171c26", "#242e3b", "#2c2c31", "#34343a", "#a9b2c7",
                "#97baff", "#1d2747", "#ef4444",
            )
        } else {
            (
                "#fbfaf4", "#222c3a", "#ffffff", "#ebefed", "#d8d9d2", "#9ea6b1", "#626879",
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

#[test]
fn composer_identifies_the_default_model_without_inventing_pool_or_effort() {
    let roles = [
        "system1: accounts/other/call/unused".into(),
        "default: accounts/private/call/openai%2Fgpt-6.3-astra (effort=high)".into(),
    ];
    let (model, effort) = draft_model(&roles).expect("configured model");
    assert_eq!(model_name(&model), "GPT-6.3 Astra");
    assert_eq!(effort, Some(alan_agent_protocol::ReasoningEffort::High));
    assert_eq!(
        draft_model(&["default: accounts/a/call/model-v1".into()]),
        Some(("model-v1".into(), None))
    );
    assert_eq!(draft_model(&["default: pools/auto".into()]), None);
}
