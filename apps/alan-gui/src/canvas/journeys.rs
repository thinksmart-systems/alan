//! Drive worker events through the real transcript and Tape. The oracle uses
//! the generated history, never the application's computed action tags.
use super::*;
use crate::client::Snapshot;
use crate::model::{LIVE_RECEIPTS, tag_current_turn_actions, tape_with_ids};
use crate::worker::Update;

fn history(count: usize, admitted: bool) -> Update {
    let mut bytes = String::new();
    let mut events = String::new();
    let mut actions = vec![];
    for (turn, reads) in [2, count, 0]
        .into_iter()
        .take(if admitted { 3 } else { 2 })
        .enumerate()
    {
        let line = format!(
            "{}\n",
            serde_json::json!({
                "kind":"message","role":"user","submission_id":format!("s{turn}"),"content":format!("question-{turn}")
            })
        );
        bytes.push_str(&line);
        events.push_str(&format!("tape:{}\n", line.len()));
        for n in 0..reads {
            let id = format!("a{turn}-{n}");
            events.push_str(&format!("action:{id}\n"));
            let mut a = ActionReceipt::from_files(&id, "read_file", "completed", "{}");
            a.title = format!("record-{turn}-{n}.");
            actions.push(a);
        }
        if turn == 0 || (turn == 1 && admitted) {
            let line = format!(
                "{}\n",
                serde_json::json!({
                    "kind":"message","role":"assistant","content":format!("response-{turn}")
                })
            );
            bytes.push_str(&line);
            events.push_str(&format!("tape:{}\n", line.len()));
        }
    }
    let total = actions.len();
    actions.drain(..total.saturating_sub(LIVE_RECEIPTS));
    tag_current_turn_actions(&mut actions, bytes.as_bytes(), events.as_bytes());
    let (messages, tape_inputs) = tape_with_ids(bytes.as_bytes(), 200);
    let mut snap = Snapshot {
        agent: "/agent/9".into(),
        root_agent: "/agent/1".into(),
        observed: Some(std::time::Instant::now()),
        activity: Activity::Running,
        messages,
        tape_inputs,
        actions,
        action_count: total,
        requests_complete: true,
        ..Default::default()
    };
    snap.queue.known = true;
    snap.queue.deferred = true;
    Update::Snapshot {
        key: "boot".into(),
        epoch: 1,
        snap: Box::new(snap),
    }
}

#[test]
fn product_journey_preserves_order_and_scope_at_every_commit() -> anyhow::Result<()> {
    for count in [0, 1, 17, LIVE_RECEIPTS - 2, LIVE_RECEIPTS + 3] {
        for queue_first in [false, true] {
            replay(count, queue_first)?;
        }
    }
    Ok(())
}

fn replay(count: usize, queue_first: bool) -> anyhow::Result<()> {
    let (mut h, (store, chat, tape)) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        crate::agent_bridge::install_agent_bridge(store);
        let chat = element_ref();
        let tape = element_ref();
        let tree = column()
            .child(transcript(store).element_ref(&chat))
            .child(view().element_ref(&tape).child(tape_view::render(store)));
        (tree, (store, chat, tape))
    });
    h.with_agent(move |_| {
        let i = crate::agent_bridge::tests::mock_live_instance("boot", "/agent/9", "/agent/1");
        store.instances.set(vec![i]);
        store.focus.set(Some("boot".into()));
        store.tape_filter.set(crate::state::TapeFilter::Tools);
    });
    let mut write = crate::submissions::InputWrite::from_result("/agent/9", "s2".into(), Ok(()))?;
    write.preview = "question-2".into();
    let output = |epoch, text: &str| Update::Output {
        key: "boot".into(),
        agent: "/agent/9".into(),
        epoch,
        end_offset: text.len() as u64,
        text: text.into(),
    };
    let mut steps = [
        history(count, false),
        output(1, "response-1"),
        Update::InputWritten {
            key: "boot".into(),
            write,
        },
        output(0, "stale-unrelated-response"),
        history(count, true),
    ];
    if queue_first {
        steps.swap(1, 2);
    }
    for (step, event) in steps.into_iter().enumerate() {
        let (c, t) = (chat, tape);
        let texts = std::rc::Rc::new(std::cell::RefCell::new((String::new(), String::new())));
        let got = texts.clone();
        h.with_agent(move |_| store.apply_batch(vec![event]));
        h.with_agent(move |_| {
            let rows = store
                .instances
                .with(|items| crate::desktop::agents_monitor::project_agents(items));
            assert!(!rows.is_empty() && rows.iter().all(|r| !r.queue_paused));
            let (c, t) = (c.text_content(), t.text_content());
            drop(spawn(async move {
                got.replace((c.await, t.await));
            }));
        });
        h.flush_tasks();
        let texts = texts.borrow();
        let (c, t) = &*texts;
        let context = format!("count={count} queue_first={queue_first} step={step}: {c}");
        assert!(
            !c.contains("stale-") && !c.contains("No messages yet"),
            "{context}"
        );
        let mut expected = vec!["question-0", "response-0", "question-1"];
        if step >= 2 || (step == 1 && !queue_first) {
            expected.push("response-1");
        }
        if step >= 2 || (step == 1 && queue_first) {
            expected.push("question-2");
        }
        let mut rest = c.as_str();
        for token in expected {
            assert_eq!(c.matches(token).count(), 1, "{context}");
            rest = rest
                .split_once(token)
                .unwrap_or_else(|| panic!("{context}"))
                .1;
        }
        if count > 0 && step < 4 {
            assert!(
                c.contains(&format!("Read {} item", count.min(LIVE_RECEIPTS))),
                "{context}"
            );
        } else {
            assert!(!c.contains("Read "), "{context}");
        }
        let retained = (count + 2).min(LIVE_RECEIPTS);
        assert_eq!(t.matches("record-").count(), retained, "{t}");
        assert_eq!(
            t.matches("record-1-").count(),
            count.min(LIVE_RECEIPTS),
            "{t}"
        );
        if retained < count + 2 {
            assert!(t.contains(&format!("{retained} of {}", count + 2)), "{t}");
        }
    }
    Ok(())
}
