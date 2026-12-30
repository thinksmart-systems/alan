//! A terminal PID is only a label. Join the action, dispatch and private
//! Ledger evidence before offering to keep the corresponding work.
use super::{Catalog, ProcessNode, ProjectRoot, Session};
use alan_agent_protocol::PromoteAgentRequest;
use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize)]
pub struct Completion {
    pub action_id: String,
    pub child_pid: u64,
    pub child_run_id: String,
    pub stream_name: String,
    pub rollout_ref: String,
    pub role: String,
    #[serde(skip)]
    pub kept_as: Option<String>,
}

impl Completion {
    pub fn matches_action(&self, raw: &str) -> bool {
        serde_json::from_str::<Value>(raw).ok().is_some_and(|v| {
            v["child_run_id"] == self.child_run_id
                && v["child_pid"]
                    .as_str()
                    .and_then(|pid| pid.parse::<u64>().ok())
                    == Some(self.child_pid)
                && v["stream_name"] == self.stream_name
                && v["child_state"] == "completed"
                && v["background"] == true
                && v["persistence"] == "one_off"
        })
    }

    pub fn request(&self, root: &ProjectRoot, title: &str) -> Option<PromoteAgentRequest> {
        if self.kept_as.is_some() {
            return None;
        }
        let req = PromoteAgentRequest {
            version: 1,
            id: crate::client::fresh_uuid_v4().parse().ok()?,
            project_key: root.project_key.clone(),
            boot_id: root.boot_id.parse().ok()?,
            root_pid: root.root_pid,
            stream_name: self.stream_name.clone(),
            child_pid: self.child_pid,
            child_run_id: self.child_run_id.parse().ok()?,
            action_id: self.action_id.clone(),
            rollout_ref: self.rollout_ref.clone(),
            display_name: title.trim().into(),
        };
        req.clone().into_submission().ok()?;
        Some(req)
    }
}

impl Catalog {
    fn completed(&self) -> Vec<Completion> {
        self.recent
            .iter()
            .filter_map(|row| {
                let mut item: Completion = serde_json::from_value(row.clone()).ok()?;
                if row["root_pid"] != self.root.root_pid
                    || row["state"] != "completed"
                    || self
                        .recent
                        .iter()
                        .filter(|v| v["action_id"] == item.action_id)
                        .count()
                        != 1
                    || self.leases.get(&item.stream_name)?["state"] != "available"
                {
                    return None;
                }
                let mut records = self
                    .streams
                    .iter()
                    .filter(|s| s["name"] == item.stream_name);
                let record = records.next()?;
                if records.next().is_some()
                    || record["version"] != 1
                    || record["write_mode"] != "read_only"
                    || record["rollout_ref"] != item.rollout_ref
                    || record["last_checkpoint_ref"] != item.rollout_ref
                    || !record["checkpoint_evidence"]["sha256"]
                        .as_str()
                        .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                    || !record["cron_binding"].is_null()
                    || !record["worktree_ref"].is_null()
                {
                    return None;
                }
                match (record["state"].as_str()?, record["persistence"].as_str()?) {
                    ("archived", "one_off") => {}
                    ("idle", "persistent") => {
                        item.kept_as = Some(record["display_name"].as_str()?.into())
                    }
                    _ => return None,
                }
                Some(item)
            })
            .collect()
    }
}

impl Session {
    pub(crate) async fn project_work(
        &self,
        root: &str,
        nodes: &mut [ProcessNode],
    ) -> (
        Option<ProjectRoot>,
        Vec<Completion>,
        Vec<super::Choice>,
        Vec<super::Dispatch>,
    ) {
        let bytes = self
            .shell
            .cat("/mnt/work/catalog")
            .await
            .unwrap_or_default();
        let Some(catalog) = super::project(&bytes, &self.boot_id, root, nodes) else {
            return Default::default();
        };
        let completed = catalog.completed();
        let choices = catalog.choices(nodes);
        let runs = catalog.dispatches();
        (Some(catalog.root), completed, choices, runs)
    }

    pub(crate) async fn keep(
        &self,
        agent: &str,
        req: &PromoteAgentRequest,
    ) -> anyhow::Result<crate::submissions::InputWrite> {
        let root = self.root_agent().await?;
        anyhow::ensure!(
            agent == root
                && req.boot_id.to_string() == self.boot_id
                && root == format!("/agent/{}", req.root_pid),
            "Root changed"
        );
        let (project, items, _, _) = self.project_work(&root, &mut []).await;
        anyhow::ensure!(
            project.is_some_and(|p| p.project_key == req.project_key)
                && items.iter().any(|c| c.kept_as.is_none()
                    && c.child_pid == req.child_pid
                    && c.child_run_id == req.child_run_id.to_string()
                    && c.rollout_ref == req.rollout_ref
                    && c.stream_name == req.stream_name
                    && c.action_id == req.action_id),
            "Work changed. Inspect the current receipt."
        );
        let result = self
            .shell
            .write("/mnt/work/promote", &serde_json::to_vec(req)?)
            .await;
        let mut write =
            crate::submissions::InputWrite::from_result(&root, req.id.to_string(), result)?;
        write.preview = format!("Keep · {}", crate::state::preview(&req.display_name, 64));
        Ok(write)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn only_a_matching_archived_dispatch_can_be_named() {
        let run = crate::client::fresh_uuid_v4();
        let reference = format!("sha256:{}", "a".repeat(64));
        let action = json!({"child_state":"completed","child_run_id":run,"child_pid":"9","stream_name":"review","background":true,"persistence":"one_off"});
        let mut bytes = json!({"version":1,"boot_id":crate::client::fresh_uuid_v4(),"project_key":"p","root_pid":8,
            "active":[],"leases":{"review":{"state":"available"}},
            "recent":[{"state":"completed","child_run_id":run,"child_pid":9,"stream_name":"review","root_pid":8,"role":"Reviewer","action_id":"a0","rollout_ref":reference}],
            "streams":[{"version":1,"name":"review","write_mode":"read_only","persistence":"one_off","state":"archived","rollout_ref":reference,"last_checkpoint_ref":reference,"checkpoint_evidence":{"sha256":"a".repeat(64)}}]});
        let catalog = |value: &Value| serde_json::from_value::<Catalog>(value.clone()).unwrap();
        let owner = catalog(&bytes);
        let item = owner.completed().pop().unwrap();
        assert!(item.matches_action(&action.to_string()));
        assert!(!item.matches_action(&action.to_string().replace(&run, "another")));
        let request = item.request(&owner.root, "  Review docs ").unwrap();
        assert_eq!(request.display_name, "Review docs");
        assert_eq!(request.stream_name, "review");
        for (path, bad) in [
            ("/recent/0/root_pid", json!(6)),
            ("/leases/review/state", json!("held")),
            ("/streams/0/rollout_ref", json!("another")),
            ("/streams/0/checkpoint_evidence", Value::Null),
            ("/streams/0/write_mode", json!("worktree")),
        ] {
            let mut stale = bytes.clone();
            *stale.pointer_mut(path).unwrap() = bad;
            assert!(catalog(&stale).completed().is_empty(), "{path}");
        }
        let row = &mut bytes["streams"][0];
        row["state"] = json!("idle");
        row["persistence"] = json!("persistent");
        row["display_name"] = json!("Review docs");
        let kept = catalog(&bytes).completed().pop().unwrap();
        assert_eq!(kept.kept_as.as_deref(), Some("Review docs"));
        assert!(kept.request(&owner.root, "Another").is_none());
    }
}
