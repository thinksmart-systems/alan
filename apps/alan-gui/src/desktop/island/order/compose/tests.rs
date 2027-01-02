use super::*;
use crate::{desktop::tests::press_text, state::Instance, work::ProjectRoot};
use nsh_ui_sdk::AgentCoreHarness;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

fn work(key: &str, title: &str, outcome: &str) -> Instance {
    let path = "/agent/2";
    let mut i = crate::agent_bridge::tests::mock_live_instance(key, path, "/agent/1");
    i.project_name = Some(key.into());
    let root = ProjectRoot {
        boot_id: key.into(),
        root_pid: 1,
        project_key: key.into(),
        root_rollout_id: None,
    };
    let s = &mut i.snap;
    s.project_root = Some(root.clone());
    s.work.push(Choice {
        origin: None,
        root,
        name: title.into(),
        title: title.into(),
        persistent: Some(true),
        destination: Destination::Focus {
            path: path.into(),
            run: format!("private-{key}"),
        },
    });
    s.census_complete = true;
    s.observed = Some(Instant::now());
    s.requests_complete = true;
    let data = serde_json::json!({"version":1,"runtime":{"boot_id":key,"pid":2,"backend":"local","recovered":false,
        "effects":{"revision":2,"count":1,"operations":[{"id":"ef-00000000-0000-4000-8000-000000000001","outcome":outcome}]}},
        "completed":0,"failed":0,"unresolved":0,"has_work":false,"pending":[],"observed_at":SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()});
    s.continuity =
        alan_agent_protocol::continuity::Observation::parse(data.to_string().as_bytes(), key, path);
    i
}

fn order(store: Store) -> Vec<String> {
    quick_matches(store)
        .iter()
        .filter_map(live)
        .map(|w| w.root.boot_id.clone())
        .collect()
}

