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
    planned: bool,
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

impl Review {
    fn resolve(&self, store: Store) -> Option<Command> {
        let work: Vec<_> = crate::palette::items_with_work(store, true)
            .into_iter()
            .filter_map(|item| match item.command {
                Command::Work(work) => Some(*work),
                _ => None,
            })
            .collect();
        if self.planned {
            return store.projects.with_untracked(|projects| {
                store.saved_grants.with_untracked(|grants| {
                    let snapshot = plan::PlanningSnapshot::from_inputs(
                        &self.boot, projects, grants, &work, false, false,
                    );
                    let candidate = plan::candidate::evaluate_candidate(&snapshot, &self.draft);
                    planned_confirmation_command(&self.boot, &candidate, projects, &work)
                })
            });
        }
        store.projects.with_untracked(|projects| {
            plan::evaluate_current_rules(&self.draft, false, false, &self.boot, projects, &work)
                .into_command()
        })
    }
}

fn planned_confirmation_command(
    boot: &str,
    candidate: &plan::CandidatePlan,
    projects: &[crate::cli_bridge::ProjectRecordDto],
    work: &[crate::work::Choice],
) -> Option<Command> {
    if !matches!(
        candidate.authority,
        plan::ProposalAuthority::NeedsConfirmation(_)
    ) {
        return None;
    }
    match (candidate.action, candidate.target.as_ref()) {
        (plan::PlanAction::StartNew, Some(plan::PlanTarget::Project(key))) => {
            let mut matches = projects.iter().filter(|p| p.project_key == *key);
            let p = matches.next()?;
            (matches.next().is_none() && p.grant_ref.is_none()).then(|| {
                Command::StartProject(
                    boot.to_owned(),
                    p.project_key.clone(),
                    p.canonical_root_path.clone(),
                )
            })
        }
        (plan::PlanAction::ResumeCheckpoint, Some(plan::PlanTarget::Workstream(name))) => {
            let mut matches = work.iter().filter(|w| {
                w.name.eq_ignore_ascii_case(name)
                    && w.root.boot_id == boot
                    && matches!(w.destination, Destination::Resume(_))
            });
            let choice = matches.next()?;
            matches
                .next()
                .is_none()
                .then(|| Command::Work(Box::new(choice.clone())))
        }
        _ => None,
    }
}

fn clarification_message(candidate: &plan::CandidatePlan) -> &'static str {
    if candidate.action == plan::PlanAction::HoldMultiGoal {
        return "Draft kept. Root handles one goal at a time; split goals or use /delegate.";
    }
    match candidate.authority {
        plan::ProposalAuthority::NeedsConfirmation(
            plan::ConfirmationReason::EscalateReadOnlyToWrite,
        ) => "Draft kept. Saved grant is read-only; authorize read/write access before editing.",
        plan::ProposalAuthority::Blocked(plan::BlockReason::AttachmentsPresent) => {
            "Remove attachments before delegating this goal."
        }
        plan::ProposalAuthority::Blocked(plan::BlockReason::SameNameCollision) => {
            "Draft kept. Name one project path; multiple projects share that name. Use /delegate to choose."
        }
        plan::ProposalAuthority::Blocked(plan::BlockReason::SimilarNames) => {
            "Draft kept. Name one available project or Workstream. Use /delegate to choose."
        }
        plan::ProposalAuthority::Blocked(plan::BlockReason::AmbiguousOwner) => {
            "Draft kept. Name one available project or Workstream. Use /delegate to choose."
        }
        plan::ProposalAuthority::Blocked(plan::BlockReason::UnknownTarget) => {
            "Draft kept. Name one available project or Workstream. Use /delegate to choose."
        }
        plan::ProposalAuthority::Blocked(plan::BlockReason::StaleBinding) => {
            "Draft kept. Project folder is unavailable; rebind the project before running."
        }
        plan::ProposalAuthority::Blocked(plan::BlockReason::RevokedGrant) => {
            "Draft kept. Saved project grant was revoked or changed; re-authorize before running."
        }
        plan::ProposalAuthority::Blocked(plan::BlockReason::LeaseHeld) => {
            "Draft kept. That Workstream is held by another active run."
        }
        plan::ProposalAuthority::Blocked(plan::BlockReason::ArchivedWorkstream) => {
            "Draft kept. That Workstream is archived and cannot be resumed."
        }
        plan::ProposalAuthority::Blocked(plan::BlockReason::StaleCheckpoint) => {
            "Draft kept. Checkpoint is stale or unavailable; check project history."
        }
        plan::ProposalAuthority::Blocked(plan::BlockReason::OwnerUnavailable) => {
            "Draft kept. Workstream owner is unavailable; inspect status before retrying."
        }
        plan::ProposalAuthority::Blocked(plan::BlockReason::MalformedProposal)
        | plan::ProposalAuthority::NotRequired
        | plan::ProposalAuthority::CoveredBySavedGrant { .. }
        | plan::ProposalAuthority::NeedsConfirmation(_) => {
            "Draft kept. Name one available project or Workstream. Use /delegate to choose."
        }
    }
}

