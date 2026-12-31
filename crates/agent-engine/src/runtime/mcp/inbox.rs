//! A single Process owns the queue and the opaque rights behind queued
//! submissions. Neither a copied input record nor an old approval can
//! reconstruct a right to dispatch after a restart.
use alan_agent_protocol::{ContentPart, InputIntent, InputMode, Op, Submission, ToolCapability};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

const PREFIX: &str = "mcpfs-";

pub(crate) fn is_call(call: &crate::agent_machine::NormalizedToolCall) -> bool {
    call.id.starts_with(PREFIX) && call.name.starts_with("mcp_")
}

pub(crate) fn is_submission(input: &Submission) -> bool {
    let Op::Input { parts, mode } = &input.op else {
        return false;
    };
    let [ContentPart::Structured { data }] = parts.as_slice() else {
        return false;
    };
    input.intent == InputIntent::ForceAgent
        && *mode == InputMode::FollowUp
        && data.get("mcp2fs_v1").and_then(Value::as_str) == Some(input.id.as_str())
        && data.as_object().is_some_and(|o| o.len() == 1)
}

/// Implemented by the Host for one effect. Dropping an unsent effect
/// releases the request. Dispatch consumes the only right to send it.
#[async_trait::async_trait]
pub trait McpEffect: Send + Sync {
    fn server(&self) -> &str;
    fn tool(&self) -> &str;
    fn arguments(&self) -> &Value;
    fn capability(&self) -> ToolCapability;
    /// Resolve the current grant and exact schema before evaluating policy.
    async fn validate(&self) -> Result<()>;
    /// Recheck grant and schema immediately before sending. The Host keeps
    /// the bounded result private. Only a success indication enters the Tape.
    async fn dispatch(self: Box<Self>) -> Result<bool>;
}

pub(crate) struct Pending {
    pub effect: Box<dyn McpEffect>,
    pub name: String,
    created: Instant,
    started: bool,
}

impl Pending {
    fn valid(&self) -> bool {
        self.created.elapsed() < Duration::from_secs(900)
    }
}

/// Bounded, Process-local admission for file-backed MCP operations.
#[derive(Default, Clone)]
pub struct McpInbox(Arc<Mutex<HashMap<String, Pending>>>);

impl McpInbox {
    /// Publish a queue token and enqueue its submission as one admission.
    pub fn submit(&self, tx: &mpsc::Sender<Submission>, effect: Box<dyn McpEffect>) -> Result<()> {
        let name = super::canonical_mcp_tool_name(effect.server(), effect.tool())?;
        ensure!(effect.arguments().is_object(), "invalid MCP input");
        let permit = tx
            .try_reserve()
            .map_err(|_| anyhow::anyhow!("MCP queue unavailable"))?;
        let id = format!("{PREFIX}{}", uuid::Uuid::new_v4().simple());
        let mut q = self.0.lock().unwrap_or_else(|p| p.into_inner());
        q.retain(|_, v| v.valid());
        ensure!(q.len() < 16 && !q.contains_key(&id), "MCP queue full");
        q.insert(
            id.clone(),
            Pending {
                effect,
                name,
                created: Instant::now(),
                started: false,
            },
        );
        permit.send(Submission {
            input_source: None,
            id: id.clone(),
            intent: InputIntent::ForceAgent,
            op: Op::Input {
                parts: vec![ContentPart::structured(json!({"mcp2fs_v1":id}))],
                mode: InputMode::FollowUp,
            },
        });
        Ok(())
    }

    /// Stage a Host-prepared MCP effect directly for an in-process governed tool batch
    /// (such as `codemode` `dispatch_proposals: true`) without emitting a separate `Submission`.
    ///
    /// The returned [`crate::agent_machine::NormalizedToolCall`] uses the canonical
    /// `mcpfs-<uuid>` call ID and `mcp_<server>_<tool>` policy name with `started: true`,
    /// routing through the exact same `authorize_tool_call` -> HITE Yield ->
    /// `mcp_file::dispatch` path as `/mnt/mcp/<server>/call`.
    pub(crate) fn stage_for_batch(
        &self,
        effect: Box<dyn McpEffect>,
    ) -> Result<crate::agent_machine::NormalizedToolCall> {
        let name = super::canonical_mcp_tool_name(effect.server(), effect.tool())?;
        ensure!(effect.arguments().is_object(), "invalid MCP input");
        let arguments = effect.arguments().clone();
        let id = format!("{PREFIX}{}", uuid::Uuid::new_v4().simple());
        let mut q = self.0.lock().unwrap_or_else(|p| p.into_inner());
        q.retain(|_, v| v.valid());
        ensure!(q.len() < 16 && !q.contains_key(&id), "MCP queue full");
        q.insert(
            id.clone(),
            Pending {
                effect,
                name: name.clone(),
                created: Instant::now(),
                started: true,
            },
        );
        Ok(crate::agent_machine::NormalizedToolCall {
            id,
            name,
            arguments,
        })
    }

    pub(crate) fn contains(&self, id: &str) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .is_some_and(|p| !p.started && p.valid())
    }

    pub(crate) fn start(&self, id: &str) -> Result<(String, Value)> {
        let mut q = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let p = q
            .get_mut(id)
            .filter(|p| !p.started && p.valid())
            .context("missing MCP request")?;
        p.started = true;
        Ok((p.name.clone(), p.effect.arguments().clone()))
    }

    pub(crate) fn take(&self, id: &str, name: &str, args: &Value) -> Result<Pending> {
        let mut q = self.0.lock().unwrap_or_else(|p| p.into_inner());
        ensure!(
            q.get(id).is_some_and(|p| p.started
                && p.valid()
                && p.name == name
                && p.effect.arguments() == args),
            "stale or mismatched MCP request"
        );
        q.remove(id).context("stale or mismatched MCP request")
    }

    pub(crate) fn pause(&self, id: &str, p: Pending) -> Result<()> {
        let mut q = self.0.lock().unwrap_or_else(|p| p.into_inner());
        ensure!(
            p.valid() && q.len() < 16 && !q.contains_key(id),
            "cannot retain MCP request"
        );
        q.insert(id.to_owned(), p);
        Ok(())
    }

    pub(crate) fn discard(&self, id: &str) {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
    }
}
