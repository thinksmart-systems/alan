use super::*;

#[derive(Clone, Copy)]
pub(crate) struct Navigation {
    pub offset: Signal<Option<f32>>,
    pub jump: Signal<Option<(StageTab, usize)>>,
}

impl Navigation {
    pub(crate) fn new() -> Self {
        Self {
            offset: signal(None),
            jump: signal(None),
        }
    }
}

#[derive(Clone, Default, PartialEq)]
pub(crate) struct Reading {
    offset: Option<f32>,
    selection: Option<usize>,
    filter: TapeFilter,
}

impl Reading {
    pub(crate) fn save(store: Store) -> Self {
        Self {
            offset: store.reading.offset.get_untracked(),
            selection: store.viewport_tape_frame.get_untracked(),
            filter: store.tape_filter.get_untracked(),
        }
    }
    pub(crate) fn restore(self, store: Store) {
        store.reading.jump.set(None);
        store.reading.offset.set(self.offset);
        store.viewport_tape_frame.set(self.selection);
        store.tape_filter.set(self.filter);
    }
}

// A single explicit jump. Appending frames or re-keying a refreshed row
// must not take the scroll position back from the reader.
pub(super) fn anchor(store: Store, stage: StageTab, index: usize, view: View) -> View {
    if store.reading.jump.get_untracked() != Some((stage, index)) {
        return view;
    }
    let target = element_ref();
    effect(move || {
        if store.reading.jump.get() == Some((stage, index)) && store.stage_tab.get() == stage {
            store.reading.jump.set(None);
            target.reveal(Default::default());
        }
    });
    view.element_ref(&target)
}

pub(crate) fn jump(store: Store, scope: &str, index: usize, to: StageTab) {
    let Some(i) = store.visible_agent().filter(|i| match to {
        StageTab::Conversation => {
            tape_scope(i) == scope && i.snap.messages.iter().any(|m| m.frame == Some(index))
        }
        StageTab::Tape => {
            format!("{}|{}", i.key(), i.snap.agent) == scope
                && i.snap.tape_frames.iter().any(|f| f.index == index)
        }
        _ => false,
    }) else {
        store.toast.set(Some((
            "That record is outside this view. Reopen its source.".into(),
            false,
        )));
        return;
    };
    if to == StageTab::Tape {
        store.tape_filter.set(TapeFilter::All);
        store.viewport_tape_frame.set(Some(index));
    }
    drop(i);
    store.reading.jump.set(Some((to, index)));
    store.stage_tab.set(to);
}

pub(crate) fn linked_message(
    store: Store,
    scope: String,
    index: usize,
    assistant: bool,
    view: View,
) -> View {
    let link = button_sized(format!("#{index}"), Tone::Quiet, BtnSize::Xs, move || {
        jump(store, &scope, index, StageTab::Tape)
    })
    .tooltip(crate::desktop::hint(format!("Show Tape record #{index}")))
    .opacity(0.72)
    .hover(|s| s.opacity(1.));
    let content = row().gap(px(0.)).items_start();
    let text = view.flex_1().min_w(px(0.));
    let content = if assistant {
        content.child(link).child(text)
    } else {
        content.child(text).child(link)
    };
    anchor(store, StageTab::Conversation, index, content)
}

pub(crate) fn action_link(store: Store, scope: String, id: String) -> View {
    button_sized("Tape ↗", Tone::Quiet, BtnSize::Xs, move || {
        let source = store.visible_agent().and_then(|i| {
            if format!("{}|{}", i.key(), i.agent_path()) != scope {
                return None;
            }
            let n = i.snap.actions.iter().find(|a| a.id == id)?.input_number?;
            let f = i
                .snap
                .tape_frames
                .iter()
                .find(|f| f.input_number == Some(n))?;
            Some((format!("{}|{}", i.key(), i.snap.agent), f.index))
        });
        if let Some((key, index)) = source {
            jump(store, &key, index, StageTab::Tape)
        } else {
            store
                .toast
                .set(Some(("No input link in this range.".into(), false)));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_links_are_scoped_and_leave_the_composer_alone() {
        let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            crate::agent_bridge::install_agent_bridge(store);
            (view(), store)
        });
        h.with_agent(move |_| {
            let mut i =
                crate::agent_bridge::tests::mock_live_instance("boot", "/agent/7", "/agent/7");
            let raw = br#"{"kind":"message","role":"user","content":"again"}
{"kind":"checkpoint"}
{"kind":"message","role":"user","content":"again"}"#;
            i.snap.tape_frames = crate::model::parse_tape_frames(raw, 3);
            i.snap.messages = crate::model::parse_tape(raw, 2);
            let key = tape_scope(&i);
            store.instances.set(vec![i]);
            store.open_agent("boot".into(), "/agent/7".into(), false);
            store.draft.set("still typing".into());
            store.tape_filter.set(TapeFilter::Tools);
            jump(store, "other|/agent/7", 3, StageTab::Tape);
            assert_eq!(store.reading.jump.get(), None);
            jump(store, "boot|/agent/7", 3, StageTab::Tape);
            assert_eq!(store.stage_tab.get(), StageTab::Tape);
            assert_eq!(store.viewport_tape_frame.get(), Some(3));
            assert_eq!(store.tape_filter.get(), TapeFilter::All);
            store.reading.offset.set(Some(83.));
            let saved = Reading::save(store);
            Reading::default().restore(store);
            assert_eq!(store.viewport_tape_frame.get(), None);
            saved.restore(store);
            assert_eq!(store.reading.offset.get(), Some(83.));
            jump(store, &key, 2, StageTab::Conversation);
            assert_eq!(store.stage_tab.get(), StageTab::Tape);
            jump(store, &key, 3, StageTab::Conversation);
            assert_eq!(store.reading.jump.get(), Some((StageTab::Conversation, 3)));
            assert_eq!(store.draft.get(), "still typing");
        });
    }
}
