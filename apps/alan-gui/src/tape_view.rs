//! Turing Machine execution tape view (`<agent>/machine/tape`) with
//! indexed frames, kind filtering, payload inspection, and per-Checkpoint rollback.

use nsh_core::prelude::*;

use crate::canvas::reading;
use crate::components::{
    BtnSize, MONO, Tone, body, button_sized, caption, card, column, divider_h, hairline, ink, mono,
    path, row, section, segment, segmented_bar, small, sunken,
};
use crate::model::{TapeFrame, TapeKind, content_hash, turns_to_rollback_to_frame};
use crate::state::Store;
use crate::tactile;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Tools,
    Checkpoints,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RollbackPreview {
    frame_index: usize,
    turns: usize,
}

fn has_undoable_turn(frames: &[TapeFrame]) -> bool {
    frames.iter().any(|f| f.kind == TapeKind::Input)
}

fn checkpoint_rollback_turns(all_frames: &[TapeFrame], frame: &TapeFrame) -> Option<usize> {
    if frame.kind != TapeKind::Checkpoint {
        return None;
    }
    turns_to_rollback_to_frame(all_frames, frame.index).or(frame.rollback_turns)
}

fn turn_word(turns: usize) -> &'static str {
    if turns == 1 { "turn" } else { "turns" }
}

pub fn render(store: Store) -> View {
    let filter = signal(Filter::All);
    let expanded = signal::<Option<usize>>(None);
    let selected_checkpoint = signal::<Option<RollbackPreview>>(None);
    let confirm_undo_last = signal(false);

    let all_frames = move || {
        store
            .focused()
            .map(|i| i.snap.tape_frames)
            .unwrap_or_default()
    };

    let frames = move || {
        let all = all_frames();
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

    let can_undo = move || has_undoable_turn(&all_frames());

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
            move || can_undo() && !confirm_undo_last.get(),
            move || {
                button_sized("Rewind last turn", Tone::Plain, BtnSize::Sm, move || {
                    selected_checkpoint.set(None);
                    confirm_undo_last.set(true);
                })
            },
        ))
        .child(when(
            move || can_undo() && confirm_undo_last.get(),
            move || {
                row()
                    .gap(px(6.0))
                    .child(button_sized(
                        "Rewind -1 turn (context only)",
                        Tone::Danger,
                        BtnSize::Sm,
                        move || {
                            confirm_undo_last.set(false);
                            store.rollback_to_turns(1);
                        },
                    ))
                    .child(button_sized(
                        "Cancel",
                        Tone::Quiet,
                        BtnSize::Sm,
                        move || confirm_undo_last.set(false),
                    ))
            },
        ));

    let preview_banner = when(
        move || selected_checkpoint.get().is_some(),
        move || {
            let preview = selected_checkpoint.get();
            let frame_index = preview.map(|p| p.frame_index).unwrap_or(0);
            let turns = preview.map(|p| p.turns).unwrap_or(0);
            card()
                .p(px(12.0))
                .border_color(ink::accent_border())
                .bg(ink::klein_wash())
                .child(
                    row()
                        .gap(px(10.0))
                        .child(
                            column()
                                .flex_1()
                                .min_w(px(0.0))
                                .gap(px(2.0))
                                .child(
                                    body(format!(
                                        "Target: Checkpoint #{frame_index:03} · rolls back {turns} {}",
                                        turn_word(turns)
                                    ))
                                    .font_weight(FontWeight::SEMIBOLD),
                                )
                                .child(small(
                                    "Rewinds in-memory conversation context by removing later turns; workspace files are not reverted.",
                                )),
                        )
                        .child(button_sized(
                            format!("Rollback to Checkpoint #{frame_index}"),
                            Tone::Danger,
                            BtnSize::Sm,
                            move || {
                                selected_checkpoint.set(None);
                                store.rollback_to_frame(frame_index);
                            },
                        ))
                        .child(button_sized("Cancel", Tone::Quiet, BtnSize::Sm, move || {
                            selected_checkpoint.set(None);
                        })),
                )
        },
    );

    let scope_key = move || {
        store
            .focused()
            .map(|i| format!("{}|{}", i.key(), i.snap.agent))
            .unwrap_or_default()
    };

    let scoped_frames = move || {
        let prefix = scope_key();
        let all = all_frames();
        frames()
            .into_iter()
            .map(|f| {
                let cp_turns = checkpoint_rollback_turns(&all, &f);
                (prefix.clone(), cp_turns, f)
            })
            .collect::<Vec<_>>()
    };

    let body_col = column()
        .gap(px(10.0))
        .py(px(16.0))
        .child(controls)
        .child(path(move || {
            if let Some(i) = store.focused() {
                format!("{} · {}/machine/tape", i.label(), i.agent_path())
            } else if let Some(p) = store.focused_project() {
                format!("{} · /agent/root/machine/tape (idle)", p.display_name())
            } else {
                "/agent/root/machine/tape".into()
            }
        }))
        .child(preview_banner)
        .child(divider_h())
        .child(when(
            move || frames().is_empty(),
            move || {
                view().py(px(24.0)).child(small(move || {
                    if store.focused().is_none() {
                        "Host is idle — send a prompt in Chat to start recording Tape frames."
                    } else {
                        "No matching tape frames recorded yet."
                    }
                }))
            },
        ))
        .child(column().gap(px(0.0)).child(each(
            scoped_frames,
            |(prefix, cp_turns, f): &(String, Option<usize>, TapeFrame)| {
                (prefix.clone(), f.index, *cp_turns, content_hash(f))
            },
            move |item, idx| {
                let (_, cp_turns, frame) = item.get();
                column()
                    .gap(px(0.0))
                    .child(when(move || idx.get() > 0, hairline))
                    .child(frame_row(
                        store,
                        frame,
                        cp_turns,
                        expanded,
                        selected_checkpoint,
                        confirm_undo_last,
                    ))
            },
        )));

    view()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .child(scroll().flex_1().min_h(px(0.0)).child(reading(body_col)))
}

