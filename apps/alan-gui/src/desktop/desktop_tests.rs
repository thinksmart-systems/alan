use super::*;
use nsh_core::{EventKind, EventPayload, MountItem};
use nsh_ui_sdk::AgentCoreHarness;

fn scroll_away_and_press_return(harness: &mut AgentCoreHarness, offset: f32) -> u32 {
    let core = harness.core_mut();
    core.set_tree_order_tracking(true);
    let editor = core
        .commit()
        .unwrap()
        .items
        .into_iter()
        .find_map(|item| match item {
            MountItem::TreeOrder(ids) => ids
                .into_iter()
                .find(|id| core.listens(*id, EventKind::SubmitEditing)),
            _ => None,
        })
        .expect("mounted composer");
    let mut ancestors = Vec::new();
    core.key_path(editor, &mut ancestors);
    let belt = ancestors
        .into_iter()
        .find(|id| core.listens(*id, EventKind::Scroll))
        .unwrap();
    assert!(core.component_event(
        belt,
        EventKind::Scroll,
        &EventPayload::Scroll(point(px(offset), px(0.)))
    ));
    assert!(core.component_event(editor, EventKind::SubmitEditing, &draft_event()));
    editor
}

fn draft_event() -> EventPayload {
    EventPayload::Text {
        text: "review this".into(),
        count: 1,
    }
}

#[test]
fn offscreen_submit_reveals_the_editor_before_dispatching_input() {
    use crate::agent_bridge::tests::mock_live_instance;

    let (mut harness, store) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install(store);
        crate::canvas::register_canvas_controls(store);
        (render(store), store)
    });
    harness.with_agent(move |_| {
        store
            .instances
            .set(vec![mock_live_instance("boot", "/agent/1", "/agent/1")]);
        store.select_instance("boot");
    });
    let chat = harness.with_agent(move |_| {
        let chat = store.desktop.active_id().unwrap();
        store.draft.set("review this".into());
        store.open_tile(Target::Diff("boot".into()), false);
        store.toggle_width(store.desktop.active_id().unwrap());
        chat
    });
    let end = harness.with_agent(move |_| store.desktop.board.with(|b| b.extent() - b.viewport));
    let editor = scroll_away_and_press_return(&mut harness, end);
    harness.with_agent(move |_| {
        assert_eq!(store.desktop.active_id(), Some(chat));
        assert_eq!(store.desktop.scroll_x.get(), 0.);
        assert_eq!(store.draft.get(), "review this");
        assert!(store.toast.get().unwrap().0.contains("not sent"));
    });
    assert!(
        harness
            .core_mut()
            .component_event(editor, EventKind::SubmitEditing, &draft_event())
    );
    harness.with_agent(move |_| {
        assert!(store.draft.get().is_empty());
        assert!(store.toast.get().is_none());
    });
}

#[test]
fn offscreen_blank_draft_is_revealed_before_model_setup() {
    let (mut harness, store) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install(store);
        (render(store), store)
    });
    let id = harness.with_agent(move |_| {
        store.new_view();
        store.toggle_width(store.desktop.active_id().unwrap());
        store.new_view();
        let id = store.desktop.active_id().unwrap();
        store.desktop.blank_text.update(|drafts| {
            drafts.insert(id, "review this".into());
        });
        id
    });
    let editor = scroll_away_and_press_return(&mut harness, 0.);
    harness.with_agent(move |_| {
        assert_eq!(store.desktop.active_id(), Some(id));
        assert!(store.desktop.scroll_x.get() > 0.);
        assert_eq!(store.desktop.blank_text.get()[&id], "review this");
        assert!(store.instances.get().is_empty());
    });
    assert!(
        harness
            .core_mut()
            .component_event(editor, EventKind::SubmitEditing, &draft_event())
    );
    harness.with_agent(move |_| assert_eq!(store.active_target(), Some(Target::Welcome)));
}

