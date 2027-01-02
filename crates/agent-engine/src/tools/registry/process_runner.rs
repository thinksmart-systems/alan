//! Process-hosted Tool execution owner: materializes Tool packages and runs
//! Tool executables inside one Process namespace.
//!
//! Extracted from `registry.rs` to keep the registry owner small; it remains a
//! sibling of `registry` and accesses registry state through the parent module.

use super::{Tool, ToolRegistry};
use crate::config::Config;
use crate::tools::{ToolContext, ToolExecutionBinding, ToolExecutionObservations};
use anyhow::{Context, Result};
use jsonschema::Draft;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Process-server host for Tool executables reached through `/proc/clone`.
#[derive(Clone)]
pub struct ToolProcessRunner {
    inner: Arc<ToolProcessRunnerInner>,
}

type ProcessToolsMap = HashMap<u64, HashMap<String, Arc<dyn Tool>>>;

struct ToolProcessRunnerInner {
    tools: HashMap<String, Arc<dyn Tool>>,
    config: Arc<Config>,
    default_binding: Arc<Mutex<Option<ToolExecutionBinding>>>,
    process_bindings: Mutex<HashMap<u64, ToolExecutionBinding>>,
    process_authorities: Mutex<HashMap<u64, Arc<dyn crate::tools::ToolExecutionAuthority>>>,
    process_trust_postures: Mutex<HashMap<u64, crate::policy::TrustPosture>>,
    process_tools: Mutex<ProcessToolsMap>,
    process_decision_ports: Mutex<HashMap<u64, Arc<dyn crate::tools::CodemodeDecisionPort>>>,
    process_mcp_read_only_ports:
        Mutex<HashMap<u64, Arc<dyn crate::tools::CodemodeMcpReadOnlyPort>>>,
    process_tool_policies: Mutex<HashMap<u64, crate::tools::ProcessToolPolicyState>>,
    read_only_receipts: Mutex<BTreeMap<u64, (u64, String, String)>>,
    observed_reads: Mutex<BTreeMap<u64, (u64, Vec<String>)>>,
    observed_mcp_calls: Mutex<BTreeMap<u64, (u64, Vec<String>)>>,
    codemode_proposals: Mutex<BTreeMap<u64, (u64, Vec<Value>)>>,
    active_observations: Mutex<HashMap<u64, Arc<Mutex<ToolExecutionObservations>>>>,
    progress_sinks:
        Mutex<HashMap<u64, crate::tools::sandbox::command_process::OutputProgressCallback>>,
}

struct ObservedReadsFlushGuard {
    inner: Arc<ToolProcessRunnerInner>,
    pid: u64,
    authority_pid: u64,
    observations: Arc<Mutex<ToolExecutionObservations>>,
}

impl Drop for ObservedReadsFlushGuard {
    fn drop(&mut self) {
        let (paths, mcp_calls, proposals) = {
            let guard = self
                .observations
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (
                guard.read_paths().to_vec(),
                guard.mcp_calls().to_vec(),
                guard.codemode_proposals().to_vec(),
            )
        };
        if !paths.is_empty() {
            let mut observed = self
                .inner
                .observed_reads
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            observed.insert(self.pid, (self.authority_pid, paths));
            while observed.len() > 256 {
                observed.pop_first();
            }
        }
        if !mcp_calls.is_empty() {
            let mut observed = self
                .inner
                .observed_mcp_calls
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            observed.insert(self.pid, (self.authority_pid, mcp_calls));
            while observed.len() > 256 {
                observed.pop_first();
            }
        }
        if !proposals.is_empty() {
            let mut recorded = self
                .inner
                .codemode_proposals
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            recorded.insert(self.pid, (self.authority_pid, proposals));
            while recorded.len() > 256 {
                recorded.pop_first();
            }
        }
        self.inner
            .active_observations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.pid);
    }
}

