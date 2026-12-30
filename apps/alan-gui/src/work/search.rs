//! Work is found across attached projects. A PID in the Ledger never
//! constitutes a live destination.
use super::{Catalog, ProcessNode, ProjectRoot};
use crate::{
    client::Session,
    state::{Instance, Link},
};
use alan_agent_protocol::ResumeWorkRequest;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Choice {
    pub root: ProjectRoot,
    pub name: String,
    pub title: String,
    pub destination: Destination,
    pub persistent: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Destination {
    Focus { path: String, run: String },
    Resume(String),
    Fork(String),
    Inspect(String),
}

impl Catalog {
    pub(super) fn choices(&self, nodes: &[ProcessNode]) -> Vec<Choice> {
        let mut streams = std::collections::BTreeMap::new();
        for row in &self.streams {
            if let Some(name) = row["name"]
                .as_str()
                .filter(|s| !s.trim().is_empty() && !s.chars().any(char::is_control))
            {
                streams
                    .entry(name)
                    .and_modify(|v| *v = None)
                    .or_insert(Some(row));
            }
        }
        let mut live = std::collections::BTreeMap::new();
        for child in &self.active {
            if let Some(name) = child.stream_name.as_deref() {
                live.entry(name)
                    .and_modify(|v| *v = None)
                    .or_insert(Some(child));
            }
        }
        let mut forks = vec![];
        let mut items: Vec<_> = streams
            .into_iter()
            .filter_map(|(name, record)| {
                let record = record?;
                let lease = &self.leases[name];
                let title = record["display_name"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty() && !s.chars().any(char::is_control))
                    .unwrap_or(name);
                let mut item = Choice {
                    persistent: match record["persistence"].as_str() {
                        Some("persistent") => Some(true),
                        Some("one_off") => Some(false),
                        _ => None,
                    },
                    root: self.root.clone(),
                    name: name.into(),
                    title: title.into(),
                    destination: Destination::Inspect("Inspect".into()),
                };
                let checkpoint = record["checkpoint_evidence"]["sha256"]
                    .as_str()
                    .filter(|hash| {
                        record["version"] == 1
                            && record["persistence"] == "persistent"
                            && record["write_mode"] == "read_only"
                            && record["worktree_ref"].is_null()
                            && record["rollout_ref"].is_string()
                            && record["last_checkpoint_ref"] == record["rollout_ref"]
                            && hash.len() == 64
                            && hash
                                .bytes()
                                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                    });
                if let Some(hash) = checkpoint
                    && matches!(record["state"].as_str(), Some("idle" | "running"))
                {
                    forks.push(Choice {
                        destination: Destination::Fork(hash.into()),
                        ..item.clone()
                    });
                }
                if let Some(owner) = live.get(name) {
                    if let Some(c) = owner
                        && c.running == Some(true)
                        && c.root_pid == self.root.root_pid
                        && !c.child_run_id.is_empty()
                        && c.child_pid != c.root_pid
                        && let Some(n) = nodes.iter().find(|n| {
                            n.pid == c.child_pid
                                && n.agent_path == format!("/agent/{}", c.child_pid)
                                && n.status == "running"
                                && n.parent_pid == Some(c.root_pid)
                        })
                    {
                        item.destination = Destination::Focus {
                            path: n.agent_path.clone(),
                            run: c.child_run_id.clone(),
                        };
                    } else {
                        item.destination = Destination::Inspect("Owner unavailable".into())
                    }
                } else if lease["state"] == "held" {
                    item.destination = Destination::Inspect(
                        match lease["holder_hint"].as_str() {
                            Some("cron") => "Held by Cron",
                            Some("interactive") => "In use elsewhere",
                            _ => "Lease held",
                        }
                        .into(),
                    );
                } else if record["persistence"] != "persistent" {
                    return None;
                } else if record["state"] == "idle"
                    && lease["state"] == "available"
                    && let Some(hash) = checkpoint
                {
                    item.destination = Destination::Resume(hash.into());
                }
                Some(item)
            })
            .collect();
        items.extend(forks);
        items
    }
}

impl Choice {
    pub(crate) fn matches_continuation(&self, request: &ResumeWorkRequest) -> bool {
        self.root.boot_id == request.boot_id.to_string()
            && self.root.project_key == request.project_key
            && self.root.root_pid == request.root_pid
            && self.name == request.stream_name
            && match (&self.destination, &request.fork_title) {
                (Destination::Resume(hash), None) | (Destination::Fork(hash), Some(_)) => {
                    hash == &request.checkpoint_sha256
                }
                _ => false,
            }
    }

    pub(crate) fn current(&self, i: &Instance) -> bool {
        i.link == Link::Live
            && i.snap_current()
            && crate::activity::fresh(i.snap.observed)
            && i.key() == self.root.boot_id
            && i.snap.project_root.as_ref() == Some(&self.root)
            && i.snap.work.contains(self)
    }
    pub(crate) fn request(
        &self,
        task: &str,
        fork_title: Option<String>,
    ) -> Option<ResumeWorkRequest> {
        let (Destination::Resume(hash) | Destination::Fork(hash)) = &self.destination else {
            return None;
        };
        let req = ResumeWorkRequest {
            version: 1,
            id: crate::client::fresh_uuid_v4().parse().ok()?,
            boot_id: self.root.boot_id.parse().ok()?,
            root_pid: self.root.root_pid,
            project_key: self.root.project_key.clone(),
            stream_name: self.name.clone(),
            checkpoint_sha256: hash.clone(),
            fork_title,
            task: task.trim().into(),
        };
        req.validate().ok()?;
        self.matches_continuation(&req).then_some(req)
    }
}

impl Session {
    pub(crate) async fn resume_work(
        &self,
        req: &ResumeWorkRequest,
    ) -> anyhow::Result<crate::submissions::InputWrite> {
        let root = self.root_agent().await?;
        let (_, _, choices, _) = self.project_work(&root, &mut []).await;
        anyhow::ensure!(
            choices.iter().any(|c| c.matches_continuation(req)),
            "Work changed. Select the current checkpoint."
        );
        req.validate().map_err(anyhow::Error::msg)?;
        let (path, verb) = if req.fork_title.is_some() {
            ("/mnt/work/fork", "Fork")
        } else {
            ("/mnt/work/resume", "Resume")
        };
        let result = self.shell.write(path, &serde_json::to_vec(req)?).await;
        let mut write =
            crate::submissions::InputWrite::from_result(&root, req.id.to_string(), result)?;
        write.preview = format!("{verb} · {}", crate::state::preview(&req.task, 64));
        Ok(write)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn search_prefers_one_live_dispatch_and_requires_verified_idle_work() {
        let boot = crate::client::fresh_uuid_v4();
        let hash = "c".repeat(64);
        let row = json!({"name":"review","version":1,"display_name":"Design review","state":"idle",
            "persistence":"persistent","write_mode":"read_only","rollout_ref":"ref","last_checkpoint_ref":"ref","checkpoint_evidence":{"sha256":hash}});
        let mut data = json!({"boot_id":boot,"root_pid":8,"project_key":"p","version":1,"active":[],"streams":[row],"leases":{"review":{"state":"available"}}});
        let nodes = [ProcessNode {
            agent_path: "/agent/9".into(),
            pid: 9,
            parent_pid: Some(8),
            title: "review".into(),
            status: "running".into(),
        }];
        let choices = |d: &serde_json::Value| {
            serde_json::from_value::<Catalog>(d.clone())
                .unwrap()
                .choices(&nodes)
        };
        let choice = choices(&data).remove(0);
        assert!(matches!(
            choices(&data)[1].destination,
            Destination::Fork(_)
        ));
        assert_eq!(choice.title, "Design review");
        let req = choice.request("next", None).unwrap();
        assert_eq!(req.stream_name, "review");
        assert_eq!(req.checkpoint_sha256, hash);
        let resume = req;
        let fork_choice = choices(&data).remove(1);
        assert!(fork_choice.request("next", None).is_none());
        let fork = fork_choice.request("next", Some("Branch".into())).unwrap();
        assert!(!choice.matches_continuation(&fork));
        assert!(!fork_choice.matches_continuation(&resume));
        for (item, action) in [(&choice, resume), (&fork_choice, fork)] {
            assert!(item.matches_continuation(&action));
            let mut stale = action.clone();
            stale.boot_id = crate::client::fresh_uuid_v4().parse().unwrap();
            assert!(!item.matches_continuation(&stale));
            stale = action;
            stale.checkpoint_sha256 = "a".repeat(64);
            assert!(!item.matches_continuation(&stale));
        }
        for key in [
            "checkpoint_evidence",
            "last_checkpoint_ref",
            "version",
            "write_mode",
        ] {
            let mut broken = data.clone();
            broken["streams"][0][key] = json!(null);
            assert!(choices(&broken)[0].request("next", None).is_none());
        }
        data["leases"]["review"] = json!({"state":"held","holder_hint":"cron"});
        assert_eq!(
            choices(&data)[0].destination,
            Destination::Inspect("Held by Cron".into())
        );
        let child = json!({"stream_name":"review","root_pid":8,"child_pid":9,"child_run_id":"r","running":true,"role":"reviewer"});
        data["active"] = json!([child]);
        data["streams"][0]["state"] = json!("running");
        assert_eq!(choices(&data)[1].destination, Destination::Fork(hash));
        assert_eq!(
            choices(&data)[0].destination,
            Destination::Focus {
                path: "/agent/9".into(),
                run: "r".into()
            }
        );
        let mut orphan = nodes.clone();
        orphan[0].parent_pid = None;
        let catalog: Catalog = serde_json::from_value(data.clone()).unwrap();
        assert!(matches!(
            catalog.choices(&orphan)[0].destination,
            Destination::Inspect(_)
        ));
        data["active"] = json!([child, child]);
        assert!(matches!(
            choices(&data)[0].destination,
            Destination::Inspect(_)
        ));
        data["streams"] = json!([row, row]);
        assert!(choices(&data).is_empty());
    }
}
