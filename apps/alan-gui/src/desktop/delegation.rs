//! A user-confirmed delegation is input to a concrete Root. Only the runtime
//! can create a child and supply its address through /agent.
use crate::{
    components::*,
    state::{Link, Store},
    worker::Intent,
};
use nsh_core::{
    element::input,
    keymap::{OverFocused, When},
    prelude::*,
};

pub(crate) fn parse_control(bytes: &[u8]) -> Option<(&'static str, u64)> {
    let (status, rev) = std::str::from_utf8(bytes).ok()?.split_once(' ')?;
    let action = match status {
        "active" => "takeover",
        "waiting" => "grant",
        "held" => "handback",
        _ => return None,
    };
    Some((action, rev.parse().ok()?))
}

pub(crate) fn control_item(store: Store) -> Option<crate::palette::Item> {
    let i = store.visible_agent()?;
    let (action, rev) = i.snap.delegation?;
    let (label, hint) = match action {
        "takeover" => (
            "Take over",
            "Block external input and pause the queue. The current turn can finish.",
        ),
        "handback" => ("Hand back", "Return control without resuming the queue"),
        "grant" => (
            "Allow control",
            "Let the waiting connection operate this Agent",
        ),
        _ => return None,
    };
    Some(crate::palette::Item {
        label: label.into(),
        hint: hint.into(),
        command: crate::palette::Command::Delegation(i.key().into(), i.agent_path(), action, rev),
    })
}

pub(crate) fn guide_item(store: Store) -> Option<crate::palette::Item> {
    let mut item = control_item(store)?;
    if store.with_focused(|i| i.snap.activity) != Some(crate::model::Activity::Running)
        || store
            .draft
            .with(|s| s.trim().is_empty() || s.starts_with(['!', '/']))
    {
        return None;
    }
    let crate::palette::Command::Delegation(key, path, _, revision) = item.command else {
        return None;
    };
    item.command = crate::palette::Command::Guide(key, path, revision);
    item.label = "Add to current turn".into();
    item.hint = format!(
        "Send this draft to the current turn  {}",
        crate::platform_chrome::PlatformChrome::current().mod_return()
    );
    Some(item)
}

pub(crate) fn apply(store: Store, command: &crate::palette::Command) {
    if matches!(command, crate::palette::Command::Guide(..))
        && guide_item(store).is_some_and(|item| &item.command == command)
    {
        if store.composer_in_view(None) {
            store.submit(true);
        }
    } else if let crate::palette::Command::Delegation(key, agent, verb, revision) = command
        && control_item(store).is_some_and(|item| &item.command == command)
    {
        store.send(Intent::Control {
            key: key.clone(),
            agent: agent.clone(),
            operation: crate::worker::Control::Delegation(verb, *revision),
        });
    } else {
        store
            .toast
            .set(Some(("Agent changed. Check control again.".into(), false)));
    }
}

pub(crate) fn control_row(store: Store) -> impl IntoElement {
    each(
        move || control_item(store).into_iter().collect::<Vec<_>>(),
        |item: &crate::palette::Item| format!("{:?}", item.command),
        move |item, _| {
            let item = item.get();
            let label = match &item.command {
                crate::palette::Command::Delegation(_, _, "takeover", _) => {
                    "External agent has control"
                }
                crate::palette::Command::Delegation(_, _, "handback", _) => "You have control",
                _ => "External agent requests control",
            };
            row().gap(px(2.)).pl(px(13.)).child(small(label)).child(
                row()
                    .h(px(28.))
                    .px(px(8.))
                    .cursor_pointer()
                    .hover(|s| s.bg(ink::hover()))
                    .on_press(move || crate::palette::run(store, &item.command))
                    .tooltip(super::hint(item.hint))
                    .child(small(item.label).text_color(ink::accent)),
            )
        },
    )
}

