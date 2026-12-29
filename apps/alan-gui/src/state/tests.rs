use super::*;
use crate::discovery::HostStatus;

fn instance(boot: &str, link: Link, requests: usize) -> Instance {
    let mut snap = Snapshot {
        agent: "/agent/7".into(),
        ..Snapshot::default()
    };
    for n in 0..requests {
        snap.requests.push(PendingRequest::from_files(
            &format!("r{n}"),
            "confirmation",
            "Run tests",
            "{}",
        ));
    }
    Instance {
        candidate: Candidate {
            runtime_dir: "/tmp/alan-x".into(),
            status: HostStatus {
                version: 2,
                local_attachment_protocol_version: 4,
                boot_id: boot.into(),
                pid: 1,
                owner_kind: "cli".into(),
                readiness: "ready".into(),
                socket: "/tmp/alan-x/Alan OS/namespace.ap.sock".into(),
            },
        },
        agent: Some("/agent/7".into()),
        focus_epoch: 0,
        snapshot_epoch: 0,
        link,
        snap,
        live: String::new(),
        output_watermark: 0,
        writes: Vec::new(),
        managed: false,
        ephemeral: false,
        project_name: None,
        project_dir: None,
        posture: String::new(),
    }
}

#[test]
fn new_view_detaches_both_project_and_process_without_starting_work() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        crate::desktop::install(store);
        (view(), store)
    });
    harness.with_agent(move |_| {
        let mut child = instance("a", Link::Live, 0);
        child.snap.root_agent = "/agent/8".into();
        store.instances.set(vec![child]);
        store.focus.set(Some("a".into()));
        store.selected_project.set(Some("source".into()));
    });
    // Record only the New action, after the original tile starts observing its process.
    let mut rx = harness.with_agent(move |_| store.record_intents());
    harness.with_agent(move |_| {
        assert_eq!(store.focus_view()["kind"], "agent");
        store.draft.set("child draft".into());
        store.new_view();
    });
    harness.with_agent(move |_| {
        assert_eq!(store.focus_view()["kind"], "blank");
        assert!(store.focused().is_none() && store.selected_project.get().is_none());
        assert!(store.draft.get().is_empty());
        assert!(rx.try_recv().is_err());
        store.step(-1);
    });
    harness.with_agent(move |_| assert_eq!(store.draft.get(), "child draft"));
}

#[test]
fn late_child_completion_cannot_settle_or_notify_another_boot() {
    use crate::submissions::InputWrite;
    use alan_agent_protocol::UiInputStatus;
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let make = |boot| {
            let mut i = instance(boot, Link::Live, 0);
            for (agent, id) in [
                ("/agent/7", "mine"),
                ("/agent/7", "other"),
                ("/agent/9", "mine"),
            ] {
                i.writes
                    .push(InputWrite::from_result(agent, id.into(), Ok(())).unwrap());
            }
            i
        };
        store.instances.set(vec![make("old"), make("new")]);
        store.focus.set(Some("new".into()));
        let settle = |key: &str| {
            store.apply(Update::InputEnded {
                key: key.into(),
                agent: "/agent/7".into(),
                id: "mine".into(),
                status: UiInputStatus::Cancelled,
                missed_steer: None,
            })
        };
        settle("old");
        assert!(store.toast.get().is_none());
        assert!(store.child_results("new", "/agent/7").is_empty());
        assert!(store.child_results("old", "/agent/9").is_empty());
        assert_eq!(
            store.child_results("old", "/agent/7"),
            ["Message cancelled"]
        );
        // The original child can exit before the user returns.
        store.edit("old", |i| {
            i.snap.child_issue = Some(crate::client::ChildIssue::Exited);
            i.select_agent("/agent/9".into());
        });
        store.focus.set(Some("old".into()));
        store.apply(Update::InputEnded {
            key: "old".into(),
            agent: "/agent/7".into(),
            id: "late".into(),
            status: UiInputStatus::Failed,
            missed_steer: None,
        });
        assert!(store.toast.get().is_none());
        store.edit("old", |i| {
            i.select_agent("/agent/7".into());
        });
        assert_eq!(store.child_results("old", "/agent/7"), ["Message failed"]);
        store.focus.set(Some("new".into()));
        assert_eq!(store.focused().unwrap().writes.len(), 3);
        let remaining = store.instances.get()[0].writes.clone();
        assert_eq!(remaining.len(), 2);
        assert_eq!(remaining[0].id, "other");
        assert_eq!(remaining[1].agent, "/agent/9");
        settle("new");
        let (message, ok) = store.toast.get().unwrap();
        assert!(!ok);
        assert_eq!(message, "Message cancelled");
        assert!(
            store
                .receipts
                .get()
                .iter()
                .any(|r| r.boot == "new" && r.agent == "/agent/7" && r.id == "mine")
        );
        store.toast.set(None);
        store.apply(Update::InputEnded {
            key: "new".into(),
            agent: "/agent/7".into(),
            id: "next".into(),
            status: UiInputStatus::Completed,
            missed_steer: None,
        });
        assert!(store.toast.get().is_none());
        assert!(store.child_results("new", "/agent/7").is_empty());
    });
}

