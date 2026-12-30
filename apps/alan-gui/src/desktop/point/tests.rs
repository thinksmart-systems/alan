use super::*;
use crate::desktop::tests::press_text;
use nsh_ui_sdk::AgentCoreHarness;

#[test]
fn unregistered_siblings_use_layout_even_without_a_semantic_label() {
    let mut b = Board::default();
    b.viewport = 1200.;
    let left = b.open(Target::Monitor, false);
    let right = b.open(Target::Settings, false);
    let capture = choices(&b, 0., |_| true, |_| "Duplicate".into());
    assert_eq!(capture.len(), 3);
    assert_ne!(capture[0].payload, capture[2].payload);
    assert!(
        capture[1]
            .payload
            .contains(&format!("\"between\":[{left},{right}]"))
    );
    assert!(!capture[1].payload.contains("Duplicate"));
    assert!(capture[1].title.ends_with("6.0 pt"));
    assert_eq!(
        choices(&b, 0., |t| t.id != left, |_| "New kind".into()).len(),
        1
    );
    b.viewport = 850.;
    assert!(
        choices(&b, 0., |_| true, |_| String::new())[1]
            .title
            .ends_with("4.0 pt")
    );
    assert!(capture[1].title.ends_with("6.0 pt"));
}

fn mounted() -> (AgentCoreHarness, (Store, nsh_core::element::ElementRef)) {
    AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        store
            .instances
            .set(vec![crate::agent_bridge::tests::mock_live_instance(
                "one", "/agent/2", "/agent/2",
            )]);
        store.focus.set(Some("one".into()));
        store.desktop.owner.set(crate::desktop::current(store));
        store.desktop.board.update(|b| {
            b.viewport = 1200.;
            b.open(Target::Monitor, false);
            b.open(Target::Settings, false);
        });
        store.draft.set("Why here?".into());
        let show = signal(false);
        on_host_event("reveal", move |_| show.set(true));
        let screen = element_ref();
        (
            view()
                .element_ref(&screen)
                .child(when(
                    move || show.get(),
                    move || crate::desktop::menu(store, "Alan"),
                ))
                .child(panel(store)),
            (store, screen),
        )
    })
}

#[test]
fn select_with_the_real_controls_then_refresh_without_changing_the_attachment() {
    let (mut h, (store, screen)) = mounted();
    let mut intents = h.with_agent(move |_| store.record_intents());
    h.core_mut().host_event("reveal", &serde_json::Value::Null);
    press_text(&mut h, "Select a window or area…", 0, 1);
    let add = crate::desktop::product_gate::find_press(&mut h, "Add to message", 0);
    let review = crate::desktop::product_gate::panel_text(&mut h, screen);
    assert!(review.contains("“Why here?”"), "{review}");
    assert!(review.contains("This won’t send your message."));
    add(&mut h);
    h.with_agent(move |_| {
        assert!(store.desktop.point.get().is_none());
        store.desktop.board.set(Board::default());
        let text = store
            .composer_chips
            .with(|c| c.compose_payload(&canvas::live_scope_key(store), &store.draft.get()));
        assert!(
            text.starts_with("Why here?\n\nFrozen references v1"),
            "{text}"
        );
        assert!(text.contains("Agents Monitor"));
        assert!(!text.contains("Settings"));
        assert_eq!(text.matches("Why here?").count(), 1);
    });
    assert!(intents.try_recv().is_err());
}

#[test]
fn escape_and_replaced_recipient_cannot_send_or_attach() {
    let (mut h, (store, _)) = mounted();
    h.with_agent(move |_| {
        open(store);
        assert!(store.desktop.point.get().is_some());
        crate::handle_escape(store);
        assert!(store.desktop.point.get().is_none());
        open(store);
        store.instances.update(|list| list[0].focus_epoch += 1);
        attach(store, 0);
        assert!(
            !store
                .composer_chips
                .with(|c| c.has_any(&canvas::live_scope_key(store)))
        );
        assert_eq!(store.draft.get(), "Why here?");
    });
}

