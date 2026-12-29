use super::*;

#[test]
fn a_first_command_cannot_discard_unsent_attachments() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        store.new_unbound_view();
        let id = store.desktop.active_id().unwrap();
        store.set_draft_project(id, "offline".into());
        let scope = crate::canvas::draft_scope_key(id);
        let to = crate::desktop::point::Recipient::current(store).unwrap();
        store.composer_chips.update(|c| {
            c.add_observation(&scope, "Quote\n{}".into(), "Q".into(), "Q".into(), to)
                .unwrap();
        });
        for command in ["  !pwd", "/model"] {
            store.desktop.blank_text.set([(id, command.into())].into());
            assert!(store.ask_from_view(id).unwrap_err().contains("attachments"));
            assert!(!store.desktop.board.get().tile(id).unwrap().starting);
            assert_eq!(store.desktop.blank_text.get()[&id], command);
            assert!(store.composer_chips.with(|c| c.has_any(&scope)));
        }
    });
}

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
        store.copy_recovery_draft("copied".into());
        let copy = d.active_id().unwrap();
        d.blank_text.update(|m| {
            m.insert(copy, "edited".into());
        });
        assert_eq!(store.copied_drafts(), ["edited"]);
        store.dismiss(copy, true);
        assert!(store.copied_drafts().is_empty());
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
            list.push(crate::state::ScopedWorkstream {
                project_grant_ref: None,
                boot: "canonical".into(),
                agent: "/agent/2".into(),
                dir: std::path::PathBuf::from("/tmp/alpha"),
                posture: "governed".into(),
                project_key: Some("proj-a".into()),
            });
            list.push(crate::state::ScopedWorkstream {
                project_grant_ref: None,
                boot: "canonical".into(),
                agent: "/agent/3".into(),
                dir: std::path::PathBuf::from("/tmp/beta"),
                posture: "governed".into(),
                project_key: Some("proj-b".into()),
            });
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
fn changing_scoped_draft_project_reconciles_scope_to_keep_draft_visible() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let proj_a_scope = crate::desktop::scope::NamespaceScope::Domain {
            host: crate::desktop::scope::HostScope::LocalNative,
            domain: crate::desktop::scope::DomainKey::Project {
                key: "proj-a".into(),
                label: "repo-a".into(),
            },
        };
        store.desktop.scope.set(proj_a_scope.clone());
        store.new_view();
        let id = store.desktop.board.get().active.expect("scoped draft tile");
        store
            .desktop
            .blank_text
            .update(|m| _ = m.insert(id, "Keep this draft visible".into()));
        assert_eq!(store.desktop.scope.get_untracked(), proj_a_scope);

        // Choosing a different project widens scope so the edited draft remains visible.
        store.set_draft_project(id, "proj-b".into());
        assert_eq!(
            store.desktop.scope.get_untracked(),
            crate::desktop::scope::NamespaceScope::All
        );
        let target = store.active_target().expect("active draft");
        assert_eq!(
            target,
            Target::Blank(Environment::Project(
                "proj-b".into(),
                Some(crate::workstation::WorkstationPlacement::LocalHostNative),
            ))
        );
        assert!(crate::desktop::scope::ScopeMatcher::for_store_untracked(store).matches(&target));
        assert_eq!(
            store.desktop.blank_text.get()[&id],
            "Keep this draft visible"
        );

        // Switching a project-scoped draft to Temporary also reconciles scope cleanly.
        let proj_b_scope = crate::desktop::scope::NamespaceScope::Domain {
            host: crate::desktop::scope::HostScope::LocalNative,
            domain: crate::desktop::scope::DomainKey::Project {
                key: "proj-b".into(),
                label: "repo-b".into(),
            },
        };
        store.desktop.scope.set(proj_b_scope);
        store.set_draft_home(id);
        assert_eq!(
            store.desktop.scope.get_untracked(),
            crate::desktop::scope::NamespaceScope::All
        );
        assert_eq!(
            store.active_target(),
            Some(Target::Blank(Environment::Home(Some(
                crate::workstation::WorkstationPlacement::LocalHostNative
            ))))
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
fn new_view_in_unbooted_local_vm_scope_fails_closed_without_host_native_fallback() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        store.workstation.update(|w| {
            w.placement = crate::workstation::WorkstationPlacement::LocalVm;
            w.status = Some(crate::workstation::WorkstationStatusReport {
                backend_available: true,
                state: crate::workstation::WorkstationLifecycleState::Stopped,
                boot_id: None,
                ..Default::default()
            });
        });
        let vm_scope =
            crate::desktop::scope::NamespaceScope::Host(crate::desktop::scope::HostScope::LocalVm);
        store.desktop.scope.set(vm_scope.clone());

        store.new_view();

        assert_eq!(
            store.desktop.scope.get_untracked(),
            vm_scope,
            "Cmd+N in an unbooted Local VM scope must not widen scope to All"
        );
        assert!(
            store.desktop.board.with_untracked(|b| b.tiles.is_empty()),
            "Cmd+N in an unbooted Local VM scope must not create a Host-Native Home draft"
        );
        assert!(store.toast.with_untracked(|t| {
            t.as_ref()
                .is_some_and(|(msg, ok)| !*ok && msg.contains("is not running"))
        }));
    });
}

