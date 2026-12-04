//! Turing Machine execution tape view (`<agent>/machine/tape`) with
//! indexed frames, kind filtering, payload inspection, and rollback.

use nsh_core::prelude::*;

use crate::canvas::reading;
use crate::components::{
    MONO, Tone, body, button, caption, column, divider_h, hairline, ink, mono, path, row, section,
    segment, segmented_bar, small, sunken,
};
use crate::model::{TapeFrame, TapeKind};
use crate::state::Store;
use crate::tactile;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Tools,
    Checkpoints,
}

pub fn render(store: Store) -> View {
    let filter = signal(Filter::All);
    let expanded = signal::<Option<usize>>(None);
    let confirm_rollback = signal(false);

    let frames = move || {
        let all = store
            .focused()
            .map(|i| i.snap.tape_frames)
            .unwrap_or_default();
        match filter.get() {
            Filter::All => all,
            Filter::Tools => all
                .into_iter()
                .filter(|f| f.kind == TapeKind::Tool)
                .collect(),
            Filter::Checkpoints => all
                .into_iter()
                .filter(|f| f.kind == TapeKind::Checkpoint)
                .collect(),
        }
    };

    let controls = row()
        .gap(px(10.0))
        .child(section("Execution Tape"))
        .child(
            segmented_bar()
                .child(segment(
                    "All",
                    move || filter.get() == Filter::All,
                    move || filter.set(Filter::All),
                ))
                .child(segment(
                    "Tools",
                    move || filter.get() == Filter::Tools,
                    move || filter.set(Filter::Tools),
                ))
                .child(segment(
                    "Checkpoints",
                    move || filter.get() == Filter::Checkpoints,
                    move || filter.set(Filter::Checkpoints),
                )),
        )
        .child(view().flex_1())
        .child(when(
            move || !confirm_rollback.get(),
            move || {
                button("Rollback 1 turn", Tone::Plain, move || {
                    confirm_rollback.set(true)
                })
            },
        ))
        .child(when(
            move || confirm_rollback.get(),
            move || {
                row()
                    .gap(px(6.0))
                    .child(button("Confirm rollback", Tone::Danger, move || {
                        confirm_rollback.set(false);
                        store.rollback(1);
                    }))
                    .child(button("Cancel", Tone::Quiet, move || {
                        confirm_rollback.set(false)
                    }))
            },
        ));

    let scope_key = move || {
        store
            .focused()
            .map(|i| format!("{}|{}", i.key(), i.agent_path()))
            .unwrap_or_default()
    };

    let scoped_frames = move || {
        let prefix = scope_key();
        frames()
            .into_iter()
            .map(|f| {
                let row_key = format!(
                    "{prefix}|{}|{}|{}|{}|{}",
                    f.index,
                    f.kind.tag(),
                    f.label,
                    f.summary,
                    f.body.len()
                );
                (row_key, f)
            })
            .collect::<Vec<_>>()
    };

    let body = column()
        .gap(px(12.0))
        .py(px(22.0))
        .child(controls)
        .child(path(move || {
            store
                .focused()
                .map(|i| format!("{} · {}/machine/tape", i.label(), i.agent_path()))
                .unwrap_or_default()
        }))
        .child(divider_h())
        .child(when(
            move || frames().is_empty(),
            || {
                view()
                    .py(px(24.0))
                    .child(small("No matching tape frames recorded yet."))
            },
        ))
        .child(column().gap(px(0.0)).child(each(
            scoped_frames,
            |(row_key, _): &(String, TapeFrame)| row_key.clone(),
            move |item, idx| {
                let (_, frame) = item.get();
                column()
                    .gap(px(0.0))
                    .child(when(move || idx.get() > 0, hairline))
                    .child(frame_row(frame, expanded))
            },
        )));

    view()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .child(scroll().flex_1().min_h(px(0.0)).child(reading(body)))
}

fn frame_row(frame: TapeFrame, expanded: Signal<Option<usize>>) -> View {
    let idx = frame.index;
    let tag_color = match frame.kind {
        TapeKind::Input => ink::klein(),
        TapeKind::Output => ink::run(),
        TapeKind::Tool => ink::wait(),
        TapeKind::Checkpoint => ink::klein(),
        TapeKind::System => ink::muted(),
    };
    let head = row()
        .gap(px(10.0))
        .px(px(8.0))
        .py(px(10.0))
        .rounded(px(6.0))
        .cursor_pointer()
        .hover(|s| s.bg(ink::hover()))
        .on_press(move || {
            tactile::play(tactile::Click::Toggle);
            expanded.update(|cur| {
                *cur = if *cur == Some(idx) { None } else { Some(idx) };
            });
        })
        .child(
            text(format!("#{:03}", frame.index))
                .font_family(MONO)
                .text_size(px(11.0))
                .text_color(ink::muted()),
        )
        .child(
            view()
                .px(px(6.0))
                .py(px(1.0))
                .rounded(px(4.0))
                .bg(ink::well())
                .child(
                    text(frame.kind.tag())
                        .font_family(MONO)
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tag_color),
                ),
        )
        .child(
            body(frame.label)
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM),
        )
        .child(small(frame.summary))
        .child(view().flex_1())
        .child(caption(move || {
            if expanded.get() == Some(idx) {
                "▾"
            } else {
                "▸"
            }
        }));

    let payload = frame.body;
    let detail = when(
        move || expanded.get() == Some(idx),
        move || {
            let box_view = column()
                .ml(px(44.0))
                .mb(px(10.0))
                .p(px(10.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(ink::line())
                .bg(ink::well())
                .shadow(sunken())
                .child(mono(payload.clone()));
            tactile::reveal(box_view, 0.0, -4.0, None, tactile::EXPAND_MS, true)
        },
    );

    column().gap(px(0.0)).child(head).child(detail)
}
