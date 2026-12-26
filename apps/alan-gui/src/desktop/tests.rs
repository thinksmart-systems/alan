use super::*;
use crate::{
    agent_bridge::tests::mock_live_instance,
    model::{PendingRequest, ProcessNode},
    state::Instance,
    workstation::WorkstationStatusReport,
};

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

fn live_root_instance(boot: &str, label: &str) -> Instance {
    let mut i = mock_live_instance(boot, "/agent/1", "/agent/1");
    i.project_name = Some(label.into());
    i.snap.observed = Some(std::time::Instant::now());
    i.snap.peers_observed = Some(std::time::Instant::now());
    i.snap.requests_complete = true;
    i.snap.processes = vec![ProcessNode {
        pid: 1,
        agent_path: "/agent/1".into(),
        parent_pid: None,
        title: "Root".into(),
        status: "running".into(),
    }];
    i
}

#[test]
fn scope_filters_board_and_dock_geometry_non_destructively_and_preserves_drafts() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install(store);
        (view(), store)
    });
    harness.with_agent(move |_| {
        let local_a = live_root_instance("boot-a", "alpha");
        let local_b = live_root_instance("boot-b", "beta");
        let vm = live_root_instance("boot-vm", "Local VM");
        store.instances.set(vec![local_a, local_b, vm]);
        store.workstation.update(|w| {
            w.status = Some(WorkstationStatusReport {
                boot_id: Some("boot-vm".into()),
                ..Default::default()
            });
        });

        store.open_tile(Target::Agent("boot-a".into(), "/agent/1".into()), false);
        let id_a = store.desktop.active_id().expect("tile a");
        store.draft.set("unsent alpha draft".into());

        store.open_tile(Target::Agent("boot-b".into(), "/agent/1".into()), false);
        let id_b = store.desktop.active_id().expect("tile b");
        store.restore_draft(
            Target::Agent("boot-b".into(), "/agent/1".into()),
            "unsent beta draft".into(),
            vec![],
        );

        store.new_unbound_view();
        let blank_id = store.desktop.active_id().expect("blank tile");
        store.desktop.blank_text.update(|m| {
            m.insert(blank_id, "unsent blank".into());
        });

        store.open_tile(Target::Agent("boot-vm".into(), "/agent/1".into()), false);
        let id_vm = store.desktop.active_id().expect("tile vm");
        store.open_settings_tab(crate::state::SettingsTab::General);
        let settings_id = store.desktop.active_id().expect("settings");

        // In All scope: 5 visible tiles -> scrolls beyond viewport, half-width tiles.
        let vp = store.desktop.board.with_untracked(|b| b.viewport);
        let gap = store.desktop.board.with_untracked(|b| b.gap());
        assert!(store.scoped_has_multiple());
        assert!(store.scoped_extent(false) > vp);
        assert!(store.scoped_width(id_vm) < vp - 2. * gap);

        // Scope to LocalVm: Settings stays reachable alongside VM tile, local tiles are hidden non-destructively.
        store
            .desktop
            .scope
            .set(scope::NamespaceScope::Host(scope::HostScope::LocalVm));
        assert!(store.scoped_has_multiple());
        assert_eq!(store.scoped_extent(false), vp);

        // Close Settings -> only VM tile remains visible in LocalVm scope, expanding to full width.
        store.dismiss(settings_id, true);
        assert!(!store.scoped_has_multiple());
        assert_eq!(store.scoped_width(id_vm), vp - 2. * gap);
        assert_eq!(store.scoped_extent(false), vp);

        // Dock viewport spans the single matching tile; step stays strictly inside LocalVm scope.
        let matcher = scope::ScopeMatcher::for_store_untracked(store);
        let dock_vp = store.desktop.board.with_untracked(|b| {
            b.dock_viewport_where(0., 600., matcher.is_filtered(), |t| {
                matcher.matches(&t.target)
            })
        });
        assert_eq!(dock_vp, Some((0., 600.)));
        store.step(1);
        assert_eq!(store.desktop.active_id(), Some(id_vm));
        store.step(-1);
        assert_eq!(store.desktop.active_id(), Some(id_vm));

        // Hiding the only VM tile leaves board.active == None (never jumps to out-of-scope tiles).
        store.dismiss(id_vm, false);
        assert_eq!(store.desktop.active_id(), None);
        let dock_vp_empty = store.desktop.board.with_untracked(|b| {
            b.dock_viewport_where(0., 600., matcher.is_filtered(), |t| {
                matcher.matches(&t.target)
            })
        });
        assert_eq!(dock_vp_empty, None);

        // Local tiles and their drafts remained untouched the whole time.
        assert!(store.desktop.board.with_untracked(|b| {
            b.tile(id_a).is_some() && b.tile(id_b).is_some() && b.tile(blank_id).is_some()
        }));
        assert_eq!(store.desktop.blank_text.get()[&blank_id], "unsent blank");

        // Widening back to All restores full multi-tile layout and all drafts.
        store.desktop.scope.set(scope::NamespaceScope::All);
        assert!(store.scoped_has_multiple());
        assert!(store.scoped_extent(false) > vp);
        store.activate(id_a);
        assert_eq!(store.desktop.active_id(), Some(id_a));
    });
}

