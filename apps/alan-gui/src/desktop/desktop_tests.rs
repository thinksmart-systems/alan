use super::*;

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
        d.rebind(alias, &pid);
        assert_eq!(store.draft.get(), "still typing");
        assert_eq!(store.parked_count(), 1);
        assert!(!d.drafts.get().contains_key(&pid));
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
