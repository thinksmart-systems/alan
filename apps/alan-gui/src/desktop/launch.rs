//! Hold the submitted text on its original tile until the first transcript arrives.
use super::{Desktop, Id, Store, Target, surface};
use crate::{
    canvas,
    components::{body, column, small},
    state::Link,
};
use nsh_core::prelude::*;

pub(super) fn connecting(store: Store, id: Id) -> bool {
    surface::owns_canvas(store, id)
        && (store
            .focused()
            .is_some_and(|i| i.link == Link::Live && !i.snap_current())
            || store.desktop.launch_preview(store, id).is_some())
}

pub(super) fn render(store: Store, id: Id) -> View {
    canvas::reading(
        column()
            .p(px(20.))
            .child(body(move || {
                store.desktop.launch_preview(store, id).unwrap_or_default()
            }))
            .child(small("Connecting to Alan…")),
    )
}

impl Desktop {
    pub(super) fn launch_preview(&self, store: Store, id: Id) -> Option<String> {
        if !surface::owns_canvas(store, id) {
            return None;
        }
        store.with_focused(|i| {
            if matches!(i.link, Link::Lost(_))
                || (i.snap_current()
                    && (i.snap.child_issue.is_some() || !i.snap.messages.is_empty()))
            {
                return None;
            }
            self.board.with(|b| b.tile(id)?.launch_preview.clone())
        })?
    }
}

impl Store {
    pub(crate) fn retire_launch_preview(&self, boot: &str, agent: &str) {
        let matches = |t: &super::layout::Tile| {
            t.launch_preview.is_some()
                && matches!(&t.target, Target::Agent(k, a) if k == boot && a == agent)
        };
        if self
            .desktop
            .board
            .with_untracked(|b| b.tiles.iter().any(matches))
        {
            self.desktop.board.update(|b| {
                for tile in &mut b.tiles {
                    if matches(tile) {
                        tile.launch_preview = None;
                    }
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_launch_keeps_one_tile_until_tape_takes_over() {
        let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            crate::desktop::install(store);
            (view(), store)
        });
        let id = h.with_agent(move |_| {
            store.new_unbound_view();
            let d = store.desktop;
            let id = d.board.get().active.unwrap();
            d.blank_text.update(|m| {
                m.insert(id, "read project rules".into());
            });
            d.board
                .update(|b| b.tiles.iter_mut().find(|t| t.id == id).unwrap().starting = true);
            id
        });
        h.with_agent(move |_| {
            let mock =
                crate::agent_bridge::tests::mock_live_instance("boot", "/agent/9", "/agent/1");
            let (_, focus) = store
                .finish_blank(id, Some("boot"), Some("/agent/9"))
                .unwrap();
            assert!(focus);
            store.attach_candidate(mock.candidate, false);
            store.focus_agent("boot", "/agent/9".into());
        });
        h.with_agent(move |_| {
        let d = store.desktop;
        assert_eq!(d.board.get().visible().count(), 1);
        assert_eq!(d.board.get().active, Some(id));
        assert_eq!(
            d.launch_preview(store, id).as_deref(),
            Some("read project rules")
        );
        store.retire_launch_preview("other", "/agent/9");
        assert!(d.launch_preview(store, id).is_some());
        let mut write =
            crate::submissions::InputWrite::from_result("/agent/9", "job".into(), Ok(())).unwrap();
        write.preview = "read project rules".into();
        store.apply_batch(vec![crate::worker::Update::InputWritten {
            key: "boot".into(),
            write,
        }]);
        assert_eq!(
            d.launch_preview(store, id).as_deref(),
            Some("read project rules")
        );
        store
            .instances
            .update(|list| list[0].snap.agent = "/agent/9".into());
        store.apply_batch(vec![crate::worker::Update::InputEnded {
            key: "boot".into(),
            agent: "/agent/9".into(),
            id: "job".into(),
            status: alan_agent_protocol::UiInputStatus::Completed,
            missed_steer: None,
        }]);
        assert_eq!(d.launch_preview(store,id).as_deref(),Some("read project rules"));
        let epoch = store.instances.get()[0].focus_epoch;
        store.apply_batch(vec![crate::worker::Update::Snapshot {
            key: "boot".into(), epoch,
            snap: Box::new(crate::client::Snapshot {
                agent: "/agent/9".into(),
                messages: crate::model::parse_tape(br#"{"kind":"message","role":"user","submission_id":"job","content":"read project rules"}"#,1),
                ..Default::default()
            })
        }]);
        assert!(d.board.get().tile(id).unwrap().launch_preview.is_none());
        assert!(d.launch_preview(store, id).is_none());
        store.open_agent("boot".into(), "/agent/9".into(), true);
        assert_eq!(d.board.get().visible().count(), 2);
    });
    }
}
