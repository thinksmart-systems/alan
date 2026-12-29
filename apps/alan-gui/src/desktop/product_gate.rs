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
    let live = reason == "Agent path in text order";
    let original_label = instances[0].project_name.clone();
    let activity = instances[0].snap.activity;
    let focus = instances[0].key().to_owned();
    let original = focus.clone();
    let agent = instances[0].agent_path();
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
    let press = find_press(&mut h, "Definition", 0);
    let before = rendered(&mut h);
    press(&mut h);
    let press = find_press(&mut h, "Back", 0);
    let source = rendered(&mut h);
    assert!(source.contains(agents_monitor::ORDER_SOURCE));
    assert!(source.contains(agents_monitor::ORDER_PATH));
    assert!(source.contains(agents_monitor::ORDER_REVISION.as_str()));
    assert!(source.contains("requires rebuilding"));
    press(&mut h);
    let state = find_press(&mut h, "State", 0);
    assert_eq!(rendered(&mut h), before);
    state(&mut h);
    let back = find_press(&mut h, "Back", 0);
    let trace = rendered(&mut h);
    assert!(trace.contains("State at capture"));
    assert_eq!(trace.matches("Requests ·").count(), 2, "{trace}");
    if reason == "More pending requests first" {
        assert!(trace.contains("First request · 0"));
        assert!(trace.contains("Pending request observed"));
        assert!(trace.contains("Queue unavailable"));
    }
    back(&mut h);
    let trial = find_press(&mut h, "Try order", 0);
    let start = Instant::now();
    trial(&mut h);
    let back = find_press(&mut h, "Back", 0);
    let result = rendered(&mut h);
    if live {
        assert!(trace.contains("Tool effects r"), "{trace}");
        assert!(
            result.contains("1 → 1") && result.contains("2 → 2"),
            "{result}"
        );
        eprintln!("Monitor scoped Host trial {:?}", start.elapsed());
    } else {
        assert!(result.contains("Built-in order kept"), "{result}");
    }
    back(&mut h);
    let ask = find_press(&mut h, "Ask Alan", 0);
    assert_eq!(rendered(&mut h), before);
    ask(&mut h);
    let press = find_press(&mut h, "Attach to draft", 0);
    let preview = rendered(&mut h);
    assert!(preview.contains(&format!("boot {original}")));
    assert!(preview.contains("Attach to draft"));
    assert!(intents.try_recv().is_err());
    press(&mut h);
    let attached = format!("agent:{original}:{agent}");
    h.with_agent(move |_| {
        assert_eq!(store.draft.get(), "keep writing");
        store.composer_chips.update(|chips| {
            let refs = chips.references(&attached);
            assert_eq!(refs.len(), 1);
            let data: serde_json::Value =
                serde_json::from_str(refs[0].reference.lines().nth(1).unwrap_or_default())
                    .unwrap_or_else(|e| panic!("invalid comparison JSON: {e}"));
            assert_eq!(data["revision"], agents_monitor::ORDER_REVISION.as_str());
            assert_eq!(data["rust"], agents_monitor::ORDER_SOURCE);
            assert_eq!(data["captured_order"].as_array().unwrap().len(), 2);
            assert_eq!(
                data["external_outcomes"],
                if live {
                    "tracked_tool_flags_only"
                } else {
                    "unavailable"
                }
            );
            assert!(!refs[0].reference.contains("Continue?"));
            chips.remove_reference(&attached, refs[0].id);
            assert!(!chips.has_any(&attached));
        });
    });
    assert!(intents.try_recv().is_err());
    assert_eq!(rendered(&mut h), before);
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
        if live {
            "tracked Tool effects"
        } else {
            "External outcomes are unavailable"
        },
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

