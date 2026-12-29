//! One bound local project. The Monitor below remains the global, ordered list.
use super::*;
use crate::cli_bridge::ProjectRecordDto;
use crate::desktop::scope::{DomainKey, HostScope, NamespaceScope};
use crate::state::{Attention, Instance, same_dir};

#[derive(Default)]
struct Summary {
    replies: Vec<Attention>,
    running: Vec<AgentEntry>,
    verify: Vec<(AgentEntry, Vec<&'static str>)>,
    verify_partial: bool,
    unchecked: Vec<AgentEntry>,
    partial: bool,
}

fn belongs(store: Store, project: &ProjectRecordDto, i: &Instance, row: &AgentEntry) -> bool {
    let path = &row.agent_path;
    if store.is_ephemeral_scoped_agent(i.key(), path) {
        return false;
    }
    if let Some(matches) = store.scoped_workstreams.with(|scopes| {
        scopes
            .iter()
            .find(|s| s.boot == i.key() && s.agent == *path)
            .map(|s| s.belongs_to(&project.project_key, &project.canonical_root_path))
    }) {
        return matches;
    }
    // AgentEntry.stream requires a unique current Work Catalog owner.
    if let Some((_, key, _)) = &row.stream {
        return key == &project.project_key;
    }
    if !i.snap.root_known || path != &i.snap.root_agent || i.ephemeral {
        return false;
    }
    i.snap.project_root.as_ref().is_some_and(|root| {
        root.boot_id == i.key()
            && *path == format!("/agent/{}", root.root_pid)
            && root.project_key == project.project_key
            && i.project_dir
                .as_ref()
                .is_none_or(|dir| same_dir(dir, &project.canonical_root_path))
    })
}

fn summarize(store: Store, project: &ProjectRecordDto, rows: &[AgentEntry]) -> Summary {
    let mut result = Summary::default();
    let mut seen = std::collections::HashSet::new();
    store.instances.with(|instances| {
        for row in rows {
            let Some(i) = instances.iter().find(|i| i.key() == row.instance_key) else {
                continue;
            };
            if super::host_label_for_instance(store, i.key()).is_some()
                || !belongs(store, project, i, row)
            {
                continue;
            }
            let current = i.snap_current();
            let focused = current && i.snap.agent == row.agent_path;
            let snap = &i.snap;
            let (complete, observed, observation) = if focused {
                (
                    snap.requests_complete,
                    snap.observed,
                    snap.continuity.as_ref(),
                )
            } else if let Some(peer) = snap.peers.iter().find(|p| p.path == row.agent_path) {
                (
                    peer.requests_complete,
                    snap.peers_observed,
                    peer.continuity.as_ref(),
                )
            } else {
                result.partial = true;
                continue;
            };
            if !current
                || i.link != crate::state::Link::Live
                || !crate::activity::fresh(observed)
                || (focused && snap.child_issue.is_some())
            {
                result.partial = true;
                continue;
            }
            if !seen.insert((row.instance_key.as_str(), row.agent_path.as_str())) {
                continue;
            }
            result.partial |=
                !snap.census_complete || !complete || row.state == AgentState::Unknown;
            if MonitorFilter::Running.matches(row) {
                result.running.push(row.clone());
            }
            let (sources, covered) = observation
                .map(|o| o.verification_sources(crate::worker::HEARTBEAT * 3))
                .unwrap_or_default();
            result.verify_partial |= !covered;
            if !sources.is_empty() {
                result.verify.push((row.clone(), sources));
            } else if !covered {
                result.unchecked.push(row.clone());
            }
        }
    });
    result.partial |= seen.is_empty();
    let mut ids = std::collections::HashSet::new();
    result.replies = store
        .attention()
        .into_iter()
        .filter(|a| seen.contains(&(a.key.as_str(), a.agent.as_str())) && ids.insert(a.identity()))
        .collect();
    result
}

fn count(n: usize, partial: bool) -> String {
    match (n, partial) {
        (0, true) => "—".into(),
        (_, true) => format!("{n}+"),
        _ => n.to_string(),
    }
}

fn local_project(store: Store) -> Option<ProjectRecordDto> {
    let project = store.focused_project()?;
    match store.desktop.scope.get() {
        NamespaceScope::All | NamespaceScope::Host(HostScope::LocalNative) => {}
        NamespaceScope::Domain {
            host: HostScope::LocalNative,
            domain: DomainKey::Project { key, .. },
        } if key == project.project_key => {}
        _ => return None,
    }
    Some(project)
}

pub(super) fn panel(store: Store, rows: Memo<Vec<AgentEntry>>) -> View {
    let expanded = signal(None::<String>);
    view().child(dynamic(move || {
        let Some(project) = local_project(store) else {
            return view();
        };
        let summary = rows.with(|list| summarize(store, &project, list));
        let inbox = store.inbox_report();
        let verify_partial = summary.partial || summary.verify_partial;
        let name = project.display_name();
        let key = project.project_key.clone();
        let open = expanded.with(|value| value.as_ref() == Some(&key));
        let first = format!(
            "Replies {}    Verify {}",
            count(summary.replies.len(), summary.partial),
            count(summary.verify.len(), verify_partial)
        );
        let second = format!(
            "Running {}    Unread {}",
            count(summary.running.len(), summary.partial),
            inbox
                .as_ref()
                .map_or_else(|| "—".into(), |r| r.unread_count.to_string())
        );
        let incomplete = verify_partial || inbox.is_none();
        let coverage = if incomplete { "Partial" } else { "Project" };
        let mut card = column()
            .gap(px(4.))
            .p(px(8.))
            .rounded(px(R_SM))
            .bg(ink::well)
            .child(
                column()
                    .cursor_pointer()
                    .gap(px(3.))
                    .accessible(true)
                    .role(AccessibilityRole::Button)
                    .label(format!("{name} · {coverage} · {first} · {second}"))
                    .test_id("alan.monitor.project")
                    .on_press(move || expanded.set((!open).then(|| key.clone())))
                    .child(
                        row()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                body(name)
                                    .flex_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .font_weight(FontWeight::MEDIUM),
                            )
                            .child(small(format!(
                                "{coverage} {}",
                                if open { "▴" } else { "▾" }
                            ))),
                    )
                    .child(caption(first).tabular_nums())
                    .child(caption(second).tabular_nums()),
            );
        if !open {
            return card;
        }
        let current = move || {
            local_project(store).filter(|p| {
                p.project_key == project.project_key
                    && same_dir(&p.canonical_root_path, &project.canonical_root_path)
                    && expanded.get().as_ref() == Some(&p.project_key)
            })
        };
        let selected = current.clone();
        let updated = move || selected().map(|p| rows.with(|list| summarize(store, &p, list)));
        if incomplete {
            card = card.child(small("Partial view. + means at least. — means unknown."));
        }
        if !summary.verify.is_empty() {
            card = card.child(small("Verify counts Agents with unconfirmed outcomes."));
        }
        for a in summary.replies {
            let check = updated.clone();
            let id = format!("alan.monitor.project.request.{}", a.identity());
            card = card.child(
                button_sized(
                    format!(
                        "{} · {} · {}",
                        preview(&a.request.title, 22),
                        a.agent,
                        preview(&a.request.id, 8)
                    ),
                    Tone::Plain,
                    BtnSize::Xs,
                    move || {
                        if check().is_some_and(|s| {
                            s.replies
                                .iter()
                                .any(|r| r.identity() == a.identity() && r.request == a.request)
                        }) {
                            store.desktop.monitor_detail.set(None);
                            store.review_yield(&a);
                        }
                    },
                )
                .test_id(&id),
            );
        }
        for (entry, sources) in summary.verify {
            let agent = entry.agent_path;
            let pid = agent.rsplit('/').next().unwrap_or_default();
            card = card.child(small(format!("Verify · {agent}")));
            for source in sources {
                let check = updated.clone();
                let key = entry.instance_key.clone();
                let path = agent.clone();
                let title = match source {
                    "actions" => "Inspect actions",
                    "machine/ui/queue" => "Inspect submission queue",
                    _ => "Inspect tool outcomes",
                };
                let kind = source.rsplit('/').next().unwrap_or_default();
                card = card.child(
                    button_sized(title, Tone::Plain, BtnSize::Xs, move || {
                        if check().is_some_and(|s| {
                            s.verify.iter().any(|(row, paths)| {
                                row.instance_key == key
                                    && row.agent_path == path
                                    && paths.contains(&source)
                            })
                        }) {
                            store.visit_monitored_source(&key, &path, Some(source));
                        }
                    })
                    .test_id(&format!("alan.monitor.project.evidence.{pid}.{kind}")),
                );
            }
        }
        for (label, entries) in [
            ("Running", summary.running),
            ("No outcome data", summary.unchecked),
        ] {
            for entry in entries {
                let title = format!(
                    "{label} · {} · {}",
                    entry.path_badge,
                    preview(entry.display_title(), 32)
                );
                let check = updated.clone();
                card = card.child(button_sized(title, Tone::Plain, BtnSize::Xs, move || {
                    if check().is_some_and(|s| {
                        s.running.iter().chain(&s.unchecked).any(|row| {
                            row.instance_key == entry.instance_key
                                && row.agent_path == entry.agent_path
                        })
                    }) {
                        store.visit_monitored_agent(&entry.instance_key, &entry.agent_path)
                    }
                }));
            }
        }
        if let Some(report) = inbox {
            for digest in report.entries.iter().filter(|d| d.digested_at.is_none()) {
                card = card
                    .child(small(format!(
                        "Inbox · {} · {}",
                        digest.workflow_id, digest.status
                    )))
                    .child(caption(digest.summary.clone()));
                if !store.cli_busy.get() {
                    let digest = digest.clone();
                    let check = current.clone();
                    let id = format!("alan.monitor.project.ack.{}", digest.run_id);
                    card = card.child(
                        button_sized(
                            format!("Mark read · {}", preview(&digest.run_id, 12)),
                            Tone::Plain,
                            BtnSize::Xs,
                            move || {
                                if let Some(p) = check() {
                                    store.ack_project_inbox(&p.project_key, Some(&digest));
                                }
                            },
                        )
                        .test_id(&id),
                    );
                }
            }
        } else {
            card = card.child(small(store.inbox_caption()));
        }
        card
    }))
}
