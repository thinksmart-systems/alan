//! A read-only neighbor. Its source is independent of the keyboard target.
mod comparison;
use super::{Board, Id, Store, Target, scope::ScopeMatcher};
use crate::{client::Session, components::*, state::spawn_detached, worker::Intent};
use nsh_core::prelude::*;
use std::{sync::Arc, time::Duration};

mod ranges;
use ranges::Entry;
pub(crate) use ranges::{Page, Request, read};
pub(crate) type ResultPage = Result<Page, String>;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Inspection {
    source: Option<(Id, Target)>,
    left: f32,
    history: bool,
    fork: Option<(crate::work::Origin, String)>,
    requests: Vec<Request>,
    busy: bool,
    page: Option<Arc<ResultPage>>,
}

impl Board {
    fn inspect(&mut self, target: Target, left: f32) -> Id {
        let active = self.active;
        let source = active.and_then(|id| {
            self.tile(id)
                .filter(|t| !t.hidden)
                .map(|t| (id, t.target.clone()))
        });
        let id = self.open_from(active, target, false);
        self.active = active;
        if let Some(t) = self.tiles.iter_mut().find(|t| t.id == id) {
            let r = t.record.get_or_insert(Inspection {
                source: None,
                left,
                history: false,
                fork: None,
                requests: Vec::new(),
                busy: false,
                page: None,
            });
            if active != Some(id) && r.source != source {
                r.source = source;
                r.left = left;
            }
        }
        id
    }
}

impl Store {
    pub(crate) fn inspect_tape(&self, key: &str, agent: &str) {
        self.open_record(key, agent, false);
    }

    pub(crate) fn open_record(&self, key: &str, agent: &str, history: bool) {
        let Some(path) = self.live_agent(key, agent) else {
            self.toast
                .set(Some(("Agent no longer available".into(), false)));
            return;
        };
        let target = Target::Record(key.into(), path);
        let d = self.desktop;
        let scope = ScopeMatcher::for_store_untracked(*self);
        if !scope.matches(&target) {
            self.toast
                .set(Some(("Tape outside current namespace".into(), false)));
            return;
        }
        let x = d.scroll_x.get_untracked();
        let mut id = 0;
        let mut fetch = false;
        let fork = self.instances.with_untracked(|list| {
            list.iter()
                .find(|i| i.key() == key)
                .and_then(|i| crate::tape_view::branch(i, agent))
        });
        d.board.update(|b| {
            let left = b
                .active
                .map_or(0., |id| b.start_where(id, |t| scope.matches(&t.target)) - x);
            id = b.inspect(target, left);
            if let Some(r) = b
                .tiles
                .iter_mut()
                .find(|t| t.id == id)
                .and_then(|t| t.record.as_mut())
            {
                r.fork = fork;
                r.history = history;
                fetch = history && r.page.is_none();
            }
        });
        d.scroll_to(
            d.board
                .with_untracked(|b| b.reveal_where(id, x, |t| scope.matches(&t.target))),
        );
        if fetch {
            self.fetch_records(id, vec![Request::default()]);
        }
    }

    fn fetch_records(&self, id: Id, mut requests: Vec<Request>) {
        let d = self.desktop;
        let Some(request) = requests.last().cloned() else {
            return;
        };
        let Some(Target::Record(key, path)) = d.board.with_untracked(|b| {
            let t = b.tile(id)?;
            (!t.record.as_ref()?.busy).then(|| t.target.clone())
        }) else {
            return;
        };
        if self.live_agent(&key, &path).is_none() {
            self.toast
                .set(Some(("Source no longer available".into(), false)));
            return;
        }
        d.board.update(|b| {
            if let Some(r) = b
                .tiles
                .iter_mut()
                .find(|t| t.id == id)
                .and_then(|t| t.record.as_mut())
            {
                r.busy = true
            }
        });
        let (reply, rx) = tokio::sync::oneshot::channel();
        self.send(Intent::InspectTape {
            key,
            request,
            path,
            reply,
        });
        let toast = self.toast;
        spawn_detached(async move {
            let page = rx.await.unwrap_or_else(|_| Err("Host disconnected".into()));
            let error = page.as_ref().err().cloned();
            d.board.update(|b| {
                if let Some(r) = b
                    .tiles
                    .iter_mut()
                    .find(|t| t.id == id)
                    .and_then(|t| t.record.as_mut())
                {
                    r.busy = false;
                    if page.is_err() && r.page.is_some() {
                        return;
                    }
                    if let Ok(capture) = &page {
                        capture.remember(&mut requests);
                    }
                    r.requests = requests;
                    r.page = Some(Arc::new(page));
                }
            });
            if let Some(error) = error {
                toast.set(Some((error, false)));
            }
        });
    }