/// Kernel-neutral inputs for one Tool executable invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolProcessInvocation {
    pub pid: u64,
    pub parent: Option<u64>,
    pub executable: String,
    pub args: Vec<String>,
}

/// Kernel-neutral terminal result produced by one Tool executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolProcessOutcome {
    pub isolation: Option<Vec<u8>>,
    pub output: Vec<u8>,
    pub exit_code: i32,
}

impl ToolProcessOutcome {
    pub fn exited(exit_code: i32, output: impl Into<Vec<u8>>) -> Self {
        Self {
            output: output.into(),
            isolation: None,
            exit_code,
        }
    }
}

impl ToolProcessRunner {
    pub(crate) fn from_registry(registry: &ToolRegistry) -> Self {
        Self {
            inner: Arc::new(ToolProcessRunnerInner {
                tools: registry.tools.clone(),
                config: Arc::clone(&registry.config),
                default_binding: Arc::clone(&registry.default_binding),
                process_bindings: Mutex::new(HashMap::new()),
                process_authorities: Mutex::new(HashMap::new()),
                process_trust_postures: Mutex::new(HashMap::new()),
                process_tools: Mutex::new(HashMap::new()),
                process_decision_ports: Mutex::new(HashMap::new()),
                process_mcp_read_only_ports: Mutex::new(HashMap::new()),
                process_tool_policies: Mutex::new(HashMap::new()),
                read_only_receipts: Mutex::new(BTreeMap::new()),
                observed_reads: Mutex::new(BTreeMap::new()),
                observed_mcp_calls: Mutex::new(BTreeMap::new()),
                codemode_proposals: Mutex::new(BTreeMap::new()),
                active_observations: Mutex::new(HashMap::new()),
                progress_sinks: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// Register an incremental command output sink for the active Tool Process owner.
    pub(crate) fn set_progress_sink(
        &self,
        pid: u64,
        sink: crate::tools::sandbox::command_process::OutputProgressCallback,
    ) {
        self.inner
            .progress_sinks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(pid, sink);
    }

    /// Remove any incremental command output sink registered for `pid`.
    pub(crate) fn clear_progress_sink(&self, pid: u64) {
        self.inner
            .progress_sinks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&pid);
    }

    /// Bind host-resolved Tool execution authority to one assembled Process.
    pub fn register_process_binding(&self, pid: u64, binding: ToolExecutionBinding) {
        self.inner
            .process_bindings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(pid, binding);
    }

    pub(crate) fn change_process_directory(&self, pid: u64, path: &Path) -> Result<PathBuf> {
        let mut binding = self
            .inner
            .process_bindings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&pid)
            .cloned()
            .context("Process has no Tool execution binding")?;
        let authority = self
            .inner
            .process_authorities
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&pid)
            .cloned()
            .context("Process has no live Host Mount authority")?;
        // An explicit absolute cd may select a replacement grant after revocation.
        if path.is_absolute() {
            binding.namespace_cwd = path.to_path_buf();
            binding.cwd_grant_id = None;
        }
        let previous_namespace_cwd = binding.namespace_cwd.clone();
        let had_host_adapter = binding.has_adapter();
        binding = authority.reconcile(pid, binding)?;
        anyhow::ensure!(
            !had_host_adapter
                || binding.namespace_cwd == previous_namespace_cwd
                || path.is_absolute(),
            "Process cwd is no longer authorized; choose an explicit directory"
        );
        let adapter = binding
            .adapter()
            .context("Process has no active Host Mount execution adapter")?;
        let namespace_cwd = adapter.resolve_directory(&binding.namespace_cwd, path)?;
        binding.namespace_cwd = namespace_cwd.clone();
        binding = authority.reconcile(pid, binding)?;
        anyhow::ensure!(
            binding.namespace_cwd == namespace_cwd,
            "Host Mount authority changed the selected cwd during validation"
        );
        self.register_process_binding(pid, binding);
        Ok(namespace_cwd)
    }

    pub(crate) fn process_binding(&self, pid: u64) -> Option<ToolExecutionBinding> {
        self.inner
            .process_bindings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&pid)
            .cloned()
    }

