use super::*;

fn active_label(raw: &str, tty: bool) -> &'static str {
    match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
        "governed" | "confined" => Posture::Governed.label(),
        "smart" | "confined_smart" => Posture::Smart.label(),
        "trusted" | "confined_trusted" => Posture::Trusted.label(),
        "host_account_trusted" | "unconfined" | "unsafe_host_account" => "Full access",
        "" if tty => "Terminal",
        _ => "Unknown",
    }
}

/// Cycles the default approval posture (`Ask -> Smart -> Trusted -> Ask`)
/// and persists the updated preference.
pub(crate) fn cycle_default_posture(store: Store) -> Posture {
    let next = match store.default_posture.get_untracked() {
        Posture::Governed => Posture::Smart,
        Posture::Smart => Posture::Trusted,
        Posture::Trusted => Posture::Governed,
    };
    store.default_posture.set(next);
    store.persist_prefs();
    next
}

pub(crate) fn approval_control(store: Store, live: bool) -> View {
    let open = signal(false);
    let current = move || {
        if live && let Some(i) = store.focused() {
            active_label(&i.posture, i.is_tty())
        } else {
            store.default_posture.get().label()
        }
    };
    let anchor = element_ref();
    let mut trigger_row = row()
        .cursor_pointer()
        .h(px(24.))
        .pl(px(8.))
        .pr(px(6.))
        .gap(px(2.))
        .rounded(px(R_SM))
        .hover(|s| s.bg(ink::hover()))
        .element_ref(&anchor)
        .child(small(current).text_color(move || {
            if current() == "Full access" {
                ink::danger()
            } else {
                ink::muted()
            }
        }))
        .child(dropdown_chevron(true));
    if !live {
        trigger_row =
            trigger_row.tooltip(crate::desktop::hint("Default approvals · ⇧Tab to cycle"));
    }
    if store.desktop.reading_tile.is_some() {
        return trigger_row;
    }
    let parts = use_popover_parts(
        PopoverPartsConfig::from_signal(ids::COMPOSER_POSTURE_POPOVER, "Approvals", open)
            .section("Composer"),
    );
    let trigger = parts.bind_trigger(trigger_row);
    view().child(trigger).child(when(
        move || open.get(),
        move || {
            let live_posture = live
                .then(|| {
                    store
                        .focused()
                        .map(|i| active_label(&i.posture, i.is_tty()))
                })
                .flatten();
            let mut header = column().gap(px(0.));
            if let Some(active_mode) = live_posture {
                header = header
                    .child(
                        row()
                            .px(px(8.))
                            .py(px(6.))
                            .gap(px(8.))
                            .child(small("This chat").text_color(ink::muted))
                            .child(view().flex_1())
                            .child(
                                small(active_mode)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if active_mode == "Full access" {
                                        ink::danger()
                                    } else {
                                        ink::text()
                                    }),
                            ),
                    )
                    .child(hairline().my(px(2.)))
                    .child(
                        column()
                            .px(px(8.))
                            .pt(px(6.))
                            .pb(px(4.))
                            .gap(px(2.))
                            .child(small("Default for new chats").font_weight(FontWeight::SEMIBOLD))
                            .child(small(
                                "New chats start with this mode; this chat stays unchanged.",
                            )),
                    );
            } else {
                header = header.child(
                    view()
                        .p(px(8.))
                        .child(small("Default for new chats").font_weight(FontWeight::SEMIBOLD)),
                );
            }
            let mut options_col = column().gap(px(2.));
            for mode in Posture::ALL {
                options_col = options_col.child(
                    column()
                        .p(px(8.))
                        .rounded(px(R_SM))
                        .cursor_pointer()
                        .hover(|s| s.bg(ink::hover()))
                        .child(
                            row()
                                .child(body(mode.label()).font_weight(FontWeight::MEDIUM))
                                .child(view().flex_1())
                                .child(
                                    small(move || {
                                        if store.default_posture.get() == mode {
                                            "✓"
                                        } else {
                                            ""
                                        }
                                    })
                                    .text_color(ink::accent),
                                ),
                        )
                        .child(small(mode.description()))
                        .on_press(move || {
                            store.default_posture.set(mode);
                            store.persist_prefs();
                            open.set(false);
                        }),
                );
            }
            let menu = column()
                .gap(px(0.))
                .rounded(px(R_MD))
                .bg(ink::card)
                .border_1()
                .border_color(ink::line_strong)
                .p(px(5.))
                .w(px(300.))
                .max_w(px(300.))
                .shadow(floating())
                .child(header)
                .child(scroll().max_h(px(280.)).child(options_col));
            nsh_core::element::overlay()
                .anchor(&anchor)
                .placement(nsh_core::overlay::Placement::Top)
                .align(nsh_core::overlay::Align::Start)
                .offset(px(4.))
                .margin(px(8.))
                .on_press_outside(move |_: &Point<Points>| open.set(false))
                .on_cancel(move || open.set(false))
                .child(parts.bind_content(menu))
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_approval_modes_keep_the_sandbox_distinction() {
        for (raw, label) in [
            ("governed", "Ask"),
            ("confined_smart", "Smart"),
            ("confined-smart", "Smart"),
            ("confined_trusted", "Trusted"),
            ("host_account_trusted", "Full access"),
            ("future_mode", "Unknown"),
        ] {
            assert_eq!(active_label(raw, false), label);
        }
        assert_eq!(active_label("", true), "Terminal");
        assert_eq!(Posture::Governed.to_wire(), "governed");
    }

    #[test]
    fn cycle_default_posture_wraps_ask_smart_trusted() {
        let (mut harness, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            store.default_posture.set(Posture::Governed);
            assert_eq!(cycle_default_posture(store), Posture::Smart);
            assert_eq!(store.default_posture.get_untracked(), Posture::Smart);
            assert_eq!(cycle_default_posture(store), Posture::Trusted);
            assert_eq!(store.default_posture.get_untracked(), Posture::Trusted);
            assert_eq!(cycle_default_posture(store), Posture::Governed);
            assert_eq!(store.default_posture.get_untracked(), Posture::Governed);
        });
    }
}