#[test]
fn unbound_draft_and_vm_temporary_preserve_local_vm_placement_fail_closed() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        // 1. Shift+Cmd+N in All scope inherits global LocalVm placement (fails closed when stopped).
        store.workstation.update(|w| {
            w.placement = crate::workstation::WorkstationPlacement::LocalVm;
            w.status = Some(crate::workstation::WorkstationStatusReport {
                backend_available: true,
                state: crate::workstation::WorkstationLifecycleState::Stopped,
                boot_id: None,
                ..Default::default()
            });
        });
        store
            .desktop
            .scope
            .set(crate::desktop::scope::NamespaceScope::All);
        store.new_unbound_view();
        let unbound_id = store.desktop.board.get().active.expect("unbound draft");
        assert_eq!(
            store.active_target(),
            Some(Target::Blank(Environment::Home(None)))
        );
        assert_eq!(store.draft_placement(&Environment::Home(None)), None);
        store
            .desktop
            .blank_text
            .update(|m| _ = m.insert(unbound_id, "Run in configured VM".into()));
        assert_eq!(store.ask_from_view(unbound_id), Ok(()));
        assert!(
            store.waking_projects.with_untracked(|s| s.is_empty()),
            "unbound draft under LocalVm global placement must fail closed when VM is stopped"
        );
        assert!(store.workstation.with_untracked(|w| {
            w.last_error
                .as_deref()
                .unwrap_or("")
                .contains("is not running")
        }));

        // 2. Selecting "Temporary" inside a VM-pinned draft keeps LocalVm placement even when
        // global workstation placement is LocalHostNative.
        store.workstation.update(|w| {
            w.placement = crate::workstation::WorkstationPlacement::LocalHostNative;
            w.last_error = None;
        });
        store.open_tile(
            Target::Blank(Environment::Project(
                "proj-a".into(),
                Some(crate::workstation::WorkstationPlacement::LocalVm),
            )),
            true,
        );
        let vm_draft_id = store.desktop.board.get().active.expect("vm project draft");
        store.set_draft_home(vm_draft_id);
        assert_eq!(
            store.active_target(),
            Some(Target::Blank(Environment::Home(Some(
                crate::workstation::WorkstationPlacement::LocalVm
            ))))
        );
        store
            .desktop
            .blank_text
            .update(|m| _ = m.insert(vm_draft_id, "Temporary VM chat".into()));
        assert_eq!(store.ask_from_view(vm_draft_id), Ok(()));
        assert!(store.workstation.with_untracked(|w| {
            w.last_error
                .as_deref()
                .unwrap_or("")
                .contains("is not running")
        }));
    });
}

