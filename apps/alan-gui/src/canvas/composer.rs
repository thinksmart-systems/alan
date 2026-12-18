use super::*;

pub(super) fn focused_attention(store: Store) -> Vec<Attention> {
    let Some((key, agent)) = store.with_focused(|i| (i.key().to_string(), i.agent_path())) else {
        return Vec::new();
    };
    store
        .attention()
        .into_iter()
        .filter(|a| a.key == key && a.agent == agent)
        .collect()
}

/// Decisions + composer, docked at the bottom of the reading column.
pub(super) fn dock(store: Store) -> View {
    reading(
        column()
            .gap(px(8.0))
            .pb(px(4.))
            .on_file_drop(move |ev: &FileDropEvent| {
                handle_dropped_files(store, &ev.uris);
            })
            .child(each(
                move || focused_attention(store),
                Clone::clone,
                move |a, _| crate::decision::render(store, a.get()),
            ))
            .child(composer(store)),
    )
}

pub fn decode_file_url(uri: &str) -> Option<PathBuf> {
    let trimmed = uri.trim();
    let without_query = trimmed.split(['?', '#']).next().unwrap_or(trimmed);
    let raw_path = if let Some(rest) = without_query.strip_prefix("file://localhost/") {
        format!("/{rest}")
    } else if let Some(rest) = without_query.strip_prefix("file:///") {
        format!("/{rest}")
    } else if without_query.starts_with('/') {
        without_query.to_string()
    } else {
        return None;
    };
    let mut bytes = Vec::with_capacity(raw_path.len());
    let raw_bytes = raw_path.as_bytes();
    let mut i = 0;
    while i < raw_bytes.len() {
        if raw_bytes[i] == b'%' && i + 2 < raw_bytes.len() {
            let hex = std::str::from_utf8(&raw_bytes[i + 1..i + 3]).ok()?;
            if let Ok(b) = u8::from_str_radix(hex, 16) {
                bytes.push(b);
                i += 3;
                continue;
            }
        }
        bytes.push(raw_bytes[i]);
        i += 1;
    }
    let decoded = String::from_utf8(bytes).ok()?;
    let trimmed_path = if decoded.len() > 1 {
        decoded.trim_end_matches('/')
    } else {
        decoded.as_str()
    };
    Some(PathBuf::from(trimmed_path))
}

pub(super) fn handle_dropped_files(store: Store, uris: &[String]) {
    for uri in uris {
        if let Some(path) = decode_file_url(uri) {
            store.add_mount_chip(path, false);
        }
    }
}

pub(super) const SLASH_COMMANDS: &[(&str, &str, &str, &str)] = &[
    ("/model", "Switch model or provider routing", "Core", "⌘,"),
    ("/posture", "Set approvals for new chats", "Core", "▾"),
    ("/stop", "Stop the active run", "Core", "Esc"),
    ("/discard", "Discard queued follow-up prompts", "Core", "✕"),
    ("/mount", "Mount a host folder (RO)", "Workspace", "⌘⇧M"),
    ("/project", "Switch bound project", "Workspace", "⌘O"),
    ("/new", "Start a new chat", "Workspace", "⌘N"),
    ("/tape", "Show the tape and checkpoints", "Workspace", "⌘T"),
    ("/diff", "Show changes", "Workspace", "⌘D"),
    (
        "/attach",
        "Copy terminal attach command",
        "Workspace",
        "⌘⇧C",
    ),
    ("/memory", "Inspect persistent memory", "Extensions", "⌘,"),
    ("/resume", "Browse session history", "Extensions", "hist"),
    ("/settings", "Open Settings tile", "Extensions", "⌘,"),
];

