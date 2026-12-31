use super::*;

pub(super) fn agent_items(store: Store, out: &mut Vec<Item>) {
    let chrome = crate::platform_chrome::PlatformChrome::current();
    if store.focused().is_some() {
        if chrome.supports_namespace_reify {
            out.push(Item {
                label: format!("Mount or unmount namespace in {}", chrome.file_manager),
                hint: "alan ns reify".into(),
                command: Command::ToggleMountFinder,
            });
        }
        out.push(Item {
            label: "Copy terminal attach command".into(),
            hint: chrome.shift_mod_key("C"),
            command: Command::CopyAttach,
        });
        out.push(Item {
            label: "Stop the focused run".into(),
            hint: chrome.mod_key("."),
            command: Command::Stop,
        });
    }
}

impl Command {
    // Sort once for both SDK and visual results. Headings are never options.
    pub(super) fn section(&self) -> (u8, &'static str) {
        use Command::*;
        match self {
            Decision(..) | NextYield => (0, "Needs you"),
            Work(w) if !matches!(w.destination, crate::work::Destination::Focus { .. }) => {
                (2, "Saved work")
            }
            Agent(..) | Window(_) | Work(_) | Focus(_) => (1, "Open now"),
            ProjectHistory(_) => (2, "Saved work"),
            Files { path, .. } if path == crate::desktop::HISTORY => (2, "Saved work"),
            SelectProject(_) | StartProject(..) => (3, "Projects"),
            NewView | OpenProject | UnboundView | NewWorkstream | NewAgent | Independent => {
                (4, "Start")
            }
            Files { .. } | OpenMountPicker | ToggleMountFinder => (5, "Files & resources"),
            Attach(_) | CopyAttach | Scan => (6, "Hosts & terminals"),
            Stage(_) | Diff(_) | ToggleDesktop | AgentsMonitor | InspectOrder | Quartermaster
            | Memory => (7, "View"),
            CreateDefinition | EditDefinition | InvokeDefinition(..) => (9, "Commands"),
            Models | Accounts | Pools | OpenSettings | CheckUpdates | SetTheme(_) | Stop => {
                (8, "System")
            }
        }
    }
}

pub fn render(store: Store) -> View {
    view().child(dynamic(move || {
        if store.desktop.editing_method.get() {
            picker_panel().child(crate::desktop::island::method_editor(store))
        } else {
            normal(store)
        }
    }))
}