    fn leave_record(&self, id: Id) {
        let d = self.desktop;
        let scope = ScopeMatcher::for_store_untracked(*self);
        let back = d.board.with_untracked(|b| {
            let r = b.tile(id)?.record.as_ref()?;
            let (origin, target) = r.source.as_ref()?;
            let t = b.tile(*origin)?;
            (!t.hidden
                && t.target == *target
                && scope.matches(target)
                && (b.active == Some(id) || b.active == Some(*origin)))
            .then_some((*origin, r.left))
        });
        if let Some((origin, left)) = back {
            if d.active_id() == Some(id) {
                self.activate(origin);
            }
            self.dismiss(id, true);
            d.scroll_to(d.board.with_untracked(|b| {
                let x = b.start_where(origin, |t| scope.matches(&t.target)) - left;
                b.reveal_where(origin, x, |t| scope.matches(&t.target))
            }));
        } else {
            self.dismiss(id, true);
        }
    }
}

fn showing_history(d: super::Desktop, id: Id) -> bool {
    d.board.with(|b| {
        b.tile(id)
            .and_then(|t| t.record.as_ref())
            .is_some_and(|r| r.history)
    })
}

pub(super) fn controls(store: Store, id: Id) -> View {
    let d = store.desktop;
    let history = computed(move || showing_history(d, id));
    let switch = move |next| {
        let mut fetch = false;
        d.board.update(|b| {
            if let Some(r) = b
                .tiles
                .iter_mut()
                .find(|t| t.id == id)
                .and_then(|t| t.record.as_mut())
            {
                r.history = next;
                fetch = next && r.page.is_none();
            }
        });
        if fetch {
            store.fetch_records(id, vec![Request::default()]);
        }
    };
    row()
        .gap(px(6.))
        .tooltip(super::hint("Read-only Agent Tape"))
        .child(
            button_sized("← Return", Tone::Quiet, BtnSize::Xs, move || {
                store.leave_record(id)
            })
            .test_id("alan.tape.return"),
        )
        .child(
            segmented_bar()
                .child(segment(
                    "Timeline",
                    move || !history.get(),
                    move || switch(false),
                ))
                .child(segment(
                    "History",
                    move || history.get(),
                    move || switch(true),
                )),
        )
}

pub(super) fn render(store: Store, id: Id, boot: String, path: String) -> View {
    let d = store.desktop;
    let history = computed(move || showing_history(d, id));
    let target = Target::Agent(boot.clone(), path.clone());
    let mut reader = Store::new();
    reader.stage_tab.set(crate::state::StageTab::Tape);
    reader.desktop.reading_tile = Some(id);
    let snapshot = computed(move || d.frames.with(|m| m.get(&target)?.snap.clone()));
    let source = Target::Agent(boot.clone(), path.clone());
    effect(move || {
        // The feed owns liveness. The Tile owns its last successful reading.
        if let Some(snap) = snapshot.get().filter(|s| s.child_issue.is_none())
            && let Some(i) = super::presentation::observed(store, &source, Some(snap))
            && i.link == crate::state::Link::Live
        {
            reader.focus.set(Some(i.key().to_owned()));
            reader.instances.set(vec![i]);
        } else {
            reader.instances.update(|list| {
                if let Some(i) = list.first_mut() {
                    i.link = crate::state::Link::Attaching;
                }
            });
        }
    });
    let online = computed(move || store.live_agent(&boot, &path).is_some());
    column()
        .test_id("alan.tape.tile")
        .flex_1()
        .min_h(px(0.))
        .gap(px(0.))
        .child(when(
            move || {
                reader
                    .with_focused(|i| !online.get() || i.link != crate::state::Link::Live)
                    .unwrap_or(false)
            },
            move || {
                small(move || {
                    if online.get() {
                        "Updating · last observation"
                    } else {
                        "Source offline · last observation"
                    }
                })
                .px(px(10.))
            },
        ))
        .child(when(
            move || !history.get() && reader.has_focused(),
            move || crate::tape_view::render_in(reader, store),
        ))
        .child(when(
            move || !history.get() && !reader.has_focused(),
            move || {
                view().p(px(12.)).child(small(move || {
                    if online.get() {
                        "Waiting for this Agent’s Tape…"
                    } else {
                        "Agent unavailable. Previously loaded history is still readable."
                    }
                }))
            },
        ))
        .child(when(move || history.get(), move || retained(store, id)))
}