#[test]
fn returning_to_all_namespaces_restores_active_tile_after_closing_scoped_tile() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        store.open_tile(
            Target::Blank(Environment::Project(
                "proj-a".into(),
                Some(crate::workstation::WorkstationPlacement::LocalHostNative),
            )),
            true,
        );
        let id_a = store.desktop.board.get().active.expect("tile a");
        store.open_tile(
            Target::Blank(Environment::Project(
                "proj-b".into(),
                Some(crate::workstation::WorkstationPlacement::LocalHostNative),
            )),
            true,
        );
        let id_b = store.desktop.board.get().active.expect("tile b");

        // Scope to proj-a and close its only tile -> active becomes None while proj-b remains open.
        let scope_a = crate::desktop::scope::NamespaceScope::Domain {
            host: crate::desktop::scope::HostScope::LocalNative,
            domain: crate::desktop::scope::DomainKey::Project {
                key: "proj-a".into(),
                label: "repo-a".into(),
            },
        };
        crate::desktop::scope::select_scope(
            store,
            store.desktop.scope,
            store.desktop.scope_open,
            scope_a,
        );
        assert_eq!(store.desktop.board.get().active, Some(id_a));
        store.dismiss(id_a, false);
        assert_eq!(store.desktop.board.get().active, None);

        // Returning to All Namespaces must restore proj-b as the active tile immediately.
        crate::desktop::scope::select_scope(
            store,
            store.desktop.scope,
            store.desktop.scope_open,
            crate::desktop::scope::NamespaceScope::All,
        );
        assert_eq!(store.desktop.board.get().active, Some(id_b));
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
fn browse_active_from_project_scoped_draft_focuses_project_agent_and_preserves_scope() {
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

        // Canonical host currently focused on Project B (`/agent/3`), while Project A has `/agent/2`.
        let mut canon = mock_live_instance("canonical", "/agent/1", "/agent/3");
        canon.agent = Some("/agent/3".into());
        canon.project_dir = None;
        canon.project_name = Some("Alan".into());
        canon.snap.processes = [2u64, 3]
            .map(|pid| crate::model::ProcessNode {
                pid,
                agent_path: format!("/agent/{pid}"),
                parent_pid: Some(1),
                status: "running".into(),
                title: format!("Agent {pid}"),
            })
            .into();
        store.instances.set(vec![canon]);
        store.scoped_workstreams.with(|list| {
            list.push(crate::state::ScopedWorkstream {
                project_grant_ref: None,
                boot: "canonical".into(),
                agent: "/agent/2".into(),
                dir: std::path::PathBuf::from("/tmp/alpha"),
                posture: "governed".into(),
                project_key: Some("proj-a".into()),
            });
            list.push(crate::state::ScopedWorkstream {
                project_grant_ref: None,
                boot: "canonical".into(),
                agent: "/agent/3".into(),
                dir: std::path::PathBuf::from("/tmp/beta"),
                posture: "governed".into(),
                project_key: Some("proj-b".into()),
            });
        });

        let scope_a = crate::desktop::scope::NamespaceScope::Domain {
            host: crate::desktop::scope::HostScope::LocalNative,
            domain: crate::desktop::scope::DomainKey::Project {
                key: "proj-a".into(),
                label: "alpha".into(),
            },
        };
        store.desktop.scope.set(scope_a.clone());
        store.new_view();
        assert_eq!(
            store.active_target(),
            Some(Target::Blank(Environment::Project(
                "proj-a".into(),
                Some(crate::workstation::WorkstationPlacement::LocalHostNative),
            )))
        );

        let mut rx = store.record_intents();
        store.browse_active("/");

        // Scope must stay on Project A, canonical instance must switch to `/agent/2`,
        // and FocusAgent must precede the Namespace browse intent.
        assert_eq!(store.desktop.scope.get_untracked(), scope_a);
        assert_eq!(
            store.active_target(),
            Some(Target::Namespace("canonical".into()))
        );
        assert_eq!(
            store.instances.with_untracked(|list| list[0].agent_path()),
            "/agent/2"
        );
        let intents: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        let focus_pos = intents.iter().position(|i| {
            matches!(
                i,
                crate::worker::Intent::FocusAgent { key, agent, .. }
                    if key == "canonical" && agent == "/agent/2"
            )
        });
        let ns_pos = intents.iter().position(|i| {
            matches!(
                i,
                crate::worker::Intent::Namespace { key, path, .. }
                    if key == "canonical" && path == "/"
            )
        });
        assert!(
            matches!((focus_pos, ns_pos), (Some(f), Some(n)) if f < n),
            "expected FocusAgent(/agent/2) before Namespace(/), got {intents:?}"
        );
    });
}

#[test]
fn cmd_n_in_attached_remote_peer_scope_blocks_unsubmittable_draft_and_keeps_scope() {
    use crate::agent_bridge::tests::mock_live_instance;
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let mut remote_inst = mock_live_instance("boot-mini", "/agent/1", "/agent/1");
        remote_inst.managed = false;
        remote_inst.project_dir = None;
        remote_inst.project_name = Some("Mac Mini (remote)".into());
        store.instances.set(vec![remote_inst]);
        store.remote.update(|r| {
            r.apply_attach_ready(
                "peer-mini",
                "Mac Mini",
                "boot-mini".into(),
                "lease-1".into(),
                1,
                "/tmp/mini.sock".into(),
            );
        });
        store.open_tile(Target::Agent("boot-mini".into(), "/agent/1".into()), false);

        // 1. Inside an attached remote peer scope, Cmd+N fails closed instead of creating
        // an unsubmittable `Boot(boot-mini)` draft.
        let remote_scope = crate::desktop::scope::NamespaceScope::Host(
            crate::desktop::scope::HostScope::RemotePeer {
                peer_id: "peer-mini".into(),
                label: "Mac Mini".into(),
            },
        );
        store.desktop.scope.set(remote_scope.clone());
        let tiles_before = store.desktop.board.with_untracked(|b| b.tiles.len());
        store.new_view();
        assert_eq!(store.desktop.scope.get_untracked(), remote_scope);
        assert_eq!(
            store.desktop.board.with_untracked(|b| b.tiles.len()),
            tiles_before
        );
        assert!(store.toast.with_untracked(|t| {
            t.as_ref()
                .is_some_and(|(msg, ok)| !*ok && msg.contains("not supported on Mac Mini"))
        }));

        // 2. In All Namespaces while focused on the remote peer, Cmd+N opens a submittable
        // local Home draft instead of an unsubmittable `Boot(boot-mini)` draft.
        store
            .desktop
            .scope
            .set(crate::desktop::scope::NamespaceScope::All);
        store.new_view();
        assert_eq!(
            store.active_target(),
            Some(Target::Blank(Environment::Home(None)))
        );
    });
}

