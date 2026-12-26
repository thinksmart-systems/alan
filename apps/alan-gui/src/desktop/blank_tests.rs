use super::*;

#[test]
fn scope_changes_and_cancelled_setup_never_submit_the_first_task() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        store.new_view();
        let d = store.desktop;
        let id = d.board.get().active.expect("first draft");
        d.blank_text.update(|m| {
            m.insert(id, "!pwd".into());
        });
        store.open_tile(Target::Settings, false);
        let settings = d.board.get().active.expect("connection settings");
        assert_eq!(
            store.ask_from_view(id),
            Err("Select this view before sending".into())
        );
        assert_eq!(d.board.get().active, Some(settings));
        store.activate(id);
        assert_eq!(d.blank_text.get()[&id], "!pwd");
        store.activate(settings);
        store.dismiss(settings, true);
        assert_eq!(d.board.get().active, Some(id));
        store.set_draft_project(id, "project".into());
        assert_eq!(store.focus_view()["environment"]["project_key"], "project");
        assert_eq!(d.blank_text.get()[&id], "!pwd");
        assert!(store.instances.get().is_empty() && store.waking_projects.get().is_empty());
        store.recover_blank("retry".into());
        let restored = d.board.get().active.expect("recovered draft");
        assert_ne!(restored, id);
        assert_eq!(d.blank_text.get()[&restored], "retry");
        assert_eq!(d.blank_text.get()[&id], "!pwd");
    });
}

#[test]
fn choosing_an_open_project_preselects_its_scope_without_sending() {
    use crate::agent_bridge::tests::mock_live_instance;
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        store.new_view();
        let d = store.desktop;
        let id = d.board.get().active.unwrap();
        d.blank_text.update(|m| {
            m.insert(id, "!pwd".into());
        });
        let a = mock_live_instance("a", "/agent/7", "/agent/1");
        let dir = a.project_dir.clone().unwrap();
        let mut b = mock_live_instance("b", "/agent/8", "/agent/2");
        b.project_dir = Some(dir);
        store.instances.set(vec![a, b]);
        store.set_draft_project(id, "project".into());
        assert!(!store.palette_open.get());
        assert_eq!(store.focus_view()["environment"]["project_key"], "project");
        assert_eq!(d.board.get().active, Some(id));
        assert_eq!(d.blank_text.get()[&id], "!pwd");
        assert!(store.waking_projects.get().is_empty());
    });
}

#[test]
fn new_chat_keeps_its_tile_and_finishing_in_the_background_does_not_take_focus() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let d = store.desktop;
        d.board.update(|b| {
            b.open(Target::Agent("old".into(), "/agent/8".into()), false);
        });
        store.new_view();
        let id = d.board.get().active.unwrap();
        assert_eq!(store.focus_view()["environment"]["boot_id"], "old");
        d.blank_text.update(|m| {
            m.insert(id, "!ls".into());
        });
        d.board.update(|b| b.tiles[1].starting = true);
        assert!(store.ask_from_view(id).is_err());
        assert_eq!(store.finish_blank(id, None, None), None);
        assert_eq!(d.blank_text.get()[&id], "!ls");
        let pool = crate::submissions::Selection {
            target: "pools/review".into(),
            effort: None,
        };
        d.set_tile_model(id, Some(pool.clone()));
        d.board.update(|b| b.tiles[1].starting = true);
        store.new_unbound_view();
        let fresh = store.focus_view();
        assert!(fresh["environment"].is_null());
        assert_eq!(
            store.finish_blank(id, Some("new"), Some("/agent/17")),
            Some(("!ls".into(), false))
        );
        assert_eq!(store.finish_blank(id, Some("new"), None), None);
        assert_eq!(d.chat_model("new", "/agent/17"), Some(pool));
        assert_eq!(d.tile_model(None), None);
        assert_eq!(store.focus_view(), fresh);
        let board = d.board.get();
        assert_eq!(board.tiles.len(), 3);
        assert_eq!(board.tiles[0].target.boot(), Some("old"));
        assert_eq!(board.tiles[1].id, id);
        assert_eq!(board.tiles[1].target.boot(), Some("new"));
        assert!(d.blank_text.get().is_empty());
    });
}

