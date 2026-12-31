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
        Destination::Resume(_) | Destination::Fork(_) => {
            store.desktop.dispatch.set(None);
            store.desktop.resuming.set(Some(item.clone()));
            store.desktop.delegation.set(true);
        }
        Destination::Inspect(_) => store.browse(key.clone(), "/mnt/work/catalog".into()),
    }
}

pub(super) fn render(store: Store, item: Choice) -> View {
    let open = store.desktop.delegation;
    let close = move || open.set(false);
    let fork = matches!(item.destination, Destination::Fork(_));
    let task = signal(String::new());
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
        if !current(store, &item) {
            error.set("Work changed. Search again.".into());
            return;
        }
        let fork_title = fork.then(|| name.get_untracked().trim().to_owned());
        let Some(request) = item.request(&task.get_untracked(), fork_title) else {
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
        .child(small(if fork {"Starts independent read-only work with the last result as context. Approvals stay with the original."} else {"Starts a read-only Agent from the selected checkpoint."}))
        .child(when(
            move || !error.get().is_empty(),
            move || small(move || error.get()).text_color(ink::danger),
        ))
        .child(
            row()
                .justify_end()
                .child(button("Cancel", Tone::Quiet, close))
                .child(button(if fork {"Fork"}else{"Resume"}, Tone::Primary, send)),
        );
    super::panel(if fork { "Fork work" } else { "Resume work" }, form, close)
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
