use super::*;
use crate::{
    client::Peer,
    model::{ActionReceipt, PendingRequest, ProcessNode, parse_tape_frames},
    work::ProjectRoot,
};
use serde_json::json;

fn mount(
    actions: Vec<ActionReceipt>,
    setup: impl FnOnce(&mut crate::client::Snapshot) + 'static,
) -> (nsh_ui_sdk::AgentCoreHarness, (Store, ElementRef)) {
    let (mut h, pair) = nsh_ui_sdk::AgentCoreHarness::mount_with(move || {
        let store = Store::new();
        let mut i = crate::agent_bridge::tests::mock_live_instance("A", "/agent/8", "/agent/8");
        i.snap.project_root = Some(ProjectRoot {
            boot_id: "A".into(),
            root_pid: 8,
            root_rollout_id: None,
            project_key: "p".into(),
        });
        i.snap.tape_frames = parse_tape_frames(
            br#"{"kind":"message","role":"user","content":"Check the layout"}"#,
            20,
        );
        i.snap.actions = actions;
        setup(&mut i.snap);
        store.instances.set(vec![i]);
        store.open_agent("A".into(), "/agent/8".into());
        let panel = element_ref();
        let show = signal(false);
        on_host_event("read", move |_| show.set(true));
        let body = when(move || show.get(), move || crate::tape_view::render(store));
        (
            view()
                .w(px(720.))
                .h(px(630.))
                .element_ref(&panel)
                .child(body),
            (store, panel),
        )
    });
    h.core_mut().host_event("read", &serde_json::Value::Null);
    (h, pair)
}