#[test]
fn terminal_handoff_requires_a_live_concrete_target() {
    let boot = "0b6c1d2e-0000-4000-8000-000000000001";
    let mut i = instance(boot, Link::Live, 0);
    assert!(i.attach_command().is_none());
    i.snap.processes.push(crate::model::ProcessNode {
        pid: 7,
        agent_path: "/agent/7".into(),
        parent_pid: None,
        status: "running".into(),
        title: String::new(),
    });
    assert_eq!(
        i.attach_command().unwrap(),
        format!("alan attach --runtime-dir /tmp/alan-x --agent /agent/7 --boot-id {boot}")
    );
    i.snap.child_issue = Some(crate::client::ChildIssue::Unavailable);
    assert!(i.attach_command().is_none());
    i.snap.child_issue = None;
    i.agent = Some("/agent/9".into());
    assert!(i.attach_command().is_none());
    i.agent = Some("/agent/7".into());
    i.snap.processes[0].status = "exited".into();
    assert!(i.attach_command().is_none());
    i.snap.processes[0].status = "running".into();
    i.link = Link::Lost("disconnected".into());
    assert!(i.attach_command().is_none());
}

#[test]
fn managed_instance_uses_project_name_as_label() {
    let mut i = instance("cccccccc-1", Link::Live, 0);
    i.managed = true;
    i.project_name = Some("alan".into());
    assert_eq!(i.label(), "alan");
}

#[test]
fn attention_spans_live_instances_only_with_routable_sources() {
    let list = vec![
        instance("aaaaaaaa-1", Link::Live, 2),
        instance("bbbbbbbb-2", Link::Lost("gone".into()), 1),
    ];
    let attention = collect_attention(&list);
    assert_eq!(attention.len(), 2);
    assert_eq!(attention[1].agent, "/agent/7");
    assert_eq!(attention[1].source, "/agent/7/requests/r1");
    assert_eq!(attention[0].instance_label, "alan · aaaaaaaa");
    assert_eq!(list[0].state_text(), "needs you");
    assert_eq!(list[1].state_text(), "disconnected");
}

#[test]
fn attention_identity_and_equality_distinguish_agent_processes() {
    let mut root_inst = instance("aaaaaaaa-1", Link::Live, 1);
    root_inst.agent = Some("/agent/root".into());
    root_inst.snap.agent = "/agent/root".into();
    root_inst.snap.requests[0].id = "r0".into();
    let mut child_inst = root_inst.clone();
    child_inst.agent = Some("/agent/7".into());
    child_inst.snap.agent = "/agent/7".into();
    let a_root = collect_attention(&[root_inst]).pop().unwrap();
    let a_child = collect_attention(&[child_inst]).pop().unwrap();
    assert_ne!(a_root.identity(), a_child.identity());
    assert_ne!(a_root, a_child);
}

#[test]
fn collect_attention_suppresses_stale_snapshot_during_agent_switch() {
    let mut switching = instance("aaaaaaaa-1", Link::Live, 1);
    switching.agent = Some("/agent/9".into());
    assert!(!switching.snap_current());
    assert_eq!(switching.state_text(), "switching");
    assert!(collect_attention(std::slice::from_ref(&switching)).is_empty());

    switching.snap.agent = "/agent/9".into();
    assert!(switching.snap_current());
    let attention = collect_attention(&[switching]);
    assert_eq!(attention.len(), 1);
    assert_eq!(attention[0].agent, "/agent/9");
}

