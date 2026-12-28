//! Native view checks shared between local tests and the isolated product gate.
use super::*;
use std::time::{Duration, Instant};

#[test]
#[ignore = "runs in the isolated product gate, once per HTTP transfer mode"]
fn observe_update_transfer() -> anyhow::Result<()> {
    let home = std::path::PathBuf::from(
        std::env::var_os("ALAN_TRANSFER_FIXTURE")
            .ok_or_else(|| anyhow::anyhow!("run via scripts/harness/product_gate.mjs"))?,
    );
    assert_eq!(std::env::var_os("HOME").as_deref(), Some(home.as_os_str()));
    assert_eq!(
        crate::host_runner::resolve_alan_bin(),
        Some(home.join("fixture-cli"))
    );
    let known = std::env::var("ALAN_TRANSFER_MODE")? == "known";
    let rt = tokio::runtime::Runtime::new()?;
    let _guard = rt.enter();
    let (mut h, (store, panel)) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        crate::agent_bridge::install_agent_bridge(store);
        let panel = element_ref();
        (
            update_popover::update_popover(store).element_ref(&panel),
            (store, panel),
        )
    });
    h.with_agent(move |_| store.start_update_apply());
    let deadline = Instant::now() + Duration::from_secs(40);
    let mut last = 0;
    let mut seen = Vec::new();
    loop {
        h.flush_tasks();
        let text = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
        let output = text.clone();
        h.with_agent(move |_| {
            let content = panel.text_content();
            drop(spawn(async move {
                output.replace(content.await);
            }));
        });
        h.flush_tasks();
        let text = text.borrow();
        let st = h.with_agent(move |_| store.update.get_untracked());
        assert!(st.applied_version.is_none());
        if !st.applying {
            assert!(st.progress_percent.is_none() && st.progress_stage.is_none());
            assert!(
                text.contains("SHA-256"),
                "unexpected terminal state: {text}"
            );
            assert_eq!(seen, [2, 5]);
            std::fs::write(home.join("complete"), "verified")?;
            return Ok(());
        }
        if let Some(p) = st.progress_percent {
            assert!(known && (last..=100).contains(&p));
            last = p;
        }
        for kb in [2, 5] {
            if seen.contains(&kb) || !text.contains(&format!("{kb}.0 KiB")) {
                continue;
            }
            if known {
                assert!(
                    text.contains("/ 8.0 KiB") && text.contains(&format!("{}%", kb * 100 / 8)),
                    "{text}"
                );
            } else {
                assert!(text.contains("downloaded") && !text.contains('%'), "{text}");
            }
            seen.push(kb);
            std::fs::write(home.join(format!("ack-{kb}")), "displayed")?;
        }
        assert!(Instant::now() < deadline, "stalled transfer: {text}");
        std::thread::sleep(Duration::from_millis(15));
    }
}

