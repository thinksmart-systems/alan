//! Fixed-width gutter. Record IDs and immutable work identities stay in the model.
use super::*;

pub(super) const H: f32 = 28.;
pub(super) fn violet() -> Hsla {
    hex(if is_dark() { 0xc2a4fa } else { 0x7043a8 })
}

pub(super) fn index(label: String) -> View {
    view()
        .w(px(62.))
        .flex_shrink_0()
        .items_end()
        .child(mono_small(label).text_color(ink::faint))
}

pub(super) fn frame(kind: TapeKind, command: bool) -> View {
    view().w(px(34.)).flex_shrink_0().child(
        canvas(move || {
            let (glyph, color) = match kind {
                TapeKind::Input if command => ("M7 10L11 14 7 18 M12 18H16", ink::accent()),
                TapeKind::Input => ("M5 9H17V17H11L7 20V17H5Z", ink::accent()),
                TapeKind::Output => ("M5 14H17 M8 10L5 14 8 18", ink::text()),
                TapeKind::Tool => (
                    "M6 11L3 14 6 17 M16 11L19 14 16 17 M13 9L9 19",
                    ink::muted(),
                ),
                TapeKind::Checkpoint => ("M11 9L16 14 11 19 6 14Z", ink::accent()),
                TapeKind::Rollback(_) => ("M5 13A6 6 0 1 1 7 19 M5 9V14H10", ink::wait()),
                TapeKind::System => ("M8 11H14V17H8Z", ink::muted()),
            };
            Painter::new()
                .stroke_color(ink::line_strong())
                .line_width(1.3)
                .stroke_svg("M11 0V8 M11 20V28")
                .line_width(1.55)
                .stroke_color(color)
                .stroke_svg(glyph)
        })
        .w(px(26.))
        .h(px(H)),
    )
}

pub(crate) fn fork_mark() -> View {
    view().w(px(34.)).flex_shrink_0().child(
        canvas(move || {
            Painter::new()
                .line_width(1.35)
                .stroke_color(ink::line_strong())
                .stroke_svg("M11 0V28")
                .line_width(1.65)
                .stroke_color(violet())
                .stroke_svg("M11 14C17 14 25 17 25 28")
                .fill_color(ink::window())
                .fill_svg("M11 9L16 14 11 19 6 14Z")
                .stroke_svg("M11 9L16 14 11 19 6 14Z")
        })
        .w(px(33.))
        .h(px(H)),
    )
}