#[test]
fn root_replacement_at_same_epoch_advances_selected_agent_and_snapshot() {
    let mut inst = instance("aaaaaaaa-1", Link::Live, 1);
    assert!(inst.apply_live("/agent/8".into(), 0));
    assert_eq!(inst.agent.as_deref(), Some("/agent/8"));
    assert!(!inst.snap_current());
    assert_eq!(inst.state_text(), "switching");
    assert!(collect_attention(std::slice::from_ref(&inst)).is_empty());

    inst.apply_output("/agent/7", "stale", 10, 0);
    assert!(inst.live.is_empty());

    let mut replacement = Snapshot {
        agent: "/agent/8".into(),
        activity: Activity::Running,
        ..Snapshot::default()
    };
    replacement.requests.push(PendingRequest::from_files(
        "r0",
        "confirmation",
        "Approve replacement",
        "{}",
    ));
    inst.apply_snapshot(replacement, 0);
    assert!(inst.snap_current());
    inst.apply_output("/agent/8", "live ok", 7, 0);
    assert_eq!(inst.live, "live ok");
    let attention = collect_attention(&[inst]);
    assert_eq!(attention.len(), 1);
    assert_eq!(attention[0].agent, "/agent/8");
}

#[test]
fn stale_epoch_updates_are_ignored_after_rapid_agent_switch() {
    let mut inst = instance("aaaaaaaa-1", Link::Live, 0);
    assert_eq!(inst.select_agent("/agent/8".into()), Some(1));
    assert_eq!(inst.select_agent("/agent/9".into()), Some(2));

    assert!(!inst.apply_live("/agent/8".into(), 1));
    assert_eq!(inst.agent.as_deref(), Some("/agent/9"));
    inst.apply_snapshot(
        Snapshot {
            agent: "/agent/8".into(),
            ..Snapshot::default()
        },
        1,
    );
    assert_eq!(inst.snap.agent, "/agent/7");

    assert!(inst.apply_live("/agent/9".into(), 2));
    inst.apply_snapshot(
        Snapshot {
            agent: "/agent/9".into(),
            activity: Activity::Running,
            ..Snapshot::default()
        },
        2,
    );
    inst.apply_output("/agent/8", "stale", 5, 1);
    inst.apply_output("/agent/9", "fresh", 5, 2);
    assert_eq!(inst.snap.agent, "/agent/9");
    assert_eq!(inst.live, "fresh");
}

#[test]
fn late_output_chunks_before_snapshot_watermark_are_ignored() {
    let mut inst = instance("aaaaaaaa-1", Link::Live, 0);
    inst.snap.activity = Activity::Running;
    inst.apply_output("/agent/7", "hel", 10, 0);
    assert_eq!(inst.live, "hel");

    inst.apply_snapshot(
        Snapshot {
            agent: "/agent/7".into(),
            activity: Activity::Idle,
            output_offset: 25,
            ..Snapshot::default()
        },
        0,
    );
    assert!(inst.live.is_empty());
    assert_eq!(inst.output_watermark, 25);

    // Late chunk already covered by the committed snapshot must not recreate `live`.
    inst.apply_output("/agent/7", "lo world", 25, 0);
    assert!(inst.live.is_empty());

    // Later output from a new turn beyond the watermark streams normally.
    inst.apply_output("/agent/7", "next", 32, 0);
    assert_eq!(inst.live, "next");
}

#[test]
fn streaming_output_coalesces_and_does_not_wake_instances_subscribers() {
    use std::cell::Cell;
    use std::rc::Rc;

    let instance_wakes = Rc::new(Cell::new(0usize));
    let live_wakes = Rc::new(Cell::new(0usize));
    let iw = instance_wakes.clone();
    let lw = live_wakes.clone();

    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(move || {
        let store = Store::new();
        let iw = iw.clone();
        effect(move || {
            let _ = store.with_focused(|i| i.snap.messages.len());
            iw.set(iw.get() + 1);
        });
        effect(move || {
            let _ = store.focused_live();
            lw.set(lw.get() + 1);
        });
        (view(), store)
    });

    harness.with_agent(move |_| {
        let mut inst = instance("boot-1", Link::Live, 0);
        inst.snap.activity = Activity::Running;
        inst.output_watermark = 10;
        store.instances.set(vec![inst]);
        store.focus.set(Some("boot-1".into()));
    });

    let iw_before = instance_wakes.get();
    let lw_before = live_wakes.get();

    harness.with_agent(move |_| {
        store.apply_batch(vec![
            Update::Output {
                key: "boot-1".into(),
                agent: "/agent/7".into(),
                epoch: 0,
                end_offset: 8, // stale, <= watermark 10
                text: "stale ".into(),
            },
            Update::Output {
                key: "boot-1".into(),
                agent: "/agent/7".into(),
                epoch: 0,
                end_offset: 15,
                text: "hello".into(),
            },
            Update::Output {
                key: "boot-1".into(),
                agent: "/agent/7".into(),
                epoch: 0,
                end_offset: 21,
                text: " world".into(),
            },
        ]);
        assert_eq!(store.focused_live(), "hello world");
    });

    // Instances subscribers must NOT wake on streaming output.
    assert_eq!(instance_wakes.get(), iw_before);
    // Coalesced batch must wake live subscribers only once.
    assert_eq!(live_wakes.get(), lw_before + 1);

    // Committing a snapshot clears live output and advances the watermark.
    harness.with_agent(move |_| {
        store.apply(Update::Snapshot {
            key: "boot-1".into(),
            epoch: 0,
            snap: Box::new(Snapshot {
                agent: "/agent/7".into(),
                activity: Activity::Idle,
                output_offset: 25,
                ..Snapshot::default()
            }),
        });
        assert!(!store.focused_has_live());
        store.apply(Update::Output {
            key: "boot-1".into(),
            agent: "/agent/7".into(),
            epoch: 0,
            end_offset: 25,
            text: "late".into(),
        });
        assert!(!store.focused_has_live());
    });
}

