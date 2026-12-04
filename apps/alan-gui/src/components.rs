//! Shared, quiet visual vocabulary. State is always spelled out in text;
//! color only reinforces it.

use nsh_base::theme;
use nsh_core::prelude::*;

pub const MONO: &str = "ui-monospace";

pub fn column() -> View {
    view().flex().flex_col().gap(px(10.0))
}

pub fn row() -> View {
    view().flex().flex_row().items_center().gap(px(8.0))
}

pub fn label(value: impl IntoReactive<SharedString>) -> impl IntoElement {
    text(value).text_size(px(13.0))
}

pub fn muted(value: impl IntoReactive<SharedString>) -> impl IntoElement {
    text(value)
        .text_size(px(12.0))
        .text_color(move || theme().muted_foreground)
}

pub fn heading(value: impl IntoReactive<SharedString>) -> impl IntoElement {
    text(value).text_size(px(15.0))
}

pub fn section_title(value: &'static str) -> impl IntoElement {
    text(value.to_uppercase())
        .text_size(px(11.0))
        .text_color(move || theme().muted_foreground)
}

/// Namespace evidence path (never a host backing path).
pub fn source(value: impl IntoReactive<SharedString>) -> impl IntoElement {
    text(value)
        .text_size(px(11.0))
        .font_family(MONO)
        .text_color(move || theme().muted_foreground)
}

pub fn mono(value: impl IntoReactive<SharedString>) -> impl IntoElement {
    text(value).text_size(px(13.0)).font_family(MONO)
}

pub fn card() -> View {
    column()
        .gap(px(6.0))
        .p_3()
        .rounded(px(8.0))
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().card)
}

pub fn rule() -> View {
    view().h(px(1.0)).bg(move || theme().border)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Primary,
    Danger,
}

pub fn button(
    caption: impl IntoReactive<SharedString>,
    tone: Tone,
    action: impl Fn() + 'static,
) -> View {
    view()
        .px_3()
        .py(px(5.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(move || match tone {
            Tone::Danger => theme().destructive,
            _ => theme().border,
        })
        .bg(move || match tone {
            Tone::Primary => theme().primary,
            _ => theme().background,
        })
        .text_color(move || match tone {
            Tone::Primary => theme().primary_foreground,
            Tone::Danger => theme().destructive,
            Tone::Plain => theme().foreground,
        })
        .cursor_pointer()
        .on_press(action)
        .child(text(caption).text_size(px(12.0)))
}

/// Clickable list row used by the rail and palette.
pub fn list_row(selected: impl Fn() -> bool + 'static, action: impl Fn() + 'static) -> View {
    view()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .px_2()
        .py(px(6.0))
        .rounded(px(6.0))
        .bg(move || {
            if selected() {
                theme().accent
            } else {
                theme().sidebar
            }
        })
        .cursor_pointer()
        .on_press(action)
}

/// Text-first state marker: glyph + word, never color alone.
pub fn state_badge(state: impl Fn() -> String + 'static) -> impl IntoElement {
    text(move || {
        let s = state();
        let glyph = match s.as_str() {
            "needs you" => "◆",
            "working" => "●",
            "attaching" => "◌",
            "disconnected" => "×",
            _ => "○",
        };
        format!("{glyph} {s}")
    })
    .text_size(px(11.0))
    .font_family(MONO)
    .text_color(move || theme().muted_foreground)
}