fn retained(store: Store, id: Id) -> View {
    let page = computed(move || {
        store
            .desktop
            .board
            .with(|b| b.tile(id)?.record.as_ref()?.page.clone())
    });
    let pinned = signal(None::<Entry>);
    let rows = each(
        move || page.get().into_iter().collect::<Vec<_>>(),
        |page| Arc::as_ptr(page) as usize,
        move |item, _| {
            let selected = signal(None::<usize>);
            let snapshot = item.get();
            let mut body = column().gap(px(6.)).p(px(10.));
            match snapshot.as_ref() {
                Err(reason) => return body.child(small(reason.clone()).text_color(ink::danger)),
                Ok(p) => {
                    let n = p.rows.len();
                    body = body.child(caption(format!("{n} · {}", p.scope)));
                    if let Some(warning) = &p.incomplete {
                        body = body.child(
                            small(format!("Incomplete results · {warning}")).text_color(ink::wait),
                        );
                    } else if n == 0 {
                        return body.child(small("No matching records."));
                    }
                    for (idx, f) in p.rows.iter().enumerate() {
                        let snapshot = snapshot.clone();
                        let active = move || selected.get() == Some(idx);
                        body = body
                            .child(
                                row()
                                    .gap(px(6.))
                                    .py(px(6.))
                                    .px(px(5.))
                                    .rounded(px(5.))
                                    .bg(move || {
                                        if active() {
                                            ink::accent_wash()
                                        } else {
                                            ink::clear()
                                        }
                                    })
                                    .hover(|s| s.bg(ink::hover()))
                                    .cursor_pointer()
                                    .on_press(move || selected.set((!active()).then_some(idx)))
                                    .child(caption(f.label.clone()).w(px(68.)))
                                    .child(
                                        small(f.summary.clone()).flex_1().min_w(px(0.)).truncate(),
                                    )
                                    .child(caption(move || if active() { "▾" } else { "▸" })),
                            )
                            .child(when(active, move || {
                                let Ok(page) = snapshot.as_ref() else {
                                    return view();
                                };
                                column()
                                    .gap(px(6.))
                                    .p(px(10.))
                                    .bg(ink::well)
                                    .child(caption(format!(
                                        "{} · {} newer here",
                                        page.rows[idx].location, idx
                                    )))
                                    .child(comparison::actions(
                                        store, id, page, idx, pinned, selected,
                                    ))
                            }));
                    }
                }
            }
            column()
                .flex_1()
                .min_h(px(0.))
                .child(scroll().flex_1().min_h(px(0.)).child(body))
        },
    );
    column()
        .gap(px(0.))
        .flex_1()
        .min_h(px(0.))
        .child(each(
            move || {
                store
                    .desktop
                    .board
                    .with(|b| b.tile(id)?.record.as_ref()?.fork.clone())
                    .into_iter()
                    .collect::<Vec<_>>()
            },
            crate::model::content_hash,
            move |item, _| {
                let (origin, title) = item.get();
                crate::tape_view::fork_header(origin, title)
            },
        ))
        .child(navigation(store, id, pinned))
        .child(divider_h())
        .child(when(
            move || {
                store.desktop.board.with(|b| {
                    b.tile(id)
                        .and_then(|t| t.record.as_ref())
                        .is_some_and(|r| r.busy)
                })
            },
            || small("Reading Tape…"),
        ))
        .child(rows)
}