#[test]
fn solo_root_keeps_unlinked_reads_out_of_the_input_until_requested() {
    let read = ActionReceipt::from_files("a1", "read", "completed", r#"{"title":"earlier.txt"}"#);
    let (mut h, (_, panel)) = mount(vec![read], |s| s.action_count = 1);
    let show = find_press(&mut h, "▸ 1 unlinked action", 0);
    let before = panel_text(&mut h, panel);
    assert!(
        before.contains("Check the layout") && !before.contains("earlier.txt"),
        "{before}"
    );
    show(&mut h);
    let after = panel_text(&mut h, panel);
    assert!(
        after.contains("earlier.txt") && after.contains("Check the layout"),
        "{after}"
    );
}

#[test]
fn grouped_reads_keep_failures_visible_and_individual_results_reachable() {
    let actions = (1..=6)
        .map(|n| {
            let mut receipt = ActionReceipt::from_files(
                &format!("a{n}"),
                "read",
                if n == 5 { "failed" } else { "completed" },
                &json!({"title":format!("file-{n}")}).to_string(),
            );
            receipt.input_number = Some(1);
            receipt
        })
        .collect();
    let (mut h, (_, panel)) = mount(actions, |_| {});
    let show = find_press(&mut h, "Show", 0);
    let text = panel_text(&mut h, panel);
    assert!(
        text.contains("4 reads")
            && !text.contains("file-3")
            && text.contains("file-5")
            && text.contains("file-6"),
        "{text}"
    );
    show(&mut h);
    let hide = find_press(&mut h, "Less", 0);
    assert!(panel_text(&mut h, panel).contains("file-3"));
    hide(&mut h);
    assert!(!panel_text(&mut h, panel).contains("file-3"));
}

#[test]
fn root_shows_the_one_request_in_a_large_team_until_the_run_changes() {
    let mut a = ActionReceipt::from_files(
        "a1",
        "spawn_subagent",
        "completed",
        r#"{"background":true,"child_run_id":"run","child_pid":"9","title":"Check layout"}"#,
    );
    a.input_number = Some(1);
    let (mut h, (store, panel)) = mount(vec![a], |s| {
        s.peers_observed = Some(Instant::now());
        s.dispatches =
            serde_json::from_value(json!([{"root_pid":8,"child_pid":9,"child_run_id":"run",
        "running":true,"stream_name":"screen","role":"coordinator","action_id":"a1"}]))
            .unwrap();
        s.processes = (9..=137)
            .map(|pid| ProcessNode {
                pid,
                parent_pid: Some(if pid == 9 || pid == 137 { 8 } else { 9 }),
                agent_path: format!("/agent/{pid}"),
                title: format!("member-{pid}"),
                status: "running".into(),
            })
            .collect();
        let later = s.processes.iter_mut().find(|p| p.pid == 115).unwrap();
        let observed_node = Some(later.clone());
        later.status = "unknown".into();
        later.parent_pid = None;
        s.peers = vec![Peer {
            observed_node,
            path: "/agent/115".into(),
            requests: vec![PendingRequest::from_files(
                "r1",
                "confirmation",
                "Keep both drafts?",
                "{}",
            )],
            requests_complete: true,
            ..Default::default()
        }];
    });
    let expand = find_press(&mut h, "128 visible", 0);
    let initial = panel_text(&mut h, panel);
    assert!(
        initial.contains("Needs you · 1")
            && initial.contains("Keep both drafts?")
            && initial.contains("Tape · #115")
            && !initial.contains("member-11"),
        "{initial}"
    );
    expand(&mut h);
    let expanded = panel_text(&mut h, panel);
    assert!(
        expanded.contains("Tape · #115")
            && expanded.contains("member-136")
            && !expanded.contains("member-137")
    );
    h.with_agent(move |_| {
        store
            .instances
            .update(|list| list[0].snap.dispatches[0].child_run_id = "other".into())
    });
    let moved = panel_text(&mut h, panel);
    assert!(
        !moved.contains("Tape · #115")
            && !moved.contains("Needs you")
            && moved.contains("Check layout")
    );
}

#[test]
fn same_tape_keeps_later_root_turn_and_fork_reply_distinct() {
    use crate::work::{Choice, Destination, Origin};
    let mut a = ActionReceipt::from_files(
        "a1",
        "subagent:Explore",
        "completed",
        r#"{"background":true,"child_run_id":"branch","child_pid":"9","title":"Explore · pid 9 · completed"}"#,
    );
    a.input_number = Some(1);
    a.child_reply = Some("Group by work".into());
    let (mut h, (store, panel)) = mount(vec![a], |s| {
        s.tape_frames = parse_tape_frames(r#"{"kind":"message","role":"user","submission_id":"11111111-2222-4444-8888-111111111111","content":"Fork Tape · Explore\nTry another layout"}
{"kind":"message","role":"user","content":"Keep the original?"}
{"kind":"message","role":"assistant","content":"Original is unchanged"}"#.as_bytes(),20);
        s.dispatches = serde_json::from_value(json!([{"root_pid":8,"child_pid":9,"child_run_id":"branch",
            "running":false,"state":"completed","stream_name":"fork-11111111222244448888111111111111","role":"Explore","action_id":"a1"}])).unwrap();
        s.work = vec![Choice {
            root: s.project_root.clone().unwrap(),
            name: "fork-11111111222244448888111111111111".into(),
            title: "Explore".into(),
            persistent: Some(true),
            destination: Destination::Inspect("Idle".into()),
            origin: Some(Origin {
                stream: "review".into(),
                title: "Review".into(),
                point: alan_agent_protocol::TapePoint {
                    root: "b".repeat(64),
                    through_turn: 2,
                    recorded_at: "2026-12-31T01:00:00Z".into(),
                },
            }),
        }];
    });
    let expand = find_press(&mut h, "Fork · Explore", 0);
    let text = panel_text(&mut h, panel);
    assert!(
        text.contains("Try another layout")
            && text.contains("Review · turn 2")
            && text.contains("Fork · Explore")
            && text.contains("Group by work")
            && text.contains("Original is unchanged")
            && !text.contains("pid 9"),
        "{text}"
    );
    expand(&mut h);
    let expanded = panel_text(&mut h, panel);
    assert_eq!(expanded.matches("Fork · Explore").count(), 1, "{expanded}");
    // The accessibility tree includes the source tooltip even when closed.
    assert_eq!(
        expanded.matches("Review ·").count(),
        text.matches("Review ·").count(),
        "{expanded}"
    );
    assert!(
        expanded.contains("Output ↗") && expanded.contains("Result ↗"),
        "{expanded}"
    );
    expand(&mut h);
    assert_eq!(panel_text(&mut h, panel), text);
    h.with_agent(move |_| {
        store.instances.update(|list| {
            let s = &mut list[0].snap;
            s.tape_frames[0].submission_id = Some("33333333-4444-4333-8888-111111111111".into());
            s.dispatches[0].running = Some(true);
            s.dispatches[0].state = None;
        })
    });
    let text = panel_text(&mut h, panel);
    assert!(
        !text.contains("Review · turn 2")
            && !text.contains("Fork · Explore")
            && !text.contains("Group by work")
            && text.contains("Original is unchanged"),
        "{text}"
    );
}
