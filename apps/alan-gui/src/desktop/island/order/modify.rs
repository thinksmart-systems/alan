//! Try the same key on the frozen Monitor list and the user's examples.
use super::book::{Change, Example};
use super::*;
use crate::desktop::agents_monitor::AgentState;
use crate::desktop::scope::ScopeMatcher;
use crate::state::Link;
use alan_agent_protocol::continuity::Effects;

#[derive(Clone, PartialEq)]
pub(super) struct Input {
    boot: String,
    path: String,
    label: String,
    state: AgentState,
    pending: usize,
    requests_complete: bool,
    position: usize,
    personal: bool,
    effects: Option<Effects>,
    unknown: bool,
}

pub(super) const LIMIT: usize = 128;

pub(super) fn capture(rows: &[AgentEntry]) -> Vec<Input> {
    if rows.len() > LIMIT {
        return vec![];
    }
    let mut order: Vec<_> = rows.iter().enumerate().collect();
    order.sort_by(|(_, a), (_, b)| a.builtin(b).0);
    order
        .into_iter()
        .map(|(i, row)| Input {
            position: i + 1,
            requests_complete: row.evidence.complete,
            boot: row.instance_key.clone(),
            path: row.agent_path.clone(),
            label: row.instance_label.clone(),
            state: row.state,
            pending: row.pending_requests,
            personal: row.personal,
            effects: row.effects.clone(),
            unknown: row.unknown(),
        })
        .collect()
}

pub(in crate::desktop) fn entries(store: Store) -> Vec<AgentEntry> {
    let mut rows = baseline(store);
    if let Some(Ok((samples, output))) = personal::monitor(store, &rows) {
        output.apply(&samples, &mut rows, |_| true);
    }
    rows
}

pub(super) fn baseline(store: Store) -> Vec<AgentEntry> {
    ordered(store, RowScope::Monitor(&ScopeMatcher::for_store(store)))
}

pub(super) fn scoped_baseline(store: Store, project: Option<&str>) -> Vec<AgentEntry> {
    ordered(store, RowScope::Command(project))
}