#[test]
fn all_scope_host_badges_and_explicit_navigation_widens_scope() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install(store);
        (view(), store)
    });
    harness.with_agent(move |_| {
        let mut rx = store.record_intents();
        let local = live_root_instance("boot-local", "alan");
        let vm = live_root_instance("boot-vm", "Local VM");
        let mut remote = live_root_instance("boot-remote", "Mac Mini");
        remote.snap.requests.push(PendingRequest::from_files(
            "req-1",
            "confirmation",
            "Run cargo test?",
            "",
        ));
        store.instances.set(vec![local, vm, remote]);
        store.workstation.update(|w| {
            w.status = Some(WorkstationStatusReport {
                boot_id: Some("boot-vm".into()),
                ..Default::default()
            });
        });
        store.remote.update(|r| {
            r.apply_attach_ready(
                "peer-mini",
                "Mac Mini",
                "boot-remote".into(),
                "lease-1".into(),
                1,
                "/tmp/mini.sock".into(),
            );
        });

        // Host badges appear ONLY on non-local-native tiles.
        assert_eq!(
            scope::host_badge_for_target(
                store,
                &Target::Agent("boot-local".into(), "/agent/1".into())
            ),
            None
        );
        assert_eq!(scope::host_badge_for_target(store, &Target::Settings), None);
        assert_eq!(
            scope::host_badge_for_target(store, &Target::Blank(layout::Environment::Home(None))),
            None
        );
        assert_eq!(
            scope::host_badge_for_target(
                store,
                &Target::Agent("boot-vm".into(), "/agent/1".into())
            )
            .as_deref(),
            Some("Local VM")
        );
        assert_eq!(
            scope::host_badge_for_target(store, &Target::Namespace("boot-remote".into()))
                .as_deref(),
            Some("Mac Mini")
        );

        // Scope to LocalVm: ⌘N and ⌘⇧B target LocalVm even if local was focused previously.
        store.open_tile(Target::Agent("boot-local".into(), "/agent/1".into()), false);
        store
            .desktop
            .scope
            .set(scope::NamespaceScope::Host(scope::HostScope::LocalVm));
        assert_eq!(
            store.new_environment(),
            Ok(layout::Environment::Home(Some(
                crate::workstation::WorkstationPlacement::LocalVm
            )))
        );
        store.browse_active("/");
        assert!(matches!(
            rx.try_recv(),
            Ok(crate::worker::Intent::Namespace { ref key, ref path, .. })
                if key == "boot-vm" && path == "/"
        ));
        assert_eq!(
            store.desktop.scope.get_untracked(),
            scope::NamespaceScope::Host(scope::HostScope::LocalVm)
        );

        // Jump to an out-of-scope remote Yield closes Island drawer & widens scope to All.
        store.open_agents_monitor();
        assert!(store.desktop.agents_monitor.get_untracked());
        let att = store.attention().into_iter().next().expect("remote yield");
        store.jump_to_yield(&att);
        assert!(!store.desktop.agents_monitor.get_untracked());
        assert_eq!(
            store.desktop.scope.get_untracked(),
            scope::NamespaceScope::All
        );
        assert_eq!(store.focus.get_untracked().as_deref(), Some("boot-remote"));

        // reveal_process from Island Drawer targeting an out-of-scope boot also widens scope.
        store
            .desktop
            .scope
            .set(scope::NamespaceScope::Host(scope::HostScope::LocalVm));
        store.reveal_process("boot-local", "/agent/1");
        assert_eq!(
            store.desktop.scope.get_untracked(),
            scope::NamespaceScope::All
        );
        assert_eq!(store.focus.get_untracked().as_deref(), Some("boot-local"));
    });
}