    pub(crate) fn read_only_presentation_scope(
        &self,
        pid: u64,
        name: &str,
        arguments: &Value,
    ) -> Option<String> {
        let tool = self.inner.tools.get(name)?;
        if !tool.presentation_is_read_only()
            || tool.capability(arguments) != alan_agent_protocol::ToolCapability::Read
        {
            return None;
        }
        self.process_presentation_scope(pid)
    }

    fn process_presentation_scope(&self, pid: u64) -> Option<String> {
        let binding = self.process_binding(pid)?;
        if !binding.has_adapter() {
            return None;
        }
        let authority = self
            .inner
            .process_authorities
            .lock()
            .ok()?
            .get(&pid)?
            .clone();
        let scope = authority.presentation_scope(pid)?;
        let cwd = binding.namespace_cwd.to_str()?;
        if scope.is_empty() || scope.len() > 4096 || cwd.len() > 4096 {
            return None;
        }
        let bytes = serde_json::to_vec(&(cwd, scope)).ok()?;
        Some(hex::encode(Sha256::digest(bytes)))
    }

    pub(crate) fn take_read_only_receipt(
        &self,
        pid: u64,
        parent: u64,
        name: &str,
    ) -> Option<String> {
        let (owner, tool, scope) = self.inner.read_only_receipts.lock().ok()?.remove(&pid)?;
        (owner == parent && tool == name).then_some(scope)
    }