pub(super) fn slash_popover_items(
    store: Store,
    draft: &str,
) -> Vec<(String, String, String, String)> {
    let trimmed = draft.trim_start();
    if !trimmed.starts_with('/') {
        return Vec::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("/posture ") {
        let q = rest.trim();
        return Posture::ALL
            .into_iter()
            .filter(|p| p.label().to_ascii_lowercase().contains(q) || p.to_wire().contains(q))
            .map(|p| {
                (
                    format!("/posture {}", p.label().to_ascii_lowercase()),
                    p.description().into(),
                    "Approvals".into(),
                    p.label().into(),
                )
            })
            .collect();
    }
    if let Some(rest) = lower.strip_prefix("/project ") {
        let q = rest.trim();
        return store.projects.with(|list| {
            list.iter()
                .filter(|p| q.is_empty() || p.display_name().to_ascii_lowercase().contains(q))
                .take(8)
                .map(|p| {
                    (
                        format!("/project {}", p.project_key),
                        p.canonical_root_path.display().to_string(),
                        "Project".into(),
                        p.display_name(),
                    )
                })
                .collect()
        });
    }
    if trimmed.contains(char::is_whitespace) {
        return Vec::new();
    }
    let mut out: Vec<(String, String, String, String)> = SLASH_COMMANDS
        .iter()
        .filter(|(cmd, _, _, _)| cmd.starts_with(&lower))
        .map(|&(c, d, g, h)| (c.into(), d.into(), g.into(), h.into()))
        .collect();
    store.packages.with(|pkgs| {
        for pkg in pkgs.iter().filter(|p| p.export_kind == "skill") {
            for skill_id in &pkg.skills {
                let cmd = format!("/{skill_id}");
                if cmd.to_ascii_lowercase().starts_with(&lower) {
                    let desc = format!("{} ({})", pkg.id, pkg.state);
                    out.push((cmd, desc, "Skill".into(), format!("${skill_id}")));
                }
            }
        }
    });
    out.truncate(12);
    out
}

pub(super) fn run_local_slash_command(store: Store, raw_cmd: &str) -> bool {
    let trimmed = raw_cmd.trim();
    let lower = trimmed.to_ascii_lowercase();
    if let Some(arg) = lower.strip_prefix("/posture ") {
        if let Some(p) = Posture::ALL
            .into_iter()
            .find(|p| p.label().eq_ignore_ascii_case(arg.trim()) || p.to_wire() == arg.trim())
        {
            store.default_posture.set(p);
            store.persist_prefs();
            store.draft.set(String::new());
            store
                .toast
                .set(Some((format!("New chats: {}", p.label()), true)));
            return true;
        }
        return false;
    }
    if let Some(arg) = trimmed.strip_prefix("/project ") {
        let key = arg.trim();
        if !key.is_empty() {
            store.select_project(key);
            store.draft.set(String::new());
            return true;
        }
    }
    match lower.as_str() {
        "/mount" => store.open_mount_picker(),
        "/project" => store.draft.set("/project ".into()),
        "/posture" => store.draft.set("/posture ".into()),
        "/model" => store.open_settings_tab(SettingsTab::Routing),
        "/memory" => store.open_settings_tab(SettingsTab::Memory),
        "/resume" => store.browse_active(crate::desktop::HISTORY),
        "/settings" => store.open_settings(),
        "/new" => store.new_view(),
        "/tape" => store.stage_tab.set(StageTab::Tape),
        "/diff" => store.stage_tab.set(StageTab::Changes),
        "/attach" => store.copy_attach(),
        "/discard" => store.discard_queue(),
        "/stop" => store.interrupt(),
        _ => return false,
    }
    if !matches!(lower.as_str(), "/project" | "/posture") {
        store.draft.set(String::new());
    }
    true
}

pub(super) fn last_whitespace_end(draft: &str) -> usize {
    draft
        .rfind(char::is_whitespace)
        .and_then(|i| draft[i..].chars().next().map(|ch| i + ch.len_utf8()))
        .unwrap_or(0)
}

pub(super) fn active_at_mention(draft: &str) -> Option<&str> {
    let last_ws = last_whitespace_end(draft);
    let token = &draft[last_ws..];
    token.strip_prefix('@')
}

pub(super) fn replace_active_at_mention(draft: &str, replacement: &str) -> String {
    let last_ws = last_whitespace_end(draft);
    format!("{}@{} ", &draft[..last_ws], replacement)
}

pub(super) fn project_mention_candidates(
    root: Option<&Path>,
    streams: &[WorkstreamDto],
    chips: &[MountChip],
    query: &str,
) -> Vec<(String, &'static str)> {
    let q = query.trim().to_ascii_lowercase();
    let mut out = Vec::new();
    let mut push = |label: String, kind: &'static str| {
        if (q.is_empty() || label.to_ascii_lowercase().contains(&q))
            && !out.iter().any(|(existing, _)| existing == &label)
        {
            out.push((label, kind));
        }
    };

    for chip in chips {
        push(chip.display_name(), chip.mode_label());
    }
    for s in streams {
        push(s.name.clone(), "stream");
    }
    if let Some(dir) = root
        && let Ok(entries) = std::fs::read_dir(dir)
    {
        let mut paths = Vec::new();
        for entry in entries.filter_map(Result::ok).take(48) {
            let p = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name == "target" || name == "node_modules" {
                continue;
            }
            if p.is_dir() {
                paths.push((format!("{name}/"), "dir"));
                if let Ok(sub_entries) = std::fs::read_dir(&p) {
                    for sub in sub_entries.filter_map(Result::ok).take(16) {
                        let sub_name = sub.file_name().to_string_lossy().into_owned();
                        if !sub_name.starts_with('.') {
                            let suffix = if sub.path().is_dir() { "/" } else { "" };
                            paths.push((format!("{name}/{sub_name}{suffix}"), "file"));
                        }
                    }
                }
            } else {
                paths.push((name, "file"));
            }
        }
        paths.sort_by(|a, b| a.0.cmp(&b.0));
        for (rel, kind) in paths {
            push(rel, kind);
        }
    }
    out.truncate(6);
    out
}