fn frame_row(
    store: Store,
    frame: TapeFrame,
    cp_turns: Option<usize>,
    expanded: Signal<Option<usize>>,
    selected_checkpoint: Signal<Option<RollbackPreview>>,
    confirm_undo_last: Signal<bool>,
) -> View {
    let idx = frame.index;
    let is_checkpoint = frame.kind == TapeKind::Checkpoint;
    let tag_color = match frame.kind {
        TapeKind::Input => ink::klein(),
        TapeKind::Output => ink::run(),
        TapeKind::Tool => ink::wait(),
        TapeKind::Checkpoint => ink::klein(),
        TapeKind::System => ink::muted(),
    };
    let is_selected_cp = move || {
        selected_checkpoint
            .get()
            .is_some_and(|p| p.frame_index == idx)
    };

    let mut head = row()
        .gap(px(8.0))
        .px(px(8.0))
        .py(px(7.0))
        .rounded(px(6.0))
        .bg(move || {
            if is_selected_cp() {
                ink::klein_wash()
            } else {
                ink::clear()
            }
        })
        .cursor_pointer()
        .hover(|s| s.bg(ink::hover()))
        .on_press(move || {
            tactile::play(tactile::Click::Toggle);
            expanded.update(|cur| {
                *cur = if *cur == Some(idx) { None } else { Some(idx) };
            });
            if is_checkpoint && let Some(turns) = cp_turns {
                confirm_undo_last.set(false);
                selected_checkpoint.update(|cur| {
                    *cur = if cur.is_some_and(|p| p.frame_index == idx) {
                        None
                    } else {
                        Some(RollbackPreview {
                            frame_index: idx,
                            turns,
                        })
                    };
                });
            }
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
        .child(view().flex_1());

    if is_checkpoint {
        if let Some(turns) = cp_turns {
            head = head
                .child(
                    text(format!("-{turns} {}", turn_word(turns)))
                        .font_family(MONO)
                        .tabular_nums()
                        .text_size(px(10.0))
                        .text_color(ink::klein()),
                )
                .child(button_sized(
                    "Rollback…",
                    Tone::Plain,
                    BtnSize::Xs,
                    move || {
                        confirm_undo_last.set(false);
                        expanded.set(Some(idx));
                        selected_checkpoint.set(Some(RollbackPreview {
                            frame_index: idx,
                            turns,
                        }));
                    },
                ));
        } else {
            head = head.child(
                text("current")
                    .font_family(MONO)
                    .text_size(px(10.0))
                    .text_color(ink::run()),
            );
        }
    }

    head = head.child(caption(move || {
        if expanded.get() == Some(idx) {
            "▾"
        } else {
            "▸"
        }
    }));

    let payload = frame.body;
    let checkpoint_id = frame.checkpoint_id;
    let detail = when(
        move || expanded.get() == Some(idx),
        move || {
            let mut box_view = column()
                .ml(px(44.0))
                .mb(px(10.0))
                .p(px(10.0))
                .gap(px(8.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(ink::line())
                .bg(ink::well())
                .shadow(sunken())
                .child(mono(payload.clone()));

            if is_checkpoint && let Some(turns) = cp_turns {
                let cp_meta = checkpoint_id
                    .as_deref()
                    .map(|id| format!("checkpoint {id} · "))
                    .unwrap_or_default();
                box_view = box_view.child(hairline()).child(
                    row()
                        .gap(px(8.0))
                        .child(caption(format!(
                            "{cp_meta}Rewinds {turns} {} of context to Checkpoint #{idx} (files unchanged)",
                            turn_word(turns)
                        )))
                        .child(view().flex_1())
                        .child(button_sized(
                            format!("Rollback to Checkpoint #{idx}"),
                            Tone::Danger,
                            BtnSize::Xs,
                            move || {
                                selected_checkpoint.set(None);
                                store.rollback_to_frame(idx);
                            },
                        )),
                );
            }

            tactile::reveal(box_view, 0.0, -4.0, None, tactile::EXPAND_MS, true)
        },
    );

    column().gap(px(0.0)).child(head).child(detail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::parse_tape_frames;

    #[test]
    fn computes_exact_checkpoint_rollback_targets() {
        let raw = br#"{"kind":"checkpoint","checkpoint_id":"cp-1","content":"initial"}
{"kind":"message","role":"user","content":"turn one"}
{"kind":"message","role":"assistant","content":"reply one"}
{"kind":"checkpoint","checkpoint_id":"cp-2","content":"after turn one"}
{"kind":"message","role":"user","content":"turn two"}
{"kind":"message","role":"assistant","content":"reply two"}
{"kind":"checkpoint","checkpoint_id":"cp-3","content":"latest"}
"#;
        let frames = parse_tape_frames(raw, 50);
        assert!(has_undoable_turn(&frames));
        assert_eq!(checkpoint_rollback_turns(&frames, &frames[0]), Some(2));
        assert_eq!(checkpoint_rollback_turns(&frames, &frames[3]), Some(1));
        assert_eq!(checkpoint_rollback_turns(&frames, &frames[6]), None);
        assert_eq!(checkpoint_rollback_turns(&frames, &frames[1]), None);
    }
}
