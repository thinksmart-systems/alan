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
            t.record.get_or_insert(Inspection {
                source,
                left,
                requests: Vec::new(),
                busy: false,
                page: None,
            });
        }
        id
    }
}

impl Store {
    pub(crate) fn inspect_tape(&self, key: &str, agent: &str) {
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
        let mut exists = false;
        d.board.update(|b| {
            exists = b.tiles.iter().any(|t| t.target == target);
            let left = b
                .active
                .map_or(0., |id| b.start_where(id, |t| scope.matches(&t.target)) - x);
            id = b.inspect(target, left);
        });
        d.scroll_to(
            d.board
                .with_untracked(|b| b.reveal_where(id, x, |t| scope.matches(&t.target))),
        );
        if exists {
            return;
        }
        self.fetch_records(id, vec![Request::default()]);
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

pub(super) fn render(store: Store, id: Id, boot: String, path: String) -> View {
    let page = computed(move || {
        store
            .desktop
            .board
            .with(|b| b.tile(id)?.record.as_ref()?.page.clone())
    });
    let pinned = signal(None::<Entry>);
    let short: String = boot.chars().take(8).collect();
    let header = row()
        .gap(px(6.))
        .p(px(8.))
        .child(button_sized(
            "← Return",
            Tone::Plain,
            BtnSize::Xs,
            move || store.leave_record(id),
        ))
        .child(small(format!("{short} · {path}")).flex_1().truncate())
        .child(caption(move || {
            if store.live_agent(&boot, &path).is_some() {
                "Read only · snapshot"
            } else {
                "Source offline · snapshot"
            }
        }));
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
        .child(header)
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
