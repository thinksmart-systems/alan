use super::*;
use crate::model::{ActionReceipt, parse_tape};
use serde_json::json;
fn result(action: &str, sid: &str) -> ActionReceipt {
    let program:crate::method::program::Program=serde_json::from_value(json!({
        "run":"size","definitions":{"size":{"input":"list","output":"int","body":{"typescript":"(xs: number[]) => xs.length"}}},
        "examples":[{"run":"size","input":[1,2],"want":2}]
    })).unwrap();
    let output =
        json!({"proposal":program,"revision":program.revision().unwrap(),"result":2,"input":[1,2]});
    let meta =
        json!({"submission_id":sid,"call_id":format!("call-{action}"),"exit_code":0}).to_string();
    let mut a = ActionReceipt::from_files(action, "check_command", "completed", &meta);
    a.evaluation = a.checked_output(&meta, output.to_string().as_bytes());
    assert!(a.evaluation.is_some());
    a
}

#[test]
fn checked_output_in_prose_keeps_the_selected_action_and_refuses_stale_targets() {
    let (mut h, s) = AgentCoreHarness::mount_with(|| {
        let s = Store::new();
        let mut a = work("A", "one", "failed");
        a.snap.actions = vec![result("a0", "other"), result("a2", "s"), result("a1", "s")];
        a.snap.messages=parse_tape(br#"{"kind":"message","role":"assistant","content":"I counted two.","submission_id":"s","final_response":true}"#,2);
        s.instances.set(vec![a, work("B", "two", "unknown")]);
        s.focus.set(Some("A".into()));
        let reply = {
            s.with_focused(|i| i.snap.messages.last().cloned())
                .flatten()
                .and_then(|m| personal::review_action(s, &m))
                .unwrap_or_else(view)
        };
        (column().child(reply).child(palette::render(s)), s)
    });
    h.core_mut().host_event("inspect", &serde_json::Value::Null);
    h.core_mut().remount();
    let frame = h.core_mut().commit().unwrap();
    let later =
        crate::desktop::product_gate::press_in(&mut h, &frame.items, "Review command · a2", 0);
    let choose =
        crate::desktop::product_gate::press_in(&mut h, &frame.items, "Review command · a1", 0);
    choose(&mut h);
    h.with_agent(move |_| {
        assert!(s.desktop.editing_method.get_untracked());
        assert_eq!(
            s.desktop
                .method_trial
                .get_untracked()
                .unwrap()
                .selected
                .unwrap()
                .action,
            "a1"
        );
        s.close_palette();
        assert!(s.desktop.method_trial.get_untracked().is_none());
        s.focus.set(Some("B".into()));
    });
    later(&mut h);
    h.with_agent(move |_| assert!(!s.palette_open.get_untracked()));
}

#[test]
#[cfg(target_os = "macos")]
fn live_changes_from_the_action_accept_and_restore_without_an_intent() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    use crate::desktop::product_gate::press_in;
    use nsh_core::{EventKind, EventPayload, MountItem};
    let (mut h, s) = AgentCoreHarness::mount_with(|| {
        let s = Store::new();
        let mut a = work("A", "one", "failed");
        let action = result("trial", "s");
        let selected = action.evaluation.clone().unwrap();
        a.snap.actions = vec![action];
        s.instances.set(vec![a]);
        s.focus.set(Some("A".into()));
        (
            column()
                .child(personal::review_evaluation(s, selected).unwrap())
                .child(palette::render(s)),
            s,
        )
    });
    h.core_mut().remount();
    press_text(&mut h, "Review command · trial", 0, 1);
    let frame = h.core_mut().commit().unwrap();
    let compare = press_in(&mut h, &frame.items, "Compare", 0);
    let edits = frame
        .items
        .iter()
        .filter_map(|item| match item {
            MountItem::Create { id, .. } if h.core_mut().listens(*id, EventKind::ChangeText) => {
                Some(*id)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(edits.len(), 2);
    let start = Instant::now();
    for (id, text) in edits
        .into_iter()
        .zip(["(xs: number[]) => xs.length + 1", "3"])
    {
        assert!(h.core_mut().component_event(
            id,
            EventKind::ChangeText,
            &EventPayload::Text {
                text: text.into(),
                count: 1
            }
        ));
    }
    compare(&mut h);
    loop {
        h.core_mut().run_component_tasks();
        if let Some(frame) = h.core_mut().commit()
            && frame
                .items
                .iter()
                .any(|item| matches!(item,MountItem::Text{text,..} if text.text=="Use here"))
        {
            eprintln!(
                "Live change through reviewed difference {:?}",
                start.elapsed()
            );
            let adopt = press_in(&mut h, &frame.items, "Use here", 0);
            nsh_ui_sdk::with_agent_action_guard(|| adopt(&mut h));
            // A guarded press must leave this same review mounted.
            if let Some(batch) = h.core_mut().commit() {
                assert!(!batch.items.iter().any(|item|matches!(item,MountItem::Text{text,..} if text.text=="Current result · 3")));
            }
            adopt(&mut h);
            break;
        }
        assert!(start.elapsed().as_secs() < 30, "no checked difference");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let frame = h.core_mut().commit().unwrap();
    assert!(
        frame
            .items
            .iter()
            .any(|item| matches!(item,MountItem::Text{text,..} if text.text=="Current result · 3"))
    );
    press_in(&mut h, &frame.items, "Undo", 0)(&mut h);
    let frame = h.core_mut().commit().unwrap();
    assert!(
        frame
            .items
            .iter()
            .any(|item| matches!(item,MountItem::Text{text,..} if text.text=="Current result · 2"))
    );
    h.with_agent(move |_| {
        assert!(
            s.desktop
                .monitor_rules
                .get_untracked()
                .rules
                .library
                .commands()
                .next()
                .is_none()
        )
    });
}

#[test]
#[cfg(target_os = "macos")]
fn live_trial_save_a_copy_and_run_from_quick_open_in_another_project() {
    use crate::desktop::product_gate::press_in;
    use nsh_core::{EventKind, EventPayload, MountItem};
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("commands.json");
    let book = Book::open(Some(path.clone()));
    let (mut h, s) = AgentCoreHarness::mount_with(move || {
        let s = Store::new();
        s.desktop.monitor_rules.set(book);
        let mut a = work("A", "one", "failed");
        let action = result("keep", "s");
        let selected = action.evaluation.clone().unwrap();
        a.snap.actions = vec![action];
        s.instances.set(vec![a, work("B", "two", "unknown")]);
        s.focus.set(Some("A".into()));
        (
            column()
                .child(personal::review_evaluation(s, selected).unwrap())
                .child(palette::render(s)),
            s,
        )
    });
    let tick = |h: &mut AgentCoreHarness| {
        h.core_mut().run_component_tasks();
        h.core_mut().commit().map(|c| c.items).unwrap_or_default()
    };
    let wait = |h: &mut AgentCoreHarness, label: &str| {
        let start = Instant::now();
        loop {
            let items = tick(h);
            if items
                .iter()
                .any(|item| matches!(item,MountItem::Text{text,..} if text.text==label))
            {
                return items;
            }
            assert!(start.elapsed().as_secs() < 30, "missing {label}");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    };
    let enter = |h: &mut AgentCoreHarness, items: &[MountItem], text: &str| {
        let id = items
            .iter()
            .find_map(|item| match item {
                MountItem::Create { id, .. }
                    if h.core_mut().listens(*id, EventKind::ChangeText) =>
                {
                    Some(*id)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("no visible input for {text}"));
        assert!(h.core_mut().component_event(
            id,
            EventKind::ChangeText,
            &EventPayload::Text {
                text: text.into(),
                count: 1
            }
        ));
    };
    h.core_mut().remount();
    press_text(&mut h, "Review command · keep", 0, 1);
    let frame = tick(&mut h);
    press_in(&mut h, &frame, "Compare", 0)(&mut h);
    let frame = wait(&mut h, "Save a copy");
    let save = press_in(&mut h, &frame, "Save a copy", 0);
    enter(&mut h, &frame, "Count samples");
    nsh_ui_sdk::with_agent_action_guard(|| save(&mut h));
    assert!(!path.exists());
    save(&mut h);
    let start = Instant::now();
    while !path.exists() {
        tick(&mut h);
        assert!(start.elapsed().as_secs() < 30, "nothing saved");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    tick(&mut h);
    let book = Book::open(Some(path.clone()));
    h.with_agent(move |_| {
        assert!(!s.palette_open.get_untracked());
        s.focus.set(Some("B".into()));
        s.desktop.monitor_rules.set(book);
        s.palette_query.set("Count samples".into());
        s.palette_open.set(true);
    });
    h.core_mut().remount();
    press_text(&mut h, "Count samples", 0, 1);
    let frame = wait(&mut h, "Run on this input");
    let run = press_in(&mut h, &frame, "Run on this input", 0);
    enter(&mut h, &frame, "[7,8,9,10]");
    run(&mut h);
    wait(&mut h, "Current result · 4");
    h.with_agent(move |_| {
        s.close_palette();
    });
    h.with_agent(move |_| {
        s.palette_query.set("Count samples".into());
        s.palette_open.set(true);
    });
    h.core_mut().remount();
    press_text(&mut h, "Count samples", 0, 1);
    let frame = wait(&mut h, "Undo save");
    press_in(&mut h, &frame, "Undo save", 0)(&mut h);
    assert!(
        Book::open(Some(path))
            .rules
            .library
            .commands()
            .next()
            .is_none()
    );
}