#[test]
fn new_views_share_only_an_environment_and_keep_separate_drafts() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let d = store.desktop;
        d.board.update(|b| {
            b.open(Target::Agent("original".into(), "/agent/9".into()), false);
        });
        store.new_view();
        let a = store.focus_view();
        let first = a["tile_id"].as_u64().unwrap();
        assert_eq!(
            a,
            json!({"kind":"blank","tile_id":first,"environment":{"boot_id":"original"}})
        );
        d.blank_text.update(|m| {
            m.insert(first, "!pwd".into());
        });
        store.new_view();
        let second = store.focus_view()["tile_id"].as_u64().unwrap();
        assert_ne!(first, second);
        assert!(store.focused().is_none() && store.selected_project.get().is_none());
        assert!(store.instances.get().is_empty() && store.waking_projects.get().is_empty());
        assert!(store.ask_from_view(first).is_err());
        assert!(store.ask_from_view(second).is_err());
        store.dismiss(second, false);
        assert_eq!(store.focus_view(), a);
        assert!(store.ask_from_view(first).unwrap_err().contains("offline"));
        assert_eq!(d.blank_text.get()[&first], "!pwd");
        store.activate(second);
        store.dismiss(first, true);
        assert!(d.blank_text.get().is_empty());
        store.leave_blank();
        assert_eq!(store.focus_view()["kind"], "home");
    });
}

#[test]
fn pick_project_is_suppressed_during_agent_action() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        assert!(!nsh_ui_sdk::is_agent_action_in_progress());
        store.new_view();
        let id = store.desktop.board.get().active.expect("blank tile");
        nsh_ui_sdk::with_agent_action_guard(|| {
            assert!(nsh_ui_sdk::is_agent_action_in_progress());
            store.pick_project();
            store.pick_project_for(ProjectAction::NewInstance);
            store.pick_project_for(ProjectAction::Draft(id));
        });
        assert!(!nsh_ui_sdk::is_agent_action_in_progress());
        assert!(store.confirm_action.get().is_none());
        assert!(store.selected_project.get().is_none());
        assert!(store.projects.get().is_empty());
        assert!(store.waking_projects.get().is_empty());
        assert!(store.toast.get().is_none());
    });
}

#[test]
fn new_view_from_scoped_project_stays_pinned_after_switching_agents() {
    use crate::agent_bridge::tests::mock_live_instance;
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let proj_a = crate::cli_bridge::ProjectRecordDto {
            project_key: "proj-a".into(),
            canonical_root_path: std::path::PathBuf::from("/tmp/alpha"),
            grant_ref: None,
            counts: Default::default(),
            active_non_archived: 0,
            unread_inbox_count: 0,
            streams: Vec::new(),
        };
        let proj_b = crate::cli_bridge::ProjectRecordDto {
            project_key: "proj-b".into(),
            canonical_root_path: std::path::PathBuf::from("/tmp/beta"),
            grant_ref: None,
            counts: Default::default(),
            active_non_archived: 0,
            unread_inbox_count: 0,
            streams: Vec::new(),
        };
        store.projects.set(vec![proj_a, proj_b]);
        let inst = mock_live_instance("canonical", "/agent/1", "/agent/2");
        store.instances.set(vec![inst]);
        store.scoped_workstreams.with(|list| {
            list.push((
                "canonical".into(),
                "/agent/2".into(),
                std::path::PathBuf::from("/tmp/alpha"),
                "governed".into(),
            ));
            list.push((
                "canonical".into(),
                "/agent/3".into(),
                std::path::PathBuf::from("/tmp/beta"),
                "governed".into(),
            ));
        });
        store.open_tile(Target::Agent("canonical".into(), "/agent/2".into()), true);
        store.new_view();
        let blank_id = store.desktop.board.get().active.expect("blank tile");
        assert_eq!(
            store.focus_view()["environment"],
            json!({"project_key": "proj-a"})
        );
        // Switch the canonical instance to Project B and confirm the blank
        // view created from Project A stays pinned to Project A.
        store.focus_agent("canonical", "/agent/3".into());
        store.activate(blank_id);
        assert_eq!(
            store.focus_view()["environment"],
            json!({"project_key": "proj-a"})
        );
        // Unbound ephemeral scoped Agents preserve Home identity on Command-N.
        store
            .ephemeral_scoped_agents
            .with(|list| list.push(("canonical".into(), "/agent/4".into())));
        store.open_tile(Target::Agent("canonical".into(), "/agent/4".into()), true);
        store.new_view();
        assert_eq!(store.focus_view()["environment"], Value::Null);
        // Project-backed ephemeral Agents still preserve their project binding.
        store
            .ephemeral_scoped_agents
            .with(|list| list.push(("canonical".into(), "/agent/2".into())));
        store.open_tile(Target::Agent("canonical".into(), "/agent/2".into()), true);
        store.new_view();
        assert_eq!(
            store.focus_view()["environment"],
            json!({"project_key": "proj-a"})
        );
    });
}