#[test]
fn missed_steer_is_editable_only_in_its_original_chat() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install(store);
        (view(), store)
    });
    harness.with_agent(move |_| {
        let mock = crate::agent_bridge::tests::mock_live_instance;
        store.instances.set(vec![
            mock("a", "/agent/8", "/agent/8"),
            mock("b", "/agent/8", "/agent/8"),
        ]);
        store.select_instance("b");
    });
    harness.with_agent(move |_| {
        store.apply_batch(vec![crate::worker::Update::InputEnded {
            key: "a".into(),
            agent: "/agent/8".into(),
            id: "late".into(),
            status: alan_agent_protocol::UiInputStatus::Failed,
            missed_steer: Some("keep this text ".repeat(10)),
        }]);
        assert_eq!(store.parked_count(), 0);
        store.select_instance("a");
    });
    harness.with_agent(move |_| {
        store.draft.set("newer".into());
        store
            .mount_chips
            .set(vec![MountChip::new("/other".into(), false)]);
        assert!(
            store
                .missed_steer_preview()
                .unwrap()
                .starts_with("keep this")
        );
        store.next_draft();
        assert_eq!(store.draft.get(), "keep this text ".repeat(10));
        assert!(store.mount_chips.get().is_empty());
        assert!(store.missed_steer_preview().is_none());
        store.next_draft();
        assert_eq!(store.draft.get(), "newer");
        assert_eq!(store.mount_chips.get().len(), 1);
    });
}

#[test]
fn active_root_alias_preserves_a_previously_saved_concrete_draft() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let alias = Target::Agent("a".into(), "/agent/root".into());
        let pid = Target::Agent("a".into(), "/agent/8".into());
        let d = store.desktop;
        d.owner.set(alias.clone());
        store.draft.set("still typing".into());
        store.restore_draft(
            pid.clone(),
            "!pwd".into(),
            vec![MountChip::new("/project".into(), false)],
        );
        store.rebind(alias.clone(), &pid);
        assert_eq!(store.draft.get(), "still typing");
        assert_eq!(store.parked_count(), 1);
        assert!(!d.drafts.get().contains_key(&alias));
        assert_eq!(d.drafts.get()[&pid].text, "still typing");
        let saved = &d.parked.get()[&pid][0];
        assert_eq!(saved.text, "!pwd");
        assert_eq!(saved.mounts[0].path, std::path::PathBuf::from("/project"));
    });
}

#[test]
fn settings_tile_persists_when_another_tile_is_focused_and_closes_explicitly() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install(store);
        (view(), store)
    });
    let (agent_id, settings_id) = harness.with_agent(move |_| {
        store.open_tile(Target::Agent("boot-1".into(), "/agent/1".into()), false);
        store.open_settings_tab(crate::state::SettingsTab::General);
        let ids = store.desktop.board.with_untracked(|b| {
            (
                b.tiles
                    .iter()
                    .find(|t| matches!(t.target, Target::Agent(..)))
                    .unwrap()
                    .id,
                b.tiles
                    .iter()
                    .find(|t| t.target == Target::Settings)
                    .unwrap()
                    .id,
            )
        });
        assert!(store.settings_open.get_untracked());
        store
            .desktop
            .owner
            .set(Target::Agent("boot-1".into(), "/agent/1".into()));
        assert!(surface::owns_canvas(store, ids.0));
        store.activate(ids.0);
        ids
    });
    harness.with_agent(move |_| {
        assert!(!store.settings_open.get_untracked());
        assert!(
            store
                .desktop
                .board
                .with_untracked(|b| b.tile(settings_id).is_some()),
            "Settings tile must remain on the board when {agent_id:?} is focused"
        );
        store.activate(settings_id);
        assert!(store.settings_open.get_untracked());
        store.settings_open.set(false);
    });
    harness.flush_tasks();
    harness.with_agent(move |_| {
        assert!(
            store
                .desktop
                .board
                .with_untracked(|b| b.tile(settings_id).is_none())
        );
    });
}

