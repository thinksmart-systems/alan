//! A comparison lives only for the current Monitor visit.
use crate::state::Store;
use crate::{
    components::*,
    desktop::{
        Desktop,
        agents_monitor::{AgentEntry, ORDER_PATH, ORDER_REVISION, ORDER_SOURCE},
        hint,
    },
};
use nsh_core::prelude::*;

mod book;
mod modify;
use crate::desktop::method;
pub(crate) mod compose;
mod reference;
use crate::desktop::agents_monitor::ordering::promote;
pub(crate) use book::Book;
pub(super) use modify::binding;
pub(in crate::desktop) use modify::entries;

#[derive(Clone, PartialEq)]
enum Page {
    Summary,
    Definition,
    Evidence,
    Trial,
    Preview(reference::Destination),
}

#[derive(Clone, PartialEq)]
pub(crate) struct OrderInspection {
    first: AgentEntry,
    second: Option<AgentEntry>,
    frame: Vec<modify::Input>,
}

fn position(rows: &[AgentEntry], saved: &AgentEntry) -> Option<usize> {
    rows.iter().position(|row| {
        row.instance_key == saved.instance_key
            && row.agent_path == saved.agent_path
            && row.builtin(saved).0.is_eq()
    })
}

impl OrderInspection {
    fn current(&self, rows: &[AgentEntry]) -> bool {
        self.frame == modify::capture(rows)
            && position(rows, &self.first).is_some_and(|i| {
                self.second
                    .as_ref()
                    .is_none_or(|b| position(rows, b).is_some_and(|j| i < j))
            })
    }

    pub(super) fn choosing(&self, rows: &[AgentEntry]) -> bool {
        self.second.is_none() && self.current(rows)
    }

    fn compare(&mut self, rows: &[AgentEntry], picked: usize) {
        let Some(i) = position(rows, &self.first) else {
            return;
        };
        if self.second.is_none() && i != picked {
            self.frame = modify::capture(rows);
            self.first = rows[i.min(picked)].clone();
            self.second = Some(rows[i.max(picked)].clone());
        }
    }
}

pub(super) fn pick(
    d: Desktop,
    rows: Memo<Vec<AgentEntry>>,
    entry: &AgentEntry,
    choosing: Memo<bool>,
) -> View {
    let detail = d.monitor_order;
    let saved = entry.clone();
    let label = format!(
        "Inspect order of {} {}",
        entry.instance_label, entry.agent_path
    );
    let button = button_sized(
        move || {
            if detail.with(Option::is_some) {
                "Pick"
            } else {
                "Why?"
            }
        },
        Tone::Quiet,
        BtnSize::Xs,
        move || {
            rows.with_untracked(|live| {
                let Some(index) = position(live, &saved) else {
                    return;
                };
                detail.update(|saved| match saved {
                    Some(pair) => pair.compare(live, index),
                    None => {
                        *saved = Some(OrderInspection {
                            first: live[index].clone(),
                            second: None,
                            frame: modify::capture(live),
                        })
                    }
                });
            });
        },
    )
    .accessible(true)
    .role(AccessibilityRole::Button)
    .label(label)
    .tooltip(hint("Inspect this row or compare two Agents"));
    let boot = entry.instance_key.clone();
    let path = entry.agent_path.clone();
    view().child(when(
        move || {
            choosing.get()
                && detail.with(|saved| {
                    saved.as_ref().is_none_or(|pair| {
                        pair.first.instance_key != boot || pair.first.agent_path != path
                    })
                })
        },
        move || button.clone(),
    ))
}

fn facts(row: &AgentEntry) -> View {
    let keys = format!(
        "{} · rank {} · {} pending",
        row.state.label(),
        row.state.priority_rank(),
        row.pending_requests
    );
    let keys = if row.evidence.complete {
        keys
    } else {
        format!("{keys} · incomplete")
    };
    column()
        .min_w(px(0.))
        .gap(px(1.))
        .child(small(keys).tabular_nums())
        .child(
            caption(format!(
                "{} · {} · boot {}",
                row.instance_label, row.agent_path, row.short_id
            ))
            .truncate(),
        )
        .tooltip(hint(format!(
            "{} · {} · boot {}",
            row.instance_label, row.agent_path, row.instance_key
        )))
}

fn provenance() -> String {
    let build = option_env!("ALAN_BUILD_COMMIT")
        .filter(|v| !v.is_empty())
        .unwrap_or("commit unavailable");
    format!("Monitor v1 · GUI {} · {build}", env!("CARGO_PKG_VERSION"))
}

fn definition() -> View {
    column()
        .gap(px(6.))
        .min_w(px(0.))
        .child(small("monitor.order · Built-in Rust"))
        .child(small(
            "Read only. Changing this rule requires rebuilding Alan GUI.",
        ))
        .child(caption(provenance()).selectable(true))
        .child(mono_small(ORDER_PATH).selectable(true))
        .child(mono_small(ORDER_REVISION.as_str()).selectable(true))
        .child(divider_h())
        .child(mono_small(ORDER_SOURCE).selectable(true))
}