#[test]
fn inspect_reference_pins_destination_and_the_original_inputs_until_send() {
    let (mut h, (store, mut intents)) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        let row = |id| crate::agent_bridge::tests::mock_live_instance(id, "/agent/7", "/agent/7");
        store.instances.set(vec![row("first"), row("second")]);
        store.focus.set(Some("first".into()));
        store.draft.set("Change this rule".into());
        let show = signal(false);
        on_host_event("inspect", move |_| show.set(true));
        (
            when(
                move || show.get(),
                move || island::monitor_content(store, 1),
            ),
            (store, store.record_intents()),
        )
    });
    h.core_mut().host_event("inspect", &serde_json::Value::Null);
    let press =
        |h: &mut nsh_ui_sdk::AgentCoreHarness, text| super::tests::press_text(h, text, 0, 1);
    press(&mut h, "Why?");
    press(&mut h, "Pick");
    press(&mut h, "Ask Alan");
    let attach = find_press(&mut h, "Attach to draft", 0);
    h.with_agent(move |_| store.focus.set(Some("second".into())));
    attach(&mut h);
    let retry = find_press(&mut h, "Ask Alan", 0);
    h.with_agent(move |_| {
        assert!(
            !store
                .composer_chips
                .with(|c| c.has_any("agent:first:/agent/7") || c.has_any("agent:second:/agent/7"))
        );
        store.focus.set(Some("first".into()));
        store
            .instances
            .update(|rows| rows[1].project_name = Some("Changed".into()));
    });
    retry(&mut h);
    press(&mut h, "Attach to draft");
    h.with_agent(move |_| assert!(store.exit_monitor()));
    assert!(intents.try_recv().is_err());
    h.with_agent(move |_| store.submit(false));
    let crate::worker::Intent::Submit {
        key, agent, body, ..
    } = intents.try_recv().unwrap()
    else {
        panic!("expected draft submission")
    };
    assert_eq!(key, "first");
    assert_eq!(agent, "/agent/7");
    assert!(body.starts_with("Change this rule"));
    let data: serde_json::Value = serde_json::from_str(body.lines().last().unwrap()).unwrap();
    assert_eq!(data["captured_order"][0]["boot"], "first");
    assert_eq!(data["captured_order"][1]["boot"], "second");
    assert_eq!(data["captured_order"][1]["instance"], "alan");
    assert_eq!(data["decision"], "Equal keys · original order kept");
    assert!(intents.try_recv().is_err());
}

// Capture the button from the incremental mount before text_content flushes it.
pub(super) fn find_press(
    h: &mut nsh_ui_sdk::AgentCoreHarness,
    label: &str,
    index: usize,
) -> impl Fn(&mut nsh_ui_sdk::AgentCoreHarness) + use<> {
    use nsh_core::{EventKind, EventPayload, MountItem};
    let core = h.core_mut();
    let id = core
        .commit()
        .unwrap_or_else(|| panic!("no new frame for {label}"))
        .items
        .into_iter()
        .filter_map(|item| match item {
            MountItem::Text { id, text, .. } if text.text == label => Some(id),
            _ => None,
        })
        .nth(index)
        .unwrap_or_else(|| panic!("missing label {label}"));
    let mut ancestors = Vec::new();
    core.key_path(id, &mut ancestors);
    let target = ancestors
        .into_iter()
        .find(|id| core.listens(*id, EventKind::Press))
        .unwrap_or_else(|| panic!("missing press handler for {label}"));
    move |h| {
        let core = h.core_mut();
        assert!(core.component_event(target, EventKind::Press, &EventPayload::None));
    }
}

fn show_monitor(store: Store) -> View {
    let show = signal(false);
    on_host_event("inspect", move |_| show.set(true));
    view().child(when(
        move || show.get(),
        move || island::monitor_content(store, 1),
    ))
}

#[test]
fn inspect_one_row_attaches_only_that_selection_without_a_comparison() {
    let (mut h, (store, mut intents)) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        store
            .instances
            .set(vec![crate::agent_bridge::tests::mock_live_instance(
                "one", "/agent/2", "/agent/2",
            )]);
        store.focus.set(Some("one".into()));
        store.draft.set("What changed here?".into());
        (show_monitor(store), (store, store.record_intents()))
    });
    h.core_mut().host_event("inspect", &serde_json::Value::Null);
    for label in ["Why?", "Ask Alan", "Attach to draft"] {
        super::tests::press_text(&mut h, label, 0, 1);
    }
    h.with_agent(move |_| {
        assert_eq!(store.draft.get(), "What changed here?");
        store.composer_chips.with(|chips| {
            let refs = chips.references("agent:one:/agent/2");
            let data: serde_json::Value =
                serde_json::from_str(refs[0].reference.lines().nth(1).unwrap()).unwrap();
            assert_eq!(data["captured_order"].as_array().unwrap().len(), 1);
            assert!(data["decision"].is_null());
            assert_eq!(data["captured_order"][0]["unfiltered_position"], 1);
            assert!(
                data["coverage"]
                    .as_str()
                    .unwrap()
                    .contains("Selected rows only")
            );
        });
    });
    assert!(intents.try_recv().is_err());
}

