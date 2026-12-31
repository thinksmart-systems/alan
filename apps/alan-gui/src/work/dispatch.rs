//! Current boot dispatch evidence, separate from Ledger continuity and liveness.
use super::Catalog;
use crate::{client::Snapshot, model::ActionReceipt};
use serde::Deserialize;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize)]
pub struct Dispatch {
    pub stream_name: Option<String>,
    pub root_pid: u64,
    pub child_pid: u64,
    pub child_run_id: String,
    pub running: Option<bool>,
    pub role: String,
    pub action_id: Option<String>,
    pub state: Option<String>,
    pub started_at_ms: Option<u64>,
    pub finished_at_ms: Option<u64>,
    pub rollout_ref: Option<String>,
}

impl Catalog {
    pub(super) fn dispatches(&self) -> Vec<Dispatch> {
        let mut runs = self.active.clone();
        runs.extend(self.recent.iter().filter_map(|v| {
            let mut r: Dispatch = serde_json::from_value(v.clone()).ok()?;
            r.running = Some(false);
            Some(r)
        }));
        runs.retain(|r| {
            r.root_pid == self.root.root_pid
                && r.child_pid != r.root_pid
                && r.child_pid > 0
                && !r.child_run_id.trim().is_empty()
        });
        let mut seen = std::collections::HashMap::new();
        for r in &runs {
            *seen.entry(r.child_run_id.clone()).or_insert(0) += 1;
        }
        runs.retain(|r| seen[&r.child_run_id] == 1);
        runs.sort_by_key(|r| std::cmp::Reverse(r.started_at_ms));
        runs
    }
}

impl Dispatch {
    pub fn live(&self, s: &Snapshot) -> bool {
        self.running == Some(true)
            && s.dispatches.contains(self)
            && s.dispatches
                .iter()
                .filter(|r| r.running == Some(true) && r.child_pid == self.child_pid)
                .count()
                == 1
            && s.observed_processes().any(|p| {
                p.pid == self.child_pid
                    && p.agent_path == format!("/agent/{}", self.child_pid)
                    && p.parent_pid == Some(self.root_pid)
                    && p.status == "running"
            })
    }

    pub fn receipt<'a>(&self, s: &'a Snapshot) -> Option<&'a ActionReceipt> {
        let id = self.action_id.as_ref()?;
        if !s.dispatches.contains(self)
            || s.agent != s.root_agent
            || s.agent != format!("/agent/{}", self.root_pid)
            || s.dispatches
                .iter()
                .filter(|r| r.action_id.as_ref() == Some(id))
                .count()
                != 1
        {
            return None;
        }
        s.actions.iter().find(|a| {
            a.id == *id
                && a.child_run
                    .as_ref()
                    .is_some_and(|(pid, run)| *pid == self.child_pid && run == &self.child_run_id)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn same_role_and_pid_do_not_join_a_different_run() {
        let value = json!({
            "version":1,"boot_id":"A","root_pid":8,"project_key":"project",
            "active":[{"root_pid":8,"child_pid":9,"child_run_id":"new","running":true,"role":"review","stream_name":"checks","action_id":"a2","started_at_ms":6}],
            "recent":[
                {"root_pid":8,"child_pid":9,"child_run_id":"old","role":"review","stream_name":"checks","action_id":"a1","state":"completed","started_at_ms":2},
                {"root_pid":18,"child_pid":9,"child_run_id":"other","role":"review","stream_name":"checks","action_id":"a1"}
            ]
        });
        let mut catalog: Catalog = serde_json::from_value(value).unwrap();
        let mut s = Snapshot {
            root_agent: "/agent/8".into(),
            agent: "/agent/8".into(),
            dispatches: catalog.dispatches(),
            processes: vec![crate::model::ProcessNode {
                pid: 9,
                parent_pid: Some(8),
                agent_path: "/agent/9".into(),
                title: "review".into(),
                status: "running".into(),
            }],
            ..Default::default()
        };
        let [new, old] = s.dispatches.as_slice() else {
            panic!("two runs expected")
        };
        assert!(new.live(&s));
        assert!(!old.live(&s));
        let result = |run| {
            ActionReceipt::from_files(
                "a1",
                "agent",
                "completed",
                &json!({"background":true,"child_run_id":run,"child_pid":"9"}).to_string(),
            )
        };
        s.actions.push(result("new"));
        assert!(old.receipt(&s).is_none());
        s.actions[0] = result("old");
        assert!(old.receipt(&s).is_some());
        s.agent = "/agent/9".into();
        assert!(old.receipt(&s).is_none());
        s.processes[0].parent_pid = None;
        assert!(!new.live(&s));
        catalog.active.push(new.clone());
        assert_eq!(catalog.dispatches(), std::slice::from_ref(old));
    }
}