#[test]
fn dynamic_island_remains_global_and_surfaces_out_of_scope_yields() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install(store);
        let _ = crate::agent_bridge::install_agent_bridge(store);
        let root = view()
            .child(bar(store))
            .child(island::island_overlay(store))
            .child(scope::switcher_popover(
                store,
                store.desktop.scope,
                store.desktop.scope_open,
            ));
        (root, store)
    });
    harness.with_agent(move |_| {
        let mut local = live_root_instance("boot-local", "alan");
        local.snap.requests.push(PendingRequest::from_files(
            "req-local",
            "confirmation",
            "Approve local command?",
            "",
        ));
        let vm = live_root_instance("boot-vm", "Local VM");
        store.instances.set(vec![local, vm]);
        store.workstation.update(|w| {
            w.status = Some(WorkstationStatusReport {
                boot_id: Some("boot-vm".into()),
                ..Default::default()
            });
        });

        // Focused on boot-local in All scope: Yield is inline, so background_attention is empty.
        store.open_tile(Target::Agent("boot-local".into(), "/agent/1".into()), false);
        assert!(!store.stage_obscured());
        assert!(store.background_attention().is_empty());

        // Switch scope to LocalVm: boot-local is filtered off-screen, so its Yield surfaces globally.
        store
            .desktop
            .scope
            .set(scope::NamespaceScope::Host(scope::HostScope::LocalVm));
        assert!(store.stage_obscured());
        assert_eq!(store.background_attention().len(), 1);

        let summary = store
            .instances
            .with_untracked(|list| agents_monitor::summarize(list));
        assert_eq!(
            island::classify_island_state(summary),
            island::IslandVisualState::NeedsYou {
                needs_you: 1,
                running: 0,
                held_or_paused: 0,
            }
        );
    });
}

#[test]
fn escape_lifo_dismisses_menu_palette_scope_island_yield_in_order() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        let _ = crate::agent_bridge::install_agent_bridge(store);
        (view(), store)
    });
    harness.with_agent(move |_| {
        // scope_open blocks desktop shortcuts on its own.
        assert!(!store.desktop_shortcuts_blocked());
        store.desktop.scope_open.set(true);
        assert!(store.desktop_shortcuts_blocked());

        // Opening agents monitor / update popover closes scope_open cleanly.
        store.open_agents_monitor();
        assert!(!store.desktop.scope_open.get_untracked());
        assert!(store.desktop.agents_monitor.get_untracked());
        store.open_update_popover();
        assert!(!store.desktop.agents_monitor.get_untracked());
        assert_eq!(store.desktop.menu.get_untracked(), Some("Update"));

        // Stack all overlays and verify strict LIFO Esc cascade.
        store.yield_inspect_open.set(true);
        store.desktop.agents_monitor.set(true);
        store.desktop.scope_open.set(true);
        store.palette_open.set(true);
        store.desktop.menu.set(Some("Alan"));

        crate::handle_escape(store);
        assert!(store.desktop.menu.get_untracked().is_none());
        assert!(store.palette_open.get_untracked());

        crate::handle_escape(store);
        assert!(!store.palette_open.get_untracked());
        assert!(store.desktop.scope_open.get_untracked());

        crate::handle_escape(store);
        assert!(!store.desktop.scope_open.get_untracked());
        assert!(store.desktop.agents_monitor.get_untracked());

        crate::handle_escape(store);
        assert!(!store.desktop.agents_monitor.get_untracked());
        assert!(store.yield_inspect_open.get_untracked());

        crate::handle_escape(store);
        assert!(!store.yield_inspect_open.get_untracked());
    });
}

