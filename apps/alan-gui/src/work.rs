//! Join project-owned names to live AgentFS rows. Ledger records alone
//! cannot identify a Process, even within a single project.
use crate::{client::Session, model::ProcessNode};
use serde::Deserialize;

mod keep;
mod search;
pub use keep::Completion;
pub use search::{Choice, Destination};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize)]
pub struct ProjectRoot {
    pub boot_id: String,
    pub root_pid: u64,
    pub root_rollout_id: Option<String>,
    pub project_key: String,
}

#[derive(Deserialize)]
struct Catalog {
    version: u32,
    #[serde(flatten)]
    root: ProjectRoot,
    active: Vec<Child>,
    #[serde(default)]
    recent: Vec<serde_json::Value>,
    #[serde(default)]
    streams: Vec<serde_json::Value>,
    #[serde(default)]
    leases: serde_json::Value,
}

#[derive(Deserialize)]
struct Child {
    stream_name: Option<String>,
    root_pid: u64,
    child_pid: u64,
    child_run_id: String,
    running: Option<bool>,
    role: String,
}

// The catalog assigns agent-<uuid> when the user only supplied a role.
// Keep explicit stream names, including names that merely start with agent-.
fn work_label<'a>(stream: Option<&'a str>, role: Option<&'a str>) -> Option<&'a str> {
    fn clean(s: Option<&str>) -> Option<&str> {
        s.map(str::trim)
            .filter(|v| !v.is_empty() && !v.chars().any(char::is_control))
    }
    let stream = clean(stream);
    stream
        .filter(|s| {
            !s.strip_prefix("agent-")
                .is_some_and(|id| id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()))
        })
        .or_else(|| clean(role))
        .or(stream)
}

/// Parse read-only `/agent/<pid>/machine/identity` JSON into a safe display label,
/// preferring `stream_name` over `role` and rejecting control characters.
pub(crate) fn parse_agent_identity_label(bytes: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    struct AgentIdentity {
        version: u32,
        stream_name: Option<String>,
        role: Option<String>,
    }
    let id: AgentIdentity = serde_json::from_slice(bytes).ok()?;
    if id.version != 1 {
        return None;
    }
    let label = work_label(id.stream_name.as_deref(), id.role.as_deref())?;
    Some(crate::state::preview(label, 64))
}

fn project(bytes: &[u8], boot: &str, root: &str, nodes: &mut [ProcessNode]) -> Option<Catalog> {
    let catalog: Catalog = serde_json::from_slice(bytes).ok()?;
    let target = &catalog.root;
    if catalog.version != 1
        || target.boot_id != boot
        || target.project_key.trim().is_empty()
        || target.root_pid == 0
        || root != format!("/agent/{}", target.root_pid)
    {
        return None;
    }
    for node in nodes {
        if node.pid == target.root_pid
            || node.status != "running"
            || node.parent_pid != Some(target.root_pid)
        {
            continue;
        }
        let mut matches = catalog.active.iter().filter(|c| c.child_pid == node.pid);
        if let Some(c) = matches.next()
            && matches.next().is_none()
            && c.running == Some(true)
            && c.root_pid == target.root_pid
            && !c.child_run_id.is_empty()
            && let Some(label) = work_label(c.stream_name.as_deref(), Some(&c.role))
        {
            node.title = crate::state::preview(label, 64);
        }
    }
    Some(catalog)
}

impl Session {
    pub(crate) async fn process_title(&self, pid: u64, is_root: bool) -> String {
        if is_root {
            return "Root".into();
        }
        self.shell
            .cat(&format!("/agent/{pid}/machine/identity"))
            .await
            .ok()
            .and_then(|b| parse_agent_identity_label(&b))
            .unwrap_or_else(|| "Subagent".into())
    }

    pub(crate) async fn project_root(
        &self,
        root: &str,
        nodes: &mut [ProcessNode],
    ) -> Option<ProjectRoot> {
        let bytes = self.shell.cat("/mnt/work/catalog").await.ok()?;
        project(&bytes, &self.boot_id, root, nodes).map(|c| c.root)
    }
}

use alan_agent_protocol::NewAgentRequest;

impl ProjectRoot {
    pub(crate) fn request(&self, role: &str, task: &str) -> Result<NewAgentRequest, &'static str> {
        let request = NewAgentRequest {
            version: 1,
            id: crate::client::fresh_uuid_v4()
                .parse()
                .map_err(|_| "Could not create a request ID")?,
            boot_id: self.boot_id.parse().map_err(|_| "No live project")?,
            project_key: self.project_key.clone(),
            root_pid: self.root_pid,
            role: role.trim().into(),
            task: task.trim().into(),
        };
        request.validate().map_err(|_| "Enter a single-line name (up to 120 characters) and a task (up to 1,000 characters).")?;
        Ok(request)
    }

    pub(crate) fn owns(&self, req: &NewAgentRequest) -> bool {
        self.boot_id == req.boot_id.to_string()
            && self.project_key == req.project_key
            && self.root_pid == req.root_pid
    }
}

