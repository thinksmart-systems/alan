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
            input_source: None,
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
            input_source: None,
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

/// A catalog entry reveals the position, without copying conversation
/// text or exposing a recorder path. Selection still requires authorization.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TapePoint {
    pub root: String,
    pub through_turn: usize,
    pub recorded_at: String,
}

/// Resume one explicitly selected, read-only workstream at the revision the
/// caller saw. A checkpoint digest is a precondition, never a path or grant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResumeWorkRequest {
    pub version: u8,
    pub id: Uuid,
    pub boot_id: Uuid,
    pub project_key: String,
    pub root_pid: u64,
    pub stream_name: String,
    pub checkpoint_sha256: String,
    /// Required for v1 result quoting and v2 Tape branches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_title: Option<String>,
    pub task: String,
}

impl ResumeWorkRequest {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !matches!(self.version, 1 | 2)
            || (self.version == 2 && self.fork_title.is_none())
            || self.id.is_nil()
            || self.boot_id.is_nil()
            || self.root_pid == 0
            || self.project_key.trim().is_empty()
            || self.project_key.len() > 128
            || self.stream_name.is_empty()
            || self.stream_name.trim() != self.stream_name
            || self.stream_name.chars().count() > 128
            || self.stream_name.contains(['/', '\\'])
            || self.stream_name.chars().any(char::is_control)
            || matches!(self.stream_name.as_str(), "." | "..")
            || self.task.trim().is_empty()
            || self.task.chars().count() > 1000
            || self.task.contains('\0')
            || self.fork_title.as_ref().is_some_and(|title| {
                title.is_empty()
                    || title.trim() != title
                    || title.chars().count() > 120
                    || title.chars().any(char::is_control)
            })
            || self.checkpoint_sha256.len() != 64
            || !self
                .checkpoint_sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err("invalid resume target or task");
        }
        Ok(())
    }

    pub fn into_submission(self) -> Result<crate::Submission, &'static str> {
        self.validate()?;
        Ok(crate::Submission {
            input_source: None,
            id: self.id.to_string(),
            intent: crate::InputIntent::ForceAgent,
            op: crate::Op::Input {
                parts: vec![crate::ContentPart::structured(if self.version == 2 {
                    serde_json::json!({"branch_work_v2":self})
                } else {
                    serde_json::json!({"resume_work_v1":self})
                })],
                mode: crate::InputMode::FollowUp,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn continuation_requires_a_revision_and_cannot_supply_a_path_or_grant() {
        let mut req = ResumeWorkRequest {
            version: 1,
            id: Uuid::new_v4(),
            boot_id: Uuid::new_v4(),
            project_key: "p".into(),
            root_pid: 8,
            stream_name: "review".into(),
            checkpoint_sha256: "f".repeat(64),
            task: "Continue".into(),
            fork_title: None,
        };
        let input = req.clone().into_submission().unwrap();
        assert_eq!(input.id, req.id.to_string());
        for key in [
            "path",
            "host_mounts",
            "read_only",
            "role",
            "scope",
            "write_mode",
        ] {
            let mut r = serde_json::to_value(&req).unwrap();
            r[key] = serde_json::json!("x");
            assert!(serde_json::from_value::<ResumeWorkRequest>(r).is_err());
        }
        req.fork_title = Some("  ".into());
        assert!(req.validate().is_err());
        req.fork_title = Some("Alternative".into());
        assert!(req.validate().is_ok());
        req.stream_name = "../ref".into();
        assert!(req.validate().is_err());
        req.stream_name = "review".into();
        req.checkpoint_sha256.clear();
        assert!(req.validate().is_err());
    }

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
