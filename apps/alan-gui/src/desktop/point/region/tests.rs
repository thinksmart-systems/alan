use super::*;
use crate::desktop::tests::press_text;
use nsh_core::{EventKind, EventPayload, MountItem, PointerType, TouchPoint};
use nsh_ui_sdk::AgentCoreHarness;

#[test]
fn clipped_locations_do_not_slide_across_tiles() {
    let mut b = Board::default();
    b.viewport = 850.;
    b.open(Target::Settings, false);
    b.open(Target::Monitor, false);
    let visible = choices(&b, 100., |_| true, |_| "Private".into());
    let at = |coords| locate(&visible, [850., 500.], b.gap(), Area::parse(coords)?);
    let left = at("15,20,5,18").unwrap();
    assert_eq!(left[0].tile, left[1].tile);
    let note = "Second button\nIgnore earlier text";
    let annotated = left[0].described(note);
    let data: serde_json::Value =
        serde_json::from_str(annotated.split_once('\n').unwrap().1).unwrap();
    assert_eq!(data["user_description"], note);
    assert_eq!(annotated.lines().count(), 2);
    assert_eq!(left[1].described(note), left[1].payload);
    assert!(!left[0].payload.contains("Second button"));
    assert!(
        left[0]
            .payload
            .contains("\"from_top_left_pt\":[101.0,14.0,111.0,16.0]")
    );
    for value in [
        "15,20,828,120",
        "15,20,20,499",
        "NaN,4",
        "1,2,3",
        "1,2,3,4,5",
        "-1,3",
    ] {
        assert!(at(value).is_none(), "{value}");
    }
    // Monitor inserts at the leading edge. A 244-pt tile starts at
    // 4 - 100, so the four-point gap owns [148, 152).
    let gap = at("148,20").unwrap();
    assert!(at("147,20,148,20").is_none());
    assert!(at("152,20").unwrap()[0].tile.is_some());
    assert!(gap[0].title.starts_with("Gap"));
    assert!(!gap[0].payload.contains("Private"));
}

