//! Alan.app design system: a modern, quiet workbench with an old-Macintosh
//! material — warm paper with grain, crisp hairlines, a bright inner
//! highlight on raised surfaces and layered shadows. Klein blue (alanworks)
//! is the single accent. State is always spelled out; color only reinforces.

use nsh_core::prelude::*;

use crate::tactile::{Click, play};

pub const MONO: &str = "Go Mono";
pub const DISPLAY: &str = "League Gothic";

pub fn hex(rgb: u32) -> Hsla {
    nsh_core::prelude::rgb(rgb).into()
}

pub fn hexa(rgba: u32) -> Hsla {
    nsh_core::prelude::rgba(rgba).into()
}

pub mod ink {
    use super::{Hsla, hex, hexa};
    pub fn window() -> Hsla {
        hex(0xf5f3ec)
    }
    pub fn sidebar() -> Hsla {
        hex(0xeeebe1)
    }
    pub fn card() -> Hsla {
        hex(0xfffdf8)
    }
    pub fn well() -> Hsla {
        hex(0xf0ede4)
    }
    pub fn line() -> Hsla {
        hex(0xe2ddd0)
    }
    pub fn line_strong() -> Hsla {
        hex(0xcfc8b6)
    }
    pub fn text() -> Hsla {
        hex(0x1d1b16)
    }
    pub fn muted() -> Hsla {
        hex(0x6f6a5d)
    }
    pub fn faint() -> Hsla {
        hex(0x9c9686)
    }
    pub fn klein() -> Hsla {
        hex(0x002fa7)
    }
    pub fn klein_wash() -> Hsla {
        hex(0xe9edf8)
    }
    pub fn select() -> Hsla {
        hexa(0x1d1b160f)
    }
    pub fn hover() -> Hsla {
        hexa(0x1d1b1609)
    }
    pub fn run() -> Hsla {
        hex(0x2f7d4f)
    }
    pub fn wait() -> Hsla {
        hex(0xb26b00)
    }
    pub fn danger() -> Hsla {
        hex(0xa8321e)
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

/// Resting surface: inner top highlight, hairline lift, soft ambient.
pub fn raised() -> [BoxShadow; 3] {
    [
        layer(0.0, 1.0, 0.0, 0.0, 0xffffffd9, true),
        layer(0.0, 1.0, 1.0, 0.0, 0x2a20101a, false),
        layer(0.0, 6.0, 18.0, -4.0, 0x2a201014, false),
    ]
}

/// Floating surface (composer, palette): adds the crisp Macintosh drop.
pub fn floating() -> [BoxShadow; 4] {
    [
        layer(0.0, 1.0, 0.0, 0.0, 0xffffffe6, true),
        layer(0.0, 1.0, 0.0, 0.0, 0x2a20101f, false),
        layer(0.0, 2.0, 0.0, 0.0, 0x2a20100d, false),
        layer(0.0, 18.0, 40.0, -8.0, 0x2a201029, false),
    ]
}

/// Pressed-in well (inputs, code).
pub fn sunken() -> [BoxShadow; 1] {
    [layer(0.0, 1.0, 2.0, 0.0, 0x2a20101a, true)]
}

pub fn column() -> View {
    view().flex().flex_col().gap(px(8.0))
}

pub fn row() -> View {
    view().flex().flex_row().items_center().gap(px(8.0))
}

pub fn body(value: impl IntoReactive<SharedString>) -> Text {
    text(value).text_size(px(14.0)).text_color(ink::text())
}

pub fn small(value: impl IntoReactive<SharedString>) -> Text {
    text(value).text_size(px(12.0)).text_color(ink::muted())
}

pub fn caption(value: impl IntoReactive<SharedString>) -> Text {
    text(value).text_size(px(11.0)).text_color(ink::faint())
}

pub fn mono(value: impl IntoReactive<SharedString>) -> Text {
    text(value)
        .font_family(MONO)
        .text_size(px(12.0))
        .text_color(ink::text())
}

/// Namespace evidence (`/agent/8/requests/r0`), never a host path.
pub fn path(value: impl IntoReactive<SharedString>) -> Text {
    text(value)
        .font_family(MONO)
        .text_size(px(11.0))
        .text_color(ink::faint())
}

pub fn section(value: &'static str) -> Text {
    text(value)
        .text_size(px(11.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ink::faint())
        .uppercase()
        .letter_spacing(px(0.6))
}

/// Faint pinstripes: the one literal nod to the classic title bar.
pub fn pinstripes(rows: usize) -> View {
    let mut stripes = view()
        .flex()
        .flex_col()
        .flex_1()
        .gap(px(2.0))
        .justify_center();
    for _ in 0..rows {
        stripes = stripes.child(view().h(px(1.0)).bg(hexa(0x2a201016)));
    }
    stripes
}

pub fn card() -> View {
    view()
        .flex()
        .flex_col()
        .rounded(px(12.0))
        .border_1()
        .border_color(ink::line())
        .bg(ink::card())
        .shadow(raised())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Quiet,
    Plain,
    Primary,
    Danger,
}

/// Bevelled push button: highlight on top, hairline shadow below, 1px physical key travel.
pub fn button(
    caption: impl IntoReactive<SharedString>,
    tone: Tone,
    action: impl Fn() + 'static,
) -> View {
    let (bg, fg, border, click) = match tone {
        Tone::Primary => (ink::klein(), hex(0xffffff), hex(0x00238a), Click::Confirm),
        Tone::Danger => (ink::card(), ink::danger(), ink::line_strong(), Click::Crisp),
        Tone::Plain => (ink::card(), ink::text(), ink::line_strong(), Click::Crisp),
        Tone::Quiet => (ink::clear(), ink::muted(), ink::clear(), Click::Soft),
    };
    let mut b = view()
        .flex()
        .flex_row()
        .items_center()
        .px(px(12.0))
        .h(px(28.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(border)
        .bg(bg)
        .cursor_pointer()
        .transition_transform()
        .duration(100.0)
        .ease_bezier(0.32, 0.72, 0.0, 1.0)
        .on_press(move || {
            play(click);
            action();
        })
        .child(
            text(caption)
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg),
        );
    if tone == Tone::Quiet {
        b = b
            .hover(|s| s.bg(ink::hover()))
            .active(|s| s.translate_y(px(1.0)).opacity(0.82));
    } else {
        b = b
            .shadow([
                layer(0.0, 1.0, 0.0, 0.0, 0xffffff40, true),
                layer(0.0, 1.0, 1.0, 0.0, 0x2a20101f, false),
            ])
            .hover(|s| s.opacity(0.94))
            .active(|s| s.translate_y(px(1.0)).shadow(sunken()).opacity(0.98));
    }
    b
}

/// Sidebar / list row with a quiet selection plate and smooth color transition.
pub fn list_row(selected: impl Fn() -> bool + 'static, action: impl Fn() + 'static) -> View {
    view()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .px(px(10.0))
        .py(px(7.0))
        .rounded(px(8.0))
        .transition_colors()
        .duration(160.0)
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

/// Status dot plus word: never color alone.
pub fn status(state: impl Fn() -> String + 'static) -> View {
    let dot_state = std::rc::Rc::new(state);
    let word_state = dot_state.clone();
    row()
        .gap(px(5.0))
        .child(view().w(px(7.0)).h(px(7.0)).rounded(px(4.0)).bg(
            move || match dot_state().as_str() {
                "needs you" => ink::klein(),
                "working" => ink::run(),
                "attaching" => ink::wait(),
                "disconnected" => ink::danger(),
                _ => ink::line_strong(),
            },
        ))
        .child(caption(move || word_state()))
}

/// Keyboard hint chip (`⌘K`).
pub fn kbd(value: &'static str) -> View {
    view()
        .px(px(5.0))
        .py(px(1.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(ink::line())
        .bg(ink::card())
        .child(text(value).text_size(px(10.5)).text_color(ink::muted()))
}

/// Count badge for "Needs you".
pub fn badge(value: impl IntoReactive<SharedString>) -> View {
    view().px(px(6.0)).rounded(px(9.0)).bg(ink::klein()).child(
        text(value)
            .text_size(px(10.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hex(0xffffff)),
    )
}

/// Design tokens passed to `set_tokens` so `nsh_base` widgets (notably
/// `text_view`) match the warm archival paper and Klein blue palette in both
/// light and dark OS appearances.
pub const ALAN_THEME_JSON: &str = r##"{
  "cssVars": {
    "theme": {
      "font-mono": "'Go Mono', ui-monospace",
      "radius": "0.625rem"
    },
    "light": {
      "background": "#f5f3ec",
      "foreground": "#1d1b16",
      "card": "#fffdf8",
      "card-foreground": "#1d1b16",
      "popover": "#fffdf8",
      "popover-foreground": "#1d1b16",
      "primary": "#002fa7",
      "primary-foreground": "#ffffff",
      "secondary": "#f0ede4",
      "secondary-foreground": "#1d1b16",
      "muted": "#f0ede4",
      "muted-foreground": "#6f6a5d",
      "accent": "#e9edf8",
      "accent-foreground": "#002fa7",
      "destructive": "#a8321e",
      "border": "#e2ddd0",
      "input": "#cfc8b6",
      "ring": "#002fa7",
      "sidebar": "#eeebe1",
      "sidebar-foreground": "#1d1b16",
      "sidebar-primary": "#002fa7",
      "sidebar-primary-foreground": "#ffffff",
      "sidebar-accent": "#e9edf8",
      "sidebar-accent-foreground": "#002fa7",
      "sidebar-border": "#e2ddd0",
      "sidebar-ring": "#002fa7"
    }
  }
}"##;

#[cfg(test)]
mod tests {
    #[test]
    fn theme_json_parses_cleanly() {
        let tokens = nsh_base::tokens_of(Some(super::ALAN_THEME_JSON));
        assert!(tokens.is_ok(), "theme json failed: {tokens:?}");
    }
}