fn navigation(store: Store, id: Id, pinned: Signal<Option<Entry>>) -> View {
    let cursor = computed(move || {
        store
            .desktop
            .board
            .with(|b| {
                let r = b.tile(id)?.record.as_ref()?;
                let next = r.page.as_deref().and_then(|p| p.as_ref().ok()?.older);
                Some((r.requests.clone(), next))
            })
            .unwrap_or_default()
    });
    let query = signal(
        cursor
            .get_untracked()
            .0
            .last()
            .map_or_else(String::new, |r| r.query.clone()),
    );
    let start = move |actions| {
        store.fetch_records(
            id,
            vec![Request {
                query: query.get_untracked(),
                actions,
                through: None,
            }],
        )
    };
    let actions = move || cursor.with(|(history, _)| history.last().is_some_and(|r| r.actions));
    let bar = row()
        .gap(px(5.))
        .child(
            view().min_w(px(0.)).flex_1().child(
                nsh_core::element::input()
                    .placeholder("Find retained text")
                    .value(move || query.get())
                    .on_change(move |s: &str| query.set(s.to_owned())),
            ),
        )
        .child(button_sized("Find", Tone::Plain, BtnSize::Xs, move || {
            start(actions())
        }))
        .child(button_sized(
            "Latest",
            Tone::Quiet,
            BtnSize::Xs,
            move || {
                query.set(String::new());
                start(actions())
            },
        ));
    let pages = row()
        .gap(px(6.))
        .child(
            segmented_bar()
                .child(segment("Tape", move || !actions(), move || start(false)))
                .child(segment("Actions", actions, move || start(true))),
        )
        .child(view().flex_1())
        .child(when(
            move || cursor.with(|(stack, _)| stack.len() > 1),
            move || {
                button_sized("Newer", Tone::Quiet, BtnSize::Xs, move || {
                    let mut stack = cursor.get_untracked().0;
                    stack.pop();
                    store.fetch_records(id, stack);
                })
            },
        ))
        .child(when(
            move || cursor.with(|(_, older)| older.is_some()),
            move || {
                button_sized("Older", Tone::Plain, BtnSize::Xs, move || {
                    let (mut stack, through) = cursor.get_untracked();
                    if let Some(last) = stack.last() {
                        stack.push(Request {
                            through,
                            ..last.clone()
                        });
                        store.fetch_records(id, stack);
                    }
                })
            },
        ));
    column()
        .px(px(10.))
        .pb(px(6.))
        .gap(px(6.))
        .child(bar)
        .child(pages)
        .child(when(
            move || pinned.with(Option::is_some),
            move || {
                small(move || {
                    pinned.with(|p| {
                        p.as_ref().map_or_else(String::new, |p| {
                            format!("A · {} · {}", p.location, p.summary)
                        })
                    })
                })
                .truncate()
            },
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_last_reading_survives_disconnect_until_the_source_returns() {
        use crate::desktop::product_gate::panel_text;
        use crate::state::Link;
        let (mut h, (store, panel)) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            let mut i = crate::agent_bridge::tests::mock_live_instance("A", "/agent/8", "/agent/8");
            i.snap.processes.push(crate::model::ProcessNode {
                pid: 9,
                parent_pid: Some(8),
                agent_path: "/agent/9".into(),
                status: "running".into(),
                title: "Review".into(),
            });
            store.instances.set(vec![i]);
            let mut id = 0;
            store
                .desktop
                .board
                .update(|b| id = b.inspect(Target::Record("A".into(), "/agent/9".into()), 0.));
            crate::desktop::feeds::install(store);
            let panel = element_ref();
            (
                render(store, id, "A".into(), "/agent/9".into()).element_ref(&panel),
                (store, panel),
            )
        });
        let observe = move |text: &str| {
            let mut snap = crate::client::Snapshot {
                agent: "/agent/9".into(),
                ..Default::default()
            };
            snap.tape_frames = crate::model::parse_tape_frames(
                format!(r#"{{"kind":"message","role":"user","content":"{text}"}}"#).as_bytes(),
                20,
            );
            store.record_frame("A", None, &snap);
        };
        h.with_agent(move |_| observe("before disconnect"));
        assert!(panel_text(&mut h, panel).contains("before disconnect"));
        h.with_agent(move |_| {
            store
                .instances
                .update(|list| list[0].link = Link::Lost("offline".into()));
        });
        h.with_agent(move |_| assert!(store.desktop.frames.with(|m| m.is_empty())));
        let offline = panel_text(&mut h, panel);
        assert!(
            offline.contains("before disconnect") && offline.contains("Source offline"),
            "{offline}"
        );
        h.with_agent(move |_| store.instances.update(|list| list[0].link = Link::Live));
        let waiting = panel_text(&mut h, panel);
        assert!(
            waiting.contains("before disconnect") && waiting.contains("Updating"),
            "{waiting}"
        );
        h.with_agent(move |_| observe("after reconnect"));
        let restored = panel_text(&mut h, panel);
        assert!(
            restored.contains("after reconnect") && !restored.contains("last observation"),
            "{restored}"
        );
    }

    #[test]
    fn inspect_two_frozen_records_and_return_to_unsent_root() {
        use crate::desktop::product_gate::find_press;
        let (mut h, (store, id, mut intents)) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            let i = crate::agent_bridge::tests::mock_live_instance("A", "/agent/8", "/agent/8");
            store.instances.set(vec![i]);
            store.open_agent("A".into(), "/agent/8".into());
            store.draft.set("run 20 more".into());
            let mut id = 0;
            store.desktop.board.update(|b| {
                id = b.inspect(Target::Record("A".into(), "/agent/9".into()), 0.);
                let r = b
                    .tiles
                    .iter_mut()
                    .find(|t| t.id == id)
                    .unwrap()
                    .record
                    .as_mut()
                    .unwrap();
                r.history = true;
                let rows = ["184 MB", "320 MB"]
                    .into_iter()
                    .enumerate()
                    .map(|(index, label)| Entry {
                        label: "Output".into(),
                        summary: label.into(),
                        body: label.into(),
                        location: format!("byte {}", 100 - index * 20),
                    })
                    .collect();
                r.page = Some(Arc::new(Ok(Page {
                    through: 100,
                    incomplete: None,
                    rows,
                    scope: "Tape".into(),
                    older: None,
                })));
            });
            let show = signal(false);
            on_host_event("inspect", move |_| show.set(true));
            let panel = when(
                move || show.get(),
                move || render(store, id, "A".into(), "/agent/9".into()),
            );
            (
                view().w(px(520.)).h(px(720.)).child(panel),
                (store, id, store.record_intents()),
            )
        });
        h.core_mut().host_event("inspect", &serde_json::Value::Null);
        // Both controls mount once in the same page, before pinning changes its details.
        let frame = h.core_mut().commit().unwrap();
        let first = crate::desktop::product_gate::press_in(&mut h, &frame.items, "320 MB", 0);
        let second = crate::desktop::product_gate::press_in(&mut h, &frame.items, "184 MB", 0);
        first(&mut h);
        let pin = find_press(&mut h, "Pin as A", 0);
        pin(&mut h);
        h.core_mut().commit();
        second(&mut h);
        for label in ["Review comparison", "Attach to draft"] {
            let press = find_press(&mut h, label, 0);
            press(&mut h);
        }
        h.with_agent(move |_| {
            store.leave_record(id);
            assert_eq!(store.visible_agent().unwrap().snap.agent, "/agent/8");
            assert_eq!(store.draft.get(), "run 20 more");
            let scope = crate::canvas::live_scope_key(store);
            store.composer_chips.with(|c| {
                let refs = c.references(&scope);
                assert_eq!(refs.len(), 1);
                let data = &refs[0].reference;
                assert!(
                    data.contains("/agent/9") && data.contains("320 MB") && data.contains("184 MB")
                );
            });
        });
        assert!(intents.try_recv().is_err());
    }
    #[test]
    fn a_laptop_can_show_monitor_root_and_tape_without_scrolling_or_resizing_root() {
        let mut board = Board::default();
        board.viewport = 1500.;
        board.open(Target::Monitor, false);
        let root = board.open_from(None, Target::Agent("A".into(), "/agent/8".into()), false);
        board.tiles.iter_mut().find(|t| t.id == root).unwrap().width = Some(672.);
        let tape = board.inspect(Target::Record("A".into(), "/agent/9".into()), 0.);
        assert_eq!(board.reveal(tape, 0.), 0.);
        assert_eq!(board.width(board.tile(root).unwrap()), 672.);
        assert_eq!(board.width(board.tile(tape).unwrap()), 504.);
    }

    #[test]
    fn peek_is_adjacent_and_preserves_focus_and_manual_size() {
        let mut board = Board::default();
        board.viewport = 1728.;
        board.open(Target::Monitor, false);
        let sender = board.open_from(None, Target::Agent("A".into(), "/agent/8".into()), false);
        let saved = board.width(board.tile(sender).unwrap());
        let child = Target::Record("A".into(), "/agent/9".into());
        let record = board.inspect(child.clone(), 0.);
        assert_eq!(board.active, Some(sender));
        assert_eq!(board.width(board.tile(record).unwrap()), 578.);
        assert_eq!(board.inspect(child.clone(), 4.), record);
        board.dismiss(record, true);
        assert_eq!(board.width(board.tile(sender).unwrap()), saved);
        board
            .tiles
            .iter_mut()
            .find(|t| t.id == sender)
            .unwrap()
            .width = Some(947.);
        let again = board.inspect(child, 0.);
        assert_ne!(again, record);
        assert_ne!(
            board.inspect(Target::Record("B".into(), "/agent/9".into()), 0.),
            again
        );
        assert_eq!(board.width(board.tile(sender).unwrap()), 947.);
        assert_eq!(board.active, Some(sender));
    }
}