enum RowScope<'a> {
    Monitor(&'a ScopeMatcher),
    Command(Option<&'a str>),
}

fn ordered(store: Store, scope: RowScope<'_>) -> Vec<AgentEntry> {
    let active = store.desktop.monitor_rules.with(|b| b.rules.active);
    store.instances.with(|list| {
        let mut rows = observations(store, list, scope);
        let rule = Rule::from_active(active);
        if active
            && let Some(plan) =
                method::Plan::build(&rows, |_| Some(()), |row| rule.evaluate(Fact::capture(row)))
        {
            plan.apply(&mut rows);
            for row in &mut rows {
                row.personal = true;
            }
        }
        rows
    })
}

fn observations(
    store: Store,
    list: &[crate::state::Instance],
    scope: RowScope<'_>,
) -> Vec<AgentEntry> {
    let mut rows = store.desktop.agent_rows(list);
    if let RowScope::Monitor(machine) = scope {
        // Display, inspection and save must see the same rows and tie-break labels.
        rows.retain(|r| r.state == AgentState::NeedsYou || machine.matches_boot(&r.instance_key));
        for row in &mut rows {
            if let Some(label) = store.agent_project_label(&row.instance_key, &row.agent_path) {
                if row.display_title() == row.path_badge {
                    row.title = format!("{label} · {}", row.path_badge);
                }
                row.instance_label = label;
            }
        }
        rows.sort_by(|a, b| a.builtin(b).0);
    } else if let RowScope::Command(Some(key)) = scope {
        rows.retain(|row| {
            row.stream
                .as_ref()
                .is_some_and(|(_, project, _)| project == key)
        });
    }
    if rows.len() > LIMIT {
        return rows;
    }
    // A stale owner can lose all its rows. Include owners in scope plus
    // any other machine contributing a decision.
    let owners: Vec<_> = list
        .iter()
        .filter(|i| {
            i.link == Link::Live
                && match scope {
                    RowScope::Monitor(machine) => {
                        machine.matches_boot(i.key())
                            || rows.iter().any(|r| r.instance_key == i.key())
                    }
                    RowScope::Command(project) => project.is_none_or(|key| {
                        i.snap
                            .project_root
                            .as_ref()
                            .is_some_and(|root| root.project_key == key)
                    }),
                }
        })
        .collect();
    if owners.iter().any(|i| !available(i)) {
        return rows;
    }
    for row in &mut rows {
        if let Some(inst) = owners.iter().find(|i| i.key() == row.instance_key) {
            observe(row, inst);
        }
    }
    rows
}

pub(super) fn available(i: &crate::state::Instance) -> bool {
    i.snap_current()
        && i.snap.census_complete
        && i.snap.child_issue.is_none()
        && crate::activity::fresh(i.snap.observed)
}

pub(super) fn observe(row: &mut AgentEntry, inst: &crate::state::Instance) {
    let snap = &inst.snap;
    let obs = if snap.agent == row.agent_path {
        snap.continuity.as_ref()
    } else if crate::activity::fresh(snap.peers_observed) {
        snap.peers
            .iter()
            .find(|p| p.path == row.agent_path)
            .and_then(|p| p.continuity.as_ref())
    } else {
        None
    };
    row.effects = obs
        .and_then(|o| o.effects(crate::worker::HEARTBEAT * 3))
        .cloned();
}

pub(super) fn persist(
    store: Store,
    base: &Book,
    change: Change,
    snapshot: Option<&OrderInspection>,
) {
    let book = store.desktop.monitor_rules;
    if !book.with_untracked(|b| b == base)
        || snapshot.is_some_and(|s| {
            !store
                .desktop
                .monitor_order
                .with_untracked(|v| v.as_ref().and_then(OrderPanel::inspection) == Some(s))
                || !untracked(|| s.current(&entries(store)))
        })
    {
        store
            .toast
            .set(Some(("Inputs changed. Inspect again.".into(), false)));
    } else if let Some(next) = base.write(change) {
        let changed = next.rules.active != base.rules.active;
        book.set(next);
        if changed {
            store.desktop.monitor_order.set(None)
        }
    } else {
        store.toast.set(Some((
            "Could not save. Check permissions or reopen after another edit.".into(),
            false,
        )));
    }
}

pub(in crate::desktop::island) fn binding(store: Store, rows: Memo<Vec<AgentEntry>>) -> View {
    view().child(dynamic(move || {
        let book = store.desktop.monitor_rules.get();
        let rules = &book.rules;
        if rules.library.resolve(personal::MONITOR).is_some() {
            return personal::label(
                store,
                &rules.library,
                personal::MONITOR,
                personal::monitor(store, &baseline(store)),
            );
        }
        if book.unavailable {
            return view().child(caption(
                "Local commands unavailable. Open the original in your previous Alan version.",
            ));
        }
        if !rules.active && rules.prior.is_none() {
            return view();
        }
        let label = if !rules.active {
            "Built-in"
        } else if rows.with(|r| r.first().is_some_and(|e| e.personal)) {
            "Unknown first"
        } else {
            "Built-in · missing evidence"
        };
        let label = if rules.quick == method::Binding::Follow {
            format!("{label} · Quick Open follows")
        } else {
            label.to_owned()
        };
        row()
            .items_center()
            .gap(px(5.))
            .child(caption(label))
            .child(button_sized(
                "Undo order",
                Tone::Plain,
                BtnSize::Xs,
                move || persist(store, &book, Change::Undo, None),
            ))
    }))
}

pub(super) fn name(personal: bool) -> &'static str {
    if personal {
        "Unknown first"
    } else {
        "Built-in"
    }
}