#[test]
fn inspect_modify_trial_preserves_decisions_and_restores_the_local_order() {
    use crate::desktop::island::order::Book;
    let dir = std::env::temp_dir().join(format!("alan-trial-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("local.json");
    let book = Book::open(Some(path.clone()));
    let (mut h, (store, mut intents)) = nsh_ui_sdk::AgentCoreHarness::mount_with(move || {
        let store = Store::new();
        let row = |key: &str, outcome: &str| {
            let mut i = crate::agent_bridge::tests::mock_live_instance(key, "/agent/2", "/agent/2");
            i.project_name = Some(key.into());
            i.snap.census_complete = true;
            i.snap.observed = Some(Instant::now());
            i.snap.requests_complete = true;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs();
            let data = serde_json::json!({"version":1,"runtime":{"boot_id":key,"pid":2,"backend":"local","recovered":false,
                "effects":{"revision":2,"count":1,"operations":[{"id":"ef-00000000-0000-4000-8000-000000000001","outcome":outcome}]}},
                "completed":0,"failed":0,"unresolved":0,"has_work":false,"pending":[],"observed_at":now});
            i.snap.continuity = alan_agent_protocol::continuity::Observation::parse(
                data.to_string().as_bytes(),
                key,
                "/agent/2",
            );
            i
        };
        let mut a = row("Alpha", "failed");
        a.snap
            .requests
            .push(crate::model::PendingRequest::from_files(
                "1",
                "confirmation",
                "private",
                "{}",
            ));
        store.instances.set(vec![a, row("Beta", "unknown")]);
        store.focus.set(Some("Alpha".into()));
        store.draft.set("keep writing".into());
        store.desktop.monitor_rules.set(book);
        (show_monitor(store), (store, store.record_intents()))
    });
    let press =
        |h: &mut nsh_ui_sdk::AgentCoreHarness, label| super::tests::press_text(h, label, 0, 1);
    h.core_mut().host_event("inspect", &serde_json::Value::Null);
    let check = |h: &mut nsh_ui_sdk::AgentCoreHarness, winner: &'static str| {
        h.with_agent(move |_| {
            let rows = island::order::entries(store);
            assert_eq!(rows[0].instance_key, winner);
            assert_eq!(rows.len(), 2);
            assert_eq!(
                agents_monitor::MonitorSummary::from_entries(&rows).needs_you,
                1
            );
            assert_eq!(store.draft.get(), "keep writing");
            assert_eq!(store.focus.get().as_deref(), Some("Alpha"));
        })
    };
    let start = Instant::now();
    press(&mut h, "Why?");
    press(&mut h, "Pick");
    press(&mut h, "Try order");
    let edit = find_press(&mut h, "Try built-in", 0);
    let first = start.elapsed();
    let changed = Instant::now();
    edit(&mut h);
    let restore = find_press(&mut h, "Try unknown first", 0);
    let edited = changed.elapsed();
    restore(&mut h);
    // NSH retains unchanged controls. Ask for the full platform frame
    // before locating buttons that did not change in the last diff.
    h.core_mut().remount();
    let teach = find_press(&mut h, "B first", 0);
    eprintln!("Monitor selection to diff {first:?}, edit to diff {edited:?}");
    assert!(first < Duration::from_secs(2) && edited < Duration::from_secs(1));
    teach(&mut h);
    h.core_mut().remount();
    press(&mut h, "Save revision");
    let apply = find_press(&mut h, "Use here", 0);
    check(&mut h, "Alpha");
    apply(&mut h);
    check(&mut h, "Beta");
    let json = std::fs::read_to_string(&path).unwrap();
    assert!(!json.contains("Alpha") && !json.contains("ef-") && !json.contains("private"));
    let reopen = Book::open(Some(path));
    h.with_agent(move |_| {
        store.desktop.monitor_rules.set(reopen);
        store
            .instances
            .update(|list| list[1].snap.census_complete = false);
    });
    check(&mut h, "Alpha");
    h.with_agent(move |_| {
        store
            .instances
            .update(|list| list[1].snap.census_complete = true)
    });
    check(&mut h, "Beta");
    h.core_mut().remount();
    press(&mut h, "Undo order");
    check(&mut h, "Alpha");
    assert!(intents.try_recv().is_err());
    std::fs::remove_dir_all(dir).unwrap();
}
