//! /delegate selects an execution owner. Sending still belongs to the
//! existing project or checkpoint review. Never submit the directive to a model.
use super::*;
use crate::{palette::Command, work::Destination};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Review {
    boot: String,
    draft: String,
    pub(super) goal: String,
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
    }
    pub(super) fn sent(&self, store: Store) {
        store.draft.set(String::new());
        store.desktop.route.set(None);
    }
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
    let close = move || store.desktop.delegation.set(false);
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
        store.desktop.delegation.set(false);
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
    for change in ["move", "edit", "unchanged"] {
        let (mut h, (store, mut intents)) = AgentCoreHarness::mount_with(|| {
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
            store.instances.set(vec![host]);
            store.select_instance(&boot);
            store
                .desktop
                .owner
                .set(crate::desktop::Target::Agent(boot, "/agent/8".into()));
            on_host_event("open", move |_| {
                let cmd = "/delegate Review notes";
                store.draft.set(cmd.into());
                assert!(crate::canvas::run_local_slash_command(store, cmd));
            });
            on_host_event("edit", move |_| store.draft.set("new".into()));
            on_host_event("move", move |c| {
                assert_eq!(store.draft.get(), "/delegate Review notes");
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
        press(&mut h, "alan.root.resume.docs");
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
        assert_eq!(request.task, "Review notes");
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