fn current(store: Store) -> Option<(crate::work::ProjectRoot, String)> {
    let i = store.focused()?;
    if i.link != Link::Live || !i.snap_current() || i.snap.child_issue.is_some() {
        return None;
    }
    let target = i.snap.project_root.as_ref()?;
    let belongs_to_root_tree = i.agent_path() == i.snap.root_agent
        || i.snap
            .processes
            .iter()
            .any(|p| p.agent_path == i.agent_path() && p.parent_pid == Some(target.root_pid));
    if target.boot_id != i.key()
        || format!("/agent/{}", target.root_pid) != i.snap.root_agent
        || !belongs_to_root_tree
    {
        return None;
    }
    Some((
        target.clone(),
        format!("{} · {}", i.label(), i.candidate.short_id()),
    ))
}

fn pin_project(store: Store) -> Signal<Option<(crate::work::ProjectRoot, String)>> {
    let initial_boot = store.focus.get_untracked();
    let selected = signal(current(store));
    // A tile can be focused before the first snapshot. Bind at most once to
    // the original boot, never to whichever project happened to finish first.
    effect(move || {
        if selected.get_untracked().is_none()
            && let Some(pair) = current(store)
            && initial_boot.as_ref() == Some(&pair.0.boot_id)
        {
            selected.set(Some(pair));
        }
    });
    selected
}

mod resume;
pub(crate) use resume::select_work;

fn uncertain(
    root: &crate::work::ProjectRoot,
    writes: &[crate::submissions::InputWrite],
    task: Option<&alan_agent_protocol::NewAgentRequest>,
) -> Option<alan_agent_protocol::NewAgentRequest> {
    writes
        .iter()
        .rev()
        .filter_map(|w| w.creation.as_deref())
        .find(|req| root.owns(req) && task.is_none_or(|t| t.role == req.role && t.task == req.task))
        .cloned()
}