    pub(crate) fn take_observed_reads(&self, pid: u64) -> Vec<String> {
        let mut paths = Vec::new();
        // Check active observations BEFORE removing flushed reads so a concurrent
        // Drop guard that flushes then removes from `active_observations` can never
        // be missed between the two lookups.
        let active = self
            .inner
            .active_observations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&pid)
            .cloned();
        if let Some(observations) = active {
            let live = observations
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .read_paths()
                .to_vec();
            paths.extend(live);
        }
        if let Some((_, flushed)) = self
            .inner
            .observed_reads
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&pid)
        {
            for path in flushed {
                if !paths.contains(&path) {
                    paths.push(path);
                }
            }
        }
        paths
    }

    pub(crate) fn take_observed_mcp_calls(&self, pid: u64) -> Vec<String> {
        let mut calls = Vec::new();
        let active = self
            .inner
            .active_observations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&pid)
            .cloned();
        if let Some(observations) = active {
            let live = observations
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .mcp_calls()
                .to_vec();
            calls.extend(live);
        }
        if let Some((_, flushed)) = self
            .inner
            .observed_mcp_calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&pid)
        {
            for call in flushed {
                if !calls.contains(&call) {
                    calls.push(call);
                }
            }
        }
        calls
    }

    pub(crate) fn take_codemode_proposals(&self, pid: u64) -> Vec<Value> {
        // Check active observations BEFORE removing flushed proposals so a concurrent
        // Drop guard that flushes then removes from `active_observations` cannot be missed.
        let active = self
            .inner
            .active_observations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&pid)
            .cloned();
        let live = active.map(|observations| {
            observations
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .codemode_proposals()
                .to_vec()
        });
        let flushed = self
            .inner
            .codemode_proposals
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&pid)
            .map(|(_, proposals)| proposals);
        match (flushed, live) {
            (Some(proposals), _) if !proposals.is_empty() => proposals,
            (_, Some(proposals)) => proposals,
            _ => Vec::new(),
        }
    }

    /// Install a late-bound authority resolver for one Agent Process.
    pub fn register_process_authority(
        &self,
        pid: u64,
        authority: Arc<dyn crate::tools::ToolExecutionAuthority>,
    ) {
        self.inner
            .process_authorities
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(pid, authority);
    }

    /// Record the explicit invocation trust posture governing one Agent Process.
    pub fn register_process_trust_posture(
        &self,
        pid: u64,
        trust_posture: crate::policy::TrustPosture,
    ) {
        self.inner
            .process_trust_postures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(pid, trust_posture);
    }

    /// Return the explicit invocation trust posture registered for one Agent Process, if any.
    pub fn process_trust_posture(&self, pid: u64) -> Option<crate::policy::TrustPosture> {
        self.inner
            .process_trust_postures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&pid)
            .copied()
    }

    /// Bind the Process-scoped System 1 decision port for `codemode` (`alan.llm.decide`).
    pub fn register_process_codemode_decision_port(
        &self,
        pid: u64,
        port: Arc<dyn crate::tools::CodemodeDecisionPort>,
    ) {
        self.inner
            .process_decision_ports
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(pid, port);
    }

    /// Bind the Process-scoped strictly read-only MCP port for `codemode` (`alan.mcp.callReadOnly`).
    pub fn register_process_codemode_mcp_read_only_port(
        &self,
        pid: u64,
        port: Arc<dyn crate::tools::CodemodeMcpReadOnlyPort>,
    ) {
        self.inner
            .process_mcp_read_only_ports
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(pid, port);
    }

    pub(crate) fn register_process_tool_policy(
        &self,
        pid: u64,
        policy: crate::tools::ProcessToolPolicyState,
    ) {
        self.inner
            .process_tool_policies
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(pid, policy);
    }

    pub(crate) fn update_process_context_taint(
        &self,
        pid: u64,
        context_taint: crate::agent_machine::ContextTaintState,
    ) {
        if let Some(policy) = self
            .inner
            .process_tool_policies
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get_mut(&pid)
        {
            policy.context_taint = context_taint;
        }
    }

    /// Return a live policy gate for evaluating whether a `ToolCapability::Read` MCP call
    /// is authorized without human Yield under `pid`'s active policy and trust posture.
    pub fn codemode_mcp_policy_gate(
        &self,
        pid: u64,
    ) -> Arc<dyn crate::tools::CodemodeMcpPolicyGate> {
        Arc::new(ProcessCodemodeMcpPolicyGate {
            inner: Arc::clone(&self.inner),
            pid,
        })
    }

    /// Remove all Tool execution state when its owning Process exits.
    pub fn unregister_process(&self, pid: u64) {
        let inner = &self.inner;
        inner
            .process_bindings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&pid);
        inner
            .process_authorities
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&pid);
        inner
            .process_trust_postures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&pid);
        inner
            .process_tools
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&pid);
        inner
            .process_decision_ports
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&pid);
        inner
            .process_mcp_read_only_ports
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&pid);
        inner
            .process_tool_policies
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&pid);
    }

    /// Register Process-scoped packaged or projected MCP Tools for `pid`.
    /// Built-in core Tools cannot be shadowed by Process-scoped packages.
    pub fn register_process_tools(&self, pid: u64, tools: Vec<Arc<dyn Tool>>) -> Result<()> {
        let mut per_process = HashMap::new();
        for tool in tools {
            anyhow::ensure!(
                !self.inner.tools.contains_key(tool.name()),
                "packaged Tool `{}` cannot shadow a built-in Alan Tool",
                tool.name()
            );
            anyhow::ensure!(
                per_process.insert(tool.name().to_string(), tool).is_none(),
                "duplicate packaged Tool name projected for Process {pid}"
            );
        }
        self.inner
            .process_tools
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(pid, per_process);
        Ok(())
    }

    pub(crate) fn capability_for_tool(
        &self,
        name: &str,
        arguments: &Value,
    ) -> Option<alan_agent_protocol::ToolCapability> {
        self.inner
            .tools
            .get(name)
            .map(|tool| tool.capability(arguments))
    }

    pub(crate) fn authority_revision(&self, pid: u64) -> Option<u64> {
        let authority = self
            .inner
            .process_authorities
            .lock()
            .ok()?
            .get(&pid)?
            .clone();
        authority.authority_revision(pid)
    }

    pub(crate) fn git_push_delegations(
        &self,
        pid: u64,
    ) -> Vec<crate::policy::GitPushDelegationScope> {
        let Some(authority) = self
            .inner
            .process_authorities
            .lock()
            .ok()
            .and_then(|authorities| authorities.get(&pid).cloned())
        else {
            return Vec::new();
        };
        authority.git_push_delegations(pid)
    }

    /// Reconcile a copy for each public root. Do not change the Process cwd,
    /// reuse a cached adapter or delegate an ancestor of the bound project.
    pub(crate) fn read_only_project_mount(
        &self,
        pid: u64,
        project: &Path,
        expected: Option<&str>,
    ) -> Result<Option<alan_agent_protocol::SpawnHostMount>> {
        let authority = self
            .inner
            .process_authorities
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&pid)
            .cloned();
        let Some(authority) = authority else {
            anyhow::ensure!(expected.is_none(), "Project grant is unavailable");
            return Ok(None);
        };
        let roots = authority.project_knowledge_roots(pid);
        if roots.is_empty() && expected.is_none() {
            return Ok(None);
        }
        let binding = self
            .process_binding(pid)
            .context("Project binding is unavailable")?;
        let mut selected = None;
        for target in roots {
            let mut probe = binding.clone();
            probe.namespace_cwd = target.clone();
            probe.cwd_grant_id = None;
            let scoped = authority
                .reconcile(pid, probe)
                .map_err(|_| anyhow::anyhow!("Cannot verify project grant"))?;
            let Some(grant) = scoped.cwd_grant_id.as_ref() else {
                continue;
            };
            if expected.is_some_and(|id| id != grant)
                || scoped.namespace_cwd != target
                || !scoped.adapter().is_some_and(|adapter| {
                    adapter
                        .resolve_path(&target, &target)
                        .is_ok_and(|path| path == project)
                })
            {
                continue;
            }
            anyhow::ensure!(selected.is_none(), "Ambiguous project grant");
            selected = Some(alan_agent_protocol::SpawnHostMount {
                grant: grant.clone(),
                target,
                access: alan_agent_protocol::SpawnMountAccess::ReadOnly,
            });
        }
        anyhow::ensure!(selected.is_some(), "No active grant for this project");
        Ok(selected)
    }

    pub(crate) fn project_knowledge_roots(&self, pid: u64) -> Vec<PathBuf> {
        let Some(authority) = self
            .inner
            .process_authorities
            .lock()
            .ok()
            .and_then(|authorities| authorities.get(&pid).cloned())
        else {
            return Vec::new();
        };
        authority.project_knowledge_roots(pid)
    }
}

