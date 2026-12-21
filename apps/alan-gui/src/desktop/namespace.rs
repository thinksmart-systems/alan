//! Read-only aP browser. Resume is a separate, explicit foreground host launch.
use super::{Target, instance};
use crate::client::Session;
use crate::components::*;
use crate::host_runner::{ManagedHost, Posture};
use crate::model::{FsEntry, FsPreview};
use crate::state::{DrawerTab, Link, StageTab, Store, preview};
use crate::worker::Intent;
use alan_agent_protocol::HistoryCoverage;
use nsh_core::{element::input, prelude::*};
use serde::Deserialize;
use std::{path::Path, time::Duration};

pub(crate) const HISTORY: &str = "/agent/history/catalog";

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
pub struct Catalog {
    #[serde(default)]
    coverage: HistoryCoverage,
    current_rollout_id: Option<String>,
    active_project_fingerprint: Option<String>,
    entries: Vec<Entry>,
}
#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
struct Entry {
    live: Option<bool>,
    rollout_id: String,
    goal_snippet: String,
    project_label: Option<String>,
    updated_at: String,
    last_status: String,
    turn_count: usize,
    project_fingerprint: Option<String>,
    has_unknown_effects: bool,
    has_pending_checkpoint: bool,
    corrupt_lines: usize,
}
impl Entry {
    fn label(&self) -> Option<&str> {
        self.project_label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
    }

    fn summary(&self) -> String {
        let date = self
            .updated_at
            .strip_suffix("+00:00")
            .or_else(|| self.updated_at.strip_suffix('Z'))
            .and_then(|s| s.get(..16))
            .map(|s| format!("{} UTC", s.replace('T', " ")))
            .unwrap_or_else(|| self.updated_at.clone());
        let unit = if self.turn_count == 1 {
            "turn"
        } else {
            "turns"
        };
        let owner = match self.live {
            Some(true) => "Live elsewhere · ",
            None => "Owner unknown · ",
            Some(false) => "",
        };
        let project = self
            .label()
            .map(|s| format!("{} · ", preview(s, 36)))
            .unwrap_or_default();
        format!(
            "{owner}{project}{date}    {} {unit}    {}",
            self.turn_count, self.last_status
        )
    }
    fn matches(&self, q: &str) -> bool {
        let haystack = format!(
            "{} {} {} {} {}",
            self.label().unwrap_or_default(),
            self.goal_snippet,
            self.updated_at,
            self.rollout_id,
            self.last_status
        )
        .to_lowercase();
        q.to_lowercase()
            .split_whitespace()
            .all(|word| haystack.contains(word))
    }
}
impl Catalog {
    fn title(&self) -> &'static str {
        match self.coverage {
            HistoryCoverage::Complete => "Session history",
            HistoryCoverage::Partial => "Session history · Partial results",
            HistoryCoverage::Unavailable => "Session history unavailable",
            HistoryCoverage::Disabled => "Session history disabled",
            HistoryCoverage::Unknown => "Session history · Coverage unknown",
        }
    }

    fn resumable(&self, id: &str) -> bool {
        !matches!(
            self.coverage,
            HistoryCoverage::Unavailable | HistoryCoverage::Disabled
        ) && self.current_rollout_id.as_deref() != Some(id)
            && self
                .active_project_fingerprint
                .as_deref()
                .is_some_and(|fp| fp.starts_with("bound-"))
            && self.entries.iter().any(|e| {
                e.live == Some(false)
                    && e.rollout_id == id
                    && e.project_fingerprint == self.active_project_fingerprint
            })
    }
}
#[derive(Debug, Clone, Default, PartialEq)]
pub enum PageContent {
    #[default]
    Loading,
    Error(String),
    Directory(Vec<FsEntry>),
    File(FsPreview),
    History(Catalog),
}
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Page {
    pub path: String,
    seq: u64,
    source: Option<(u64, Target)>,
    lines: Option<(usize, usize)>,
    content: PageContent,
}

