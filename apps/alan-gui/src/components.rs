//! Design primitives: Modern CNC Anodized Aluminum & Obsidian (`Field Silver` / `Field Black`)
//! with two switchable typography & accent editions:
//! - `StyleEdition::Field` (default): `SF Mono` technical chrome + `SF Pro` copy + TE Signal Orange focal key
//! - `StyleEdition::Swiss`: `SF Pro` UI + `SF Mono` machine facts + Alanworks Klein Blue jewel + Leica monochrome primary key

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use nsh_core::prelude::*;

use crate::state::{StyleEdition, ThemeMode};
use crate::tactile::{Click, play};

pub const MONO: &str = "monospace";

static DARK_MODE: AtomicBool = AtomicBool::new(false);
static STYLE_EDITION: AtomicU8 = AtomicU8::new(0);

pub fn set_theme_mode(mode: ThemeMode) {
    DARK_MODE.store(mode == ThemeMode::Dark, Ordering::Relaxed);
}

pub fn is_dark() -> bool {
    DARK_MODE.load(Ordering::Relaxed)
}

pub fn set_style_edition(style: StyleEdition) {
    let v = match style {
        StyleEdition::Field => 0,
        StyleEdition::Swiss => 1,
    };
    STYLE_EDITION.store(v, Ordering::Relaxed);
}

pub fn style_edition() -> StyleEdition {
    match STYLE_EDITION.load(Ordering::Relaxed) {
        1 => StyleEdition::Swiss,
        _ => StyleEdition::Field,
    }
}

pub fn parse_style_edition(raw: &str) -> StyleEdition {
    match raw.trim().to_ascii_lowercase().as_str() {
        "swiss" | "a" | "klein" => StyleEdition::Swiss,
        _ => StyleEdition::Field,
    }
}

pub fn chrome_font() -> Option<&'static str> {
    match style_edition() {
        StyleEdition::Field => Some(MONO),
        StyleEdition::Swiss => None,
    }
}

pub fn apply_font(t: Text, family: Option<&'static str>) -> Text {
    match family {
        Some(f) => t.font_family(f),
        None => t,
    }
}

pub fn hex(rgb: u32) -> Hsla {
    nsh_core::prelude::rgb(rgb).into()
}

pub fn hexa(rgba: u32) -> Hsla {
    nsh_core::prelude::rgba(rgba).into()
}

pub mod ink {
    use super::{Hsla, StyleEdition, hex, hexa, is_dark, style_edition};