fn inspect_progress(store: Store, boot: &str, target: Option<&plan::PlanTarget>) -> String {
    match target {
        Some(plan::PlanTarget::Workstream(name)) => {
            let detail = store.instances.with_untracked(|list| {
                let inst = list.iter().find(|i| i.key() == boot)?;
                let choice = inst
                    .snap
                    .work
                    .iter()
                    .find(|w| w.root.boot_id == boot && w.name.eq_ignore_ascii_case(name))?;
                match &choice.destination {
                    Destination::Focus { path, .. } => {
                        let peer = inst.snap.siblings().find(|p| p.path == *path);
                        let status = peer.map_or("live", |p| {
                            if !p.requests.is_empty() {
                                "waiting for input"
                            } else {
                                match p.activity {
                                    crate::model::Activity::Running => "running",
                                    crate::model::Activity::Idle => "idle",
                                    crate::model::Activity::Paused => "paused",
                                    crate::model::Activity::Unknown => "live",
                                }
                            }
                        });
                        Some(format!(
                            "Workstream {} · {} ({})",
                            choice.name, status, path
                        ))
                    }
                    Destination::Resume(sha) => {
                        let short = &sha[..sha.len().min(8)];
                        Some(format!(
                            "Workstream {} · idle checkpoint ({short})",
                            choice.name
                        ))
                    }
                    Destination::Inspect(label) => {
                        Some(format!("Workstream {} · {label}", choice.name))
                    }
                    Destination::FromResult(_) | Destination::Fork(_) => {
                        Some(format!("Workstream {} · history available", choice.name))
                    }
                }
            });
            detail.unwrap_or_else(|| format!("Workstream {name} · status unavailable"))
        }
        Some(plan::PlanTarget::Project(key)) => {
            let (label, active, unread) = store.projects.with_untracked(|ps| {
                ps.iter()
                    .find(|p| p.project_key == *key)
                    .map(|p| (p.decision_label(ps), p.counts.running, p.unread_inbox_count))
                    .unwrap_or_else(|| (key.clone(), 0, 0))
            });
            let live_peers = store.instances.with_untracked(|list| {
                list.iter()
                    .find(|i| i.key() == boot)
                    .map(|inst| {
                        inst.snap
                            .siblings()
                            .filter(|p| {
                                store.project_key_for_scoped_agent(boot, &p.path).as_deref()
                                    == Some(key.as_str())
                            })
                            .count()
                    })
                    .unwrap_or(0)
            });
            let replies = store
                .root_replies()
                .into_iter()
                .filter(|(_, line)| line.starts_with(&label))
                .count();
            format!(
                "{label} · live {live_peers} · running {active} · unread {unread} · replies {replies}"
            )
        }
        None => "No target selected to inspect.".into(),
    }
}

