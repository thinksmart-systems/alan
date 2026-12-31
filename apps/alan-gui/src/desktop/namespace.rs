//! Read-only aP browser. Resume is a separate, explicit foreground host launch.
use super::{Target, instance};
use crate::client::Session;
use crate::components::*;
use crate::host_runner::{LaunchMode, Posture};
use crate::model::{FsEntry, FsPreview};
use crate::state::{Link, StageTab, Store, compact_path, preview};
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
    pub(super) seq: u64,
    pub(super) source: Option<(u64, Target)>,
    pub(super) lines: Option<(usize, usize)>,
    pub(super) content: PageContent,
}

pub(crate) async fn read_page(s: &Session, path: &str, agent: &str) -> PageContent {
    async fn read(s: &Session, path: &str, agent: &str) -> anyhow::Result<PageContent> {
        if path == HISTORY {
            let scoped;
            let path = if agent == s.root_agent().await? {
                HISTORY
            } else {
                scoped = format!("{agent}/machine/ui/history");
                &scoped
            };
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
    read(s, path, agent)
        .await
        .unwrap_or_else(|e| PageContent::Error(e.to_string()))
}

impl Store {
    /// Reveal only an already displayed page. Never browse a path supplied by
    /// the caller, switch the selected Process, or dismiss an overlay.
    pub(crate) fn reveal_namespace_page(&self, boot: &str, tile: u64, path: &str) -> bool {
        if self.focus.get_untracked().as_deref() != Some(boot)
            || !instance(*self, boot).is_some_and(|i| i.link == Link::Live)
            || !untracked(|| {
                super::scope::tile_matches_scope(
                    *self,
                    &Target::Namespace(boot.into()),
                    &self.desktop.scope.get_untracked(),
                )
            })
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
        // A newly opened project's catalog read queues behind its Attach intent.
        if !instance(*self, &key)
            .is_some_and(|i| i.link == Link::Live || (path == HISTORY && i.link == Link::Attaching))
        {
            self.toast
                .set(Some(("Connect to a running instance first".into(), false)));
            return;
        }
        self.load_page(from, key.clone(), path);
        self.open_tile_from(from, Target::Namespace(key), false);
    }
    fn load_page(&self, from: Option<u64>, key: String, path: String) {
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
        let page = self.fetch_page(key.clone(), path);
        let store = *self;
        crate::state::spawn_detached(async move {
            if let Ok(page) = page.await {
                store.apply_page(key, seq, page);
            }
        });
    }

    pub(super) fn fetch_page(
        &self,
        key: String,
        path: String,
    ) -> tokio::sync::oneshot::Receiver<PageContent> {
        let (reply, rx) = tokio::sync::oneshot::channel();
        self.send(Intent::Namespace { key, path, reply });
        rx
    }
    pub(crate) fn browse_location(&self, key: &str, path: &str, line: usize) {
        if self.focus.get_untracked().as_deref() != Some(key)
            || !instance(*self, key).is_some_and(|i| i.link == Link::Live)
        {
            return;
        }
        self.browse(key.to_owned(), path.to_owned());
        self.desktop.pages.update(|pages| {
            if let Some(page) = pages.get_mut(key) {
                page.lines = Some((line, line));
            }
        });
    }
    pub(crate) fn browse_active(&self, path: &str) {
        self.desktop.menu.set(None);
        self.desktop.scope_open.set(false);
        let scope = self.desktop.scope.get_untracked();
        let focused = self.focus.get_untracked().filter(|key| {
            matches!(scope, super::scope::NamespaceScope::All)
                || untracked(|| {
                    super::scope::tile_matches_scope(*self, &Target::Namespace(key.clone()), &scope)
                })
        });
        let key = if let Some(key) = focused {
            Some(key)
        } else if let super::scope::NamespaceScope::Domain {
            host,
            domain:
                super::scope::DomainKey::Project {
                    key: project_key, ..
                },
        } = &scope
            && let Some((boot, agent)) =
                super::scope::find_live_scoped_agent_for_project(*self, host, project_key)
        {
            self.focus_agent(&boot, agent);
            Some(boot)
        } else {
            super::scope::preferred_boot_for_scope(*self, &scope)
        };
        if let Some(key) = key {
            self.browse(key, path.into());
        } else {
            self.toast.set(Some((
                "Start a project or attach a terminal to browse Files".into(),
                false,
            )));
        }
    }
    pub(crate) fn apply_page(&self, key: String, seq: u64, page: PageContent) {
        self.desktop.pages.update(|pages| {
            if let Some(p) = pages.get_mut(&key)
                && seq == p.seq
            {
                if let Some((n, _)) = p.lines
                    && !matches!(&page, PageContent::Error(_))
                    && !matches!(&page, PageContent::File(f) if n <= f.content.lines().count())
                {
                    p.lines = None;
                }
                p.content = page;
            }
        });
    }
    pub(crate) fn independent(&self, resume: Option<(String, String)>) {
        let store = *self;
        store.desktop.menu.set(None);
        if let Some((key, id)) = resume {
            if let Some((dir, selection)) = store.history_selection(&key, &id) {
                store.launch_independent_in(dir, Some(selection));
            } else {
                store.toast.set(Some((
                    "History scope changed. Refresh the catalog.".into(),
                    false,
                )));
            }
            return;
        }
        let Some(dir) = store
            .focused()
            .and_then(|i| i.project_dir)
            .or_else(|| store.focused_project().map(|p| p.canonical_root_path))
        else {
            self.pick_project_for(crate::state::ProjectAction::NewInstance);
            return;
        };
        store.launch_independent_in(dir, None);
    }

    pub(crate) fn launch_independent_in(
        &self,
        dir: std::path::PathBuf,
        resume: Option<crate::client::ResumeSelection>,
    ) {
        self.launch_project_session(
            dir,
            LaunchMode::Fresh,
            Posture::Governed,
            vec![],
            None,
            None,
            None,
            resume,
        );
    }
    fn history_selection(
        &self,
        key: &str,
        id: &str,
    ) -> Option<(std::path::PathBuf, crate::client::ResumeSelection)> {
        let inst = self.focused().filter(|i| {
            i.key() == key
                && i.link == Link::Live
                && i.snap_current()
                && crate::activity::fresh(i.snap.observed)
        })?;
        let history = inst.snap.history.as_ref()?;
        let scope = history.session_scope.as_ref()?;
        let dir = self.scoped_workstreams.with(|list| {
            list.iter()
                .find(|s| s.boot == key && s.agent == inst.snap.agent)
                .map(|s| s.dir.clone())
        })?;
        self.desktop.pages.with(|pages| {
            let PageContent::History(catalog) = &pages.get(key)?.content else {
                return None;
            };
            (catalog.active_project_fingerprint.as_ref() == Some(scope)
                && catalog.current_rollout_id == history.current_rollout_id
                && catalog.resumable(id))
            .then(|| {
                (
                    dir,
                    crate::client::ResumeSelection {
                        boot: Some(key.into()),
                        grants: self.quit_snapshot_slots.with(|t| {
                            t.mounts
                                .get(&(key.into(), inst.snap.agent.clone()))
                                .cloned()
                                .unwrap_or_default()
                        }),
                        request_id: String::new(),
                        scope: scope.clone(),
                        source: id.into(),
                        slot: None,
                    },
                )
            })
        })
    }
}

fn inspect_agent(store: Store, key: String, path: String) -> View {
    let dest = Target::Agent(key.clone(), path.clone());
    let resource_key = key.clone();
    let resource_agent = path.clone();
    let enter = move |tab: StageTab| {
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
                    enter(StageTab::Conversation)
                })),
        )
        .child(view().h(px(18.)))
        .child(button("Resources ↗", Tone::Quiet, move || {
            store.agent_resources(&resource_key, &resource_agent)
        }))
        .child(divider_h())
        .child(
            row()
                .cursor_pointer()
                .py(px(12.))
                .hover(|s| s.bg(ink::hover()))
                .on_press(move || tape(StageTab::Tape))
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
                .on_press(move || info(StageTab::Context))
                .child(body("Context").font_weight(FontWeight::SEMIBOLD))
                .child(small("Project access and process identity"))
                .child(view().flex_1())
                .child(body("›").text_color(ink::accent)),
        )
        .child(divider_h())
}