#[test]
fn three_zone_system_bar_and_files_rename_preserve_contracts() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        let _ = crate::agent_bridge::install_agent_bridge(store);
        let root = view()
            .child(bar(store))
            .child(render(store))
            .child(island::island_overlay(store))
            .child(scope::switcher_popover(
                store,
                store.desktop.scope,
                store.desktop.scope_open,
            ));
        (root, store)
    });
    harness.with_agent(move |_| {
        store.window_width.set(820.0);
        let inst = live_root_instance("boot-1", "alan");
        store.instances.set(vec![inst]);
        store.select_instance("boot-1");

        // User-facing Files rename in tile topic and Quick Open palette.
        assert_eq!(
            surface::topic(store, &Target::Namespace("boot-1".into())),
            "Files"
        );
        let palette_items = crate::palette::items(store);
        assert!(
            palette_items.iter().any(|i| i.label == "Files"
                && i.command == crate::palette::Command::Namespace("/".into()))
        );
        assert!(!palette_items.iter().any(|i| i.label == "Namespace"
            && i.command == crate::palette::Command::Namespace("/".into())));
    });
}

#[test]
fn opening_settings_palette_delegate_files_or_mount_picker_closes_island_drawer() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install(store);
        (view(), store)
    });
    harness.with_agent(move |_| {
        let inst = live_root_instance("boot-1", "alan");
        store.instances.set(vec![inst]);
        store.select_instance("boot-1");

        // Opening Settings closes Island Drawer.
        store.open_agents_monitor();
        assert!(store.desktop.agents_monitor.get_untracked());
        store.open_settings();
        assert!(!store.desktop.agents_monitor.get_untracked());

        // Opening Quick Open (open_palette & quick) closes Island Drawer.
        store.open_agents_monitor();
        store.open_palette();
        assert!(!store.desktop.agents_monitor.get_untracked());
        store.close_palette();

        store.open_agents_monitor();
        store.quick("Agent");
        assert!(!store.desktop.agents_monitor.get_untracked());
        store.close_palette();

        // Opening Delegate closes Island Drawer.
        store.open_agents_monitor();
        store.delegate();
        assert!(!store.desktop.agents_monitor.get_untracked());
        store.desktop.delegation.set(false);

        // Opening Files (browse_active) closes Island Drawer.
        store.open_agents_monitor();
        store.browse_active("/");
        assert!(!store.desktop.agents_monitor.get_untracked());

        // Opening Mount Picker closes Island Drawer and Scope Switcher.
        store.open_agents_monitor();
        store.open_mount_picker();
        assert!(!store.desktop.agents_monitor.get_untracked());
        store.close_mount_picker();
    });
}

