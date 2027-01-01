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
    recorded(stores, session_key, target, false)
}

/// An interrupted text form is historical evidence only. Never offer a permission
/// or the token of a terminated Process as a live decision.
pub fn recorded_project_question(
    stores: &AgentRuntimeStoreBindings,
    session_key: &str,
    target: &DecisionRef,
) -> Option<String> {
    recorded(stores, session_key, target, true)
}

fn recorded(
    stores: &AgentRuntimeStoreBindings,
    session_key: &str,
    target: &DecisionRef,
    question: bool,
) -> Option<String> {
    let scope = HistoryProjectScope::default()
        .session(session_key)
        .project_fingerprint?;
    // An empty request identifies a direct submission, never an answer or
    // wildcard. Its own dispatch must establish provenance instead of a resume.
    let direct = target.request.is_empty();
    if scope != target.scope || target.submission.is_empty() || (question && direct) {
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
    let file = if question {
        ownership::lock_session_source(&path, &target.rollout_id).ok()?
    } else {
        ownership::open_regular(&path).ok()?
    };
    if file.metadata().ok()?.len() > 16 * 1024 * 1024 {
        return None;
    }
    let mut reader = BufReader::new(file);
    let mut attributed = false;
    let mut last = None;
    let mut reply = None;
    let mut completed = false;
    let mut dispatched = false;
    let mut pending = None;
    for n in 0..MAX_LINES_PER_FILE {
        let Some(bytes) = read_bounded_line(&mut reader, MAX_SCAN_LINE_BYTES).ok()? else {
            return if question {
                pending
            } else {
                completed.then_some(reply).flatten()
            };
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
            RolloutItem::Message(_) | RolloutItem::ToolCall(_) | RolloutItem::Effect(_)
                if pending.is_some() =>
            {
                return None;
            }
            RolloutItem::ToolCall(t)
                if question
                    && dispatched
                    && t.name == "request_user_input"
                    && t.result["request_id"] == target.request =>
            {
                if !t.success
                    || t.redaction.is_some()
                    || t.result["status"] != "pending_structured_input"
                {
                    return None;
                }
                let form = alan_agent_engine::runtime::parse_structured_user_input_request(
                    &target.request,
                    &t.arguments,
                )?;
                let [field] = form.questions.as_slice() else {
                    return None;
                };
                if field.kind != alan_agent_engine::StructuredInputKind::Text
                    || field.prompt.len() > 1024
                {
                    return None;
                }
                pending = Some(field.prompt.clone());
            }
            RolloutItem::Message(m) => {
                last = m
                    .content
                    .filter(|_| m.role == RolloutMessageRole::Assistant);
            }
            RolloutItem::Event(event) => {
                let p = event.payload;
                let same = p["input"] == target.submission;
                match event.event_type.as_str() {
                    "machine_input_dispatched_v1" | "machine_inputs_dispatched_v1"
                        if question || direct =>
                    {
                        // A grouped input can own a pending question but does not
                        // prove that a particular dispatch alone produced a reply.
                        let selected = if event.event_type == "machine_inputs_dispatched_v1" {
                            let ids: Vec<String> =
                                serde_json::from_value(p.get("submission_ids")?.clone()).ok()?;
                            let member = ids.contains(&target.submission);
                            if member && direct {
                                return None;
                            }
                            member
                        } else {
                            p["submission_id"].as_str()? == target.submission
                        };
                        if dispatched && (!completed || selected) {
                            return None;
                        }
                        if selected {
                            dispatched = true;
                            attributed = direct;
                            last = None;
                        }
                    }
                    "decision_resume" if direct && same => return None,
                    // The recorded resume names the primary input, even when the
                    // selected submission was another member of the same batch.
                    "decision_resume" if pending.is_some() => return None,
                    "decision_resume" if same && p["request"] == target.request => {
                        if question || attributed {
                            return None;
                        }
                        attributed = true;
                        last = None;
                    }
                    "final_response" if same => {
                        if !attributed || reply.is_some() {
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
