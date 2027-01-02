//! Start a fresh governed Workstream from Root. Never use the active
//! project, a display name, a pending draft queue or the last selected Agent.
use super::*;
use crate::{client::ProjectStart, desktop::Target, state::ScopedWorkstream};
use std::{os::unix::fs::MetadataExt, path::Path};

pub(crate) fn root(store: Store) -> Option<String> {
    if store
        .workstation
        .with(|w| w.placement != crate::workstation::WorkstationPlacement::LocalHostNative)
    {
        return None;
    }
    let runtime = crate::discovery::canonical_runtime_dir()?;
    let scope = crate::desktop::scope::ScopeMatcher::for_store(store);
    store
        .with_focused(|i| {
            (i.focused_root()
                && scope.matches_boot(i.key())
                && i.candidate.runtime_dir == runtime
                && store.desktop.owner.get() == Target::Agent(i.key().into(), i.agent_path()))
            .then(|| i.key().to_owned())
        })
        .flatten()
}

fn current(store: Store, boot: &str, key: &str, dir: &Path) -> Option<(u64, u64)> {
    current_for_grant(store, boot, key, dir, None)
}

fn current_for_grant(
    store: Store,
    boot: &str,
    key: &str,
    dir: &Path,
    expected_grant: Option<&str>,
) -> Option<(u64, u64)> {
    if root(store).as_deref() != Some(boot)
        || store.projects.with_untracked(|list| {
            ProjectStart::bound_project_for_grant(key, dir, expected_grant, list).is_none()
        })
    {
        return None;
    }
    let meta = dir.symlink_metadata().ok()?;
    (meta.is_dir() && dir.canonicalize().ok()? == dir).then(|| (meta.dev(), meta.ino()))
}

const STALE: &str = "Host, project or access changed. Choose the project again.";

pub(crate) fn choose(store: Store, boot: &str, key: &str, dir: &Path) {
    choose_goal(store, boot, key, dir, String::new(), None)
}

pub(crate) fn choose_goal(
    store: Store,
    boot: &str,
    key: &str,
    dir: &Path,
    goal: String,
    interrupted: Option<(alan_agent_protocol::continuity::DecisionRef, String)>,
) {
    let _ = choose_goal_with_access(store, boot, key, dir, goal, None, interrupted);
}

pub(crate) fn choose_goal_with_access(
    store: Store,
    boot: &str,
    key: &str,
    dir: &Path,
    goal: String,
    access: Option<plan::PlanAccess>,
    interrupted: Option<(alan_agent_protocol::continuity::DecisionRef, String)>,
) -> bool {
    let Some((device, inode)) = current(store, boot, key, dir) else {
        store.toast.set(Some((STALE.into(), false)));
        return false;
    };
    store.desktop.resuming.set(None);
    store.desktop.dispatch.set(Some(ProjectStart {
        boot_id: boot.into(),
        project_key: key.into(),
        directory: dir.into(),
        device,
        inode,
        submission_id: crate::client::fresh_uuid_v4(),
        goal,
        access: access.map(|a| a.as_str().into()),
        saved_grant_id: None,
        saved_grant_revision: None,
        interrupted,
    }));
    store.desktop.delegation.set(true);
    true
}