pub(super) fn modal_or_substage_active(store: Store) -> bool {
    store.confirm_quit.get_untracked()
        || store.confirm_action.with_untracked(Option::is_some)
        || store.desktop.delegation.get_untracked()
        || store.workstream_form_open.get_untracked()
        || store.mount_picker_open.get_untracked()
        || store.open_prompt.get_untracked().is_some()
        || store.palette_open.get_untracked()
        || store.settings_open.get_untracked()
        || store.yield_inspect_open.get_untracked()
        || store.stage_tab.get_untracked() != StageTab::Conversation
}

pub(super) fn mount_chip_view(
    store: Store,
    chip: MountChip,
    active_chip_path: Signal<Option<PathBuf>>,
) -> View {
    let toggle_path = chip.path.clone();
    let remove_path = chip.path.clone();
    let (mode_fg, mode_bg) = if chip.read_write {
        (ink::wait(), ink::warn_wash())
    } else {
        (ink::muted(), ink::select())
    };
    row()
        .gap(px(6.0))
        .h(px(24.0))
        .pl(px(8.0))
        .pr(px(4.0))
        .rounded(px(R_SM))
        .border_1()
        .border_color(ink::line)
        .bg(ink::well)
        .child(
            row()
                .gap(px(6.0))
                .cursor_pointer()
                .on_press(move || {
                    active_chip_path.set(Some(toggle_path.clone()));
                    store.toggle_mount_chip_rw(&toggle_path);
                })
                .child(mono_small(chip.display_name()).text_color(ink::text))
                .child(tag_toned(chip.mode_label(), mode_fg, mode_bg)),
        )
        .child(
            view()
                .w(px(18.0))
                .h(px(18.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(R_SM))
                .cursor_pointer()
                .hover(|s| s.bg(ink::hover()))
                .on_press(move || store.remove_mount_chip(&remove_path))
                .child(caption("✕")),
        )
}

pub(super) fn popover_item_row() -> View {
    row()
        .px(px(8.0))
        .h(px(28.0))
        .rounded(px(R_SM))
        .gap(px(8.0))
        .cursor_pointer()
        .hover(|s| s.bg(ink::hover()))
}

pub(super) fn popover_card(child: impl IntoElement) -> View {
    card()
        .p(px(4.0))
        .gap(px(2.0))
        .shadow(floating())
        .child(child)
}

pub(super) fn composer(store: Store) -> View {
    let draft_parts = use_part::<InputParts>(ids::COMPOSER_DRAFT);
    let submit_parts = use_part::<ButtonParts>(ids::COMPOSER_SUBMIT);
    let steer_parts = use_part::<ButtonParts>(ids::COMPOSER_STEER);
    let interrupt_parts = use_part::<ButtonParts>(ids::COMPOSER_INTERRUPT);
    let input_ref = draft_parts
        .as_ref()
        .map_or_else(element_ref, InputParts::input_ref);
    let active_chip_path = signal::<Option<PathBuf>>(None);
    let last_target_key = signal::<Option<String>>(None);
    effect(move || {
        let cur_key = store
            .with_focused(|i| i.key().to_string())
            .or_else(|| store.focused_project().map(|p| p.project_key));
        let changed = last_target_key.with_untracked(|prev| *prev != cur_key);
        if changed {
            last_target_key.set(cur_key);
            if !modal_or_substage_active(store) {
                input_ref.focus();
            }
        }
    });

    let running = computed(move || {
        store
            .with_focused(|i| i.snap.activity == Activity::Running)
            .unwrap_or(false)
    });
    let is_cmd = move || store.draft.get().trim_start().starts_with('!');

    on_key_with(
        "mod+enter",
        KeyOptions {
            when: When::Always,
            over_focused: OverFocused::Always,
            ..Default::default()
        },
        move |_| {
            if modal_or_substage_active(store) {
                return;
            }
            let draft = store.draft.get_untracked();
            if run_local_slash_command(store, &draft) {
                return;
            }
            let is_running = store
                .with_focused_untracked(|i| i.snap.activity == Activity::Running)
                .unwrap_or(false);
            store.submit(is_running);
        },
    );

    // Escape cascade is unified globally through `AgentLayerStack` (`crate::handle_escape`).
    // Global `Tab` is deliberately NOT hijacked for mount RO/RW toggling; users click the explicit badge.

    let chips_row = when(
        move || !store.mount_chips.with(Vec::is_empty),
        move || {
            row()
                .gap(px(6.0))
                .flex_wrap()
                .child(each(
                    move || store.mount_chips.get(),
                    |c: &MountChip| (c.path.clone(), c.read_write),
                    move |item, _| mount_chip_view(store, item.get(), active_chip_path),
                ))
                .child(view().flex_1())
                .child(caption("Click badge to switch RO/RW"))
        },
    );

    let slash_dismissed_for: Signal<Option<String>> = signal(None);
    let mention_dismissed_for: Signal<Option<String>> = signal(None);
    let packages_requested = std::cell::Cell::new(false);
    effect(move || {
        let cur = store.draft.get();
        if cur.trim_start().starts_with('/')
            && store.packages.with_untracked(Vec::is_empty)
            && !packages_requested.replace(true)
        {
            store.refresh_packages();
        }
        for dismissed in [slash_dismissed_for, mention_dismissed_for] {
            if dismissed.with_untracked(|d| d.as_deref().is_some_and(|prev| prev != cur)) {
                dismissed.set(None);
            }
        }
    });

    let _autocomplete_parts = use_autocomplete_parts(
        AutocompletePartsConfig::with_triggers(
            "composer.autocomplete",
            "Composer Slash & Mention Autocomplete",
            vec![TriggerConfig::new('/'), TriggerConfig::new('@')],
        )
        .section("Composer"),
    );
    let slash_hints = move || {
        let draft = store.draft.get();
        if slash_dismissed_for.with(|d| d.as_deref() == Some(draft.as_str())) {
            return Vec::new();
        }
        slash_popover_items(store, &draft)
    };
    let slash_open = move || !slash_hints().is_empty();
    let slash_popover = when(slash_open, move || {
        popover_card(each(
            slash_hints,
            |(cmd, _, group, _): &(String, String, String, String)| (cmd.clone(), group.clone()),
            move |item, _| {
                let (cmd, desc, group, hint) = item.get();
                let is_skill = group == "Skill";
                let exec_cmd = cmd.clone();
                popover_item_row()
                    .on_press(move || {
                        if !run_local_slash_command(store, &exec_cmd) {
                            store.draft.set(if is_skill {
                                format!("${} ", exec_cmd.trim_start_matches('/'))
                            } else {
                                format!("{exec_cmd} ")
                            });
                        }
                        input_ref.focus();
                    })
                    .child(mono(cmd))
                    .child(small(desc).truncate())
                    .child(view().flex_1())
                    .child(caption(group))
                    .child(kbd(hint))
            },
        ))
    });

    let at_mentions_cache: Signal<Vec<(String, &'static str)>> = signal(Vec::new());
    let mention_scan_gen = std::rc::Rc::new(std::cell::Cell::new(0u64));
    let last_mention_key = std::rc::Rc::new(std::cell::RefCell::new(
        None::<(String, Option<PathBuf>, Vec<String>, Vec<(PathBuf, bool)>)>,
    ));
    {
        effect(move || {
            let draft = store.draft.get();
            let dismissed = mention_dismissed_for.with(|d| d.as_deref() == Some(draft.as_str()));
            let Some(query) = (!dismissed)
                .then(|| active_at_mention(&draft).map(str::to_string))
                .flatten()
            else {
                *last_mention_key.borrow_mut() = None;
                let _ = at_mentions_cache.try_set(Vec::new());
                return;
            };
            let root = store
                .with_focused(|i| i.project_dir.clone())
                .flatten()
                .or_else(|| store.focused_project().map(|p| p.canonical_root_path));
            let streams = store
                .focused_project()
                .map(|p| p.streams)
                .unwrap_or_default();
            let chips = store.mount_chips.get();
            let scan_key = (
                query.clone(),
                root.clone(),
                streams.iter().map(|s| s.name.clone()).collect::<Vec<_>>(),
                chips
                    .iter()
                    .map(|c| (c.path.clone(), c.read_write))
                    .collect::<Vec<_>>(),
            );
            if last_mention_key.borrow().as_ref() == Some(&scan_key) {
                return;
            }
            *last_mention_key.borrow_mut() = Some(scan_key);
            let next_gen = mention_scan_gen.get().wrapping_add(1);
            mention_scan_gen.set(next_gen);
            let _ = at_mentions_cache.try_set(Vec::new());
            let (tx, rx) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                let found = project_mention_candidates(root.as_deref(), &streams, &chips, &query);
                let _ = tx.send(found);
            });
            let scan_gen_done = mention_scan_gen.clone();
            spawn(async move {
                if let Ok(found) = rx.await
                    && scan_gen_done.get() == next_gen
                {
                    let _ = at_mentions_cache.try_set(found);
                }
            });
        });
    }
    let at_mentions = move || {
        let draft = store.draft.get();
        if mention_dismissed_for.with(|d| d.as_deref() == Some(draft.as_str()))
            || active_at_mention(&draft).is_none()
        {
            return Vec::new();
        }
        at_mentions_cache.get()
    };
    let mention_open = move || !at_mentions().is_empty();
    let mention_popover = when(mention_open, move || {
        popover_card(each(
            at_mentions,
            |(rel, kind): &(String, &'static str)| (rel.clone(), *kind),
            move |item, _| {
                let (rel, kind) = item.get();
                let insert_rel = rel.clone();
                popover_item_row()
                    .on_press(move || {
                        store.draft.update(|d| {
                            *d = replace_active_at_mention(d, &insert_rel);
                        });
                        input_ref.focus();
                    })
                    .child(mono(format!("@{rel}")))
                    .child(view().flex_1())
                    .child(caption(kind))
            },
        ))
    });

    if let Some(stack) = use_layer_stack() {
        let reg = |id: &'static str,
                   open: Box<dyn Fn() -> bool + Send + Sync>,
                   dismissed: Signal<Option<String>>| {
            stack.register_layer_with_getter(
                id,
                move || untracked(&*open),
                true,
                move |_| {
                    let _ = dismissed.try_set(Some(store.draft.get_untracked()));
                },
            );
        };
        reg(
            "composer.slash_popover",
            Box::new(slash_open),
            slash_dismissed_for,
        );
        reg(
            "composer.mention_popover",
            Box::new(mention_open),
            mention_dismissed_for,
        );
    }

    let submit_action = move || submit_composer_or_slash(store);
    let draft_input = {
        let inp = input()
            .auto_focus(true)
            .multiline(true)
            .submit_behavior(SubmitBehavior::Submit)
            .h(px(40.))
            .font_family(move || draft_font(&store.draft.get()))
            .text_size(move || px(if is_cmd() { ts::CODE } else { ts::READING }))
            .placeholder(move || {
                if running.get() {
                    "↩ to queue for later, ⌘↩ to add to this turn…"
                } else {
                    "Ask Alan, or type / for actions…"
                }
            })
            .caret_color(ink::accent())
            .value(move || store.draft.get())
            .on_submit(move |_: &str| submit_action());
        if let Some(p) = &draft_parts {
            p.bind_text_input(inp)
        } else {
            inp.element_ref(&input_ref)
                .on_change(move |v: &str| store.draft.set(v.to_string()))
        }
    };

    let run_controls = {
        move |(is_running, has_text): (bool, bool)| {
            let bound = |parts: &Option<ButtonParts>, control: View, fallback: fn(Store)| {
                if let Some(p) = parts {
                    p.bind_trigger_with_presence(control)
                } else {
                    control.on_press(move || fallback(store))
                }
            };
            if is_running {
                let mut controls = row().gap(px(4.));
                if has_text {
                    controls = controls
                        .child(bound(
                            &submit_parts,
                            button_sized_view("Queue next", Tone::Quiet, BtnSize::Xs)
                                .tooltip(crate::desktop::hint("Queue for the next turn  ↩")),
                            submit_composer_or_slash,
                        ))
                        .child(bound(
                            &steer_parts,
                            button_sized_view("Add to turn", Tone::Quiet, BtnSize::Xs)
                                .tooltip(crate::desktop::hint("Guide this turn  ⌘↩")),
                            |s| s.submit(true),
                        ));
                }
                controls.child(bound(
                    &interrupt_parts,
                    row()
                        .w(px(32.))
                        .h(px(32.))
                        .bg(ink::text)
                        .justify_center()
                        .cursor_pointer()
                        .tooltip(crate::desktop::hint("Stop  Esc"))
                        .child(view().w(px(10.)).h(px(10.)).bg(ink::card)),
                    |s| s.interrupt(),
                ))
            } else {
                let send = send_control(
                    move || !has_text,
                    move || {
                        if is_cmd() {
                            "Run command  ↩"
                        } else {
                            "Send  ↩"
                        }
                    },
                );
                if has_text {
                    bound(&submit_parts, send, submit_composer_or_slash)
                } else {
                    send
                }
            }
        }
    };

    column()
        .gap(px(4.))
        .child(slash_popover)
        .child(mention_popover)
        .child(crate::desktop::delegation::control_row(store))
        .child(crate::submissions::status(store))
        .child(crate::settings::memory::morning_brief_card(
            store,
            move || store.active_memory_domain(),
        ))
        .child(when(
            move || store.parked_count() > 0,
            move || {
                row()
                    .gap(px(8.0))
                    .child(caption(move || {
                        format!("Saved drafts · {}", store.parked_count())
                    }))
                    .child(button_sized(
                        "Next draft",
                        Tone::Quiet,
                        BtnSize::Xs,
                        move || store.next_draft(),
                    ))
            },
        ))
        .child(
            composer_frame()
                .on_file_drop(move |ev: &FileDropEvent| {
                    handle_dropped_files(store, &ev.uris);
                })
                .child(chips_row)
                .child(view().px(px(16.)).pt(px(13.)).pb(px(9.)).child(draft_input))
                .child(
                    composer_tools()
                        .child(project_tool(
                            move || {
                                store
                                    .with_focused(|i| i.project_name.clone())
                                    .flatten()
                                    .unwrap_or_else(|| "Mount".into())
                            },
                            "Mount a folder  ⇧⌘M",
                            move || store.open_mount_picker(),
                        ))
                        .child(view().flex_1())
                        .child(when(
                            move || !running.get() || store.draft.with(|s| s.trim().is_empty()),
                            move || model_tool(store, is_cmd, true),
                        ))
                        .child(view().flex_shrink_0().child(each(
                            move || {
                                vec![(running.get(), store.draft.with(|s| !s.trim().is_empty()))]
                            },
                            |r: &(bool, bool)| *r,
                            move |r, _| run_controls(r.get()),
                        ))),
                ),
        )
        .child(
            row()
                .pr(px(8.))
                .gap(px(4.))
                .child(approval_control(store, true))
                .child(small(move || {
                    if is_cmd()
                        || store
                            .with_focused(|i| {
                                i.snap
                                    .messages
                                    .last()
                                    .is_some_and(|m| m.role == Role::Command)
                            })
                            .unwrap_or(false)
                    {
                        "·   Local command"
                    } else {
                        ""
                    }
                }))
                .child(message::usage_footer(store)),
        )
}