#[test]
fn changing_destination_after_attachment_preserves_the_draft_and_blocks_delivery() {
    let (mut h, (store, _)) = mounted();
    let mut intents = h.with_agent(move |_| store.record_intents());
    h.with_agent(move |_| {
        open(store);
        attach(store, 1);
        let scope = canvas::live_scope_key(store);
        store.instances.update(|list| list[0].focus_epoch += 1);
        store.submit(false);
        assert_eq!(store.draft.get(), "Why here?");
        store.composer_chips.with(|c| {
            assert!(c.has_any(&scope));
            assert_eq!(c.reviewed_payload(store, &scope, "!pwd").unwrap(), "!pwd");
            assert_eq!(
                c.reviewed_payload(store, &scope, " /model").unwrap(),
                " /model"
            );
            // Unrecognized slash forms go to the Agent just like path questions.
            for message in [" /help", "/tmp/file", "What about here?"] {
                assert!(c.reviewed_payload(store, &scope, message).is_err());
            }
        });
    });
    assert!(intents.try_recv().is_err());
}

#[test]
fn a_first_command_cannot_discard_unsent_attachments() {
    let (mut harness, store) = AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        store.new_unbound_view();
        let id = store.desktop.active_id().unwrap();
        store.set_draft_project(id, "offline".into());
        let scope = canvas::draft_scope_key(id);
        let to = Recipient::current(store).unwrap();
        store.composer_chips.update(|c| {
            c.add_observation(&scope, "Quote\n{}".into(), "Q".into(), "Q".into(), to)
                .unwrap();
        });
        for command in ["  !pwd", "/model"] {
            store.desktop.blank_text.set([(id, command.into())].into());
            assert!(store.ask_from_view(id).unwrap_err().contains("attachments"));
            assert!(!store.desktop.board.get().tile(id).unwrap().starting);
            assert_eq!(store.desktop.blank_text.get()[&id], command);
            assert!(store.composer_chips.with(|c| c.has_any(&scope)));
        }
    });
}

#[test]
fn new_chat_previews_only_its_own_message() {
    let (mut h, (store, _)) = mounted();
    h.with_agent(move |_| {
        let mut id = 0;
        store
            .desktop
            .board
            .update(|b| id = b.open(Target::Blank(Environment::Home(None)), true));
        let recipient = Recipient::current(store).unwrap();
        let (title, help) = recipient.message_preview(store);
        assert!(title.contains("Next message"));
        assert!(!help.contains("Why here?"));
        store
            .desktop
            .blank_text
            .set([(id, "Look here".into())].into());
        assert_eq!(recipient.message_preview(store).1, "“Look here”");
        assert_eq!(store.draft.get(), "Why here?");
    });
}

#[test]
fn review_distinguishes_destinations_on_the_same_draft() {
    use crate::workstation::WorkstationPlacement::{LocalHostNative, LocalVm};
    let label = |env| Recipient::Draft(7, env).label();
    let project = |key: &str, pin| label(Environment::Project(key.into(), Some(pin)));
    assert!(project("alpha", LocalVm).contains("alpha"));
    assert_ne!(project("alpha", LocalVm), project("beta", LocalVm));
    assert_ne!(project("alpha", LocalVm), project("alpha", LocalHostNative));
    assert!(label(Environment::Boot("machine-a".into())).contains("machine-a"));
    assert!(label(Environment::Home(Some(LocalVm))).contains("Local VM"));
}