#[test]
fn desktop_scope_and_island_disclosures_toggle_on_channel_a_and_deny_channel_b() {
    use crate::agent_bridge::{dispatch_external_ipc_request, ids};
    use crate::control_ipc::dispatch_viewport_ipc_request;
    use nsh_ui_sdk::nsh_ui_agent::{AgentSnapshotOptions, IpcRequest};
    use serde_json::json;

    let (mut harness, (store, registry)) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install(store);
        let registry = crate::agent_bridge::install_agent_bridge(store);
        (view(), (store, registry))
    });
    harness.with_agent(move |_| {
        let mut inst = live_root_instance("boot-1", "alan");
        inst.snap.activity = crate::model::Activity::Running;
        store.instances.set(vec![inst]);

        // Snapshot exposes both disclosures with live read-only telemetry.
        let snap = registry.snapshot(&AgentSnapshotOptions {
            include_off_page: Some(true),
            limit: Some(0),
            ..Default::default()
        });
        let scope_ctrl = snap
            .iter()
            .find(|c| {
                c.state.get("id").and_then(serde_json::Value::as_str)
                    == Some(ids::DESKTOP_SCOPE_OPEN)
            })
            .expect("scope disclosure registered");
        assert_eq!(scope_ctrl.state.get("scope_kind"), Some(&json!("all")));
        assert_eq!(
            scope_ctrl.state.get("scope_label"),
            Some(&json!("All Namespaces"))
        );

        let island_ctrl = snap
            .iter()
            .find(|c| {
                c.state.get("id").and_then(serde_json::Value::as_str)
                    == Some(ids::DESKTOP_ISLAND_DRAWER)
            })
            .expect("island disclosure registered");
        assert_eq!(
            island_ctrl.state.get("visual_state"),
            Some(&json!("active"))
        );
        assert_eq!(island_ctrl.state.get("running"), Some(&json!(1)));
        assert_eq!(island_ctrl.state.get("live"), Some(&json!(1)));

        // Channel A toggles both disclosures with mutual exclusion.
        let open_scope = dispatch_external_ipc_request(
            &registry,
            &IpcRequest::new(
                "ch-a-1",
                "act",
                json!({ "steps": [{ "ref": ids::DESKTOP_SCOPE_OPEN, "action": "setOpen", "args": [true] }] }),
            ),
        );
        assert!(open_scope.ok, "Channel A scope open failed: {open_scope:?}");
        assert!(store.desktop.scope_open.get_untracked());

        let open_island = dispatch_external_ipc_request(
            &registry,
            &IpcRequest::new(
                "ch-a-2",
                "act",
                json!({ "steps": [{ "ref": ids::DESKTOP_ISLAND_DRAWER, "action": "setOpen", "args": [true] }] }),
            ),
        );
        assert!(
            open_island.ok,
            "Channel A island open failed: {open_island:?}"
        );
        assert!(store.desktop.agents_monitor.get_untracked());
        assert!(!store.desktop.scope_open.get_untracked());

        let close_island = dispatch_external_ipc_request(
            &registry,
            &IpcRequest::new(
                "ch-a-3",
                "act",
                json!({ "steps": [{ "ref": ids::DESKTOP_ISLAND_DRAWER, "action": "setOpen", "args": [false] }] }),
            ),
        );
        assert!(close_island.ok);
        assert!(!store.desktop.agents_monitor.get_untracked());

        // Channel B strictly denies both desktop disclosures and files ask destinations.
        for control_id in [
            ids::DESKTOP_SCOPE_OPEN,
            ids::DESKTOP_ISLAND_DRAWER,
            ids::FILES_ASK_DESTINATIONS,
        ] {
            let denied = dispatch_viewport_ipc_request(
                &registry,
                &IpcRequest::new(
                    "ch-b-deny",
                    "act",
                    json!({ "steps": [{ "ref": control_id, "action": "setOpen", "args": [true] }] }),
                ),
            );
            let denied_ok = denied
                .result
                .as_ref()
                .and_then(|v| v.get("ok"))
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            assert!(
                !denied.ok || !denied_ok,
                "Channel B must deny {control_id}: {denied:?}"
            );
        }
        assert!(!store.desktop.scope_open.get_untracked());
        assert!(!store.desktop.agents_monitor.get_untracked());
    });
}

#[test]
fn canonical_host_focused_project_child_never_reclassifies_personal_root() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let proj_dir = std::path::PathBuf::from("/tmp/alan-codex-cadio");
        store
            .projects
            .set(vec![crate::cli_bridge::ProjectRecordDto {
                project_key: "proj-cadio".into(),
                canonical_root_path: proj_dir.clone(),
                grant_ref: None,
                counts: Default::default(),
                active_non_archived: 1,
                unread_inbox_count: 0,
                streams: vec![],
            }]);
        let mut canon = live_root_instance("boot-canon", "Alan");
        canon.candidate.runtime_dir =
            crate::discovery::canonical_runtime_dir().expect("canonical runtime dir");
        canon.project_dir = None;
        canon.snap.agent = "/agent/42".into();
        canon.agent = Some("/agent/42".into());
        store.instances.set(vec![canon]);
        store.scoped_workstreams.with(|list| {
            list.push((
                "boot-canon".into(),
                "/agent/42".into(),
                proj_dir.clone(),
                "governed".into(),
            ));
        });

        let root_tile = Target::Agent("boot-canon".into(), "/agent/root".into());
        let child_tile = Target::Agent("boot-canon".into(), "/agent/42".into());
        let personal_scope = scope::NamespaceScope::Domain {
            host: scope::HostScope::LocalNative,
            domain: scope::DomainKey::Personal,
        };
        let cadio_scope = scope::NamespaceScope::Domain {
            host: scope::HostScope::LocalNative,
            domain: scope::DomainKey::Project {
                key: "proj-cadio".into(),
                label: "cadio".into(),
            },
        };

        assert!(
            scope::tile_matches_scope(store, &root_tile, &personal_scope),
            "canonical Personal root must stay in Personal even when a project child is focused"
        );
        assert!(
            !scope::tile_matches_scope(store, &root_tile, &cadio_scope),
            "canonical Personal root must not move into the focused child's project filter"
        );
        assert!(scope::tile_matches_scope(store, &child_tile, &cadio_scope));
        assert!(!scope::tile_matches_scope(
            store,
            &child_tile,
            &personal_scope
        ));
    });
}

