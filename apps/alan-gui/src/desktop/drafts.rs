//! The composer and Tape reading position follow the same Agent identity.
use super::*;

pub(super) fn switch(store: Store, next: &Target) {
    let d = store.desktop;
    let prev = d.owner.get_untracked();
    if &prev != next {
        let draft = Draft {
            text: store.draft.get_untracked(),
            mounts: store.mount_chips.get_untracked(),
            stage: store.stage_tab.get_untracked(),
            tape: crate::tape_view::Reading::save(store),
            ..Default::default()
        };
        let mut saved = None;
        d.drafts.update(|m| {
            if prev != Target::Home
                && prev.boot().is_none_or(|key| {
                    store
                        .instances
                        .with_untracked(|list| list.iter().any(|i| i.key() == key))
                })
            {
                m.insert(prev.clone(), draft);
            }
            saved = m.remove(next);
        });
        let draft = saved.unwrap_or_default();
        store.draft.set(draft.text);
        store.mount_chips.set(draft.mounts);
        if prev != Target::Home {
            store.stage_tab.set(draft.stage);
        }
        // An explicit visit carries the reviewed answer to its owner. Monitor
        // revalidates the entire request when the destination snapshot arrives.
        let visiting_owner = store.yield_selection.with_untracked(|selected| {
            matches!((next, selected), (Target::Agent(boot, path), Some(shown))
                if boot == &shown.key && path == &shown.agent)
        });
        if !visiting_owner {
            store.answer_draft.set(String::new());
        }
        draft.tape.restore(store);
    }
}
