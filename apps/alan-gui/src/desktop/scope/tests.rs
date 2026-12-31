use super::projection::*;
use super::*;
use crate::desktop::Target;
use crate::desktop::layout::Environment;
use crate::workstation::WorkstationPlacement;

fn local_project_instance(boot_id: &str, project_key: &str, name: &str) -> InstanceFact {
    InstanceFact {
        boot_id: boot_id.to_string(),
        short_id: boot_id.chars().take(6).collect(),
        label: name.to_string(),
        project_name: Some(name.to_string()),
        project_key: Some(project_key.to_string()),
        agent_path: "/agent/1".to_string(),
        is_live: true,
        is_managed: true,
        is_canonical: false,
        is_scratchpad: false,
        is_ephemeral_focused: false,
    }
}

fn canonical_instance(boot_id: &str) -> InstanceFact {
    InstanceFact {
        boot_id: boot_id.to_string(),
        short_id: "canon1".to_string(),
        label: "Alan".to_string(),
        project_name: Some("Alan".to_string()),
        project_key: None,
        agent_path: "/agent/1".to_string(),
        is_live: true,
        is_managed: true,
        is_canonical: true,
        is_scratchpad: false,
        is_ephemeral_focused: false,
    }
}

fn terminal_instance(boot_id: &str, short_id: &str) -> InstanceFact {
    InstanceFact {
        boot_id: boot_id.to_string(),
        short_id: short_id.to_string(),
        label: format!("alan · {short_id}"),
        project_name: None,
        project_key: None,
        agent_path: "/agent/9".to_string(),
        is_live: true,
        is_managed: false,
        is_canonical: false,
        is_scratchpad: false,
        is_ephemeral_focused: false,
    }
}

fn remote_instance(boot_id: &str, project_name: &str) -> InstanceFact {
    InstanceFact {
        boot_id: boot_id.to_string(),
        short_id: "rem01".to_string(),
        label: project_name.to_string(),
        project_name: Some(project_name.to_string()),
        project_key: None,
        agent_path: "/agent/1".to_string(),
        is_live: true,
        is_managed: false,
        is_canonical: false,
        is_scratchpad: false,
        is_ephemeral_focused: false,
    }
}

