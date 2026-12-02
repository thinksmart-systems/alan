use nsh_core::prelude::*;

use crate::components::{card, column, control, heading, label};
use crate::navigation::Section;
use crate::projection::{FIXTURE, Focus};

pub(crate) fn render(
    section: Signal<Section>,
    focus: Signal<Focus>,
    show_attach: Signal<bool>,
) -> View {
    column()
        .flex_1()
        .child(heading("Root + Workstreams"))
        .child(dynamic(move || {
            let current = section.get();
            let mut list = column().child(label(current.title()));
            for row in current.rows() {
                list = list.child(card(*row));
            }
            list
        }))
        .child(
            view()
                .flex()
                .flex_row()
                .gap(px(8.0))
                .child(control("Focus Root", move || focus.set(Focus::Root)))
                .child(control("Focus Docs cleanup", move || {
                    focus.set(Focus::Child)
                }))
                .child(control("alan attach…", move || {
                    show_attach.update(|open| *open = !*open);
                })),
        )
        .child(text(move || format!("Focus: {}", focus.get().path())))
        .child(dynamic(move || {
            if show_attach.get() {
                let target = focus.get().path();
                column()
                    .child(label("Preview only · no live runtime directory"))
                    .child(text(format!(
                        "alan attach --runtime-dir <live-runtime-dir> --agent {target}"
                    )))
            } else {
                column()
            }
        }))
        .child(card(FIXTURE.root_receipt))
        .child(dynamic(move || {
            card(match focus.get() {
                Focus::Root => FIXTURE.root_plan,
                Focus::Child => FIXTURE.child_plan,
            })
        }))
        .child(card(FIXTURE.evidence))
}
