//! One primary action per draft. Keyboard preferences never change pointer actions.
use super::*;
use crate::desktop::hint;

pub(crate) fn send_control(
    empty: impl Fn() -> bool + Copy + 'static,
    tip: impl IntoReactive<SharedString>,
) -> View {
    row()
        .relative()
        .w(px(28.))
        .h(px(28.))
        .rounded(px(8.))
        .justify_center()
        .flex_shrink_0()
        .bg(ink::well)
        .cursor(move || {
            if empty() {
                Cursor::Default
            } else {
                Cursor::Pointer
            }
        })
        .group_named("key")
        .focus_visible(|s| s.ring(px(2.)).ring_color(ink::accent).ring_offset(px(2.)))
        .tooltip(hint(tip))
        .child(when(move || !empty(), || tactile::key_face(8., true)))
        .child(send_arrow(move || {
            if empty() { ink::muted() } else { hex(0xffffff) }
        }))
}

fn send_arrow(tint: impl Fn() -> Hsla + 'static) -> impl IntoElement {
    symbol(include_str!("../../assets/iconmcp/arrow-up.path"), tint)
}

fn should_steer(running: bool, modified: bool, queue_on_return: bool) -> bool {
    running && (modified == queue_on_return)
}

pub(super) fn keyboard(store: Store, modified: bool) {
    let running = store
        .with_focused_untracked(|i| i.snap.activity == Activity::Running)
        .unwrap_or(false);
    let steer = should_steer(running, modified, store.queue_on_return.get_untracked());
    submit_composer_or_slash(store, steer);
}