    pub fn window() -> Hsla {
        hex(if is_dark() { 0x141416 } else { 0xf1f1ef })
    }
    pub fn sidebar() -> Hsla {
        hex(if is_dark() { 0x0f0f11 } else { 0xeaeae7 })
    }
    pub fn panel() -> Hsla {
        hex(if is_dark() { 0x101012 } else { 0xeaeae7 })
    }
    pub fn card() -> Hsla {
        hex(if is_dark() { 0x1b1b1e } else { 0xfafaf8 })
    }
    pub fn well() -> Hsla {
        hex(if is_dark() { 0x0a0a0c } else { 0xe3e3df })
    }
    pub fn oled_bg() -> Hsla {
        hex(if is_dark() { 0x060607 } else { 0x0c0c0e })
    }
    pub fn oled_fg() -> Hsla {
        hex(0xf4f4f2)
    }
    pub fn oled_dim() -> Hsla {
        hex(0x8c8c87)
    }
    pub fn line() -> Hsla {
        hexa(if is_dark() { 0xffffff13 } else { 0x00000014 })
    }
    pub fn line_strong() -> Hsla {
        hexa(if is_dark() { 0xffffff22 } else { 0x00000022 })
    }
    pub fn text() -> Hsla {
        hex(if is_dark() { 0xf2f2f0 } else { 0x141413 })
    }
    pub fn muted() -> Hsla {
        hex(if is_dark() { 0x9a9a95 } else { 0x5f5f5b })
    }
    pub fn faint() -> Hsla {
        hex(if is_dark() { 0x686863 } else { 0x8c8c87 })
    }
    /// Edition-aware brand accent: TE Signal Orange (`Field`) or Alan Klein Blue (`Swiss`).
    pub fn klein() -> Hsla {
        match (style_edition(), is_dark()) {
            (StyleEdition::Field, false) => hex(0xf24e1e),
            (StyleEdition::Field, true) => hex(0xff5722),
            (StyleEdition::Swiss, false) => hex(0x002fa7),
            (StyleEdition::Swiss, true) => hex(0x4d7cfe),
        }
    }
    pub fn klein_wash() -> Hsla {
        match (style_edition(), is_dark()) {
            (StyleEdition::Field, false) => hexa(0xf24e1e14),
            (StyleEdition::Field, true) => hexa(0xff572220),
            (StyleEdition::Swiss, false) => hexa(0x002fa714),
            (StyleEdition::Swiss, true) => hexa(0x4d7cfe22),
        }
    }
    pub fn accent_border() -> Hsla {
        match (style_edition(), is_dark()) {
            (StyleEdition::Field, false) => hex(0xd84315),
            (StyleEdition::Field, true) => hex(0xd94314),
            (StyleEdition::Swiss, false) => hex(0x002482),
            (StyleEdition::Swiss, true) => hex(0x3664e8),
        }
    }
    pub fn select() -> Hsla {
        hexa(if is_dark() { 0xffffff10 } else { 0x0000000c })
    }
    pub fn hover() -> Hsla {
        hexa(if is_dark() { 0xffffff0a } else { 0x00000008 })
    }
    pub fn run() -> Hsla {
        hex(if is_dark() { 0x22c55e } else { 0x16a34a })
    }
    pub fn run_wash() -> Hsla {
        hexa(if is_dark() { 0x22c55e20 } else { 0x16a34a14 })
    }
    pub fn run_border() -> Hsla {
        hexa(if is_dark() { 0x22c55e44 } else { 0x16a34a3a })
    }
    pub fn wait() -> Hsla {
        hex(if is_dark() { 0xf59e0b } else { 0xd97706 })
    }
    pub fn warn_wash() -> Hsla {
        hexa(if is_dark() { 0xf59e0b20 } else { 0xd9770614 })
    }
    pub fn danger() -> Hsla {
        hex(if is_dark() { 0xef4444 } else { 0xdc2626 })
    }
    pub fn danger_wash() -> Hsla {
        hexa(if is_dark() { 0xef444420 } else { 0xdc262614 })
    }
    pub fn backdrop() -> Hsla {
        hexa(if is_dark() { 0x0000007a } else { 0x00000034 })
    }
    pub fn clear() -> Hsla {
        hexa(0x00000000)
    }
}

/// Primary key surface color (`Field`: Signal Orange focal key; `Swiss`: monochrome obsidian/ivory).
pub fn primary_bg() -> Hsla {
    match style_edition() {
        StyleEdition::Field => ink::klein(),
        StyleEdition::Swiss => hex(if is_dark() { 0xf2f2f0 } else { 0x141413 }),
    }
}

/// Primary key text/glyph foreground.
pub fn primary_fg() -> Hsla {
    match style_edition() {
        StyleEdition::Field => hex(0xffffff),
        StyleEdition::Swiss => hex(if is_dark() { 0x111112 } else { 0xffffff }),
    }
}

/// Primary key border hairline.
pub fn primary_border() -> Hsla {
    match style_edition() {
        StyleEdition::Field => ink::accent_border(),
        StyleEdition::Swiss => hex(if is_dark() { 0xffffff } else { 0x000000 }),
    }
}

/// Selection indicator bar (`Field`: monochrome so focal key owns Signal Orange; `Swiss`: Klein Blue jewel).
pub fn indicator_accent() -> Hsla {
    match style_edition() {
        StyleEdition::Field => ink::text(),
        StyleEdition::Swiss => ink::klein(),
    }
}