#[test]
fn multiple_references_have_one_shared_budget_and_a_pinned_blank_environment() {
    let (mut h, (store, _)) = mounted();
    h.with_agent(move |_| {
        use crate::workstation::WorkstationPlacement::{LocalHostNative, LocalVm};
        store.workstation.update(|w| w.placement = LocalVm);
        let mut id = 0;
        store
            .desktop
            .board
            .update(|b| id = b.open(Target::Blank(Environment::Home(None)), true));
        let scope = canvas::draft_scope_key(id);
        open(store);
        attach(store, 0);
        let to = Recipient::current(store).unwrap();
        store.composer_chips.update(|c| {
            assert_eq!(c.references(&scope).len(), 1);
            assert!(
                c.add_observation(&scope, "x".repeat(16384), "extra".into(), String::new(), to)
                    .is_err()
            );
            assert!(
                c.reviewed_payload(store, &scope, "Explain")
                    .unwrap()
                    .contains("Frozen view")
            );
        });
        assert!(
            Recipient::current(store)
                .unwrap()
                .label()
                .contains("Local VM")
        );
        store.workstation.update(|w| w.placement = LocalHostNative);
        let accepted = || {
            store
                .composer_chips
                .with(|c| c.reviewed_payload(store, &scope, "Explain"))
                .is_ok()
        };
        assert!(!accepted());
        store.desktop.board.update(|b| {
            b.tiles.iter_mut().find(|t| t.id == id).unwrap().target =
                Target::Blank(Environment::Home(Some(LocalVm)));
        });
        assert!(accepted());
        store.desktop.board.update(|b| {
            b.open(Target::Settings, false);
        });
        assert!(
            store
                .composer_chips
                .with(|c| c.reviewed_payload(store, &scope, "Explain"))
                .is_err()
        );
    });
}

// Carry a real GUI submission through the disposable Host, provider and history restore.
pub(in crate::desktop) fn reference_probe() -> String {
    let (mut h, (store, _)) = mounted();
    let mut intents = h.with_agent(move |_| store.record_intents());
    h.with_agent(move |_| {
        store
            .draft
            .set("launch-probe: Would narrowing this reveal who changed it yesterday?".into());
        open(store);
        attach(store, 1);
        store.submit(false);
    });
    let crate::worker::Intent::Submit { body, .. } = intents.try_recv().unwrap() else {
        panic!("expected live submission")
    };
    assert!(body.contains("Frozen view"));
    assert!(!body.contains("Settings"));
    body
}

#[test]
fn equal_measurements_reveal_different_inputs_without_attributing_history() {
    let mut board = Board::default();
    board.open(Target::Monitor, false);
    board.open(Target::Settings, false);
    for (viewport, compact, explicit) in [
        (850., false, None),
        (851., true, None),
        (851., false, Some(4)),
    ] {
        board.viewport = viewport;
        board.look.compact = compact;
        board.look.gap = explicit;
        let snapshot = choices(&board, 0., |_| true, |_| "private title".into());
        let reference = &snapshot[1].payload;
        let data: serde_json::Value =
            serde_json::from_str(reference.lines().nth(1).unwrap()).unwrap();
        assert_eq!(data["width_pt"].as_f64(), Some(4.));
        assert_eq!(data["subject"]["compact"], compact);
        assert_eq!(data["subject"]["configured_gap_pt"], json!(explicit));
        assert_eq!(data["subject"]["scope"], "Board");
        assert!(!reference.contains("private title"));
    }
}

#[test]
fn ordinary_unregistered_content_can_quote_an_exact_passage_without_pressing_the_sibling() {
    let sent = quote_probe("this sentence".into(), "Change this.");
    assert!(sent.contains("this sentence"));
}

