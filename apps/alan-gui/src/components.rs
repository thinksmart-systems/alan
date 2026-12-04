//! Design primitives: Teenage Engineering Field System (`TP-7` / `TX-6` / `OP-1`
//! Silver + `OP-XY` / `TP-7` Matte Black) machined geometry, micro-bevels,
//! flat keycaps, TE Signal Orange focal accents, and black OLED telemetry windows.

use std::sync::atomic::{AtomicBool, Ordering};

use nsh_core::prelude::*;

use crate::state::ThemeMode;
use crate::tactile::{Click, play};

pub const MONO: &str = "Go Mono";
pub const DISPLAY: &str = "League Gothic";

static DARK_MODE: AtomicBool = AtomicBool::new(false);

pub fn set_theme_mode(mode: ThemeMode) {
    DARK_MODE.store(mode == ThemeMode::Dark, Ordering::Relaxed);
}

pub fn is_dark() -> bool {
    DARK_MODE.load(Ordering::Relaxed)
}

pub fn hex(rgb: u32) -> Hsla {
    nsh_core::prelude::rgb(rgb).into()
}

pub fn hexa(rgba: u32) -> Hsla {
    nsh_core::prelude::rgba(rgba).into()
}

pub mod ink {
    use super::{Hsla, hex, hexa, is_dark};

