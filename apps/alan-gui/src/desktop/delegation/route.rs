//! The Root composer selects an execution owner. Sending still belongs to the
//! existing project or checkpoint review. Never submit the directive to a model.
use super::*;
use crate::{palette::Command, work::Destination};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Review {
    boot: String,
    draft: String,
    pub(super) goal: String,
    pub(super) automatic: Option<Box<Command>>,
}

fn attached(store: Store) -> bool {
    let scope = crate::canvas::live_scope_key(store);
    !store.mount_chips.with_untracked(Vec::is_empty)
        || store.composer_chips.with_untracked(|c| c.has_any(&scope))
}

impl Review {
    fn offers(&self, item: &Command) -> bool {
        match item {
            Command::Work(work) => {
                work.root.boot_id == self.boot && matches!(work.destination, Destination::Resume(_))
            }
            Command::StartProject(boot, ..) => *boot == self.boot,
            _ => false,
        }
    }

    pub(super) fn current(&self, store: Store) -> bool {
        store.desktop.delegation.get_untracked()
            && dispatch::root(store).as_ref() == Some(&self.boot)
            && !attached(store)
            && store.draft.get_untracked() == self.draft
            && store.desktop.route.get_untracked().as_ref() == Some(self)
            && self
                .automatic
                .as_deref()
                .is_none_or(|cmd| self.resolve(store).as_ref() == Some(cmd))
    }
    pub(super) fn sent(&self, store: Store) {
        store.draft.set(String::new());
    }
}

