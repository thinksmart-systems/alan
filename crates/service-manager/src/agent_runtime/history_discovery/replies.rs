//! Read one historical decision. No recovery, writer lease or Process creation.
use super::*;
use alan_agent_engine::DecisionRef;

/// The local Host supplies the current, independently reconstructed mount identity.
/// Never interpret a client-provided scope, recording or request as a path.
pub fn recorded_project_reply(
    stores: &AgentRuntimeStoreBindings,
    session_key: &str,
    target: &DecisionRef,
) -> Option<String> {
    let scope = HistoryProjectScope::default()
        .session(session_key)
        .project_fingerprint?;
    if scope != target.scope || target.submission.is_empty() || target.request.is_empty() {
        return None;
    }
    let id = uuid::Uuid::parse_str(&target.rollout_id).ok()?;
    let suffix = format!("-{id}.jsonl");
    let mut paths = fs::read_dir(stores.rollouts.join("sessions").join(&scope))
        .ok()?
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().ends_with(&suffix));
    let path = paths.next()?.path();
    if paths.next().is_some() || ownership::session_scope(&path)? != scope {
        return None;
    }
    let file = ownership::open_regular(&path).ok()?;
    if file.metadata().ok()?.len() > 16 * 1024 * 1024 {
        return None;
    }
    let mut reader = BufReader::new(file);
    let mut resumed = false;
    let mut last = None;
    let mut reply = None;
    let mut completed = false;
    for n in 0..MAX_LINES_PER_FILE {
        let Some(bytes) = read_bounded_line(&mut reader, MAX_SCAN_LINE_BYTES).ok()? else {
            return completed.then_some(reply).flatten();
        };
        if !bytes.ends_with(b"\n") {
            return None;
        }
        let item: RolloutItem = serde_json::from_slice(&bytes).ok()?;
        match item {
            RolloutItem::AgentMachineMeta(meta)
                if n == 0 && meta.rollout_id == target.rollout_id =>
            {
                continue;
            }
            RolloutItem::AgentMachineMeta(_) => return None,
            _ if n == 0 => return None,
            RolloutItem::Message(m) => {
                last = m
                    .content
                    .filter(|_| m.role == RolloutMessageRole::Assistant);
            }
            RolloutItem::Event(event) => {
                let p = event.payload;
                let same = p["input"] == target.submission;
                match event.event_type.as_str() {
                    "decision_resume" if same && p["request"] == target.request => {
                        if resumed || completed {
                            return None;
                        }
                        resumed = true;
                        last = None;
                    }
                    "final_response" if same => {
                        if !resumed || completed || reply.is_some() {
                            return None;
                        }
                        let text = last.take()?;
                        if text.trim().is_empty()
                            || p["sha256"] != hex::encode(Sha256::digest(text.as_bytes()))
                        {
                            return None;
                        }
                        reply = Some(text.chars().take(181).collect());
                    }
                    "input_terminal"
                        if p["inputs"]
                            .as_array()?
                            .iter()
                            .any(|id| id == &target.submission) =>
                    {
                        if completed || reply.is_none() || p["status"] != "completed" {
                            return None;
                        }
                        completed = true;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    None
}