pub(crate) async fn read_page(s: &Session, path: &str) -> PageContent {
    async fn read(s: &Session, path: &str) -> anyhow::Result<PageContent> {
        if path == HISTORY {
            let bytes = s
                .shell
                .read_range_bounded(path, 0, None, 2 * 1024 * 1024, Duration::from_secs(4))
                .await
                .map_err(|e| anyhow::anyhow!("History unavailable: {e:?}"))?;
            return Ok(PageContent::History(serde_json::from_slice(&bytes)?));
        }
        if path == "/"
            || s.shell
                .stat(path)
                .await
                .is_ok_and(|stat| stat.qid.kind == alan_ap::FileKind::Dir)
        {
            return Ok(PageContent::Directory(s.list_dir(path).await?));
        }
        Ok(PageContent::File(s.read_preview(path).await?))
    }
    read(s, path)
        .await
        .unwrap_or_else(|e| PageContent::Error(e.to_string()))
}

impl Store {
    /// Reveal only an already displayed page. Never browse a path supplied by
    /// the caller, switch the selected Process, or dismiss an overlay.
    pub(crate) fn reveal_namespace_page(&self, boot: &str, tile: u64, path: &str) -> bool {
        if self.focus.get_untracked().as_deref() != Some(boot)
            || !instance(*self, boot).is_some_and(|i| i.link == Link::Live)
            || !self.desktop.board.with_untracked(|board| {
                !board.overview
                    && board.tile(tile).is_some_and(|t| {
                        !t.hidden && matches!(&t.target, Target::Namespace(key) if key == boot)
                    })
            })
            || !self.desktop.pages.with_untracked(|pages| {
                pages.get(boot).is_some_and(|page| {
                    page.path == path
                        && matches!(
                            page.content,
                            PageContent::Directory(_)
                                | PageContent::File(_)
                                | PageContent::History(_)
                        )
                })
            })
        {
            return false;
        }
        self.desktop.board.update(|board| board.select(tile));
        self.desktop.reveal.update(|n| *n += 1);
        true
    }

    pub(crate) fn browse(&self, key: String, path: String) {
        self.browse_from(self.desktop.board.with_untracked(|b| b.active), key, path);
    }

    pub(super) fn browse_from(&self, from: Option<u64>, key: String, path: String) {
        if !instance(*self, &key).is_some_and(|i| i.link == Link::Live) {
            self.toast
                .set(Some(("Connect to a running instance first".into(), false)));
            return;
        }
        let source = self.desktop.board.with_untracked(|b| {
            let t = b.tile(from?)?;
            Some((t.id, t.target.clone()))
        });
        let mut seq = 0;
        self.desktop.pages.update(|pages| {
            let p = pages.entry(key.clone()).or_default();
            // Navigation inside a visible Namespace keeps its originating chat.
            if !matches!(&source, Some((_, Target::Namespace(k))) if k == &key) {
                p.source = source.filter(|(_, t)| matches!(t, Target::Agent(k, _) if k == &key));
            }
            p.lines = None;
            p.seq += 1;
            seq = p.seq;
            p.path = path.clone();
            p.content = PageContent::Loading;
        });
        self.open_tile(Target::Namespace(key.clone()), false);
        self.send(Intent::Namespace { key, path, seq });
    }
    pub(crate) fn browse_active(&self, path: &str) {
        self.desktop.menu.set(None);
        if let Some(key) = self.focus.get_untracked() {
            self.browse(key, path.into());
        } else {
            self.toast.set(Some((
                "Start a project or attach a terminal to browse its Namespace".into(),
                false,
            )));
        }
    }
    pub(crate) fn apply_page(&self, key: String, seq: u64, page: PageContent) {
        self.desktop.pages.update(|pages| {
            if let Some(p) = pages.get_mut(&key)
                && seq == p.seq
            {
                p.content = page;
            }
        });
    }
    pub(crate) fn independent(&self, resume: Option<(String, String)>) {
        let store = *self;
        store.desktop.menu.set(None);
        let Some(dir) = store
            .focused()
            .and_then(|i| i.project_dir)
            .or_else(|| store.focused_project().map(|p| p.canonical_root_path))
        else {
            if resume.is_none() {
                self.pick_project_for(crate::state::ProjectAction::NewInstance);
            } else {
                self.toast
                    .set(Some(("Open this project in Alan first".into(), false)));
            }
            return;
        };
        if let Some((key, id)) = &resume
            && !store.can_resume(key, &dir, id)
        {
            store.toast.set(Some((
                "History scope changed. Refresh the catalog.".into(),
                false,
            )));
            return;
        }
        store.launch_independent_in(dir, resume.map(|(_, id)| id));
    }