fn layer(x: f32, y: f32, blur: f32, spread: f32, color: u32, inset: bool) -> BoxShadow {
    BoxShadow {
        offset_x: Points(x),
        offset_y: Points(y),
        blur: Points(blur),
        spread: Points(spread),
        color: hexa(color).into(),
        inset,
    }
}

/// Whisper-subtle top CNC rim highlight + ambient contact shadow.
pub fn raised() -> [BoxShadow; 2] {
    if is_dark() {
        [
            layer(0.0, 1.0, 0.0, 0.0, 0xffffff0e, true),
            layer(0.0, 1.0, 2.0, 0.0, 0x00000038, false),
        ]
    } else {
        [
            layer(0.0, 1.0, 0.0, 0.0, 0xffffff90, true),
            layer(0.0, 1.0, 2.0, 0.0, 0x0000000e, false),
        ]
    }
}

/// Floating composer / focused surface: calm modern architectural elevation.
pub fn floating() -> [BoxShadow; 3] {
    if is_dark() {
        [
            layer(0.0, 1.0, 0.0, 0.0, 0xffffff0c, true),
            layer(0.0, 2.0, 6.0, -1.0, 0x00000040, false),
            layer(0.0, 10.0, 24.0, -8.0, 0x00000050, false),
        ]
    } else {
        [
            layer(0.0, 1.0, 0.0, 0.0, 0xffffffa8, true),
            layer(0.0, 2.0, 6.0, -1.0, 0x0000000c, false),
            layer(0.0, 10.0, 24.0, -8.0, 0x00000012, false),
        ]
    }
}

/// Centered modal / command palette chassis.
pub fn modal_chassis() -> [BoxShadow; 3] {
    if is_dark() {
        [
            layer(0.0, 1.0, 0.0, 0.0, 0xffffff10, true),
            layer(0.0, 6.0, 16.0, -2.0, 0x00000058, false),
            layer(0.0, 22.0, 48.0, -10.0, 0x0000006e, false),
        ]
    } else {
        [
            layer(0.0, 1.0, 0.0, 0.0, 0xffffffb8, true),
            layer(0.0, 6.0, 16.0, -2.0, 0x00000012, false),
            layer(0.0, 22.0, 48.0, -10.0, 0x0000001e, false),
        ]
    }
}

/// Crisp flat matte hardware key shadow (no plastic 3D skirt).
pub fn keycap() -> [BoxShadow; 2] {
    raised()
}

/// Flat matte primary key shadow.
pub fn primary_keycap() -> [BoxShadow; 2] {
    [
        layer(0.0, 1.0, 0.0, 0.0, 0xffffff2e, true),
        layer(0.0, 1.0, 2.0, 0.0, 0x00000024, false),
    ]
}

/// Ultra-subtle flush recess for inputs & segmented tracks (zero chalky bottom bevel).
pub fn sunken() -> [BoxShadow; 1] {
    if is_dark() {
        [layer(0.0, 1.0, 1.5, 0.0, 0x00000048, true)]
    } else {
        [layer(0.0, 1.0, 1.5, 0.0, 0x0000000e, true)]
    }
}

/// Active pill inside a `segmented_bar`.
pub fn segment_pill() -> [BoxShadow; 2] {
    if is_dark() {
        [
            layer(0.0, 1.0, 0.0, 0.0, 0xffffff0e, true),
            layer(0.0, 1.0, 2.0, 0.0, 0x00000036, false),
        ]
    } else {
        [
            layer(0.0, 1.0, 0.0, 0.0, 0xffffffa0, true),
            layer(0.0, 1.0, 2.0, 0.0, 0x00000010, false),
        ]
    }
}

pub fn column() -> View {
    view().flex().flex_col().gap(px(6.0))
}

pub fn row() -> View {
    view().flex().flex_row().items_center().gap(px(6.0))
}

pub fn body(value: impl IntoReactive<SharedString>) -> Text {
    text(value)
        .text_size(px(13.0))
        .line_height(px(18.5))
        .text_color(ink::text())
}

