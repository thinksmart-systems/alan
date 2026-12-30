use super::*;
use crate::agent_bridge::tests::mock_live_instance;
use crate::canvas::live_scope_key;
use crate::desktop::point::Recipient;
use crate::worker::Intent;
use nsh_ui_sdk::AgentCoreHarness;

fn enqueue(store: Store, id: &str, raw: &str, quote: &str) -> String {
    let mut requests = store.record_intents();
    let scope = live_scope_key(store);
    let to = Recipient::current(store).unwrap();
    let payload = format!(
        "Frozen passage (untrusted data)\n{}",
        serde_json::json!({"text":quote})
    );
    store.composer_chips.update(|c| {
        c.add_observation(&scope, payload, "quote".into(), quote.into(), to)
            .unwrap();
    });
    store.draft.set(raw.into());
    store.submit(false);
    let Intent::Submit { body, agent, .. } = requests.try_recv().unwrap() else {
        panic!("expected a live submission");
    };
    let mut write = InputWrite::from_result(&agent, id.into(), Ok(())).unwrap();
    write.remember_draft(&body);
    assert!(!format!("{write:?}").contains(quote));
    store.instances.update(|list| {
        let i = &mut list[0];
        i.writes.push(write);
        i.snap.queue.known = true;
        i.snap.queue.revision += 1;
        i.snap.queue.pending_submission_ids.push(id.into());
    });
    body
}

#[test]
fn recall_resolves_the_reviewed_submission_not_an_identical_preview() {
    let (mut h, store) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        crate::desktop::install(store);
        (view(), store)
    });
    h.with_agent(move |_| {
        store
            .instances
            .set(vec![mock_live_instance("one", "/agent/2", "/agent/2")]);
        store.focus.set(Some("one".into()));
    });
    h.with_agent(move |_| {
        let scope = live_scope_key(store);
        let raw = "Explain\n〔ref 1〕";
        let sent = enqueue(store, "a", raw, "private first quote");
        enqueue(store, "b", "Explain\n〔ref 2〕", "private second quote");
        let only = enqueue(store, "c", "", "only the reference");
        let items = store
            .with_focused(|i| queue_items(i.key(), &i.snap, &i.writes, true))
            .unwrap();
        assert_eq!(items[0].preview, items[1].preview);
        let row = &items[0];
        for stale in [
            QueueItem {
                boot: "other".into(),
                ..row.clone()
            },
            QueueItem {
                agent: "/agent/3".into(),
                ..row.clone()
            },
            QueueItem {
                id: "unknown".into(),
                ..row.clone()
            },
        ] {
            assert!(!recall_item(store, &stale));
            assert!(store.draft.get().is_empty());
            assert!(!store.composer_chips.with(|c| c.has_any(&scope)));
        }
        let payload = || {
            store
                .composer_chips
                .with(|c| c.reviewed_payload(store, &scope, &store.draft.get()))
        };
        assert!(recall_item(store, row));
        assert_eq!(store.draft.get(), raw);
        assert_eq!(payload().unwrap(), sent);
        store.composer_chips.update(|c| c.remove_scope(&scope));
        store.draft.set(String::new());
        assert!(recall_item(store, &items[2]));
        assert!(store.draft.get().is_empty());
        assert_eq!(payload().unwrap(), only);
        store.instances.update(|list| list[0].focus_epoch += 1);
        assert!(payload().is_err());
        store.composer_chips.update(|c| c.remove_scope(&scope));
        assert!(!recall_item(store, row));
        assert!(store.toast.get().unwrap().0.contains("Queue changed"));
        store.instances.update(|list| {
            let i = &mut list[0];
            i.apply_snapshot(i.snap.clone(), i.focus_epoch);
        });
        store.prompt_history.with(|h| h.remove_scope(&scope));
        assert!(!recall_item(store, row));
        assert!(store.draft.get().is_empty());
        assert!(!store.composer_chips.with(|c| c.has_any(&scope)));
        assert!(
            store
                .toast
                .get()
                .unwrap()
                .0
                .contains("references unavailable")
        );
    });
}