#[test]
fn draft_project_toggle_and_mount_forwarding_preserve_staged_mounts() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        store.new_view();
        let id = store.desktop.board.get().active.expect("draft tile");
        store.set_draft_project(id, "proj-a".into());
        assert_eq!(store.focus_view()["environment"]["project_key"], "proj-a");
        store.set_draft_home(id);
        assert!(store.focus_view()["environment"].is_null());

        store.add_mount_chip(std::path::PathBuf::from("/tmp/notes"), false);
        assert_eq!(store.mount_chips.get().len(), 1);
        let taken = store.take_draft_mounts();
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].path, std::path::PathBuf::from("/tmp/notes"));
        assert!(store.mount_chips.get().is_empty());
        assert_eq!(
            crate::canvas::decode_file_url("file:///tmp/my%20docs/"),
            Some(std::path::PathBuf::from("/tmp/my docs"))
        );
    });
}

#[test]
fn draft_editor_shortcuts_require_input_focus_to_avoid_popover_collisions() {
    use crate::host_runner::Posture;
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        store.new_view();
        let d = store.desktop;
        let id = d.board.get().active.expect("draft tile");
        let scope = crate::canvas::draft_scope_key(id);
        store
            .prompt_history
            .with(|h| h.record(&scope, "previous prompt"));
        store.default_posture.set(Posture::Governed);

        // Unfocused (e.g., Model Picker search input focused): Shift+Tab and ArrowUp/Down are ignored.
        assert!(!handle_draft_editor_shortcut(store, id, false, "shift+tab"));
        assert!(!handle_draft_editor_shortcut(store, id, false, "ArrowUp"));
        assert!(!handle_draft_editor_shortcut(store, id, false, "ArrowDown"));
        assert_eq!(store.default_posture.get_untracked(), Posture::Governed);
        assert!(!d.blank_text.get().contains_key(&id));

        // Focused on the draft input: Shift+Tab cycles posture and ArrowUp/ArrowDown recall history.
        assert!(handle_draft_editor_shortcut(store, id, true, "shift+tab"));
        assert_eq!(store.default_posture.get_untracked(), Posture::Smart);
        assert!(handle_draft_editor_shortcut(store, id, true, "ArrowUp"));
        assert_eq!(
            d.blank_text.get().get(&id).map(String::as_str),
            Some("previous prompt")
        );
        assert!(handle_draft_editor_shortcut(store, id, true, "ArrowDown"));
        assert_eq!(d.blank_text.get().get(&id).map(String::as_str), Some(""));
    });
}