    pub(crate) fn launch_independent_in(&self, dir: std::path::PathBuf, resume: Option<String>) {
        let store = *self;
        if store.quitting.get_untracked() || store.is_starting_project(&dir) {
            return;
        }
        store.waking_projects.update(|set| {
            set.insert(dir.clone());
        });
        store
            .toast
            .set(Some(("Starting independent instance…".into(), true)));
        Owner::detached().run(move || {
            drop(spawn(async move {
                let path = dir.clone();
                let result = blocking(move || {
                    ManagedHost::independent(&path, Posture::Governed, resume.as_deref())
                })
                .await;
                store.waking_projects.update(|set| {
                    set.remove(&dir);
                });
                match result {
                    Ok(Ok(host)) => store.attach_managed_with_options(host, false, false, true),
                    Ok(Err(e)) => store.toast.set(Some((e.to_string(), false))),
                    Err(_) => store.toast.set(Some(("Host launch failed".into(), false))),
                }
                store.finish_shutdown();
            }))
        });
    }
    fn can_resume(&self, key: &str, dir: &Path, id: &str) -> bool {
        let live = self.focused().is_some_and(|i| {
            i.key() == key && i.link == Link::Live && i.project_dir.as_deref() == Some(dir)
        });
        live && self.desktop.pages.with(|pages| {
            let Some(Page {
                content: PageContent::History(catalog),
                ..
            }) = pages.get(key)
            else {
                return false;
            };
            catalog.resumable(id)
        })
    }
}

fn inspect_agent(store: Store, key: String, path: String) -> View {
    let dest = Target::Agent(key.clone(), path.clone());
    let enter = move |tab: StageTab, context: bool| {
        if store.live_agent(&key, &path).is_none() {
            store
                .toast
                .set(Some(("Agent no longer available".into(), false)));
            return;
        }
        let mut id = 0;
        store
            .desktop
            .board
            .update(|b| id = b.open(Target::Agent(key.clone(), path.clone()), false));
        store.activate_tab(id, tab);
        if context {
            store.open_drawer(DrawerTab::Mnt);
        }
    };
    let tape = enter.clone();
    let info = enter.clone();
    let heading = dest.clone();
    column()
        .gap(px(0.))
        .px(px(24.))
        .py(px(18.))
        .child(
            row()
                .child(
                    column()
                        .flex_1()
                        .min_w(px(0.))
                        .gap(px(3.))
                        .child(display(move || super::surface::topic(store, &heading)).truncate())
                        .child(small(move || match &dest {
                            Target::Agent(k, p) => instance(store, k)
                                .map(|i| format!("{} · {}", i.label(), i.agent_status(p)))
                                .unwrap_or_default(),
                            _ => String::new(),
                        })),
                )
                .child(button("Open Agent chat  ↗", Tone::Primary, move || {
                    enter(StageTab::Conversation, false)
                })),
        )
        .child(view().h(px(18.)))
        .child(divider_h())
        .child(
            row()
                .cursor_pointer()
                .py(px(12.))
                .hover(|s| s.bg(ink::hover()))
                .on_press(move || tape(StageTab::Tape, false))
                .child(body("Tape").font_weight(FontWeight::SEMIBOLD))
                .child(small("View events in this Agent"))
                .child(view().flex_1())
                .child(body("↗").text_color(ink::accent)),
        )
        .child(divider_h())
        .child(
            row()
                .cursor_pointer()
                .py(px(12.))
                .hover(|s| s.bg(ink::hover()))
                .on_press(move || info(StageTab::Conversation, true))
                .child(body("Context").font_weight(FontWeight::SEMIBOLD))
                .child(small("Project access and process identity"))
                .child(view().flex_1())
                .child(body("›").text_color(ink::accent)),
        )
        .child(divider_h())
}

