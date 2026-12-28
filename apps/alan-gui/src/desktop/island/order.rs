//! A comparison lives only for the current Monitor visit.
use crate::{
    components::*,
    desktop::{Desktop, agents_monitor::AgentEntry, hint},
};
use nsh_core::prelude::*;

#[derive(Clone, PartialEq)]
pub(crate) struct OrderInspection {
    first: AgentEntry,
    second: Option<AgentEntry>,
}

fn position(rows: &[AgentEntry], saved: &AgentEntry) -> Option<usize> {
    rows.iter().position(|row| {
        row.instance_key == saved.instance_key
            && row.agent_path == saved.agent_path
            && row.order_against(saved).0.is_eq()
    })
}

impl OrderInspection {
    fn current(&self, rows: &[AgentEntry]) -> bool {
        position(rows, &self.first).is_some_and(|i| {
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
                        })
                    }
                });
            });
        },
    )
    .accessible(true)
    .role(AccessibilityRole::Button)
    .label(label)
    .tooltip(hint("Why this order? Compare two Agents"));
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

pub(super) fn panel(d: Desktop, rows: Memo<Vec<AgentEntry>>) -> View {
    let detail = d.monitor_order;
    view().child(dynamic(move || {
        let Some(snapshot) = detail.get() else {
            return view();
        };
        let title = snapshot
            .second
            .as_ref()
            .map_or("Pick another row", |b| snapshot.first.order_against(b).1);
        let mut card = column()
            .gap(px(6.))
            .px(px(12.))
            .py(px(8.))
            .bg(ink::well)
            .child(
                row()
                    .items_center()
                    .gap(px(6.))
                    .child(small(title).font_weight(FontWeight::MEDIUM))
                    .child(view().flex_1())
                    .child(button_sized("Done", Tone::Plain, BtnSize::Xs, move || {
                        detail.set(None)
                    })),
            )
            .child(facts(&snapshot.first));
        if let Some(second) = &snapshot.second {
            card = card.child(facts(second));
        }
        let build = option_env!("ALAN_BUILD_COMMIT")
            .filter(|v| !v.is_empty())
            .unwrap_or("commit unavailable");
        let provenance = format!("Monitor v1 · GUI {} · {build}", env!("CARGO_PKG_VERSION"));
        let card = card
            .child(caption(move || {
                if rows.with(|list| snapshot.current(list)) {
                    "Snapshot · matches live order"
                } else {
                    "Snapshot only · inputs changed or unavailable"
                }
            }))
            .child(
                view()
                    .tooltip(hint(provenance.clone()))
                    .child(caption(provenance).truncate()),
            )
            .child(caption("External outcomes are unavailable"))
            .child(caption("agents_monitor.rs"))
            .child(mono_small("AgentEntry::order_against"));
        view().child(scroll().max_h(px(268.)).child(card))
    }))
}