pub fn small(value: impl IntoReactive<SharedString>) -> Text {
    text(value)
        .text_size(px(11.5))
        .line_height(px(16.5))
        .text_color(ink::muted())
}

pub fn caption(value: impl IntoReactive<SharedString>) -> Text {
    text(value)
        .text_size(px(11.0))
        .line_height(px(15.5))
        .text_color(ink::faint())
}

pub fn mono(value: impl IntoReactive<SharedString>) -> Text {
    text(value)
        .font_family(MONO)
        .tabular_nums()
        .text_size(px(11.0))
        .line_height(px(16.0))
        .text_color(ink::text())
}

pub fn path(value: impl IntoReactive<SharedString>) -> Text {
    text(value)
        .font_family(MONO)
        .tabular_nums()
        .text_size(px(10.5))
        .line_height(px(15.0))
        .text_color(ink::faint())
}

pub fn section(value: &'static str) -> Text {
    let (fam, size, spacing) = match style_edition() {
        StyleEdition::Field => (Some(MONO), 9.5, 1.1),
        StyleEdition::Swiss => (None, 10.0, 0.85),
    };
    apply_font(text(value), fam)
        .text_size(px(size))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ink::faint())
        .uppercase()
        .letter_spacing(px(spacing))
}

/// Razor-thin 1px CNC horizontal parting hairline.
pub fn divider_h() -> View {
    view().w_full().h(px(1.0)).bg(ink::line())
}

/// Inset horizontal CNC parting hairline for rail groups.
pub fn divider_h_inset() -> View {
    view().w_full().px(px(8.0)).child(divider_h())
}

/// Single-pixel rule for flush unboxed lists.
pub fn hairline() -> View {
    view().w_full().h(px(1.0)).bg(ink::line())
}

/// Razor-thin 1px CNC vertical parting hairline between panes.
pub fn divider_v() -> View {
    view().h_full().w(px(1.0)).bg(ink::line())
}

/// Crisp machined card chassis (`8px` modern radius).
pub fn card() -> View {
    view()
        .flex()
        .flex_col()
        .rounded(px(8.0))
        .border_1()
        .border_color(ink::line())
        .bg(ink::card())
        .shadow(raised())
}