#[test]
fn preview_is_single_line_and_bounded() {
    assert_eq!(preview("\n  hello world\nmore", 20), "hello world");
    assert_eq!(preview("abcdefgh", 5), "abcd…");
}

#[test]
fn v03_workbench_defaults_match_spec() {
    assert_eq!(StageTab::default(), StageTab::Conversation);
    assert_eq!(ThemeMode::default(), ThemeMode::System);
    assert_eq!(SettingsTab::default(), SettingsTab::General);
    let dir = std::env::temp_dir();
    assert!(same_dir(&dir, &dir));
}

#[test]
fn mount_chip_and_instance_badge_helpers_behave_cleanly() {
    let mut chips = Vec::new();
    let mut recent = Vec::new();
    let dir = std::env::temp_dir();

    add_mount_chip_in(
        &mut chips,
        dir.clone(),
        false,
        Some("g1".into()),
        Some("/mnt/g1".into()),
    );
    record_recent_mount_in(&mut recent, dir.display().to_string());
    assert_eq!(
        chips,
        vec![MountChip {
            path: dir.clone(),
            read_write: false,
            grant_id: Some("g1".into()),
            namespace_path: Some("/mnt/g1".into()),
        }]
    );
    toggle_mount_chip_rw_in(&mut chips, &dir, None, None);
    assert!(chips[0].read_write);
    assert!(chips[0].grant_id.is_none());
    add_mount_chip_in(&mut chips, dir.clone(), false, None, None);
    assert_eq!(chips.len(), 1);
    assert!(!chips[0].read_write);
    record_recent_mount_in(&mut recent, dir.display().to_string());
    assert_eq!(recent.len(), 1);
    remove_mount_chip_in(&mut chips, &dir);
    assert!(chips.is_empty());

    let mut tty_inst = instance("dddddddd-1", Link::Live, 0);
    tty_inst.snap.root_agent = "/agent/1".into();
    tty_inst.agent = Some("/agent/42".into());
    assert!(tty_inst.is_tty());
    assert_eq!(tty_inst.pid_badge().as_deref(), Some("#42"));
    tty_inst.managed = true;
    tty_inst.agent = Some("/agent/1".into());
    assert!(!tty_inst.is_tty());
    assert!(tty_inst.pid_badge().is_none());
}