impl ToolProcessRunner {
    /// Execute one Tool image after the Alan OS adapter has validated its namespace binding.
    pub async fn run(&self, invocation: ToolProcessInvocation) -> ToolProcessOutcome {
        self.run_with_namespace(invocation, None).await
    }

    /// Execute with the actual Process namespace supplied by its owning OS service.
    pub async fn run_in_namespace(
        &self,
        invocation: ToolProcessInvocation,
        namespace: alan_ap::InProcessTransport,
    ) -> ToolProcessOutcome {
        self.run_with_namespace(invocation, Some(namespace)).await
    }

    async fn run_with_namespace(
        &self,
        invocation: ToolProcessInvocation,
        namespace: Option<alan_ap::InProcessTransport>,
    ) -> ToolProcessOutcome {
        let name = invocation
            .executable
            .rsplit('/')
            .next()
            .unwrap_or(invocation.executable.as_str());
        let authority_pid = invocation.parent.unwrap_or(invocation.pid);
        let packaged_tool = self
            .inner
            .process_tools
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&authority_pid)
            .and_then(|map| map.get(name))
            .cloned();
        let Some(tool) = self.inner.tools.get(name).cloned().or(packaged_tool) else {
            return ToolProcessOutcome::exited(127, b"Tool executable has no host\n");
        };
        let arguments = invocation
            .args
            .first()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .unwrap_or(Value::Null);
        let schema = tool.parameters_schema();
        let validator = match jsonschema::options()
            .with_draft(Draft::Draft7)
            .build(&schema)
        {
            Ok(validator) => validator,
            Err(error) => {
                return process_json_outcome(
                    1,
                    serde_json::json!({"success": false, "error": format!("invalid Tool schema: {error}")}),
                );
            }
        };
        let errors = validator
            .iter_errors(&arguments)
            .map(|error| error.to_string())
            .collect::<Vec<_>>();
        if !errors.is_empty() {
            return process_json_outcome(
                1,
                serde_json::json!({"success": false, "error": errors.join("; ")}),
            );
        }
        let process_binding = self
            .inner
            .process_bindings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&authority_pid)
            .cloned();
        let binding = process_binding.or_else(|| {
            self.inner
                .default_binding
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        });
        let Some(mut binding) = binding else {
            return process_json_outcome(
                1,
                serde_json::json!({"success": false, "error": "Tool Process has no explicit execution binding"}),
            );
        };
        let authority = self
            .inner
            .process_authorities
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&authority_pid)
            .cloned();
        if let Some(authority) = authority {
            binding = match authority.reconcile(authority_pid, binding) {
                Ok(binding) => binding,
                Err(error) => {
                    return process_json_outcome(
                        1,
                        serde_json::json!({
                            "success": false,
                            "error": format!("Tool Process authority is unavailable: {error}"),
                        }),
                    );
                }
            };
            self.register_process_binding(authority_pid, binding.clone());
        }
        let trust_posture = self
            .inner
            .process_trust_postures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&authority_pid)
            .copied()
            .unwrap_or_default();
        let observations = Arc::new(Mutex::new(ToolExecutionObservations::default()));
        let mut context = ToolContext::from_binding(binding, Arc::clone(&self.inner.config))
            .with_trust_posture(trust_posture)
            .with_observations(Arc::clone(&observations));
        if let Some(namespace) = namespace {
            context = context.with_namespace(authority_pid, namespace);
        }
        if let Some(port) = self
            .inner
            .process_decision_ports
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&authority_pid)
            .cloned()
        {
            context = context.with_codemode_decision_port(port);
        }
        if let Some(port) = self
            .inner
            .process_mcp_read_only_ports
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&authority_pid)
            .cloned()
        {
            context = context.with_codemode_mcp_read_only_port(port);
        }
        if name == "bash"
            && let Some(sink) = self
                .inner
                .progress_sinks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .get(&authority_pid)
                .cloned()
        {
            context = context.with_progress(sink);
        }
        let timeout_secs =
            if self.inner.config.tool_timeout_secs != crate::config::DEFAULT_TOOL_TIMEOUT_SECS {
                self.inner.config.tool_timeout_secs
            } else {
                tool.timeout_secs()
            };
        let read_only_before = self.read_only_presentation_scope(authority_pid, name, &arguments);
        self.inner
            .active_observations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(invocation.pid, Arc::clone(&observations));
        let observed_reads_guard = ObservedReadsFlushGuard {
            inner: Arc::clone(&self.inner),
            pid: invocation.pid,
            authority_pid,
            observations,
        };
        let execution = tool.execute(arguments, &context);
        let result = if timeout_secs == 0 {
            execution.await
        } else {
            match tokio::time::timeout(
                std::time::Duration::from_secs(timeout_secs as u64),
                execution,
            )
            .await
            {
                Ok(result) => result,
                Err(_) => Err(anyhow::anyhow!(
                    "Tool execution timed out after {timeout_secs}s"
                )),
            }
        };
        drop(observed_reads_guard);
        match result {
            Ok(mut output) => {
                // Only the built-in shell supplies execution metadata, never
                // stdout, a package response, or the caller's requested minimum.
                let isolation = if name == "bash" && self.inner.tools.contains_key(name) {
                    output
                        .as_object_mut()
                        .and_then(|o| o.remove("execution"))
                        .and_then(|v| {
                            serde_json::from_value::<alan_agent_protocol::CommandIsolation>(v).ok()
                        })
                        .and_then(|v| serde_json::to_vec(&v).ok())
                } else {
                    None
                };
                context.project_value(&mut output);
                if let Some(scope) = read_only_before
                    && self.process_presentation_scope(authority_pid).as_ref() == Some(&scope)
                {
                    let mut receipts = self
                        .inner
                        .read_only_receipts
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    receipts.insert(invocation.pid, (authority_pid, name.into(), scope));
                    // shortcut: retain 128 late presentation receipts; expand if routine bursts lose grouping.
                    while receipts.len() > 128 {
                        receipts.pop_first();
                    }
                }
                ToolProcessOutcome {
                    isolation,
                    ..process_json_outcome(0, output)
                }
            }
            Err(error) => process_json_outcome(
                1,
                serde_json::json!({"success": false, "error": context.project_text(&format!("{error:#}"))}),
            ),
        }
    }
}

