use super::*;

pub(super) fn continuity_section(store: Store) -> View {
    let rows = move || {
        let Some(i) = store.focused().filter(|i| i.snap_current()) else {
            return Vec::new();
        };
        let Some(obs) = i.snap.continuity.as_ref() else {
            return vec![("Work summary", "Unavailable on this Host".into())];
        };
        let live = i.link == crate::state::Link::Live && crate::activity::fresh(i.snap.observed);
        let ids = i
            .snap
            .requests
            .iter()
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>();
        let values = obs.summary(live, i.snap.requests_complete.then_some(&ids));
        [
            "Work summary",
            "Activity",
            "Environment",
            "Results",
            "Decisions",
        ]
        .into_iter()
        .zip(values)
        .collect()
    };
    column()
        .gap(px(8.0))
        .child(each(
            rows,
            |(label, _)| *label,
            |entry, _| {
                column()
                    .gap(px(2.))
                    .child(caption(entry.get().0))
                    .child(small(move || entry.get().1))
            },
        ))
        .child(each(
            move || {
                store
                    .focused()
                    .and_then(|i| {
                        let obs = i.snap.continuity.as_ref()?;
                        (i.snap_current()
                            && i.link == crate::state::Link::Live
                            && crate::activity::fresh(i.snap.observed))
                        .then(|| (i.key().to_owned(), i.focus_epoch, obs.evidence()))
                    })
                    .into_iter()
                    .collect::<Vec<_>>()
            },
            |entry| entry.clone(),
            move |entry, _| {
                let (key, epoch, path) = entry.get();
                button("Inspect evidence", Tone::Quiet, move || {
                    if store.focused().is_some_and(|i| {
                        i.key() == key
                            && i.focus_epoch == epoch
                            && i.snap_current()
                            && i.link == crate::state::Link::Live
                            && crate::activity::fresh(i.snap.observed)
                            && i.snap
                                .continuity
                                .as_ref()
                                .is_some_and(|obs| obs.evidence() == path)
                    }) {
                        store.browse(key.clone(), path.clone());
                    }
                })
            },
        ))
}