#[test]
fn only_the_launch_boot_and_original_root_can_consume_input() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        crate::desktop::install(store);
        (view(), store)
    });
    let chip = harness.with_agent(move |_| {
        let mut rx = store.record_intents();
        let dir = PathBuf::from("/fixture/same");
        let make = |boot| {
            let mut i = instance(boot, Link::Attaching, 0);
            i.project_dir = Some(dir.clone());
            i.managed = true;
            i
        };
        store.instances.set(vec![make("wanted"), make("another")]);
        let chip = MountChip::new(dir.clone(), false);
        let bind = || {
            let prompts = BoundPrompts {
                root: "/agent/7".into(),
                project: Some("source".into()),
                inputs: vec![("first".into(), false, vec![chip.clone()])],
            };
            store
                .awaiting_root
                .with(|map| map.insert("wanted".into(), prompts))
        };
        let live = |key: &str, agent: &str| {
            store.apply(Update::Live {
                key: key.into(),
                agent: agent.into(),
                epoch: 0,
            })
        };
        store.open_agent("wanted".into(), "/agent/root".into(), false);
        store.new_unbound_view();
        let foreground = store.focus_view();
        bind();
        live("another", "/agent/7");
        assert!(rx.try_recv().is_err());
        live("wanted", "/agent/7");
        assert!(
            matches!(rx.try_recv(),Ok(Intent::Submit{key,agent,mounts,body,..}) if
            key=="wanted" && agent=="/agent/7" && mounts==vec![chip.clone()] && body=="first")
        );
        assert_eq!(store.focus_view(), foreground);
        store.step(-1);
        assert_eq!(store.focus_view()["path"], "/agent/7");
        store.new_unbound_view();
        live("wanted", "/agent/7");
        assert!(rx.try_recv().is_err());
        bind();
        store.selected_project.set(Some("source".into()));
        live("wanted", "/agent/10");
        live("wanted", "/agent/7");
        assert!(rx.try_recv().is_err());
        assert!(store.awaiting_root.with(|map| map.is_empty()));
        chip
    });
    harness.with_agent(move |_| {
        assert_eq!(store.draft.get_untracked(), "first");
        assert_eq!(store.mount_chips.get_untracked(), vec![chip]);
    });
}

#[test]
fn concurrent_start_prompts_preserve_per_project_fifo_and_lock() {
    let mut prompts = HashMap::new();
    let dir_a = PathBuf::from("/tmp/proj-a");
    let dir_b = PathBuf::from("/tmp/proj-b");
    let chip = MountChip::new(PathBuf::from("/tmp/notes"), false);
    enqueue_start_prompt(
        &mut prompts,
        &dir_a,
        "first-a".into(),
        false,
        vec![chip.clone()],
    );
    enqueue_start_prompt(&mut prompts, &dir_b, "first-b".into(), true, Vec::new());
    enqueue_start_prompt(&mut prompts, &dir_a, "second-a".into(), true, Vec::new());

    assert_eq!(
        take_start_prompts(&mut prompts, &dir_a),
        vec![
            ("first-a".into(), false, vec![chip]),
            ("second-a".into(), true, Vec::new()),
        ]
    );
    assert!(take_start_prompts(&mut prompts, &dir_a).is_empty());
    assert_eq!(
        take_start_prompts(&mut prompts, &dir_b),
        vec![("first-b".into(), true, Vec::new())]
    );

    let mut waking = HashSet::new();
    assert!(mark_waking(&mut waking, &dir_a));
    assert!(!mark_waking(&mut waking, &dir_a));
    assert!(mark_waking(&mut waking, &dir_b));
    clear_waking(&mut waking, &dir_a);
    assert!(mark_waking(&mut waking, &dir_a));
}

#[test]
fn focus_agent_syncs_instance_and_project_selection() {
    let mut inst_a = instance("aaaaaaaa-1", Link::Live, 0);
    inst_a.project_dir = Some(PathBuf::from("/tmp/proj-a"));
    let mut inst_b = instance("bbbbbbbb-1", Link::Live, 0);
    inst_b.project_dir = Some(PathBuf::from("/tmp/proj-b"));
    let inst_adhoc = instance("cccccccc-1", Link::Live, 0);

    let projects = vec![
        crate::cli_bridge::ProjectRecordDto {
            project_key: "proj-a".into(),
            canonical_root_path: PathBuf::from("/tmp/proj-a"),
            grant_ref: None,
            counts: crate::cli_bridge::ProjectCountsDto::default(),
            active_non_archived: 0,
            unread_inbox_count: 0,
            streams: Vec::new(),
        },
        crate::cli_bridge::ProjectRecordDto {
            project_key: "proj-b".into(),
            canonical_root_path: PathBuf::from("/tmp/proj-b"),
            grant_ref: None,
            counts: crate::cli_bridge::ProjectCountsDto::default(),
            active_non_archived: 0,
            unread_inbox_count: 0,
            streams: Vec::new(),
        },
    ];

    let instances = vec![inst_a, inst_b, inst_adhoc];
    let matched_b = matched_project_for_instance_in(&instances, &projects, &[], "bbbbbbbb-1")
        .map(|p| p.project_key.as_str());
    assert_eq!(matched_b, Some("proj-b"));
    assert!(matched_project_for_instance_in(&instances, &projects, &[], "cccccccc-1").is_none());

    // Switching across instances A -> B must synchronize selection and inbox.
    assert!(should_sync_instance_for_focus(
        Some("aaaaaaaa-1"),
        Some("proj-a"),
        "bbbbbbbb-1",
        matched_b,
    ));
    // Switching agents inside the already-synchronized instance must not clear inbox.
    assert!(!should_sync_instance_for_focus(
        Some("bbbbbbbb-1"),
        Some("proj-b"),
        "bbbbbbbb-1",
        matched_b,
    ));
    // Desynced project for the active instance must resynchronize.
    assert!(should_sync_instance_for_focus(
        Some("bbbbbbbb-1"),
        Some("proj-a"),
        "bbbbbbbb-1",
        matched_b,
    ));
    // Ad-hoc instance with no project must clear stale selected_project.
    assert!(should_sync_instance_for_focus(
        Some("cccccccc-1"),
        Some("proj-a"),
        "cccccccc-1",
        None,
    ));
}