// Only an addressed request can open a review. Never mine model output or
// the conversation history for a destination.
#[derive(Debug, PartialEq)]
enum Address<'a> {
    Project(&'a str),
    Stream(&'a str),
}

const PATTERNS: [(&str, &str, bool); 5] = [
    ("在", "项目", false),
    ("让", "项目", false),
    ("继续", "工作流", true),
    ("in ", " project,", false),
    ("continue ", " workstream,", true),
];

fn address(text: &str) -> Option<(Address<'_>, &str)> {
    let text = text.trim_start();
    let text = text
        .strip_prefix("请帮我")
        .or_else(|| text.strip_prefix("帮我"))
        .or_else(|| text.strip_prefix("请"))
        .or_else(|| text.strip_prefix("please "))
        .unwrap_or(text)
        .trim_start();
    for (lead, marker, stream) in PATTERNS {
        let Some(body) = text.strip_prefix(lead) else {
            continue;
        };
        let (name, task) = body
            .strip_prefix("the ")
            .unwrap_or(body)
            .split_once(marker)?;
        let name = name.trim();
        let task = task.trim_start_matches(['中', '里', ' ', '，', ',', '：', ':']);
        if name.is_empty()
            || task.is_empty()
            || ["不要", "别", "do not ", "don't "]
                .iter()
                .any(|v| task.starts_with(v))
        {
            return None;
        }
        let owner = if stream {
            Address::Stream(name)
        } else {
            Address::Project(name)
        };
        return Some((owner, task));
    }
    None
}

impl Review {
    fn resolve(&self, store: Store) -> Option<Command> {
        let text = self.draft.to_ascii_lowercase();
        let (owner, task) = address(&text)?;
        // A second address can belong to either kind of owner, including
        // one missing from this Host. Never send both tasks to the first.
        if PATTERNS.into_iter().any(|(lead, marker, _)| {
            task.rsplit_once(marker.trim_end_matches(','))
                .is_some_and(|(before, _)| before.contains(lead))
        }) {
            return None;
        }
        match owner {
            Address::Project(name) => store.projects.with_untracked(|projects| {
                let mut matches = projects.iter().filter(|p| {
                    p.canonical_root_path.to_str().is_some_and(|path| {
                        std::path::Path::new(&path.to_ascii_lowercase()).ends_with(name)
                    })
                });
                let p = matches.next()?;
                if matches.next().is_some()
                    || p.grant_ref.is_some()
                    || projects.iter().any(|other| {
                        if other == p {
                            return false;
                        }
                        let label = other.display_name().to_ascii_lowercase();
                        task.match_indices(&label).any(|(i, _)| {
                            let word =
                                |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
                            !task[..i].ends_with(word) && !task[i + label.len()..].starts_with(word)
                        })
                    })
                {
                    return None;
                }
                Some(Command::StartProject(
                    self.boot.clone(),
                    p.project_key.clone(),
                    p.canonical_root_path.clone(),
                ))
            }),
            Address::Stream(name) => {
                let mut choices = crate::palette::items_with_work(store, true)
                    .into_iter()
                    .map(|i| i.command)
                    .filter(|cmd| {
                        matches!(cmd, Command::Work(w) if w.name.eq_ignore_ascii_case(name))
                            && self.offers(cmd)
                    });
                let work = choices.next()?;
                choices.next().is_none().then_some(work)
            }
        }
    }
}

pub(crate) fn suggest(store: Store, draft: &str) -> bool {
    if address(&draft.to_ascii_lowercase()).is_none() {
        return false;
    }
    let Some(boot) = dispatch::root(store) else {
        return false;
    };
    let mut review = Review {
        boot,
        draft: draft.into(),
        goal: draft.into(),
        automatic: None,
    };
    if attached(store) {
        store.toast.set(Some((
            "Remove attachments before delegating this goal.".into(),
            false,
        )));
        return true;
    }
    let Some(command) = review.resolve(store) else {
        store.toast.set(Some((
            "Draft kept. Name one available project or Workstream. Use /delegate to choose.".into(),
            false,
        )));
        return true;
    };
    review.automatic = Some(Box::new(command.clone()));
    store.delegate();
    store.desktop.route.set(Some(review));
    match command {
        Command::StartProject(boot, key, dir) => {
            dispatch::choose_goal(store, &boot, &key, &dir, draft.into(), None)
        }
        Command::Work(work) => resume::select_work(store, &work),
        _ => unreachable!(),
    }
    true
}

pub(crate) fn open(store: Store, goal: &str) {
    let Some(boot) = dispatch::root(store) else {
        store.toast.set(Some((
            "Use /delegate in the local Root conversation.".into(),
            false,
        )));
        return;
    };
    if attached(store) {
        store.toast.set(Some((
            "Remove attachments before delegating this goal.".into(),
            false,
        )));
        return;
    }
    let review = Review {
        boot,
        draft: store.draft.get_untracked(),
        goal: goal.to_owned(),
        automatic: None,
    };
    store.delegate();
    store.desktop.route.set(Some(review));
}

pub(super) fn render(store: Store, review: Review) -> View {
    view().child(dynamic(move || {
        if let Some(request) = store.desktop.dispatch.get() {
            return dispatch::render(store, request, Some(review.clone()));
        }
        if let Some(selected) = store.desktop.resuming.get() {
            return resume::render(store, selected, Some(review.clone()));
        }
        untracked(|| picker(store, &review))
    }))
}

fn picker(store: Store, review: &Review) -> View {
    let close = move || store.close_delegation();
    let mut choices = column().gap(px(6.));
    let options = crate::palette::items_with_work(store, true)
        .into_iter()
        .filter(|item| review.offers(&item.command))
        .collect::<Vec<_>>();
    if options.is_empty() {
        choices = choices.child(small("No available Workstream or bound project."));
    }
    for item in options {
        let initial = review.clone();
        let label = item.label;

        let pick = match item.command {
            Command::Work(work) => {
                let id = format!("alan.root.resume.{}", work.name);
                button(
                    format!("Resume · {} · {label}", work.name),
                    Tone::Quiet,
                    move || {
                        if initial.current(store) {
                            resume::select_work(store, &work);
                        }
                    },
                )
                .test_id(&id)
            }
            Command::StartProject(boot, key, dir) => {
                let id = format!("alan.root.route.{key}");
                button(label, Tone::Quiet, move || {
                    if initial.current(store) {
                        dispatch::choose_goal(store, &boot, &key, &dir, initial.goal.clone(), None);
                    }
                })
                .test_id(&id)
            }
            _ => continue,
        };
        choices = choices.child(pick);
    }
    let form = column()
        .p(px(18.))
        .gap(px(10.))
        .child(small(crate::state::preview(&review.goal, 160)))
        .child(small(
            "Continue a checkpoint or review a new project session.",
        ))
        .child(scroll().max_h(px(270.)).child(choices));
    panel("Delegate from Root", form, close)
}

#[test]
fn directive_stays_local_and_cannot_outlive_its_owner_or_draft() {
    use crate::agent_bridge::tests::mock_live_instance;
    let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
    h.with_agent(move |_| {
        let cmd = "/delegate Check A";
        let mut host = mock_live_instance("boot", "/agent/8", "/agent/8");
        host.snap.root_known = true;
        host.snap.observed = Some(std::time::Instant::now());
        store.instances.set(vec![host.clone()]);
        store.select_instance("boot");
        store.desktop.owner.set(crate::desktop::Target::Agent(
            "boot".into(),
            "/agent/8".into(),
        ));
        store.draft.set(cmd.into());
        assert!(crate::canvas::run_local_slash_command(store, cmd));
        assert!(store.desktop.route.get().is_none());
        assert_eq!(store.draft.get(), cmd);
        host.candidate.runtime_dir = crate::discovery::canonical_runtime_dir().unwrap();
        store.instances.set(vec![host]);
        assert!(crate::canvas::run_local_slash_command(store, cmd));
        let review = store.desktop.route.get().unwrap();
        assert_eq!(review.goal, "Check A");
        assert!(review.current(store));
        let project = |boot: &str| Command::StartProject(boot.into(), "p".into(), "/work".into());
        assert!(review.offers(&project("boot")));
        assert!(!review.offers(&project("elsewhere")));
        store.desktop.route.set(None);
        assert!(!review.current(store));
        store
            .mount_chips
            .set(vec![crate::model::MountChip::new("/work".into(), false)]);
        open(store, "Check A");
        assert!(store.desktop.route.get().is_none());
        store.mount_chips.set(vec![]);
        let scope = crate::canvas::live_scope_key(store);
        store.composer_chips.update(|c| {
            assert!(c.add_reference(&scope, "/work/report".into(), String::new()));
        });
        open(store, "Check A");
        assert!(store.desktop.route.get().is_none());
        store.desktop.route.set(Some(review.clone()));
        assert!(!review.current(store));
        store.composer_chips.update(|c| c.remove_scope(&scope));
        use crate::desktop::scope::{HostScope, MachineScope};
        store
            .desktop
            .scope
            .set(MachineScope::Host(HostScope::LocalVm));
        assert!(!review.current(store));
        store.desktop.scope.set(MachineScope::All);
        assert!(review.current(store));
        store.draft.set("next".into());
        assert!(!review.current(store));
        store.draft.set(cmd.into());
        store.close_delegation();
        assert!(!review.current(store));
        assert_eq!(store.draft.get(), cmd);
        assert!(!crate::canvas::run_local_slash_command(
            store,
            "/delegate/file"
        ));
        assert!(crate::canvas::run_local_slash_command(store, "/delegate"));
        assert_eq!(store.draft.get(), "/delegate ");
    });
}

#[test]
fn delegation_uses_the_reviewed_checkpoint_and_exact_task() {
    use crate::desktop::product_gate::attention::press_id as press;
    use crate::{
        agent_bridge::tests::mock_live_instance,
        work::{Choice, ProjectRoot},
    };
    use nsh_ui_sdk::AgentCoreHarness;
    for (change, natural) in [
        ("move", false),
        ("edit", false),
        ("unchanged", false),
        ("move", true),
        ("edit", true),
        ("unchanged", true),
        ("cancel", true),
        ("escape", false),
    ] {
        let cmd = if natural {
            "请继续 docs 工作流，核对日志"
        } else {
            "/delegate Review notes"
        };
        let (mut h, (store, mut intents)) = AgentCoreHarness::mount_with(move || {
            let store = Store::new();
            let boot = crate::client::fresh_uuid_v4();
            let mut host = mock_live_instance(&boot, "/agent/8", "/agent/8");
            host.candidate.runtime_dir = crate::discovery::canonical_runtime_dir().unwrap();
            host.snap.root_known = true;
            host.snap.observed = Some(std::time::Instant::now());
            let root = ProjectRoot {
                boot_id: boot.clone(),
                project_key: "paper".into(),
                root_pid: 8,
                root_rollout_id: None,
            };
            host.snap.project_root = Some(root.clone());
            host.snap.work.push(Choice {
                origin: None,
                persistent: Some(true),
                root,
                name: "docs".into(),
                title: "Review".into(),
                destination: Destination::Resume("f".repeat(64)),
            });
            // A second eligible stream with the same title is not a match.
            host.snap.work.push(Choice {
                name: "docs-extra".into(),
                destination: Destination::Resume("b".repeat(64)),
                ..host.snap.work[0].clone()
            });
            store.instances.set(vec![host]);
            store.select_instance(&boot);
            store
                .desktop
                .owner
                .set(crate::desktop::Target::Agent(boot, "/agent/8".into()));
            on_host_event("open", move |_| {
                store.draft.set(cmd.into());
                if natural {
                    for mixed in [
                        "Continue docs workstream, and continue docs-extra workstream, fix both",
                        "继续 docs 工作流，并继续 docs-extra 工作流，核对日志",
                        "Continue docs workstream, in the paper project, check links",
                        "请在 paper 项目里核对日志，并继续 docs 工作流",
                        "Continue docs workstream, and continue missing workstream",
                    ] {
                        store.draft.set(mixed.into());
                        assert!(suggest(store, mixed));
                        assert!(!store.desktop.delegation.get(), "{mixed}");
                        assert_eq!(store.draft.get(), mixed);
                    }
                    store.draft.set(cmd.into());
                    assert!(suggest(store, cmd));
                } else {
                    assert!(crate::canvas::run_local_slash_command(store, cmd));
                }
            });
            on_host_event("edit", move |_| store.draft.set("new".into()));
            on_host_event("palette", move |_| {
                assert!(!store.desktop.delegation.get());
                assert!(store.desktop.route.get().is_none());
                assert_eq!(store.draft.get(), cmd);
                store.draft.set("different personal draft".into());
                let next = store.instances.get()[0].snap.work[1].clone();
                crate::palette::run(store, &Command::Work(Box::new(next)));
            });
            on_host_event("move", move |c| {
                assert_eq!(store.draft.get(), cmd);
                store.instances.update(|v| {
                    v[0].snap.work[0].destination =
                        Destination::Resume(c.as_str().unwrap().repeat(64))
                });
            });
            (
                crate::overlay(store, move || store.desktop.delegation.get(), super::render),
                (store, store.record_intents()),
            )
        });
        h.core_mut().host_event("open", &serde_json::Value::Null);
        if !natural {
            press(&mut h, "alan.root.resume.docs");
        }
        if matches!(change, "cancel" | "escape") {
            if change == "cancel" {
                press(&mut h, "alan.root.resume.cancel");
            } else {
                h.with_agent(move |_| crate::shell_controls::handle_escape(store));
            }
            let _ = h.core_mut().commit();
            h.core_mut().host_event("palette", &serde_json::Value::Null);
            use nsh_core::{EventKind, EventPayload, MountItem};
            let core = h.core_mut();
            let frame = core.commit().unwrap();
            let confirm = crate::desktop::product_gate::attention::button_id(
                &frame.items,
                "alan.root.resume.confirm",
            )
            .unwrap();
            let input = frame
                .items
                .iter()
                .find_map(|item| match item {
                    MountItem::Create { id, .. } if core.listens(*id, EventKind::ChangeText) => {
                        Some(*id)
                    }
                    _ => None,
                })
                .unwrap();
            assert!(core.component_event(
                input,
                EventKind::ChangeText,
                &EventPayload::Text {
                    text: "independent task".into(),
                    count: 1
                }
            ));
            assert!(core.component_event(confirm, EventKind::Press, &EventPayload::None));
            let Intent::Resume { request, .. } = intents.try_recv().unwrap() else {
                panic!()
            };
            assert_eq!(request.stream_name, "docs-extra");
            assert_eq!(request.task, "independent task");
            assert!(intents.try_recv().is_err());
            h.with_agent(move |_| assert_eq!(store.draft.get(), "different personal draft"));
            continue;
        }
        if change != "unchanged" {
            h.core_mut().host_event(change, &serde_json::json!("a"));
        }
        press(&mut h, "alan.root.resume.confirm");
        if change != "unchanged" {
            assert!(intents.try_recv().is_err());
            h.with_agent(move |_| assert!(!store.draft.get().is_empty()));
            continue;
        }
        let Intent::Resume { key, request } = intents.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(key, request.boot_id.to_string());
        assert_eq!(request.project_key, "paper");
        assert_eq!(request.stream_name, "docs");
        assert_eq!(request.checkpoint_sha256, "f".repeat(64));
        assert_eq!(request.task, if natural { cmd } else { "Review notes" });
        assert!(intents.try_recv().is_err());
        h.with_agent(move |_| assert!(store.draft.get().is_empty()));
    }
}

#[test]
fn picker_only_offers_resumable_work_on_the_reviewed_host() {
    use crate::work::{Choice, ProjectRoot};
    let review = Review {
        boot: "current".into(),
        draft: "/delegate inspect".into(),
        goal: "inspect".into(),
        automatic: None,
    };
    for (boot, destination, expected) in [
        ("current", Destination::Resume("c".repeat(64)), true),
        ("other", Destination::Resume("c".repeat(64)), false),
        ("current", Destination::Inspect("not ready".into()), false),
        ("other", Destination::Inspect("not ready".into()), false),
    ] {
        let choice = Choice {
            root: ProjectRoot {
                boot_id: boot.into(),
                project_key: "docs".into(),
                root_pid: 8,
                root_rollout_id: None,
            },
            name: "audit".into(),
            title: "Go".into(),
            destination,
            origin: None,
            persistent: Some(true),
        };
        assert_eq!(review.offers(&Command::Work(Box::new(choice))), expected);
    }
}

#[test]
fn natural_routing_requires_a_single_bound_destination() {
    use nsh_ui_sdk::AgentCoreHarness;
    let (mut h, store) = AgentCoreHarness::mount_with(|| (view(), Store::new()));
    h.with_agent(move |_| {
        const TASK: &str = "请让 Alpha 项目检查 alpha 的 betas 和 beta-test 日志";
        store.draft.set(TASK.into());
        assert!(!suggest(store, TASK));
        dispatch::test_root(store, "boot");
        store.draft.set(TASK.into());
        let mut intents = store.record_intents();
        let dir = tempfile::tempdir().unwrap();
        let project = |name: &str| {
            let path = dir.path().canonicalize().unwrap().join(name);
            std::fs::create_dir_all(&path).unwrap();
            serde_json::from_value::<crate::cli_bridge::ProjectRecordDto>(serde_json::json!({
                "project_key":name, "canonical_root_path":path
            }))
            .unwrap()
        };
        let mut alpha = project("alpha");
        let beta = project("beta");
        store.projects.set(vec![alpha.clone(), beta]);
        for text in [
            "Alpha 做到哪了？",
            "不要在 Alpha 项目中操作",
            "在 Alpha 项目中不要修改",
            "请在 项目中测试",
            "请继续 Alpha 工作流",
            "in the alpha project, don't deploy",
            "Explain 'In Alpha project, test'",
        ] {
            assert!(!suggest(store, text), "{text}");
        }
        for text in [
            "请在 Alpha 项目中核对 Beta 项目",
            "请帮我在 Alpha 项目中核对 Beta",
            "请在 Alpha 项目里核对Beta项目",
            "请让 Alpha 项目核对 beta",
            "请在 none 项目中测试",
            "Continue the docs workstream, review it",
        ] {
            assert!(suggest(store, text), "{text}");
            assert!(!store.desktop.delegation.get());
        }
        let scope = crate::canvas::live_scope_key(store);
        store.composer_chips.update(|c| {
            assert!(c.add_reference(&scope, "/work/report".into(), String::new()));
        });
        assert!(suggest(store, TASK));
        assert!(!store.desktop.delegation.get());
        store.composer_chips.update(|c| c.remove_scope(&scope));
        assert!(suggest(store, TASK));
        let review = store.desktop.route.get().unwrap();
        assert!(review.current(store));
        assert_eq!(
            store.desktop.dispatch.get().unwrap().directory,
            alpha.canonical_root_path
        );
        store.projects.set(vec![alpha.clone(), project("x/alpha")]);
        assert!(!review.current(store));
        alpha.grant_ref = Some("changed".into());
        store.projects.set(vec![alpha]);
        assert!(!review.current(store));
        assert_eq!(store.draft.get(), TASK);
        assert!(intents.try_recv().is_err());
    });
}

#[test]
fn natural_routing_preserves_normal_input_and_steering() {
    let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        dispatch::test_root(store, "boot");
        store.desktop.board.update(|board| {
            board.viewport = 1200.;
            board.open(store.desktop.owner.get(), false);
        });
        (view(), store)
    });
    h.with_agent(move |_| {
        let mut sent = store.record_intents();
        for (text, steer) in [
            ("Summarize the Alpha project", false),
            (":请在 Alpha 项目中核对日志", false),
            ("请在 Alpha 项目中核对日志", true),
        ] {
            store.draft.set(text.into());
            crate::canvas::submit_composer_or_slash(store, steer);
            let Intent::Submit {
                body,
                steer: actual,
                ..
            } = sent.try_recv().unwrap()
            else {
                panic!()
            };
            assert_eq!(actual, steer);
            assert_eq!(body, text);
        }
    });
}
