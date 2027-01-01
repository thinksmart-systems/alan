use super::*;
use crate::activity::tests::root_with_waiting_children;
use crate::worker::Intent;
use nsh_ui_sdk::AgentCoreHarness;

#[test]
fn monitor_routes_the_second_question_to_root_and_opens_exactly_one_live_tape() {
    let (mut h, (store, screen)) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install(store);
        crate::canvas::register_canvas_controls(store);
        on_host_event("inspect", move |_| store.open_agents_monitor());
        let screen = element_ref();
        (render(store).element_ref(&screen), (store, screen))
    });
    h.with_agent(move |_| {
        let mut i = root_with_waiting_children("A");
        i.snap.peers[1].requests = i.snap.peers[0].requests.clone();
        store.instances.set(vec![i]);
        store.open_agent("A".into(), "/agent/8".into());
    });
    let mut intents = h.with_agent(move |_| {
        store.draft.set("unfinished root message".into());
        store.close_monitor();
        store.record_intents()
    });
    h.core_mut().commit();
    h.core_mut().host_event("inspect", &serde_json::Value::Null);
    attention::press_id(&mut h, "alan.monitor.row.A./agent/13");
    let tape = find_press(&mut h, "Tape ↗", 0);
    let root = h.with_agent(move |_| {
        assert!(!store.yield_inspect_open.get());
        assert_eq!(
            store.current_inline_attention().unwrap().2.agent,
            "/agent/13"
        );
        store.answer_draft.set("draft answer".into());
        store.desktop.active_id()
    });
    tape(&mut h);
    let back = find_press(&mut h, "← Return", 0);
    tape(&mut h);
    h.with_agent(move |_| {
        let mut snap = store.focused().unwrap().snap;
        snap.agent = "/agent/13".into();
        snap.tape_frames = crate::model::parse_tape_frames(
            br#"{"kind":"message","role":"user","content":"shipping evidence"}"#,
            20,
        );
        store.record_frame("A", None, &snap);
    });
    let text = panel_text(&mut h, screen);
    assert!(
        text.contains("shipping evidence") && text.contains("Timeline"),
        "{text}"
    );
    assert!(!text.contains("Rewind last turn"));
    h.with_agent(move |_| {
        let d = store.desktop;
        assert_eq!(d.active_id(), root);
        assert_eq!(store.stage_tab.get(), StageTab::Conversation);
        assert_eq!(d.frames.with(|m| m.len()), 2);
        assert_eq!(d.board.with(|b| b.visible().count()), 3);
        assert_eq!(store.visible_agent().unwrap().snap.agent, "/agent/8");
    });
    back(&mut h);
    h.with_agent(move |_| {
        assert_eq!(store.desktop.active_id(), root);
        assert_eq!(store.draft.get(), "unfinished root message");
        assert_eq!(store.answer_draft.get(), "draft answer");
        assert_eq!(store.desktop.frames.with(|m| m.len()), 1);
    });
    while let Ok(intent) = intents.try_recv() {
        assert!(!matches!(
            intent,
            Intent::FocusAgent { .. } | Intent::Respond { .. }
        ));
    }
}

#[test]
fn a_replaced_request_cannot_take_over_a_monitor_click_or_a_draft() {
    let (mut h, store) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install(store);
        (view(), store)
    });
    h.with_agent(move |_| {
        let mut i = root_with_waiting_children("A");
        i.snap.peers[1].requests[0].review = None;
        store.instances.set(vec![i]);
        store.open_agent("A".into(), "/agent/8".into());
    });
    let stale = h.with_agent(move |_| {
        let a = store.inline_attention().remove(0);
        store.select_yield(&a);
        store.answer_draft.set("for old request".into());
        store
            .instances
            .update(|list| list[0].snap.peers[0].requests[0].review = Some("replacement".into()));
        a
    });
    h.with_agent(move |_| {
        store.review_from_monitor(&stale);
        assert!(store.desktop.root_review.get().is_none());
        assert!(store.yield_selection.get().is_none());
        assert!(store.answer_draft.get().is_empty());
        let other = store.attention().pop().unwrap();
        store.review_from_monitor(&other);
        assert!(store.yield_inspect_open.get());
        assert_eq!(store.current_yield().unwrap().2, other);
    });
}

#[test]
fn a_child_review_waits_for_the_host_roster_and_cannot_follow_a_replacement() {
    let (mut h, (store, screen)) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        install(store);
        let screen = element_ref();
        (render(store).element_ref(&screen), (store, screen))
    });
    h.with_agent(move |_| {
        let mut i = root_with_waiting_children("A");
        i.snap.agent = "/agent/13".into();
        i.agent = Some(i.snap.agent.clone());
        i.snap.requests = i.snap.peers[1].requests.clone();
        i.snap.peers_observed = Some(i.snap.observed.unwrap() - std::time::Duration::from_secs(1));
        store.instances.set(vec![i]);
        store.open_agent("A".into(), "/agent/13".into());
    });
    h.with_agent(move |_| {
        let a = store
            .attention()
            .into_iter()
            .find(|a| a.agent == "/agent/13")
            .unwrap();
        store.review_from_monitor(&a);
    });
    h.with_agent(move |_| {
        store.instances.update(|list| {
            let i = &mut list[0];
            assert_eq!(i.agent_path(), i.snap.root_agent);
            i.snap.agent = i.snap.root_agent.clone();
            i.snap.requests.clear();
            i.snapshot_epoch = i.focus_epoch;
        });
    });
    let text = panel_text(&mut h, screen);
    assert!(text.contains("Checking request…"), "{text}");
    h.with_agent(move |_| {
        // Even an exact match on the older Host feed must not mount actions.
        assert!(store.desktop.root_review.get().is_some());
        assert!(store.yield_selection.get().is_none());
        store.instances.update(|list| {
            let s = &mut list[0].snap;
            s.peers[1].requests[0].review = Some("new-question".into());
            s.peers_observed = Some(std::time::Instant::now());
        });
    });
    h.with_agent(move |_| {
        assert!(store.desktop.root_review.get().is_none());
        assert!(store.yield_selection.get().is_none());
        assert!(store.toast.get().unwrap().0.contains("Monitor"));
    });
}