impl Page {
    pub(super) fn is_file(&self) -> bool {
        matches!(self.content, PageContent::File(_))
    }
    pub(super) fn selected_lines(&self) -> Option<String> {
        let (a, b) = self.lines?;
        Some(if a == b {
            format!("L{a}")
        } else {
            format!("L{}–{}", a.min(b), a.max(b))
        })
    }
    fn reference(&self) -> String {
        let mut text = format!("@{}", self.path);
        if let Some((a, b)) = self.lines {
            text.push_str(&format!(":{}", a.min(b)));
            if a != b {
                text.push_str(&format!("-{}", a.max(b)));
            }
        }
        text
    }
}

impl Store {
    pub(super) fn ask_alan(&self) {
        if self.desktop_shortcuts_blocked() {
            return;
        }
        let Some(Target::Namespace(key)) = self.active_target() else {
            return;
        };
        let Some((source, reference)) = self.desktop.pages.with_untracked(|pages| {
            let page = pages.get(&key)?;
            page.is_file()
                .then(|| (page.source.clone(), page.reference()))
        }) else {
            return;
        };
        if !instance(*self, &key).is_some_and(|i| i.link == Link::Live) {
            self.toast
                .set(Some(("Reconnect before adding a reference".into(), false)));
            return;
        }
        let Some((id, target)) = source.filter(|(id, t)| {
            self.desktop
                .board
                .with_untracked(|b| b.tile(*id).is_some_and(|z| &z.target == t))
        }) else {
            self.new_view();
            if let Some(id) = self.desktop.board.with_untracked(|b| b.active) {
                self.desktop.blank_text.update(|m| {
                    m.insert(id, format!("{reference} "));
                });
            }
            return;
        };
        let current = self.desktop.owner.get_untracked() == target;
        let mut draft = if current {
            self.draft.get_untracked()
        } else {
            self.desktop
                .drafts
                .with_untracked(|m| m.get(&target).map(|d| d.text.clone()).unwrap_or_default())
        };
        if draft.trim_start().starts_with(['!', '/']) {
            self.toast.set(Some((
                "Finish the command before adding a file reference".into(),
                false,
            )));
            return;
        }
        if !draft.is_empty() && !draft.ends_with(char::is_whitespace) {
            draft.push(' ');
        }
        draft.push_str(&reference);
        draft.push(' ');
        if current {
            self.draft.set(draft)
        } else {
            self.desktop
                .drafts
                .update(|m| m.entry(target).or_default().text = draft);
        }
        self.activate_tab(id, StageTab::Conversation);
    }
}

