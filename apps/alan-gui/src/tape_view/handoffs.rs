//! Work is grouped by the Ledger's stream name, never by display title or PID.
use super::*;
use crate::work::{Choice, Destination, Dispatch, ProjectRoot};

fn peek(store: Store, boot: String, run: Dispatch) -> View {
    let path = format!("/agent/{}", run.child_pid);
    button_sized(
        format!("Tape · #{} ↗", run.child_pid),
        Tone::Plain,
        BtnSize::Xs,
        move || {
            if store
                .visible_agent()
                .is_some_and(|i| i.key() == boot && run.live(&i.snap))
            {
                store.inspect_tape(&boot, &path)
            } else {
                store.toast.set(Some((
                    "Dispatch ended or changed. Inspect its retained result.".into(),
                    false,
                )));
            }
        },
    )
}

pub(super) fn receipt(store: Store, scope: &str, id: &str) -> View {
    let scope = scope.to_owned();
    let id = id.to_owned();
    row().child(each(
        move || {
            store
                .with_focused(|i| {
                    if tape_scope(i) != scope {
                        return None;
                    }
                    let run = i.snap.dispatches.iter().find(|r| {
                        r.action_id.as_ref() == Some(&id) && r.receipt(&i.snap).is_some()
                    })?;
                    Some((i.key().to_owned(), run.clone(), run.live(&i.snap)))
                })
                .flatten()
                .into_iter()
                .collect::<Vec<_>>()
        },
        content_hash,
        move |item, _| {
            let (boot, run, live) = item.get();
            if live {
                peek(store, boot, run)
            } else {
                let label = run.state.as_deref().unwrap_or("Dispatch");
                view().child(caption(format!("Child #{} · {label}", run.child_pid)))
            }
        },
    ))
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Run {
    dispatch: Dispatch,
    live: bool,
    assignment: Option<usize>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Stream {
    root: ProjectRoot,
    name: Option<String>,
    choices: Vec<Choice>,
    runs: Vec<Run>,
    scheduled: Vec<crate::cli_bridge::InboxDigestDto>,
}

fn streams(store: Store) -> Vec<Stream> {
    let Some(i) = store
        .focused()
        .filter(|i| i.snap_current() && i.link == crate::state::Link::Live)
    else {
        return vec![];
    };
    let Some(root) = i.snap.project_root.clone() else {
        return vec![];
    };
    let mut groups = std::collections::BTreeMap::new();
    let make = |name| Stream {
        root: root.clone(),
        name,
        choices: vec![],
        runs: vec![],
        scheduled: vec![],
    };
    for choice in &i.snap.work {
        if choice.root == root {
            groups
                .entry(Some(choice.name.clone()))
                .or_insert_with_key(|k| make(k.clone()))
                .choices
                .push(choice.clone());
        }
    }
    for run in &i.snap.dispatches {
        groups
            .entry(run.stream_name.clone())
            .or_insert_with_key(|k| make(k.clone()))
            .runs
            .push(Run {
                live: run.live(&i.snap),
                assignment: assignment(run, &i.snap),
                dispatch: run.clone(),
            });
    }
    if let Some(report) = store
        .inbox_report()
        .filter(|r| r.project_key == root.project_key)
    {
        for item in report.entries {
            if item.stream_name.is_some()
                && let Some(group) = groups.get_mut(&item.stream_name)
            {
                group.scheduled.push(item);
            }
        }
    }
    groups.into_values().collect()
}

fn assignment(run: &Dispatch, s: &crate::client::Snapshot) -> Option<usize> {
    if !s.dispatches.contains(run) {
        return None;
    }
    let input = run.receipt(s)?.input_number?;
    let index = s
        .tape_frames
        .iter()
        .find(|f| f.input_number == Some(input))?
        .index;
    s.messages
        .iter()
        .any(|m| m.frame == Some(index))
        .then_some(index)
}

fn run_view(store: Store, key: &str, run: Run) -> View {
    let r = run.dispatch;
    let boot = key.to_owned();
    let mut bar = row()
        .gap(px(6.))
        .flex_wrap()
        .child(small(format!("{} · #{}", r.role, r.child_pid)));
    let status = r.state.as_deref().unwrap_or(if r.running == Some(true) {
        "running"
    } else {
        "unconfirmed"
    });
    bar = bar.child(caption(status.to_owned()));
    if run.live {
        bar = bar.child(peek(store, boot.clone(), r.clone()));
    }
    if let Some(index) = run.assignment {
        let source = r.clone();
        let boot = boot.clone();
        bar = bar.child(button_sized(
            format!("Assignment #{index} ↗"),
            Tone::Quiet,
            BtnSize::Xs,
            move || {
                if let Some(i) = store
                    .visible_agent()
                    .filter(|i| i.key() == boot && assignment(&source, &i.snap) == Some(index))
                {
                    navigation::jump(store, &tape_scope(&i), index, StageTab::Conversation);
                } else {
                    store.toast.set(Some((
                        "Assignment unavailable. Review the original receipt.".into(),
                        false,
                    )));
                }
            },
        ));
    }

    if let Some(action) = r.action_id.clone().filter(|a| {
        a.strip_prefix('a')
            .is_some_and(|n| n.parse::<u64>().is_ok())
    }) {
        let source = r.clone();
        let target = format!("/agent/{}/actions/{action}/result", r.root_pid);
        bar = bar.child(button_sized(
            format!("Receipt {action} ↗"),
            Tone::Quiet,
            BtnSize::Xs,
            move || {
                if store
                    .visible_agent()
                    .is_some_and(|i| i.key() == boot && i.snap.dispatches.contains(&source))
                {
                    store.browse(boot.clone(), target.clone())
                } else {
                    store.toast.set(Some((
                        "Dispatch changed. Reopen work history.".into(),
                        false,
                    )));
                }
            },
        ));
    }
    let mut detail = format!("Run {}", r.child_run_id);
    if let Some(start) = r
        .started_at_ms
        .and_then(|ms| i64::try_from(ms).ok())
        .and_then(chrono::DateTime::from_timestamp_millis)
    {
        detail.push_str(&start.format(" · %Y-%m-%d %H:%M UTC").to_string());
    }
    if run.assignment.is_none() && !run.live {
        return column()
            .gap(px(0.))
            .child(bar)
            .child(caption(detail).selectable(true));
    }
    bar.tooltip(crate::desktop::hint(move || detail.clone()))
}

fn stream(store: Store, s: Stream) -> View {
    let name = s.name.unwrap_or_else(|| "Unbound dispatches".into());
    let choice = s.choices.first();
    let title = choice
        .map(|w| w.title.clone())
        .filter(|t| t != &name)
        .or_else(|| s.runs.first().map(|r| r.dispatch.role.clone()))
        .unwrap_or_else(|| name.clone());
    let mut body = column().gap(px(2.)).py(px(3.));
    let mut head = row().flex_wrap().gap(px(5.));
    if let Some(origin) = choice.and_then(|w| w.origin.clone()) {
        head = head.child(
            view()
                .flex_1()
                .min_w(px(0.))
                .child(flow::fork_header(origin, title)),
        );
    } else {
        head = head.child(
            small(title)
                .font_weight(FontWeight::MEDIUM)
                .text_color(ink::text)
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .tooltip(crate::desktop::hint(move || name.clone())),
        );
    }
    for choice in s.choices {
        let (action, detail) = match &choice.destination {
            Destination::Focus { .. } => continue,
            Destination::Inspect(reason) => {
                head = head.child(caption(reason.clone()));
                continue;
            }
            Destination::Resume(h) => (
                "Continue…",
                format!("Checkpoint {}", crate::state::preview(h, 12)),
            ),
            Destination::FromResult(h) => (
                "Start from result…",
                format!("Result {}", crate::state::preview(h, 12)),
            ),
            Destination::Fork(points) => (
                "Fork Tape…",
                format!(
                    "{} saved {}",
                    points.len(),
                    if points.len() == 1 { "point" } else { "points" }
                ),
            ),
        };
        head = head.child(
            button_sized(action, Tone::Plain, BtnSize::Xs, move || {
                if store.visible_agent().is_some_and(|i| choice.current(&i)) {
                    crate::desktop::delegation::select_work(store, &choice);
                } else {
                    store.toast.set(Some((
                        "Checkpoint changed. Review work again.".into(),
                        false,
                    )));
                }
            })
            .tooltip(crate::desktop::hint(move || detail.clone())),
        );
    }
    body = body.child(head);
    for r in s.runs {
        body = body.child(run_view(store, &s.root.boot_id, r));
    }
    for digest in s.scheduled {
        body = body
            .child(caption(format!(
                "Scheduled · {} · {} · {}",
                digest.created_at, digest.run_id, digest.status
            )))
            .child(small(digest.summary).selectable(true));
    }
    body.child(hairline())
}

pub(super) fn toggle(store: Store, open: Signal<bool>) -> View {
    view().child(when(
        move || {
            store
                .with_focused(|i| i.snap.project_root.is_some())
                .unwrap_or(false)
        },
        move || {
            button_sized(
                move || {
                    if open.get() {
                        "Hide work"
                    } else {
                        "Workstreams"
                    }
                },
                Tone::Quiet,
                BtnSize::Xs,
                move || {
                    open.update(|v| *v = !*v);
                    if open.get_untracked()
                        && let Some(p) = store.focused_project()
                    {
                        store.refresh_project_inbox(p.canonical_root_path);
                    }
                },
            )
        },
    ))
}

pub(super) fn panel(store: Store, open: Signal<bool>) -> View {
    view().child(when(
        move || open.get(),
        move || {
            let items = computed(move || streams(store));
            column()
                .gap(px(4.))
                .child(when(
                    move || items.with(Vec::is_empty),
                    || small("No matching work available."),
                ))
                .child(
                    scroll()
                        .max_h(px(246.))
                        .child(column().gap(px(2.)).child(each(
                            move || items.get(),
                            content_hash,
                            move |item, _| stream(store, item.get()),
                        ))),
                )
        },
    ))
}