#[test]
fn find_live_scoped_agent_skips_lost_instances_and_exited_agents() {
    use crate::agent_bridge::tests::mock_live_instance;
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let proj_dir = std::path::PathBuf::from("/tmp/alpha");
        store
            .projects
            .set(vec![crate::cli_bridge::ProjectRecordDto {
                project_key: "proj-a".into(),
                canonical_root_path: proj_dir.clone(),
                grant_ref: None,
                counts: Default::default(),
                active_non_archived: 2,
                unread_inbox_count: 0,
                streams: Vec::new(),
            }]);

        let mut live_host = mock_live_instance("boot-live", "/agent/1", "/agent/1");
        live_host.snap.processes = vec![
            crate::model::ProcessNode {
                pid: 2,
                agent_path: "/agent/2".into(),
                parent_pid: Some(1),
                status: "running".into(),
                title: "live".into(),
            },
            crate::model::ProcessNode {
                pid: 3,
                agent_path: "/agent/3".into(),
                parent_pid: Some(1),
                status: "exited".into(),
                title: "exited".into(),
            },
        ];
        let mut lost_host = mock_live_instance("boot-lost", "/agent/1", "/agent/1");
        lost_host.link = Link::Lost("disconnected".into());
        lost_host.snap.processes = vec![crate::model::ProcessNode {
            pid: 4,
            agent_path: "/agent/4".into(),
            parent_pid: Some(1),
            status: "running".into(),
            title: "lost".into(),
        }];
        store.instances.set(vec![live_host, lost_host]);

        // Older live workstream followed by an exited agent and a Link::Lost instance.
        store.scoped_workstreams.with(|list| {
            list.push(crate::state::ScopedWorkstream {
                project_grant_ref: None,
                boot: "boot-live".into(),
                agent: "/agent/2".into(),
                dir: proj_dir.clone(),
                posture: "governed".into(),
                project_key: Some("proj-a".into()),
            });
            list.push(crate::state::ScopedWorkstream {
                project_grant_ref: None,
                boot: "boot-live".into(),
                agent: "/agent/3".into(),
                dir: proj_dir.clone(),
                posture: "governed".into(),
                project_key: Some("proj-a".into()),
            });
            list.push(crate::state::ScopedWorkstream {
                project_grant_ref: None,
                boot: "boot-lost".into(),
                agent: "/agent/4".into(),
                dir: proj_dir.clone(),
                posture: "governed".into(),
                project_key: Some("proj-a".into()),
            });
        });

        assert_eq!(
            crate::desktop::scope::find_live_scoped_agent_for_project(
                store,
                &HostScope::LocalNative,
                "proj-a",
            ),
            Some(("boot-live".into(), "/agent/2".into())),
            "recovery must skip Link::Lost boots and exited agents in favor of older live workstreams"
        );
    });
}

