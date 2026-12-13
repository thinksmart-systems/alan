//! Resolve a single execution target before applying the common policy.
use super::*;
use crate::runtime::{mcp::inbox::Pending, tool_resolution::ResolvedToolCall};
use alan_agent_protocol::ToolCapability;
use std::path::Path;

pub(super) enum Target {
    File(Pending),
    Mounted(ResolvedToolCall),
}

impl Target {
    pub(super) fn policy_inputs(&self) -> (ToolCapability, Option<&Path>) {
        match self {
            Self::File(p) => (p.effect.capability(), None),
            Self::Mounted(tool) => (tool.capability, tool.current_cwd.as_deref()),
        }
    }
    pub(super) fn pause(self, state: &RuntimeLoopState, id: &str) -> Result<()> {
        if let Self::File(p) = self {
            state.environment.mcp_inbox.pause(id, p)?;
        }
        Ok(())
    }
}

pub(super) async fn resolve<E, F>(
    state: &mut RuntimeLoopState,
    tool_call: &NormalizedToolCall,
    emit: &mut E,
) -> Result<Option<Target>>
where
    E: FnMut(Event) -> F,
    F: std::future::Future<Output = ()>,
{
    if mcp_file::is_call(tool_call) {
        let p = state.environment.mcp_inbox.take(
            &tool_call.id,
            &tool_call.name,
            &tool_call.arguments,
        )?;
        p.effect.validate().await?;
        return Ok(Some(Target::File(p)));
    }
    let request = ToolResolutionRequest {
        tool_call,
        tool_arguments: &tool_call.arguments,
    };
    Ok(
        match resolve_tool_call(tool_resolution_runtime(state), request, emit).await? {
            ToolResolutionOutcome::Resolved(tool) => Some(Target::Mounted(tool)),
            ToolResolutionOutcome::Unavailable => None,
        },
    )
}
