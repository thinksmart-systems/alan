use super::*;

/// Unified activity shelf + composer, docked at the bottom of the reading column.
pub(super) fn dock(store: Store) -> View {
    reading(column().gap(px(0.0)).pb(px(4.)).child(composer(store)))
}

pub(super) const SLASH_COMMANDS: &[(&str, &str, &str, &str)] = &[
    (
        "/model",
        "Switch model or provider routing",
        "Core",
        "mod+,",
    ),
    ("/posture", "Set approvals for new chats", "Core", "▾"),
    ("/stop", "Stop the active run", "Core", "Esc"),
    ("/discard", "Discard queued follow-up prompts", "Core", "✕"),
    (
        "/mount",
        "Mount a host folder (RO)",
        "Workspace",
        "shift+mod+M",
    ),
    ("/project", "Switch bound project", "Workspace", "mod+O"),
    ("/new", "Start a new chat", "Workspace", "mod+N"),
    (
        "/tape",
        "Show the tape and checkpoints",
        "Workspace",
        "mod+T",
    ),
    ("/diff", "Open Diff", "Workspace", "mod+D"),
    (
        "/attach",
        "Copy terminal attach command",
        "Workspace",
        "shift+mod+C",
    ),
    (
        "/quartermaster",
        "Open Quartermaster packages (/mnt/package)",
        "Apps",
        "/mnt/package",
    ),
    (
        "/memory",
        "Inspect persistent memory (/mnt/mem)",
        "Apps",
        "/mnt/mem",
    ),
    ("/resume", "Browse session history", "Apps", "hist"),
    ("/settings", "Open Settings tile", "Apps", "mod+,"),
];

fn composer_target_boot_key(store: Store) -> Option<String> {
    store.focus.get().or_else(|| {
        store.instances.with(|list| {
            list.iter()
                .find(|i| i.link == crate::state::Link::Live)
                .map(|i| i.key().to_string())
        })
    })
}

pub(crate) fn slash_popover_items(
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
    let chrome = crate::platform_chrome::PlatformChrome::current();
    let mut out: Vec<(String, String, String, String)> = SLASH_COMMANDS
        .iter()
        .filter(|(cmd, _, _, _)| cmd.starts_with(&lower))
        .map(|&(c, d, g, h)| (c.into(), d.into(), g.into(), chrome.format_hint(h)))
        .collect();
    if let Some(target_boot) = composer_target_boot_key(store) {
        store.quartermaster.with(|qm| {
            let pkgs = qm.packages_by_boot.get(&target_boot).or_else(|| {
                (qm.bound_boot.as_deref() == Some(target_boot.as_str())).then_some(&qm.packages)
            });
            if let Some(pkgs) = pkgs {
                for pkg in pkgs {
                    for manual in &pkg.manual_paths {
                        let slug = manual_skill_slug(&pkg.id, manual);
                        if slug.is_empty() {
                            continue;
                        }
                        let cmd = format!("/{slug}");
                        if cmd.to_ascii_lowercase().starts_with(&lower)
                            && !out.iter().any(|(existing, _, _, _)| existing == &cmd)
                        {
                            let mode_label = if pkg.binding_known() {
                                pkg.effective_binding_mode().label()
                            } else {
                                "Unknown"
                            };
                            let desc = format!("{} ({mode_label})", pkg.id);
                            out.push((cmd, desc, "Manual".into(), format!("${slug}")));
                        }
                    }
                }
            }
        });
    }
    out.truncate(12);
    out
}