/// Dispatch a single goal directly from Root when an active, unrevoked saved
/// Host grant covers the exact destination and requested access level.
pub(crate) fn start_autonomous(
    store: Store,
    boot: &str,
    key: &str,
    dir: &Path,
    goal: String,
    access: plan::PlanAccess,
    grant_id: &str,
) -> bool {
    if store.quitting.get_untracked() || goal.trim().is_empty() || goal.len() > 4096 {
        return false;
    }
    let Some((device, inode)) = current_for_grant(store, boot, key, dir, Some(grant_id)) else {
        store.toast.set(Some((STALE.into(), false)));
        return false;
    };
    let Some(revision) = store.saved_grants.with_untracked(|grants| {
        let g = grants.iter().find(|g| g.id == grant_id)?;
        let saved_access = if g.is_read_write() {
            plan::PlanAccess::ReadWrite
        } else {
            plan::PlanAccess::ReadOnly
        };
        (!g.revoked && g.revision > 0 && g.canonical_path == dir && saved_access.covers(access))
            .then_some(g.revision)
    }) else {
        store.toast.set(Some((STALE.into(), false)));
        return false;
    };
    let label = crate::host_runner::project_label(dir);
    let access_label = match access {
        plan::PlanAccess::ReadOnly => "read-only",
        plan::PlanAccess::ReadWrite => "read/write",
    };
    let start = ProjectStart {
        boot_id: boot.into(),
        project_key: key.into(),
        directory: dir.into(),
        device,
        inode,
        submission_id: crate::client::fresh_uuid_v4(),
        goal,
        access: Some(access.as_str().into()),
        saved_grant_id: Some(grant_id.into()),
        saved_grant_revision: Some(revision),
        interrupted: None,
    };
    store.draft.set(String::new());
    store
        .toast
        .set(Some((format!("Starting {label} ({access_label})…"), true)));
    store.send(Intent::StartProject(Box::new(start)));
    true
}

pub(super) fn render(store: Store, request: ProjectStart, route: Option<route::Review>) -> View {
    let open = store.desktop.delegation;
    let close = move || store.close_delegation();
    let error = signal(String::new());
    let goal = signal(request.goal.clone());
    let explanation = request
        .interrupted
        .as_ref()
        .map(|(_, prompt)| {
            format!("Interrupted question · {prompt}\nContinue from history with a new message.")
        })
        .unwrap_or_default();
    let resuming = request.interrupted.is_some();
    // The natural-language draft already supplied the exact goal. Open on
    // the access review. Any edit still invalidates the confirmation.
    let valid = |value: &str| !value.trim().is_empty() && value.len() <= 4096;
    let reviewed = signal(
        route
            .as_ref()
            .filter(|r| r.automatic.is_some() && valid(&request.goal))
            .map(|_| request.goal.clone()),
    );
    let review = move || {
        let value = goal.get_untracked();
        if !valid(&value) {
            error.set("Enter a goal up to 4,096 bytes.".into());
            return;
        }
        reviewed.set(Some(value));
    };
    let destination = request.directory.display().to_string();
    let label = crate::host_runner::project_label(&request.directory);
    let read_only = request.access.as_deref() == Some("read_only");
    let send = move || {
        if !open.get_untracked()
            || store.quitting.get_untracked()
            || store.desktop.dispatch.get_untracked().as_ref() != Some(&request)
        {
            return;
        }
        let Some(body) = reviewed
            .get_untracked()
            .filter(|v| *v == goal.get_untracked())
        else {
            return;
        };
        if current(
            store,
            &request.boot_id,
            &request.project_key,
            &request.directory,
        ) != Some((request.device, request.inode))
        {
            error.set(STALE.into());
            return;
        }
        if let Some(r) = &route {
            if !r.current(store) {
                error.set(STALE.into());
                return;
            }
            r.sent(store);
        }
        let mut start = request.clone();
        start.goal = body;
        close();
        store.toast.set(Some((format!("Starting {label}…"), true)));
        store.send(Intent::StartProject(Box::new(start)));
    };
    let form = column()
        .p(px(18.))
        .gap(px(10.))
        .child(title(if resuming {
            "Continue interrupted work"
        } else {
            "New project session"
        }))
        .child(when(move || resuming, move || small(explanation.clone())))
        .child(mono(destination))
        .child(small(if read_only {
            "Governed · Read-only access to this folder · Stay in Root"
        } else {
            "Governed · Read/write access to this folder · Stay in Root"
        }))
        .child(title(if resuming { "New message" } else { "Goal" }))
        .child(
            view()
                .h(px(112.))
                .p(px(8.))
                .border_1()
                .border_color(ink::line_strong)
                .child(
                    input()
                        .multiline(true)
                        .h_full()
                        .auto_focus(true)
                        .placeholder("What should this project do?")
                        .value(move || goal.get())
                        .on_change(move |s: &str| {
                            goal.set(s.to_owned());
                            reviewed.set(None);
                            error.set(String::new());
                        }),
                ),
        )
        .child(when(
            move || !error.get().is_empty(),
            move || small(move || error.get()).text_color(ink::danger),
        ))
        .child(when(
            move || reviewed.get().is_some(),
            move || {
                small("Confirm the project, access and exact goal above. Editing resets review.")
            },
        ))
        .child(
            row()
                .justify_end()
                .child(button("Cancel", Tone::Quiet, close))
                .child(when(
                    move || reviewed.get().is_none(),
                    move || {
                        button("Review goal", Tone::Primary, review).test_id("alan.root.review")
                    },
                ))
                .child(when(
                    move || reviewed.get().is_some(),
                    move || {
                        button("Start work", Tone::Primary, send.clone())
                            .test_id("alan.root.confirm")
                    },
                )),
        );
    panel("Start from Root", form, close)
}