pub(super) fn panel(store: Store, rows: Memo<Vec<AgentEntry>>) -> View {
    let detail = store.desktop.monitor_order;
    view().child(dynamic(move || {
        let Some(snapshot) = detail.get() else {
            return view();
        };
        let title = snapshot
            .second
            .as_ref()
            .map_or("Order · pick to compare", |b| {
                snapshot.first.order_against(b).1
            });
        let page = signal(Page::Summary);
        let coverage = if snapshot.first.effects.is_none()
            || snapshot
                .second
                .as_ref()
                .is_some_and(|r| r.effects.is_none())
        {
            "External outcomes are unavailable"
        } else if snapshot.first.personal {
            "Unknown first · tracked Tool effects"
        } else {
            "Built-in · tracked Tool effects"
        };
        let frozen = snapshot.clone();
        let mut summary = column().gap(px(5.)).child(facts(&snapshot.first));
        if let Some(second) = &snapshot.second {
            summary = summary.child(facts(second));
        }
        let build = provenance();
        let summary = summary
            .child(caption(move || {
                if rows.with(|list| snapshot.current(list)) {
                    "Snapshot · matches live order"
                } else {
                    "Snapshot only · inputs changed or unavailable"
                }
            }))
            .child(
                view()
                    .tooltip(hint(build.clone()))
                    .child(caption(build).truncate()),
            )
            .child(caption(coverage))
            .child(mono_small("AgentEntry::order_against"));
        let header = row()
            .items_center()
            .gap(px(6.))
            .child(
                small(move || match page.get() {
                    Page::Summary => title,
                    Page::Definition => "Ordering definition",
                    Page::Evidence => "State at capture",
                    Page::Trial => "Try order",
                    Page::Preview(_) => "Review attachment",
                })
                .font_weight(FontWeight::MEDIUM),
            )
            .child(view().flex_1())
            .child(button_sized("Done", Tone::Plain, BtnSize::Xs, move || {
                detail.set(None)
            }));
        let actions = dynamic(move || {
            if page.get() != Page::Summary {
                return row().child(button_sized("Back", Tone::Plain, BtnSize::Xs, move || {
                    page.set(Page::Summary)
                }));
            }
            let actions = row()
                .gap(px(6.))
                .child(button_sized(
                    "Definition",
                    Tone::Plain,
                    BtnSize::Xs,
                    move || page.set(Page::Definition),
                ))
                .child(button_sized("State", Tone::Plain, BtnSize::Xs, move || {
                    page.set(Page::Evidence)
                }));
            column().gap(px(5.)).child(actions).child(
                row()
                    .gap(px(6.))
                    .child(button_sized(
                        "Ask Alan",
                        Tone::Plain,
                        BtnSize::Xs,
                        move || reference::preview(store, page),
                    ))
                    .child(button_sized(
                        "Try order",
                        Tone::Plain,
                        BtnSize::Xs,
                        move || page.set(Page::Trial),
                    )),
            )
        });
        view().child(
            column()
                .gap(px(5.))
                .px(px(12.))
                .py(px(8.))
                .bg(ink::well)
                .child(header)
                .child(dynamic(move || {
                    let body = match page.get() {
                        Page::Summary => summary.clone(),
                        Page::Trial => frozen.trial(store, rows),
                        Page::Definition => definition(),
                        Page::Evidence => {
                            let mut body = column().gap(px(5.));
                            for entry in
                                std::iter::once(&frozen.first).chain(frozen.second.as_ref())
                            {
                                body = body
                                    .child(facts(entry))
                                    .child(caption(entry.state_evidence()).selectable(true))
                                    .child(divider_h());
                                if let Some(set) = &entry.effects {
                                    body = body.child(caption(format!(
                                        "Tool effects r{} · {}",
                                        set.revision(),
                                        set.operations().len()
                                    )));
                                    for op in set.operations() {
                                        body = body.child(
                                            mono_small(format!("{} · {:?}", op.id, op.outcome))
                                                .selectable(true),
                                        );
                                    }
                                }
                            }
                            body.child(caption(coverage))
                        }
                        Page::Preview(target) => {
                            reference::review(store, frozen.clone(), target, page)
                        }
                    };
                    view().child(scroll().max_h(px(200.)).child(body))
                }))
                .child(actions),
        )
    }))
}

/// Both consumers resolve this same definition against their own observations.
/// The evaluator digest and this closed parameter identify the complete method.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
enum Rule {
    Original,
    UnknownFirst,
}

impl Rule {
    fn from_active(enabled: bool) -> Self {
        if enabled {
            Self::UnknownFirst
        } else {
            Self::Original
        }
    }

    fn key(self, unknown: bool) -> std::cmp::Reverse<bool> {
        std::cmp::Reverse(promote(self == Self::UnknownFirst, unknown))
    }

    fn evaluate(self, fact: Option<Fact>) -> Option<std::cmp::Reverse<bool>> {
        fact.map(|value| self.key(value.unknown))
    }
}

/// The source owns the underlying effects. Consumers need only this observation.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Fact {
    revision: u64,
    unknown: bool,
}

impl Fact {
    fn capture(entry: &AgentEntry) -> Option<Self> {
        Some(Self {
            revision: entry.effects.as_ref()?.revision(),
            unknown: entry.unknown(),
        })
    }
}