#[test]
fn stopped_and_rebooted_local_vm_tiles_retain_vm_host_ownership() {
    use crate::agent_bridge::tests::mock_live_instance;
    use crate::workstation::{
        WorkstationLifecycleState, WorkstationOperation, WorkstationStatusReport,
    };
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let mut vm_inst = mock_live_instance("boot-vm-1", "/agent/1", "/agent/1");
        vm_inst.link = Link::Lost("vm stopped".into());
        store.instances.set(vec![vm_inst]);

        // Initial running status registers `boot-vm-1`.
        store.workstation.update(|w| {
            let req = w.begin_operation(WorkstationOperation::Boot);
            assert!(w.apply_status_response(
                req,
                WorkstationOperation::Boot,
                Ok(WorkstationStatusReport {
                    backend_available: true,
                    state: WorkstationLifecycleState::Running,
                    boot_id: Some("boot-vm-1".into()),
                    ..Default::default()
                }),
            ));
        });

        let tile = Target::Agent("boot-vm-1".into(), "/agent/1".into());
        let vm_scope = NamespaceScope::Host(HostScope::LocalVm);
        let native_scope = NamespaceScope::Host(HostScope::LocalNative);

        // Stop clears `status.boot_id` -> retained VM tile must stay under LocalVm, NOT LocalNative.
        store.workstation.update(|w| {
            let req = w.begin_operation(WorkstationOperation::Stop);
            assert!(w.apply_status_response(
                req,
                WorkstationOperation::Stop,
                Ok(WorkstationStatusReport {
                    backend_available: true,
                    state: WorkstationLifecycleState::Stopped,
                    boot_id: None,
                    ..Default::default()
                }),
            ));
        });
        assert!(crate::desktop::scope::tile_matches_scope(
            store, &tile, &vm_scope
        ));
        assert!(!crate::desktop::scope::tile_matches_scope(
            store,
            &tile,
            &native_scope
        ));
        assert_eq!(
            crate::desktop::scope::host_badge_for_target(store, &tile).as_deref(),
            Some("Local VM")
        );
        assert_eq!(
            store.draft_placement(&Environment::Boot("boot-vm-1".into())),
            Some(WorkstationPlacement::LocalVm)
        );

        // Rebooting with a fresh `boot-vm-2` keeps BOTH `boot-vm-1` and `boot-vm-2` under LocalVm.
        store.workstation.update(|w| {
            let req = w.begin_operation(WorkstationOperation::Boot);
            assert!(w.apply_status_response(
                req,
                WorkstationOperation::Boot,
                Ok(WorkstationStatusReport {
                    backend_available: true,
                    state: WorkstationLifecycleState::Running,
                    boot_id: Some("boot-vm-2".into()),
                    ..Default::default()
                }),
            ));
        });
        let tile2 = Target::Agent("boot-vm-2".into(), "/agent/1".into());
        assert!(crate::desktop::scope::tile_matches_scope(
            store, &tile, &vm_scope
        ));
        assert!(crate::desktop::scope::tile_matches_scope(
            store, &tile2, &vm_scope
        ));
        assert!(!crate::desktop::scope::tile_matches_scope(
            store,
            &tile,
            &native_scope
        ));
    });
}

#[test]
fn attaching_new_host_for_scoped_project_preserves_project_scope() {
    use crate::agent_bridge::tests::mock_live_instance;
    use crate::cli_bridge::{ProjectCountsDto, ProjectRecordDto};
    use crate::desktop::scope::DomainKey;
    use std::path::PathBuf;
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let project_dir = PathBuf::from("/tmp/alan-scope-attach-proj");
        store.projects.set(vec![ProjectRecordDto {
            project_key: "proj-attach".into(),
            canonical_root_path: project_dir.clone(),
            grant_ref: None,
            counts: ProjectCountsDto::default(),
            active_non_archived: 0,
            unread_inbox_count: 0,
            streams: vec![],
        }]);
        let project_scope = NamespaceScope::Domain {
            host: HostScope::LocalNative,
            domain: DomainKey::Project {
                key: "proj-attach".into(),
                label: "alan-scope-attach-proj".into(),
            },
        };
        store.desktop.scope.set(project_scope.clone());

        // Simulate `spawn_project_host_with_placement` attaching the first canonical host
        // without prematurely calling `select_instance` on `/agent/root`, then registering
        // the scoped workstream and focusing `/agent/2`.
        let candidate = mock_live_instance("boot-fresh", "/agent/root", "/agent/root").candidate;
        store.attach_candidate(candidate, false);
        assert_eq!(store.desktop.scope.get_untracked(), project_scope);

        store.scoped_workstreams.with(|list| {
            list.push(crate::state::ScopedWorkstream {
                project_grant_ref: None,
                boot: "boot-fresh".into(),
                agent: "/agent/2".into(),
                dir: project_dir.clone(),
                posture: "smart".into(),
                project_key: Some("proj-attach".into()),
            });
        });
        store.focus_agent("boot-fresh", "/agent/2".into());
        assert_eq!(store.desktop.scope.get_untracked(), project_scope);
        assert_eq!(
            store.selected_project.get_untracked().as_deref(),
            Some("proj-attach")
        );

        // Explicitly focusing `/agent/root` (Personal) widens out of the project filter to All.
        store.focus_agent("boot-fresh", "/agent/root".into());
        assert_eq!(store.desktop.scope.get_untracked(), NamespaceScope::All);
    });
}
