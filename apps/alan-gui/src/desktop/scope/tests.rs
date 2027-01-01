use super::projection::*;
use super::*;
use crate::desktop::Target;
use crate::desktop::layout::Environment;
use crate::desktop::{agents_monitor, install, namespace, scope, tests::live_root_instance};
use crate::state::Store;
use crate::workstation::WorkstationPlacement;
use nsh_core::prelude::*;

fn sample_multi_host_snapshot() -> ScopeSnapshot {
    ScopeSnapshot {
        local_device_label: "Mac".to_string(),
        instances: [
            "boot-canon",
            "boot-alan",
            "boot-term",
            "boot-vm",
            "boot-mini",
            "boot-studio",
        ]
        .into_iter()
        .map(|k| InstanceFact {
            boot_id: k.into(),
            is_live: true,
        })
        .collect(),
        open_targets: vec![
            Target::Agent("boot-canon".into(), "/agent/1".into()),
            Target::Agent("boot-canon".into(), "/agent/2".into()),
            Target::Agent("boot-alan".into(), "/agent/1".into()),
            Target::Diff("boot-alan".into()),
            Target::Namespace("boot-term".into()),
            Target::Agent("boot-vm".into(), "/agent/1".into()),
            Target::Agent("boot-mini".into(), "/agent/1".into()),
            Target::Settings,
        ],
        vm: VmFact {
            name: "default".to_string(),
            placement: WorkstationPlacement::LocalHostNative,
            running: true,
            fail_closed_blocked: false,
            substrate_unavailable: false,
            busy_label: None,
            boot_id: Some("boot-vm".to_string()),
            known_boot_ids: vec!["boot-vm".to_string()],
            has_endpoint: true,
            detail: None,
        },
        peers: vec![
            PeerFact {
                peer_id: "peer-mini".to_string(),
                label: "Mac Mini".to_string(),
                state: PeerConnectionState::Direct,
                boot_id: Some("boot-mini".to_string()),
                lease_id: Some("lease-1".to_string()),
                offline_reason: None,
                inbound_connected: false,
            },
            PeerFact {
                peer_id: "peer-studio".to_string(),
                label: "Mac Studio".to_string(),
                state: PeerConnectionState::Relay,
                boot_id: Some("boot-studio".to_string()),
                lease_id: Some("lease-2".to_string()),
                offline_reason: None,
                inbound_connected: false,
            },
            PeerFact {
                peer_id: "peer-air".to_string(),
                label: "MacBook Air".to_string(),
                state: PeerConnectionState::Detached,
                boot_id: None,
                lease_id: None,
                offline_reason: None,
                inbound_connected: false,
            },
        ],
    }
}

#[test]
fn machine_filter_only_uses_execution_location() {
    let snap = sample_multi_host_snapshot();
    let local = MachineScope::Host(HostScope::LocalNative);
    let vm = MachineScope::Host(HostScope::LocalVm);
    let remote = MachineScope::Host(snap.peers[0].host_scope());
    assert_eq!(count_open_tiles_for_scope(&snap, &local), 5);
    assert_eq!(count_open_tiles_for_scope(&snap, &vm), 1);
    assert_eq!(count_open_tiles_for_scope(&snap, &remote), 1);
    for filter in [&local, &vm, &remote] {
        assert!(tile_matches_scope_pure(&snap, &Target::Monitor, filter));
        assert!(tile_matches_scope_pure(&snap, &Target::Settings, filter));
    }
    for tile in [
        Target::Blank(Environment::Project("a".into(), None)),
        Target::Blank(Environment::Project("b".into(), None)),
        Target::Record("boot-canon".into(), "/agent/2".into()),
        Target::Namespace("boot-canon".into()),
    ] {
        assert!(tile_matches_scope_pure(&snap, &tile, &local));
        assert!(!tile_matches_scope_pure(&snap, &tile, &vm));
        assert!(!tile_matches_scope_pure(&snap, &tile, &remote));
    }
    assert_eq!(
        capsule_display(&snap, &MachineScope::All, 1280.).label,
        "All Machines"
    );
    assert_eq!(
        capsule_display(&snap, &MachineScope::All, 720.).label,
        "All"
    );
    assert_eq!(capsule_display(&snap, &local, 1280.).label, "This Mac");
}