impl Session {
    pub async fn new_agent(
        &self,
        req: &NewAgentRequest,
    ) -> anyhow::Result<crate::submissions::InputWrite> {
        req.validate().map_err(anyhow::Error::msg)?;
        anyhow::ensure!(req.boot_id.to_string() == self.boot_id, "Host changed");
        let root = self.root_agent().await?;
        anyhow::ensure!(
            self.project_root(&root, &mut [])
                .await
                .is_some_and(|t| t.owns(req)),
            "Project or Root changed"
        );
        let result = self
            .shell
            .write("/mnt/work/new", &serde_json::to_vec(req)?)
            .await;
        creation_write(&root, req, result)
    }
}

pub(crate) fn creation_write(
    root: &str,
    req: &NewAgentRequest,
    result: Result<(), alan_ap::ErrorCode>,
) -> anyhow::Result<crate::submissions::InputWrite> {
    let mut write = crate::submissions::InputWrite::from_result(root, req.id.to_string(), result)?;
    if write.uncertain {
        write.creation = Some(Box::new(req.clone()));
    }
    write.preview = format!("New Agent · {}", crate::state::preview(&req.role, 64));
    Ok(write)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_live_unambiguous_dispatches_can_name_an_existing_agent() {
        let mut nodes = [ProcessNode {
            pid: 9,
            agent_path: "/agent/9".into(),
            parent_pid: Some(8),
            title: "Subagent".into(),
            status: "running".into(),
        }];
        let child = serde_json::json!({"root_pid":8,"child_pid":9,"child_run_id":"run","running":true,"role":"Reviewer"});
        let mut cat = serde_json::json!({"version":1,"project_key":"p","root_pid":8,"boot_id":"b","active":[child]});
        let bytes = cat.to_string();
        assert!(project(bytes.as_bytes(), "other", "/agent/8", &mut nodes).is_none());
        assert!(project(bytes.as_bytes(), "b", "/agent/7", &mut nodes).is_none());
        for active in [
            serde_json::json!([child, child]),
            serde_json::json!([]),
            serde_json::json!([{ "running":false,"child_pid":9,"root_pid":8,"role":"Old","child_run_id":"old"}]),
        ] {
            cat["active"] = active;
            assert!(project(cat.to_string().as_bytes(), "b", "/agent/8", &mut nodes).is_some());
            assert_eq!(nodes[0].title, "Subagent");
        }
        for parent in [None, Some(11)] {
            nodes[0].parent_pid = parent;
            project(bytes.as_bytes(), "b", "/agent/8", &mut nodes);
            assert_eq!(nodes[0].title, "Subagent");
        }
        nodes[0].parent_pid = Some(8);
        nodes[0].status = "exited".into();
        project(bytes.as_bytes(), "b", "/agent/8", &mut nodes);
        assert_eq!(nodes[0].title, "Subagent");
        nodes[0].status = "running".into();
        let target = project(bytes.as_bytes(), "b", "/agent/8", &mut nodes).unwrap();
        assert_eq!(target.root.project_key, "p");
        assert_eq!(nodes[0].title, "Reviewer");

        // stream_name takes precedence over role (even when role is empty).
        cat["active"] = serde_json::json!([{
            "root_pid": 8,
            "child_pid": 9,
            "child_run_id": "run",
            "running": true,
            "stream_name": "ws-checkout",
            "role": ""
        }]);
        assert!(project(cat.to_string().as_bytes(), "b", "/agent/8", &mut nodes).is_some());
        assert_eq!(nodes[0].title, "ws-checkout");
    }

    #[test]
    fn agent_identity_label_prefers_stream_name_and_rejects_malformed_values() {
        assert_eq!(parse_agent_identity_label(br#"{"version":1,"stream_name":"agent-0123456789abcdef0123456789abcdef","role":"Proofread"}"#).as_deref(),Some("Proofread"));

        assert_eq!(
            parse_agent_identity_label(
                br#"{"version":1,"stream_name":"ws-checkout","role":"researcher"}"#
            )
            .as_deref(),
            Some("ws-checkout")
        );
        assert_eq!(
            parse_agent_identity_label(br#"{"version":1,"role":"reviewer"}"#).as_deref(),
            Some("reviewer")
        );
        assert_eq!(parse_agent_identity_label(br#"{"version":1}"#), None);
        assert_eq!(
            parse_agent_identity_label(br#"{"version":2,"stream_name":"ws-checkout"}"#),
            None
        );
        assert_eq!(
            parse_agent_identity_label(br#"{"version":1,"stream_name":"bad\nname"}"#),
            None
        );
    }
}