fn bind(parts: &Option<ButtonParts>, view: View, action: impl Fn() + 'static) -> View {
    if let Some(parts) = parts {
        parts.bind_trigger_with_presence(view)
    } else {
        view.on_press(action)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Action {
    Empty,
    Send,
    Stop,
    Steer,
    Command,
}

fn action(running: bool, draft: &str, has_chips: bool) -> Action {
    match (running, draft.trim(), has_chips) {
        (false, "", false) => Action::Empty,
        (true, "", false) => Action::Stop,
        (false, _, _) => Action::Send,
        (true, text, _) if is_composer_command(text) => Action::Command,
        (true, _, _) => Action::Steer,
    }
}

// The chevron occupies the same area as Stop. A second click on the send
// arrow after the draft clears must never land on the interrupt target.
const STOP_SIZE: f32 = 28.;

fn stop_mark() -> View {
    view()
        .w(px(10.))
        .h(px(10.))
        .rounded(px(2.5))
        .bg(ink::accent)
}

pub(super) fn controls(
    store: Store,
    running: impl Fn() -> bool + Copy + 'static,
    command: impl Fn() -> bool + Copy + 'static,
    frame: nsh_core::element::ElementRef,
) -> View {
    let submit = store
        .desktop
        .reading_tile
        .is_none()
        .then(|| use_part::<ButtonParts>(ids::COMPOSER_SUBMIT))
        .flatten();
    let steer = store
        .desktop
        .reading_tile
        .is_none()
        .then(|| use_part::<ButtonParts>(ids::COMPOSER_STEER))
        .flatten();
    let interrupt = store
        .desktop
        .reading_tile
        .is_none()
        .then(|| use_part::<ButtonParts>(ids::COMPOSER_INTERRUPT))
        .flatten();
    let current = computed(move || {
        let scope = chips::live_scope_key(store);
        let has_chips = store.composer_chips.with(|c| c.has_any(&scope));
        store
            .draft
            .with(|draft| action(running(), draft, has_chips))
    });
    row()
        .gap(px(8.))
        .min_w(px(0.))
        .child(when(
            move || {
                matches!(
                    current.get(),
                    Action::Empty | Action::Send | Action::Stop | Action::Steer
                )
            },
            move || model_tool(store, command, None),
        ))
        .child(each(
            move || vec![current.get()],
            |state: &Action| *state,
            move |state, _| match state.get() {
                Action::Stop => bind(
                    &interrupt,
                    row()
                        .w(px(STOP_SIZE))
                        .h(px(STOP_SIZE))
                        .flex_shrink_0()
                        .rounded(px(8.))
                        .bg(ink::accent_wash)
                        .justify_center()
                        .hover(|s| s.bg(ink::select()))
                        .active(|s| s.bg(ink::accent_border()))
                        .focus_visible(|s| s.ring(px(2.)).ring_color(ink::accent))
                        .cursor_pointer()
                        .tooltip(hint("Stop  Esc"))
                        .child(stop_mark()),
                    move || store.interrupt(),
                ),
                Action::Steer | Action::Command => split_send(
                    store,
                    frame,
                    state.get() == Action::Steer,
                    &submit,
                    &steer,
                    &interrupt,
                ),
                Action::Empty => send_control(
                    || true,
                    crate::platform_chrome::PlatformChrome::current().send_label(),
                ),
                Action::Send => bind(
                    &submit,
                    send_control(
                        || false,
                        move || {
                            let chrome = crate::platform_chrome::PlatformChrome::current();
                            if command() {
                                chrome.run_command_label()
                            } else {
                                chrome.send_label()
                            }
                        },
                    ),
                    move || submit_composer_or_slash(store, false),
                ),
            },
        ))
}

fn split_send(
    store: Store,
    frame: nsh_core::element::ElementRef,
    can_steer: bool,
    submit: &Option<ButtonParts>,
    steer: &Option<ButtonParts>,
    interrupt: &Option<ButtonParts>,
) -> View {
    if store.desktop.reading_tile.is_some() {
        return row()
            .w(px(32. + STOP_SIZE))
            .h(px(28.))
            .rounded(px(R_SM))
            .bg(tactile::primary_grad_to)
            .child(send_arrow(|| hex(0xffffff)))
            .child(symbol(
                include_str!("../../assets/iconmcp/chevron-down.path"),
                || hex(0xffffff),
            ));
    }
    let open = signal(false);
    let parts = use_popover_parts(
        PopoverPartsConfig::from_signal(ids::COMPOSER_SEND_POPOVER, "More actions", open)
            .section("Composer"),
    );
    let primary = row()
        .w(px(32.))
        .h(px(28.))
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.bg(hexa(0xffffff1f)))
        .focus_visible(|s| s.ring_inset().ring(px(2.)).ring_color(hex(0xffffff)))
        .active(|s| s.bg(tactile::primary_grad_to).shadow(tactile::pressed()))
        .tooltip(hint(move || {
            let chrome = crate::platform_chrome::PlatformChrome::current();
            if !can_steer {
                format!("Run command  {}", chrome.return_key())
            } else if store.queue_on_return.get() {
                format!("Send now  {}", chrome.mod_return())
            } else {
                format!("Send now  {}", chrome.return_key())
            }
        }))
        .child(send_arrow(|| hex(0xffffff)));
    let trigger = parts.bind_trigger(
        row()
            .w(px(STOP_SIZE))
            .h(px(28.))
            .justify_center()
            .cursor_pointer()
            .bg(move || {
                if open.get() {
                    hexa(0xffffff25)
                } else {
                    ink::clear()
                }
            })
            .hover(|s| s.bg(hexa(0xffffff25)))
            .focus_visible(|s| s.ring_inset().ring(px(2.)).ring_color(hex(0xffffff)))
            .active(|s| s.bg(tactile::primary_grad_to).shadow(tactile::pressed()))
            .tooltip(hint("More actions"))
            .child(symbol(
                include_str!("../../assets/iconmcp/chevron-down.path"),
                || hex(0xffffff),
            )),
    );
    let queue = submit.clone();
    let interrupt = interrupt.clone();
    row()
        .relative()
        .gap(px(0.))
        .h(px(28.))
        .rounded(px(8.))
        .bg(ink::action)
        .bg_linear_to_b()
        .gradient_from(crate::tactile::primary_grad_from)
        .gradient_to(crate::tactile::primary_grad_to)
        .flex_shrink_0()
        .overflow_hidden()
        .child(crate::tactile::overlay(8., crate::tactile::primary_btn))
        .child(bind(
            if can_steer { steer } else { submit },
            primary,
            move || submit_composer_or_slash(store, can_steer),
        ))
        .child(view().w(px(1.)).h(px(14.)).bg(hexa(0xffffff52)))
        .child(trigger)
        .child(when(
            move || open.get(),
            move || {
                let mut menu = card().w(px(196.)).p(px(4.)).shadow(floating());
                if can_steer {
                    let item = column()
                        .gap(px(1.))
                        .px(px(9.))
                        .py(px(7.))
                        .rounded(px(R_SM))
                        .cursor_pointer()
                        .hover(|s| s.bg(ink::accent_wash()))
                        .child(
                            row()
                                .child(body("Queue").font_weight(FontWeight::MEDIUM))
                                .child(view().flex_1())
                                .child(
                                    kbd(move || {
                                        let chrome =
                                            crate::platform_chrome::PlatformChrome::current();
                                        if store.queue_on_return.get() {
                                            chrome.return_key()
                                        } else {
                                            chrome.mod_return()
                                        }
                                    })
                                    .rounded(px(4.)),
                                ),
                        )
                        .child(small("Send in queue order."));
                    menu = menu
                        .child(
                            bind(&queue, item, move || submit_composer_or_slash(store, false))
                                .label("Queue"),
                        )
                        .child(hairline().my(px(3.)));
                }
                let stop = row()
                    .h(px(29.))
                    .px(px(9.))
                    .rounded(px(R_SM))
                    .cursor_pointer()
                    .hover(|s| s.bg(ink::hover()))
                    .child(body("Stop").font_weight(FontWeight::MEDIUM))
                    .child(view().flex_1())
                    .child(stop_mark().bg(ink::muted));
                menu = menu.child(bind(&interrupt, stop, move || store.interrupt()));
                nsh_core::element::overlay()
                    .anchor(&frame)
                    .placement(nsh_core::overlay::Placement::Top)
                    .align(nsh_core::overlay::Align::End)
                    .offset(px(6.))
                    .margin(px(8.))
                    .on_press_outside(move |_: &Point<Points>| open.set(false))
                    .on_cancel(move || open.set(false))
                    .child(parts.bind_content(menu))
            },
        ))
}

#[test]
fn running_turn_replaces_stop_with_send_until_the_draft_clears() {
    assert_eq!(action(false, "", false), Action::Empty);
    assert_eq!(action(false, "", true), Action::Send);
    assert_eq!(action(false, "hello", false), Action::Send);
    assert_eq!(action(true, "  \n", false), Action::Stop);
    assert_eq!(action(true, "  \n", true), Action::Steer);
    assert_eq!(action(true, "one more thing", false), Action::Steer);
    assert_eq!(action(true, "  !pwd", false), Action::Command);
    assert_eq!(action(true, "", false), Action::Stop);
}

#[test]
fn queue_is_only_offered_for_messages_not_local_commands() {
    for &(cmd, ..) in SLASH_COMMANDS {
        assert_eq!(action(true, cmd, false), Action::Command, "{cmd}");
    }
    for cmd in ["  /STOP ", "/q", "/project Demo", "/posture Ask"] {
        assert_eq!(action(true, cmd, false), Action::Command, "{cmd}");
    }
    for draft in ["/tmp/file", ":/stop", "/stop here", "/posture invalid"] {
        assert_eq!(action(true, draft, false), Action::Steer, "{draft}");
    }
}

#[test]
fn return_and_command_return_swap_only_during_a_run() {
    for preference in [false, true] {
        assert_eq!(should_steer(true, false, preference), !preference);
        assert_eq!(should_steer(true, true, preference), preference);
        assert!(!should_steer(false, false, preference));
        assert!(!should_steer(false, true, preference));
    }
}

#[test]
fn send_action_memo_recomputes_when_switching_agents_with_empty_draft() {
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let inst = crate::agent_bridge::tests::mock_live_instance("b1", "/agent/8", "/agent/8");
        store.instances.set(vec![inst]);
        store.focus.set(Some("b1".into()));

        let current = computed(move || {
            let scope = chips::live_scope_key(store);
            let has_chips = store.composer_chips.with(|c| c.has_any(&scope));
            store.draft.with(|draft| action(false, draft, has_chips))
        });
        assert_eq!(current.get(), Action::Empty);

        store.composer_chips.update(|c| {
            c.add_reference(
                "agent:b1:/agent/8",
                "@/mnt/work/src/main.rs".into(),
                String::new(),
            );
        });
        assert_eq!(current.get(), Action::Send);

        // Switching to a child agent on the same boot must disable Send when child has no chips.
        store.instances.update(|list| {
            list[0].agent = Some("/agent/12".into());
        });
        assert_eq!(current.get(), Action::Empty);

        // Switching back to Root re-enables Send reactively.
        store.instances.update(|list| {
            list[0].agent = Some("/agent/8".into());
        });
        assert_eq!(current.get(), Action::Send);
    });
}