fn file_preview(store: Store, key: String, seq: u64, f: FsPreview) -> View {
    let k = key.clone();
    let lines = move || {
        store
            .desktop
            .pages
            .with(|m| m.get(&key).and_then(|p| p.lines))
    };
    let mut body = column().py(px(10.)).gap(px(0.));
    let select = move |n: usize, extend: bool| {
        store.desktop.pages.update(|m| {
            if let Some(p) = m.get_mut(&k)
                && p.seq == seq
            {
                p.lines = match p.lines {
                    Some((a, _)) if extend => Some((a, n)),
                    Some((a, b)) if a == n && a == b => None,
                    _ => Some((n, n)),
                };
            }
        });
        if store.active_target() != Some(Target::Namespace(k.clone())) {
            store.open_tile(Target::Namespace(k.clone()), false);
        }
    };
    for (i, line) in f.content.lines().enumerate() {
        let n = i + 1;
        let click = select.clone();
        let read = lines.clone();
        let selected = move || read().is_some_and(|(a, b)| (a.min(b)..=a.max(b)).contains(&n));
        let number_selected = selected.clone();
        body = body.child(
            row()
                .items_start()
                .pr(px(12.))
                .bg(move || {
                    if selected() {
                        ink::accent_wash()
                    } else {
                        ink::clear()
                    }
                })
                .child(
                    view()
                        .w(px(46.))
                        .h(px(21.))
                        .flex_shrink_0()
                        .cursor_pointer()
                        .hover(|s| s.bg(ink::select()))
                        .on_press(move |event: &nsh_core::element::PressEvent| {
                            click(n, event.modifiers.shift)
                        })
                        .child(
                            mono_small(format!("{n:>5}"))
                                .line_height(px(21.))
                                .text_color(move || {
                                    if number_selected() {
                                        ink::accent()
                                    } else {
                                        ink::muted()
                                    }
                                }),
                        ),
                )
                .child(
                    view().flex_1().min_w(px(0.)).child(
                        mono(line.to_owned())
                            .text_size(px(ts::CODE))
                            .line_height(px(21.))
                            .selectable(true),
                    ),
                ),
        );
    }
    column()
        .flex_1()
        .min_h(px(0.))
        .child(scroll().flex_1().child(body))
        .child(divider_h())
        .child(
            row()
                .h(px(29.))
                .px(px(12.))
                .child(caption(move || match lines() {
                    Some((a, b)) if a == b => format!("Line {a}   ·   Read only"),
                    Some((a, b)) => format!("{} lines selected   ·   Read only", a.abs_diff(b) + 1),
                    None if f.truncated => "Preview limited to 16 KiB".into(),
                    None => "Select line numbers   ·   Shift-click for a range".into(),
                })),
        )
}

pub(super) fn render(store: Store, id: u64, key: String) -> View {
    let k = key.clone();
    let page = move || {
        store
            .desktop
            .pages
            .with(|pages| pages.get(&k).cloned().unwrap_or_default())
    };
    column().flex_1().min_h(px(0.)).child(each(
        move || vec![page()],
        |p: &Page| (p.seq, matches!(p.content, PageContent::Loading)),
        move |p, _| {
            let key = key.clone();
            let p = p.get();
            let up = Path::new(&p.path)
                .parent()
                .unwrap_or(Path::new("/"))
                .display()
                .to_string();
            let path = p.path.clone();
            let refresh = key.clone();
            let back = key.clone();
            let bar = row()
                .h(px(39.))
                .bg(ink::window)
                .px(px(10.))
                .child(button("↑", Tone::Quiet, move || {
                    store.browse_from(Some(id), back.clone(), up.clone())
                }))
                .child(
                    view().flex_1().child(
                        mono(p.path.clone())
                            .text_size(px(ts::PATH))
                            .text_color(ink::accent)
                            .truncate(),
                    ),
                )
                .child(button("Refresh", Tone::Quiet, move || {
                    store.browse_from(Some(id), refresh.clone(), path.clone())
                }));
            let main = match p.content {
                PageContent::Loading => column().p(px(18.)).child(small("Reading…")),
                PageContent::Error(e) => column().p(px(18.)).child(body(e).text_color(ink::danger)),
                PageContent::File(f) => file_preview(store, key, p.seq, f),
                PageContent::Directory(entries) => {
                    let mut list = column().gap(px(0.));
                    if let Some(agent) = store.live_agent(&key, &p.path) {
                        let k = key.clone();
                        list = list
                            .child(inspect_agent(store, key.clone(), agent))
                            .child(row().px(px(18.)).child(button(
                                "← Namespace root",
                                Tone::Quiet,
                                move || store.browse_from(Some(id), k.clone(), "/".into()),
                            )))
                            .child(
                                view()
                                    .px(px(24.))
                                    .py(px(12.))
                                    .child(group_label("Agent files")),
                            );
                    }
                    if entries.is_empty() {
                        list = list.p(px(18.)).child(small("Empty directory"));
                    }
                    for e in entries {
                        let k = key.clone();
                        list = list.child(
                            row()
                                .px(px(18.))
                                .h(px(32.))
                                .cursor_pointer()
                                .hover(|s| s.bg(ink::accent_wash()))
                                .child(
                                    mono(format!("{}{}", e.name, if e.is_dir { "/" } else { "" }))
                                        .text_size(px(ts::BODY))
                                        .text_color(if e.is_dir {
                                            ink::accent()
                                        } else {
                                            ink::text()
                                        }),
                                )
                                .on_press(move || {
                                    store.browse_from(Some(id), k.clone(), e.path.clone())
                                }),
                        );
                    }
                    column()
                        .flex_1()
                        .min_h(px(0.))
                        .child(scroll().flex_1().child(list))
                }
                PageContent::History(c) => history(store, key, c),
            };
            column()
                .flex_1()
                .min_h(px(0.))
                .child(bar)
                .child(divider_h())
                .child(main)
        },
    ))
}