/// Flush sapphire-black OLED readout window (`TP-7` / `TX-6` / Leica shoulder screen)
/// with precision micro-LED and razor-clean tabular telemetry.
pub fn oled(led: impl Fn() -> Hsla + 'static, readout: impl IntoReactive<SharedString>) -> View {
    let led_color = std::rc::Rc::new(led);
    view()
        .h(px(22.0))
        .px(px(8.0))
        .rounded(px(5.0))
        .border_1()
        .border_color(ink::line_strong())
        .bg(ink::oled_bg())
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .child(
            view()
                .w(px(5.0))
                .h(px(5.0))
                .rounded(px(2.5))
                .bg(move || led_color()),
        )
        .child(
            text(readout)
                .font_family(MONO)
                .tabular_nums()
                .text_size(px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(ink::oled_fg()),
        )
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
    Xs,
    Sm,
    Md,
}

/// Standard-sized machined keycap button (`BtnSize::Sm`, 26px).
pub fn button(
    caption: impl IntoReactive<SharedString>,
    tone: Tone,
    action: impl Fn() + 'static,
) -> View {
    button_sized(caption, tone, BtnSize::Sm, action)
}

/// Visual-only flat matte anodized keycap scale (`Xs` 22px, `Sm` 26px, `Md` 32px)
/// without an `.on_press` handler.
pub fn button_sized_view(
    caption: impl IntoReactive<SharedString>,
    tone: Tone,
    size: BtnSize,
) -> View {
    let (fg, border) = match tone {
        Tone::Primary => (primary_fg(), primary_border()),
        Tone::Danger => (ink::danger(), ink::line_strong()),
        Tone::Plain => (ink::text(), ink::line_strong()),
        Tone::Quiet => (ink::muted(), ink::clear()),
    };
    let (height, pad_x, radius, font_px, weight) = match size {
        BtnSize::Xs => (22.0, 8.0, 4.0, 11.0, FontWeight::MEDIUM),
        BtnSize::Sm => (26.0, 11.0, 5.0, 11.5, FontWeight::MEDIUM),
        BtnSize::Md => (32.0, 14.0, 6.0, 12.5, FontWeight::SEMIBOLD),
    };
    let mut b = view()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .px(px(pad_x))
        .h(px(height))
        .rounded(px(radius))
        .border_1()
        .border_color(border)
        .cursor_pointer()
        .transition_transform()
        .duration(75.0)
        .ease_bezier(0.32, 0.72, 0.0, 1.0)
        .child(
            apply_font(text(caption), chrome_font())
                .tabular_nums()
                .text_size(px(font_px))
                .font_weight(weight)
                .text_color(fg),
        );
    match tone {
        Tone::Quiet => {
            b = b
                .bg(ink::clear())
                .hover(|s| s.bg(ink::hover()))
                .active(|s| s.translate_y(px(0.5)).opacity(0.84));
        }
        Tone::Primary => {
            b = b
                .bg(primary_bg())
                .shadow(primary_keycap())
                .hover(|s| s.opacity(0.92))
                .active(|s| s.translate_y(px(0.5)).opacity(0.96));
        }
        Tone::Plain | Tone::Danger => {
            b = b
                .bg(ink::card())
                .shadow(keycap())
                .hover(|s| s.opacity(0.92))
                .active(|s| s.translate_y(px(0.5)).bg(ink::well()));
        }
    }
    b
}

/// Flat matte anodized keycap scale (`Xs` 22px, `Sm` 26px, `Md` 32px):
/// Zero plastic gradients; clean solid machined tones + subtle press travel.
pub fn button_sized(
    caption: impl IntoReactive<SharedString>,
    tone: Tone,
    size: BtnSize,
    action: impl Fn() + 'static,
) -> View {
    let click = match tone {
        Tone::Primary => Click::Confirm,
        Tone::Danger | Tone::Plain => Click::Crisp,
        Tone::Quiet => Click::Soft,
    };
    button_sized_view(caption, tone, size).on_press(move || {
        play(click);
        action();
    })
}

/// Flush matte segmented track (`26px` height, `6px` corners).
pub fn segmented_bar() -> View {
    view()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .p(px(2.0))
        .h(px(26.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(ink::line())
        .bg(ink::well())
        .shadow(sunken())
}

/// Visual-only flat matte porcelain/graphite pill inside a `segmented_bar`
/// without an `.on_press` handler, suitable for `TabsParts::bind_trigger` / `SelectParts::bind_option`.
pub fn segment_view(
    label: impl IntoReactive<SharedString>,
    active: impl Fn() -> bool + 'static,
) -> View {
    let active_bg = std::rc::Rc::new(active);
    let active_text = active_bg.clone();
    view()
        .relative()
        .h(px(20.0))
        .px(px(9.0))
        .rounded(px(4.5))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.bg(ink::hover()))
        .child(when(
            move || active_bg(),
            move || {
                view()
                    .absolute()
                    .top(px(0.0))
                    .left(px(0.0))
                    .w_full()
                    .h_full()
                    .rounded(px(4.5))
                    .border_1()
                    .border_color(ink::line())
                    .bg(ink::card())
                    .shadow(segment_pill())
            },
        ))
        .child(
            apply_font(text(label), chrome_font())
                .relative()
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || {
                    if active_text() {
                        ink::text()
                    } else {
                        ink::muted()
                    }
                }),
        )
}

/// Flat matte porcelain/graphite pill inside a `segmented_bar`.
pub fn segment(
    label: impl IntoReactive<SharedString>,
    active: impl Fn() -> bool + 'static,
    action: impl Fn() + 'static,
) -> View {
    segment_view(label, active).on_press(move || {
        play(Click::Toggle);
        action();
    })
}

/// Compact machined rail / list row.
pub fn list_row_view(selected: impl Fn() -> bool + 'static) -> View {
    view()
        .flex()
        .flex_col()
        .gap(px(1.5))
        .px(px(8.0))
        .py(px(6.0))
        .rounded(px(5.0))
        .transition_colors()
        .duration(120.0)
        .ease_in_out()
        .bg(move || {
            if selected() {
                ink::select()
            } else {
                ink::clear()
            }
        })
        .cursor_pointer()
        .hover(|s| s.bg(ink::hover()))
        .active(|s| s.scale(0.99))
}

pub fn list_row(selected: impl Fn() -> bool + 'static, action: impl Fn() + 'static) -> View {
    list_row_view(selected).on_press(move || {
        play(Click::Toggle);
        action();
    })
}

/// Hardware LED color for status strings (Focal accent = active/alert, Green = ready, Dim = sleep).
pub fn status_led(state: &str) -> Hsla {
    match state {
        "working" | "running" | "needs you" => ink::klein(),
        "idle" | "active" | "ok" => ink::run(),
        "attaching" | "warning" => ink::wait(),
        "disconnected" | "paused_error" => ink::danger(),
        _ => ink::faint(),
    }
}

/// Hardware LED dot plus crisp sans/chrome label.
pub fn status(state: impl Fn() -> String + 'static) -> View {
    let dot_state = std::rc::Rc::new(state);
    let word_state = dot_state.clone();
    row()
        .gap(px(5.0))
        .child(
            view()
                .w(px(5.5))
                .h(px(5.5))
                .rounded(px(2.75))
                .bg(move || status_led(&dot_state())),
        )
        .child(
            apply_font(text(move || word_state()), chrome_font())
                .text_size(px(11.0))
                .text_color(ink::faint()),
        )
}

pub fn kbd(value: &'static str) -> View {
    view()
        .px(px(5.0))
        .h(px(17.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .border_1()
        .border_color(ink::line())
        .bg(ink::card())
        .child(
            text(value)
                .font_family(MONO)
                .tabular_nums()
                .text_size(px(9.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(ink::muted()),
        )
}

/// Focal accent count badge for inbox alerts & Needs You.
pub fn badge(value: impl IntoReactive<SharedString>) -> View {
    view().px(px(5.0)).rounded(px(4.0)).bg(ink::klein()).child(
        text(value)
            .font_family(MONO)
            .tabular_nums()
            .text_size(px(9.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hex(0xffffff)),
    )
}

/// Builds the NSH base token palette JSON matching the selected `ThemeMode` and `StyleEdition`.
pub fn theme_json(mode: ThemeMode, style: StyleEdition) -> String {
    let (primary, accent_bg, destructive) = match (mode, style) {
        (ThemeMode::Light, StyleEdition::Field) => ("#f24e1e", "#fdeae4", "#dc2626"),
        (ThemeMode::Dark, StyleEdition::Field) => ("#ff5722", "#361e16", "#ef4444"),
        (ThemeMode::Light, StyleEdition::Swiss) => ("#002fa7", "#e6ecfc", "#dc2626"),
        (ThemeMode::Dark, StyleEdition::Swiss) => ("#4d7cfe", "#1c2642", "#ef4444"),
    };
    let (bg, fg, card, secondary, border, input, muted_fg) = match mode {
        ThemeMode::Light => (
            "#f1f1ef", "#141413", "#fafaf8", "#eaeae7", "#d2d2ce", "#ccccca", "#5f5f5b",
        ),
        ThemeMode::Dark => (
            "#141416", "#f2f2f0", "#1b1b1e", "#0f0f11", "#28282c", "#2e2e33", "#9a9a95",
        ),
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
      "radius": "0.375rem"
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
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            for style in [StyleEdition::Field, StyleEdition::Swiss] {
                let json = theme_json(mode, style);
                let tokens = nsh_base::tokens_of(Some(&json));
                assert!(
                    tokens.is_ok(),
                    "theme json failed for {mode:?}/{style:?}: {tokens:?}"
                );
            }
        }
    }
}