#[test]
fn focused_machine_and_project_do_not_leak_across_hosts() {
    let mut snap = sample_multi_host_snapshot();
    let remote = MachineScope::Host(snap.peers[0].host_scope());
    let vm = MachineScope::Host(HostScope::LocalVm);
    let local = MachineScope::Host(HostScope::LocalNative);
    let pinned = Environment::Project("alan".into(), Some(WorkstationPlacement::LocalVm));
    assert_eq!(
        new_environment_for_scope_pure(&snap, &vm, pinned.clone()).unwrap(),
        pinned
    );
    assert_eq!(
        new_environment_for_scope_pure(&snap, &local, pinned.clone()).unwrap(),
        Environment::Home(Some(WorkstationPlacement::LocalHostNative))
    );
    assert_eq!(
        preferred_boot_for_scope_pure(&snap, &vm).as_deref(),
        Some("boot-vm")
    );
    assert_eq!(
        preferred_boot_for_scope_pure(&snap, &remote).as_deref(),
        Some("boot-mini")
    );
    snap.peers[0].label = "Studio".into();
    assert!(remote.same_scope(&MachineScope::Host(snap.peers[0].host_scope())));
    for filter in [&remote, &MachineScope::All] {
        assert!(
            new_environment_for_scope_pure(&snap, filter, Environment::Boot("boot-mini".into()))
                .is_err()
        );
    }
    snap.vm.running = false;
    assert!(new_environment_for_scope_pure(&snap, &vm, pinned).is_err());
    for i in &mut snap.instances {
        i.is_live = false;
    }
    assert_eq!(preferred_boot_for_scope_pure(&snap, &remote), None);
    assert_eq!(preferred_boot_for_scope_pure(&snap, &local), None);
}

#[test]
fn local_vm_stopped_running_and_fail_closed_states_project_truthfully() {
    let mut snap = ScopeSnapshot {
        local_device_label: "Mac".to_string(),
        ..Default::default()
    };
    let vm_scope = MachineScope::Host(HostScope::LocalVm);

    // Stopped.
    assert_eq!(snap.vm.status_label(), "Stopped");
    let stopped = capsule_display(&snap, &vm_scope, 1280.0);
    assert_eq!(stopped.label, "Local VM");
    assert_eq!(stopped.dot, Some(ScopeDotTone::Muted));
    assert_eq!(capsule_display(&snap, &MachineScope::All, 1280.0).dot, None);

    // Booting.
    snap.vm.busy_label = Some("Booting…");
    assert_eq!(snap.vm.status_label(), "Booting…");
    assert_eq!(
        capsule_display(&snap, &vm_scope, 1280.0).dot,
        Some(ScopeDotTone::Wait)
    );

    // Running.
    snap.vm.busy_label = None;
    snap.vm.running = true;
    snap.vm.boot_id = Some("boot-vm".into());
    assert_eq!(snap.vm.status_label(), "Running");
    assert_eq!(
        capsule_display(&snap, &vm_scope, 1280.0).dot,
        Some(ScopeDotTone::Run)
    );

    // Fail-closed unavailable surfaces danger dot both in VM scope and in All scope.
    snap.vm.running = false;
    snap.vm.boot_id = None;
    snap.vm.placement = WorkstationPlacement::LocalVm;
    snap.vm.substrate_unavailable = true;
    snap.vm.fail_closed_blocked = true;
    assert_eq!(snap.vm.status_label(), "Unavailable");
    assert_eq!(
        capsule_display(&snap, &vm_scope, 1280.0).dot,
        Some(ScopeDotTone::Danger)
    );
    assert_eq!(
        capsule_display(&snap, &MachineScope::All, 1280.0).dot,
        Some(ScopeDotTone::Danger)
    );
}