#[test]
fn chip_only_draft_confirms_close_and_purges_draft_scopes_on_discard() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        store.new_view();
        let d = store.desktop;
        let id = d.board.get().active.expect("draft tile");
        let draft_scope = crate::canvas::draft_scope_key(id);

        // Attach a large PasteChip with empty `blank_text` plus a history entry.
        store.composer_chips.update(|c| {
            let _ = c.maybe_extract_paste(&draft_scope, "", "line1\nline2\nline3\nline4");
        });
        store
            .prompt_history
            .with(|h| h.record(&draft_scope, "earlier draft"));
        assert!(!d.blank_text.get().contains_key(&id));

        // Closing a chip-only draft must request discard confirmation instead of dropping silently.
        store.close_view(id);
        assert!(d.board.with_untracked(|b| b.tile(id).is_some()));
        assert_eq!(
            store.confirm_action.get_untracked().map(|c| c.title),
            Some("Discard unsent draft?".into())
        );

        // Confirming discard removes the tile and purges `draft:{id}` from chips and history.
        store.accept_confirm();
        assert!(d.board.with_untracked(|b| b.tile(id).is_none()));
        assert!(!store.composer_chips.with(|c| c.has_scope(&draft_scope)));
        assert!(!store.prompt_history.with(|h| h.has_scope(&draft_scope)));
    });
}

#[test]
fn background_work_does_not_pause_an_idle_user_queue() {
    use crate::model::Activity;
    let mut i = crate::agent_bridge::tests::mock_live_instance("boot", "/agent/1", "/agent/1");
    i.snap.observed = Some(std::time::Instant::now());
    i.snap.requests_complete = true;
    i.snap.activity = Activity::Idle;
    i.snap.queue.known = true;
    i.snap.queue.deferred = true;
    let entries = agents_monitor::project_agents(std::slice::from_ref(&i));
    assert_eq!(entries[0].state, agents_monitor::AgentState::Idle);
    assert!(!entries[0].queue_paused);
    i.snap.queue.paused = true;
    assert!(agents_monitor::project_agents(&[i])[0].queue_paused);
}

#[test]
fn attached_root_takes_over_the_placeholder_before_the_first_snapshot() {
    let (mut harness, store) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install(store);
        (view(), store)
    });
    harness.with_agent(move |_| {
        let candidate = crate::agent_bridge::tests::mock_live_instance("a", "", "").candidate;
        store.attach(candidate);
    });
    let (first, width) = harness.with_agent(move |_| {
        let first = store.desktop.active_id().unwrap();
        store.draft.set("continue here".into());
        store.desktop.board.update(|b| b.resize(first, -44.));
        let width = store.scoped_width(first);
        store.apply_batch(vec![crate::worker::Update::Live {
            key: "a".into(),
            agent: "/agent/8".into(),
            epoch: 0,
        }]);
        (first, width)
    });
    harness.with_agent(move |_| {
        assert_eq!(store.desktop.active_id(), Some(first));
        assert_eq!(store.desktop.board.with(|b| b.visible().count()), 1);
        assert_eq!(store.focus_view()["path"], "/agent/8");
        assert_eq!(store.draft.get(), "continue here");
        assert_eq!(store.scoped_width(first), width);
    });
}

