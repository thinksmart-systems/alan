//! Verified Fork provenance in the live and pinned Tape views.
use super::*;
use crate::{
    state::Instance,
    work::{Destination, Origin},
};

fn origin_hint(origin: &Origin) -> View {
    let p = &origin.point;
    let text = format!(
        "{} · turn {}\n{} · {}\n{}",
        origin.title, p.through_turn, origin.stream, p.recorded_at, p.root
    );
    crate::desktop::hint(move || text.clone())
}

pub(crate) fn fork_header(origin: Origin, title: String) -> View {
    let hint = origin_hint(&origin);
    let point = origin.point;
    row()
        .gap(px(9.))
        .py(px(3.))
        .child(rail::fork_mark())
        .child(
            column()
                .gap(px(1.))
                .min_w(px(0.))
                .flex_1()
                .child(
                    caption(format!(
                        "{} · through turn {}",
                        origin.title, point.through_turn
                    ))
                    .text_color(ink::muted)
                    .truncate(),
                )
                .child(
                    small(format!("Fork · {title}"))
                        .text_color(rail::violet)
                        .truncate(),
                ),
        )
        .tooltip(hint)
}

// A source turn belongs to the recorded Workstream. Never attach it
// to a numerically equal checkpoint of the dispatcher's own Tape.
pub(crate) fn branch(i: &Instance, path: &str) -> Option<(Origin, String)> {
    let s = &i.snap;
    let mut owners = s.work.iter().filter(|w| {
        let Destination::Focus { path: target, run } = &w.destination else {
            return false;
        };
        path == target
            && w.current(i)
            && s.dispatches.iter().any(|r| {
                r.child_run_id == *run && r.stream_name.as_ref() == Some(&w.name) && r.live(s)
            })
    });
    let w = owners.next()?;
    if owners.next().is_some() {
        return None;
    }
    Some((w.origin.clone()?, w.title.clone()))
}

pub(super) fn lineage(store: Store) -> View {
    view().child(each(
        move || {
            store
                .with_focused(|i| branch(i, &i.snap.agent))
                .flatten()
                .into_iter()
                .collect::<Vec<_>>()
        },
        content_hash,
        move |row, _| {
            let (origin, title) = row.get();
            fork_header(origin, title)
        },
    ))
}