/// Execute a qualified P9 single-goal plan from Root while preserving explicit
/// commands, steering, manual control, and rollback to P8 legacy rules.
pub(crate) fn dispatch_planned(
    store: Store,
    draft: &str,
    shadow: Option<plan::ShadowComparison>,
) -> bool {
    if store.desktop.planning_mode.get_untracked() == plan::PlanningMode::LegacyRulesOnly {
        return suggest(store, draft);
    }
    let Some(boot) = dispatch::root(store) else {
        return false;
    };
    let candidate = match shadow.filter(|s| s.boot_id == boot) {
        Some(s) => s.candidate,
        None => {
            let work: Vec<_> = crate::palette::items_with_work(store, true)
                .into_iter()
                .filter_map(|item| match item.command {
                    Command::Work(work) => Some(*work),
                    _ => None,
                })
                .collect();
            store.projects.with_untracked(|projects| {
                store.saved_grants.with_untracked(|grants| {
                    let snapshot = plan::PlanningSnapshot::from_inputs(
                        &boot,
                        projects,
                        grants,
                        &work,
                        attached(store),
                        false,
                    );
                    plan::candidate::evaluate_candidate(&snapshot, draft)
                })
            })
        }
    };

    match candidate.action {
        plan::PlanAction::BypassExplicit | plan::PlanAction::DirectAnswer => false,
        plan::PlanAction::InspectProgress => {
            let summary = inspect_progress(store, &boot, candidate.target.as_ref());
            store.draft.set(String::new());
            store.toast.set(Some((summary, true)));
            true
        }
        plan::PlanAction::ReuseLive => {
            if attached(store) {
                store.toast.set(Some((
                    "Remove attachments before delegating this goal.".into(),
                    false,
                )));
                return true;
            }
            let Some(plan::PlanTarget::Workstream(name)) = candidate.target.as_ref() else {
                store
                    .toast
                    .set(Some((clarification_message(&candidate).into(), false)));
                return true;
            };
            let live_target = store.instances.with_untracked(|list| {
                let inst = list.iter().find(|i| i.key() == boot)?;
                let mut matches = inst.snap.work.iter().filter(|w| {
                    w.root.boot_id == boot
                        && w.name.eq_ignore_ascii_case(name)
                        && matches!(w.destination, Destination::Focus { .. })
                });
                let choice = matches.next()?;
                if matches.next().is_some() || !choice.current(inst) {
                    return None;
                }
                let Destination::Focus { path, .. } = &choice.destination else {
                    return None;
                };
                let running = inst
                    .snap
                    .processes
                    .iter()
                    .any(|p| p.agent_path == *path && p.status == "running");
                running.then(|| (choice.name.clone(), path.clone()))
            });
            let Some((stream_name, path)) = live_target else {
                store.toast.set(Some((
                    "Draft kept. Workstream owner is no longer live; inspect status before retrying.".into(),
                    false,
                )));
                return true;
            };
            store.draft.set(String::new());
            store
                .toast
                .set(Some((format!("Sent to {stream_name} ({path})"), true)));
            store.send(Intent::SubmitScoped {
                model: None,
                key: boot,
                agent: path,
                body: draft.into(),
                steer: false,
                mounts: Vec::new(),
            });
            true
        }
        plan::PlanAction::ResumeCheckpoint => {
            if attached(store) {
                store.toast.set(Some((
                    "Remove attachments before delegating this goal.".into(),
                    false,
                )));
                return true;
            }
            let Some(plan::PlanTarget::Workstream(name)) = candidate.target.as_ref() else {
                store
                    .toast
                    .set(Some((clarification_message(&candidate).into(), false)));
                return true;
            };
            let choice = store.instances.with_untracked(|list| {
                let inst = list.iter().find(|i| i.key() == boot)?;
                let mut matches = inst.snap.work.iter().filter(|w| {
                    w.root.boot_id == boot
                        && w.name.eq_ignore_ascii_case(name)
                        && matches!(w.destination, Destination::Resume(_))
                });
                let c = matches.next()?;
                (matches.next().is_none() && c.current(inst)).then(|| c.clone())
            });
            let Some(work) = choice else {
                store.toast.set(Some((
                    "Draft kept. Checkpoint changed or is unavailable; check project history."
                        .into(),
                    false,
                )));
                return true;
            };
            let review = Review {
                boot,
                draft: draft.into(),
                goal: draft.into(),
                automatic: Some(Box::new(Command::Work(Box::new(work.clone())))),
                planned: true,
            };
            store.delegate();
            store.desktop.route.set(Some(review));
            resume::select_work(store, &work);
            true
        }
        plan::PlanAction::StartNew => {
            if attached(store) {
                store.toast.set(Some((
                    "Remove attachments before delegating this goal.".into(),
                    false,
                )));
                return true;
            }
            let Some(plan::PlanTarget::Project(key)) = candidate.target.as_ref() else {
                store
                    .toast
                    .set(Some((clarification_message(&candidate).into(), false)));
                return true;
            };
            let project = store.projects.with_untracked(|ps| {
                let mut matches = ps.iter().filter(|p| p.project_key == *key);
                let p = matches.next()?;
                matches.next().is_none().then(|| p.clone())
            });
            let Some(project) = project else {
                store.toast.set(Some((
                    "Draft kept. Project binding changed; check bound projects.".into(),
                    false,
                )));
                return true;
            };
            match &candidate.authority {
                plan::ProposalAuthority::CoveredBySavedGrant {
                    grant_ref,
                    effective_access,
                } => {
                    let _ = dispatch::start_autonomous(
                        store,
                        &boot,
                        &project.project_key,
                        &project.canonical_root_path,
                        draft.into(),
                        *effective_access,
                        grant_ref,
                    );
                    true
                }
                plan::ProposalAuthority::NeedsConfirmation(
                    plan::ConfirmationReason::EscalateReadOnlyToWrite,
                ) => {
                    store
                        .toast
                        .set(Some((clarification_message(&candidate).into(), false)));
                    true
                }
                plan::ProposalAuthority::NeedsConfirmation(_) => {
                    let cmd = Command::StartProject(
                        boot.clone(),
                        project.project_key.clone(),
                        project.canonical_root_path.clone(),
                    );
                    let review = Review {
                        boot: boot.clone(),
                        draft: draft.into(),
                        goal: draft.into(),
                        automatic: Some(Box::new(cmd)),
                        planned: true,
                    };
                    if dispatch::choose_goal_with_access(
                        store,
                        &boot,
                        &project.project_key,
                        &project.canonical_root_path,
                        draft.into(),
                        candidate.requested_access,
                        None,
                    ) {
                        store.desktop.menu.set(None);
                        store.desktop.scope_open.set(false);
                        store.desktop.route.set(Some(review));
                    }
                    true
                }
                plan::ProposalAuthority::Blocked(_) | plan::ProposalAuthority::NotRequired => {
                    store
                        .toast
                        .set(Some((clarification_message(&candidate).into(), false)));
                    true
                }
            }
        }
        plan::PlanAction::Clarify | plan::PlanAction::HoldMultiGoal => {
            store
                .toast
                .set(Some((clarification_message(&candidate).into(), false)));
            true
        }
    }
}

pub(crate) fn suggest(store: Store, draft: &str) -> bool {
    if !plan::has_explicit_address(draft) {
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
        planned: false,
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
        planned: false,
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
        planned: false,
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
