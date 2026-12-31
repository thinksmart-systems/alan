use crate::{
    agent_machine::AgentMachine,
    runtime::{
        async_workstreams::AsyncWorkstreamRegistry,
        transition::{NamespaceAgentFiles, NamespaceHostMountRequests, NamespaceToolExecution},
    },
};

/// Explicit inputs for one policy-approved Tool Process execution transition.
pub(crate) struct ToolExecutionRuntime<'a> {
    pub(super) machine: &'a mut AgentMachine,
    pub(super) agent_files: NamespaceAgentFiles,
    pub(super) host_mount_requests: NamespaceHostMountRequests,
    pub(super) tool_execution: NamespaceToolExecution,
    pub(super) process_path: String,
    pub(super) async_workstreams: Option<AsyncWorkstreamRegistry>,
    pub(super) codemode_proposals_out: Option<&'a mut Vec<serde_json::Value>>,
}

impl<'a> ToolExecutionRuntime<'a> {
    pub(crate) fn new(
        machine: &'a mut AgentMachine,
        agent_files: NamespaceAgentFiles,
        host_mount_requests: NamespaceHostMountRequests,
        tool_execution: NamespaceToolExecution,
        process_path: String,
    ) -> Self {
        Self {
            machine,
            agent_files,
            host_mount_requests,
            tool_execution,
            process_path,
            async_workstreams: None,
            codemode_proposals_out: None,
        }
    }

    pub(crate) fn with_async_workstreams(
        mut self,
        async_workstreams: AsyncWorkstreamRegistry,
    ) -> Self {
        self.async_workstreams = Some(async_workstreams);
        self
    }

    pub(crate) fn with_codemode_proposals_out(
        mut self,
        out: &'a mut Vec<serde_json::Value>,
    ) -> Self {
        self.codemode_proposals_out = Some(out);
        self
    }
}
