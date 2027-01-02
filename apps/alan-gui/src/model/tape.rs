//! Tape messages, structured tape frames, action receipts, and UTF-8 stream decoding.

use std::collections::HashMap;

use serde_json::Value;

pub use super::evaluation::{
    BudgetedDecisionReceipt, EffectClass, IdentitySourceKind, NamespaceReadReceipt, ObjectIdentity,
    ProposalReceipt, ProvenanceRecord, ProvenanceResolution, ReadOnlyMcpReceipt, json_sha256,
};

/// Live viewport budgets. Retained history is paged from the same AgentFS files.
pub const LIVE_RECORDS: usize = 200;
pub const LIVE_RECEIPTS: usize = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    User,
    Command,
    Assistant,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Message {
    pub frame: Option<usize>,
    pub source: Option<alan_agent_protocol::InputOrigin>,
    /// Input or final model response only. Intermediate text is display-only.
    pub submission_id: Option<String>,
    pub output: Option<(String, i32, String)>,
    pub role: Role,
    pub text: String,
}

/// One Action receipt (`actions/<id>`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ActionReceipt {
    pub(crate) evaluation: Option<std::sync::Arc<super::Evaluation>>,
    pub child_run: Option<(u64, String)>,
    /// One bounded line from a finished background action's output.
    pub child_reply: Option<String>,
    pub id: String,
    pub name: String,
    pub status: String,
    pub title: String,
    pub command: Option<String>,
    pub diff_stats: Option<(usize, usize)>,
    /// One-based index of the admitted input, absent for uncorrelated receipts.
    pub input_number: Option<usize>,
    pub in_current_turn: bool,
}

fn parse_action_diff_stats(parsed: &Value) -> Option<(usize, usize)> {
    use alan_agent_protocol::{DiffLine, ToolResultPresentation};
    if let Some(pres) = parsed.get("presentation")
        && let Ok(ToolResultPresentation::Diff { hunks, .. }) =
            serde_json::from_value::<ToolResultPresentation>(pres.clone())
    {
        let (mut a, mut r) = (0usize, 0usize);
        for hunk in hunks {
            for line in hunk.lines {
                match line {
                    DiffLine::Added { .. } => a += 1,
                    DiffLine::Removed { .. } => r += 1,
                    DiffLine::Context { .. } => {}
                }
            }
        }
        return (a > 0 || r > 0).then_some((a, r));
    }
    let diff = parsed
        .get("diff")
        .or_else(|| parsed.get("patch"))
        .and_then(Value::as_str)?;
    let (mut a, mut r) = (0usize, 0usize);
    for line in diff.lines() {
        if line.starts_with('+') && !line.starts_with("+++") {
            a += 1;
        } else if line.starts_with('-') && !line.starts_with("---") {
            r += 1;
        }
    }
    (a > 0 || r > 0).then_some((a, r))
}