#[test]
fn local_vm_project_draft_preserves_scope_and_enforces_vm_placement_on_submit() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let proj_dir = std::path::PathBuf::from("/tmp/alan-codex-vm-proj");
        store
            .projects
            .set(vec![crate::cli_bridge::ProjectRecordDto {
                project_key: "proj-alan".into(),
                canonical_root_path: proj_dir,
                grant_ref: None,
                counts: Default::default(),
                active_non_archived: 0,
                unread_inbox_count: 0,
                streams: vec![],
            }]);
        // Global placement stays Local Host-Native while VM is stopped.
        store.workstation.update(|w| {
            w.placement = crate::workstation::WorkstationPlacement::LocalHostNative;
            w.status = Some(WorkstationStatusReport {
                backend_available: true,
                state: crate::workstation::WorkstationLifecycleState::Stopped,
                boot_id: Some("boot-vm".into()),
                ..Default::default()
            });
        });
        let vm_scope = scope::NamespaceScope::Domain {
            host: scope::HostScope::LocalVm,
            domain: scope::DomainKey::Project {
                key: "proj-alan".into(),
                label: "alan".into(),
            },
        };
        store.desktop.scope.set(vm_scope.clone());

        // Cmd+N preserves the Local VM project scope and tags the new draft with the VM host.
        store.new_view();
        assert_eq!(
            store.desktop.scope.get_untracked(),
            vm_scope,
            "creating a draft inside a Local VM project scope must not reset scope to All"
        );
        let vm_env = layout::Environment::Project(
            "proj-alan".into(),
            Some(crate::workstation::WorkstationPlacement::LocalVm),
        );
        assert_eq!(store.active_target(), Some(Target::Blank(vm_env.clone())));
        assert_eq!(
            scope::host_badge_for_target(store, &Target::Blank(vm_env)).as_deref(),
            Some("Local VM")
        );

        // Submitting that VM-scoped draft must honor the VM host (failing closed because VM is
        // stopped) rather than falling back to the global LocalHostNative placement setting.
        let id = store.desktop.active_id().expect("active vm draft tile");
        store
            .desktop
            .blank_text
            .update(|m| _ = m.insert(id, "Inspect VM workspace".into()));
        assert_eq!(store.ask_from_view(id), Ok(()));
        assert!(
            store.waking_projects.with_untracked(|s| s.is_empty()),
            "stopped VM draft must fail closed and never launch on Host-Native"
        );
        assert!(store.workstation.with_untracked(|w| {
            w.last_error
                .as_deref()
                .unwrap_or("")
                .contains("is not running")
        }));
    });
}

#[test]
fn host_native_scoped_draft_preserves_host_native_placement_when_global_is_local_vm() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let proj_dir = std::path::PathBuf::from("/tmp/alan-codex-native-proj");
        store
            .projects
            .set(vec![crate::cli_bridge::ProjectRecordDto {
                project_key: "proj-alan".into(),
                canonical_root_path: proj_dir.clone(),
                grant_ref: None,
                counts: Default::default(),
                active_non_archived: 0,
                unread_inbox_count: 0,
                streams: vec![],
            }]);
        // Global placement is Local VM while VM is stopped.
        store.workstation.update(|w| {
            w.placement = crate::workstation::WorkstationPlacement::LocalVm;
            w.status = Some(WorkstationStatusReport {
                backend_available: true,
                state: crate::workstation::WorkstationLifecycleState::Stopped,
                boot_id: Some("boot-vm".into()),
                ..Default::default()
            });
        });
        let native_scope = scope::NamespaceScope::Domain {
            host: scope::HostScope::LocalNative,
            domain: scope::DomainKey::Project {
                key: "proj-alan".into(),
                label: "alan".into(),
            },
        };
        store.desktop.scope.set(native_scope.clone());

        // Cmd+N inside Host-Native project domain stays in scope and pins LocalHostNative.
        store.new_view();
        assert_eq!(store.desktop.scope.get_untracked(), native_scope);
        let native_env = layout::Environment::Project(
            "proj-alan".into(),
            Some(crate::workstation::WorkstationPlacement::LocalHostNative),
        );
        assert_eq!(
            store.active_target(),
            Some(Target::Blank(native_env.clone()))
        );
        let placement = store.draft_placement(&native_env);
        assert_eq!(
            placement,
            Some(crate::workstation::WorkstationPlacement::LocalHostNative)
        );
        store.waking_projects.update(|set| {
            set.insert(proj_dir.clone());
        });
        store.spawn_project_host_with_placement(
            proj_dir.clone(),
            crate::host_runner::LaunchMode::Fresh,
            crate::host_runner::Posture::Governed,
            vec![],
            None,
            None,
            placement,
        );
        assert!(
            store.workstation.with_untracked(|w| w.last_error.is_none()),
            "Host-Native draft placement must bypass the global stopped LocalVm gate"
        );
        store.spawn_project_host_with_placement(
            proj_dir,
            crate::host_runner::LaunchMode::Fresh,
            crate::host_runner::Posture::Governed,
            vec![],
            None,
            None,
            None,
        );
        assert!(store.workstation.with_untracked(|w| {
            w.last_error
                .as_deref()
                .unwrap_or("")
                .contains("is not running")
        }));

        // Unbound draft in All scope stays unpinned and inherits global LocalVm placement.
        store.desktop.scope.set(scope::NamespaceScope::All);
        store.new_unbound_view();
        let blank_id = store.desktop.active_id().expect("unbound draft tile");
        store.set_draft_project(blank_id, "proj-alan".into());
        let unpinned = layout::Environment::Project("proj-alan".into(), None);
        assert_eq!(store.active_target(), Some(Target::Blank(unpinned.clone())));
        assert_eq!(
            scope::host_badge_for_target(store, &Target::Blank(unpinned)).as_deref(),
            Some("Local VM")
        );
    });
}