impl Page {
    pub(super) fn can_reference(&self) -> bool {
        matches!(self.content, PageContent::File(_))
            || (self.lines.is_some() && matches!(self.content, PageContent::Error(_)))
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

mod floating_ask;
pub(super) mod reference;
mod resources;

pub(super) fn file_title(path: &str) -> String {
    if let Some(pid) = resources::process(path) {
        return format!("Resources · #{pid}");
    }
    path.rsplit('/')
        .next()
        .filter(|n| !n.is_empty() && *n != "catalog")
        .unwrap_or("Files")
        .into()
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
                .child(view().flex_1().min_w(px(0.)).child({
                    let shown = compact_path(&p.path, 64);
                    let truncated = shown != p.path;
                    let mut label = mono(shown)
                        .text_size(px(ts::PATH))
                        .text_color(ink::accent)
                        .truncate();
                    if truncated {
                        label = label.tooltip(crate::desktop::hint(p.path.clone()));
                    }
                    label
                }))
                .child(button("Refresh", Tone::Quiet, move || {
                    store.browse_from(Some(id), refresh.clone(), path.clone())
                }));
            let main = match p.content {
                PageContent::Loading => column().p(px(18.)).child(small("Reading…")),
                PageContent::Error(_) if p.lines.is_some() => {
                    floating_ask::error_with_lines(store, key, p.seq)
                }
                PageContent::Error(e) => column().p(px(18.)).child(body(e).text_color(ink::danger)),
                PageContent::File(f)
                    if p.lines.is_none()
                        && let Some(pid) = resources::process(&f.path) =>
                {
                    resources::render(store, key, p.seq, pid, f)
                }
                PageContent::File(f) => floating_ask::file_preview(store, key, p.seq, f),
                PageContent::Directory(entries) => {
                    let mut list = column().gap(px(0.));
                    if let Some(agent) = store.live_agent(&key, &p.path) {
                        let k = key.clone();
                        list = list
                            .child(inspect_agent(store, key.clone(), agent))
                            .child(row().px(px(18.)).child(button(
                                "← Files root",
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
                    if p.path == "/" {
                        list = list.child(view().px(px(18.)).py(px(8.)).child(caption(
                            "Client files · Check Agent Resources for process access.",
                        )));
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
                                let available =
                                    store.history_selection(&key, &e.rollout_id).is_some();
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
                        "The current Agent stays open. Saved mounts will be rechecked.",
                    ))
                    .child(
                        row()
                            .child(button(
                                "Continue in new Agent →",
                                Tone::Primary,
                                move || {
                                    store.independent(Some((key.clone(), e.rollout_id.clone())))
                                },
                            ))
                            .child(button("Cancel", Tone::Quiet, move || selected.set(None))),
                    )
                } else {
                    v.child(small(
                        "Preview only. Open the matching durable project session to continue.",
                    ))
                }
            },
        ))
}

#[cfg(test)]
mod reference_tests;

#[cfg(test)]
mod tests;
