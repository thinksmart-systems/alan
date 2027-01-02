use super::*;
use crate::work::{Choice, Destination};

fn current(store: Store, item: &Choice) -> bool {
    store
        .instances
        .with_untracked(|list| list.iter().any(|i| item.current(i)))
}

pub(crate) fn select_work(store: Store, item: &Choice) {
    if !current(store, item) {
        store
            .toast
            .set(Some(("Work changed. Search again.".into(), false)));
        return;
    }
    let key = &item.root.boot_id;
    match &item.destination {
        Destination::Focus { path, .. } => store.reveal_process(key, path),
        Destination::Resume(_) | Destination::FromResult(_) | Destination::Fork(_) => {
            store.desktop.dispatch.set(None);
            store.desktop.resuming.set(Some(item.clone()));
            store.desktop.delegation.set(true);
        }
        Destination::Inspect(_) => store.browse(key.clone(), "/mnt/work/catalog".into()),
    }
}

pub(super) fn render(store: Store, item: Choice, route: Option<route::Review>) -> View {
    let open = store.desktop.delegation;
    let close = move || store.close_delegation();
    let (heading, action, hint) = match &item.destination {
        Destination::Fork(_) => (
            "Fork Tape",
            "Fork",
            "Continues through the selected point with current read-only files. Later messages and approvals stay with the original.",
        ),
        Destination::FromResult(_) => (
            "Start from result",
            "Create",
            "Starts new read-only work quoting only the last result.",
        ),
        _ => (
            "Resume work",
            "Resume",
            "Continues the original work at its latest checkpoint.",
        ),
    };
    let points = match &item.destination {
        Destination::Fork(points) => points.clone(),
        _ => Vec::new(),
    };
    let count = points.len();
    let selected = signal(count.saturating_sub(1));
    let fork = matches!(
        item.destination,
        Destination::Fork(_) | Destination::FromResult(_)
    );
    let task = signal(route.as_ref().map(|r| r.goal.clone()).unwrap_or_default());
    let name = signal(String::new());
    let error = signal(String::new());
    let title_text = item.title.clone();
    let identity = format!(
        "{} · {}",
        item.root.project_key,
        crate::state::preview(&item.root.boot_id, 8)
    );
    let send = move || {
        if !open.get_untracked() || store.quitting.get_untracked() {
            return;
        }
        if !current(store, &item) || route.as_ref().is_some_and(|r| !r.current(store)) {
            error.set("Work changed. Search again.".into());
            return;
        }
        let fork_title = fork.then(|| name.get_untracked().trim().to_owned());
        let Some(request) =
            item.request(&task.get_untracked(), fork_title, selected.get_untracked())
        else {
            error.set(
                if fork {
                    "Enter a name (1–120 characters) and a task (1–1,000 characters)."
                } else {
                    "Enter a task of up to 1,000 characters."
                }
                .into(),
            );
            return;
        };
        if let Some(r) = &route {
            r.sent(store);
        }
        close();
        store
            .toast
            .set(Some(("Requesting continuation…".into(), true)));
        store.send(Intent::Resume {
            key: item.root.boot_id.clone(),
            request,
        });
    };
    let send_mod = send.clone();
    on_key_with(
        "mod+enter",
        KeyOptions {
            when: When::Always,
            over_focused: OverFocused::Always,
            ..Default::default()
        },
        move |_| {
            if open.get_untracked() {
                send_mod();
            }
        },
    );
    let send_name = send.clone();
    let send_task = send.clone();
    let form = column()
        .p(px(20.))
        .gap(px(10.))
        .child(title(title_text))
        .child(mono_small(identity).truncate())
        .child(when(
            move || count > 0,
            move || point_selector(points.clone(), selected),
        ))
        .child(when(
            move || fork,
            move || field(error, true, name, "New work name", false, send_name.clone()),
        ))
        .child(
            field(
                error,
                !fork,
                task,
                "What should this Agent do next?",
                true,
                send_task,
            )
            .h(px(94.)),
        )
        .child(small(hint))
        .child(when(
            move || !error.get().is_empty(),
            move || small(move || error.get()).text_color(ink::danger),
        ))
        .child(
            row()
                .justify_end()
                .child(button("Cancel", Tone::Quiet, close).test_id("alan.root.resume.cancel"))
                .child(button(action, Tone::Primary, send).test_id("alan.root.resume.confirm")),
        );
    super::panel(heading, form, close)
}

