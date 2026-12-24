//! Parsing and correlation helpers for `machine/ctl` commands.

use alan_agent_protocol::{ConfinedTrustPosture, Op, Submission, UiEvent};
use anyhow::Result;

const MAX_MACHINE_CTL_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CtlCorrelation {
    pub(crate) id: String,
    pub(crate) command: String,
}

#[derive(Debug, Clone)]
pub(crate) enum RuntimeControlEvent {
    Submission(Submission, Option<CtlCorrelation>),
    ImmediateControlFailure(UiEvent),
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CtlEnvelope {
    id: String,
    command: String,
}

pub(crate) fn parse_machine_control_event(command: &str) -> Result<Option<RuntimeControlEvent>> {
    let trimmed = command.trim();
    if trimmed == "ctl-v1" || trimmed.starts_with("ctl-v1 ") || trimmed.starts_with("ctl-v1{") {
        if command.len() > MAX_MACHINE_CTL_BYTES {
            anyhow::bail!("ctl-v1 payload exceeds {MAX_MACHINE_CTL_BYTES} bytes");
        }
        let Some(json) = trimmed.strip_prefix("ctl-v1 ") else {
            anyhow::bail!("invalid ctl-v1 envelope");
        };
        let envelope: CtlEnvelope = match serde_json::from_str(json) {
            Ok(envelope) => envelope,
            Err(err) => {
                if let Some(failure) = recoverable_ctl_envelope_failure(json, &err) {
                    return Ok(Some(RuntimeControlEvent::ImmediateControlFailure(failure)));
                }
                return Err(anyhow::anyhow!("malformed ctl-v1 envelope: {err}"));
            }
        };
        if envelope.id.trim().is_empty() {
            anyhow::bail!("ctl-v1 correlation id must not be empty");
        }
        let inner_trimmed = envelope.command.trim();
        if inner_trimmed == "ctl-v1"
            || inner_trimmed.starts_with("ctl-v1 ")
            || inner_trimmed.starts_with("ctl-v1{")
        {
            return Ok(Some(RuntimeControlEvent::ImmediateControlFailure(
                UiEvent::ControlResult {
                    id: envelope.id,
                    command: envelope.command,
                    ok: false,
                    detail: Some("nested ctl-v1 is not allowed".to_string()),
                },
            )));
        }
        if let Some(submission) = machine_control_submission(&envelope.command) {
            return Ok(Some(RuntimeControlEvent::Submission(
                submission,
                Some(CtlCorrelation {
                    id: envelope.id,
                    command: envelope.command,
                }),
            )));
        }
        let detail = invalid_ctl_command_detail(&envelope.command);
        return Ok(Some(RuntimeControlEvent::ImmediateControlFailure(
            UiEvent::ControlResult {
                id: envelope.id,
                command: envelope.command,
                ok: false,
                detail: Some(detail),
            },
        )));
    }

    let parsed = machine_control_submission(command);
    if command.starts_with("project-cwd-v1") && parsed.is_none() {
        anyhow::bail!("invalid project-cwd-v1 selector");
    }
    Ok(parsed.map(|submission| RuntimeControlEvent::Submission(submission, None)))
}

fn recoverable_ctl_envelope_failure(json: &str, err: &serde_json::Error) -> Option<UiEvent> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let id = value
        .get("id")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())?
        .to_string();
    let command = value
        .get("command")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    Some(UiEvent::ControlResult {
        id,
        command,
        ok: false,
        detail: Some(format!("malformed ctl-v1 envelope: {err}")),
    })
}

fn invalid_ctl_command_detail(command: &str) -> String {
    let trimmed = command.trim();
    if trimmed.starts_with("project-cwd-v1") {
        "invalid project-cwd-v1 selector".to_string()
    } else if trimmed.contains("unsafe-host-account") || trimmed.contains("host_account_trusted") {
        "unsafe-host-account is not permitted via machine/ctl".to_string()
    } else {
        format!("unknown or invalid machine/ctl command: {trimmed}")
    }
}