// Reproduce A → B → A on a single live Host. No network response is needed
// to render a previously read conversation.
#[test]
fn refocusing_a_read_tile_never_returns_to_connecting() {
    let (mut h, store) = AgentCoreHarness::mount_with(|| (view(), Store::new()));
    h.with_agent(move |_| {
        let mut i = crate::agent_bridge::tests::mock_live_instance("host", "/agent/8", "/agent/8");
        i.snap.messages = crate::model::parse_tape(
            br#"{"kind":"message","role":"user","content":"Root request"}"#,
            10,
        );
        store.instances.set(vec![i]);
        let mut intents = store.record_intents();
        store.open_agent("host".into(), "/agent/8".into());
        let root = store.desktop.active_id().unwrap();
        store.sync_feeds(vec![Target::Agent("host".into(), "/agent/8".into())]);
        store.open_agent("host".into(), "/agent/9".into());
        let child = store.desktop.active_id().unwrap();
        assert_ne!(root, child);
        let snapshot = |agent: &str| {
            let mut snap =
                crate::agent_bridge::tests::mock_live_instance("host", agent, "/agent/8").snap;
            snap.messages = crate::model::parse_tape(
                br#"{"kind":"message","role":"user","content":"Child request"}"#,
                10,
            );
            store.apply_batch(vec![crate::worker::Update::Snapshot {
                key: "host".into(),
                epoch: store.instances.get_untracked()[0].focus_epoch,
                snap: Box::new(snap),
            }]);
        };
        snapshot("/agent/9");
        assert_eq!(store.instances.get()[0].link, crate::state::Link::Live);
        store.activate_at_pointer(root);
        assert_eq!(store.instances.get()[0].link, crate::state::Link::Live);
        while let Ok(intent) = intents.try_recv() {
            assert!(!matches!(intent, crate::worker::Intent::Attach { .. }));
        }
        assert!(
            !launch::connecting(store, root),
            "already live, returning to Root showed Connecting"
        );
        let target = Target::Agent("host".into(), "/agent/8".into());
        assert_eq!(surface::topic(store, &target), "Root request");
    });
}

#[test]
fn monitor_does_not_lose_foreground_or_peer_status_during_focus_transfer() {
    use crate::{
        agent_bridge::tests::mock_live_instance,
        client::Peer,
        model::{Activity, ProcessNode},
    };
    use agents_monitor::{AgentState, project_agents};
    let mut i = mock_live_instance("host", "/agent/8", "/agent/8");
    let now = std::time::Instant::now();
    i.snap.observed = Some(now);
    i.snap.peers_observed = Some(now);
    i.snap.census_complete = true;
    i.snap.requests_complete = true;
    i.snap.activity = Activity::Running;
    for pid in [8, 9, 10] {
        let path = format!("/agent/{pid}");
        i.snap.processes.push(ProcessNode {
            pid,
            agent_path: path.clone(),
            parent_pid: None,
            title: path.clone(),
            status: "running".into(),
        });
        i.snap.peers.push(Peer {
            pending_origin: None,
            observed_node: None,
            path,
            activity: Activity::Running,
            requests_complete: true,
            requests: vec![],
            messages: vec![],
            queue: Default::default(),
            delegation: None,
            external_progress: None,
            continuity: None,
        });
    }
    let check = |i: &Instance| {
        let entries = project_agents(std::slice::from_ref(i));
        assert_eq!(entries.len(), 3);
        assert!(entries.iter().all(|e| e.state == AgentState::Running));
    };
    check(&i);
    let epoch = i.select_agent("/agent/9".into()).unwrap();
    check(&i);
    assert!(!i.snap_current());
    let mut next = i.snap.clone();
    next.agent = "/agent/9".into();
    next.peers.clear();
    next.peers_observed = None;
    i.apply_snapshot(next, epoch);
    check(&i);
    assert_eq!(i.snap.peers_observed, Some(now));
    assert_eq!(i.snap.siblings().count(), 2);
    i.snap.peers_observed = Some(now - std::time::Duration::from_secs(60));
    i.select_agent("/agent/8".into());
    assert_eq!(
        project_agents(&[i])
            .iter()
            .filter(|e| e.state == AgentState::Unknown)
            .count(),
        2
    );
}