#[test]
fn compose_live_work_without_changing_decisions_or_replaying_access() {
    let dir = std::env::temp_dir().join(format!("alan-compose-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("local.json");
    let book = Book::open(Some(path.clone()));
    let (mut h, (store, mut intents)) = AgentCoreHarness::mount_with(move || {
        let store = Store::new();
        store.desktop.monitor_rules.set(book);
        store.instances.set(vec![
            work("Alpha", "release audit", "failed"),
            work("Beta", "release build", "unknown"),
            work("Other", "notes", "unknown"),
        ]);
        store.focus.set(Some("Alpha".into()));
        store.draft.set("keep this".into());
        store.palette_open.set(true);
        store.palette_query.set("release".into());
        (palette::render(store), (store, store.record_intents()))
    });
    let press = |h: &mut AgentCoreHarness, label: &str| {
        h.core_mut().remount();
        press_text(h, label, 0, 1);
    };
    let check = |h: &mut AgentCoreHarness, first: &'static str| {
        h.with_agent(move |_| {
            let found = order(store);
            assert_eq!(found.len(), 2);
            assert_eq!(found[0], first);
            assert_eq!(store.focus.get().as_deref(), Some("Alpha"));
            assert_eq!(store.draft.get(), "keep this");
        })
    };
    let accept = |h: &mut AgentCoreHarness, value| {
        h.with_agent(move |_| {
            let base = store.desktop.monitor_rules.get();
            modify::persist(store, &base, Change::Save(value), None);
            let saved = store.desktop.monitor_rules.get();
            modify::persist(store, &saved, Change::Use(value), None);
            let monitor = modify::entries(store);
            assert_eq!(monitor.len(), 3);
            assert_eq!(
                monitor[0].instance_key,
                if value { "Beta" } else { "Alpha" }
            );
        })
    };
    h.core_mut().host_event("inspect", &serde_json::Value::Null);
    check(&mut h, "Alpha");
    for label in ["Work order…", "Follow Monitor", "Apply order"] {
        press(&mut h, label);
    }
    accept(&mut h, true);
    check(&mut h, "Beta");
    for label in ["Work order…", "Pin revision", "Apply order"] {
        press(&mut h, label);
    }
    accept(&mut h, false);
    check(&mut h, "Beta");
    for label in ["Work order…", "Fork", "Use original order"] {
        press(&mut h, label);
    }
    check(&mut h, "Beta");
    press(&mut h, "Apply order");
    accept(&mut h, true);
    let reopened = Book::open(Some(path.clone()));
    assert_eq!(
        reopened.rules.quick,
        Binding::Fork {
            origin: Rule::UnknownFirst,
            current: Rule::Original
        }
    );
    h.with_agent(move |_| store.desktop.monitor_rules.set(reopened));
    check(&mut h, "Alpha");
    press(&mut h, "Undo link");
    check(&mut h, "Beta");
    press(&mut h, "Work order…");
    press(&mut h, "Unlink");
    h.with_agent(move |_| {
        store.instances.update(|v| v[1].snap.continuity = None);
        assert_eq!(order(store), ["Alpha", "Beta"]);
        assert!(
            quick_matches(store)
                .iter()
                .all(|i| !i.hint.contains("Unknown Tool"))
        );
    });
    press(&mut h, "Cancel");
    let json = std::fs::read_to_string(path).unwrap();
    for private in ["private", "Alpha", "release", "ef-"] {
        assert!(!json.contains(private));
    }
    assert!(intents.try_recv().is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn partial_hits_cannot_move_exact_hits_decisions_or_saved_work_and_missing_access_never_promotes() {
    let (mut h, store) = AgentCoreHarness::mount_with(|| (view(), Store::new()));
    h.with_agent(move |_| {
        let mut list = vec![
            work("Exact", "release", "failed"),
            work("A", "release one", "failed"),
            work("B", "release two", "unknown"),
            work("Unrelated", "note", "unknown"),
        ];
        list[3].snap.continuity = None;
        let mut saved = list[1].snap.work[0].clone();
        saved.destination = Destination::Inspect("No access".into());
        list[1].snap.work.push(saved);
        store.instances.set(list);
        store.palette_query.set("release".into());
        let selection = Binding::Pin(Rule::UnknownFirst);
        let unavailable = Frame::capture(store, true);
        assert_eq!(unavailable.project(selection).0, unavailable.matches);
        let path =
            std::env::temp_dir().join(format!("alan-order-readonly-{}.json", std::process::id()));
        store.desktop.monitor_rules.set(Book::open(Some(path)));
        let mut frame = Frame::capture(store, true);
        // A decision in the result sequence must never share a rank with work.
        frame.matches.insert(
            0,
            Item {
                label: "release".into(),
                hint: String::new(),
                command: Command::Decision("A".into(), "/agent/2".into(), "1".into()),
            },
        );
        let (after, coverage) = frame.project(selection);
        assert_eq!(coverage, "Tracked Tool outcomes");
        for (i, old) in frame.matches.iter().enumerate() {
            if live(old).is_none_or(|w| w.name == "release") {
                assert_eq!(after[i].command, old.command);
            }
        }
        let keys = after
            .iter()
            .filter_map(live)
            .map(|w| w.root.boot_id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(keys, ["Exact", "B", "A"]);
        let original = store.instances.get();
        for deny in 0..4 {
            let mut next = original.clone();
            let snap = &mut next[2].snap;
            match deny {
                0 => snap.continuity = None,
                1 => snap.project_root = None,
                2 => snap.census_complete = false,
                _ => snap.work.push(snap.work[0].clone()),
            }
            store.instances.set(next);
            let blocked = Frame::capture(store, true);
            assert_eq!(blocked.project(selection).0, blocked.matches);
        }
    });
}

#[test]
fn personal_methods_preview_in_place_follow_or_pin_and_undo_after_reopen() {
    let dir = std::env::temp_dir().join(format!("alan-methods-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("methods.json");
    let initial = Book::open(Some(path.clone()));
    let (mut h, (store, mut intents)) = AgentCoreHarness::mount_with(move || {
        let store = Store::new();
        store.desktop.monitor_rules.set(initial);
        store.instances.set(vec![
            work("Alpha", "release audit", "failed"),
            work("Beta", "release build", "unknown"),
        ]);
        store.focus.set(Some("Alpha".into()));
        store.draft.set("keep me".into());
        store.palette_open.set(true);
        (palette::render(store), (store, store.record_intents()))
    });
    h.core_mut().host_event("inspect", &serde_json::Value::Null);
    let open = |h: &mut AgentCoreHarness| {
        h.with_agent(move |_| {
            store.palette_open.set(true);
            palette::run(store, &Command::EditDefinition);
        });
        h.core_mut().remount();
    };
    let click = |h: &mut AgentCoreHarness, title: &str, n| {
        h.core_mut().remount();
        press_text(h, title, n, 1);
    };
    open(&mut h);
    click(&mut h, "Ask Alan…", 0);
    click(&mut h, "Add to message", 0);
    h.with_agent(move |_| {
        let payload = store.composer_chips.with(|chips| {
            chips.compose_payload(&crate::canvas::live_scope_key(store), &store.draft.get())
        });
        assert!(payload.starts_with("keep me\n\nFrozen references v1"));
        assert!(payload.contains("alan-method/1") && payload.contains("unknown"));
        assert!(!payload.contains("Alpha") && !payload.contains("private-"));
    });
    open(&mut h);
    click(&mut h, "Try in Monitor", 0);
    h.core_mut().remount();
    let apply = crate::desktop::product_gate::find_press(&mut h, "Apply changes", 0);
    h.with_agent(move |_| {
        assert_eq!(modify::entries(store)[0].instance_key, "Alpha");
        store
            .instances
            .update(|list| list[1].snap.continuity = None);
    });
    apply(&mut h);
    assert!(!path.exists());
    h.with_agent(move |_| {
        store
            .instances
            .update(|list| list[1] = work("Beta", "release build", "unknown"))
    });
    open(&mut h);
    click(&mut h, "Try in Monitor", 0);
    click(&mut h, "Apply changes", 0);
    h.with_agent(move |_| assert_eq!(modify::entries(store)[0].instance_key, "Beta"));
    open(&mut h);
    click(&mut h, "Try a copy in Quick Open", 0);
    click(&mut h, "Apply changes", 0);
    let book = Book::open(Some(path.clone()));
    assert_eq!(book.rules.library.status("Quick Open"), "Pinned");
    h.with_agent(move |_| {
        store.desktop.monitor_rules.set(book);
        assert!(order(store).is_empty());
        store.palette_query.set("release".into());
        assert_eq!(order(store), ["Beta", "Alpha"]);
        assert_eq!(store.draft.get(), "keep me");
        assert!(intents.try_recv().is_err());
    });
    open(&mut h);
    click(&mut h, "Undo last change", 0);
    h.with_agent(move |_| {
        store.palette_query.set("release".into());
        assert_eq!(order(store), ["Alpha", "Beta"])
    });
    assert!(!std::fs::read_to_string(&path).unwrap().contains("Alpha"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn personal_methods_keep_search_matches_when_reviewing_an_answer() {
    search_change(
        serde_json::json!({"run":"any","definitions":{"any":{"input":"list","output":"bool","body":{"gt":["count",{"value":0}]}}}}),
        "1 → true",
    );
}

#[test]
fn personal_methods_can_save_only_an_example_and_undo_without_requiring_unrelated_work() {
    search_change(
        serde_json::json!({"run":"size","definitions":{"size":{"input":"list","output":"int","body":"count"}},
            "examples":[{"run":"size","input":[1,2],"want":2}]}),
        "Examples changed",
    );
}

fn search_change(proposed: serde_json::Value, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("methods.json");
    let mut lib = crate::method::uses::Library::default();
    let program = serde_json::json!({"run":"size","definitions":{"size":{"input":"list","output":"int","body":"count"}}});
    lib.bind(
        personal::SEARCH,
        serde_json::from_value(program).unwrap(),
        false,
    )
    .unwrap();
    let old = lib.resolve(personal::SEARCH).unwrap();
    // Shares the library, but its project has no usable observations.
    lib.command(old.clone(), Some("Beta".into())).unwrap();
    let change: crate::method::program::Program = serde_json::from_value(proposed.clone()).unwrap();
    let book = Book::open(Some(path.clone())).methods(Some(lib)).unwrap();
    let (mut h, (s, panel)) = AgentCoreHarness::mount_with(move || {
        let s = Store::new();
        s.desktop.monitor_rules.set(book);
        let mut unrelated = work("Beta", "notes", "unknown");
        unrelated.snap.continuity = None;
        s.instances
            .set(vec![work("Alpha", "release", "failed"), unrelated]);
        s.focus.set(Some("Alpha".into()));
        s.palette_open.set(true);
        s.palette_query.set("release".into());
        let panel = element_ref();
        (palette::render(s).element_ref(&panel), (s, panel))
    });
    let click = |h: &mut AgentCoreHarness, label: &str| {
        h.core_mut().remount();
        press_text(h, label, 0, 1);
    };
    h.core_mut().host_event("inspect", &serde_json::Value::Null);
    click(&mut h, "size · Following");
    click(&mut h, "Ask Alan…");
    click(&mut h, "Include search values…");
    click(&mut h, "Add to message");
    h.with_agent(move |_|{
        let payload=s.composer_chips.with(|c|c.compose_payload(&crate::canvas::live_scope_key(s),"Any matches?"));
        assert!(payload.contains("Alpha")&&!payload.contains("Beta"));
        let input=serde_json::json!({"kind":"message","role":"user","content":payload,"submission_id":"a"});
        let reply=serde_json::json!({"kind":"message","role":"assistant","content":proposed.to_string(),"submission_id":"a","final_response":true});
        let tape=crate::model::parse_tape(format!("{input}\n{reply}").as_bytes(),2);
        s.instances.update(|l|l[0].snap.messages=tape);
        s.palette_open.set(true);
        palette::run(s,&Command::EditDefinition);
        assert!(s.palette_query.get().is_empty());
    });
    click(&mut h, "Try in Quick Open");
    let text = crate::desktop::product_gate::panel_text(&mut h, panel);
    assert!(
        text.contains(expected) && text.contains("Search · release"),
        "{text}"
    );
    let reopen = || Book::open(Some(path.clone()));
    assert_eq!(
        reopen().rules.library.resolve(personal::SEARCH).unwrap(),
        old
    );
    click(&mut h, "Apply changes");
    let book = reopen();
    let saved = book.rules.library.resolve(personal::SEARCH).unwrap();
    assert_eq!(saved.run, change.run);
    assert!(saved.retains(&change));
    h.with_agent(move |_| {
        s.desktop.monitor_rules.set(book);
        s.palette_open.set(true);
        palette::run(s, &Command::EditDefinition);
    });
    click(&mut h, "Undo last change");
    assert_eq!(
        reopen().rules.library.resolve(personal::SEARCH).unwrap(),
        old
    );
}

#[test]
fn personal_methods_accept_only_the_matching_final_reply_and_recheck_before_apply() {
    let dir = std::env::temp_dir().join(format!("alan-reply-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("methods.json");
    let book = Book::open(Some(path.clone()));
    let (mut h, store) = AgentCoreHarness::mount_with(move || {
        let s = Store::new();
        s.desktop.monitor_rules.set(book);
        s.instances.set(vec![
            work("A", "one", "failed"),
            work("B", "two", "unknown"),
        ]);
        s.focus.set(Some("A".into()));
        s.palette_open.set(true);
        (palette::render(s), s)
    });
    let open = |h: &mut AgentCoreHarness| {
        h.with_agent(move |_| {
            store.palette_open.set(true);
            palette::run(store, &Command::EditDefinition)
        })
    };
    let click = |h: &mut AgentCoreHarness, text: &str| {
        h.core_mut().remount();
        press_text(h, text, 0, 1);
    };
    h.core_mut().host_event("inspect", &serde_json::Value::Null);
    open(&mut h);
    click(&mut h, "Ask Alan…");
    click(&mut h, "Include Monitor values…");
    click(&mut h, "Add to message");
    h.with_agent(move |_|{
        let payload=store.composer_chips.with(|c|c.compose_payload(&crate::canvas::live_scope_key(store),"Change it"));
        assert!(payload.contains("\"values\":[") && !payload.contains("private-"));
        let program=serde_json::json!({"run":"waiting","definitions":{"waiting":{"input":"list","output":"int","body":"count"}}});
        let input=serde_json::json!({"kind":"message","role":"user","content":payload,"submission_id":"a"});
        let reply=|id:&str,done|serde_json::json!({"kind":"message","role":"assistant","content":program.to_string(),"submission_id":id,"final_response":done});
        for (id,done,expected) in [("b",true,false),("a",false,false),("a",true,true)] {
            let tape=crate::model::parse_tape(format!("{input}\n{}",reply(id,done)).as_bytes(),2);
            store.instances.update(|list|list[0].snap.messages=tape.clone());
            assert_eq!(personal::review_action(store,&tape[1]).is_some(),expected);
        }
    });
    open(&mut h);
    click(&mut h, "Try in Monitor");
    h.core_mut().remount();
    let apply = crate::desktop::product_gate::find_press(&mut h, "Apply changes", 0);
    h.with_agent(move |_| store.focus.set(Some("B".into())));
    apply(&mut h);
    assert!(!path.exists());
    h.with_agent(move |_| {
        store.close_palette();
        store.focus.set(Some("A".into()))
    });
    open(&mut h);
    click(&mut h, "Try in Monitor");
    click(&mut h, "Apply changes");
    assert_eq!(
        Book::open(Some(path))
            .rules
            .library
            .resolve(personal::MONITOR)
            .unwrap()
            .run,
        "waiting"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs rustup stable with wasm32-unknown-unknown and a real macOS sandbox"]
fn rust_methods_survive_restart_hold_their_revision_and_revoke_all_dependent_uses() {
    use crate::method::{program::Program, uses::Output};
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("methods.json");
    let open = move || Book::open(Some(path.clone()));
    let mut lib = open().rules.library;
    let helper: Program = serde_json::from_value(json!({
        "run":"keep","definitions":{"keep":{"input":"list","output":"int","body":"count"}},
        "examples":[{"run":"keep","input":[],"want":0}]
    }))
    .unwrap();
    lib.bind(personal::MONITOR, helper.clone(), false).unwrap();
    let author = |k, library: &crate::method::uses::Library| {
        let mut p:Program=serde_json::from_value(json!({"definitions":{
            "step":{"input":"int","output":"int","body":{"rust":format!("#[unsafe(no_mangle)] pub static DATA:[u8;102400]=[1;102400]; fn apply(s:&str)->String{{(s.parse::<i64>().unwrap()*{k}).to_string()}}")}},
            "combined":{"input":"list","output":"int","body":{"pipe":[{"call":"keep"},{"call":"step"}]}}
        },"examples":[{"run":"step","input":0,"want":0}],"run":"combined"})).unwrap();
        assert!(!p.definitions.contains_key("keep"));
        library.hydrate(&mut p);
        p.build().unwrap();
        library.check_candidate(&p).unwrap();
        assert!(!p.retains(&helper));
        p
    };
    let first = author(2, &lib);
    lib.bind(personal::MONITOR, first, false).unwrap();
    let full = lib.resolve(personal::MONITOR).unwrap();
    assert!(full.retains(&helper));
    lib.bind(personal::SEARCH, full, true).unwrap();
    let mut copy: Program = serde_json::from_value(json!({
        "run":"step","definitions":{"step":{"input":"int","output":"int",
        "body":{"rust":"fn apply(_: &str)->String{1.to_string()}"}}},
        "examples":[{"run":"step","input":0,"want":1}]
    }))
    .unwrap();
    copy.build().unwrap();
    lib.check_candidate(&copy).unwrap();
    let mut trial = lib.clone();
    assert_eq!(trial.bind("other", copy.clone(), false), Err("example"));
    trial.bind("other", copy.clone(), true).unwrap();
    assert_eq!(trial.resolve("other").unwrap(), copy);
    let old = open().methods(Some(lib.clone())).unwrap();
    assert_eq!(old, open());
    assert!(serde_json::to_vec(&old.rules.library).unwrap().len() > 128 * 1024);
    let old_program = old.rules.library.resolve(personal::MONITOR).unwrap();
    lib.bind(personal::MONITOR, author(3, &lib), false).unwrap();
    let next = old.methods(Some(lib.clone())).unwrap();
    assert_eq!(open(), next);
    assert!(serde_json::to_vec(&next.rules).unwrap().len() > 256 * 1024);
    let (mut h, s) = AgentCoreHarness::mount_with(|| (view(), Store::new()));
    h.with_agent(move |_| {
        s.desktop.monitor_rules.set(open());
        s.instances.set(vec![
            work("A", "release", "failed"),
            work("B", "release", "unknown"),
        ]);
        s.palette_query.set("release".into());
        let rows = modify::baseline(s);
        let (_, monitor) = personal::monitor(s, &rows).unwrap().unwrap();
        assert_eq!(monitor, Output::Report(json!(6)));
        let input = Frame::capture(s, true).input();
        let (values, search) = personal::evaluate(&lib, personal::SEARCH, input)
            .unwrap()
            .unwrap();
        assert_eq!(search, Output::Report(json!(4)));
        assert_eq!(
            crate::method::uses::project(&old_program, &values).unwrap(),
            search
        );
        assert_eq!(next.methods(None).unwrap().rules.library, old.rules.library);
        let revoked = open().revoke().unwrap();
        s.desktop.monitor_rules.set(open());
        assert!(personal::monitor(s, &rows).is_none());
        assert!(revoked.rules.library.resolve(personal::SEARCH).is_none());
        assert!(revoked.methods(None).is_none());
        assert!(next.methods(Some(lib)).is_none());
        let remaining = revoked.rules.library.source.unwrap();
        assert_eq!(remaining.run, "keep");
        assert!(remaining.check().is_ok());
        assert_eq!(
            crate::method::uses::project(&old_program, &values).unwrap(),
            search
        );
    });
}

#[test]
fn personal_methods_commands_reopen_the_exact_project_and_undo_scope_changes() {
    use crate::desktop::product_gate::panel_text;
    use nsh_core::element::element_ref;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("methods.json");
    let book = Book::open(Some(path.clone()));
    let (mut h, (s, panel)) = AgentCoreHarness::mount_with(move || {
        let s = Store::new();
        s.desktop.monitor_rules.set(book);
        s.instances.set(vec![
            work("Alpha", "audit", "failed"),
            work("Beta", "build", "unknown"),
        ]);
        s.focus.set(Some("Alpha".into()));
        s.palette_open.set(true);
        s.draft.set("keep".into());
        let panel = element_ref();
        (palette::render(s).element_ref(&panel), (s, panel))
    });
    let click = |h: &mut AgentCoreHarness, label: &str| {
        h.core_mut().remount();
        press_text(h, label, 0, 1);
    };
    h.core_mut().host_event("inspect", &serde_json::Value::Null);
    h.with_agent(move |_| {
        s.instances.update(|l| l[1].snap.census_complete = false);
        palette::run(s, &Command::EditDefinition);
    });
    click(&mut h, "Try command · Alpha");
    click(&mut h, "Apply changes");
    let reopen = |h: &mut AgentCoreHarness| {
        let b = Book::open(Some(path.clone()));
        assert!(b.rules.library.resolve(personal::MONITOR).is_none());
        assert!(b.rules.library.resolve(personal::SEARCH).is_none());
        h.with_agent(move |_| {
            s.desktop.monitor_rules.set(b);
            s.palette_open.set(true);
            let matches = palette::items(s)
                .into_iter()
                .filter(|item| item.label == "check")
                .collect::<Vec<_>>();
            let [item] = matches.as_slice() else {
                panic!("missing command")
            };
            palette::run(s, &item.command);
        });
        panel_text(h, panel)
    };
    let local = reopen(&mut h);
    assert!(
        local.contains("Alpha") && !local.contains("Beta") && local.contains("[false]"),
        "{local}"
    );
    click(&mut h, "Edit command…");
    click(&mut h, "Try command · all projects");
    assert!(panel_text(&mut h, panel).contains("Need live work"));
    click(&mut h, "Close");
    h.with_agent(move |_| {
        s.instances.update(|l| {
            l[1].snap.census_complete = true;
            l[1].snap.observed = None;
        });
        s.focus.set(Some("Beta".into()));
    });
    assert_eq!(reopen(&mut h), local);
    click(&mut h, "Close");
    h.with_agent(move |_| s.instances.update(|l| l[0].snap.census_complete = false));
    assert!(reopen(&mut h).contains("unavailable"));
    click(&mut h, "Close");
    h.with_agent(move |_| {
        s.instances.set(vec![
            work("Alpha", "audit", "failed"),
            work("Beta", "build", "unknown"),
        ]);
        s.focus.set(Some("Alpha".into()));
    });
    assert_eq!(reopen(&mut h), local);
    click(&mut h, "Edit command…");
    click(&mut h, "Try command · all projects");
    click(&mut h, "Apply changes");
    let all = reopen(&mut h);
    assert!(
        all.contains("Alpha")
            && all.contains("Beta")
            && (all.contains("[true,false]") || all.contains("[false,true]")),
        "{all}"
    );
    click(&mut h, "Edit command…");
    click(&mut h, "Undo last change");
    assert_eq!(reopen(&mut h), local);
    click(&mut h, "Edit command…");
    click(&mut h, "Remove command");
    h.with_agent(move |_| {
        assert!(palette::items(s).iter().all(
            |i| !matches!(&i.command, Command::InvokeDefinition(site, _) if site.starts_with("command/"))
        ));
        assert_eq!(s.draft.get(), "keep");
        assert_eq!(s.focus.get().as_deref(), Some("Alpha"));
    });
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires an accepted synthetic proposal from the Extend harness and sandboxed rustc"]
fn desktop_admits_a_tested_rust_reply_only_after_review_and_can_undo() {
    use crate::desktop::product_gate::panel_text;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let program = std::fs::read_to_string(
        std::env::var_os("ALAN_TEST_METHOD_REPLY").expect("pass --proposal to extend_methods.mjs"),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book");
    let book = Book::open(Some(path.clone()));
    let (mut h, (s, panel)) = AgentCoreHarness::mount_with(move || {
        let s = Store::new();
        s.desktop.monitor_rules.set(book);
        s.instances.set(vec![
            work("Alpha", "audit", "failed"),
            work("Beta", "build", "unknown"),
        ]);
        s.focus.set(Some("Alpha".into()));
        s.palette_open.set(true);
        let panel = element_ref();
        let reply = dynamic(move || {
            let last = s
                .with_focused(|i| i.snap.messages.last().cloned())
                .flatten();
            last.as_ref()
                .and_then(|m| personal::review_action(s, m))
                .unwrap_or_else(view)
        });
        (
            column()
                .child(reply)
                .child(palette::render(s).element_ref(&panel)),
            (s, panel),
        )
    });
    let click = |h: &mut AgentCoreHarness, label: &str| {
        h.core_mut().remount();
        press_text(h, label, 0, 1);
    };
    h.core_mut().host_event("inspect", &serde_json::Value::Null);
    h.with_agent(move |_| palette::run(s, &Command::EditDefinition));
    click(&mut h, "Ask Alan…");
    click(&mut h, "Include Monitor values…");
    click(&mut h, "Add to message");
    h.with_agent(move |_|{
        let payload=s.composer_chips.with(|c|c.compose_payload(&crate::canvas::live_scope_key(s),"Change this"));
        let input=serde_json::json!({"kind":"message","role":"user","content":payload,"submission_id":"a"});
        let reply=serde_json::json!({"kind":"message","role":"assistant","content":program,"submission_id":"a","final_response":true});
        let tape=crate::model::parse_tape(format!("{input}\n{reply}").as_bytes(),2);
        s.instances.update(|l|l[0].snap.messages=tape);
    });
    click(&mut h, "Review command…");
    click(&mut h, "Build Rust and check examples");
    let start = Instant::now();
    loop {
        let text = panel_text(&mut h, panel);
        if text.contains("Examples passed") {
            break;
        }
        assert!(start.elapsed().as_secs() < 55, "{text}");
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    click(&mut h, "Try command · all projects");
    assert!(!path.exists());
    click(&mut h, "Apply changes");
    let restored = Book::open(Some(path.clone()));
    assert!(restored.rules.library.has_builds());
    h.with_agent(move |_| {
        s.desktop.monitor_rules.set(restored);
        s.palette_open.set(true);
        let item = palette::items(s)
            .into_iter()
            .find(|i| matches!(&i.command, Command::InvokeDefinition(site, _) if site.starts_with("command/")))
            .unwrap();
        palette::run(s, &item.command);
    });
    let text = panel_text(&mut h, panel);
    assert!(
        text.contains("2 items") && !text.contains("unavailable"),
        "{text}"
    );
    click(&mut h, "Edit command…");
    click(&mut h, "Undo last change");
    assert!(!Book::open(Some(path)).rules.library.has_builds());
}

#[test]
#[cfg(target_os = "macos")]
fn shipped_commands_reuse_the_editor_preserve_distinct_types_and_restore() {
    use crate::desktop::product_gate::panel_text;
    use nsh_core::element::element_ref;
    use personal::builtins::{ACTIVITY, RUNNING, Results};
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("commands.json");
    let book = Book::open(Some(path.clone()));
    let (mut h, (store, panel)) = AgentCoreHarness::mount_with(move || {
        let store = Store::new();
        store.desktop.monitor_rules.set(book);
        store.instances.set(vec![
            work("Alpha", "audit", "failed"),
            work("Beta", "verify", "unknown"),
        ]);
        store.focus.set(Some("Alpha".into()));
        store.palette_open.set(true);
        let panel = element_ref();
        (palette::render(store).element_ref(&panel), (store, panel))
    });
    h.core_mut().host_event("inspect", &serde_json::Value::Null);
    for name in ["Running filter", "Activity label"] {
        let title = name;
        h.with_agent(move |_| {
            store.palette_open.set(true);
            let item = palette::items(store)
                .into_iter()
                .find(|c| c.label == title)
                .unwrap();
            palette::run(store, &item.command);
        });
        assert!(panel_text(&mut h, panel).contains("2 items"));
        h.core_mut().remount();
        press_text(&mut h, "Edit command…", 0, 1);
        let text = panel_text(&mut h, panel);
        assert!(text.contains(name) && text.contains("Default"), "{text}");
        assert!(text.contains("TypeScript"), "{text}");
        for action in ["Source & examples", "Edit function"] {
            h.core_mut().remount();
            press_text(&mut h, action, 0, 1);
        }
        h.with_agent(move |_| store.close_palette());
    }
    h.with_agent(move |_|{
        let rows=modify::baseline(store);
        let base=store.desktop.monitor_rules.get_untracked();
        let before=Results::run(&base.rules.library,&rows);
        let mut lib=base.rules.library.clone();
        let wrapper=json!({"run":"wrap","definitions":{"wrap":{
          "input":"record","output":"bool","body":{"typescript":"(x,call) => call('f',x)","imports":{"f":"Running filter"}}
        }},"examples":[{"run":"wrap","input":{"state":"Running"},"want":true}]});
        let mut copy=serde_json::from_value(wrapper).unwrap();
        personal::builtins::imports(&lib,&mut copy,false);
        copy.check().unwrap();
        let change=json!({"run":"Running filter","definitions":{"Running filter":{
          "input":"record","output":"bool","body":{"typescript":"x => x.unknown"}
        }},"examples":[{"run":"Running filter","input":{"unknown":true},"want":true}]});
        let changed:crate::method::program::Program=serde_json::from_value(change).unwrap();
        lib.command(changed.clone(),None).unwrap();
        assert!(Results::run(&lib,&rows)==before);
        lib.bind(RUNNING,changed,false).unwrap();
        let label=json!({"run":"Activity label","definitions":{"Activity label":{
          "input":"record","output":"text","body":{"typescript":"(x,call) => call('flag',x) ? 'Check' : 'Clear'","imports":{"flag":"Running filter"}}
        }},"examples":[{"run":"Activity label","input":{"unknown":true},"want":"Check"}]});
        lib.bind(ACTIVITY,serde_json::from_value(label).unwrap(),false).unwrap();
        // The earlier UI and TypeScript checks can outlast the live evidence
        // window. Take a new observation, just as the desktop heartbeat does.
        store.instances.set(vec![
            work("Alpha", "audit", "failed"),
            work("Beta", "verify", "unknown"),
        ]);
        personal::compare(store,base.clone(),lib.clone(),"",ACTIVITY).unwrap();
        let saved=base.methods(Some(lib)).unwrap();
        let reload=Book::open(Some(path.clone()));
        assert_eq!(saved,reload);
        let after=Results::run(&reload.rules.library,&rows);
        for row in &rows {
            assert_eq!(after.get(RUNNING,row),Some(&json!(row.unknown())));
            assert_eq!(after.get(ACTIVITY,row),Some(&json!(if row.unknown() {"Check"} else {"Clear"})));
        }
        reload.methods(None).unwrap();
        assert!(Results::run(&Book::open(Some(path)).rules.library,&rows)==before);
    });
}

#[test]
#[cfg(target_os = "macos")]
fn command_migration_replays_real_work_preserves_pins_and_undo_after_restart() {
    use crate::method::{program::Program, uses::Library};
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("commands.json");
    let original:Program=serde_json::from_value(json!({"run":"flag","definitions":{"flag":{"input":"record","output":"bool","body":{"field":"unknown"}}}})).unwrap();
    let mut lib = Library::default();
    let site = lib.command(original.clone(), None).unwrap();
    lib.bind(personal::SEARCH, original.clone(), true).unwrap();
    let base = Book::open(Some(path.clone())).methods(Some(lib)).unwrap();
    let initial = base.clone();
    let (mut h, store) = AgentCoreHarness::mount_with(move || {
        let s = Store::new();
        s.desktop.monitor_rules.set(initial);
        s.instances.set(vec![
            work("Alpha", "audit", "failed"),
            work("Beta", "verify", "unknown"),
        ]);
        s.focus.set(Some("Alpha".into()));
        s.palette_open.set(true);
        (palette::render(s), s)
    });
    h.core_mut().host_event("inspect", &serde_json::Value::Null);
    let old = base.clone();
    h.with_agent(move |_|{
        let mut wrong=old.rules.library.clone();
        let mut doc=json!(original.as_typescript().unwrap());
        doc["definitions"]["flag"]["body"]["typescript"]=json!("x => true");
        let site=wrong.command(serde_json::from_value(doc).unwrap(),None).unwrap();
        // The synthetic example passes. Live work distinguishes the two.
        assert!(matches!(personal::compare(store,old,wrong,"",&site),Err(s) if s.contains("Migration changed")));
        let items=palette::items(store);
        assert!(items.iter().any(|i|i.label=="New command…"));
        assert!(!items.iter().any(|i|i.label=="Personal methods…"));
        let c=items.iter().find(|i|i.label=="flag").unwrap();
        palette::run(store,&c.command);
    });
    for action in [
        "Edit command…",
        "Try as TypeScript",
        "Try command · all projects",
        "Apply changes",
    ] {
        assert_eq!(Book::open(Some(path.clone())), base);
        h.core_mut().remount();
        press_text(&mut h, action, 0, 1);
    }
    let updated = Book::open(Some(path.clone()));
    let current = updated.rules.library.resolve(&site).unwrap();
    assert!(json!(current)["definitions"]["flag"]["body"]["typescript"].is_string());
    assert_eq!(
        updated.rules.library.resolve(personal::SEARCH),
        base.rules.library.resolve(personal::SEARCH)
    );
    assert!(!json!(current).to_string().contains("Alpha"));
    updated.methods(None).unwrap();
    assert_eq!(Book::open(Some(path)).rules.library, base.rules.library);
}

#[test]
#[cfg(target_os = "macos")]
fn filter_migration_replays_real_work_preserves_pins_and_undo_after_restart() {
    use crate::method::{program::Program, uses::Library};
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("commands.json");
    let original: Program = serde_json::from_value(json!({"run":"selected","definitions":{
        "selected":{"input":"list","output":"list","body":{"filter":{"field":"unknown"}}}
    }}))
    .unwrap();
    let mut lib = Library::default();
    let site = lib.command(original.clone(), None).unwrap();
    lib.bind(personal::SEARCH, original.clone(), true).unwrap();
    let base = Book::open(Some(path.clone())).methods(Some(lib)).unwrap();
    let initial = base.clone();
    let (mut h, store) = AgentCoreHarness::mount_with(move || {
        let s = Store::new();
        s.desktop.monitor_rules.set(initial);
        s.instances.set(vec![
            work("Alpha", "audit", "failed"),
            work("Beta", "verify", "unknown"),
        ]);
        s.focus.set(Some("Alpha".into()));
        s.palette_open.set(true);
        (palette::render(s), s)
    });
    h.core_mut().host_event("inspect", &serde_json::Value::Null);
    let old = base.clone();
    h.with_agent(move |_| {
        let mut wrong = old.rules.library.clone();
        let mut doc = json!(original.as_typescript().unwrap());
        doc["definitions"]["selected"]["body"]["typescript"] =
            json!("xs => xs.filter(x => x.unknown).map(x => ({unknown: x.unknown}))");
        let site = wrong
            .command(serde_json::from_value(doc).unwrap(), None)
            .unwrap();
        // The synthetic example passes. Live work distinguishes the two.
        assert!(
            matches!(personal::compare(store, old, wrong, "", &site), Err(s) if s.contains("Migration changed"))
        );
        let items = palette::items(store);
        assert!(items.iter().any(|i| i.label == "New command…"));
        assert!(!items.iter().any(|i| i.label == "Personal methods…"));
        let c = items.iter().find(|i| i.label == "selected").unwrap();
        palette::run(store, &c.command);
    });
    for action in [
        "Edit command…",
        "Try as TypeScript",
        "Try command · all projects",
        "Apply changes",
    ] {
        assert_eq!(Book::open(Some(path.clone())), base);
        h.core_mut().remount();
        press_text(&mut h, action, 0, 1);
    }
    let updated = Book::open(Some(path.clone()));
    let current = updated.rules.library.resolve(&site).unwrap();
    assert!(json!(current)["definitions"]["selected"]["body"]["typescript"].is_string());
    assert_eq!(
        updated.rules.library.resolve(personal::SEARCH),
        base.rules.library.resolve(personal::SEARCH)
    );
    assert!(!json!(current).to_string().contains("Alpha"));
    updated.methods(None).unwrap();
    assert_eq!(Book::open(Some(path)).rules.library, base.rules.library);
}

mod live;