impl ActionReceipt {
    pub fn from_files(id: &str, name: &str, status: &str, result: &str) -> Self {
        let trimmed_name = name.trim().to_string();
        let parsed = serde_json::from_str::<Value>(result).ok();
        let title = parsed
            .as_ref()
            .and_then(|v| v.get("title").and_then(Value::as_str).map(str::to_string))
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| trimmed_name.clone());
        // A Bash title can contain just the first line of a longer script.
        // Use the command presentation or an explicit legacy command only.
        let command = parsed.as_ref().and_then(|v| {
            if !matches!(
                trimmed_name.as_str(),
                "bash" | "exec" | "shell" | "command" | "run_command"
            ) {
                return None;
            }
            let presentation = &v["presentation"];
            let cmd = if presentation["form"] == "command" {
                presentation.get("cmdline")
            } else {
                v.get("command").or_else(|| v.get("cmd"))
            };
            cmd.and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });
        let status = status.trim();
        let contradicted = parsed.as_ref().is_some_and(|v| {
            v["success"] == false
                || v["outcome"]["success"] == false
                || [&v["exit_code"], &v["presentation"]["exit_code"]]
                    .into_iter()
                    .any(|code| !code.is_null() && code.as_i64() != Some(0))
        });
        let status = if Self::is_success(status) && contradicted {
            "failed"
        } else {
            status
        };
        let diff_stats = parsed.as_ref().and_then(parse_action_diff_stats);
        Self {
            id: id.to_string(),
            child_reply: None,
            child_run: parsed.as_ref().and_then(|v| {
                let pid = v["child_pid"].as_str()?.parse().ok()?;
                let run = v["child_run_id"].as_str()?.trim();
                (v["background"] == true && !run.is_empty()).then(|| (pid, run.to_owned()))
            }),
            name: trimmed_name,
            status: status.to_string(),
            title,
            command,
            diff_stats,
            evaluation: None,
            input_number: None,
            in_current_turn: true,
        }
    }

    fn is_success(status: &str) -> bool {
        matches!(status, "ok" | "completed" | "succeeded" | "done")
    }

    pub fn succeeded(&self) -> bool {
        Self::is_success(&self.status)
    }

    pub fn running_in_current_turn(&self) -> bool {
        self.in_current_turn && self.running()
    }

    pub fn running(&self) -> bool {
        self.status == "running"
    }

    pub fn failed(&self) -> bool {
        matches!(
            self.status.as_str(),
            "failed" | "error" | "denied" | "rejected"
        )
    }

    pub fn glyph(&self) -> &'static str {
        if self.running() {
            "●"
        } else if self.succeeded() {
            "✓"
        } else {
            "–"
        }
    }

    pub fn provenance(&self) -> ProvenanceResolution {
        match self
            .evaluation
            .as_ref()
            .and_then(|e| e.owner_scope.as_deref())
        {
            Some(scope) => self.provenance_in_scope(scope),
            None => ProvenanceResolution::InsufficientEvidence("Action has no scoped evaluation"),
        }
    }

    pub fn provenance_in_scope(&self, owner_scope: &str) -> ProvenanceResolution {
        let Some(eval) = self.evaluation.as_ref() else {
            return ProvenanceResolution::InsufficientEvidence("Action has no verified evaluation");
        };
        match ObjectIdentity::new(
            owner_scope,
            &format!("action:{}", self.id),
            IdentitySourceKind::ActionReceipt,
        ) {
            Some(identity) => ProvenanceResolution::Resolved(Box::new(ProvenanceRecord {
                identity,
                binding_site: None,
                revision: eval.revision.clone(),
                input_digest: eval.input_digest.clone(),
                effect_class: eval.effect_class.clone(),
                evaluation: Some(eval.clone()),
            })),
            None => ProvenanceResolution::InsufficientEvidence("Invalid action identity"),
        }
    }
}

// A recovered dialogue has display-only user messages without submission IDs.
// Restored action receipts are republished after them, independently of turn order.
fn user_input_admitted(line: &str) -> Option<bool> {
    let v = serde_json::from_str::<Value>(line).ok()?;
    (v["kind"] == "message" && v["role"] == "user").then(|| {
        v["submission_id"]
            .as_str()
            .is_some_and(|id| !id.trim().is_empty())
    })
}

/// Tag `actions` with whether each action belongs to the current/latest turn
/// (created since the last `TapeKind::Input` boundary in `{agent}/machine/tape`),
/// by correlating `tape:<len>` and `action:<id>` records in `{agent}/events`.
pub fn tag_current_turn_actions(
    actions: &mut [ActionReceipt],
    tape_bytes: &[u8],
    events_bytes: &[u8],
) {
    let inputs: Vec<_> = String::from_utf8_lossy(tape_bytes)
        .lines()
        .filter_map(user_input_admitted)
        .collect();
    let total_inputs = inputs.len();
    let events_text = String::from_utf8_lossy(events_bytes);
    let mut tape_cursor = 0usize;
    let mut seen_inputs = 0usize;
    let mut action_turn: HashMap<String, usize> = HashMap::new();

    for line in events_text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(len_str) = line.strip_prefix("tape:") {
            let Ok(len) = len_str.parse::<usize>() else {
                continue;
            };
            let end = tape_cursor.saturating_add(len);
            if end > tape_bytes.len() {
                seen_inputs = total_inputs.saturating_add(1);
                tape_cursor = tape_bytes.len();
                continue;
            }
            let slice = String::from_utf8_lossy(&tape_bytes[tape_cursor..end]);
            for tape_line in slice.lines() {
                if user_input_admitted(tape_line).is_some() {
                    seen_inputs += 1;
                }
            }
            tape_cursor = end;
        } else if let Some(id) = line.strip_prefix("action:") {
            let id = id.trim();
            if !id.is_empty() {
                action_turn.entry(id.to_string()).or_insert(seen_inputs);
            }
        }
    }

    for action in actions {
        action.input_number = action_turn
            .get(&action.id)
            .copied()
            .filter(|&n| n > 0 && inputs.get(n - 1) == Some(&true));
        action.in_current_turn = action.input_number == Some(total_inputs);
    }
}