#[test]
fn running_composer_steers_by_return_and_primary_press_without_changing_client_access() {
    use crate::{agent_bridge::tests::mock_live_instance, model::Activity, worker::Intent};

    let (mut harness, store) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install(store);
        crate::canvas::register_canvas_controls(store);
        on_host_event("setDraft", move |arg| {
            store.draft.set(arg.as_str().unwrap().to_owned())
        });
        (render(store), store)
    });
    harness.with_agent(move |_| {
        let mut i = mock_live_instance("boot", "/agent/8", "/agent/8");
        i.snap.activity = Activity::Running;
        i.snap.delegation = delegation::parse_control(b"active 7");
        store.instances.set(vec![i]);
        store.select_instance("boot");
    });
    let mut intents = harness.with_agent(move |_| {
        store.draft.set("review this".into());
        store.record_intents()
    });
    let editor = scroll_away_and_press_return(&mut harness, 0.);
    let mut assert_send = |expected: &str, live| {
        assert!(matches!(intents.try_recv(),
            Ok(Intent::Submit { key, agent, body, steer, .. })
              if key == "boot" && agent == "/agent/8" && body == expected && steer == live));
        assert!(intents.try_recv().is_err());
    };
    assert_send("review this", true);
    for (text, primary, steer) in [
        ("and this", "Send now", true),
        ("later", "More actions", false),
        ("!pwd", "Submit Prompt", false),
    ] {
        harness.core_mut().commit();
        harness
            .core_mut()
            .host_event("setDraft", &serde_json::json!(text));
        let core = harness.core_mut();
        let button = core
            .commit()
            .expect("draft rendered")
            .items
            .into_iter()
            .find_map(|item| match item {
                MountItem::ViewProps { id, props }
                    if props.accessibility.label.as_deref() == Some(primary) =>
                {
                    Some(id)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {primary}"));
        assert!(core.component_event(button, EventKind::Press, &EventPayload::None));
        if primary == "More actions" {
            tests::press_text(&mut harness, "Queue", 0, 1);
        }
        assert_send(text, steer);
    }
    harness.with_agent(move |_| store.draft.set("!pwd".into()));
    assert!(
        harness
            .core_mut()
            .component_event(editor, EventKind::SubmitEditing, &draft_event())
    );
    assert_send("!pwd", false);
    harness.with_agent(move |_| {
        store
            .instances
            .update(|i| i[0].snap.agent = "/agent/7".into());
        store.draft.set("stale".into());
    });
    // The editor remains mounted while the new observation is pending.
    // Return reaches it, but stale evidence cannot authorize sending.
    assert!(
        harness
            .core_mut()
            .component_event(editor, EventKind::SubmitEditing, &draft_event())
    );
    assert!(intents.try_recv().is_err());
    harness.with_agent(move |_| {
        assert_eq!(store.draft.get(), "stale");
        assert!(
            store
                .toast
                .get()
                .is_some_and(|(text, _)| text.starts_with("Draft kept."))
        );
    });
}

#[test]
fn reopening_root_by_alias_returns_to_its_editor_even_from_a_child() {
    let (mut harness, store) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install(store);
        (view(), store)
    });
    harness.with_agent(move |_| {
        store
            .instances
            .set(vec![crate::agent_bridge::tests::mock_live_instance(
                "boot", "/agent/8", "/agent/8",
            )]);
        store.select_instance("boot");
    });
    let root = harness.with_agent(move |_| {
        let id = store.desktop.active_id().unwrap();
        store.draft.set("root".into());
        store.open_agent("boot".into(), "/agent/9".into());
        id
    });
    harness.with_agent(move |_| {
        store.draft.set("child".into());
        store.open_agent("boot".into(), "/agent/root".into());
    });
    harness.with_agent(move |_| {
        assert_eq!(store.desktop.active_id(), Some(root));
        assert_eq!(store.draft.get(), "root");
        assert_eq!(
            store.desktop.board.with(|b| b
                .tiles
                .iter()
                .filter(|t| matches!(t.target, Target::Agent(..)))
                .count()),
            2
        );
    });
}