#[test]
fn remote_peer_statuses_and_boot_mapping_project_cleanly() {
    let mut snap = sample_multi_host_snapshot();
    snap.peers.push(PeerFact {
        peer_id: "peer-reconn".into(),
        label: "Linux Box".into(),
        state: PeerConnectionState::Reconnecting,
        boot_id: Some("boot-linux".into()),
        lease_id: Some("lease-9".into()),
        offline_reason: None,
        inbound_connected: false,
    });
    snap.peers.push(PeerFact {
        peer_id: "peer-down".into(),
        label: "Office Mac".into(),
        state: PeerConnectionState::Offline,
        boot_id: Some("boot-down".into()),
        lease_id: Some("lease-10".into()),
        offline_reason: Some("connection timed out".into()),
        inbound_connected: false,
    });

    assert_eq!(
        classify_boot_host_pure(&snap, "boot-mini"),
        HostScope::RemotePeer {
            peer_id: "peer-mini".into(),
            label: "Mac Mini".into(),
        }
    );
    assert_eq!(
        classify_boot_host_pure(&snap, "boot-vm"),
        HostScope::LocalVm
    );
    assert_eq!(
        classify_boot_host_pure(&snap, "boot-alan"),
        HostScope::LocalNative
    );

    // Direct -> Run dot.
    let direct = capsule_display(
        &snap,
        &MachineScope::Host(HostScope::RemotePeer {
            peer_id: "peer-mini".into(),
            label: "Mac Mini".into(),
        }),
        1280.0,
    );
    assert_eq!(direct.label, "Mac Mini");
    assert_eq!(direct.dot, Some(ScopeDotTone::Run));

    let studio = classify_boot_host_pure(&snap, "boot-studio");
    let relay = capsule_display(&snap, &MachineScope::Host(studio), 1280.);
    assert_eq!(relay.label, "Mac Studio");
    assert_eq!(relay.dot, Some(ScopeDotTone::Wait));

    // Reconnecting -> Wait dot.
    let reconn = capsule_display(
        &snap,
        &MachineScope::Host(HostScope::RemotePeer {
            peer_id: "peer-reconn".into(),
            label: "Linux Box".into(),
        }),
        1280.0,
    );
    assert_eq!(reconn.dot, Some(ScopeDotTone::Wait));
    assert!(reconn.tooltip.contains("Reconnecting…"));

    // Offline error -> Danger dot.
    let offline = capsule_display(
        &snap,
        &MachineScope::Host(HostScope::RemotePeer {
            peer_id: "peer-down".into(),
            label: "Office Mac".into(),
        }),
        1280.0,
    );
    assert_eq!(offline.dot, Some(ScopeDotTone::Danger));

    // Detached -> Muted dot.
    let detached = capsule_display(
        &snap,
        &MachineScope::Host(HostScope::RemotePeer {
            peer_id: "peer-air".into(),
            label: "MacBook Air".into(),
        }),
        1280.0,
    );
    assert_eq!(detached.dot, Some(ScopeDotTone::Muted));
}

#[test]
fn host_badge_is_omitted_for_local_native_and_shown_only_for_vm_and_remote() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = crate::state::Store::new();
        (nsh_core::prelude::view(), store)
    });
    harness.with_agent(move |_| {
        store.workstation.update(|w| {
            w.status = Some(crate::workstation::WorkstationStatusReport {
                boot_id: Some("boot-vm".into()),
                ..Default::default()
            });
        });
        store.remote.update(|r| {
            r.apply_attach_ready(
                "peer-mini",
                "Mac Mini",
                "boot-mini".into(),
                "lease-1".into(),
                1,
                "/tmp/mini.sock".into(),
            );
            r.apply_attach_ready(
                "peer-studio",
                "Mac Studio",
                "boot-studio".into(),
                "lease-2".into(),
                1,
                "/tmp/studio.sock".into(),
            );
        });

        assert_eq!(
            super::host_badge_for_target(
                store,
                &Target::Agent("boot-alan".into(), "/agent/1".into())
            ),
            None
        );
        assert_eq!(
            super::host_badge_for_target(store, &Target::Project("proj-alan".into())),
            None
        );
        assert_eq!(
            super::host_badge_for_target(store, &Target::Blank(Environment::Home(None))),
            None
        );
        assert_eq!(super::host_badge_for_target(store, &Target::Settings), None);
        assert_eq!(
            super::host_badge_for_target(store, &Target::RestoringSlot("s1".into())),
            None
        );
        assert_eq!(
            super::host_badge_for_target(
                store,
                &Target::Agent("boot-vm".into(), "/agent/1".into())
            ),
            Some("Local VM".to_string())
        );
        assert_eq!(
            super::host_badge_for_target(
                store,
                &Target::Blank(Environment::Boot("boot-vm".into()))
            ),
            Some("Local VM".to_string())
        );
        assert_eq!(
            super::host_badge_for_target(
                store,
                &Target::Blank(Environment::Project(
                    "proj-alan".into(),
                    Some(WorkstationPlacement::LocalVm)
                ))
            ),
            Some("Local VM".to_string())
        );
        assert_eq!(
            super::host_badge_for_target(
                store,
                &Target::Agent("boot-mini".into(), "/agent/1".into())
            ),
            Some("Mac Mini".to_string())
        );
        assert_eq!(
            super::host_badge_for_target(store, &Target::Namespace("boot-studio".into())),
            Some("Mac Studio".to_string())
        );
    });
}

