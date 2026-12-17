//! ⌘M Host Mount picker: candidate discovery, filtering, controls, and overlay view.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use nsh_core::element::input;
use nsh_core::prelude::*;
use nsh_ui_sdk::nsh_ui_agent::{AgentItem, OffPageDescriptor};
use nsh_ui_sdk::{
    ComboboxParts, ComboboxPartsConfig, DialogParts, DialogPartsConfig, RovingOrientation,
    use_combobox_parts, use_dialog_parts, use_part, use_revealed_scope_unit,
};

use super::{picker_input, picker_list, picker_panel};
use crate::agent_bridge::ids;
use crate::components::*;
use crate::state::Store;
use crate::tactile;

/// Registers Host Mount Picker (`MOUNT_PICKER_OPEN` + revealed `MOUNT_PICKER_QUERY` combobox).
pub(crate) fn register_mount_picker_controls(store: Store) {
    let _ = use_dialog_parts(
        DialogPartsConfig::new(
            ids::MOUNT_PICKER_OPEN,
            "Host Mount Picker",
            store.mount_picker_open,
            move |open| {
                if open {
                    store.open_mount_picker();
                } else {
                    store.close_mount_picker();
                }
            },
        )
        .section("Mounts")
        .off_page(vec![
            OffPageDescriptor::new("combobox")
                .id(ids::MOUNT_PICKER_QUERY)
                .label("Host Mount Picker Query")
                .section("Mounts")
                .actions(["setQuery", "setValue", "select", "clear"]),
        ]),
    );

    use_revealed_scope_unit(
        move || store.mount_picker_open.get(),
        move || {
            let _ = use_combobox_parts(
                ComboboxPartsConfig::new(
                    ids::MOUNT_PICKER_QUERY,
                    "Host Mount Picker Query",
                    Vec::new(),
                    || None,
                    move |raw| {
                        let query =
                            untracked(|| store.mount_picker_query.try_get()).unwrap_or_default();
                        let candidates = untracked(|| mount_candidates(store, &query));
                        let path = candidates
                            .into_iter()
                            .find(|c| c.path.display().to_string() == raw)
                            .map(|c| c.path)
                            .unwrap_or_else(|| {
                                let home = std::env::var_os("HOME").map(PathBuf::from);
                                expand_tilde(raw, home.as_deref())
                            });
                        store.add_mount_chip(path, false);
                        store.close_mount_picker();
                        Ok(())
                    },
                )
                .items_fn(move || {
                    let query =
                        untracked(|| store.mount_picker_query.try_get()).unwrap_or_default();
                    untracked(|| mount_candidates(store, &query))
                        .into_iter()
                        .map(|c| AgentItem::new(c.path.display().to_string(), c.label))
                        .collect()
                })
                .query_fn(move || {
                    untracked(|| store.mount_picker_query.try_get()).unwrap_or_default()
                })
                .on_query_change(move |q| {
                    store.mount_picker_query.set(q.to_string());
                    Ok(())
                })
                .open_fn(move || untracked(|| store.mount_picker_open.try_get()).unwrap_or(false))
                .on_open_change(move |open| {
                    if open {
                        store.open_mount_picker();
                    } else {
                        store.close_mount_picker();
                    }
                    Ok(())
                })
                .orientation(RovingOrientation::Vertical)
                .section("Mounts")
                .reveal_by(ids::MOUNT_PICKER_OPEN, true),
            );
        },
    );
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MountCandidate {
    pub path: PathBuf,
    pub label: String,
    pub source: String,
}

pub fn expand_tilde(raw: &str, home: Option<&Path>) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~"
        && let Some(h) = home
    {
        return h.to_path_buf();
    }
    if let Some(rest) = trimmed.strip_prefix("~/")
        && let Some(h) = home
    {
        return h.join(rest);
    }
    PathBuf::from(trimmed)
}

fn dir_label(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| path.display().to_string())
}

