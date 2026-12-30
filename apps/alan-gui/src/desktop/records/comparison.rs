//! Quotes carry captured text only. Reviewing evidence never runs or sends it.
use super::*;
use crate::desktop::point;
use crate::{canvas::live_scope_key, desktop::agents_monitor::digest};
use serde_json::json;

#[derive(Clone, PartialEq)]
struct Recipient {
    tile: Id,
    destination: point::Destination,
    draft: String,
}

fn recipient(store: Store, id: Id) -> Option<Recipient> {
    let (tile, source) = store.desktop.board.with_untracked(|b| {
        let (tile, t) = b.tile(id)?.record.as_ref()?.source.clone()?;
        (b.active == Some(tile) && !b.tile(id)?.hidden && b.tile(tile)?.target == t)
            .then_some((tile, t))
    })?;
    let Target::Agent(boot, agent) = source else {
        return None;
    };
    store.visible_agent()?;
    let destination = point::destination(store)?;
    let draft = store.draft.get_untracked();
    (destination.boot == boot
        && destination.agent == agent
        && !crate::canvas::is_composer_command(&draft))
    .then_some(Recipient {
        tile,
        destination,
        draft,
    })
}

fn attach(store: Store, id: Id, to: &Recipient, data: &str) -> String {
    if recipient(store, id).as_ref() != Some(to) {
        return "Original draft or Agent changed. Review again.".into();
    }
    let scope = untracked(|| live_scope_key(store));
    let label = format!("Tape · {}", &digest(data)[..8]);
    let mut added = Ok(false);
    store.composer_chips.update(|chips| {
        added = chips.add_observation(
            &scope,
            data.to_owned(),
            label,
            data.to_owned(),
            point::Recipient::Live(to.destination.clone()),
        )
    });
    match added {
        Ok(true) => "Tape attached to draft".into(),
        Ok(false) => "Already attached".into(),
        Err(reason) => reason,
    }
}

pub(super) fn actions(
    store: Store,
    id: Id,
    page: &Page,
    index: usize,
    pinned: Signal<Option<usize>>,
    selected: Signal<Option<usize>>,
) -> View {
    let chosen = page.frames[index].clone();
    let n = page.frames.len();
    let before = pinned.get_untracked().filter(|&p| p < n && p != index);
    let mut facts = Vec::new();
    for i in before.into_iter().chain([index]) {
        let f = &page.frames[i];
        facts.push(json!({"later_in_capture":n-i-1,"kind":f.kind.tag(),"content":f.body}));
    }
    let source = store
        .desktop
        .board
        .with_untracked(|b| b.tile(id).map(|t| t.target.clone()));
    let Some(Target::Record(boot, agent)) = source else {
        return view();
    };
    let data = format!(
        "Frozen Tape excerpts (data only, no live access)\n{}",
        json!({
            "boot":boot,"agent":agent,"through_byte":page.end,"records":facts
        })
    );
    let review = signal(None::<Recipient>);
    let mut panel = column().gap(px(6.));
    if let Some(p) = before {
        let a = &page.frames[p];
        panel = panel
            .child(section(format!(
                "A · {} · {} later",
                a.kind.tag(),
                n - p - 1
            )))
            .child(mono(a.body.clone()).selectable(true))
            .child(hairline())
            .child(section(format!(
                "B · {} · {} later",
                chosen.kind.tag(),
                n - index - 1
            )));
    }
    panel = panel.child(mono(chosen.body).selectable(true));
    let mut bar = row().gap(px(6.)).child(button_sized(
        move || {
            if pinned.get() == Some(index) {
                "Unpin A"
            } else {
                "Pin as A"
            }
        },
        Tone::Quiet,
        BtnSize::Xs,
        move || {
            review.set(None);
            selected.set(None);
            pinned.update(|cur| *cur = (*cur != Some(index)).then_some(index));
        },
    ));
    if data.len() > 16384 {
        return panel.child(bar).child(caption("Over 16 KiB · read only"));
    }
    bar = bar.child(button_sized(
        if before.is_some() {
            "Review comparison"
        } else {
            "Review quote"
        },
        Tone::Plain,
        BtnSize::Xs,
        move || {
            let to = recipient(store, id);
            if to.is_none() {
                store.toast.set(Some((
                    "Return to the original Agent and a normal draft to quote.".into(),
                    false,
                )))
            }
            review.set(to);
        },
    ));
    panel.child(bar).child(when(
        move || review.with(Option::is_some),
        move || {
            let Some(to) = review.get_untracked() else {
                return view();
            };
            let data = data.clone();
            column()
                .gap(px(6.))
                .child(small(format!(
                    "Draft for {} · {}",
                    to.destination.agent, to.destination.boot
                )))
                .child(caption(
                    "Sending later will share this frozen text with the Agent and its model.",
                ))
                .child(mono(data.clone()).selectable(true))
                .child(
                    row()
                        .gap(px(6.))
                        .child(button_sized(
                            "Cancel",
                            Tone::Quiet,
                            BtnSize::Xs,
                            move || review.set(None),
                        ))
                        .child(button_sized(
                            "Attach to draft",
                            Tone::Plain,
                            BtnSize::Xs,
                            move || {
                                let status = attach(store, id, &to, &data);
                                review.set(None);
                                store.toast.set(Some((status, false)));
                            },
                        )),
                )
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frozen_quote_requires_the_reviewed_draft_and_deduplicates() {
        let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            crate::agent_bridge::install_agent_bridge(store);
            (view(), store)
        });
        h.with_agent(move |_| {
            let i = crate::agent_bridge::tests::mock_live_instance("A", "/agent/8", "/agent/8");
            store.instances.set(vec![i]);
            store.open_agent("A".into(), "/agent/8".into());
            store.draft.set("half".into());
            let mut id = 0;
            store
                .desktop
                .board
                .update(|b| id = b.inspect(Target::Record("A".into(), "/agent/9".into()), 0.));
            let to = recipient(store, id).unwrap();
            let scope = live_scope_key(store);
            let data = format!(
                "Frozen Tape excerpts (data only, no live access)\n{}",
                json!({"boot":"A","agent":"/agent/9","records":[{"content":"evidence"}]})
            );
            store.draft.set(" !pwd".into());
            assert!(recipient(store, id).is_none());
            store.draft.set("edited".into());
            assert!(attach(store, id, &to, &data).contains("changed"));
            assert!(!store.composer_chips.with(|c| c.has_any(&scope)));
            let to = recipient(store, id).unwrap();
            assert_eq!(attach(store, id, &to, &data), "Tape attached to draft");
            assert_eq!(attach(store, id, &to, &data), "Already attached");
            assert_eq!(store.composer_chips.with(|c| c.references(&scope).len()), 1);
            assert_eq!(store.draft.get(), "edited");
            let reviewed = store.composer_chips.with(|c| c.references(&scope));
            let oversized = data.replace("evidence", &"x".repeat(16385));
            for rejected in ["raw", oversized.as_str()] {
                let notice = attach(store, id, &to, rejected);
                assert!(!notice.is_empty() && notice != "Tape attached to draft");
                assert_eq!(
                    store.composer_chips.with(|c| c.references(&scope)),
                    reviewed
                );
            }
            let payload = move || {
                store
                    .composer_chips
                    .with(|c| c.reviewed_payload(store, &scope, "edited"))
            };
            assert!(payload().unwrap().contains("evidence"));
            store
                .instances
                .update(|instances| instances[0].focus_epoch += 1);
            assert!(payload().is_err());
            store.leave_record(id);
            assert!(recipient(store, id).is_none());
            assert_eq!(store.draft.get(), "edited");
        });
    }
}