/// Only attached, freshly observed project Roots can claim a history row.
/// Never infer the owner from a path or a reused Process number.
fn owner(store: Store, key: &str, id: &str) -> Option<(String, String)> {
    if id.trim().is_empty() {
        return None;
    }
    store.instances.with(|list| {
        let valid = |i: &crate::state::Instance| {
            i.link == Link::Live
                && i.snap_current()
                && crate::activity::fresh(i.snap.observed)
                && i.snap.project_root.as_ref().is_some_and(|p| {
                    p.boot_id == i.key() && i.snap.root_agent == format!("/agent/{}", p.root_pid)
                })
        };
        let origin = list
            .iter()
            .find(|i| i.key() == key && valid(i))?
            .snap
            .project_root
            .as_ref()?;
        let mut owners = list.iter().filter(|i| {
            valid(i)
                && i.snap.project_root.as_ref().is_some_and(|p| {
                    p.project_key == origin.project_key && p.root_rollout_id.as_deref() == Some(id)
                })
                && i.snap
                    .processes
                    .iter()
                    .any(|p| p.agent_path == i.snap.root_agent && p.status == "running")
        });
        let i = owners.next()?;
        if owners.next().is_some() {
            return None;
        }
        Some((i.key().into(), i.snap.root_agent.clone()))
    })
}