fn collect_local_dir_completions(raw_query: &str, home: Option<&Path>) -> Vec<MountCandidate> {
    let trimmed = raw_query.trim();
    let looks_like_path =
        trimmed.starts_with('/') || trimmed.starts_with('~') || trimmed.starts_with('.');
    let mut out = Vec::new();
    if looks_like_path {
        let expanded = expand_tilde(trimmed, home);
        if expanded.is_dir() {
            out.push(MountCandidate {
                path: expanded.clone(),
                label: dir_label(&expanded),
                source: "dir".into(),
            });
        }
        let (parent, prefix) = if expanded.is_dir() && trimmed.ends_with('/') {
            (expanded.as_path(), "")
        } else {
            let p = expanded.parent().unwrap_or_else(|| Path::new("/"));
            let pref = expanded.file_name().and_then(|s| s.to_str()).unwrap_or("");
            (p, pref)
        };
        if let Ok(entries) = std::fs::read_dir(parent) {
            let pref_lower = prefix.to_ascii_lowercase();
            let mut subdirs: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .filter(|p| {
                    let name = dir_label(p);
                    if !pref_lower.starts_with('.') && name.starts_with('.') {
                        return false;
                    }
                    pref_lower.is_empty() || name.to_ascii_lowercase().starts_with(&pref_lower)
                })
                .collect();
            subdirs.sort();
            for sub in subdirs.into_iter().take(16) {
                out.push(MountCandidate {
                    label: dir_label(&sub),
                    path: sub,
                    source: "local".into(),
                });
            }
        }
    } else if let Some(h) = home
        && let Ok(entries) = std::fs::read_dir(h)
    {
        let mut subdirs: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.is_dir() && !dir_label(p).starts_with('.'))
            .collect();
        subdirs.sort();
        for sub in subdirs.into_iter().take(16) {
            out.push(MountCandidate {
                label: dir_label(&sub),
                path: sub,
                source: "home".into(),
            });
        }
    }
    out
}

pub fn filter_mount_candidates(
    candidates: Vec<MountCandidate>,
    query: &str,
    home: Option<&Path>,
) -> Vec<MountCandidate> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return candidates.into_iter().take(14).collect();
    }
    let expanded = expand_tilde(trimmed, home)
        .to_string_lossy()
        .to_ascii_lowercase();
    let words: Vec<String> = trimmed.split_whitespace().map(str::to_lowercase).collect();
    candidates
        .into_iter()
        .filter(|c| {
            let path_l = c.path.to_string_lossy().to_ascii_lowercase();
            let hay = format!("{} {} {}", c.label.to_ascii_lowercase(), path_l, c.source);
            words.iter().all(|w| hay.contains(w)) || path_l.contains(&expanded)
        })
        .take(14)
        .collect()
}

pub fn mount_candidates(store: Store, query: &str) -> Vec<MountCandidate> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let local = collect_local_dir_completions(query, home.as_deref());
    mount_candidates_with_local(store, query, &local)
}

fn mount_candidates_with_local(
    store: Store,
    query: &str,
    local_dirs: &[MountCandidate],
) -> Vec<MountCandidate> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut all = Vec::new();
    let mut seen = HashSet::new();
    let mut push_unique = |cand: MountCandidate| {
        if seen.insert(cand.path.clone()) {
            all.push(cand);
        }
    };

    store.saved_grants.with(|grants| {
        for grant in grants.iter().filter(|g| !g.revoked) {
            push_unique(MountCandidate {
                label: grant.label.clone(),
                path: grant.canonical_path.clone(),
                source: format!(
                    "grant · {}",
                    if grant.is_read_write() { "rw" } else { "ro" }
                ),
            });
        }
    });
    store.recent_mount_grants.with(|recent| {
        for raw in recent {
            let p = PathBuf::from(raw);
            push_unique(MountCandidate {
                label: dir_label(&p),
                path: p,
                source: "recent".into(),
            });
        }
    });
    store.projects.with(|projects| {
        for proj in projects {
            push_unique(MountCandidate {
                label: proj.display_name(),
                path: proj.canonical_root_path.clone(),
                source: "project".into(),
            });
        }
    });
    for local in local_dirs {
        push_unique(local.clone());
    }

    filter_mount_candidates(all, query, home.as_deref())
}