pub(crate) fn render(store: Store) -> View {
    if let Some(selected) = store.desktop.resuming.get_untracked() {
        return resume::render(store, selected);
    }
    let open = store.desktop.delegation;
    let selected = pin_project(store);
    let retry = store
        .desktop
        .failed_creations
        .with_untracked(|list| {
            list.iter()
                .rev()
                .find(|req| {
                    selected
                        .get_untracked()
                        .is_some_and(|(root, _)| root.owns(req))
                })
                .cloned()
        })
        .or_else(|| uncertain(&selected.get_untracked()?.0, &store.focused()?.writes, None));
    let name = signal(retry.as_ref().map(|r| r.role.clone()).unwrap_or_default());
    let task = signal(retry.as_ref().map(|r| r.task.clone()).unwrap_or_default());
    let error = signal(String::new());
    let close = move || open.set(false);
    let send = move || {
        if !open.get_untracked() || store.quitting.get_untracked() {
            return;
        }
        let Some((root, _)) = selected
            .get_untracked()
            .filter(|(root, _)| current(store).is_some_and(|(now, _)| now == *root))
        else {
            error.set("Open a live bound project and choose New Agent there.".into());
            return;
        };
        let mut request = match root.request(&name.get_untracked(), &task.get_untracked()) {
            Ok(req) => req,
            Err(reason) => {
                error.set(reason.into());
                return;
            }
        };
        if let Some(old) = &retry {
            if old.role == request.role && old.task == request.task {
                request.id = old.id;
            }
            store
                .desktop
                .failed_creations
                .update(|list| list.retain(|r| r != old));
        }
        // A live project or a missing acknowledgement can arrive after
        // the form opens. Match the actual task again before writing.
        if let Some(previous) = store
            .focused()
            .and_then(|i| uncertain(&root, &i.writes, Some(&request)))
        {
            request.id = previous.id;
        }
        close();
        store.toast.set(Some((
            format!("Requesting · {}", crate::state::preview(&request.role, 64)),
            true,
        )));
        store.send(Intent::NewAgent {
            key: root.boot_id,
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
        .child(mono(move || {
            selected
                .get()
                .map(|(_, label)| label)
                .unwrap_or_else(|| "Waiting for a live bound project…".into())
        }))
        .child(title("Agent name"))
        .child(field(
            error,
            true,
            name,
            "e.g. Release reviewer",
            false,
            send_name,
        ))
        .child(title("First task"))
        .child(
            field(
                error,
                false,
                task,
                "Describe what this Agent should do…",
                true,
                send_task,
            )
            .h(px(94.)),
        )
        .child(small(
            "Runs in the background with read-only access. Find the Agent in Quick Open.",
        ))
        .child(when(
            move || !error.get().is_empty(),
            move || small(move || error.get()).text_color(ink::danger),
        ))
        .child(
            row()
                .justify_end()
                .child(button("Cancel", Tone::Quiet, close))
                .child(button("Create Agent", Tone::Primary, send)),
        );
    panel("New Agent", form, close)
}

fn field(
    error: Signal<String>,
    focus: bool,
    value: Signal<String>,
    placeholder: &'static str,
    multi: bool,
    on_submit: impl Fn() + 'static,
) -> View {
    view()
        .p(px(10.))
        .border_1()
        .border_color(ink::line_strong)
        .child(
            {
                let field = input().multiline(multi);
                if multi {
                    field.h_full().submit_behavior(SubmitBehavior::Submit)
                } else {
                    field
                }
            }
            .auto_focus(focus)
            .placeholder(placeholder)
            .text_size(px(ts::BODY))
            .value(move || value.get())
            .on_change(move |s: &str| {
                value.set(s.into());
                error.set(String::new());
            })
            .on_submit(move |_: &str| on_submit()),
        )
}

fn panel(label: &'static str, form: View, close: impl Fn() + Copy + 'static) -> View {
    let panel = column()
        .w(px(454.))
        .gap(px(0.))
        .border_1()
        .border_color(ink::muted)
        .shadow(floating())
        .bg(ink::card)
        .child(
            row()
                .h(px(35.))
                .px(px(12.))
                .bg(super::surface::tag_color(true))
                .child(mono(label).font_weight(FontWeight::BOLD))
                .child(view().flex_1())
                .child(button("Esc", Tone::Quiet, close)),
        )
        .child(form);
    crate::centered_layer(crate::backdrop_view().on_press(close), panel)
}

#[cfg(test)]
mod tests {
    use crate::work::ProjectRoot;
    #[test]
    fn stale_handoff_cannot_follow_focus_or_a_new_grant() {
        use super::*;
        use crate::agent_bridge::tests::mock_live_instance;
        let (mut harness, store) =
            nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        harness.with_agent(move |_| {
            let mut a = mock_live_instance("a", "/agent/8", "/agent/8");
            a.snap.delegation = parse_control(b"held 42");
            let mut b = a.clone();
            b.candidate.status.boot_id = "b".into();
            store.instances.set(vec![a, b]);
            store.open_agent("a".into(), "/agent/8".into(), false);
            let old = control_item(store).unwrap();
            assert_eq!(old.label, "Hand back");
            store.open_agent("b".into(), "/agent/8".into(), false);
            apply(store, &old.command);
            assert!(store.toast.get().unwrap().0.contains("Agent changed"));
            store.open_agent("a".into(), "/agent/8".into(), false);
            store
                .instances
                .update(|list| list[0].snap.delegation = parse_control(b"waiting 43"));
            assert_eq!(control_item(store).unwrap().label, "Allow control");
            store.toast.set(None);
            apply(store, &old.command);
            assert!(store.toast.get().unwrap().0.contains("Agent changed"));
            assert!(parse_control(b"none").is_none());
        });
    }
    #[test]
    fn a_slow_start_can_resolve_only_the_boot_that_opened_the_form() {
        use crate::agent_bridge::tests::mock_live_instance;
        use nsh_ui_sdk::AgentCoreHarness;
        let (mut harness, (store, selection)) = AgentCoreHarness::mount_with(|| {
            let store = super::Store::new();
            store.focus.set(Some("first".into()));
            let first = mock_live_instance("first", "/agent/8", "/agent/8");
            let mut second = mock_live_instance("second", "/agent/8", "/agent/8");
            second.snap.project_root = Some(ProjectRoot {
                boot_id: "second".into(),
                project_key: "b".into(),
                root_pid: 8,
                root_rollout_id: None,
            });
            store.instances.set(vec![first, second]);
            let selection = super::pin_project(store);
            (super::view(), (store, selection))
        });
        harness.with_agent(move |_| {
            store.focus.set(Some("second".into()));
        });
        harness.with_agent(move |_| {
            assert!(selection.get_untracked().is_none());
            store.instances.update(|list| {
                list[0].snap.project_root = Some(ProjectRoot {
                    boot_id: "first".into(),
                    project_key: "a".into(),
                    root_pid: 8,
                    root_rollout_id: None,
                })
            });
            store.focus.set(Some("first".into()));
        });
        harness.with_agent(move |_| {
            assert_eq!(selection.get_untracked().unwrap().0.project_key, "a");
            store.focus.set(Some("second".into()));
        });
        harness
            .with_agent(move |_| assert_eq!(selection.get_untracked().unwrap().0.project_key, "a"));
    }
    #[test]
    fn scoped_peer_never_inherits_canonical_roots_project_binding() {
        use crate::agent_bridge::tests::mock_live_instance;
        use nsh_ui_sdk::AgentCoreHarness;
        let (mut harness, store) = AgentCoreHarness::mount_with(|| {
            let store = super::Store::new();
            store.focus.set(Some("canonical".into()));
            let mut inst = mock_live_instance("canonical", "/agent/8", "/agent/21");
            inst.snap.project_root = Some(ProjectRoot {
                boot_id: "canonical".into(),
                project_key: "root-proj".into(),
                root_pid: 8,
                root_rollout_id: None,
            });
            inst.snap.processes = vec![
                crate::model::ProcessNode {
                    pid: 8,
                    agent_path: "/agent/8".into(),
                    parent_pid: None,
                    title: "Root".into(),
                    status: "running".into(),
                },
                crate::model::ProcessNode {
                    pid: 21,
                    agent_path: "/agent/21".into(),
                    parent_pid: None,
                    title: "Scoped".into(),
                    status: "running".into(),
                },
            ];
            store.instances.set(vec![inst]);
            (super::view(), store)
        });
        harness.with_agent(move |_| {
            assert!(super::current(store).is_none());
        });
    }
    #[test]
    fn lost_creation_ack_reopens_the_original_request_until_admission() {
        let root = ProjectRoot {
            boot_id: crate::client::fresh_uuid_v4(),
            project_key: "project".into(),
            root_pid: 7,
            root_rollout_id: None,
        };
        let req = root.request("reviewer", "inspect the patch").unwrap();
        let mut writes = vec![
            crate::work::creation_write("/agent/7", &req, Err(alan_ap::ErrorCode::Io)).unwrap(),
        ];
        assert_eq!(super::uncertain(&root, &writes, None).as_ref(), Some(&req));
        assert!(
            super::uncertain(
                &ProjectRoot {
                    root_pid: 8,
                    ..root.clone()
                },
                &writes,
                None
            )
            .is_none()
        );
        let edited = root.request("reviewer", "different task").unwrap();
        assert!(super::uncertain(&root, &writes, Some(&edited)).is_none());
        let retry = root.request(&req.role, &req.task).unwrap();
        writes.push(
            crate::work::creation_write("/agent/7", &edited, Err(alan_ap::ErrorCode::Io)).unwrap(),
        );
        assert_eq!(
            super::uncertain(&root, &writes, Some(&retry)).unwrap().id,
            req.id
        );
        writes.pop();
        let mut snap = crate::client::Snapshot {
            agent: "/agent/7".into(),
            ..Default::default()
        };
        snap.queue.known = true;
        snap.queue.revision = 1;
        snap.queue.pending_submission_ids.push(req.id.to_string());
        crate::submissions::reconcile(&mut writes, &snap);
        assert!(super::uncertain(&root, &writes, None).is_none());
    }

    #[test]
    fn task_text_cannot_change_request_mode_or_become_a_command() {
        let root = ProjectRoot {
            boot_id: crate::client::fresh_uuid_v4(),
            project_key: "project".into(),
            root_pid: 7,
            root_rollout_id: None,
        };
        let req = root
            .request("reviewer", r#"!pwd "read_only":false"#)
            .expect("request");
        assert!(root.owns(&req));
        let submission = req.clone().into_submission().expect("typed input");
        assert_eq!(
            submission.intent,
            alan_agent_protocol::InputIntent::ForceAgent
        );
        assert_eq!(submission.id, req.id.to_string());
        assert!(root.request("", "task").is_err());
        assert!(root.request("reviewer", &"a".repeat(1001)).is_err());
    }
}