impl OrderInspection {
    fn index(&self, entry: &AgentEntry) -> Option<usize> {
        self.frame
            .iter()
            .position(|r| r.boot == entry.instance_key && r.path == entry.agent_path)
    }
    pub(super) fn captured_position(&self, entry: &AgentEntry) -> Option<usize> {
        self.index(entry).map(|i| self.frame[i].position)
    }
    fn example(&self, first: bool) -> Option<Example> {
        let a = self.index(&self.first)?;
        let b = self.index(self.second.as_ref()?)?;
        Some(Example {
            unknown: [self.frame[a.min(b)].unknown, self.frame[a.max(b)].unknown],
            reverse: first != (a < b),
        })
    }
    pub(super) fn trial(&self, store: Store, rows: Memo<Vec<AgentEntry>>) -> View {
        let snapshot = self.clone();
        let choice = signal(!self.first.personal);
        view().child(dynamic(move || {
            let book = store.desktop.monitor_rules.get();
            let rules = &book.rules;
            let personal = choice.get();
            let mut body = column()
                .gap(px(6.))
                .child(small(if rules.quick == method::Binding::Follow {
                    "This device · Quick Open follows accepted changes"
                } else {
                    "All rows · this device’s Monitor only"
                }));
            if snapshot.frame.is_empty() || snapshot.frame.iter().any(|r| r.effects.is_none()) {
                return body.child(caption("Built-in order kept. Need recent, complete Tool effects for every row and at most 128 rows."));
            }
            let mut order: Vec<_> = (0..snapshot.frame.len()).collect();
            order.sort_by_key(|&i| Rule::from_active(personal).key(snapshot.frame[i].unknown));
            let failures = rules.failures(personal);
            let current = rows.with(|r| snapshot.current(r));
            let control = |label: &'static str, change: Change| {
                let base = book.clone();
                let snap = snapshot.clone();
                button_sized(label, Tone::Plain, BtnSize::Xs, move || {
                    persist(store, &base, change, Some(&snap))
                })
            };
            body = body
                .child(
                    row()
                        .gap(px(6.))
                        .child(small(name(personal)))
                        .child(button_sized(
                            if personal {
                                "Try built-in"
                            } else {
                                "Try unknown first"
                            },
                            Tone::Plain,
                            BtnSize::Xs,
                            move || choice.set(!personal),
                        )),
                )
                .child(caption(format!(
                    "{} examples · {failures} failed",
                    rules.examples.len()
                )));
            if current && !book.unavailable {
                let mut actions = row().gap(px(5.));
                if rules.saved != Some(personal) {
                    actions = actions.child(control("Save revision", Change::Save(personal)));
                } else if failures == 0 && rules.active != personal {
                    actions = actions.child(control("Use here", Change::Use(personal)));
                } else {
                    actions = actions.child(caption("Saved"))
                }
                if !rules.examples.is_empty() {
                    actions = actions.child(control("Forget last", Change::Forget))
                }
                body = body.child(actions);
                if let (Some(a), Some(b)) = (snapshot.example(true), snapshot.example(false)) {
                    body = body
                        .child(caption("Save expected order for these flags"))
                        .child(
                            row()
                                .gap(px(5.))
                                .child(control("A first", Change::Teach(a)))
                                .child(control("B first", Change::Teach(b))),
                        );
                }
            } else {
                body = body.child(caption("Preview only · check inputs and preferences"))
            }
            body = body.child(caption("Built-in → trial · tracked Tool effects"));
            for (to, i) in order.into_iter().enumerate() {
                let r = &snapshot.frame[i];
                let mark = if snapshot.index(&snapshot.first) == Some(i) {
                    "A · "
                } else if snapshot
                    .second
                    .as_ref()
                    .is_some_and(|b| snapshot.index(b) == Some(i))
                {
                    "B · "
                } else {
                    ""
                };
                body = body.child(
                    small(format!(
                        "{mark}{} → {} · {} {} · {}",
                        i + 1,
                        to + 1,
                        r.label,
                        r.path,
                        if r.unknown { "unknown" } else { "none unknown" }
                    ))
                    .selectable(true),
                );
            }
            body
        }))
    }
}