pub(super) fn inspect_order(instances: Vec<Instance>, reason: &str, expected: [&str; 2]) {
    let original_label = instances[0].project_name.clone();
    let activity = instances[0].snap.activity;
    let focus = instances[0].key().to_owned();
    let original = focus.clone();
    let (mut h, (store, panel, mut intents)) =
        nsh_ui_sdk::AgentCoreHarness::mount_with(move || {
            let store = Store::new();
            let panel = element_ref();
            store.instances.set(instances);
            store.focus.set(Some(focus));
            store.draft.set("keep writing".into());
            let show = signal(false);
            on_host_event("inspect", move |_| show.set(true));
            let monitor = when(
                move || show.get(),
                move || island::monitor_content(store, 1),
            );
            (
                view()
                    .w(px(264.))
                    .h(px(600.))
                    .element_ref(&panel)
                    .child(monitor),
                (store, panel, store.record_intents()),
            )
        });
    h.core_mut().host_event("inspect", &serde_json::Value::Null);
    super::tests::press_text(&mut h, "Why?", 1, 1);
    super::tests::press_text(&mut h, "Pick", 0, 1);
    let rendered = |h: &mut nsh_ui_sdk::AgentCoreHarness| {
        let text = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
        let output = text.clone();
        h.with_agent(move |_| {
            let content = panel.text_content();
            drop(spawn(async move {
                output.replace(content.await);
            }));
        });
        h.flush_tasks();
        text.take()
    };
    let before = rendered(&mut h);
    let assert_pair = |text: &str| {
        let (_, later) = text
            .split_once(expected[0])
            .unwrap_or_else(|| panic!("{text}"));
        assert!(later.contains(expected[1]), "wrong snapshot order: {text}");
    };
    assert_pair(&before);
    for expected in [
        reason,
        "rank ",
        " pending",
        "External outcomes are unavailable",
        "Monitor v1",
        "AgentEntry::order_against",
        "matches live order",
    ] {
        assert!(before.contains(expected), "{expected} missing in {before}");
    }
    h.with_agent(move |_| {
        store
            .instances
            .update(|items| items[0].project_name = Some("Renamed".into()));
    });
    let refreshed = rendered(&mut h);
    assert!(refreshed.contains("inputs changed"));
    assert_pair(&refreshed);
    h.with_agent(move |_| {
        store.instances.update(|items| {
            items[0].project_name = original_label;
            items[0].snap.activity = crate::model::Activity::Idle;
        });
    });
    if activity == crate::model::Activity::Running {
        let reordered = rendered(&mut h);
        assert!(reordered.contains("inputs changed") && reordered.contains(reason));
        assert_pair(&reordered);
    }
    h.with_agent(move |_| {
        store.instances.update(|items| {
            items[0].snap.activity = activity;
            items[0].candidate.status.boot_id = "replacement".into();
        });
    });
    let changed = rendered(&mut h);
    assert!(
        changed.contains("inputs changed") && changed.contains(reason),
        "{changed}"
    );
    h.with_agent(move |_| store.instances.set(Vec::new()));
    let gone = rendered(&mut h);
    assert_pair(&gone);
    assert!(
        gone.contains(reason) && gone.contains("No live Agents"),
        "{gone}"
    );
    h.with_agent(move |_| {
        assert!(store.exit_monitor());
        assert!(store.desktop.monitor_order.get().is_none());
        assert!(store.desktop.monitor_detail.get().is_none());
        assert!(!store.yield_inspect_open.get());
        assert_eq!(store.focus.get().as_ref(), Some(&original));
        assert_eq!(store.draft.get(), "keep writing");
    });
    assert!(intents.try_recv().is_err());
}

#[test]
fn inspect_stable_tie_across_boots_and_reconnect() {
    let row = |boot| crate::agent_bridge::tests::mock_live_instance(boot, "/agent/7", "/agent/7");
    inspect_order(
        vec![row("z-first"), row("a-second")],
        "Equal keys · original order kept",
        ["boot z-first", "boot a-second"],
    );
}

#[test]
fn inspect_instance_order_survives_a_state_change() {
    let row = |name: &str| {
        let mut inst = crate::agent_bridge::tests::mock_live_instance(name, "/agent/2", "/agent/2");
        inst.project_name = Some(name.into());
        inst.snap.observed = Some(Instant::now());
        inst.snap.requests_complete = true;
        inst.snap.activity = crate::model::Activity::Running;
        inst
    };
    inspect_order(
        vec![row("Alpha"), row("Beta")],
        "Instance label in text order",
        ["Alpha · /agent/2", "Beta · /agent/2"],
    );
}

#[test]
fn inspect_pending_counts_without_opening_review() {
    let row = |boot, count| {
        let mut inst = crate::agent_bridge::tests::mock_live_instance(boot, "/agent/2", "/agent/2");
        inst.snap.observed = Some(Instant::now());
        inst.snap.requests_complete = true;
        inst.snap.requests = (0..count)
            .map(|i| {
                crate::model::PendingRequest::from_files(
                    &i.to_string(),
                    "confirmation",
                    "Continue?",
                    "{}",
                )
            })
            .collect();
        inst
    };
    inspect_order(
        vec![row("one", 1), row("two", 2)],
        "More pending requests first",
        ["rank 0 · 2 pending", "rank 0 · 1 pending"],
    );
}