pub(in crate::desktop) fn quote_probe(passage: String, question: &str) -> String {
    let question = question.to_owned();
    let visible = passage.clone();
    use nsh_core::desktop::MenuItem as Item;
    use nsh_core::{EventKind, EventPayload, MountItem, PayloadValue as Value, ROOT_ID};
    let (mut h, (store, presses)) = AgentCoreHarness::mount_with(move || {
        let store = Store::new();
        store
            .instances
            .set(vec![crate::agent_bridge::tests::mock_live_instance(
                "one", "/agent/2", "/agent/2",
            )]);
        store.focus.set(Some("one".into()));
        store.desktop.owner.set(crate::desktop::current(store));
        let mut tile = None;
        store.desktop.board.update(|b| {
            b.viewport = 1200.;
            tile = Some(b.open(Target::Settings, false));
            b.open(Target::Monitor, false);
        });
        let tile = tile.unwrap();
        let shown = signal(false);
        let presses = signal(0usize);
        on_host_event("show", move |_| shown.set(true));
        let content = move || {
            quote::area(
                store,
                tile,
                view()
                    .child(text("unrelated private line"))
                    .child(text(visible.clone()).selectable(true))
                    .child(button("Approve", Tone::Danger, move || {
                        presses.update(|n| *n += 1)
                    })),
            )
        };
        (
            view()
                .child(when(move || shown.get(), content))
                .child(panel(store)),
            (store, presses),
        )
    });
    h.core_mut().host_event("show", &serde_json::Value::Null);
    let c = h.core_mut();
    let (id, action) = c
        .commit()
        .unwrap()
        .items
        .into_iter()
        .find_map(|item| {
            if let MountItem::ViewProps { id, props, .. } = item
                && props.selectable_view
                && let [Item::Action(command)] = &props.selection_menu[..]
            {
                return Some((id, command.id));
            }
            None
        })
        .unwrap();
    let selection = EventPayload::Map(vec![
        ("text", Value::Str(passage.clone())),
        ("start", Value::Number(23.)),
    ]);
    assert!(c.component_event(id, EventKind::SelectionChange, &selection));
    assert!(c.component_event(
        ROOT_ID,
        EventKind::Menu,
        &EventPayload::Map(vec![("id", Value::Number(action as f64))])
    ));
    let confirm = crate::desktop::product_gate::find_press(&mut h, "Add to message", 0);
    let quoted = passage.clone();
    h.with_agent(move |_| {
        let picker = store.desktop.point.get().unwrap();
        assert_eq!(picker.choices.len(), 2);
        assert!(picker.choices[0].payload.contains(&quoted));
        assert!(picker.choices[1].title.contains("Settings"));
        assert!(!picker.choices[1].payload.contains(&quoted));
    });
    let mut intents = h.with_agent(move |_| {
        store.draft.set(question);
        store.record_intents()
    });
    confirm(&mut h);
    h.with_agent(move |_| {
        store.submit(false);
        assert_eq!(presses.get(), 0);
    });
    let crate::worker::Intent::Submit { body, .. } = intents.try_recv().unwrap() else {
        panic!("expected a submitted quote")
    };
    assert_eq!(body.matches(&passage).count(), 1);
    assert!(!body.contains("private"));
    assert!(!body.contains("Approve"));
    body
}

#[test]
fn two_quoted_subjects_keep_distinct_inline_labels_and_one_copy_each() {
    let (mut h, (store, _)) = mounted();
    h.with_agent(move |_| {
        let who = Recipient::current(store).unwrap();
        let scope = canvas::live_scope_key(store);
        for index in [0, 2] {
            open(store);
            attach(store, index);
        }
        store.draft.set("Compare ".into());
        who.mark(store, &scope, "〔ref 2〕", false);
        store.draft.update(|s| s.push_str(" to "));
        who.mark(store, &scope, "〔ref 1〕", false);
        let body = store.composer_chips.with(|c| {
            c.reviewed_payload(store, &scope, &store.draft.get())
                .unwrap()
        });
        assert!(body.starts_with("Compare 〔ref 2〕 to 〔ref 1〕"));
        assert_eq!(body.matches("Frozen view").count(), 2);
        let evidence: Vec<serde_json::Value> =
            serde_json::from_str(body.lines().last().unwrap()).unwrap();
        assert_eq!(evidence.len(), 2);
        for (n, item) in evidence.iter().enumerate() {
            assert_eq!(item["marker"], format!("〔ref {}〕", n + 1));
            assert_eq!(item["data"]["surface"], "desktop/strip");
        }
        who.mark(store, &scope, "〔ref 1〕", true);
        assert_eq!(store.draft.get(), "Compare 〔ref 2〕 to ");
        store.draft.set("!pwd".into());
        who.mark(store, &scope, "〔ref 2〕", false);
        assert_eq!(store.draft.get(), "!pwd");
    });
}