fn history(store: Store, key: String, catalog: Catalog) -> View {
    let query = signal(String::new());
    let selected = signal(None::<String>);
    let heading = catalog.title();
    let entries = signal(catalog.entries);
    let current = catalog.current_rollout_id;
    let visible = move || {
        let q = query.get();
        entries.with(|l| {
            l.iter()
                .filter(|e| {
                    e.last_status != "empty"
                        && e.matches(&q)
                        && Some(&e.rollout_id) != current.as_ref()
                })
                .cloned()
                .collect::<Vec<_>>()
        })
    };
    let empty = visible.clone();
    column()
        .flex_1()
        .min_h(px(0.))
        .child(
            column()
                .p(px(16.))
                .gap(px(12.))
                .child(title(heading))
                .child(
                    input()
                        .placeholder("Search by project, goal, date, status or ID")
                        .text_size(px(ts::BODY))
                        .value(move || query.get())
                        .on_change(move |q: &str| {
                            selected.set(None);
                            query.set(q.to_string());
                        }),
                ),
        )
        .child(divider_h())
        .child(
            scroll().flex_1().min_h(px(0.)).child(
                column()
                    .child(when(
                        move || empty().is_empty(),
                        || {
                            column()
                                .p(px(18.))
                                .child(small("No other matches in the listed sessions."))
                        },
                    ))
                    .child(each(
                        visible,
                        |e: &Entry| e.rollout_id.clone(),
                        move |entry, _| {
                            let e = entry.get();
                            let id = e.rollout_id.clone();
                            let summary = e.summary();
                            column()
                                .p(px(16.))
                                .gap(px(6.))
                                .cursor_pointer()
                                .bg(move || {
                                    if selected.get().as_ref() == Some(&id) {
                                        ink::accent_wash()
                                    } else {
                                        ink::card()
                                    }
                                })
                                .hover(|s| s.bg(ink::hover()))
                                .on_press(move || selected.set(Some(e.rollout_id.clone())))
                                .child(
                                    body(preview(&e.goal_snippet, 96))
                                        .font_weight(FontWeight::SEMIBOLD),
                                )
                                .child(mono_small(summary).truncate())
                                .child(caption(entry.get().rollout_id).truncate())
                        },
                    )),
            ),
        )
        .child(each(
            {
                let key = key.clone();
                move || {
                    entries.with(|l| {
                        l.iter()
                            .find(|e| Some(&e.rollout_id) == selected.get().as_ref())
                            .map(|e| {
                                let available = instance(store, &key)
                                    .and_then(|i| i.project_dir)
                                    .is_some_and(|dir| store.can_resume(&key, &dir, &e.rollout_id));
                                (e.clone(), available, owner(store, &key, &e.rollout_id))
                            })
                            .into_iter()
                            .collect::<Vec<_>>()
                    })
                }
            },
            |(e, available, target): &(Entry, bool, Option<(String, String)>)| {
                (e.rollout_id.clone(), *available, target.clone())
            },
            move |entry, _| {
                let (e, available, target) = entry.get();
                let key = key.clone();
                let mut v = column()
                    .p(px(16.))
                    .gap(px(9.))
                    .bg(ink::window)
                    .child(title("Resume preview"))
                    .child(body(preview(&e.goal_snippet, 200)));
                if e.has_unknown_effects || e.has_pending_checkpoint || e.corrupt_lines > 0 {
                    v = v.child(
                        small(format!(
                            "Pending checkpoint: {} · Unknown effects: {} · Corrupt lines: {}",
                            e.has_pending_checkpoint, e.has_unknown_effects, e.corrupt_lines
                        ))
                        .text_color(ink::wait),
                    );
                }
                if let Some(target) = target {
                    v.child(button("Focus running Agent", Tone::Primary, move || {
                        if owner(store, &key, &e.rollout_id).as_ref() == Some(&target) {
                            store.reveal_process(&target.0, &target.1);
                        } else {
                            store.toast.set(Some((
                                "Session owner changed. Refresh history.".into(),
                                false,
                            )));
                        }
                    }))
                } else if e.live == Some(true) {
                    v.child(small(
                        "This session is still live. Use Quick Open to find its Agent.",
                    ))
                } else if e.live.is_none() {
                    v.child(small(
                        "Cannot verify the owner. Refresh history before continuing.",
                    ))
                } else if available {
                    v.child(small(
                        "The current Agent stays open. Additional mounts are not forwarded.",
                    ))
                    .child(
                        row()
                            .child(button(
                                "Continue in new instance →",
                                Tone::Primary,
                                move || {
                                    store.independent(Some((key.clone(), e.rollout_id.clone())))
                                },
                            ))
                            .child(button("Cancel", Tone::Quiet, move || selected.set(None))),
                    )
                } else {
                    v.child(small(
                        "Focus this window in the matching managed project to resume.",
                    ))
                }
            },
        ))
}