#[test]
fn matching_process_ids_and_peer_mounts_keep_their_execution_machine() {
    use crate::{model::FsPreview, palette, worker::Intent};
    let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install(store);
        (view(), store)
    });
    h.with_agent(move |_| {
        let mut intents = store.record_intents();
        store.instances.set(vec![
            live_root_instance("here", "local"),
            live_root_instance("there", "remote"),
        ]);
        store.remote.update(|r| {
            r.apply_attach_ready(
                "other",
                "Mac mini",
                "there".into(),
                "lease".into(),
                1,
                "relay".into(),
            )
        });
        let path = "/proc/1/namespace";
        let read = |boot: &str, mounts: &str| {
            let seq = store.desktop.pages.with_untracked(|p| p[boot].seq);
            let file = FsPreview {
                path: path.into(),
                content: mounts.into(),
                truncated: false,
            };
            store.apply_page(boot.into(), seq, namespace::PageContent::File(file));
        };
        store.open_agent("there".into(), "/agent/1".into());
        let remote = palette::items(store)
            .into_iter()
            .find(|i| i.label == "Agent Resources")
            .expect("process resources");
        palette::run(store, &remote.command);
        let Ok(Intent::Namespace {
            key, path: actual, ..
        }) = intents.try_recv()
        else {
            panic!("missing remote read");
        };
        assert_eq!((key.as_str(), actual.as_str()), ("there", path));
        read("there", "/mnt/docs rw");

        store.open_agent("here".into(), "/agent/1".into());
        palette::run(store, &remote.command);
        assert!(intents.try_recv().is_err());
        assert_eq!(store.focus.get_untracked().as_deref(), Some("here"));
        store.agent_resources("here", "/agent/root");
        let Ok(Intent::Namespace {
            key, path: actual, ..
        }) = intents.try_recv()
        else {
            panic!("missing local read");
        };
        assert_eq!((key.as_str(), actual.as_str()), ("here", path));
        read("here", "/mnt/peer/mini/docs ro");
        store
            .desktop
            .scope
            .set(MachineScope::Host(HostScope::LocalNative));
        let visible = ScopeMatcher::for_store_untracked(store);
        assert!(visible.matches(&Target::Namespace("here".into())));
        assert!(!visible.matches(&Target::Namespace("there".into())));
        store.desktop.pages.with_untracked(|pages| {
            for (key, expected) in [
                ("there", "/mnt/docs rw"),
                ("here", "/mnt/peer/mini/docs ro"),
            ] {
                let namespace::PageContent::File(f) = &pages[key].content else {
                    panic!("missing mounts");
                };
                assert_eq!(f.content, expected);
            }
        });
    });
}

#[test]
fn client_files_cannot_mask_denied_process_access_or_revive_an_exited_agent() {
    use crate::{desktop::namespace::PageContent, worker::Intent};
    let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install(store);
        (view(), store)
    });
    h.with_agent(move |_| {
        let mut intents = store.record_intents();
        store
            .instances
            .set(vec![live_root_instance("here", "local")]);
        store.open_agent("here".into(), "/agent/1".into());
        store.browse_active("/");
        assert!(matches!(intents.try_recv(), Ok(Intent::Namespace { path, .. }) if path == "/"));
        let seq = store.desktop.pages.with_untracked(|p| p["here"].seq);
        store.apply_page("here".into(), seq, PageContent::Directory(vec![]));
        store.agent_resources("here", "/agent/root");
        let Ok(Intent::Namespace { path, .. }) = intents.try_recv() else {
            panic!("missing process read");
        };
        assert_eq!(path, "/proc/1/namespace");
        store.apply_page("here".into(), seq, PageContent::Directory(vec![]));
        let content = || {
            store
                .desktop
                .pages
                .with_untracked(|p| p["here"].content.clone())
        };
        assert_eq!(content(), PageContent::Loading);
        let denied = PageContent::Error("permission denied".into());
        store.apply_page("here".into(), seq + 1, denied.clone());
        assert_eq!(content(), denied);
        store
            .instances
            .update(|list| list[0].snap.processes[0].status = "exited".into());
        store.agent_resources("here", "/agent/1");
        assert!(intents.try_recv().is_err());
    });
}

