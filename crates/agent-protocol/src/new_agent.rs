//! Explicit, read-only background delegation to a concrete project Root.
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewAgentRequest {
    pub version: u8,
    pub id: Uuid,
    pub boot_id: Uuid,
    pub project_key: String,
    pub root_pid: u64,
    pub role: String,
    pub task: String,
}

impl NewAgentRequest {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.version != 1
            || self.id.is_nil()
            || self.boot_id.is_nil()
            || self.root_pid == 0
            || self.project_key.trim().is_empty()
            || self.project_key.len() > 128
        {
            return Err("invalid New Agent identity");
        }
        if self.role.trim().is_empty()
            || self.role.chars().count() > 120
            || self.role.chars().any(char::is_control)
            || self.task.trim().is_empty()
            || self.task.chars().count() > 1000
            || self.task.contains('\0')
        {
            return Err("invalid New Agent role or task");
        }
        Ok(())
    }

    /// The submission UUID belongs to the caller. A retry must retain it.
    pub fn into_submission(self) -> Result<crate::Submission, &'static str> {
        self.validate()?;
        Ok(crate::Submission {
            id: self.id.to_string(),
            intent: crate::InputIntent::ForceAgent,
            op: crate::Op::Input {
                parts: vec![crate::ContentPart::structured(
                    serde_json::json!({"new_agent_v1":self}),
                )],
                mode: crate::InputMode::FollowUp,
            },
        })
    }
}

/// Keep a completed child under a user-visible name. The original stream,
/// dispatch and recorder remain the identities used for continuation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromoteAgentRequest {
    pub version: u8,
    pub id: Uuid,
    pub boot_id: Uuid,
    pub project_key: String,
    pub root_pid: u64,
    pub stream_name: String,
    pub child_run_id: Uuid,
    pub child_pid: u64,
    pub action_id: String,
    pub rollout_ref: String,
    pub display_name: String,
}

impl PromoteAgentRequest {
    /// Promotion cannot supply a path, grant, new task, or execution policy.
    pub fn into_submission(self) -> Result<crate::Submission, &'static str> {
        if self.version != 1
            || self.id.is_nil()
            || self.boot_id.is_nil()
            || self.child_run_id.is_nil()
            || self.child_pid == 0
            || self.root_pid == 0
            || self.child_pid == self.root_pid
            || [
                &self.project_key,
                &self.stream_name,
                &self.action_id,
                &self.display_name,
            ]
            .iter()
            .any(|v| {
                v.is_empty()
                    || v.trim() != *v
                    || v.chars().count() > 128
                    || v.chars().any(char::is_control)
            })
            || !self
                .rollout_ref
                .strip_prefix("sha256:")
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err("invalid promotion identity or name");
        }
        Ok(crate::Submission {
            id: self.id.to_string(),
            intent: crate::InputIntent::ForceAgent,
            op: crate::Op::Input {
                parts: vec![crate::ContentPart::structured(
                    serde_json::json!({"promote_agent_v1":self}),
                )],
                mode: crate::InputMode::FollowUp,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delegation_cannot_choose_a_mount_or_escalate_to_a_writer() {
        let mut req = NewAgentRequest {
            version: 1,
            id: Uuid::new_v4(),
            boot_id: Uuid::new_v4(),
            project_key: "proj-a".into(),
            root_pid: 8,
            role: "Review".into(),
            task: "Check docs".into(),
        };
        assert_eq!(
            req.clone().into_submission().unwrap().id,
            req.id.to_string()
        );
        for key in ["read_only", "host_mounts", "stream_name", "model", "budget"] {
            let mut body = serde_json::to_value(&req).unwrap();
            body[key] = serde_json::json!(false);
            assert!(serde_json::from_value::<NewAgentRequest>(body).is_err());
        }
        req.role.push('\n');
        assert!(req.into_submission().is_err());
    }
}