#[test]
fn theme_mode_resolves_system_and_round_trips_wire_values() {
    assert!(ThemeMode::System.resolve(true));
    assert!(!ThemeMode::System.resolve(false));
    assert!(ThemeMode::Dark.resolve(false));
    assert!(!ThemeMode::Light.resolve(true));
    for mode in [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark] {
        assert_eq!(ThemeMode::from_wire(mode.to_wire()), Some(mode));
    }
    assert_eq!(parse_theme_mode("black"), ThemeMode::Dark);
    assert_eq!(parse_theme_mode("field-silver"), ThemeMode::System);
    assert_eq!(ThemeMode::System.next(), ThemeMode::Light);
    assert_eq!(ThemeMode::Dark.next(), ThemeMode::System);
}

#[test]
fn ephemeral_project_launch_preserves_queued_prompts() {
    let project_dir = PathBuf::from("/tmp/ephemeral-proj");
    let mut prompts = HashMap::new();
    enqueue_start_prompt(
        &mut prompts,
        &project_dir,
        "first prompt".into(),
        false,
        Vec::new(),
    );
    assert_eq!(
        take_start_prompts(&mut prompts, &project_dir),
        vec![("first prompt".into(), false, Vec::new())]
    );
    let mut scratchpad = instance("ffffffff-1", Link::Live, 0);
    scratchpad.managed = true;
    scratchpad.ephemeral = true;
    scratchpad.project_dir = None;
    assert!(scratchpad.is_scratchpad());
}

#[test]
fn empty_command_prefix_submission_is_rejected_by_draft_gate() {
    assert_eq!(evaluate_draft_submit("   "), DraftSubmitGate::IgnoreEmpty);
    for invalid in ["!", "!   ", "   !  "] {
        assert_eq!(
            evaluate_draft_submit(invalid),
            DraftSubmitGate::Reject("Enter a command after !".into())
        );
    }
    assert_eq!(evaluate_draft_submit("!pwd"), DraftSubmitGate::Proceed);
    assert_eq!(evaluate_draft_submit(":force"), DraftSubmitGate::Proceed);
}

#[test]
fn rebinding_known_project_preserves_streams_and_counts() {
    use crate::cli_bridge::{ProjectCountsDto, WorkstreamDto};

    let existing = ProjectRecordDto {
        project_key: "proj-1".into(),
        canonical_root_path: PathBuf::from("/tmp/proj-1"),
        grant_ref: Some("grant-a".into()),
        counts: ProjectCountsDto {
            idle: 1,
            ..Default::default()
        },
        active_non_archived: 1,
        unread_inbox_count: 3,
        streams: vec![WorkstreamDto {
            name: "feat-x".into(),
            scope: "Build feature X".into(),
            persistence: "persistent".into(),
            state: "idle".into(),
            write_mode: "worktree".into(),
            worktree_ref: None,
            cron_binding: None,
            updated_at: String::new(),
        }],
    };
    let mut replaced = existing.clone();
    replaced.project_key = "old-key".into();
    let mut list = vec![replaced, existing];
    let rebound = ProjectRecordDto {
        project_key: "proj-1".into(),
        canonical_root_path: PathBuf::from("/tmp/proj-1"),
        grant_ref: None,
        counts: ProjectCountsDto::default(),
        active_non_archived: 0,
        unread_inbox_count: 0,
        streams: Vec::new(),
    };

    upsert_bound_project_in(&mut list, rebound);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].streams.len(), 1);
    assert_eq!(list[0].unread_inbox_count, 3);
    assert_eq!(list[0].active_non_archived, 1);
    assert_eq!(list[0].grant_ref.as_deref(), Some("grant-a"));
}

