//! Collapse the live team of a current Workstream. Keep the underlying Agent
//! list (including its order, filters and evidence) intact for inspection.
use super::*;
use std::collections::{HashMap, HashSet};

#[derive(Clone, PartialEq)]
pub(super) struct Team {
    pub owner: String,
    pub title: String,
    pub members: Vec<AgentEntry>,
}

impl Team {
    pub fn key(&self) -> Vec<String> {
        self.members.iter().map(AgentEntry::row_key).collect()
    }

    pub fn disclosure(&self, store: Store, expanded: Signal<Option<(String, String)>>) -> View {
        let key = (self.members[0].instance_key.clone(), self.owner.clone());
        let selected = key.clone();
        let open = move || expanded.with(|v| v.as_ref() == Some(&selected));
        let n = self.members.len();
        let toggle = open.clone();
        button_sized(
            move || format!("{n} {}", if open() { "▴" } else { "▾" }),
            Tone::Quiet,
            BtnSize::Xs,
            move || {
                store.desktop.monitor_detail.set(None);
                expanded.set((!toggle()).then(|| key.clone()));
            },
        )
        .label(format!("Workstream · {} · {n} Agents", self.title))
        .test_id(&format!(
            "alan.monitor.team.{}.{}",
            self.members[0].instance_key, self.owner
        ))
    }

    pub fn detail(self, store: Store, expanded: Signal<Option<(String, String)>>) -> View {
        let key = (self.members[0].instance_key.clone(), self.owner.clone());
        view().child(when(
            move || expanded.with(|v| v.as_ref() == Some(&key)),
            move || {
                let mut list = column().gap(px(0.)).ml(px(12.));
                for member in &self.members {
                    let name = member.display_title();
                    let path = &member.agent_path;
                    let badge = if *path == self.owner {
                        "Coordinator"
                    } else {
                        &member.path_badge
                    };
                    let title = format!("Inspect {name} · {path} · {}", member.state.label());
                    let target = (member.instance_key.clone(), path.clone());
                    list = list.child(
                        row()
                            .h(px(28.))
                            .px(px(7.))
                            .gap(px(6.))
                            .cursor_pointer()
                            .accessible(true)
                            .role(AccessibilityRole::Button)
                            .label(title.clone())
                            .tooltip(hint(title))
                            .test_id(&format!(
                                "alan.monitor.member.{}.{}",
                                member.instance_key, path
                            ))
                            .hover(|s| s.bg(ink::hover()))
                            .on_press(move || {
                                store.yield_inspect_open.set(false);
                                store.desktop.monitor_order.set(None);
                                store.desktop.monitor_detail.set(Some(target.clone()));
                            })
                            .child(status_dot(5., status_dot_color(member.state)))
                            .child(small(name.to_owned()).min_w(px(0.)).flex_1().truncate())
                            .child(caption(badge.to_owned())),
                    );
                }
                list
            },
        ))
    }
}

// Follow the nearest identified launch within this boot, never a shared
// project name. A nested launch starts its own team. A missing link stops us.
pub(super) fn project(store: Store, entries: &[AgentEntry]) -> Vec<(AgentEntry, Option<Team>)> {
    let index: HashMap<_, _> = entries
        .iter()
        .map(|r| ((r.instance_key.as_str(), r.agent_path.as_str()), r))
        .collect();
    let mut teams = HashMap::new();
    let mut output: Vec<(AgentEntry, Option<Team>)> = Vec::new();
    for row in entries {
        let mut node = row;
        let mut seen = HashSet::new();
        let owner = loop {
            if node.path_badge == "root"
                || !seen.insert(&node.agent_path)
                || store.is_ephemeral_scoped_agent(&node.instance_key, &node.agent_path)
            {
                break None;
            }
            if node.stream.is_some()
                || store
                    .project_key_for_scoped_agent(&node.instance_key, &node.agent_path)
                    .is_some()
            {
                break Some(node);
            }
            let Some((parent, _)) = &node.parent else {
                break None;
            };
            let Some(next) = index.get(&(row.instance_key.as_str(), parent.as_str())) else {
                break None;
            };
            node = next;
        };
        let Some(owner) = owner else {
            output.push((row.clone(), None));
            continue;
        };
        let slot = teams
            .entry((&owner.instance_key, &owner.agent_path))
            .or_insert_with(|| {
                output.push((
                    row.clone(),
                    Some(Team {
                        owner: owner.agent_path.clone(),
                        title: owner.display_title().to_owned(),
                        members: Vec::new(),
                    }),
                ));
                output.len() - 1
            });
        let (leader, team) = &mut output[*slot];
        if let Some(team) = team {
            if row.state == AgentState::NeedsYou && leader.state != AgentState::NeedsYou {
                *leader = row.clone();
            }
            team.members.push(row.clone());
        }
    }
    for (_, team) in &mut output {
        if team.as_ref().is_some_and(|t| t.members.len() == 1) {
            *team = None;
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_team_stays_one_row_without_absorbing_another_launch_or_boot() {
        let (mut h, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| (view(), Store::new()));
        h.with_agent(move |_| {
            let root = crate::activity::tests::root_with_waiting_children("A");
            let mut rows = crate::desktop::agents_monitor::project_agents(&[root]);
            let mut launch = rows
                .iter()
                .find(|e| e.agent_path == "/agent/12")
                .unwrap()
                .clone();
            launch.stream = Some(("Workstream", "Project".into(), "release".into()));
            launch.state = AgentState::Running;
            rows.retain(|e| e.path_badge == "root");
            assert_eq!(project(store, &rows).len(), 1);
            rows.push(launch.clone());
            for n in 13..113 {
                let mut child = launch.clone();
                child.stream = None;
                child.agent_path = format!("/agent/{n}");
                child.parent = Some((launch.agent_path.clone(), "release".into()));
                if n == 98 {
                    child.state = AgentState::NeedsYou;
                }
                rows.push(child);
            }
            let mut nested = launch.clone();
            nested.agent_path = "/agent/200".into();
            nested.parent = Some((launch.agent_path.clone(), "release".into()));
            rows.push(nested);
            launch.instance_key = "B".into();
            rows.push(launch);
            let visible = project(store, &rows);
            assert_eq!(visible.len(), 4);
            assert_eq!(visible[1].0.agent_path, "/agent/98");
            assert_eq!(visible[1].1.as_ref().unwrap().members.len(), 101);
            assert!(visible[2].1.is_none() && visible[3].1.is_none());
        });
    }
}