fn sample_multi_host_snapshot() -> ScopeSnapshot {
    ScopeSnapshot {
        local_device_label: "Mac".to_string(),
        projects: vec![
            ProjectFact {
                project_key: "proj-alan".to_string(),
                display_name: "alan".to_string(),
            },
            ProjectFact {
                project_key: "proj-cadio".to_string(),
                display_name: "cadio".to_string(),
            },
            ProjectFact {
                project_key: "proj-closed".to_string(),
                display_name: "archived-repo".to_string(),
            },
        ],
        instances: vec![
            canonical_instance("boot-canon"),
            local_project_instance("boot-alan", "proj-alan", "alan"),
            terminal_instance("boot-term", "t9a2"),
            remote_instance("boot-vm", "Alan"),
            remote_instance("boot-mini", "Mac Mini (remote)"),
            remote_instance("boot-studio", "cadio"),
        ],
        scoped_agents: vec![
            ScopedAgentFact {
                boot_id: "boot-canon".to_string(),
                agent_path: "/agent/2".to_string(),
                project_key: Some("proj-cadio".to_string()),
                ephemeral: false,
            },
            ScopedAgentFact {
                boot_id: "boot-canon".to_string(),
                agent_path: "/agent/3".to_string(),
                project_key: None,
                ephemeral: true,
            },
        ],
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
fn all_host_and_domain_filtering_preserves_utility_tiles_and_isolates_scopes() {
    let snap = sample_multi_host_snapshot();
    let alan_agent = Target::Agent("boot-alan".into(), "/agent/1".into());
    let cadio_scoped = Target::Agent("boot-canon".into(), "/agent/2".into());
    let personal_root = Target::Agent("boot-canon".into(), "/agent/1".into());
    let personal_ephemeral = Target::Agent("boot-canon".into(), "/agent/3".into());
    let term_ns = Target::Namespace("boot-term".into());
    let vm_agent = Target::Agent("boot-vm".into(), "/agent/1".into());
    let mini_agent = Target::Agent("boot-mini".into(), "/agent/1".into());
    let restoring = Target::RestoringSlot("slot-1".into());
    let blank_home = Target::Blank(Environment::Home(None));
    let blank_alan = Target::Blank(Environment::Project("proj-alan".into(), None));
    let blank_vm = Target::Blank(Environment::Boot("boot-vm".into()));

    // All matches every tile.
    for target in [
        &alan_agent,
        &cadio_scoped,
        &personal_root,
        &vm_agent,
        &mini_agent,
        &restoring,
        &Target::Settings,
        &Target::Welcome,
        &Target::Home,
    ] {
        assert!(tile_matches_scope_pure(&snap, target, &NamespaceScope::All));
    }

    // Host(LocalNative) keeps local domains + restoring slot + utility tiles, hides VM & remote.
    let local_host = NamespaceScope::Host(HostScope::LocalNative);
    assert!(tile_matches_scope_pure(&snap, &alan_agent, &local_host));
    assert!(tile_matches_scope_pure(&snap, &cadio_scoped, &local_host));
    assert!(tile_matches_scope_pure(&snap, &personal_root, &local_host));
    assert!(tile_matches_scope_pure(&snap, &term_ns, &local_host));
    assert!(tile_matches_scope_pure(&snap, &restoring, &local_host));
    assert!(tile_matches_scope_pure(&snap, &blank_home, &local_host));
    assert!(tile_matches_scope_pure(&snap, &blank_alan, &local_host));
    assert!(!tile_matches_scope_pure(&snap, &vm_agent, &local_host));
    assert!(!tile_matches_scope_pure(&snap, &blank_vm, &local_host));
    assert!(!tile_matches_scope_pure(&snap, &mini_agent, &local_host));

    // Utility tiles remain reachable in LocalVm and RemotePeer scopes.
    let vm_scope = NamespaceScope::Host(HostScope::LocalVm);
    assert!(tile_matches_scope_pure(&snap, &vm_agent, &vm_scope));
    assert!(tile_matches_scope_pure(&snap, &blank_vm, &vm_scope));
    assert!(!tile_matches_scope_pure(&snap, &alan_agent, &vm_scope));
    assert!(!tile_matches_scope_pure(&snap, &restoring, &vm_scope));
    assert!(tile_matches_scope_pure(&snap, &Target::Settings, &vm_scope));
    assert!(tile_matches_scope_pure(&snap, &Target::Welcome, &vm_scope));
    assert!(tile_matches_scope_pure(&snap, &Target::Home, &vm_scope));

    // Domain(LocalNative, Project(alan)) matches alan agent, diff, project, blank(project), utility.
    let alan_domain = NamespaceScope::Domain {
        host: HostScope::LocalNative,
        domain: DomainKey::Project {
            key: "proj-alan".into(),
            label: "alan".into(),
        },
    };
    assert!(tile_matches_scope_pure(&snap, &alan_agent, &alan_domain));
    assert!(tile_matches_scope_pure(
        &snap,
        &Target::Diff("boot-alan".into()),
        &alan_domain
    ));
    assert!(tile_matches_scope_pure(
        &snap,
        &Target::Project("proj-alan".into()),
        &alan_domain
    ));
    assert!(tile_matches_scope_pure(&snap, &blank_alan, &alan_domain));
    assert!(!tile_matches_scope_pure(&snap, &cadio_scoped, &alan_domain));
    assert!(!tile_matches_scope_pure(
        &snap,
        &personal_root,
        &alan_domain
    ));
    assert!(tile_matches_scope_pure(
        &snap,
        &Target::Settings,
        &alan_domain
    ));

    // Canonical host separates Personal (root + ephemeral) from scoped cadio workstream.
    let personal_domain = NamespaceScope::Domain {
        host: HostScope::LocalNative,
        domain: DomainKey::Personal,
    };
    assert!(tile_matches_scope_pure(
        &snap,
        &personal_root,
        &personal_domain
    ));
    assert!(tile_matches_scope_pure(
        &snap,
        &personal_ephemeral,
        &personal_domain
    ));
    assert!(tile_matches_scope_pure(
        &snap,
        &blank_home,
        &personal_domain
    ));
    assert!(!tile_matches_scope_pure(
        &snap,
        &cadio_scoped,
        &personal_domain
    ));
    assert!(!tile_matches_scope_pure(
        &snap,
        &alan_agent,
        &personal_domain
    ));

    // Attached terminal boot appears as Boot domain under LocalNative.
    let term_domain = NamespaceScope::Domain {
        host: HostScope::LocalNative,
        domain: DomainKey::Boot {
            boot_id: "boot-term".into(),
            label: "alan · t9a2".into(),
        },
    };
    assert!(tile_matches_scope_pure(&snap, &term_ns, &term_domain));
    assert!(!tile_matches_scope_pure(&snap, &alan_agent, &term_domain));

    // Remote peer host matches only its boot + utility tiles.
    let mini_scope = NamespaceScope::Host(HostScope::RemotePeer {
        peer_id: "peer-mini".into(),
        label: "Mac Mini".into(),
    });
    assert!(tile_matches_scope_pure(&snap, &mini_agent, &mini_scope));
    assert!(!tile_matches_scope_pure(&snap, &vm_agent, &mini_scope));
    assert!(tile_matches_scope_pure(
        &snap,
        &Target::Settings,
        &mini_scope
    ));
}

#[test]
fn single_host_vs_multi_host_capsule_labels_and_narrow_width_adapt() {
    let mut single = ScopeSnapshot {
        local_device_label: "Mac".to_string(),
        ..Default::default()
    };
    let personal = NamespaceScope::Domain {
        host: HostScope::LocalNative,
        domain: DomainKey::Personal,
    };
    let alan = NamespaceScope::Domain {
        host: HostScope::LocalNative,
        domain: DomainKey::Project {
            key: "proj-alan".into(),
            label: "alan".into(),
        },
    };

    // Adaptive width for All.
    assert_eq!(
        capsule_display(&single, &NamespaceScope::All, 1280.0).label,
        "All Namespaces"
    );
    assert_eq!(
        capsule_display(&single, &NamespaceScope::All, 900.0).label,
        "All"
    );

    // Single-host omits host prefix and dot.
    let p_disp = capsule_display(&single, &personal, 1280.0);
    assert_eq!(p_disp.label, "Personal");
    assert_eq!(p_disp.dot, None);
    let a_disp = capsule_display(&single, &alan, 1280.0);
    assert_eq!(a_disp.label, "alan");
    assert_eq!(a_disp.dot, None);

    // Detached paired peer does NOT make LocalNative multi-host yet.
    single.peers.push(PeerFact {
        peer_id: "peer-mini".into(),
        label: "Mac Mini".into(),
        state: PeerConnectionState::Detached,
        boot_id: None,
        lease_id: None,
        offline_reason: None,
        inbound_connected: false,
    });
    assert!(!has_other_active_host(&single));
    assert_eq!(capsule_display(&single, &alan, 1280.0).label, "alan");

    // Once a remote peer attaches (or Local VM runs), LocalNative domain shows host prefix.
    single.peers[0].state = PeerConnectionState::Direct;
    single.peers[0].boot_id = Some("boot-mini".into());
    assert!(has_other_active_host(&single));
    assert_eq!(
        capsule_display(&single, &alan, 1280.0).label,
        "This Mac / alan"
    );
    assert_eq!(
        capsule_display(&single, &personal, 1280.0).label,
        "This Mac / Personal"
    );
}

#[test]
fn local_vm_stopped_running_and_fail_closed_states_project_truthfully() {
    let mut snap = ScopeSnapshot {
        local_device_label: "Mac".to_string(),
        ..Default::default()
    };
    let vm_scope = NamespaceScope::Host(HostScope::LocalVm);

    // Stopped.
    assert_eq!(snap.vm.status_label(), "Stopped");
    let stopped = capsule_display(&snap, &vm_scope, 1280.0);
    assert_eq!(stopped.label, "Local VM");
    assert_eq!(stopped.dot, Some(ScopeDotTone::Muted));
    assert_eq!(
        capsule_display(&snap, &NamespaceScope::All, 1280.0).dot,
        None
    );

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
        capsule_display(&snap, &NamespaceScope::All, 1280.0).dot,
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
        &NamespaceScope::Host(HostScope::RemotePeer {
            peer_id: "peer-mini".into(),
            label: "Mac Mini".into(),
        }),
        1280.0,
    );
    assert_eq!(direct.label, "Mac Mini");
    assert_eq!(direct.dot, Some(ScopeDotTone::Run));

    // Relay + domain -> Wait dot + "Mac Studio / cadio".
    let (studio_host, studio_domain) = classify_boot_domain_pure(&snap, "boot-studio", None);
    let relay_domain = capsule_display(
        &snap,
        &NamespaceScope::Domain {
            host: studio_host,
            domain: studio_domain,
        },
        1280.0,
    );
    assert_eq!(relay_domain.label, "Mac Studio / cadio");
    assert_eq!(relay_domain.dot, Some(ScopeDotTone::Wait));

    // Reconnecting -> Wait dot.
    let reconn = capsule_display(
        &snap,
        &NamespaceScope::Host(HostScope::RemotePeer {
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
        &NamespaceScope::Host(HostScope::RemotePeer {
            peer_id: "peer-down".into(),
            label: "Office Mac".into(),
        }),
        1280.0,
    );
    assert_eq!(offline.dot, Some(ScopeDotTone::Danger));

    // Detached -> Muted dot.
    let detached = capsule_display(
        &snap,
        &NamespaceScope::Host(HostScope::RemotePeer {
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
fn popover_tree_omits_closed_history_projects_and_counts_only_owned_tiles() {
    let snap = sample_multi_host_snapshot();

    // Total includes Settings, whereas per-host counts exclude Settings.
    assert_eq!(snap.open_targets.len(), 8);
    assert_eq!(
        count_open_tiles_for_scope(&snap, &NamespaceScope::Host(HostScope::LocalNative)),
        5
    );
    assert_eq!(
        count_open_tiles_for_scope(&snap, &NamespaceScope::Host(HostScope::LocalVm)),
        1
    );

    let local_domains =
        collect_active_domains_for_host(&snap, &HostScope::LocalNative, &NamespaceScope::All, true);
    let local_labels: Vec<&str> = local_domains.iter().map(|(d, _)| d.label()).collect();
    assert_eq!(
        local_labels,
        vec!["Personal", "alan", "cadio", "alan · t9a2"]
    );
    assert!(!local_labels.contains(&"archived-repo"));

    // Remote default attachment avoids duplicating "Mac Mini (remote)" under "Mac Mini".
    let mini_peer = snap
        .peers
        .iter()
        .find(|p| p.peer_id == "peer-mini")
        .expect("expected peer-mini");
    let mini_host = mini_peer.host_scope();
    assert_eq!(
        count_open_tiles_for_scope(&snap, &NamespaceScope::Host(mini_host.clone())),
        1
    );
    let mini_domains =
        collect_active_domains_for_host(&snap, &mini_host, &NamespaceScope::All, false);
    assert_eq!(mini_domains.len(), 1);
    assert_eq!(mini_domains[0].0.label(), "Root");

    // Detached peer has no active attachment or indented children.
    let air_peer = snap
        .peers
        .iter()
        .find(|p| p.peer_id == "peer-air")
        .expect("expected peer-air");
    assert!(!air_peer.is_active_or_attached());
}

#[test]
fn new_environment_and_preferred_boot_target_active_scope() {
    let snap = sample_multi_host_snapshot();
    let fallback = Environment::Boot("boot-alan".into());

    assert_eq!(
        new_environment_for_scope_pure(&snap, &NamespaceScope::All, fallback.clone()),
        Ok(fallback.clone())
    );
    assert_eq!(
        new_environment_for_scope_pure(
            &snap,
            &NamespaceScope::Domain {
                host: HostScope::LocalNative,
                domain: DomainKey::Personal,
            },
            fallback.clone(),
        ),
        Ok(Environment::Home(Some(
            WorkstationPlacement::LocalHostNative
        )))
    );
    assert_eq!(
        new_environment_for_scope_pure(
            &snap,
            &NamespaceScope::Domain {
                host: HostScope::LocalNative,
                domain: DomainKey::Project {
                    key: "proj-cadio".into(),
                    label: "cadio".into(),
                },
            },
            fallback.clone(),
        ),
        Ok(Environment::Project(
            "proj-cadio".into(),
            Some(WorkstationPlacement::LocalHostNative)
        ))
    );
    assert_eq!(
        new_environment_for_scope_pure(
            &snap,
            &NamespaceScope::Host(HostScope::LocalVm),
            fallback.clone(),
        ),
        Ok(Environment::Home(Some(WorkstationPlacement::LocalVm)))
    );
    // Remote peer scopes explicitly reject standalone blank drafts rather than producing
    // an unsubmittable `Boot(remote)` draft.
    let attached_remote_err = new_environment_for_scope_pure(
        &snap,
        &NamespaceScope::Host(HostScope::RemotePeer {
            peer_id: "peer-mini".into(),
            label: "Mac Mini".into(),
        }),
        fallback.clone(),
    )
    .expect_err("attached remote peer scope must fail closed on standalone Cmd+N");
    assert!(attached_remote_err.contains("not supported on Mac Mini"));
    assert!(
        new_environment_for_scope_pure(
            &snap,
            &NamespaceScope::Domain {
                host: HostScope::RemotePeer {
                    peer_id: "peer-mini".into(),
                    label: "Mac Mini".into(),
                },
                domain: DomainKey::Boot {
                    boot_id: "boot-mini".into(),
                    label: "Root".into(),
                },
            },
            fallback.clone(),
        )
        .is_err()
    );
    // Detached remote peer and unbooted Local VM fail closed rather than falling back to Home.
    let detached_remote_err = new_environment_for_scope_pure(
        &snap,
        &NamespaceScope::Host(HostScope::RemotePeer {
            peer_id: "peer-air".into(),
            label: "MacBook Air".into(),
        }),
        fallback.clone(),
    )
    .expect_err("detached remote peer must fail closed");
    assert!(detached_remote_err.contains("is not attached"));
    let mut unbooted = snap.clone();
    unbooted.vm.running = false;
    unbooted.vm.boot_id = None;
    assert!(
        new_environment_for_scope_pure(
            &unbooted,
            &NamespaceScope::Host(HostScope::LocalVm),
            fallback,
        )
        .is_err()
    );
    assert_eq!(
        preferred_boot_for_scope_pure(
            &snap,
            &NamespaceScope::Domain {
                host: HostScope::LocalNative,
                domain: DomainKey::Project {
                    key: "proj-cadio".into(),
                    label: "cadio".into(),
                },
            },
        ),
        Some("boot-canon".to_string())
    );
}

#[test]
fn scope_identity_survives_label_refresh_and_retains_selected_empty_domain() {
    let snap = sample_multi_host_snapshot();
    let old_peer = NamespaceScope::Host(HostScope::RemotePeer {
        peer_id: "peer-mini".into(),
        label: "Old Mini Name".into(),
    });
    let new_peer = NamespaceScope::Host(HostScope::RemotePeer {
        peer_id: "peer-mini".into(),
        label: "Mac Mini".into(),
    });
    assert!(old_peer.same_scope(&new_peer));
    assert_eq!(capsule_display(&snap, &old_peer, 1280.0).label, "Mac Mini");

    // Selecting a project with zero currently open tiles keeps it visible in the tree while active.
    let empty_selected = NamespaceScope::Domain {
        host: HostScope::LocalNative,
        domain: DomainKey::Project {
            key: "proj-closed".into(),
            label: "archived-repo".into(),
        },
    };
    let local_domains =
        collect_active_domains_for_host(&snap, &HostScope::LocalNative, &empty_selected, true);
    let selected_row = local_domains.iter().find(|(d, _)| {
        matches!(
            &empty_selected,
            NamespaceScope::Domain { domain, .. } if d.same_domain(domain)
        )
    });
    let Some((_, open_tiles)) = selected_row else {
        panic!("expected active empty project domain to remain visible in popover");
    };
    assert_eq!(*open_tiles, 0);
}

#[test]
fn focusing_project_child_on_canonical_host_keeps_personal_root_in_personal_domain() {
    let mut snap = sample_multi_host_snapshot();
    // Simulate focusing the project-scoped child `/agent/2` on the canonical boot,
    // even if a caller populates boot-level `project_key` alongside `is_canonical`.
    if let Some(canon) = snap
        .instances
        .iter_mut()
        .find(|i| i.boot_id == "boot-canon")
    {
        canon.agent_path = "/agent/2".to_string();
        canon.project_key = Some("proj-cadio".to_string());
    }
    let root_tile = Target::Agent("boot-canon".into(), "/agent/root".into());
    let project_child = Target::Agent("boot-canon".into(), "/agent/2".into());
    let personal_scope = NamespaceScope::Domain {
        host: HostScope::LocalNative,
        domain: DomainKey::Personal,
    };
    let cadio_scope = NamespaceScope::Domain {
        host: HostScope::LocalNative,
        domain: DomainKey::Project {
            key: "proj-cadio".into(),
            label: "cadio".into(),
        },
    };

    assert!(tile_matches_scope_pure(&snap, &root_tile, &personal_scope));
    assert!(!tile_matches_scope_pure(&snap, &root_tile, &cadio_scope));
    assert!(tile_matches_scope_pure(&snap, &project_child, &cadio_scope));
    assert!(!tile_matches_scope_pure(
        &snap,
        &project_child,
        &personal_scope
    ));
}

#[test]
fn local_vm_project_scope_preserves_vm_host_on_new_draft_and_badge() {
    let snap = sample_multi_host_snapshot();
    let vm_project_scope = NamespaceScope::Domain {
        host: HostScope::LocalVm,
        domain: DomainKey::Project {
            key: "proj-alan".into(),
            label: "alan".into(),
        },
    };
    let local_project_scope = NamespaceScope::Domain {
        host: HostScope::LocalNative,
        domain: DomainKey::Project {
            key: "proj-alan".into(),
            label: "alan".into(),
        },
    };

    let env = new_environment_for_scope_pure(&snap, &vm_project_scope, Environment::Home(None))
        .expect("VM project scope should resolve to LocalVm-pinned Project");
    assert_eq!(
        env,
        Environment::Project("proj-alan".into(), Some(WorkstationPlacement::LocalVm))
    );

    let vm_draft = Target::Blank(env);
    assert!(tile_matches_scope_pure(&snap, &vm_draft, &vm_project_scope));
    assert!(tile_matches_scope_pure(
        &snap,
        &vm_draft,
        &NamespaceScope::Host(HostScope::LocalVm)
    ));
    assert!(!tile_matches_scope_pure(
        &snap,
        &vm_draft,
        &local_project_scope
    ));
    assert!(!tile_matches_scope_pure(
        &snap,
        &vm_draft,
        &NamespaceScope::Host(HostScope::LocalNative)
    ));
    assert_eq!(
        new_environment_for_scope_pure(
            &snap,
            &NamespaceScope::Host(HostScope::LocalNative),
            Environment::Project("proj-alan".into(), Some(WorkstationPlacement::LocalVm)),
        ),
        Ok(Environment::Home(Some(
            WorkstationPlacement::LocalHostNative
        )))
    );
    assert_eq!(
        new_environment_for_scope_pure(
            &snap,
            &NamespaceScope::Host(HostScope::LocalVm),
            Environment::Project("proj-alan".into(), Some(WorkstationPlacement::LocalVm)),
        ),
        Ok(Environment::Project(
            "proj-alan".into(),
            Some(WorkstationPlacement::LocalVm)
        ))
    );
}

#[test]
fn client_files_cannot_mask_denied_process_access_or_revive_an_exited_agent() {
    use crate::{
        desktop::{install, namespace::PageContent, tests::live_root_instance},
        state::Store,
        worker::Intent,
    };
    use nsh_core::prelude::*;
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
