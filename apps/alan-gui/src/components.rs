use nsh_base::theme;
use nsh_core::prelude::*;

use crate::projection::Row;

pub(crate) fn column() -> View {
    view().flex().flex_col().gap(px(12.0))
}

pub(crate) fn label(value: &'static str) -> impl IntoElement {
    text(value).text_size(px(13.0))
}

pub(crate) fn heading(value: &'static str) -> impl IntoElement {
    text(value).text_size(px(19.0))
}

pub(crate) fn card(row: Row) -> View {
    column()
        .gap(px(5.0))
        .p_3()
        .rounded(px(8.0))
        .bg(move || theme().muted)
        .child(text(row.label).text_size(px(15.0)))
        .child(label(row.detail))
        .child(
            text(row.source)
                .text_size(px(11.0))
                .text_color(move || theme().muted_foreground),
        )
}

pub(crate) fn control(
    caption: impl IntoReactive<SharedString>,
    action: impl Fn() + 'static,
) -> View {
    view()
        .px_3()
        .py_2()
        .rounded(px(6.0))
        .bg(move || theme().muted)
        .cursor_pointer()
        .on_press(action)
        .child(text(caption).text_size(px(13.0)))
}