#[cfg(test)]
mod reference_tests;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn namespace_maps_only_observed_agent_directories_within_the_same_boot() {
        let (mut harness, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            let mut i = crate::agent_bridge::tests::mock_live_instance("a", "/agent/8", "/agent/8");
            i.snap.processes = vec![crate::model::ProcessNode {
                pid: 8,
                agent_path: "/agent/8".into(),
                status: "running".into(),
                title: "Root".into(),
                parent_pid: None,
            }];
            store.instances.set(vec![i]);
            assert_eq!(
                store.live_agent("a", "/agent/root").as_deref(),
                Some("/agent/8")
            );
            assert!(store.live_agent("b", "/agent/8").is_none());
            assert!(store.live_agent("a", "/agent/8/machine").is_none());
            store
                .instances
                .update(|v| v[0].snap.processes[0].status = "exited".into());
            assert!(store.live_agent("a", "/agent/8").is_none());
        });
    }
    #[test]
    fn history_focus_matches_one_fresh_root_even_with_duplicate_pids() {
        use crate::agent_bridge::tests::mock_live_instance;
        use nsh_ui_sdk::AgentCoreHarness;
        let live = |boot: &str, project: &str, id: &str| {
            let mut i = mock_live_instance(boot, "/agent/8", "/agent/8");
            i.snap.observed = Some(std::time::Instant::now());
            i.snap.project_root = Some(crate::work::ProjectRoot {
                boot_id: boot.into(),
                project_key: project.into(),
                root_pid: 8,
                root_rollout_id: Some(id.into()),
            });
            i.snap.processes.push(crate::model::ProcessNode {
                pid: 8,
                agent_path: "/agent/8".into(),
                status: "running".into(),
                title: "Root".into(),
                parent_pid: None,
            });
            i
        };
        let (mut harness, store) = AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            store.instances.set(vec![
                live("a", "p", "first"),
                live("b", "p", "second"),
                live("c", "other", "second"),
            ]);
            assert_eq!(
                owner(store, "a", "second"),
                Some(("b".into(), "/agent/8".into()))
            );
            store.instances.update(|v| v.push(live("d", "p", "second")));
            assert!(owner(store, "a", "second").is_none());
            store.instances.update(|v| {
                v.pop();
                v[1].snap.observed = None;
            });
            assert!(owner(store, "a", "second").is_none());
        });
    }

    #[test]
    fn history_filters_and_refuses_other_projects_or_current_rollout() {
        let mut c = Catalog {
            active_project_fingerprint: Some("bound-a".into()),
            entries: vec![Entry {
                goal_snippet: "Fix Tape".into(),
                project_label: Some("My Alan".into()),
                updated_at: "2026-12-08".into(),
                rollout_id: "old".into(),
                project_fingerprint: Some("bound-a".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(c.entries[0].matches("alan tape 12-08 OLD"));
        assert!(!c.entries[0].matches("other tape"));
        assert!(c.entries[0].summary().contains("My Alan"));
        c.entries[0].project_label = Some("Alan\nOther".into());
        assert!(!c.entries[0].summary().contains("Alan"));
        assert!(!c.entries[0].matches("Other"));
        c.entries[0].project_label = None;
        assert!(c.entries[0].matches("tape 12-08 OLD"));
        assert!(!c.entries[0].matches("alan"));
        assert!(!c.resumable("old"));
        c.entries[0].live = Some(true);
        assert!(c.entries[0].summary().contains("Live elsewhere"));
        assert!(!c.resumable("old"));
        c.entries[0].live = Some(false);
        assert!(c.resumable("old"));
        let legacy: Catalog = serde_json::from_str(r#"{"entries":[]}"#).unwrap();
        assert_eq!(legacy.coverage, HistoryCoverage::Unknown);
        c.coverage = HistoryCoverage::Unavailable;
        assert!(!c.resumable("old"));
        c.coverage = HistoryCoverage::Partial;
        assert!(c.title().contains("Partial results"));
        assert!(c.resumable("old"));
        assert!(!c.resumable("unknown"));
        c.current_rollout_id = Some("old".into());
        assert!(!c.resumable("old"));
        c.current_rollout_id = None;
        c.active_project_fingerprint = Some("bound-b".into());
        assert!(!c.resumable("old"));
    }
}