pub(super) fn machine_control_submission(command: &str) -> Option<Submission> {
    if let Some(json) = command.strip_prefix("owner-work-v1 ") {
        if command.len() > MAX_MACHINE_CTL_BYTES {
            return None;
        }
        let control: alan_agent_protocol::OwnerWorkControl = serde_json::from_str(json).ok()?;
        return control.into_submission().ok();
    }
    if let Some(model) = command.strip_prefix("select-model ") {
        let (id, model) = model.split_once(' ')?;
        return Some(Submission {
            input_source: None,
            id: id.into(),
            intent: alan_agent_protocol::InputIntent::Agent,
            op: Op::SelectModel {
                model: model.into(),
            },
        });
    }
    let command = command.trim();
    if let Some(json) = command.strip_prefix("project-cwd-v1 ") {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Selector {
            id: uuid::Uuid,
            path: String,
        }
        let selector: Selector = serde_json::from_str(json).ok()?;
        if command.len() > 8192 || selector.path.len() > 4096 {
            return None;
        }
        // A valid envelope retains its identity through semantic rejection.
        // The directory-control owner validates namespace paths and authority.
        return Some(Submission {
            input_source: None,
            id: selector.id.to_string(),
            intent: alan_agent_protocol::InputIntent::Agent,
            op: Op::SelectProjectDirectory {
                path: selector.path,
            },
        });
    }
    if let Some(id) = command.strip_prefix("queue-v1 interrupt ") {
        return uuid::Uuid::parse_str(id).ok().map(|_| {
            Submission::new(Op::InterruptSubmission {
                submission_id: id.to_owned(),
            })
        });
    }
    if let Some(args) = command.strip_prefix("rollback-if-current ") {
        let (checkpoint, turns) = args.split_once(' ')?;
        let hash = checkpoint.strip_prefix("sha256:")?;
        if hash.len() != 64 || !hash.bytes().all(|ch| ch.is_ascii_hexdigit()) {
            return None;
        }
        return Some(Submission::new(Op::RollbackIfCurrent {
            turns: turns.parse::<u32>().ok().filter(|n| *n > 0)?,
            checkpoint: checkpoint.to_owned(),
        }));
    }
    if let Some(turns_raw) = command.strip_prefix("rollback") {
        let trimmed = turns_raw.trim();
        if trimmed.is_empty() {
            return Some(Submission::new(Op::Rollback { turns: 1 }));
        }
        return trimmed
            .parse::<u32>()
            .ok()
            .filter(|turns| *turns >= 1)
            .map(|turns| Submission::new(Op::Rollback { turns }));
    }
    match command {
        "queue-v1 pause" => Some(Submission::new(Op::PauseQueue)),
        "queue-v1 continue" => Some(Submission::new(Op::ContinueQueue)),
        "queue-v1 discard" => Some(Submission::new(Op::DiscardQueue)),
        "compact" => Some(Submission::new(Op::CompactWithOptions { focus: None })),
        "reset-session" => Some(Submission::new(Op::ResetSession)),
        "reset-taint" => Some(Submission::new(Op::ResetContextTaint)),
        "trust-posture governed" => Some(Submission::new(Op::set_trust_posture(
            ConfinedTrustPosture::Governed,
        ))),
        "trust-posture confined-smart" => Some(Submission::new(Op::set_trust_posture(
            ConfinedTrustPosture::ConfinedSmart,
        ))),
        "trust-posture confined-trusted" => Some(Submission::new(Op::set_trust_posture(
            ConfinedTrustPosture::ConfinedTrusted,
        ))),
        // Turn interrupt is agent-runtime control (stop the current turn,
        // keep the agent alive), not kernel process lifecycle:
        // `/proc/<pid>/ctl` interrupt terminates the process, which is the
        // wrong semantics for a renderer host's Esc. File clients interrupt
        // through machine/ctl.
        "interrupt" => Some(Submission::new(Op::Interrupt)),
        _ => None,
    }
}