const EARLIER: &str = "tape.fork.earlier";
const LATER: &str = "tape.fork.later";

fn point_selector(points: Vec<alan_agent_protocol::TapePoint>, selected: Signal<usize>) -> View {
    use nsh_ui_sdk::{ButtonPartsConfig, use_button_parts};
    let count = points.len();
    let position = small(move || {
        let point = &points[selected.get()];
        let recorded = chrono::DateTime::parse_from_rfc3339(&point.recorded_at)
            .map(|t| {
                t.with_timezone(&chrono::Local)
                    .format("%b %d %H:%M")
                    .to_string()
            })
            .unwrap_or_default();
        format!("Through turn {} · {recorded}", point.through_turn)
    });
    if count == 1 {
        return row().child(crate::tape_view::fork_mark()).child(position);
    }
    let step = |id: &'static str, label: &'static str, offset: isize| {
        let target = move |i: usize| i.saturating_add_signed(offset).min(count - 1);
        let parts = use_button_parts(
            ButtonPartsConfig::new(id, label, move || {
                selected.update(|i| *i = target(*i));
                Ok(())
            })
            .section("Tape")
            .disabled_fn(move || target(selected.get()) == selected.get()),
        );
        parts.bind_trigger(button_sized_view(label, Tone::Quiet, BtnSize::Xs))
    };
    row()
        .gap(px(8.))
        .flex_wrap()
        .child(crate::tape_view::fork_mark())
        .child(step(EARLIER, "Earlier", -1))
        .child(position)
        .child(step(LATER, "Later", 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        agent_bridge::tests::mock_live_instance,
        palette::{self, Command},
        work::ProjectRoot,
    };
    #[test]
    fn select_an_earlier_tape_point_then_return_to_the_latest() {
        use nsh_ui_sdk::nsh_ui_agent::AgentStep;
        let (mut harness, selected) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
            let selected = signal(1usize);
            let points = (1..=2)
                .map(|n| alan_agent_protocol::TapePoint {
                    root: n.to_string().repeat(64),
                    through_turn: n,
                    recorded_at: "2026-12-31T10:09:00Z".into(),
                })
                .collect();
            (point_selector(points, selected), selected)
        });
        for (id, index) in [(EARLIER, 0), (LATER, 1)] {
            let result = harness.act(&[AgentStep::new(id, "press")]);
            assert!(result.first().is_some_and(|r| r.ok), "{result:?}");
            harness.with_agent(move |_| assert_eq!(selected.get_untracked(), index));
        }
    }

    #[test]
    fn work_results_do_not_retarget_after_boot_or_revision_changes() {
        let (mut harness, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            let live = |boot: &str| {
                let mut i = mock_live_instance(boot, "/agent/8", "/agent/8");
                let root = ProjectRoot {
                    boot_id: boot.into(),
                    project_key: "p".into(),
                    root_pid: 8,
                    root_rollout_id: None,
                };
                i.snap.project_root = Some(root.clone());
                i.snap.observed = Some(std::time::Instant::now());
                i.snap.work.push(Choice {
                    origin: None,
                    persistent: Some(true),
                    root,
                    name: "docs".into(),
                    title: "Review".into(),
                    destination: Destination::Resume("f".repeat(64)),
                });
                i
            };
            store
                .instances
                .set(vec![live("aaaaaaaa-b"), live("bbbbbbbb-c")]);
            store.palette_query.set("work review".into());
            let items = palette::filter(palette::items(store), "work review");
            assert_eq!(items.len(), 2);
            assert_ne!(items[0].hint, items[1].hint);
            let Command::Work(selected) = &items[0].command else {
                panic!()
            };
            store
                .instances
                .update(|v| v[0].snap.work[0].destination = Destination::Resume("a".repeat(64)));
            select_work(store, selected);
            assert!(!store.desktop.delegation.get_untracked());
            let Command::Work(second) = &items[1].command else {
                panic!()
            };
            select_work(store, second);
            assert_eq!(
                store.desktop.resuming.get_untracked().as_ref(),
                Some(second.as_ref())
            );
        });
    }
}