fn normal(store: Store) -> View {
    let dialog = use_part::<DialogParts>(ids::PALETTE_OPEN);
    let combo = use_part::<ComboboxParts>(ids::PALETTE_QUERY);
    let (results, order_editor) = crate::desktop::island::quick_open(store);
    let visible = move || results.get();
    let selected_idx = signal(0usize);
    let last_query = stored(store.palette_query.get_untracked());
    effect(move || {
        let cur = store.palette_query.get();
        let changed = last_query.with(|prev| {
            if *prev != cur {
                *prev = cur;
                true
            } else {
                false
            }
        });
        if changed && selected_idx.get_untracked() != 0 {
            crate::state::spawn_detached(async move {
                let _ = selected_idx.try_set(0);
            });
        }
    });
    let run_highlighted = move || {
        let list = visible();
        let idx = selected_idx.get_untracked();
        if let Some(item) = list.get(idx.min(list.len().saturating_sub(1))) {
            run(store, &item.command);
        }
    };

    let close = move || {
        store.close_palette();
    };
    let esc_btn = if let Some(d) = &dialog {
        d.bind_close(kbd("Esc").cursor_pointer(), "Close Command Palette")
    } else {
        kbd("Esc").cursor_pointer().on_press(close)
    };

    let mut list_box = picker_list(move || visible().is_empty(), "No matching commands")
        .px(px(10.))
        .py(px(5.))
        .child(each(
            visible,
            |item: &Item| format!("{:?}", item.command),
            {
                let combo = combo.clone();
                move |item, index| {
                    let item_val = item.get();
                    let command = item_val.command;
                    let command_section = command.section();
                    let key = format!("{:?}", command);
                    let is_selected = move || {
                        let len = results.with(Vec::len);
                        len > 0 && index.get() == selected_idx.get().min(len - 1)
                    };
                    let row_view = if let Some(cb) = &combo {
                        cb.bind_option(list_row_view(is_selected), key, item_val.label)
                    } else {
                        list_row(is_selected, move || run(store, &command))
                    };
                    let (rank, title) = command_section;
                    let first = move || {
                        index.get() == 0
                            || results.with(|list| {
                                list.get(index.get() - 1)
                                    .is_some_and(|prev| prev.command.section().0 != rank)
                            })
                    };
                    let anchor = element_ref();
                    effect(move || {
                        if is_selected() {
                            let mut options = nsh_core::RevealOptions::default();
                            options.vertical = nsh_core::ScrollAlignment::Nearest;
                            options.animated = false;
                            anchor.reveal(options);
                        }
                    });
                    column()
                        .gap(px(0.))
                        .element_ref(&anchor)
                        .child(when(first, move || {
                            row()
                                .mt(move || px(if index.get() > 0 { 6. } else { 0. }))
                                .h(px(30.))
                                .px(px(10.))
                                .child(
                                    text(title.to_uppercase())
                                        .text_size(px(ts::CAPTION))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .letter_spacing(px(1.28))
                                        .text_color(if rank == 0 {
                                            ink::wait()
                                        } else {
                                            ink::accent()
                                        }),
                                )
                                .child(view().flex_1().child(divider_h()))
                        }))
                        .child(
                            row_view
                                .px(px(10.))
                                .py(px(9.))
                                .flex_row()
                                .items_center()
                                .child(
                                    view().flex_1().min_w(px(0.)).child(
                                        body(move || item.get().label)
                                            .text_size(px(ts::CODE))
                                            .truncate(),
                                    ),
                                )
                                .child(
                                    small(move || item.get().hint)
                                        .text_size(px(ts::BODY))
                                        .truncate(),
                                ),
                        )
                }
            },
        ));
    if let Some(cb) = &combo {
        list_box = cb.bind_list(list_box);
    }

    let mut panel = picker_panel()
        .child(
            row()
                .px(px(18.))
                .gap(px(14.))
                .h(px(53.))
                .child(symbol(
                    include_str!("../../assets/iconmcp/search.path"),
                    ink::muted,
                ))
                .child(view().flex_1().child({
                    let inp = input()
                        .text_size(px(ts::PROMPT))
                        .placeholder("Find an Agent, project or command…")
                        .auto_focus(true)
                        .caret_color(ink::accent())
                        .value(move || store.palette_query.get())
                        .on_submit(move |_: &str| run_highlighted());
                    picker_input(
                        inp,
                        combo,
                        "Command Palette Query",
                        store.palette_query,
                        selected_idx,
                        move || visible().len(),
                        close,
                    )
                }))
                .child(esc_btn),
        )
        .child(divider_h())
        .child(order_editor)
        .child(scroll().max_h(px(420.)).child(list_box))
        .child(divider_h())
        .child(
            row()
                .h(px(34.))
                .px(px(18.))
                .gap(px(16.))
                .child(
                    row()
                        .gap(px(4.))
                        .child(kbd("↑"))
                        .child(kbd("↓"))
                        .child(small("Navigate").pl(px(3.))),
                )
                .child(
                    row()
                        .gap(px(4.))
                        .child(kbd("↵"))
                        .child(small("Open").pl(px(3.))),
                )
                .child(view().flex_1())
                .child(small("Quick Open")),
        );
    if let Some(d) = &dialog {
        (panel, _) = d.bind_content(panel);
    }
    tactile::reveal(panel, 0.0, -6.0, Some(0.97), tactile::PALETTE_MS, false)
}

#[test]
fn quick_open_starts_with_other_work_and_keeps_headers_out_of_keyboard_order() {
    use crate::agent_bridge::tests::mock_live_instance;
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    harness.with_agent(move |_| {
        let empty = items(store);
        assert!(matches!(empty[0].command, Command::NewView));
        assert!(!empty.iter().any(|i| matches!(i.command, Command::Stage(_))));
        store
            .instances
            .set(vec![mock_live_instance("a", "/agent/8", "/agent/8")]);
        store.open_agent("a".into(), "/agent/8".into());
        store.new_view();
        store.quick("");
        let found = items(store);
        assert!(matches!(found.first().unwrap().command, Command::Window(_)));
        assert_eq!(
            found
                .iter()
                .filter(|i| matches!(i.command, Command::Window(_)))
                .count(),
            1
        );
        assert!(found.is_sorted_by_key(|i| i.command.section().0));
        let start = found
            .iter()
            .position(|i| i.command.section().1 == "Start")
            .unwrap();
        assert_eq!(
            move_highlight_index(start - 1, found.len(), "ArrowDown"),
            Some(start)
        );
        assert!(matches!(found[start].command, Command::NewView));
        store.palette_query.set("new".into());
        let filtered = filter(items(store), "new");
        assert_eq!(filtered.len(), 2);
        assert!(matches!(filtered[1].command, Command::CreateDefinition));
        assert!(matches!(filtered[0].command, Command::NewView));
    });
}