#[test]
fn host_filtered_project_workstream_lookup_never_crosses_hosts() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let proj_dir = std::path::PathBuf::from("/tmp/alan-codex-dual-host-proj");
        store
            .projects
            .set(vec![crate::cli_bridge::ProjectRecordDto {
                project_key: "proj-alan".into(),
                canonical_root_path: proj_dir.clone(),
                grant_ref: None,
                counts: Default::default(),
                active_non_archived: 2,
                unread_inbox_count: 0,
                streams: vec![],
            }]);
        let proc_node = |pid: u64| ProcessNode {
            pid,
            agent_path: format!("/agent/{pid}"),
            parent_pid: Some(1),
            status: "running".into(),
            title: "alan".into(),
        };
        let mut canon = live_root_instance("boot-canon", "Alan");
        canon.candidate.runtime_dir =
            crate::discovery::canonical_runtime_dir().expect("canonical runtime dir");
        canon.snap.processes.push(proc_node(10));
        let mut vm = live_root_instance("boot-vm", "Local VM");
        vm.snap.processes.push(proc_node(20));
        store.instances.set(vec![canon, vm]);
        store.workstation.update(|w| {
            w.status = Some(WorkstationStatusReport {
                boot_id: Some("boot-vm".into()),
                ..Default::default()
            });
        });
        // Older Host-Native workstream followed by a newer Local VM workstream for the same project.
        store.scoped_workstreams.with(|list| {
            list.push((
                "boot-canon".into(),
                "/agent/10".into(),
                proj_dir.clone(),
                "governed".into(),
            ));
            list.push((
                "boot-vm".into(),
                "/agent/20".into(),
                proj_dir.clone(),
                "governed".into(),
            ));
        });

        assert_eq!(
            scope::find_live_scoped_agent_for_project(
                store,
                &scope::HostScope::LocalNative,
                "proj-alan"
            ),
            Some(("boot-canon".into(), "/agent/10".into())),
            "Host-Native recovery must ignore newer VM workstreams for the same project"
        );
        assert_eq!(
            scope::find_live_scoped_agent_for_project(
                store,
                &scope::HostScope::LocalVm,
                "proj-alan"
            ),
            Some(("boot-vm".into(), "/agent/20".into()))
        );

        // When only a VM workstream exists, Host-Native recovery must return None rather than
        // reopening the VM workstream and resetting scope.
        store.scoped_workstreams.with(|list| {
            list.retain(|(b, _, _, _)| b != "boot-canon");
        });
        assert_eq!(
            scope::find_live_scoped_agent_for_project(
                store,
                &scope::HostScope::LocalNative,
                "proj-alan"
            ),
            None
        );
    });
}