#[test]
fn open_in_editor_is_suppressed_during_agent_action() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let mut inst = instance("boot-1", Link::Live, 0);
        inst.project_dir = Some(PathBuf::from("/tmp/alan-test-project"));
        store.instances.set(vec![inst]);
        store.focus.set(Some("boot-1".into()));

        nsh_ui_sdk::with_agent_action_guard(|| {
            assert!(nsh_ui_sdk::is_agent_action_in_progress());
            store.open_in_editor();
        });
        assert!(!nsh_ui_sdk::is_agent_action_in_progress());
        assert!(store.toast.get().is_none());
    });
}

#[test]
fn canonical_attach_vs_own_preserves_quit_confirmation_and_detach_semantics() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let mut rx = store.record_intents();
        // Attached to an externally owned canonical host (`managed = false`):
        // even with running work, Quit does not claim ownership or prompt to stop it.
        let mut external = instance("canonical-ext", Link::Live, 0);
        external.managed = false;
        external.snap.activity = Activity::Running;
        external.snap.observed = Some(std::time::Instant::now());
        external.snap.peers_observed = external.snap.observed;
        external.snap.census_complete = true;
        external.snap.processes = vec![crate::model::ProcessNode {
            pid: 7,
            agent_path: "/agent/7".into(),
            parent_pid: None,
            title: "Root".into(),
            status: "running".into(),
        }];
        store.instances.set(vec![external]);
        assert!(!store.owns_canonical_host());
        assert!(!store.stop_summary().contains("canonical-ext"));

        // Owned canonical host (`managed = true`) with running work requires Quit confirmation.
        store.instances.update(|list| list[0].managed = true);
        store.request_quit();
        assert!(store.confirm_quit.get_untracked());
        store.cancel_shutdown();
        assert!(!store.confirm_quit.get_untracked());
        assert!(rx.try_recv().is_err());
    });
}

#[test]
fn external_workstream_peer_delegation_surfaces_live_yield_and_takeover_handback() {
    use crate::client::Peer;
    use crate::desktop::agents_monitor::{
        AgentSource, AgentState, apply_delegation, project_agents,
    };
    use crate::desktop::delegation::parse_control;
    use crate::model::{PendingRequest, ProcessNode};

    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let mut rx = store.record_intents();
        let now = std::time::Instant::now();
        let mut canonical = instance("canonical-1", Link::Live, 0);
        canonical.managed = true;
        canonical.snap.root_agent = "/agent/7".into();
        canonical.snap.agent = "/agent/7".into();
        canonical.snap.observed = Some(now);
        canonical.snap.peers_observed = Some(now);
        canonical.snap.census_complete = true;
        canonical.snap.requests_complete = true;
        canonical.snap.processes = vec![
            ProcessNode {
                pid: 7,
                agent_path: "/agent/7".into(),
                parent_pid: None,
                title: "Root".into(),
                status: "running".into(),
            },
            ProcessNode {
                pid: 12,
                agent_path: "/agent/12".into(),
                parent_pid: Some(7),
                title: "Codex MCP task".into(),
                status: "running".into(),
            },
        ];
        canonical.snap.peers = vec![Peer {
            path: "/agent/12".into(),
            activity: Activity::Idle,
            delegation: parse_control(b"active 11"),
            requests_complete: true,
            requests: vec![],
            messages: vec![],
            ..Default::default()
        }];
        store.instances.set(vec![canonical]);

        // Externally delegated peer workstream appears live with External badge and Takeover control.
        let entries = project_agents(&store.instances.get_untracked());
        let ext = entries
            .iter()
            .find(|e| e.agent_path == "/agent/12")
            .expect("peer workstream projected");
        assert_eq!(ext.source, AgentSource::External);
        assert_eq!(ext.state, AgentState::ExternalActive);
        assert_eq!(ext.delegation, Some(("takeover", 11)));

        // Clicking Take Over dispatches Control::Delegation("takeover", 11) for the peer agent.
        apply_delegation(store, "canonical-1", "/agent/12", "takeover", 11);
        assert!(matches!(
            rx.try_recv(),
            Ok(Intent::Control {
                ref key,
                ref agent,
                operation: Control::Delegation("takeover", 11)
            }) if key == "canonical-1" && agent == "/agent/12"
        ));

        // Stale revision is rejected without sending control.
        apply_delegation(store, "canonical-1", "/agent/12", "takeover", 10);
        assert!(rx.try_recv().is_err());

        // Human-only Yield on peer workstream promotes it to NeedsYou and attention list.
        store.instances.update(|list| {
            list[0].snap.peers[0].delegation = parse_control(b"held 12");
            list[0].snap.peers[0]
                .requests
                .push(PendingRequest::from_files(
                    "req-1",
                    "approval",
                    "Approve host write?",
                    "",
                ));
        });
        let entries = project_agents(&store.instances.get_untracked());
        let ext = entries
            .iter()
            .find(|e| e.agent_path == "/agent/12")
            .expect("peer workstream");
        assert_eq!(ext.state, AgentState::NeedsYou);
        assert_eq!(ext.delegation, Some(("handback", 12)));
        assert_eq!(collect_attention(&store.instances.get_untracked()).len(), 1);

        // Hand-back dispatches cleanly for the peer agent.
        apply_delegation(store, "canonical-1", "/agent/12", "handback", 12);
        assert!(matches!(
            rx.try_recv(),
            Ok(Intent::Control {
                ref agent,
                operation: Control::Delegation("handback", 12),
                ..
            }) if agent == "/agent/12"
        ));
    });
}