#[test]
fn finish_blank_migrates_prompt_history_and_drops_draft_chip_scope() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        store.new_view();
        let d = store.desktop;
        let id = d.board.get().active.expect("draft tile");
        let draft_scope = crate::canvas::draft_scope_key(id);
        store.composer_chips.update(|c| {
            let _ = c.maybe_extract_paste(&draft_scope, "", "1\n2\n3\n4");
        });
        store
            .prompt_history
            .with(|h| h.record(&draft_scope, "inspect kernel lock discipline"));
        d.blank_text.update(|m| {
            m.insert(id, "inspect kernel lock discipline".into());
        });
        d.board.update(|b| {
            if let Some(t) = b.tiles.iter_mut().find(|t| t.id == id) {
                t.starting = true;
            }
        });

        // Failed startup keeps draft scopes intact for retry.
        assert_eq!(store.finish_blank(id, None, None), None);
        assert!(store.composer_chips.with(|c| c.has_scope(&draft_scope)));
        assert!(store.prompt_history.with(|h| h.has_scope(&draft_scope)));

        // Successful conversion migrates history to `agent:{boot}:{path}` and drops `draft:{id}`.
        d.board.update(|b| {
            if let Some(t) = b.tiles.iter_mut().find(|t| t.id == id) {
                t.starting = true;
            }
        });
        assert_eq!(
            store.finish_blank(id, Some("boot-9"), Some("/agent/17")),
            Some(("inspect kernel lock discipline".into(), true))
        );
        assert!(!store.composer_chips.with(|c| c.has_scope(&draft_scope)));
        assert!(!store.prompt_history.with(|h| h.has_scope(&draft_scope)));
        assert_eq!(
            store
                .prompt_history
                .with(|h| h.step_up("agent:boot-9:/agent/17", ""))
                .as_deref(),
            Some("inspect kernel lock discipline")
        );
    });
}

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
        let mock = crate::agent_bridge::tests::mock_live_instance("boot", "/agent/9", "/agent/1");
        let (_, focus) = store
            .finish_blank(id, Some("boot"), Some("/agent/9"))
            .unwrap();
        assert!(focus);
        store.attach_instance(mock.candidate, false);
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

/// Submit through the same blank-to-scoped launch path as the composer.
#[test]
#[ignore = "requires an isolated canonical Host and a loopback provider"]
fn product_launch_through_first_reply() -> anyhow::Result<()> {
    use std::time::{Duration, Instant};
    let home = std::path::PathBuf::from(std::env::var("ALAN_LAUNCH_FIXTURE")?);
    assert_eq!(std::env::var_os("HOME").as_deref(), Some(home.as_os_str()));
    let boot = std::env::var("ALAN_FIXTURE_BOOT")?;
    let runtime = home.join("Library/Application Support/Alan/run");
    let candidate =
        crate::discovery::inspect_live(&runtime).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    assert_eq!(candidate.status.boot_id, boot);
    // Suppress auto-open. A user-created blank should be the only active tile.
    crate::attach_on_launch(runtime);
    let rt = tokio::runtime::Runtime::new()?;
    let _guard = rt.enter();
    let (mut h, (store, screen)) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        crate::agent_bridge::install_agent_bridge(store);
        crate::desktop::install(store);
        store.start();
        let screen = element_ref();
        (
            crate::desktop::render(store).element_ref(&screen),
            (store, screen),
        )
    });
    let id = h.with_agent(move |_| {
        store.new_unbound_view();
        let d = store.desktop;
        let id = d.board.get().active.unwrap();
        d.blank_text.update(|m| {
            m.insert(id, "launch-probe".to_string());
        });
        store.ask_from_view(id).unwrap();
        id
    });
    let deadline = Instant::now() + Duration::from_secs(50);
    loop {
        let panel = screen;
        let text = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
        let got = text.clone();
        h.with_agent(move |_| {
            let board = store.desktop.board.get();
            assert_eq!(board.visible().count(), 1);
            assert_eq!(board.active, Some(id));
            let future = panel.text_content();
            drop(spawn(async move {
                got.replace(future.await);
            }));
        });
        h.flush_tasks();
        let text = text.borrow();
        assert!(
            text.contains("launch-probe") && !text.contains("No messages yet"),
            "{text}"
        );
        if text.contains("reply-received") {
            assert_eq!(h.with_agent(move |_| store.focus.get()), Some(boot));
            std::fs::write(home.join("launch-confirmed"), "ok")?;
            return Ok(());
        }
        assert!(Instant::now() < deadline, "missing first response: {text}");
        std::thread::sleep(Duration::from_millis(15));
    }
}
