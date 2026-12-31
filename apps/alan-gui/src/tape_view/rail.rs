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

#[derive(Clone, Copy)]
pub(super) enum Mark {
    Action,
    Sent,
    Return,
    Tip,
    Stop,
    Open,
    Fork,
    Group,
}

pub(super) fn edge(mark: Mark, color: fn() -> Hsla) -> View {
    view().w(px(34.)).flex_shrink_0().child(
        canvas(move || {
            let base = Painter::new()
                .line_width(1.35)
                .stroke_color(ink::line_strong())
                .stroke_svg("M11 0V28")
                .line_width(1.65)
                .stroke_color(color());
            let from = "M11 14C11 20 25 18 25 28";
            let dot = "M11 10.5A3.5 3.5 0 1 1 11 17.5A3.5 3.5 0 1 1 11 10.5Z";
            match mark {
                Mark::Sent => base
                    .stroke_svg(from)
                    .fill_color(ink::window())
                    .fill_svg(dot)
                    .stroke_svg(dot),
                Mark::Return => base
                    .stroke_svg("M25 0C25 9 21 8 15 14 M16 9L15 14 20 14")
                    .fill_color(color())
                    .fill_svg(dot),
                Mark::Tip => base
                    .stroke_svg("M25 0V14")
                    .fill_color(color())
                    .fill_svg("M22 11H28V17H22Z"),
                Mark::Stop => base.stroke_svg("M25 0V9 M21 10L29 18 M29 10L21 18"),
                Mark::Open => base
                    .stroke_svg("M11 14Q17 14 23 14 M19 10L23 14 19 18")
                    .stroke_svg(dot),
                Mark::Group => base
                    .stroke_svg("M11 7Q11 12 18 12H24 M11 12Q11 18 18 18H24 M11 18Q11 24 18 24H24"),
                Mark::Fork => base
                    .stroke_svg("M11 14C17 14 25 17 25 28")
                    .fill_color(ink::window())
                    .fill_svg("M11 9L16 14 11 19 6 14Z")
                    .stroke_svg("M11 9L16 14 11 19 6 14Z"),
                Mark::Action => base.fill_color(color()).fill_svg("M9 12H13V16H9Z"),
            }
        })
        .w(px(33.))
        .h(px(H)),
    )
}

/// Match the point on the vertical Tape in headers and the point selector.
pub(crate) fn fork_mark() -> View {
    edge(Mark::Fork, violet)
}
