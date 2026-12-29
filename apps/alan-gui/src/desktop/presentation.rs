//! A second view of an Agent reads the same canvas without taking input ownership.
use super::surface::owns_canvas;
use super::*;
use crate::{canvas, client::Snapshot, components::*, state::Link};
fn action(label: impl IntoReactive<SharedString>, f: impl Fn() + 'static) -> View {
    view()
        .cursor_pointer()
        .hover(|s| s.bg(ink::select()))
        .px(px(4.))
        .py(px(5.))
        .on_press(f)
        .child(body(label))
}

pub(super) fn stage(store: Store, target: &Target) -> StageTab {
    if store.desktop.owner.with(|owner| owner == target) {
        store.stage_tab.get()
    } else {
        store
            .desktop
            .drafts
            .with(|drafts| drafts.get(target).map(|d| d.stage).unwrap_or_default())
    }
}

fn observed(
    store: Store,
    target: &Target,
    snap: Option<std::sync::Arc<Snapshot>>,
) -> Option<Instance> {
    let Target::Agent(key, path) = target else {
        return None;
    };
    let mut i = instance(store, key)?;
    if let Some(snap) = snap {
        // The isolated reader has no write route. A change of the Host's input
        // owner cannot invalidate the frame already observed for this tile.
        i.focus_epoch = i.snapshot_epoch;
        i.snap = (*snap).clone();
    } else if i.snap.agent != *path {
        // Never borrow another process's messages while the first read is pending.
        i.snap = Snapshot::default();
    }
    i.agent = Some(path.clone());
    i.live.clear();
    i.writes.retain(|write| write.agent == *path);
    Some(i)
}

