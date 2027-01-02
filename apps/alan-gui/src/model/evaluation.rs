//! Project a completed command check. The receipt owns identity. The
//! structured output is data only, never an instruction to run a program.
use super::ActionReceipt;
use crate::method::program::{LIMIT, Program};
use serde_json::Value;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Evaluation {
    pub action: String,
    pub submission: String,
    call: String,
    pub source: String,
    pub observation: Option<(Value, Value)>,
}

impl ActionReceipt {
    pub(crate) fn accepts_program(&self) -> bool {
        self.status == "completed" && matches!(self.name.as_str(), "codemode" | "check_command")
    }

    pub(crate) fn checked_output(&self, result: &str, bytes: &[u8]) -> Option<Arc<Evaluation>> {
        if !self.accepts_program() || bytes.len() > 2 * LIMIT {
            return None;
        }
        let receipt: Value = serde_json::from_str(result).ok()?;
        let body: Value = serde_json::from_slice(bytes).ok()?;
        if receipt["exit_code"] != 0 || body.get("error_code").is_some() {
            return None;
        }
        let (proposal, revision) = if self.name == "codemode" {
            let checked = &body["command"];
            if body.get("value").is_none()
                || body["success"] != true
                || body["truncated"] != false
                || body["value"] != checked["verification"]["result"]
                || checked["example"]["want"] != body["value"]
                || checked["example"]["run"] != checked["proposal"]["run"]
                || checked["proposal"]["examples"].as_array()?.as_slice()
                    != std::slice::from_ref(&checked["example"])
            {
                return None;
            }
            (&checked["proposal"], &checked["verification"]["revision"])
        } else {
            if body.get("success").is_some_and(|v| v != true)
                || body["truncated"] == true
                || body.get("result").is_none()
            {
                return None;
            }
            (&body["proposal"], &body["revision"])
        };
        let program: Program = serde_json::from_value(proposal.clone()).ok()?;
        if program.revision().ok()? != revision.as_str()? {
            return None;
        }
        Some(Arc::new(Evaluation {
            action: self.id.clone(),
            submission: receipt["submission_id"].as_str()?.to_owned(),
            call: receipt["call_id"].as_str()?.to_owned(),
            observation: if self.name == "codemode" {
                Some((
                    body["command"]["example"].get("input")?.clone(),
                    body["value"].clone(),
                ))
            } else {
                body.get("input")
                    .map(|input| (input.clone(), body["result"].clone()))
            },
            source: serde_json::to_string(&program).ok()?,
        }))
        .filter(|item| !item.submission.is_empty() && !item.call.is_empty())
    }
}
