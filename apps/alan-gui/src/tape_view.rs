//! Turing Machine execution tape view (`<agent>/machine/tape`) with
//! indexed frames, kind filtering, payload inspection, and per-Checkpoint rollback.

use nsh_core::prelude::*;
use nsh_ui_sdk::nsh_ui_agent::{ActionOutcome, AgentItem, OffPageDescriptor};
use nsh_ui_sdk::{
    ButtonParts, ButtonPartsConfig, TabsParts, TabsPartsConfig, use_button_parts, use_part,
    use_revealed_scope_unit, use_tabs_parts,
};
use serde_json::Value;

use crate::agent_bridge::ids;
use crate::canvas::reading;
use crate::components::*;
use crate::model::{TapeFrame, TapeKind, content_hash, turns_to_rollback_to_frame};
use crate::state::{StageTab, Store, TapeFilter};
use crate::tactile;
mod detail;
mod flow;
pub(crate) use flow::{branch, fork_header};
mod handoffs;
mod navigation;
mod rail;
pub(crate) use rail::fork_mark;
mod receipts;
pub(crate) use navigation::{Navigation, Reading, action_link, linked_message};

/// Registers Turing Tape semantic controls (`STAGE_ROLLBACK` + revealed `STAGE_TAPE_FILTER`).
pub(crate) fn register_tape_controls(store: Store) {
    let _ = use_button_parts(
        ButtonPartsConfig::with_args(ids::STAGE_ROLLBACK, "Rollback Stage", move |_ctx, args| {
            let Some(Value::Object(obj)) = args.first() else {
                return ActionOutcome::Error(
                    "confirmed rollback requires `{ instance_key, agent, frame | turns }`".into(),
                );
            };
            let Some(instance_key) = obj
                .get("instance_key")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return ActionOutcome::Error("confirmed rollback requires `instance_key`".into());
            };
            let Some(agent) = obj
                .get("agent")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return ActionOutcome::Error("confirmed rollback requires `agent`".into());
            };
            let Some(revision) = obj.get("tape_revision").and_then(Value::as_str) else {
                return ActionOutcome::Error(
                    "confirmed rollback requires tape_revision from alan.session.focus".into(),
                );
            };
            if let Err(message) = untracked(|| store.confirm_tape(instance_key, agent, revision)) {
                return ActionOutcome::Error(message);
            }
            if obj.contains_key("frame") && obj.contains_key("turns") {
                return ActionOutcome::Error("expected only one rollback target".into());
            }
            let res = if let Some(frame_val) = obj.get("frame") {
                let Some(frame) = frame_val.as_u64() else {
                    return ActionOutcome::Error("invalid `frame` index".into());
                };
                untracked(|| store.rollback_instance_frame(instance_key, agent, frame as usize))
            } else if let Some(turns_val) = obj.get("turns") {
                let Some(turns) = turns_val.as_u64().filter(|t| *t >= 1) else {
                    return ActionOutcome::Error("confirmed rollback `turns` must be >= 1".into());
                };
                untracked(|| store.rollback_instance_turns(instance_key, agent, turns as usize))
            } else {
                return ActionOutcome::Error(
                    "confirmed rollback requires explicit `frame` or `turns`".into(),
                );
            };
            match res {
                Ok(()) => ActionOutcome::Ok,
                Err(msg) => ActionOutcome::Error(msg),
            }
        })
        .section("Stage")
        .confirm("Roll back the active Alan agent to an earlier checkpoint?")
        .on_ui_press(move || {
            store.rollback_to_turns(1);
            Ok(())
        }),
    );

    use_revealed_scope_unit(
        move || store.stage_tab.get() == StageTab::Tape,
        move || {
            let _ = use_tabs_parts(
                TabsPartsConfig::from_choice(
                    ids::STAGE_TAPE_FILTER,
                    "Tape Filter",
                    store.tape_filter,
                    move |next| {
                        store.tape_filter.set(next);
                        Ok(())
                    },
                )
                .section("Stage")
                .reveal_by(ids::STAGE_TAB, "tape"),
            );
        },
    );
}