pub fn render_mount_picker(store: Store) -> View {
    let dialog = use_part::<DialogParts>(ids::MOUNT_PICKER_OPEN);
    let combo = use_part::<ComboboxParts>(ids::MOUNT_PICKER_QUERY);
    let local_dirs: Signal<Vec<MountCandidate>> = signal(Vec::new());
    let scan_gen = std::rc::Rc::new(std::cell::Cell::new(0u64));
    let selected_idx = signal(0usize);
    {
        effect(move || {
            let query = store.mount_picker_query.get();
            selected_idx.set(0);
            let next_gen = scan_gen.get().wrapping_add(1);
            scan_gen.set(next_gen);
            let home = std::env::var_os("HOME").map(PathBuf::from);
            let (tx, rx) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                let found = collect_local_dir_completions(&query, home.as_deref());
                let _ = tx.send(found);
            });
            let scan_gen_done = scan_gen.clone();
            spawn(async move {
                if let Ok(found) = rx.await
                    && scan_gen_done.get() == next_gen
                {
                    let _ = local_dirs.try_set(found);
                }
            });
        });
    }
    let visible = move || {
        let query = store.mount_picker_query.get();
        local_dirs.with(|dirs| mount_candidates_with_local(store, &query, dirs))
    };
    let attach_candidate = move |cand: MountCandidate| {
        store.add_mount_chip(cand.path, false);
        store.close_mount_picker();
    };
    let attach_highlighted = move || {
        let list = visible();
        let idx = selected_idx.get_untracked();
        if let Some(cand) = list.get(idx.min(list.len().saturating_sub(1))).cloned() {
            attach_candidate(cand);
        }
    };

    let esc_btn = if let Some(d) = &dialog {
        d.bind_close(kbd("Esc").cursor_pointer(), "Close Mount Picker")
    } else {
        kbd("Esc")
            .cursor_pointer()
            .on_press(move || store.close_mount_picker())
    };

    let mut list_box = picker_list(
        move || visible().is_empty(),
        "No matching directories or saved grants",
    )
    .px(px(10.))
    .py(px(5.))
    .child(each(
        visible,
        |c: &MountCandidate| (c.path.clone(), c.source.clone()),
        {
            let combo = combo.clone();
            move |item, index| {
                let cand = item.get();
                let click_cand = cand.clone();
                let key = cand.path.display().to_string();
                let is_selected = move || {
                    let len = visible().len();
                    len > 0 && index.get() == selected_idx.get().min(len - 1)
                };
                let row_view = if let Some(cb) = &combo {
                    cb.bind_option(list_row_view(is_selected), key, cand.label.clone())
                } else {
                    list_row(is_selected, move || {
                        store.add_mount_chip(click_cand.path.clone(), false);
                        store.close_mount_picker();
                    })
                };
                row_view
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(body(cand.label).text_size(px(13.0)))
                    .child(path(cand.path.display().to_string()))
                    .child(view().flex_1())
                    .child(caption(cand.source))
            }
        },
    ));
    if let Some(cb) = &combo {
        list_box = cb.bind_list(list_box);
    }

    let mut panel = picker_panel()
        .child(
            row()
                .px(px(12.0))
                .py(px(8.0))
                .gap(px(8.0))
                .child(
                    text("Mount · RO")
                        .font_family(MONO)
                        .text_size(px(ts::CAPTION))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ink::accent),
                )
                .child(
                    view()
                        .flex_1()
                        .px(px(9.0))
                        .py(px(5.0))
                        .rounded(px(R_MD))
                        .border_1()
                        .border_color(ink::line)
                        .bg(ink::well)
                        .child({
                            let inp = input()
                                .placeholder(
                                    "Filter recent grants or type ~/path… (Enter attaches RO)",
                                )
                                .auto_focus(true)
                                .caret_color(ink::accent())
                                .value(move || store.mount_picker_query.get())
                                .on_submit(move |_: &str| attach_highlighted());
                            picker_input(
                                inp,
                                combo,
                                "Host Mount Picker Query",
                                store.mount_picker_query,
                                selected_idx,
                                move || visible().len(),
                                move || store.close_mount_picker(),
                            )
                        }),
                )
                .child(esc_btn),
        )
        .child(divider_h())
        .child(list_box);
    if let Some(d) = &dialog {
        (panel, _) = d.bind_content(panel);
    }
    tactile::reveal(panel, 0.0, -6.0, Some(0.97), tactile::PALETTE_MS, false)
}