fn process_json_outcome(exit_code: i32, value: Value) -> ToolProcessOutcome {
    let mut bytes = serde_json::to_vec(&value).unwrap_or_else(|_| {
        if exit_code == 0 {
            br#"{"success":true}"#.to_vec()
        } else {
            br#"{"success":false}"#.to_vec()
        }
    });
    bytes.push(b'\n');
    ToolProcessOutcome::exited(exit_code, bytes)
}

struct ProcessCodemodeMcpPolicyGate {
    inner: Arc<ToolProcessRunnerInner>,
    pid: u64,
}

impl crate::tools::CodemodeMcpPolicyGate for ProcessCodemodeMcpPolicyGate {
    fn authorize_read_only_mcp(
        &self,
        canonical_tool_name: &str,
        arguments: &Value,
        current_cwd: Option<&Path>,
    ) -> std::result::Result<(), String> {
        let policy = self
            .inner
            .process_tool_policies
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&self.pid)
            .cloned()
            .ok_or_else(|| "active tool policy is not bound for this Process".to_string())?;
        let trust_posture = self
            .inner
            .process_trust_postures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&self.pid)
            .copied()
            .unwrap_or_default();
        crate::tools::evaluate_read_only_mcp_policy(
            &policy,
            trust_posture,
            canonical_tool_name,
            arguments,
            current_cwd,
        )
    }
}

#[cfg(test)]
#[async_trait::async_trait]
impl alan_kernel::ProcessRunner for ToolProcessRunner {
    async fn run(&self, invocation: alan_kernel::ProcessInvocation) -> alan_kernel::ProcessOutcome {
        if invocation
            .namespace
            .resolve(&invocation.exec.executable)
            .is_err()
        {
            return alan_kernel::ProcessOutcome::exited(127, b"executable is not mounted\n");
        }
        let mount_fs = alan_kernel::MountFs::new(invocation.namespace)
            .with_read_only_prefixes(crate::tools::TOOL_READ_ONLY_SYSTEM_PREFIXES);
        let outcome = self
            .run_in_namespace(
                ToolProcessInvocation {
                    pid: invocation.pid.as_u64(),
                    parent: invocation.parent.map(|pid| pid.as_u64()),
                    executable: invocation.exec.executable,
                    args: invocation.exec.args,
                },
                alan_ap::InProcessTransport::new(Arc::new(mount_fs)),
            )
            .await;
        alan_kernel::ProcessOutcome {
            isolation: outcome.isolation,
            ..alan_kernel::ProcessOutcome::exited(outcome.exit_code, outcome.output)
        }
    }
}