#[test]
fn selecting_an_empty_machine_never_attaches_or_dispatches_a_hidden_draft() {
    let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    h.with_agent(move |_| {
        let mut intents = store.record_intents();
        store.new_view();
        let id = store.desktop.active_id().expect("personal");
        store.desktop.blank_text.update(|m| {
            m.insert(id, "keep this".into());
        });
        let pick = |target| {
            scope::select_scope(store, store.desktop.scope, store.desktop.scope_open, target)
        };
        for machine in [
            scope::HostScope::LocalVm,
            scope::HostScope::RemotePeer {
                peer_id: "mini".into(),
                label: "Mini".into(),
            },
        ] {
            pick(scope::MachineScope::Host(machine));
            assert!(store.active_target().is_none());
            assert!(store.ask_from_view(id).is_err());
            store.new_view();
            store.new_unbound_view();
            store.browse_active("/");
            assert!(intents.try_recv().is_err());
            assert!(store.workstation.with_untracked(|w| w.in_flight.is_none()));
            assert_eq!(store.desktop.board.with_untracked(|b| b.tiles.len()), 1);
        }
        pick(scope::MachineScope::All);
        assert_eq!(store.desktop.active_id(), Some(id));
        assert_eq!(
            store.desktop.blank_text.with_untracked(|m| m[&id].clone()),
            "keep this"
        );
    });
}

#[test]
fn quick_open_only_returns_other_machines_sessions_during_search() {
    use crate::palette::{Command, items};
    let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    h.with_agent(move |_| {
        store.instances.set(vec![
            live_root_instance("mac-a", "Tiled"),
            live_root_instance("mac-b", "Background"),
        ]);
        store.open_agent("mac-a".into(), "/agent/1".into());
        let tile = store.desktop.active_id().expect("open local Agent");
        scope::select_scope(
            store,
            store.desktop.scope,
            store.desktop.scope_open,
            MachineScope::Host(HostScope::LocalVm),
        );
        for query in ["", "mac", "   ", ""] {
            store.palette_query.set(query.into());
            let commands = items(store);
            let has = |command| commands.iter().any(|item| item.command == command);
            let searching = !query.trim().is_empty();
            assert_eq!(has(Command::Window(tile)), searching);
            assert!(!has(Command::Focus("mac-a".into())));
            assert_eq!(has(Command::Focus("mac-b".into())), searching);
        }
    });
}

#[test]
fn hidden_agent_loses_command_focus_but_keeps_its_process_and_draft() {
    let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install(store);
        (view(), store)
    });
    h.with_agent(move |_| {
        store
            .instances
            .set(vec![live_root_instance("mac", "Personal")]);
        store.open_agent("mac".into(), "/agent/1".into());
    });
    h.with_agent(move |_| {
        store.stage_tab.set(crate::state::StageTab::Context);
        store.draft.set("still here".into());
        store.agent_resources("mac", "/agent/1");
        assert_eq!(store.focus_view()["kind"], "namespace");
        scope::select_scope(
            store,
            store.desktop.scope,
            store.desktop.scope_open,
            scope::MachineScope::Host(scope::HostScope::LocalVm),
        );
    });
    h.with_agent(move |_| {
        let mut intents = store.record_intents();
        assert_eq!(store.focus_view()["kind"], "home");
        assert!(store.focused().is_none());
        store.interrupt();
        assert!(intents.try_recv().is_err());
        assert_eq!(
            store
                .instances
                .with_untracked(|list| agents_monitor::summarize(list).total),
            1
        );
        scope::select_scope(
            store,
            store.desktop.scope,
            store.desktop.scope_open,
            scope::MachineScope::All,
        );
    });
    h.with_agent(move |_| {
        assert_eq!(store.focus.get_untracked().as_deref(), Some("mac"));
        assert_eq!(store.focus_view()["path"], "/proc/1/namespace");
        assert_eq!(
            store.stage_tab.get_untracked(),
            crate::state::StageTab::Context
        );
        assert_eq!(store.draft.get_untracked(), "still here");
    });
}

#[test]
fn connected_peer_without_a_known_route_is_not_labelled_direct() {
    let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    h.with_agent(move |_| {
        for (path, label) in [
            ("other", "Attached"),
            ("direct", "Direct"),
            ("relay", "Relay"),
        ] {
            store.remote.update(|r| {
                r.apply_attach_ready(
                    "peer",
                    "Mini",
                    "there".into(),
                    "lease".into(),
                    1,
                    path.into(),
                )
            });
            let snapshot = super::store_bridge::snapshot_from_store(store);
            assert_eq!(snapshot.peers[0].state.status_label(false), label);
        }
    });
}