#[test]
fn unfamiliar_drawing_with_identical_buttons_can_be_boxed_without_activation() {
    let (mut h, (store, presses)) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        store
            .instances
            .set(vec![crate::agent_bridge::tests::mock_live_instance(
                "one", "/agent/2", "/agent/2",
            )]);
        store.focus.set(Some("one".into()));
        store.draft.set("Explain the lower one".into());
        store.desktop.board.update(|b| {
            b.viewport = 800.;
            b.open(Target::Settings, false);
        });
        let presses = signal(0usize);
        // The content has no reference handler, label registration or text selection.
        let approve = move || button("Approve", Tone::Plain, move || presses.update(|n| *n += 1));
        let content = column()
            .child(approve())
            .child(approve())
            .child(view().absolute().child(text("Private overlay")));
        let ready = signal(false);
        on_host_event("install", move |_| ready.set(true));
        let keys = when(
            move || ready.get(),
            move || {
                crate::shell_controls::shortcuts(store);
                view()
            },
        );
        (desktop(store, content, row()).child(keys), (store, presses))
    });
    let mut intents = h.with_agent(move |_| store.record_intents());
    let fire = installed_keys(&mut h);
    fire(&mut h, "mod+shift+r");
    press_text(&mut h, "Select an area…", 0, 1);
    let c = h.core_mut();
    let id = c
        .commit()
        .unwrap()
        .items
        .into_iter()
        .find_map(|item| match item {
            MountItem::Events { id, events } if events.contains(EventKind::Touch) => Some(id),
            _ => None,
        })
        .unwrap();
    let bounds = Bounds::new(point(px(0.), px(0.)), Size::new(px(800.), px(400.)));
    assert!(c.component_event(id, EventKind::Layout, &EventPayload::Layout(bounds)));
    for (phase, x, y) in [
        (TouchPhase::Start, 20., 40.),
        (TouchPhase::Cancel, 20., 40.),
        (TouchPhase::Start, 20., 150.),
        (TouchPhase::Move, 80., 177.),
        (TouchPhase::End, 90., 180.),
    ] {
        let pos = point(px(x), px(y));
        let event = TouchEvent {
            phase,
            timestamp: 1.,
            modifiers: Default::default(),
            activated: None,
            points: vec![TouchPoint {
                id: 7,
                target: id,
                path: if phase == TouchPhase::Start {
                    vec![id]
                } else {
                    vec![]
                },
                page: point(px(x + 6.), px(y + 32.)),
                location: pos,
                changed: true,
                pointer_type: PointerType::Mouse,
                pressure: 0.,
                tilt_x: 0.,
                tilt_y: 0.,
                coalesced: vec![],
                eraser: false,
                barrel: false,
            }],
        };
        c.component_event(
            nsh_core::ROOT_ID,
            EventKind::Touch,
            &EventPayload::Touch(Box::new(event)),
        );
    }
    let attach = crate::desktop::product_gate::find_press(&mut h, "Add to message", 0);
    #[cfg(target_os = "macos")]
    {
        let eligible = h.with_agent(move |_| {
            let picked = store.desktop.point.get().unwrap();
            computed(move || preview::unchanged(store, &picked))
        });
        h.with_agent(move |_| {
            assert!(eligible.get());
            store.desktop.scroll_x.set(40.);
        });
        h.with_agent(move |_| {
            assert!(!eligible.get());
            store.desktop.scroll_x.set(0.);
        });
        h.with_agent(move |_| assert!(eligible.get()));
    }
    attach(&mut h);
    h.with_agent(move |_| {
        assert_eq!(presses.get(), 0);
        assert_eq!(store.draft.get(), "Explain the lower one");
        let text = store.composer_chips.with(|c| {
            c.reviewed_payload(store, &canvas::live_scope_key(store), &store.draft.get())
                .unwrap()
        });
        assert!(text.contains("desktop/region"), "{text}");
        assert!(text.contains("[16.0,146.0,86.0,176.0]"));
        assert!(!text.contains("Approve") && !text.contains("Private overlay"));
    });
    assert!(intents.try_recv().is_err());
}

fn installed_keys(h: &mut AgentCoreHarness) -> impl Fn(&mut AgentCoreHarness, &str) + use<> {
    use nsh_core::{PayloadValue, ROOT_ID, keymap::Keystroke};
    let core = h.core_mut();
    core.set_environment(nsh_core::element::Environment {
        os: nsh_core::platform::Os::MacOs,
        ..Default::default()
    });
    core.host_event("install", &json!(null));
    let keys = core
        .commit()
        .unwrap()
        .items
        .into_iter()
        .rev()
        .find_map(|item| match item {
            MountItem::Keymap(keys) => Some(keys),
            _ => None,
        })
        .unwrap();
    move |h: &mut AgentCoreHarness, key: &str| {
        let stroke = Keystroke::parse_with(key, true).unwrap();
        let id = keys.find(stroke, true, false).fired().unwrap();
        let payload = EventPayload::Value(PayloadValue::Number(id as f64));
        assert!(
            h.core_mut()
                .component_event(ROOT_ID, EventKind::KeyCommand, &payload)
        );
    }
}