pub(crate) fn tape_filter_off_page() -> OffPageDescriptor {
    OffPageDescriptor::new("tabs")
        .id(ids::STAGE_TAPE_FILTER)
        .label("Tape Filter")
        .section("Stage")
        .closed(true)
        .reveals(true)
        .items(vec![
            AgentItem::new("all", "All"),
            AgentItem::new("tools", "Tools"),
            AgentItem::new("checkpoints", "Checkpoints"),
        ])
        .actions(["setValue"])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RollbackPreview {
    frame_index: usize,
    turns: usize,
}

fn has_undoable_turn(frames: &[TapeFrame]) -> bool {
    frames
        .iter()
        .any(|f| f.kind == TapeKind::Input && f.rollback_turns.is_some())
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

fn tape_scope(i: &crate::state::Instance) -> String {
    format!("{}|{}|{}", i.key(), i.snap.agent, i.snap.tape_hash)
}

// A recovered Command is text for review. Only normal Composer submit creates an input.
fn edit_command(store: Store, scope: &str, index: usize) -> Result<(), &'static str> {
    let i = store
        .visible_agent()
        .filter(|i| store.stage_tab.get_untracked() == StageTab::Tape && tape_scope(i) == scope)
        .ok_or("Tape changed. Select the command again.")?;
    let frame = i
        .snap
        .tape_frames
        .iter()
        .find(|f| f.index == index && f.kind == TapeKind::Input && f.is_command)
        .ok_or("Command unavailable")?;
    if !store.draft.with_untracked(String::is_empty)
        || !store.mount_chips.with_untracked(Vec::is_empty)
    {
        return Err("Clear the current draft and mounts first.");
    }
    store.draft.set(format!("!{}", frame.body));
    store.stage_tab.set(StageTab::Conversation);
    store.toast.set(Some((
        format!(
            "Draft from {} · {} · Tape #{index}",
            i.candidate.short_id(),
            i.snap.agent
        ),
        true,
    )));
    Ok(())
}

pub(crate) fn history_button(store: Store) -> View {
    button_sized("Browse history ↗", Tone::Quiet, BtnSize::Xs, move || {
        if let Some(i) = store.visible_agent() {
            store.open_record(i.key(), &i.snap.agent, true);
        } else {
            store.toast.set(Some((
                "Select a live Agent to browse history.".into(),
                false,
            )));
        }
    })
}

// A side reader contributes evidence only. Route navigation through the
// desktop that owns the tiles, never through its currently focused Agent.
#[derive(Clone, Copy)]
struct Source {
    reader: Store,
    host: Store,
}

impl Source {
    fn current(self) -> Option<crate::state::Instance> {
        if self.reader.desktop.reading_tile.is_none() {
            return self.reader.visible_agent();
        }
        self.reader.focused().filter(|i| {
            i.link == crate::state::Link::Live
                && i.snap.child_issue.is_none()
                && crate::activity::fresh(i.snap.observed)
                && self.host.live_agent(i.key(), &i.snap.agent).is_some()
        })
    }
}

pub fn render(store: Store) -> View {
    render_in(store, store)
}

pub(crate) fn render_in(store: Store, host: Store) -> View {
    let source = Source {
        reader: store,
        host,
    };
    let readonly = store.desktop.reading_tile.is_some();
    let filter_parts = store
        .desktop
        .reading_tile
        .is_none()
        .then(|| use_part::<TabsParts>(ids::STAGE_TAPE_FILTER))
        .flatten();
    let rollback_parts = store
        .desktop
        .reading_tile
        .is_none()
        .then(|| use_part::<ButtonParts>(ids::STAGE_ROLLBACK))
        .flatten();
    let expanded = store.viewport_tape_frame;
    let selected_checkpoint = signal::<Option<RollbackPreview>>(None);
    struct CancelRollbackOnDispose(Store, std::sync::Arc<std::sync::atomic::AtomicU64>);
    impl Drop for CancelRollbackOnDispose {
        fn drop(&mut self) {
            let id = self.1.swap(0, std::sync::atomic::Ordering::SeqCst);
            if id != 0 {
                self.0.cancel_confirm_if(id);
            }
        }
    }
    let rollback_confirm_id = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let _rollback_guard = stored(CancelRollbackOnDispose(store, rollback_confirm_id.clone()));
    let current_scope = computed(move || {
        store
            .with_focused(|i| {
                (i.snap_current() && i.link == crate::state::Link::Live)
                    .then(|| (i.key().to_owned(), i.agent_path(), i.snap.tape_hash))
            })
            .flatten()
    });
    // Indexes and turn counts are only meaningful within one observed Tape.
    let previous = signal(None);
    {
        let id_scope = rollback_confirm_id.clone();
        effect(move || {
            let scope = current_scope.get();
            if previous.get_untracked() != scope {
                previous.set(scope);
                selected_checkpoint.set(None);
                let id = id_scope.swap(0, std::sync::atomic::Ordering::SeqCst);
                if id != 0 {
                    store.cancel_confirm_if(id);
                }
            }
        });
    }

    let all_frames = computed(move || {
        store
            .with_focused(|i| i.snap.tape_frames.clone())
            .unwrap_or_default()
    });

    let frames = computed(move || {
        let filter = store.tape_filter.get();
        all_frames.with(|all| match filter {
            TapeFilter::All => all.clone(),
            TapeFilter::Tools => all
                .iter()
                .filter(|f| f.kind == TapeKind::Tool)
                .cloned()
                .collect(),
            TapeFilter::Checkpoints => all
                .iter()
                .filter(|f| f.kind == TapeKind::Checkpoint)
                .cloned()
                .collect(),
        })
    });

    let can_undo = computed(move || all_frames.with(|all| has_undoable_turn(all)));

    let mut filter_bar = segmented_bar();
    for (label, id, filter) in [
        ("All", "all", TapeFilter::All),
        ("Tools", "tools", TapeFilter::Tools),
        ("Checkpoints", "checkpoints", TapeFilter::Checkpoints),
    ] {
        let selected = move || store.tape_filter.get() == filter;
        filter_bar = filter_bar.child(if let Some(p) = &filter_parts {
            p.bind_trigger(segment_view(label, selected), id, label)
        } else {
            segment(label, selected, move || store.tape_filter.set(filter))
        });
    }
    if let Some(p) = &filter_parts {
        filter_bar = p.bind_list(filter_bar);
    }

    let wide = signal(false);
    let work_open = signal(false);
    let mut controls = row().gap(px(10.)).flex_wrap();
    if !readonly {
        controls = controls.child(history_button(store));
    }
    controls = controls.child(filter_bar);
    if !readonly {
        controls = controls.child(handoffs::toggle(store, work_open));
    }
    let controls = controls.child(view().flex_1())
        .child(when(move || !readonly && can_undo.get(), {
            let id_undo = rollback_confirm_id.clone();
            move || {
                let rb = rollback_parts.clone();
                let id_undo = id_undo.clone();
                button_sized("Rewind last turn", Tone::Plain, BtnSize::Sm, move || {
                    selected_checkpoint.set(None);
                    let Some(expected) = untracked(move || current_scope.get()) else {
                        store.toast.set(Some((
                            "Waiting for a live Tape snapshot before rollback.".into(),
                            false,
                        )));
                        return;
                    };
                    let id_cb = id_undo.clone();
                    let rb = rb.clone();
                    let cid = store.request_confirm(
                        "Rewind last turn?",
                        "Rewinds in-memory conversation context by 1 turn; workspace files are not reverted.",
                        "Rewind -1 turn",
                        move || {
                            id_cb.store(0, std::sync::atomic::Ordering::SeqCst);
                            let (boot, agent, tape_hash) = &expected;
                            if let Err(reason) =
                                store.confirm_tape(boot, agent, &format!("{tape_hash:016x}"))
                            {
                                store.toast.set(Some((reason, false)));
                                return;
                            }
                            if let Some(parts) = &rb {
                                let _ = parts.press();
                            } else if let Err(reason) =
                                store.rollback_instance_turns(boot, agent, 1)
                            {
                                store.toast.set(Some((reason, false)));
                            }
                        },
                    );
                    id_undo.store(cid, std::sync::atomic::Ordering::SeqCst);
                })
            }
        }));

    let preview_banner = when(move || selected_checkpoint.get().is_some(), {
        let id_cp = rollback_confirm_id;
        move || {
            let id_cp = id_cp.clone();
            let preview = selected_checkpoint.get();
            let frame_index = preview.map(|p| p.frame_index).unwrap_or(0);
            let turns = preview.map(|p| p.turns).unwrap_or(0);
            let seen = untracked(move || current_scope.get());
            let affected = all_frames.with(|frames| detail::affected(frames, frame_index));
            card()
                    .p(px(12.0))
                    .border_color(ink::accent_border)
                    .bg(ink::accent_wash)
                    .child(
                        row()
                            .gap(px(12.0))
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
                                    .child(small(affected))
                                    .child(caption("Only conversation context changes. Files and external actions stay as they are.")),
                            )
                            .child(button_sized("Cancel", Tone::Quiet, BtnSize::Sm, move || {
                                selected_checkpoint.set(None);
                            }))
                            .child(button_sized(
                                format!("Rollback to #{frame_index}"),
                                Tone::Danger,
                                BtnSize::Sm,
                                move || {
                                    selected_checkpoint.set(None);
                                    let Some(expected) = seen.clone().filter(|s| Some(s)==untracked(move || current_scope.get()).as_ref()) else {
                                        store.toast.set(Some((
                                            "Tape changed. Review the checkpoint again."
                                                .into(),
                                            false,
                                        )));
                                        return;
                                    };
                                    let id_cb = id_cp.clone();
                                    let cid = store.request_confirm(
                                        format!("Rollback to Checkpoint #{frame_index:03}?"),
                                        format!(
                                            "Rewinds in-memory conversation context by {turns} {}; workspace files are not reverted.",
                                            turn_word(turns)
                                        ),
                                        format!("Rollback #{frame_index}"),
                                        move || {
                                            id_cb.store(0, std::sync::atomic::Ordering::SeqCst);
                                            let (boot, agent, tape_hash) = &expected;
                                            if let Err(reason) = store
                                                .confirm_tape(
                                                    boot,
                                                    agent,
                                                    &format!("{tape_hash:016x}"),
                                                )
                                                .and_then(|_| {
                                                    store.rollback_instance_frame(
                                                        boot,
                                                        agent,
                                                        frame_index,
                                                    )
                                                })
                                            {
                                                store.toast.set(Some((reason, false)));
                                            }
                                        },
                                    );
                                    id_cp.store(cid, std::sync::atomic::Ordering::SeqCst);
                                },
                            )),
                    )
        }
    });

    let scope_key = computed(move || store.with_focused(tape_scope).unwrap_or_default());

    let receipts = computed(move || {
        if store.tape_filter.get() == TapeFilter::Checkpoints {
            return Default::default();
        }
        store
            .with_focused(|i| {
                let (linked, other) =
                    frames.with(|vis| receipts::partition(vis, i.snap.actions.clone()));
                let quiet = !i.snap.tape_frames.is_empty()
                    && i.snap.action_count <= linked.len() + other.len()
                    && !other.is_empty()
                    && other.iter().all(|a| a.succeeded() && a.child_run.is_none())
                    && store.tape_filter.get() == TapeFilter::All;
                (i.snap.action_count, linked, flow::project(i, other), quiet)
            })
            .unwrap_or_default()
    });
    let scoped_frames = computed(move || {
        let prefix = scope_key.get();
        all_frames.with(|all| {
            frames.with(|vis| {
                vis.iter()
                    .map(|f| {
                        let cp_turns = checkpoint_rollback_turns(all, f);
                        let linked = receipts.with(|(_, rows, _, _)| {
                            rows.iter()
                                .filter(|r| r.input_number == f.input_number)
                                .cloned()
                                .collect::<Vec<_>>()
                        });
                        let links = store
                            .with_focused(|i| flow::project(i, linked))
                            .unwrap_or_default();
                        let mut frame = f.clone();
                        flow::summarize(&mut frame, &links);
                        (prefix.clone(), cp_turns, frame, links)
                    })
                    .collect::<Vec<_>>()
            })
        })
    });

    let selected = computed(move || {
        if !wide.get() {
            return vec![];
        }
        let index = expanded.get();
        frames.with(|rows| {
            rows.iter()
                .find(|f| Some(f.index) == index)
                .map(|f| (scope_key.get(), f.clone()))
                .into_iter()
                .collect::<Vec<_>>()
        })
    });
    let expanded_extras = signal(None);
    let extras = computed(move || expanded_extras.get() == Some(scope_key.get()));
    let body_col = column()
        .gap(px(6.0))
        .py(px(8.0))
        .child(
            row()
                .child(view().min_w(px(0.)).flex_1().child(path(move || {
                    if let Some(p) = store.with_focused(|i| {
                        format!("{} · {}/machine/tape", i.label(), i.agent_path())
                    }) {
                        let span = store
                            .with_focused(|i| {
                                let frames = &i.snap.tape_frames;
                                Some(format!(
                                    " · #{}–{}",
                                    frames.first()?.index,
                                    frames.last()?.index
                                ))
                            })
                            .flatten()
                            .unwrap_or_default();
                        format!("{p}{span}")
                    } else if let Some(p) = store.focused_project() {
                        format!("{} · /agent/root/machine/tape (idle)", p.display_name())
                    } else {
                        "/agent/root/machine/tape".into()
                    }
                })))
                .child(when(
                    move || receipts.with(|r| r.3),
                    move || {
                        button_sized(
                            move || {
                                let n = receipts.with(|r| r.2.len());
                                format!(
                                    "{} {n} unlinked {}",
                                    if extras.get() { "▾" } else { "▸" },
                                    if n == 1 { "action" } else { "actions" }
                                )
                            },
                            Tone::Quiet,
                            BtnSize::Xs,
                            move || {
                                expanded_extras.set(
                                    (!extras.get_untracked()).then(|| scope_key.get_untracked()),
                                )
                            },
                        )
                    },
                )),
        )
        .child(detail::recovery(store))
        .child(flow::lineage(store))
        .child(divider_h())
        .child(when(
            move || {
                frames.with(Vec::is_empty)
                    && receipts
                        .with(|(n, rows, other, _)| *n == 0 && rows.is_empty() && other.is_empty())
            },
            move || {
                view().py(px(24.0)).child(small(move || {
                    if !store.has_focused() {
                        "Host is idle — send a prompt in Chat to start recording Tape frames."
                    } else {
                        "No matching tape frames recorded yet."
                    }
                }))
            },
        ))
        .child(when(
            move || {
                receipts.with(|(n, rows, other, quiet)| {
                    (!quiet || extras.get()) && (*n > rows.len() || !other.is_empty())
                })
            },
            move || {
                column()
                    .gap(px(5.))
                    .child(section(move || {
                        receipts.with(|(total, linked, other, _)| {
                            let n = linked.len() + other.len();
                            if *total > n {
                                format!("Actions · showing {n} of {total}")
                            } else if store.tape_filter.get() == TapeFilter::Tools {
                                format!("Actions · {n}")
                            } else {
                                "Actions outside visible inputs".into()
                            }
                        })
                    }))
                    .child(each(
                        move || {
                            let steps = receipts.get().2;
                            (!steps.is_empty())
                                .then(|| {
                                    (
                                        scope_key.get(),
                                        steps,
                                        store.tape_filter.get() == TapeFilter::All,
                                    )
                                })
                                .into_iter()
                                .collect::<Vec<_>>()
                        },
                        content_hash,
                        move |item, _| {
                            let (scope, steps, compact) = item.get();
                            flow::render(source, &scope, steps, compact)
                        },
                    ))
                    .child(divider_h())
            },
        ))
        .child(column().gap(px(0.0)).child(each(
            move || scoped_frames.get(),
            content_hash,
            move |item, _| {
                let (scope, cp_turns, frame, linked) = item.get();
                let actions = flow::render(source, &scope, linked, true);
                column()
                    .gap(px(0.0))
                    .child(frame_row(
                        store,
                        scope,
                        frame,
                        cp_turns,
                        wide,
                        selected_checkpoint,
                    ))
                    .child(actions)
            },
        )));

    let tape_scroll = element_ref();
    let position = store.reading.offset;
    let jump_to_latest = when(
        move || position.get().is_some() && !frames.with(Vec::is_empty),
        move || {
            view()
                .absolute()
                .right(px(20.0))
                .bottom(px(12.0))
                .shadow(floating())
                .child(button_sized(
                    "Jump to latest ↓",
                    Tone::Plain,
                    BtnSize::Xs,
                    move || {
                        expanded.set(None);
                        selected_checkpoint.set(None);
                        position.set(None);
                        tape_scroll.scroll_to_end(true);
                    },
                ))
        },
    );

    view()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .on_layout(move |b: &Bounds<Points>| {
            let split = b.size.width.0 >= 980.;
            if wide.get_untracked() != split {
                wide.set(split);
            }
        })
        .child(reading(controls.py(px(6.))))
        .child(reading(preview_banner))
        .child(reading(handoffs::panel(store, work_open)))
        .child(
            row()
                .items_stretch()
                .flex_1()
                .min_h(px(0.))
                .child(
                    crate::canvas::reading_scroll(
                        tape_scroll,
                        position,
                        store.reading.jump.get_untracked().is_some(),
                        move || expanded.get_untracked().is_some(),
                    )
                    .flex_1()
                    .min_h(px(0.))
                    .min_w(px(0.))
                    .child(reading(body_col)),
                )
                .child(each(
                    move || selected.get(),
                    content_hash,
                    move |item, _| {
                        let (scope, frame) = item.get();
                        scroll().w(relative(0.42)).min_w(px(0.)).child(
                            view()
                                .p(px(12.))
                                .child(detail::render(store, scope, frame, true)),
                        )
                    },
                )),
        )
        .child(jump_to_latest)
}

