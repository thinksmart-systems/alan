//! A read-only neighbor. Its source is independent of the keyboard target.
mod comparison;
use super::{Board, Id, Store, Target, scope::ScopeMatcher};
use crate::{
    client::Session,
    components::*,
    model::{TapeFrame, parse_tape_frames},
    state::spawn_detached,
    worker::Intent,
};
use nsh_core::prelude::*;
use std::{sync::Arc, time::Duration};

#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    start: u64,
    end: u64,
    frames: Vec<TapeFrame>,
}
pub(crate) type ResultPage = Result<Page, String>;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Inspection {
    source: Option<(Id, Target)>,
    left: f32,
    page: Option<Arc<ResultPage>>,
}

pub(crate) async fn read(s: &Session, agent: &str) -> ResultPage {
    const LIMIT: u64 = 256 * 1024;
    let path = format!("{agent}/machine/tape");
    let error = |e| format!("Tape unavailable · {e:?}");
    let end = s.shell.stat(&path).await.map_err(error)?.length;
    let start = end.saturating_sub(LIMIT);
    let bytes = s
        .shell
        .read_range_bounded(
            &path,
            start,
            Some(end - start),
            LIMIT,
            Duration::from_secs(5),
        )
        .await
        .map_err(error)?;
    if bytes.len() as u64 != end - start {
        return Err("Tape changed while reading".into());
    }
    decode(start, end, &bytes)
}

fn decode(start: u64, end: u64, bytes: &[u8]) -> ResultPage {
    let skip = if start == 0 {
        0
    } else {
        bytes
            .iter()
            .position(|b| *b == b'\n')
            .map_or(bytes.len(), |n| n + 1)
    };
    let frames = parse_tape_frames(&bytes[skip..], 64);
    if frames.is_empty() && end != 0 {
        return Err("No complete records in this range".into());
    }
    Ok(Page {
        start: start + skip as u64,
        end,
        frames,
    })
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
        let target = Target::Record(key.into(), path.clone());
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
        let (reply, rx) = tokio::sync::oneshot::channel();
        self.send(Intent::InspectTape {
            key: key.to_owned(),
            path,
            reply,
        });
        spawn_detached(async move {
            let page = rx.await.unwrap_or_else(|_| Err("Host disconnected".into()));
            d.board.update(|b| {
                if let Some(r) = b
                    .tiles
                    .iter_mut()
                    .find(|t| t.id == id)
                    .and_then(|t| t.record.as_mut())
                {
                    r.page = Some(Arc::new(page));
                }
            });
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
    let selected = signal(None::<usize>);
    let pinned = signal(None::<usize>);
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
        move |_| id,
        move |item, _| {
            let snapshot = item.get();
            let mut body = column().gap(px(6.)).p(px(10.));
            match snapshot.as_ref() {
                Err(reason) => return body.child(small(reason.clone()).text_color(ink::danger)),
                Ok(p) => {
                    if p.frames.is_empty() {
                        return body.child(small("No recorded work yet."));
                    }
                    let count = p.frames.len();
                    body = body.child(caption(format!(
                        "{count} latest records · read bytes {}–{}",
                        p.start, p.end
                    )));
                    let marker = snapshot.clone();
                    body = body.child(when(
                        move || pinned.with(Option::is_some),
                        move || {
                            let Ok(p) = marker.as_ref() else {
                                return view();
                            };
                            let Some(i) = pinned.get_untracked() else {
                                return view();
                            };
                            row()
                                .gap(px(6.))
                                .child(caption("A · Select another record to compare"))
                                .child(small(p.frames[i].summary.clone()).flex_1().truncate())
                        },
                    ));
                    for (later, f) in p.frames.iter().rev().enumerate() {
                        let idx = f.index;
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
                                    .child(caption(f.kind.tag()).w(px(68.)))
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
                                    .child(caption(format!("{} later in this snapshot", later)))
                                    .child(comparison::actions(
                                        store,
                                        id,
                                        page,
                                        count - later - 1,
                                        pinned,
                                        selected,
                                    ))
                            }));
                    }
                }
            }
            body
        },
    );
    column()
        .gap(px(0.))
        .flex_1()
        .min_h(px(0.))
        .child(header)
        .child(divider_h())
        .child(when(
            move || page.with(Option::is_none),
            || small("Reading Tape…"),
        ))
        .child(scroll().flex_1().min_h(px(0.)).child(rows))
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
    #[test]
    fn partial_json_does_not_masquerade_as_a_complete_record() {
        let bytes = b"cut\n{\"kind\":\"message\",\"role\":\"assistant\",\"content\":\"ok\"}\n";
        let page = decode(70, 70 + bytes.len() as u64, bytes).unwrap();
        assert_eq!(page.start, 74);
        assert_eq!(page.frames.len(), 1);
        assert!(decode(70, 80, b"incomplete").is_err());
        assert!(decode(0, 0, b"").unwrap().frames.is_empty());
    }
}