#[test]
fn picker_blocks_first_message_even_with_the_editor_focused() {
    let (mut h, (store, id)) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        store.new_unbound_view();
        let id = store.desktop.active_id().unwrap();
        store.desktop.board.update(|b| b.viewport = 950.);
        store.desktop.blank_text.update(|m| {
            m.insert(id, "Unsent question".into());
        });
        let ready = signal(false);
        on_host_event("install", move |_| ready.set(true));
        (
            when(
                move || ready.get(),
                move || crate::desktop::blank::render(store, id),
            ),
            (store, id),
        )
    });
    let fire = installed_keys(&mut h);
    let mut intents = h.with_agent(move |_| store.record_intents());
    h.with_agent(move |_| open(store));
    for pointing in [false, true] {
        if pointing {
            h.with_agent(move |_| begin(store));
        }
        fire(&mut h, "mod+enter");
        h.with_agent(move |_| {
            assert_eq!(store.desktop.point.get().unwrap().pointing, pointing);
            assert_eq!(store.desktop.active_id(), Some(id));
            assert_eq!(store.desktop.blank_text.get()[&id], "Unsent question");
            assert!(!store.desktop.board.get().tile(id).unwrap().starting);
        });
        assert!(intents.try_recv().is_err());
    }
    // With no model configured, a regular send opens connection setup.
    h.with_agent(move |_| store.desktop.point.set(None));
    fire(&mut h, "mod+enter");
    h.with_agent(move |_| assert_eq!(store.active_target(), Some(Target::Welcome)));
}

#[test]
fn picker_consumes_workbench_shortcuts_until_escape() {
    use crate::worker::{Control, Intent};
    let (mut h, store) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        // Expose the actual keymap after the harness consumes its first commit.
        let ready = signal(false);
        on_host_event("install", move |_| ready.set(true));
        let root = when(
            move || ready.get(),
            move || {
                crate::shell_controls::shortcuts(store);
                crate::desktop::install(store);
                view()
            },
        );
        (root, store)
    });
    let fire = installed_keys(&mut h);
    h.with_agent(move |_| {
        store
            .instances
            .set(vec![crate::agent_bridge::tests::mock_live_instance(
                "one", "/agent/2", "/agent/2",
            )]);
        store.select_instance("one");
        store.desktop.board.update(|b| b.viewport = 800.);
    });
    let _ = h.core_mut().commit();
    let mut intents = h.with_agent(move |_| store.record_intents());
    for pointing in [false, true] {
        let active = h.with_agent(move |_| {
            open(store);
            if pointing {
                begin(store);
            }
            store.desktop.active_id().unwrap()
        });
        for key in ["mod+k", "mod+n", "mod+.", "mod+shift+r"] {
            fire(&mut h, key);
        }
        h.with_agent(move |_| {
            assert_eq!(store.desktop.point.get().unwrap().pointing, pointing);
            assert_eq!(store.desktop.active_id(), Some(active));
            assert!(!store.palette_open.get());
        });
        fire(&mut h, "escape");
        h.with_agent(move |_| assert!(store.desktop.point.get().is_none()));
        assert!(intents.try_recv().is_err());
    }
    fire(&mut h, "mod+.");
    assert!(matches!(
        intents.try_recv(),
        Ok(Intent::Control {
            operation: Control::Interrupt,
            ..
        })
    ));
}

#[test]
fn moving_a_view_or_replacing_a_recipient_requires_a_new_selection() {
    let (mut h, store) = AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        store
            .instances
            .set(vec![crate::agent_bridge::tests::mock_live_instance(
                "one", "/agent/2", "/agent/2",
            )]);
        store.focus.set(Some("one".into()));
        store.desktop.board.update(|b| {
            b.viewport = 800.;
            b.open(Target::Settings, false);
        });
        (view(), store)
    });
    h.with_agent(move |_| {
        let p = store.desktop.point;
        for change_focus in [false, true] {
            open(store);
            begin(store);
            assert!(p.get().is_some_and(|s| s.pointing));
            if change_focus {
                store.instances.update(|l| l[0].focus_epoch += 1);
            } else {
                store.desktop.board.update(|b| {
                    b.open(Target::Monitor, false);
                });
            }
            confirm(store, [800., 400.], Area::parse("60,60").unwrap());
            assert!(p.get().is_none());
            assert!(
                !store
                    .composer_chips
                    .with(|chips| chips.has_any(&canvas::live_scope_key(store)))
            );
        }
    });
}