fn manual_skill_slug<'a>(pkg_id: &'a str, manual_path: &'a str) -> &'a str {
    let clean = manual_path
        .trim()
        .trim_start_matches('/')
        .trim_end_matches('/');
    let file = clean.rsplit('/').next().unwrap_or(clean);
    let stem = file
        .strip_suffix(".md")
        .or_else(|| file.strip_suffix(".MD"))
        .unwrap_or(file);
    if stem.eq_ignore_ascii_case("skill") || stem.is_empty() {
        clean
            .rsplit_once('/')
            .map(|(dir, _)| dir.rsplit('/').next().unwrap_or(dir))
            .filter(|s| !s.is_empty())
            .unwrap_or(pkg_id)
    } else {
        stem
    }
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
        "/quartermaster" | "/q" => store.open_quartermaster(),
        "/memory" => store.open_memory(),
        "/resume" => store.browse_active(crate::desktop::HISTORY),
        "/settings" => store.open_settings(),
        "/new" => store.new_view(),
        "/tape" => store.stage_tab.set(StageTab::Tape),
        "/diff" => store.show_diff(),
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

pub(super) fn accept_slash_item(store: Store, cmd: &str, group: &str) {
    if !run_local_slash_command(store, cmd) {
        store.draft.set(if matches!(group, "Manual" | "Skill") {
            format!("${} ", cmd.trim_start_matches('/'))
        } else {
            format!("{cmd} ")
        });
    }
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

fn mention_rank(label: &str, q: &str) -> Option<usize> {
    let lower = label.to_ascii_lowercase();
    if !lower.contains(q) {
        return None;
    }
    let basename = lower
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default();
    Some(if q.is_empty() || lower == q {
        0
    } else if basename == q {
        1
    } else if basename.starts_with(q) || lower.starts_with(q) {
        2
    } else {
        3
    })
}

fn push_ranked_mention(
    out: &mut Vec<(usize, String, &'static str)>,
    q: &str,
    label: String,
    kind: &'static str,
) {
    if out.iter().any(|(_, existing, _)| existing == &label) {
        return;
    }
    if let Some(rank) = mention_rank(&label, q) {
        out.push((rank, label, kind));
    }
}

pub(super) fn project_mention_candidates(
    root: Option<&Path>,
    streams: &[WorkstreamDto],
    chips: &[MountChip],
    query: &str,
) -> Vec<(String, &'static str)> {
    let q = query.trim().to_ascii_lowercase();
    let mut out = Vec::new();
    for chip in chips {
        push_ranked_mention(&mut out, &q, chip.display_name(), chip.mode_label());
    }
    for s in streams {
        push_ranked_mention(&mut out, &q, s.name.clone(), "stream");
    }
    let visible = |entry: std::io::Result<std::fs::DirEntry>| {
        let entry = entry.ok()?;
        let name = entry.file_name().into_string().ok()?;
        let ty = entry.file_type().ok()?;
        if name.starts_with('.')
            || matches!(name.as_str(), "target" | "node_modules")
            || ty.is_symlink()
        {
            return None;
        }
        let (label, kind) = if ty.is_dir() {
            (format!("{name}/"), "dir")
        } else {
            (name, "file")
        };
        Some((entry, label, kind))
    };
    if let Some(dir) = root
        && let Ok(entries) = std::fs::read_dir(dir)
    {
        let mut paths = Vec::new();
        for (entry, label, kind) in entries.take(48).filter_map(visible) {
            if kind == "dir"
                && let Ok(children) = std::fs::read_dir(entry.path())
            {
                for (_, child, child_kind) in children.take(16).filter_map(visible) {
                    paths.push((format!("{label}{child}"), child_kind));
                }
            }
            paths.push((label, kind));
        }
        paths.sort();
        for (rel, kind) in paths {
            push_ranked_mention(&mut out, &q, rel, kind);
        }
    }
    out.sort_by_key(|(rank, _, _)| *rank);
    out.into_iter()
        .take(6)
        .map(|(_, label, kind)| (label, kind))
        .collect()
}

pub(super) fn namespace_mention_candidates(
    root: Option<&Path>,
    grants: &[String],
    streams: &[WorkstreamDto],
    chips: &[MountChip],
    query: &str,
) -> Vec<(String, &'static str)> {
    let q = query.trim().to_ascii_lowercase();
    let mut out = Vec::new();
    let mut work_prefix: Option<&str> = None;
    let kind = |m: &str| {
        if m.eq_ignore_ascii_case("rw") {
            "RW"
        } else {
            "RO"
        }
    };
    for grant in grants {
        let mut parts = grant.split(" · ");
        let ns = parts.next().unwrap_or_default().trim();
        let mode = parts.next().unwrap_or_default().trim();
        if ns.starts_with("/mnt/") {
            if ns == "/mnt/work" || work_prefix.is_none() {
                work_prefix = Some(ns);
            }
            push_ranked_mention(&mut out, &q, ns.to_string(), kind(mode));
        }
    }
    for chip in chips {
        let label = chip
            .namespace_path
            .clone()
            .filter(|ns| ns.starts_with("/mnt/"))
            .unwrap_or_else(|| chip.display_name());
        push_ranked_mention(&mut out, &q, label, chip.mode_label());
    }
    for (rel, kind) in project_mention_candidates(root, streams, &[], query) {
        let formatted = match (kind, work_prefix) {
            ("file" | "dir", Some(prefix)) if !rel.starts_with('/') => {
                format!("{}/{rel}", prefix.trim_end_matches('/'))
            }
            _ => rel,
        };
        push_ranked_mention(&mut out, &q, formatted, kind);
    }
    out.sort_by_key(|(rank, _, _)| *rank);
    out.into_iter()
        .take(6)
        .map(|(_, label, kind)| (label, kind))
        .collect()
}

pub(super) fn modal_or_substage_active(store: Store) -> bool {
    store.desktop_shortcuts_blocked()
        || store.settings_open.get_untracked()
        || store.stage_tab.get_untracked() != StageTab::Conversation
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

fn highlight_row(active: impl Fn() -> bool + 'static) -> View {
    popover_item_row().bg(move || {
        if active() {
            ink::accent_wash()
        } else {
            ink::clear()
        }
    })
}

pub(super) fn popover_card(child: impl IntoElement) -> View {
    card().p(px(4.0)).shadow(floating()).child(
        scroll()
            .max_h(px(220.0))
            .child(column().gap(px(2.0)).child(child)),
    )
}

fn bind_popover_nav_keys(
    store: Store,
    editing: Signal<bool>,
    selected: Signal<usize>,
    len: impl Fn() -> usize + Copy + 'static,
    accept: impl Fn(usize) -> bool + Copy + 'static,
) {
    effect(move || {
        if !editing.get() {
            return;
        }
        for key in ["ArrowUp", "ArrowDown", "Tab"] {
            on_key_with(
                key,
                KeyOptions {
                    when: When::Always,
                    over_focused: OverFocused::Always,
                    ..Default::default()
                },
                move |_| {
                    if modal_or_substage_active(store) {
                        return;
                    }
                    let count = len();
                    let current = selected.get_untracked().min(count.saturating_sub(1));
                    if key == "Tab" {
                        accept(current);
                    } else if let Some(next) =
                        crate::palette::move_highlight_index(current, count, key)
                    {
                        selected.set(next);
                    }
                },
            );
        }
    });
}

pub(crate) fn composer(store: Store) -> View {
    let draft_parts = use_part::<InputParts>(ids::COMPOSER_DRAFT);
    let input_ref = draft_parts
        .as_ref()
        .map_or_else(element_ref, InputParts::input_ref);
    let last_target_key = stored::<Option<String>>(None);
    effect(move || {
        let cur_key = store
            .with_focused(|i| i.key().to_string())
            .or_else(|| store.focused_project().map(|p| p.project_key));
        let changed = last_target_key.with(|prev| {
            if *prev != cur_key {
                *prev = cur_key;
                true
            } else {
                false
            }
        });
        if changed && !modal_or_substage_active(store) {
            input_ref.focus();
        }
    });

    let running = computed(move || {
        store
            .with_focused(|i| i.snap.activity == Activity::Running)
            .unwrap_or(false)
    });
    let is_cmd = move || store.draft.with(|s| s.trim_start().starts_with('!'));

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
            send::keyboard(store, true);
        },
    );

    // Escape cascade is unified globally through `AgentLayerStack` (`crate::handle_escape`).
    // Global `Tab` is deliberately NOT hijacked for mount RO/RW toggling; users click the explicit badge.
    let chips_row = chips::chips_strip(store, move || chips::live_scope_key(store), true);

    let slash_dismissed_for: Signal<Option<String>> = signal(None);
    let mention_dismissed_for: Signal<Option<String>> = signal(None);
    let slash_selected = signal(0usize);
    let selected = signal(0usize);
    let editing = signal(false);
    let requested_package_boots: std::cell::RefCell<std::collections::HashSet<String>> =
        std::cell::RefCell::new(std::collections::HashSet::new());
    effect(move || {
        let cur = store.draft.get();
        let target_boot = composer_target_boot_key(store);
        if cur.trim_start().starts_with('/') {
            if let Some(boot_key) = target_boot
                && store.is_live_boot_key(&boot_key)
            {
                let needs_fetch = store.quartermaster.with_untracked(|qm| {
                    !qm.packages_by_boot.contains_key(&boot_key)
                        && !qm.host_packages_in_flight.contains(&boot_key)
                        && !(qm.bound_boot.as_deref() == Some(boot_key.as_str())
                            && !qm.packages.is_empty())
                });
                if needs_fetch
                    && requested_package_boots
                        .borrow_mut()
                        .insert(boot_key.clone())
                {
                    store.fetch_quartermaster_packages_for_boot_cache(boot_key);
                }
            }
        } else {
            requested_package_boots.borrow_mut().clear();
        }
        if slash_selected.get_untracked() != 0 {
            spawn(async move {
                let _ = slash_selected.try_set(0);
            });
        }
        for dismissed in [slash_dismissed_for, mention_dismissed_for] {
            if dismissed.with_untracked(|d| d.as_deref().is_some_and(|prev| prev != cur)) {
                spawn(async move {
                    let _ = dismissed.try_set(None);
                });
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
    let accept_slash = move |index: usize| -> bool {
        let items = untracked(slash_hints);
        let Some((cmd, _, group, _)) = items.get(index.min(items.len().saturating_sub(1))) else {
            return false;
        };
        if !store.composer_in_view(None) {
            return true;
        }
        accept_slash_item(store, cmd, group);
        input_ref.focus();
        true
    };
    let slash_popover = when(slash_open, move || {
        bind_popover_nav_keys(
            store,
            editing,
            slash_selected,
            move || untracked(slash_hints).len(),
            accept_slash,
        );
        popover_card(each(
            slash_hints,
            |(cmd, _, group, _): &(String, String, String, String)| (cmd.clone(), group.clone()),
            move |item, index| {
                let (cmd, desc, group, hint) = item.get();
                let active = move || {
                    let len = slash_hints().len();
                    slash_selected.get().min(len.saturating_sub(1)) == index.get()
                };
                highlight_row(active)
                    .on_press(move || {
                        accept_slash(index.get_untracked());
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
        None::<(
            String,
            Option<PathBuf>,
            Vec<String>,
            Vec<String>,
            Vec<(PathBuf, Option<String>, bool)>,
        )>,
    ));
    {
        effect(move || {
            let draft = store.draft.get();
            let dismissed = mention_dismissed_for.with(|d| d.as_deref() == Some(draft.as_str()));
            let Some(query) = (!dismissed)
                .then(|| active_at_mention(&draft).map(str::to_string))
                .flatten()
            else {
                mention_scan_gen.set(mention_scan_gen.get().wrapping_add(1));
                *last_mention_key.borrow_mut() = None;
                if !at_mentions_cache.with_untracked(Vec::is_empty) {
                    spawn(async move {
                        let _ = at_mentions_cache.try_set(Vec::new());
                    });
                }
                return;
            };
            let root = store
                .with_focused(|i| i.project_dir.clone())
                .flatten()
                .or_else(|| store.focused_project().map(|p| p.canonical_root_path));
            let grants = store
                .with_focused(|i| i.snap.grants.clone())
                .unwrap_or_default();
            let streams = store
                .focused_project()
                .map(|p| p.streams)
                .unwrap_or_default();
            let chips = store.mount_chips.get();
            let scan_key = (
                query.clone(),
                root.clone(),
                grants.clone(),
                streams.iter().map(|s| s.name.clone()).collect::<Vec<_>>(),
                chips
                    .iter()
                    .map(|c| (c.path.clone(), c.namespace_path.clone(), c.read_write))
                    .collect::<Vec<_>>(),
            );
            if last_mention_key.borrow().as_ref() == Some(&scan_key) {
                return;
            }
            *last_mention_key.borrow_mut() = Some(scan_key);
            let next_gen = mention_scan_gen.get().wrapping_add(1);
            mention_scan_gen.set(next_gen);
            let (tx, rx) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                let found = namespace_mention_candidates(
                    root.as_deref(),
                    &grants,
                    &streams,
                    &chips,
                    &query,
                );
                let _ = tx.send(found);
            });
            let scan_gen_done = mention_scan_gen.clone();
            spawn(async move {
                if scan_gen_done.get() == next_gen {
                    let _ = selected.try_set(0);
                    let _ = at_mentions_cache.try_set(Vec::new());
                }
                if let Ok(found) = rx.await
                    && scan_gen_done.get() == next_gen
                {
                    let _ = at_mentions_cache.try_set(found);
                }
            });
        });
    }
    let accept_mention = move |index: usize| -> bool {
        let Some((label, _)) = at_mentions_cache
            .with_untracked(|items| items.get(index.min(items.len().saturating_sub(1))).cloned())
        else {
            return false;
        };
        if !store.composer_in_view(None) {
            return true;
        }
        store
            .draft
            .update(|d| *d = replace_active_at_mention(d, &label));
        input_ref.focus();
        true
    };
    let mention_open = move || !at_mentions_cache.with(Vec::is_empty);
    let mention_popover = when(mention_open, move || {
        bind_popover_nav_keys(
            store,
            editing,
            selected,
            move || at_mentions_cache.with_untracked(Vec::len),
            accept_mention,
        );
        popover_card(each(
            move || at_mentions_cache.get(),
            Clone::clone,
            move |item, index| {
                let (rel, kind) = item.get();
                let source = match kind {
                    "dir" => "Folder",
                    "file" => "File",
                    "stream" => "Workstream",
                    "RO" => "Mount · Read only",
                    _ => "Mount · Read/write",
                };
                let active = move || selected.get() == index.get();
                highlight_row(active)
                    .on_press(move || {
                        accept_mention(index.get_untracked());
                    })
                    .child(mono(rel).truncate().flex_1())
                    .child(caption(source))
                    .child(
                        view()
                            .w(px(36.))
                            .child(when(move || active() && editing.get(), move || kbd("Tab"))),
                    )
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

    effect(move || {
        if !editing.get() {
            return;
        }
        for key in ["ArrowUp", "ArrowDown"] {
            on_key_with(
                key,
                KeyOptions {
                    when: When::Always,
                    over_focused: OverFocused::Always,
                    ..Default::default()
                },
                move |_| {
                    if modal_or_substage_active(store)
                        || untracked(slash_open)
                        || untracked(mention_open)
                    {
                        return;
                    }
                    let scope = chips::live_scope_key_untracked(store);
                    let cur = store.draft.get_untracked();
                    let next = if key == "ArrowUp" {
                        store.prompt_history.with(|h| h.step_up(&scope, &cur))
                    } else if store.prompt_history.with(|h| h.is_browsing(&scope)) {
                        store.prompt_history.with(|h| h.step_down(&scope))
                    } else {
                        None
                    };
                    if let Some(val) = next {
                        store.draft.set(val);
                    }
                },
            );
        }
    });

    let frame = element_ref();
    let draft_input = {
        let inp = crate::desktop::point::inline::editor(store, None, input())
            .on_focus(move || editing.set(true))
            .on_blur(move || editing.set(false))
            .auto_focus(true)
            .multiline(true)
            .submit_behavior(SubmitBehavior::Submit)
            .h(move || {
                store
                    .draft
                    .with(|text| store.desktop.composer_height(text, None))
            })
            .font_family(move || draft_font(&store.draft.get()))
            .text_size(px(ts::READING))
            .placeholder(move || {
                if running.get() {
                    "Message Alan…"
                } else {
                    "Ask Alan, or type / for actions…"
                }
            })
            .caret_color(ink::accent())
            .value(move || store.draft.get())
            .on_submit(move |_: &str| {
                if modal_or_substage_active(store) {
                    return;
                }
                if !at_mentions_cache.with_untracked(Vec::is_empty)
                    && accept_mention(selected.get_untracked())
                {
                    return;
                }
                if !untracked(slash_hints).is_empty()
                    && accept_slash(slash_selected.get_untracked())
                {
                    return;
                }
                send::keyboard(store, false);
            });
        if let Some(p) = &draft_parts {
            p.bind_text_input(inp)
        } else {
            inp.element_ref(&input_ref).on_change(move |v: &str| {
                store.mark_composer_typing();
                let scope = chips::live_scope_key_untracked(store);
                let prev = store.draft.get_untracked();
                store
                    .draft
                    .set(chips::apply_draft_input(store, &scope, &prev, v));
            })
        }
    };

    column()
        .gap(px(4.))
        .child(slash_popover)
        .child(mention_popover)
        .child(
            column().gap(px(0.)).child(shelf::render(store)).child(
                chips::style_composer_frame(composer_frame(), is_cmd)
                    .element_ref(&frame)
                    .on_file_drop(move |ev: &FileDropEvent| {
                        chips::handle_dropped_files(store, &ev.uris);
                    })
                    .child(chips_row)
                    .child(
                        composer_text().child(
                            row()
                                .items_start()
                                .gap(px(6.))
                                .child(chips::shell_mode_badge(is_cmd))
                                .child(view().flex_1().min_w(px(0.)).child(draft_input)),
                        ),
                    )
                    .child(
                        composer_tools()
                            .gap(px(3.))
                            .child(
                                row()
                                    .w(px(28.))
                                    .h(px(28.))
                                    .justify_center()
                                    .rounded(px(R_SM))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(ink::hover()))
                                    .accessible(true)
                                    .role(AccessibilityRole::Button)
                                    .label("Mount a folder")
                                    .tooltip(crate::desktop::hint(format!(
                                        "Mount a folder  {}",
                                        crate::platform_chrome::PlatformChrome::current()
                                            .shift_mod_key("M")
                                    )))
                                    .on_press(move || store.open_mount_picker())
                                    .child(symbol(
                                        include_str!("../../assets/iconmcp/plus.path"),
                                        ink::text,
                                    )),
                            )
                            .child(approval_control(store, true))
                            .child(message::usage_footer(store))
                            .child(send::controls(store, move || running.get(), is_cmd, frame)),
                    ),
            ),
        )
}

#[cfg(test)]
mod composer_foundation_tests {
    use super::*;

    #[test]
    fn slash_acceptance_expands_skills_and_runs_builtin_commands() {
        let (mut harness, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            let host = crate::agent_bridge::tests::mock_live_instance(
                "boot-composer",
                "/agent/1",
                "/agent/1",
            );
            store.instances.set(vec![host]);
            store.select_instance("boot-composer");
            store.quartermaster.update(|qm| {
                qm.bound_boot = Some("boot-composer".into());
                qm.packages
                    .push(crate::quartermaster::InstalledPackageView {
                        id: "omni-suite".into(),
                        manual_paths: vec![
                            "guide/SKILL.md".into(),
                            "quick-ref/SKILL.md".into(),
                            "deploy.md".into(),
                        ],
                        ..Default::default()
                    });
                qm.packages
                    .push(crate::quartermaster::InstalledPackageView {
                        id: "solo-pkg".into(),
                        manual_paths: vec!["SKILL.md".into()],
                        ..Default::default()
                    });
            });
            for (query, expected_cmd, expected_draft) in [
                ("/gui", "/guide", "$guide "),
                ("/qui", "/quick-ref", "$quick-ref "),
                ("/dep", "/deploy", "$deploy "),
                ("/solo", "/solo-pkg", "$solo-pkg "),
            ] {
                let hits = slash_popover_items(store, query);
                assert_eq!(hits.len(), 1, "query {query}: {hits:?}");
                assert_eq!(hits[0].0, expected_cmd);
                assert_eq!(hits[0].2, "Manual");
                accept_slash_item(store, &hits[0].0, &hits[0].2);
                assert_eq!(store.draft.get_untracked(), expected_draft);
            }

            store.draft.set("/my-skill".into());
            accept_slash_item(store, "/my-skill", "Skill");
            assert_eq!(store.draft.get_untracked(), "$my-skill ");
            store.draft.set("/posture".into());
            accept_slash_item(store, "/posture", "Core");
            assert_eq!(store.draft.get_untracked(), "/posture ");
        });
    }

    #[test]
    fn mention_candidates_prefer_mnt_namespace_paths() {
        let root = std::env::temp_dir().join(format!("alan9_ns_mention_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/main.rs"), b"fn main() {}").unwrap();
        let grants = vec!["/mnt/work · rw".into(), "/mnt/docs · ro".into()];
        let chips = vec![
            MountChip::new(PathBuf::from("/tmp/notes"), false)
                .with_grant("g1".into(), "/mnt/notes".into()),
        ];
        let res = namespace_mention_candidates(Some(&root), &grants, &[], &chips, "main.rs");
        assert_eq!(res[0], ("/mnt/work/src/main.rs".into(), "file"));
        assert_eq!(
            namespace_mention_candidates(Some(&root), &grants, &[], &chips, "notes")[0],
            ("/mnt/notes".into(), "RO")
        );
        assert_eq!(
            replace_active_at_mention("inspect @mai", &res[0].0),
            "inspect @/mnt/work/src/main.rs "
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
