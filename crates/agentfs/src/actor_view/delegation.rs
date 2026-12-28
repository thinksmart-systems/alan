//! A connection owns the strong reference. A descriptor only remembers the
//! grant at walk time, so hand-back cannot resurrect an old pending write.
use super::*;
use std::sync::Weak;

impl AgentRootFs {
    /// The Host grants automatically only for its own newly booted Process.
    /// Subsequent attachments wait for explicit consent. A second observer
    /// cannot displace a live connection.
    pub async fn automation_view(
        self: &Arc<Self>,
        name: &str,
        initial: bool,
    ) -> Result<(Arc<AgentRootView>, Arc<()>), ErrorCode> {
        let (pid, agent) = self.live_agent(name).await?;
        let connection = Arc::new(());
        let identity = Arc::downgrade(&connection);
        {
            let mut state = agent.state.lock().await;
            if state.delegate.strong_count() == 0 {
                state.delegate = identity.clone();
                state.granted = initial.then_some(true);
                state.revision = Fid::fresh().as_u64();
                state.external_progress = None;
                state.bump(&crate::Node::UiActivity);
                state.bump(&crate::Node::Delegation);
            }
        }
        let mut view = AgentRootView::new(self.clone(), AgentActorView::Client);
        view.delegate = Some((pid, agent, identity));
        Ok((Arc::new(view), connection))
    }
}

impl AgentRootView {
    pub(super) async fn writable(&self, entry: &ViewFid) -> bool {
        if !self.view.allows_write(&entry.target) {
            return false;
        }
        let Some((process, agent, connection)) = &self.delegate else {
            return true;
        };
        let state = agent.state.lock().await;
        if state.granted != Some(true)
            || entry.revision != state.revision
            || !Weak::ptr_eq(connection, &state.delegate)
            || connection.strong_count() == 0
        {
            return false;
        }
        match &entry.target {
            ResolvedTarget::ProcSurface { pid, .. } => pid == process,
            ResolvedTarget::AgentSurface { pid, names } if pid == process => match names.as_slice()
            {
                [dir, _] => dir == "machine" || dir == "io",
                [_, id, _] => state
                    .requests
                    .get(id)
                    .is_some_and(|request| request.kind == "structured_input"),
                _ => false,
            },
            _ => false,
        }
    }

    pub(super) async fn change_grant(&self, pid: &str, command: &str) -> Result<(), ErrorCode> {
        if self.view != AgentActorView::Client || self.delegate.is_some() {
            return Err(ErrorCode::NoAccess);
        }
        let (_, agent) = self.root.live_agent(pid).await?;
        let _commit = agent.commit.lock().await;
        let mut state = agent.state.lock().await;
        let (verb, rev) = command.split_once(' ').ok_or(ErrorCode::BadRequest)?;
        if state.delegate.strong_count() == 0
            || rev != state.revision.to_string()
            || !matches!(
                (verb, state.granted),
                ("grant", None) | ("takeover", Some(true)) | ("handback", Some(false))
            )
        {
            return Err(ErrorCode::NoAccess);
        }
        state.granted = Some(verb != "takeover");
        state.revision = Fid::fresh().as_u64();
        state.external_progress = None;
        state.bump(&crate::Node::UiActivity);
        state.bump(&crate::Node::Delegation);
        if verb == "takeover" {
            state.events.append(b"ctl:queue-v1 pause\n").await;
        }
        Ok(())
    }
}

pub(super) fn allowed_command(command: &str) -> bool {
    let envelope;
    let command = if let Some(json) = command.strip_prefix("ctl-v1 ") {
        envelope = serde_json::from_str::<serde_json::Value>(json).unwrap_or_default();
        envelope["command"].as_str().unwrap_or_default()
    } else {
        command
    };
    matches!(
        command,
        "compact"
            | "interrupt"
            | "queue-v1 discard"
            | "queue-v1 continue"
            | "reset-session"
            | "rollback"
            | "trust-posture governed"
    ) || command.starts_with("queue-v1 interrupt ")
        || command.starts_with("rollback ")
        || command.starts_with("rollback-if-current ")
        || command.starts_with("select-model ")
        || command.starts_with("project-cwd-v1 ")
}

// Stamp the final buffered payload after the live connection check. An adapter
// cannot present itself as a desktop writer. Legacy text keeps its wire format.
pub(super) fn external_input(data: &[u8]) -> Result<Vec<u8>, ErrorCode> {
    const MAGIC: &[u8] = b"alan-input-v1\n";
    let Some(payload) = data.strip_prefix(MAGIC) else {
        return Ok(data.to_vec());
    };
    let mut record: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(payload).map_err(|_| ErrorCode::BadRequest)?;
    record.insert("input_source".into(), "external_agent".into());
    let mut bytes = MAGIC.to_vec();
    serde_json::to_writer(&mut bytes, &record).map_err(|_| ErrorCode::BadRequest)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::allowed_command;

    #[test]
    fn allowed_command_permits_bounded_controls_and_blocks_trust_widening() {
        let allowed = [
            "compact",
            "interrupt",
            "queue-v1 interrupt sub-1",
            "queue-v1 discard",
            "queue-v1 continue",
            "reset-session",
            "rollback",
            "rollback 2",
            "rollback-if-current sha256:0000000000000000000000000000000000000000000000000000000000000000 1",
            "select-model ctl-1 gpt-5.4",
            r#"project-cwd-v1 {"id":"ctl-2","path":"/mnt/grants/wt"}"#,
            "trust-posture governed",
        ];
        for cmd in allowed {
            assert!(allowed_command(cmd), "expected bare `{cmd}` to be allowed");
            let wrapped = format!(
                "ctl-v1 {}",
                serde_json::json!({ "id": "c1", "command": cmd })
            );
            assert!(
                allowed_command(&wrapped),
                "expected ctl-v1 `{cmd}` to be allowed"
            );
        }

        let denied = [
            "trust-posture trusted",
            "trust-posture confined-smart",
            "trust-posture confined-trusted",
            "trust-posture unsafe-host-account",
            "grant 1",
            "takeover 1",
            "handback 1",
            "queue-v1 pause",
            "unknown-verb",
        ];
        for cmd in denied {
            assert!(!allowed_command(cmd), "expected bare `{cmd}` to be denied");
            let wrapped = format!(
                "ctl-v1 {}",
                serde_json::json!({ "id": "c1", "command": cmd })
            );
            assert!(
                !allowed_command(&wrapped),
                "expected ctl-v1 `{cmd}` to be denied"
            );
        }
    }
}
