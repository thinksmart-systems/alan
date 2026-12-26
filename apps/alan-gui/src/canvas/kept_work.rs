//! A small receipt in Root Chat. Naming the work does not run it again.
use super::*;
use crate::{
    work::{Completion, ProjectRoot},
    worker::Intent,
};

fn visible(store: Store) -> Vec<(ProjectRoot, Completion)> {
    let Some(i) = store.focused() else {
        return vec![];
    };
    let Some(root) = &i.snap.project_root else {
        return vec![];
    };
    if i.link != Link::Live
        || !i.snap_current()
        || i.agent_path() != i.snap.root_agent
        || root.boot_id != i.key()
        || i.snap.root_agent != format!("/agent/{}", root.root_pid)
    {
        return vec![];
    }
    i.snap
        .completed
        .iter()
        .filter(|item| {
            i.snap
                .actions
                .iter()
                .any(|a| a.in_current_turn && a.id == item.action_id)
        })
        .map(|item| (root.clone(), item.clone()))
        .collect()
}

pub(super) fn receipts(store: Store) -> View {
    view().child(when(
        move || !visible(store).is_empty(),
        move || {
            column().gap(px(6.)).child(each(
                move || visible(store),
                content_hash,
                move |item, _| {
                    let (root, source) = item.get();
                    let title = source.kept_as.as_deref().unwrap_or(&source.role);
                    let mut line = row()
                        .items_center()
                        .gap(px(8.))
                        .child(small(preview(title, 60)).truncate())
                        .child(caption(format!("pid {} · completed", source.child_pid)))
                        .child(view().flex_1());
                    if source.kept_as.is_some() {
                        return column().child(line.child(caption("Kept")));
                    }
                    let editing = signal(false);
                    let name = signal(source.role.clone());
                    let save = move || {
                        if !editing.get_untracked() || store.quitting.get_untracked() {
                            return;
                        }
                        if !visible(store)
                            .iter()
                            .any(|(r, c)| r == &root && c == &source)
                        {
                            store.toast.set(Some((
                                "Receipt changed. Open the current Root.".into(),
                                false,
                            )));
                            return;
                        }
                        let Some(request) = source.request(&root, &name.get_untracked()) else {
                            store.toast.set(Some((
                                "Choose a single-line name up to 128 characters.".into(),
                                false,
                            )));
                            return;
                        };
                        editing.set(false);
                        store.send(Intent::Keep {
                            key: root.boot_id.clone(),
                            request: Box::new(request),
                        });
                    };
                    line = line.child(button("Keep…", Tone::Quiet, move || editing.set(true)));
                    column().gap(px(5.)).child(line).child(when(
                        move || editing.get(),
                        move || {
                            let save = save.clone();
                            row()
                                .gap(px(8.))
                                .items_center()
                                .child(
                                    view()
                                        .flex_1()
                                        .border_1()
                                        .border_color(ink::line_strong)
                                        .p(px(8.))
                                        .child(
                                            input()
                                                .auto_focus(true)
                                                .placeholder("Workstream name")
                                                .value(move || name.get())
                                                .on_change(move |s: &str| name.set(s.into())),
                                        ),
                                )
                                .child(button("Cancel", Tone::Quiet, move || editing.set(false)))
                                .child(button("Keep work", Tone::Primary, save))
                        },
                    ))
                },
            ))
        },
    ))
}