fn tail<T>(iter: impl Iterator<Item = T>, limit: usize) -> Vec<T> {
    let mut rows = std::collections::VecDeque::new();
    for row in iter {
        if limit == 0 {
            continue;
        }
        if rows.len() == limit {
            rows.pop_front();
        }
        rows.push_back(row);
    }
    rows.into()
}

/// Tail of the Tape's JSONL messages, ignoring other record kinds.
pub fn parse_tape(bytes: &[u8], limit: usize) -> Vec<Message> {
    tape_with_ids(bytes, limit).0
}

pub(crate) fn tape_with_ids(bytes: &[u8], limit: usize) -> (Vec<Message>, Vec<String>) {
    let mut ids = Vec::new();
    let text = String::from_utf8_lossy(bytes);
    let messages = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .enumerate()
        .filter(|(_, v)| v["kind"] == "message")
        .filter_map(|(idx, v)| {
            let content = v["content"].as_str().filter(|s| !s.trim().is_empty())?;
            let role = match v.get("role")?.as_str()? {
                "user" if v["input_intent"] == "command" => Role::Command,
                "user" => Role::User,
                "assistant" => Role::Assistant,
                _ => return None,
            };
            let submission = v["submission_id"].as_str().filter(|s| !s.is_empty());
            if role != Role::Assistant
                && let Some(id) = submission
            {
                ids.push(id.to_owned());
            }
            Some(Message {
                frame: Some(idx + 1),
                source: serde::Deserialize::deserialize(&v).ok(),
                submission_id: submission
                    .filter(|_| role != Role::Assistant || v["final_response"] == true)
                    .map(str::to_owned),
                output: None,
                role,
                text: content.to_owned(),
            })
        });
    (tail(messages, limit), ids)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TapeKind {
    Input,
    Output,
    Tool,
    Checkpoint,
    Rollback(usize),
    System,
}

impl TapeKind {
    pub fn tag(self) -> &'static str {
        match self {
            Self::Input => "Input",
            Self::Output => "Output",
            Self::Tool => "Tool",
            Self::Checkpoint => "Checkpoint",
            Self::Rollback(_) => "Rollback",
            Self::System => "State",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TapeFrame {
    pub submission_id: Option<String>,
    pub related: Vec<String>,
    pub input_number: Option<usize>,
    pub index: usize,
    pub kind: TapeKind,
    pub label: String,
    pub summary: String,
    pub body: String,
    pub checkpoint_id: Option<String>,
    pub is_command: bool,
    pub rollback_turns: Option<usize>,
}

/// Structured view of `machine/tape` frames for the Turing Machine `Tape` tab.
pub fn parse_tape_frames(bytes: &[u8], limit: usize) -> Vec<TapeFrame> {
    let text = String::from_utf8_lossy(bytes);
    let mut inputs = 0;
    let frames = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .enumerate()
        .map(|(i, v)| {
            let raw_kind = v
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("record")
                .to_string();
            let role = v.get("role").and_then(Value::as_str).unwrap_or("");
            let is_command = raw_kind == "message"
                && role == "user"
                && v.get("input_intent").and_then(Value::as_str) == Some("command")
                && v["content"]
                    .as_str()
                    .is_some_and(|s| !s.trim().is_empty() && !s.contains('\0'));
            let kind = match (raw_kind.as_str(), role) {
                ("message", "user") => TapeKind::Input,
                ("message", "assistant") => TapeKind::Output,
                ("tool_call" | "tool_result" | "action", _) => TapeKind::Tool,
                ("checkpoint", _) => TapeKind::Checkpoint,
                ("rollback", _) => TapeKind::Rollback(
                    v["turns"]
                        .as_u64()
                        .and_then(|n| usize::try_from(n).ok())
                        .unwrap_or(usize::MAX),
                ),
                _ => TapeKind::System,
            };
            let label = match (raw_kind.as_str(), role) {
                ("message", "user") if is_command => "Command input".to_string(),
                ("message", "user") => "User input".to_string(),
                ("message", "assistant") => "Assistant output".to_string(),
                ("tool_call", _) => v
                    .get("name")
                    .and_then(Value::as_str)
                    .map(|n| format!("Tool · {n}"))
                    .unwrap_or_else(|| "Tool call".into()),
                ("checkpoint", _) => "Checkpoint".to_string(),
                ("rollback", _) => "Rolled back in memory".to_string(),
                _ => raw_kind.clone(),
            };
            let body = v
                .get("content")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| serde_json::to_string_pretty(&v).unwrap_or_default());
            let summary = body
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or(&label)
                .trim()
                .chars()
                .take(88)
                .collect();
            let checkpoint_id = v
                .get("checkpoint_id")
                .or_else(|| v.get("id"))
                .and_then(Value::as_str)
                .filter(|_| kind == TapeKind::Checkpoint)
                .map(str::to_string);
            TapeFrame {
                submission_id: v["submission_id"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned),
                related: v["related_submission_ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned)
                    .collect(),
                input_number: (kind == TapeKind::Input).then(|| {
                    inputs += 1;
                    inputs
                }),
                index: i + 1,
                kind,
                label,
                summary,
                body,
                checkpoint_id,
                is_command,
                rollback_turns: None,
            }
        });
    let mut frames = tail(frames, limit);
    // Compute turns required to roll back to each checkpoint (after) or input (inclusive).
    let mut input_turns_after = 0usize;
    let mut removed = 0usize;
    for frame in frames.iter_mut().rev() {
        match frame.kind {
            TapeKind::Rollback(count) => removed = removed.saturating_add(count),
            TapeKind::Input if removed > 0 => removed -= 1,
            TapeKind::Checkpoint if removed > 0 => {}
            TapeKind::Input => {
                input_turns_after += 1;
                frame.rollback_turns = Some(input_turns_after);
            }
            TapeKind::Checkpoint => {
                frame.rollback_turns = (input_turns_after > 0).then_some(input_turns_after);
            }
            _ => {}
        }
    }
    frames
}

pub fn turns_to_rollback_to_frame(frames: &[TapeFrame], frame_index: usize) -> Option<usize> {
    frames
        .iter()
        .find(|f| f.index == frame_index)
        .and_then(|f| f.rollback_turns)
}

/// The tail and snapshot can arrive in either order, even across a chunk.
/// Only render the bytes after the cursor, keeping a straddling scalar whole.
pub(crate) fn output_suffix(text: &str, end: u64, cursor: u64) -> &str {
    let remaining = end.saturating_sub(cursor).min(text.len() as u64) as usize;
    &text[text.floor_char_boundary(text.len() - remaining)..]
}

/// UTF-8 decoder for `io/output` chunks that may split code points.
#[derive(Default)]
pub struct Utf8Carry {
    pending: Vec<u8>,
}

impl Utf8Carry {
    pub fn decoded_end(&self, offset: u64) -> u64 {
        offset.saturating_sub(self.pending.len() as u64)
    }

    pub fn push(&mut self, chunk: &[u8]) -> String {
        self.pending.extend_from_slice(chunk);
        match std::str::from_utf8(&self.pending) {
            Ok(text) => {
                let out = text.to_string();
                self.pending.clear();
                out
            }
            Err(err) if err.error_len().is_none() => {
                let valid = err.valid_up_to();
                let out = String::from_utf8_lossy(&self.pending[..valid]).into_owned();
                self.pending.drain(..valid);
                out
            }
            Err(_) => {
                let out = String::from_utf8_lossy(&self.pending).into_owned();
                self.pending.clear();
                out
            }
        }
    }
}