#[test]
fn open_session_wire_protocol_reuses_single_canonical_socket_for_multiple_projects() {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;

    let dir = std::env::temp_dir().join(format!("alan-gui-open-session-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let sock = dir.join(crate::discovery::SOCKET_FILE);
    let listener = UnixListener::bind(&sock).unwrap();

    let server = std::thread::spawn(move || {
        let mut received = Vec::new();
        for next_pid in [10u64, 11u64] {
            let (mut stream, _) = listener.accept().unwrap();
            let mut len_buf = [0u8; 4];
            stream.read_exact(&mut len_buf).unwrap();
            let len = u32::from_be_bytes(len_buf) as usize;
            let mut body = vec![0u8; len];
            stream.read_exact(&mut body).unwrap();
            let req: serde_json::Value = serde_json::from_slice(&body).unwrap();
            received.push(req);
            let resp = serde_json::json!({
                "boot_id": "canonical-boot",
                "session": {
                    "boot_id": "canonical-boot",
                    "pid": next_pid,
                    "agent_path": format!("/agent/{next_pid}"),
                    "grants": [],
                },
                "error": null,
            });
            let bytes = serde_json::to_vec(&resp).unwrap();
            stream
                .write_all(&(bytes.len() as u32).to_be_bytes())
                .unwrap();
            stream.write_all(&bytes).unwrap();
        }
        received
    });

    let candidate = Candidate {
        runtime_dir: dir.clone(),
        status: HostStatus {
            version: 2,
            local_attachment_protocol_version: 4,
            boot_id: "canonical-boot".into(),
            pid: std::process::id(),
            owner_kind: "desktop_app".into(),
            readiness: "ready".into(),
            socket: sock,
        },
    };
    let s1 = crate::client::open_session_sync(
        &candidate,
        Path::new("/tmp/project-alpha"),
        LaunchMode::Fresh,
        Posture::Governed,
        &[],
    )
    .unwrap();
    let s2 = crate::client::open_session_sync(
        &candidate,
        Path::new("/tmp/project-beta"),
        LaunchMode::Fresh,
        Posture::Smart,
        &[],
    )
    .unwrap();
    assert_eq!(s1.agent_path, "/agent/10");
    assert_eq!(s2.agent_path, "/agent/11");

    let reqs = server.join().unwrap();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0]["op"], "open_session");
    assert!(reqs[0].get("cwd").is_none());
    assert_eq!(reqs[0]["host_mounts"][0]["host_path"], "/tmp/project-alpha");
    assert_eq!(reqs[0]["trust_posture"], "governed");
    assert!(reqs[1].get("cwd").is_none());
    assert_eq!(reqs[1]["host_mounts"][0]["host_path"], "/tmp/project-beta");
    assert_eq!(reqs[1]["trust_posture"], "confined_smart");
    std::fs::remove_dir_all(dir).unwrap();
}

impl Store {
    pub(crate) fn record_intents(&self) -> tokio::sync::mpsc::UnboundedReceiver<Intent> {
        let (bridge, rx) = Bridge::recording();
        self.bridge.replace(Some(bridge));
        rx
    }
}