impl Store {
    pub(crate) fn follow_reply(&self, key: String, agent: String, id: String) {
        self.answered.update(|ids| {
            ids.retain(|(k, a, _)| k != &key || a != &agent);
            ids.insert(0, (key, agent, id));
            ids.truncate(8);
        });
    }

    pub(crate) fn project_started(&self, r: ProjectStart, agent: String, saved: bool) {
        if let Some((target, _)) = &r.interrupted {
            self.retire_question(target);
        }
        let label = crate::host_runner::project_label(&r.directory);
        self.remember_start_with_grant(
            &r.boot_id,
            &agent,
            &r.project_key,
            &r.directory,
            r.saved_grant_id.clone(),
        );
        let message = if saved {
            format!("{label} · {agent} started")
        } else {
            format!("{label} · {agent} started · could not save reply reference")
        };
        self.toast.set(Some((message, saved)));
        self.follow_reply(r.boot_id, agent, r.submission_id);
        self.refresh_projects();
    }

    #[cfg(test)]
    pub(crate) fn remember_start(&self, boot: &str, agent: &str, project: &str, dir: &Path) {
        self.remember_start_with_grant(boot, agent, project, dir, None);
    }

    pub(crate) fn remember_start_with_grant(
        &self,
        boot: &str,
        agent: &str,
        project: &str,
        dir: &Path,
        grant_ref: Option<String>,
    ) {
        self.scoped_workstreams.with(|list| {
            if !list.iter().any(|s| s.boot == boot && s.agent == agent) {
                list.push(ScopedWorkstream {
                    boot: boot.into(),
                    agent: agent.into(),
                    dir: dir.into(),
                    posture: "governed".into(),
                    project_key: Some(project.into()),
                    project_grant_ref: grant_ref,
                });
            }
        });
    }
}

#[cfg(test)]
pub(crate) fn test_root(store: Store, boot: &str) {
    let mut host = crate::agent_bridge::tests::mock_live_instance(boot, "/agent/8", "/agent/8");
    host.candidate.runtime_dir = crate::discovery::canonical_runtime_dir().unwrap();
    host.snap.root_known = true;
    host.snap.observed = Some(std::time::Instant::now());
    store.instances.set(vec![host]);
    store.select_instance(boot);
    store
        .desktop
        .owner
        .set(Target::Agent(boot.into(), "/agent/8".into()));
}

#[test]
fn recovered_owners_are_unique_by_host_and_process() {
    let (mut h, store) =
        nsh_ui_sdk::AgentCoreHarness::mount_with(|| (nsh_core::prelude::view(), Store::new()));
    h.with_agent(move |_| {
        let dir = std::path::Path::new("/alpha");
        for (boot, agent) in [
            ("boot", "/agent/12"),
            ("boot", "/agent/13"),
            ("later", "/agent/12"),
        ] {
            store.remember_start(boot, agent, "alpha", dir);
            store.remember_start(boot, agent, "wrong", dir);
        }
        store.scoped_workstreams.with(|list| {
            assert_eq!(list.len(), 3);
            assert!(
                list.iter()
                    .all(|row| row.project_key.as_deref() == Some("alpha"))
            );
        });
    });
}