fn frame_row(
    store: Store,
    scope: String,
    frame: TapeFrame,
    cp_turns: Option<usize>,
    wide: Signal<bool>,
    selected_checkpoint: Signal<Option<RollbackPreview>>,
) -> View {
    let expanded = store.viewport_tape_frame;
    let idx = frame.index;
    let is_checkpoint = frame.kind == TapeKind::Checkpoint;
    let is_selected_cp = move || {
        selected_checkpoint
            .get()
            .is_some_and(|p| p.frame_index == idx)
    };
    let is_selected_frame = move || expanded.get() == Some(idx);

    let input = frame.kind == TapeKind::Input;
    let mut head = row()
        .gap(px(0.))
        .h(px(rail::H))
        .pr(px(5.))
        .rounded(px(5.))
        .accessible(true)
        .role(AccessibilityRole::Button)
        .label(format!("{} · {} · {}", idx, frame.label, frame.summary))
        .tooltip(crate::desktop::hint({
            let label = frame.label.clone();
            move || label.clone()
        }))
        .bg(move || {
            if is_selected_frame() || is_selected_cp() {
                ink::accent_wash()
            } else {
                ink::clear()
            }
        })
        .cursor_pointer()
        .hover(|s| s.bg(ink::hover()))
        .on_press(move || {
            expanded.update(|cur| {
                *cur = if *cur == Some(idx) { None } else { Some(idx) };
            });
            if is_checkpoint
                && store.desktop.reading_tile.is_none()
                && let Some(turns) = cp_turns
            {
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
        .child(rail::index(format!("#{idx}")))
        .child(rail::frame(frame.kind, frame.is_command))
        .child(
            body(if frame.summary == "{" || frame.summary == "[" {
                frame.label.clone()
            } else {
                frame.summary.clone()
            })
            .text_color(if input { ink::text } else { ink::muted })
            .font_weight(if input {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .flex_1()
            .min_w(px(0.))
            .truncate(),
        );

    if is_checkpoint && store.desktop.reading_tile.is_none() {
        if let Some(turns) = cp_turns {
            head = head
                .child(
                    text(format!("-{turns} {}", turn_word(turns)))
                        .font_family(MONO)
                        .tabular_nums()
                        .text_size(px(ts::CAPTION))
                        .text_color(ink::accent),
                )
                .child(button_sized(
                    "Rollback…",
                    Tone::Plain,
                    BtnSize::Xs,
                    move || {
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
                    .text_size(px(ts::CAPTION))
                    .text_color(ink::run),
            );
        }
    }

    head = head.child(caption(move || {
        if expanded.get() == Some(idx) {
            "▾"
        } else {
            ""
        }
    }));

    let head = navigation::anchor(store, StageTab::Tape, idx, head);
    let detail = when(
        move || !wide.get() && expanded.get() == Some(idx),
        move || detail::render(store, scope.clone(), frame.clone(), false),
    );
    column().gap(px(0.)).child(head).child(detail)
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

    #[test]
    fn only_explicit_command_text_on_the_visible_tape_can_fill_an_empty_draft() {
        let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            crate::agent_bridge::install_agent_bridge(store);
            (render(store), store)
        });
        harness.with_agent(move |_| {
            let mut i =
                crate::agent_bridge::tests::mock_live_instance("boot-a", "/agent/7", "/agent/7");
            i.snap.tape_frames = parse_tape_frames(
                br#"{"kind":"message","role":"user","content":"!pwd"}
{"kind":"message","role":"user","input_intent":"command"}
{"kind":"message","role":"assistant","content":"pwd","input_intent":"command"}
{"kind":"message","role":"user","content":"!pwd","input_intent":"command"}"#,
                8,
            );
            let scope = tape_scope(&i);
            store.instances.set(vec![i]);
            store.open_agent("boot-a".into(), "/agent/7".into());
            store.stage_tab.set(StageTab::Tape);
            for n in 1..4 {
                assert!(edit_command(store, &scope, n).is_err());
            }
            assert!(edit_command(store, "boot-b|/agent/7|0", 4).is_err());
            assert!(edit_command(store, "boot-a|/agent/7|1", 4).is_err());
            store.draft.set("typing".into());
            assert!(edit_command(store, &scope, 4).is_err());
            assert_eq!(store.draft.get(), "typing");
            store.draft.set(String::new());
            store.add_mount_chip("/work".into(), false);
            assert!(edit_command(store, &scope, 4).is_err());
            store.mount_chips.set(Vec::new());
            edit_command(store, &scope, 4).unwrap();
            assert_eq!(store.stage_tab.get(), StageTab::Conversation);
            assert_eq!(store.draft.get(), "!!pwd");
            assert_eq!(
                crate::model::parse_submission_intent(&store.draft.get()).unwrap(),
                (alan_agent_protocol::InputIntent::Command, "!pwd".into())
            );
            assert!(store.toast.get().unwrap().0.contains("/agent/7 · Tape #4"));
        });
    }

    #[test]
    fn viewport_tape_frame_signal_controls_frame_expansion() {
        use nsh_ui_sdk::AgentCoreHarness;

        let (mut harness, store) = AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            crate::agent_bridge::install_agent_bridge(store);
            (render(store), store)
        });
        harness.with_agent(move |registry| {
            let mut instance =
                crate::agent_bridge::tests::mock_live_instance("boot", "/agent/7", "/agent/7");
            let mut frames = parse_tape_frames(
                br#"{"kind":"checkpoint","checkpoint_id":"cp-4","content":"ok"}"#,
                1,
            );
            frames[0].index = 4;
            instance.snap.tape_frames = frames;
            store.instances.set(vec![instance]);
            store.open_agent("boot".into(), "/agent/7".into());
            for value in [-1, 3] {
                let invalid = crate::control_ipc::apply_ap_viewport_hint(
                    registry,
                    ids::VIEWPORT_TAPE_FRAME,
                    serde_json::json!(value),
                );
                assert_eq!(invalid.result.unwrap()["ok"], false);
                assert_eq!(store.viewport_tape_frame.get_untracked(), None);
            }
            let res = crate::control_ipc::dispatch_viewport_ipc_request(
                registry,
                &nsh_ui_sdk::nsh_ui_agent::IpcRequest::new(
                    "tf-1",
                    "act",
                    serde_json::json!({
                        "steps": [{
                            "ref": ids::VIEWPORT_TAPE_FRAME,
                            "action": "setValue",
                            "args": [4]
                        }]
                    }),
                ),
            );
            assert!(res.ok);
            assert_eq!(store.viewport_tape_frame.get_untracked(), Some(4));
            assert_eq!(store.stage_tab.get_untracked(), StageTab::Tape);
            store.viewport_tape_frame.update(|cur| {
                *cur = if *cur == Some(4) { None } else { Some(4) };
            });
            assert_eq!(store.viewport_tape_frame.get_untracked(), None);
        });
    }
}