    pub fn window() -> Hsla {
        hex(if is_dark() { 0x17181a } else { 0xefefef })
    }
    pub fn sidebar() -> Hsla {
        hex(if is_dark() { 0x111214 } else { 0xe2e3e5 })
    }
    pub fn panel() -> Hsla {
        hex(if is_dark() { 0x141517 } else { 0xe8e9eb })
    }
    pub fn card() -> Hsla {
        hex(if is_dark() { 0x222428 } else { 0xfbfbfb })
    }
    pub fn well() -> Hsla {
        hex(if is_dark() { 0x0c0d0f } else { 0xd8dadf })
    }
    pub fn oled_bg() -> Hsla {
        hex(if is_dark() { 0x070809 } else { 0x0d0e10 })
    }
    pub fn oled_fg() -> Hsla {
        hex(0xf4f5f6)
    }
    pub fn oled_dim() -> Hsla {
        hex(0x8e929b)
    }
    pub fn line() -> Hsla {
        hexa(if is_dark() { 0xffffff16 } else { 0x0000001c })
    }
    pub fn line_strong() -> Hsla {
        hexa(if is_dark() { 0xffffff2b } else { 0x00000034 })
    }
    pub fn text() -> Hsla {
        hex(if is_dark() { 0xeceef0 } else { 0x121315 })
    }
    pub fn muted() -> Hsla {
        hex(if is_dark() { 0x9a9fa8 } else { 0x55585f })
    }
    pub fn faint() -> Hsla {
        hex(if is_dark() { 0x6b707a } else { 0x7d818a })
    }
    /// TE Signal Orange primary focal accent.
    pub fn klein() -> Hsla {
        hex(if is_dark() { 0xff570a } else { 0xff4f00 })
    }
    pub fn klein_wash() -> Hsla {
        hexa(if is_dark() { 0xff570a24 } else { 0xff4f0016 })
    }
    pub fn accent_border() -> Hsla {
        hex(if is_dark() { 0xff7333 } else { 0xd63e00 })
    }
    pub fn select() -> Hsla {
        hexa(if is_dark() { 0xffffff14 } else { 0x00000014 })
    }
    pub fn hover() -> Hsla {
        hexa(if is_dark() { 0xffffff0c } else { 0x0000000b })
    }
    pub fn run() -> Hsla {
        hex(if is_dark() { 0x22c55e } else { 0x16a34a })
    }
    pub fn run_wash() -> Hsla {
        hexa(if is_dark() { 0x22c55e22 } else { 0x16a34a18 })
    }
    pub fn run_border() -> Hsla {
        hexa(if is_dark() { 0x22c55e44 } else { 0x16a34a44 })
    }
    pub fn wait() -> Hsla {
        hex(if is_dark() { 0xf59e0b } else { 0xd97706 })
    }
    pub fn warn_wash() -> Hsla {
        hexa(if is_dark() { 0xf59e0b22 } else { 0xd9770618 })
    }
    pub fn danger() -> Hsla {
        hex(if is_dark() { 0xef4444 } else { 0xdc2626 })
    }
    pub fn danger_wash() -> Hsla {
        hexa(if is_dark() { 0xef444424 } else { 0xdc262618 })
    }
    pub fn backdrop() -> Hsla {
        hexa(if is_dark() { 0x00000078 } else { 0x00000038 })
    }
    pub fn clear() -> Hsla {
        hexa(0x00000000)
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

/// Tight machined hardware contact shadow.
pub fn raised() -> [BoxShadow; 4] {
    if is_dark() {
        [
            layer(0.0, 1.0, 0.0, 0.0, 0xffffff14, true),
            layer(0.0, 0.0, 0.0, 0.0, 0x00000000, false),
            layer(0.0, 1.0, 2.0, 0.0, 0x00000048, false),
            layer(0.0, 3.0, 8.0, -2.0, 0x00000038, false),
        ]
    } else {
        [
            layer(0.0, 1.0, 0.0, 0.0, 0xffffffd8, true),
            layer(0.0, 0.0, 0.0, 0.0, 0x00000000, false),
            layer(0.0, 1.0, 1.5, 0.0, 0x00000018, false),
            layer(0.0, 2.5, 6.0, -1.5, 0x00000010, false),
        ]
    }
}

/// Floating composer / overlay housing: sharp chassis with tight drop edge.
pub fn floating() -> [BoxShadow; 4] {
    if is_dark() {
        [
            layer(0.0, 1.0, 0.0, 0.0, 0xffffff18, true),
            layer(0.0, 1.0, 0.0, 0.0, 0x00000068, false),
            layer(0.0, 4.0, 10.0, -2.0, 0x00000050, false),
            layer(0.0, 12.0, 26.0, -6.0, 0x0000005a, false),
        ]
    } else {
        [
            layer(0.0, 1.0, 0.0, 0.0, 0xfffffff2, true),
            layer(0.0, 1.0, 0.0, 0.0, 0x00000022, false),
            layer(0.0, 3.0, 8.0, -2.0, 0x00000016, false),
            layer(0.0, 10.0, 22.0, -6.0, 0x0000001c, false),
        ]
    }
}

/// Centered modal / command palette chassis.
pub fn modal_chassis() -> [BoxShadow; 4] {
    if is_dark() {
        [
            layer(0.0, 1.0, 0.0, 0.0, 0xffffff1a, true),
            layer(0.0, 1.0, 0.0, 0.0, 0x0000007a, false),
            layer(0.0, 6.0, 14.0, -2.0, 0x00000060, false),
            layer(0.0, 20.0, 44.0, -8.0, 0x00000070, false),
        ]
    } else {
        [
            layer(0.0, 1.0, 0.0, 0.0, 0xfffffff4, true),
            layer(0.0, 1.0, 0.0, 0.0, 0x00000028, false),
            layer(0.0, 6.0, 14.0, -2.0, 0x0000001c, false),
            layer(0.0, 20.0, 42.0, -8.0, 0x00000026, false),
        ]
    }
}

/// Signal Orange focal hardware keycap: tight top specular + bottom lip.
pub fn primary_keycap() -> [BoxShadow; 4] {
    [
        layer(0.0, 1.0, 0.0, 0.0, 0xffffff4a, true),
        layer(0.0, -1.0, 0.0, 0.0, 0x80200066, true),
        layer(0.0, 1.5, 0.0, 0.0, 0x80200055, false),
        layer(0.0, 2.0, 6.0, -1.5, 0xff4f0030, false),
    ]
}

/// Recessed machined slot for segmented tracks, inputs, and OLED windows.
pub fn sunken() -> [BoxShadow; 3] {
    if is_dark() {
        [
            layer(0.0, 1.0, 2.0, 0.0, 0x00000068, true),
            layer(0.0, 1.0, 0.0, 0.0, 0x00000040, true),
            layer(0.0, -1.0, 0.0, 0.0, 0xffffff12, true),
        ]
    } else {
        [
            layer(0.0, 1.0, 2.0, 0.0, 0x0000001e, true),
            layer(0.0, 1.0, 0.0, 0.0, 0x00000010, true),
            layer(0.0, -1.0, 0.0, 0.0, 0xffffffc8, true),
        ]
    }
}

/// Active keycap segment inside a `segmented_bar`.
pub fn segment_pill() -> [BoxShadow; 3] {
    if is_dark() {
        [
            layer(0.0, 1.0, 0.0, 0.0, 0xffffff1a, true),
            layer(0.0, 1.0, 1.0, 0.0, 0x00000055, false),
            layer(0.0, 1.0, 3.0, -1.0, 0x00000040, false),
        ]
    } else {
        [
            layer(0.0, 1.0, 0.0, 0.0, 0xfffffff0, true),
            layer(0.0, 1.0, 1.0, 0.0, 0x0000001c, false),
            layer(0.0, 1.0, 3.0, -1.0, 0x00000012, false),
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
    text(value).text_size(px(13.0)).text_color(ink::text())
}

pub fn small(value: impl IntoReactive<SharedString>) -> Text {
    text(value).text_size(px(11.5)).text_color(ink::muted())
}

pub fn caption(value: impl IntoReactive<SharedString>) -> Text {
    text(value).text_size(px(11.0)).text_color(ink::faint())
}

pub fn mono(value: impl IntoReactive<SharedString>) -> Text {
    text(value)
        .font_family(MONO)
        .text_size(px(11.5))
        .text_color(ink::text())
}

pub fn path(value: impl IntoReactive<SharedString>) -> Text {
    text(value)
        .font_family(MONO)
        .text_size(px(10.5))
        .text_color(ink::faint())
}

pub fn section(value: &'static str) -> Text {
    text(value)
        .font_family(MONO)
        .text_size(px(10.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ink::faint())
        .uppercase()
        .letter_spacing(px(1.0))
}

fn seam_dark() -> Hsla {
    hexa(if is_dark() { 0x00000078 } else { 0x00000020 })
}

fn seam_light() -> Hsla {
    hexa(if is_dark() { 0xffffff10 } else { 0xffffffb8 })
}

/// Machined 2px panel seam (crisp groove + highlight rim).
pub fn divider_h() -> View {
    view()
        .w_full()
        .h(px(2.0))
        .flex()
        .flex_col()
        .child(view().h(px(1.0)).w_full().bg(seam_dark()))
        .child(view().h(px(1.0)).w_full().bg(seam_light()))
}

/// Inset etched horizontal divider for rail groups.
pub fn divider_h_inset() -> View {
    view().w_full().px(px(8.0)).child(divider_h())
}

/// Single-pixel rule for flush unboxed lists.
pub fn hairline() -> View {
    view().w_full().h(px(1.0)).bg(ink::line())
}

/// Machined 2px vertical seam between panes.
pub fn divider_v() -> View {
    view()
        .h_full()
        .w(px(2.0))
        .flex()
        .flex_row()
        .child(view().w(px(1.0)).h_full().bg(seam_dark()))
        .child(view().w(px(1.0)).h_full().bg(seam_light()))
}

/// Short vertical engraved separator for compact toolbars.
pub fn divider_v_short(height: f32) -> View {
    view()
        .h(px(height))
        .w(px(2.0))
        .flex()
        .flex_row()
        .child(view().w(px(1.0)).h_full().bg(seam_dark()))
        .child(view().w(px(1.0)).h_full().bg(seam_light()))
}

/// Fine hardware ruler pinstripes on the unified topbar.
pub fn pinstripes(rows: usize) -> View {
    let dark_groove = hexa(if is_dark() { 0x00000060 } else { 0x00000018 });
    let light_rim = hexa(if is_dark() { 0xffffff0e } else { 0xffffff96 });
    let mut stripes = view()
        .flex()
        .flex_col()
        .flex_1()
        .gap(px(1.5))
        .justify_center();
    for _ in 0..rows {
        stripes = stripes.child(
            view()
                .flex()
                .flex_col()
                .child(view().h(px(1.0)).bg(dark_groove))
                .child(view().h(px(1.0)).bg(light_rim)),
        );
    }
    stripes
}

/// Crisp machined card chassis reserved for composer & focused overlays.
pub fn card() -> View {
    view()
        .flex()
        .flex_col()
        .rounded(px(4.0))
        .border_1()
        .border_color(ink::line_strong())
        .bg(ink::card())
        .shadow(raised())
}

/// Embedded black OLED readout module (`TP-7` / `TX-6` screen strip).
pub fn oled(led: impl Fn() -> Hsla + 'static, readout: impl IntoReactive<SharedString>) -> View {
    view()
        .h(px(22.0))
        .px(px(8.0))
        .rounded(px(3.0))
        .border_1()
        .border_color(ink::line_strong())
        .bg(ink::oled_bg())
        .shadow(sunken())
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .child(view().w(px(5.5)).h(px(5.5)).rounded(px(3.0)).bg(led))
        .child(
            text(readout)
                .font_family(MONO)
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

/// Teenage Engineering Field button scale (`Xs` 22px, `Sm` 26px, `Md` 32px):
/// `Plain` & `Danger` are flat `1px` crisp machined caps; `Primary` is Signal Orange.
pub fn button_sized(
    caption: impl IntoReactive<SharedString>,
    tone: Tone,
    size: BtnSize,
    action: impl Fn() + 'static,
) -> View {
    let (bg, fg, border, click) = match tone {
        Tone::Primary => (
            ink::klein(),
            hex(0xffffff),
            ink::accent_border(),
            Click::Confirm,
        ),
        Tone::Danger => (ink::card(), ink::danger(), ink::line_strong(), Click::Crisp),
        Tone::Plain => (ink::card(), ink::text(), ink::line_strong(), Click::Crisp),
        Tone::Quiet => (ink::clear(), ink::muted(), ink::clear(), Click::Soft),
    };
    let (height, pad_x, radius, font_px, weight) = match size {
        BtnSize::Xs => (22.0, 7.0, 2.5, 11.0, FontWeight::MEDIUM),
        BtnSize::Sm => (26.0, 10.0, 3.0, 11.5, FontWeight::MEDIUM),
        BtnSize::Md => (32.0, 14.0, 3.5, 12.5, FontWeight::SEMIBOLD),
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
        .bg(bg)
        .cursor_pointer()
        .transition_transform()
        .duration(80.0)
        .ease_bezier(0.32, 0.72, 0.0, 1.0)
        .on_press(move || {
            play(click);
            action();
        })
        .child(
            text(caption)
                .text_size(px(font_px))
                .font_weight(weight)
                .text_color(fg),
        );
    match tone {
        Tone::Quiet => {
            b = b
                .hover(|s| s.bg(ink::hover()))
                .active(|s| s.translate_y(px(1.0)).opacity(0.84));
        }
        Tone::Primary => {
            b = b
                .shadow(primary_keycap())
                .hover(|s| s.opacity(0.92))
                .active(|s| s.translate_y(px(1.0)).shadow(sunken()).opacity(0.98));
        }
        Tone::Plain | Tone::Danger => {
            b = b
                .hover(|s| s.bg(ink::select()).border_color(ink::line_strong()))
                .active(|s| s.translate_y(px(1.0)).bg(ink::well()));
        }
    }
    b
}

/// Recessed machined segmented track (26px height, crisp 3px corners).
pub fn segmented_bar() -> View {
    view()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .p(px(2.0))
        .h(px(26.0))
        .rounded(px(3.5))
        .border_1()
        .border_color(ink::line_strong())
        .bg(ink::well())
        .shadow(sunken())
}

/// Segment key inside a `segmented_bar`: bright keycap when active.
pub fn segment(
    label: impl IntoReactive<SharedString>,
    active: impl Fn() -> bool + 'static,
    action: impl Fn() + 'static,
) -> View {
    let active_bg = std::rc::Rc::new(active);
    let active_text = active_bg.clone();
    view()
        .relative()
        .h(px(20.0))
        .px(px(9.0))
        .rounded(px(2.5))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.bg(ink::hover()))
        .on_press(move || {
            play(Click::Toggle);
            action();
        })
        .child(when(
            move || active_bg(),
            || {
                view()
                    .absolute()
                    .top(px(0.0))
                    .left(px(0.0))
                    .w_full()
                    .h_full()
                    .rounded(px(2.5))
                    .border_1()
                    .border_color(ink::line_strong())
                    .bg(ink::card())
                    .shadow(segment_pill())
            },
        ))
        .child(
            text(label)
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

/// Compact machined rail / list row.
pub fn list_row(selected: impl Fn() -> bool + 'static, action: impl Fn() + 'static) -> View {
    view()
        .flex()
        .flex_col()
        .gap(px(1.5))
        .px(px(8.0))
        .py(px(5.0))
        .rounded(px(3.0))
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
        .on_press(move || {
            play(Click::Toggle);
            action();
        })
}

/// Hardware LED color for status strings (Signal Orange = active/alert, Green = ready, Dim = sleep).
pub fn status_led(state: &str) -> Hsla {
    match state {
        "working" | "running" | "needs you" => ink::klein(),
        "idle" | "active" | "ok" => ink::run(),
        "attaching" | "warning" => ink::wait(),
        "disconnected" | "paused_error" => ink::danger(),
        _ => ink::faint(),
    }
}

/// Hardware LED dot plus monospace label.
pub fn status(state: impl Fn() -> String + 'static) -> View {
    let dot_state = std::rc::Rc::new(state);
    let word_state = dot_state.clone();
    row()
        .gap(px(5.0))
        .child(
            view()
                .w(px(6.0))
                .h(px(6.0))
                .rounded(px(3.0))
                .bg(move || status_led(&dot_state())),
        )
        .child(caption(move || word_state()))
}

pub fn kbd(value: &'static str) -> View {
    view()
        .px(px(4.5))
        .h(px(17.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .rounded(px(2.5))
        .border_1()
        .border_color(ink::line_strong())
        .bg(ink::card())
        .child(
            text(value)
                .font_family(MONO)
                .text_size(px(9.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(ink::muted()),
        )
}

/// Signal Orange count badge for inbox alerts & Needs You.
pub fn badge(value: impl IntoReactive<SharedString>) -> View {
    view().px(px(5.0)).rounded(px(2.5)).bg(ink::klein()).child(
        text(value)
            .font_family(MONO)
            .text_size(px(9.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hex(0xffffff)),
    )
}

pub fn theme_json(mode: ThemeMode) -> &'static str {
    match mode {
        ThemeMode::Light => ALAN_THEME_LIGHT_JSON,
        ThemeMode::Dark => ALAN_THEME_DARK_JSON,
    }
}

const ALAN_THEME_LIGHT_JSON: &str = r##"{
  "cssVars": {
    "theme": {
      "font-mono": "'Go Mono', ui-monospace",
      "radius": "0.25rem"
    },
    "light": {
      "background": "#efefef",
      "foreground": "#121315",
      "card": "#fbfbfb",
      "card-foreground": "#121315",
      "popover": "#fbfbfb",
      "popover-foreground": "#121315",
      "primary": "#ff4f00",
      "primary-foreground": "#ffffff",
      "secondary": "#e2e3e5",
      "secondary-foreground": "#121315",
      "muted": "#e2e3e5",
      "muted-foreground": "#55585f",
      "accent": "#ffe8de",
      "accent-foreground": "#ff4f00",
      "destructive": "#dc2626",
      "border": "#c9ccd1",
      "input": "#c2c5cb",
      "ring": "#ff4f00",
      "sidebar": "#e2e3e5",
      "sidebar-foreground": "#121315",
      "sidebar-primary": "#ff4f00",
      "sidebar-primary-foreground": "#ffffff",
      "sidebar-accent": "#ffe8de",
      "sidebar-accent-foreground": "#ff4f00",
      "sidebar-border": "#c9ccd1",
      "sidebar-ring": "#ff4f00"
    },
    "dark": {
      "background": "#efefef",
      "foreground": "#121315",
      "card": "#fbfbfb",
      "card-foreground": "#121315",
      "popover": "#fbfbfb",
      "popover-foreground": "#121315",
      "primary": "#ff4f00",
      "primary-foreground": "#ffffff",
      "secondary": "#e2e3e5",
      "secondary-foreground": "#121315",
      "muted": "#e2e3e5",
      "muted-foreground": "#55585f",
      "accent": "#ffe8de",
      "accent-foreground": "#ff4f00",
      "destructive": "#dc2626",
      "border": "#c9ccd1",
      "input": "#c2c5cb",
      "ring": "#ff4f00",
      "sidebar": "#e2e3e5",
      "sidebar-foreground": "#121315",
      "sidebar-primary": "#ff4f00",
      "sidebar-primary-foreground": "#ffffff",
      "sidebar-accent": "#ffe8de",
      "sidebar-accent-foreground": "#ff4f00",
      "sidebar-border": "#c9ccd1",
      "sidebar-ring": "#ff4f00"
    }
  }
}"##;

const ALAN_THEME_DARK_JSON: &str = r##"{
  "cssVars": {
    "theme": {
      "font-mono": "'Go Mono', ui-monospace",
      "radius": "0.25rem"
    },
    "light": {
      "background": "#17181a",
      "foreground": "#eceef0",
      "card": "#222428",
      "card-foreground": "#eceef0",
      "popover": "#222428",
      "popover-foreground": "#eceef0",
      "primary": "#ff570a",
      "primary-foreground": "#ffffff",
      "secondary": "#111214",
      "secondary-foreground": "#eceef0",
      "muted": "#111214",
      "muted-foreground": "#9a9fa8",
      "accent": "#382118",
      "accent-foreground": "#ff570a",
      "destructive": "#ef4444",
      "border": "#2d3036",
      "input": "#363940",
      "ring": "#ff570a",
      "sidebar": "#111214",
      "sidebar-foreground": "#eceef0",
      "sidebar-primary": "#ff570a",
      "sidebar-primary-foreground": "#ffffff",
      "sidebar-accent": "#382118",
      "sidebar-accent-foreground": "#ff570a",
      "sidebar-border": "#2d3036",
      "sidebar-ring": "#ff570a"
    },
    "dark": {
      "background": "#17181a",
      "foreground": "#eceef0",
      "card": "#222428",
      "card-foreground": "#eceef0",
      "popover": "#222428",
      "popover-foreground": "#eceef0",
      "primary": "#ff570a",
      "primary-foreground": "#ffffff",
      "secondary": "#111214",
      "secondary-foreground": "#eceef0",
      "muted": "#111214",
      "muted-foreground": "#9a9fa8",
      "accent": "#382118",
      "accent-foreground": "#ff570a",
      "destructive": "#ef4444",
      "border": "#2d3036",
      "input": "#363940",
      "ring": "#ff570a",
      "sidebar": "#111214",
      "sidebar-foreground": "#eceef0",
      "sidebar-primary": "#ff570a",
      "sidebar-primary-foreground": "#ffffff",
      "sidebar-accent": "#382118",
      "sidebar-accent-foreground": "#ff570a",
      "sidebar-border": "#2d3036",
      "sidebar-ring": "#ff570a"
    }
  }
}"##;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_json_parses_cleanly() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let tokens = nsh_base::tokens_of(Some(theme_json(mode)));
            assert!(tokens.is_ok(), "theme json failed for {mode:?}: {tokens:?}");
        }
    }
}