// No install, bridge, worker, discovery or external controls. Only copy data needed
// to read this tile. Streaming deltas do not invalidate the transcript snapshot.
pub(super) fn agent_tile(store: Store, id: Id, content: View) -> View {
    let d = store.desktop;
    let mut reader = Store::new();
    reader.desktop.reading_tile = Some(id);
    reader.desktop.board = d.board;
    reader.projects = store.projects;
    reader.window_width = store.window_width;
    reader.window_height = store.window_height;
    reader.composer_chips = store.composer_chips;
    reader.memory_briefs = store.memory_briefs;
    // Memory keeps its own Host binding. Inbox and Finder reads check project and boot.
    reader.memory = store.memory;
    reader.scoped_workstreams = store.scoped_workstreams;
    reader.ephemeral_scoped_agents = store.ephemeral_scoped_agents;
    reader.waking_projects = store.waking_projects;
    reader.remote = store.remote;
    reader.routing = store.routing;
    reader.queue_on_return = store.queue_on_return;
    reader.default_posture = store.default_posture;
    reader.cli_busy = store.cli_busy;
    reader.desktop.parked = d.parked;
    // Selecting another project resets the active inbox. Keep only the last
    // report for this reader's project, never another project's loading state.
    effect(move || {
        if let Some(project) = reader.focused_project()
            && let crate::store_cli::Inbox::Ready(report) = store.project_inbox.get()
            && report.project_key == project.project_key
        {
            reader
                .project_inbox
                .set(crate::store_cli::Inbox::Ready(report));
        }
    });
    reader.mounted_paths = store.mounted_paths;
    let target = computed(move || surface::target(store, id));
    let snapshot = computed(move || d.frames.with(|m| m.get(&target.get())?.snap.clone()));
    effect(move || {
        let t = target.get();
        let current = observed(store, &t, snapshot.get());
        reader
            .focus
            .set(current.as_ref().map(|i| i.key().to_owned()));
        reader.selected_project.set(match &t {
            Target::Project(key) => Some(key.clone()),
            _ => None,
        });
        reader.desktop.owner.set(t);
        reader.instances.set(current.into_iter().collect());
    });
    effect(move || {
        let t = target.get();
        let live = d.streaming(&t);
        let mut output = HashMap::new();
        if let Target::Agent(key, _) = t
            && !live.is_empty()
        {
            output.insert(key, live);
        }
        reader.live_output.set(output);
    });
    effect(move || {
        let t = target.get();
        reader.stage_tab.set(stage(store, &t));
        if d.owner.with(|owner| owner == &t) {
            reader.draft.set(store.draft.get());
            reader.mount_chips.set(store.mount_chips.get());
            reader.reading.offset.set(store.reading.offset.get());
            reader.tape_filter.set(store.tape_filter.get());
            reader
                .viewport_tape_frame
                .set(store.viewport_tape_frame.get());
        } else {
            let draft = d
                .drafts
                .with(|drafts| drafts.get(&t).cloned())
                .unwrap_or_default();
            draft.tape.restore(reader);
            reader.draft.set(draft.text);
            reader.mount_chips.set(draft.mounts);
        }
    });
    let connecting = move || super::launch::connecting(store, id);
    let editing = move || {
        owns_canvas(store, id)
            && !store
                .with_focused(|i| i.link == Link::Live && !i.snap_current())
                .unwrap_or(false)
    };
    let issue = move || {
        store
            .focused()
            .filter(|i| i.link == Link::Live && i.snap_current() && owns_canvas(store, id))
            .and_then(|i| i.snap.child_issue)
    };
    let results = move || store.desktop.results_for(store, id);
    let saved = d
        .board
        .with_untracked(|b| b.tile(id).map(|t| t.reading.clone()))
        .unwrap_or_default();
    let reading_position = signal(saved.get());
    effect(move || saved.set(reading_position.get()));
    content
        .on_press(move || store.activate_at_pointer(id))
        .child(when(
            move || !results().is_empty(),
            move || {
                scroll()
                    .h(move || px((results().len().min(2) * 21 + 6) as f32))
                    .child(mono_small(move || results().join("\n")))
            },
        ))
        .child(when(
            move || editing() && !connecting() && issue().is_none(),
            move || canvas::render(store, reading_position),
        ))
        .child(when(
            move || issue().is_some(),
            move || {
                column()
                    .p(px(20.))
                    .gap(px(8.))
                    .child(body(move || match issue() {
                        Some(crate::client::ChildIssue::Exited) => "This Agent has exited.",
                        _ => "Agent unavailable. Waiting for its Tape…",
                    }))
                    .child(action("Open Root", move || {
                        if let Some(i) = store.focused()
                            && issue().is_some()
                        {
                            store.open_agent(i.key().to_owned(), i.snap.root_agent, false);
                        }
                    }))
            },
        ))
        .child(when(connecting, move || super::launch::render(store, id)))
        .child(when(
            move || !editing() && !connecting(),
            move || {
                canvas::render(reader, reading_position)
                    .child(when(
                        move || {
                            !owns_canvas(store, id)
                                && reader.stage_tab.get() == StageTab::Conversation
                        },
                        move || canvas::composer::dock(reader, None),
                    ))
                    .pointer_events(PointerEvents::None)
            },
        ))
        // A local editor belongs to the selected tile from the first frame.
        // A fresh observation only enables its process controls.
        .child(when(
            move || {
                owns_canvas(store, id)
                    && !connecting()
                    && issue().is_none()
                    && (store.has_focused() || store.focused_project().is_some())
                    && store.stage_tab.get() == StageTab::Conversation
            },
            move || canvas::composer::dock(store, Some(reader)),
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_bridge::tests::mock_live_instance;

    #[test]
    fn mounted_tiles_rotate_input_without_reopening_feeds_or_losing_drafts() {
        use crate::worker::{Intent, Update};
        let (mut h, (store, panel)) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let store = Store::new();
            install(store);
            crate::canvas::register_canvas_controls(store);
            let panel = element_ref();
            (render(store).element_ref(&panel), (store, panel))
        });
        let mut ids = vec![];
        for n in 8..=10 {
            let id = h.with_agent(move |_| {
                let path = format!("/agent/{n}");
                let mut inst = mock_live_instance("boot", &path, "/agent/8");
                let rows = (0..24)
                    .map(|k| {
                        format!(
                            r#"{{"kind":"message","role":"user","content":"agent {n} item {k}"}}"#
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                inst.snap.messages = crate::model::parse_tape(rows.as_bytes(), 100);
                if n == 8 {
                    store.instances.set(vec![inst.clone()]);
                }
                store.open_agent("boot".into(), path, false);
                store.apply_batch(vec![Update::Snapshot {
                    key: "boot".into(),
                    epoch: store.instances.get()[0].focus_epoch,
                    snap: Box::new(inst.snap),
                }]);
                store.desktop.active_id().unwrap()
            });
            h.with_agent(move |_| store.draft.set(format!("draft {n}")));
            ids.push(id);
        }
        let editor = || {
            nsh_ui_sdk::use_part::<nsh_ui_sdk::InputParts>(crate::agent_bridge::ids::COMPOSER_DRAFT)
                .unwrap()
                .input_ref()
                .node()
                .expect("the owner must accept the first keystroke")
        };
        h.with_agent(move |_| editor());
        let mut rx = h.with_agent(move |_| store.record_intents());
        for idx in (0..18).map(|n| n % 3) {
            let id = ids[idx];
            h.with_agent(move |_| store.activate_at_pointer(id));
            let before = h.with_agent(move |_| {
                let node = editor();
                let parts = nsh_ui_sdk::use_part::<nsh_ui_sdk::InputParts>(
                    crate::agent_bridge::ids::COMPOSER_DRAFT,
                )
                .unwrap();
                parts.set_value(&format!("draft {}!", idx + 8)).unwrap();
                assert_eq!(store.draft.get(), format!("draft {}!", idx + 8));
                parts.set_value(&format!("draft {}", idx + 8)).unwrap();
                node
            });
            h.with_agent(move |_| {
                let d = store.desktop;
                let target = surface::target(store, id);
                assert!(!launch::connecting(store, id));
                assert_eq!(store.draft.get(), format!("draft {}", idx + 8));
                let snap = d
                    .frames
                    .with(|frames| frames[&target].snap.clone().unwrap());
                assert_eq!(snap.messages.len(), 24);
                assert_eq!(snap.messages[0].text, format!("agent {} item 0", idx + 8));
                store.apply_batch(vec![Update::Snapshot {
                    key: "boot".into(),
                    epoch: store.instances.get()[0].focus_epoch,
                    snap: Box::new((*snap).clone()),
                }]);
            });
            assert_eq!(
                h.with_agent(move |_| editor()),
                before,
                "a read must not replace the editor"
            );
        }
        let commands = std::iter::from_fn(|| rx.try_recv().ok()).collect::<Vec<_>>();
        assert_eq!(commands.len(), 18);
        assert!(
            commands
                .iter()
                .all(|i| matches!(i, Intent::FocusAgent { .. }))
        );

        let (first, last) = (ids[0], ids[2]);
        h.with_agent(move |_| {
            store.stage_tab.set(StageTab::Tape);
            store.reading.offset.set(Some(84.));
            store.viewport_tape_frame.set(Some(13));
        });
        h.with_agent(move |_| store.activate_at_pointer(first));
        h.with_agent(move |_| {
            let target = surface::target(store, last);
            let d = store.desktop;
            d.frames
                .update(|m| m.get_mut(&target).unwrap().live = "still working".into());
            assert_eq!(stage(store, &target), StageTab::Tape);
            assert_eq!(d.streaming(&target), "still working");
            assert_eq!(store.draft.get(), "draft 8");
            store.activate_at_pointer(last);
        });
        h.with_agent(move |_| {
            assert!(!launch::connecting(store, last));
            assert_eq!(store.stage_tab.get(), StageTab::Tape);
            assert_eq!(store.draft.get(), "draft 10");
            assert_eq!(store.reading.offset.get(), Some(84.));
            assert_eq!(store.viewport_tape_frame.get(), Some(13));
            store.scoped_workstreams.with(|m| {
                m.push(crate::state::ScopedWorkstream {
                    boot: "boot".into(),
                    agent: "/agent/10".into(),
                    dir: "/work/scoped".into(),
                    posture: "governed".into(),
                    project_key: Some("scoped".into()),
                    project_grant_ref: None,
                })
            });
            store.projects.set(vec![
                serde_json::from_value(serde_json::json!({
                    "project_key":"scoped","canonical_root_path":"/work/scoped"
                }))
                .unwrap(),
            ]);
            store.memory.update(|m| {
                m.bound_boot = Some("boot".into());
                m.selected = Some(crate::memory::MemoryDocument {
                    content: "retained memory preview".into(),
                    ..Default::default()
                });
            });
            store.stage_tab.set(StageTab::Context);
        });
        h.with_agent(move |_| store.activate_at_pointer(first));
        let context = super::super::product_gate::panel_text(&mut h, panel);
        assert!(context.contains("retained memory preview"));
        assert!(context.contains("/work/scoped"));
    }
}
