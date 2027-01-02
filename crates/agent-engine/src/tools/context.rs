//! Tool execution context for dependency injection.

use super::sandbox::Sandbox;
use crate::config::Config;
use anyhow::{Context, Result};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Host-owned native projection used by builtin Tool implementations.
///
/// Agent Execution Engine retains this object only as an opaque adapter. Raw
/// Host backing paths and native sandbox roots stay inside the implementation
/// supplied by the Host adapter.
pub trait ToolExecutionAdapter: std::fmt::Debug + Send + Sync {
    /// Agent-visible cwd selected for this native Tool projection.
    fn namespace_cwd(&self) -> PathBuf;

    /// Resolve the native cwd selected for this Tool Process.
    fn cwd(&self) -> Result<PathBuf>;

    /// Resolve an Agent-visible absolute path or cwd-relative path.
    fn resolve_path(&self, namespace_cwd: &Path, path: &Path) -> Result<PathBuf>;

    /// Resolve an explicit user directory change to its public namespace path.
    fn resolve_directory(&self, _namespace_cwd: &Path, _path: &Path) -> Result<PathBuf> {
        anyhow::bail!("Host adapter does not support standalone cd")
    }

    /// Translate one native adapter path back into the Process namespace.
    fn visible_path(&self, host_path: &Path) -> PathBuf;

    /// Redact native backing paths from text crossing back into Alan OS.
    fn project_text(&self, text: &str) -> String;

    /// Return the Host-derived native sandbox for this Tool Process.
    fn sandbox(&self) -> Result<Sandbox>;

    /// Return the Host-derived sandbox for a shell action at the shared cwd.
    fn shell_sandbox(&self) -> Result<Sandbox> {
        self.sandbox()
    }

    /// Resolve a shell working directory (`namespace_cwd`-relative or `/mnt/...`) and return its
    /// native cwd alongside a Host-derived sandbox confined to that mount.
    fn shell_execution_at(&self, namespace_cwd: &Path, path: &Path) -> Result<(PathBuf, Sandbox)> {
        let resolved_ns = self.resolve_directory(namespace_cwd, path)?;
        let host_dir = self.resolve_path(namespace_cwd, &resolved_ns)?;
        anyhow::ensure!(
            host_dir.is_dir(),
            "{} is not a directory",
            resolved_ns.display()
        );
        Ok((host_dir, self.shell_sandbox()?))
    }
}

/// Host-owned secret resolver hook supplied only by platform Hosts for confined Tool execution.
///
/// Raw credential material remains inside Host adapters (`SecretStore`) and is projected
/// solely into confined child environments or short-lived `0600` files, never persisted
/// into Alan OS manifests, namespaces, or logs.
pub trait ToolSecretResolver: std::fmt::Debug + Send + Sync {
    /// Resolve a named credential ID from Host storage (`None` when absent).
    fn resolve_named_secret(&self, credential_id: &str) -> Result<Option<String>>;
}

/// Explicit Process binding for Tool execution.
#[derive(Clone)]
pub struct ToolExecutionBinding {
    /// Agent-visible Alan OS working directory.
    pub namespace_cwd: PathBuf,
    /// Opaque selected Host Mount identity; revalidated by the owning service.
    pub cwd_grant_id: Option<String>,
    /// Minimum command isolation inherited from the Process.
    pub isolation: Option<alan_agent_protocol::ExecutionIsolation>,
    /// Scratch directory for temporary files.
    pub scratch_dir: PathBuf,
    /// Host-provided workspace operations. Absence denies guest execution.
    workspace_isolation: Option<Arc<dyn crate::WorkspaceIsolationPort>>,
    adapter: Option<Arc<dyn ToolExecutionAdapter>>,
    secret_resolver: Option<Arc<dyn ToolSecretResolver>>,
}

impl std::fmt::Debug for ToolExecutionBinding {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ToolExecutionBinding")
            .field("namespace_cwd", &self.namespace_cwd)
            .field("scratch_dir", &self.scratch_dir)
            .field("has_adapter", &self.adapter.is_some())
            .field("has_secret_resolver", &self.secret_resolver.is_some())
            .finish()
    }
}

/// Late-bound authority check applied immediately before a Tool Process starts.
///
/// Long-lived Process bindings can outlive a native grant. Hosts use this hook
/// to reconcile the cached path projection against the current service-owned
/// grant set, so revocation cannot leave authority in a future Tool Process.
pub trait ToolExecutionAuthority: std::fmt::Debug + Send + Sync {
    fn reconcile(&self, pid: u64, binding: ToolExecutionBinding) -> Result<ToolExecutionBinding>;

    /// Opaque live authority identity for presentation only; absence disables grouping.
    fn presentation_scope(&self, _pid: u64) -> Option<String> {
        None
    }

    /// Monotonic live revision of the Host Mount / delegation grants governing `pid`.
    fn authority_revision(&self, _pid: u64) -> Option<u64> {
        None
    }

    /// Live standing `git push` publication scopes authorized for `pid`.
    fn git_push_delegations(&self, _pid: u64) -> Vec<crate::policy::GitPushDelegationScope> {
        Vec::new()
    }

    /// Authorized Alan namespace mount roots eligible for bounded `AGENTS.md`/`CLAUDE.md` reads.
    fn project_knowledge_roots(&self, _pid: u64) -> Vec<PathBuf> {
        Vec::new()
    }
}

impl ToolExecutionBinding {
    /// Create a binding whose native Host projection will be supplied by the Host adapter.
    pub fn awaiting_host_projection(namespace_cwd: PathBuf, scratch_dir: PathBuf) -> Self {
        Self {
            namespace_cwd,
            cwd_grant_id: None,
            isolation: None,
            scratch_dir,
            workspace_isolation: None,
            adapter: None,
            secret_resolver: None,
        }
    }

    /// Make the Host's isolated command execution available to this Process.
    pub fn with_workspace_isolation(
        mut self,
        port: Option<Arc<dyn crate::WorkspaceIsolationPort>>,
    ) -> Self {
        self.workspace_isolation = port;
        self
    }

    /// Attach an optional Host-owned secret resolver hook for confined packaged Tools.
    pub fn with_optional_secret_resolver(
        mut self,
        resolver: Option<Arc<dyn ToolSecretResolver>>,
    ) -> Self {
        self.secret_resolver = resolver;
        self
    }

    /// Attach a Host-owned secret resolver hook for confined packaged Tools.
    pub fn with_secret_resolver(mut self, resolver: Arc<dyn ToolSecretResolver>) -> Self {
        self.secret_resolver = Some(resolver);
        self
    }

    /// Replace the Host-owned secret resolver hook.
    pub fn set_secret_resolver(&mut self, resolver: Option<Arc<dyn ToolSecretResolver>>) {
        self.secret_resolver = resolver;
    }

    /// Return the Host-owned secret resolver hook, if bound.
    pub fn secret_resolver(&self) -> Option<Arc<dyn ToolSecretResolver>> {
        self.secret_resolver.clone()
    }

    /// Bind the opaque Host adapter selected for the current service grant set.
    pub fn with_adapter(mut self, adapter: Arc<dyn ToolExecutionAdapter>) -> Self {
        self.namespace_cwd = adapter.namespace_cwd();
        self.adapter = Some(adapter);
        self
    }

    /// Replace the opaque Host adapter after live grant reconciliation.
    pub fn set_adapter(&mut self, adapter: Arc<dyn ToolExecutionAdapter>) {
        self.namespace_cwd = adapter.namespace_cwd();
        self.adapter = Some(adapter);
    }

    /// Remove native Host authority after revocation or empty delegation.
    pub fn clear_adapter(&mut self) {
        self.adapter = None;
    }

    pub fn has_adapter(&self) -> bool {
        self.adapter.is_some()
    }

    pub fn adapter(&self) -> Option<Arc<dyn ToolExecutionAdapter>> {
        self.adapter.clone()
    }
}

/// Host-owned, guest-unforgeable observation ledger attached per Tool invocation.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ToolExecutionObservations {
    read_paths: Vec<String>,
    seen_paths: HashSet<String>,
    seen_untrusted_kinds: HashSet<crate::agent_machine::TaintSourceKind>,
    seen_evidence_prefixes: HashSet<String>,
    mcp_calls: Vec<String>,
    seen_mcp_calls: HashSet<String>,
    codemode_proposals: Vec<serde_json::Value>,
    codemode_evaluation_manifest: Option<serde_json::Value>,
}

impl ToolExecutionObservations {
    const MAX_GENERAL_OBSERVED_PATHS: usize = 512;
    const MAX_OVERFLOW_EVIDENCE_PREFIXES: usize = 1024;
    const MAX_OBSERVED_MCP_CALLS: usize = 1024;

    /// Record one canonical `alan9` namespace path actually opened, listed, read, or matched.
    ///
    /// General paths are deduplicated and capped at 512 entries to keep memory bounded during
    /// large local tree walks. Once the general cap is reached, taint-relevant observations
    /// (untrusted external mounts and `/agent` / `/actions` child evidence prefixes) are still
    /// preserved fail-closed so broad local traversals cannot evict taint provenance.
    pub fn record_read_path(&mut self, path: impl Into<String>) {
        let path = path.into();
        if path.is_empty() {
            return;
        }
        let untrusted = crate::policy::classify_untrusted_mount_path(&path);
        let evidence_prefix = child_evidence_prefix(&path);

        if self.read_paths.len() < Self::MAX_GENERAL_OBSERVED_PATHS {
            if let Some((kind, _)) = &untrusted {
                self.seen_untrusted_kinds.insert(*kind);
            }
            if let Some(prefix) = &evidence_prefix {
                self.seen_evidence_prefixes.insert(prefix.clone());
            }
            if self.seen_paths.insert(path.clone()) {
                self.read_paths.push(path);
            }
            return;
        }

        if let Some((kind, normalized)) = untrusted
            && self.seen_untrusted_kinds.insert(kind)
            && self.seen_paths.insert(normalized.clone())
        {
            self.read_paths.push(normalized);
        }
        if let Some(prefix) = evidence_prefix
            && self.seen_evidence_prefixes.len() < Self::MAX_OVERFLOW_EVIDENCE_PREFIXES
            && self.seen_evidence_prefixes.insert(prefix.clone())
            && self.seen_paths.insert(prefix.clone())
        {
            self.read_paths.push(prefix);
        }
    }

    /// Return recorded canonical namespace paths in observation order.
    pub fn read_paths(&self) -> &[String] {
        &self.read_paths
    }

    /// Record one canonical third-party MCP invocation (`mcp_<server>_<tool>`) independently
    /// of the 512-entry general read-path cap so `TaintSourceKind::ThirdPartyMcp` can never
    /// be evicted by broad local tree traversals.
    pub fn record_mcp_call(&mut self, canonical_name: impl Into<String>) {
        let name = canonical_name.into();
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return;
        }
        let owned = if trimmed.len() == name.len() {
            name
        } else {
            trimmed.to_string()
        };
        if self.mcp_calls.len() < Self::MAX_OBSERVED_MCP_CALLS
            && self.seen_mcp_calls.insert(owned.clone())
        {
            self.mcp_calls.push(owned);
        }
    }

    /// Return recorded canonical third-party MCP invocation names in observation order.
    pub fn mcp_calls(&self) -> &[String] {
        &self.mcp_calls
    }

    /// Record Host-validated, unredacted `codemode` proposals for governed dispatch.
    ///
    /// Kept separate from the tool result envelope so presentation redaction on
    /// preview/evidence copies never corrupts executable proposal fields.
    pub fn record_codemode_proposals(&mut self, proposals: Vec<serde_json::Value>) {
        self.codemode_proposals = proposals;
    }

    /// Return Host-validated, unredacted `codemode` proposals collected for this invocation.
    pub fn codemode_proposals(&self) -> &[serde_json::Value] {
        &self.codemode_proposals
    }

    /// Record a compact, redacted `codemode` Action Evaluation Manifest for durable persistence.
    pub fn record_codemode_evaluation_manifest(&mut self, manifest: serde_json::Value) {
        self.codemode_evaluation_manifest = Some(manifest);
    }

    /// Return the compact, redacted `codemode` Action Evaluation Manifest recorded for this run.
    pub fn codemode_evaluation_manifest(&self) -> Option<&serde_json::Value> {
        self.codemode_evaluation_manifest.as_ref()
    }
}

fn child_evidence_prefix(path: &str) -> Option<String> {
    let trimmed = path.trim();
    if !trimmed.starts_with('/') {
        return None;
    }
    let segments: Vec<&str> = trimmed
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    match segments.as_slice() {
        ["agent", pid, "actions", action_id, ..] => {
            Some(format!("/agent/{pid}/actions/{action_id}"))
        }
        ["agent", pid, ..] => Some(format!("/agent/{pid}")),
        ["actions", action_id, ..] => Some(format!("/actions/{action_id}")),
        _ => None,
    }
}

/// Context provided to tools during execution.
/// Contains all dependencies needed by tools.
#[derive(Clone)]
pub struct ToolContext {
    /// Agent-visible Alan OS working directory.
    pub namespace_cwd: PathBuf,
    /// Opaque selected Host Mount identity; revalidated by the owning service.
    pub cwd_grant_id: Option<String>,
    /// Minimum command isolation inherited from the Process.
    pub isolation: Option<alan_agent_protocol::ExecutionIsolation>,
    /// Scratch directory for temporary files
    pub scratch_dir: PathBuf,
    /// Host-provided workspace operations. Absence denies guest execution.
    workspace_isolation: Option<Arc<dyn crate::WorkspaceIsolationPort>>,
    /// Global configuration
    pub config: Arc<Config>,
    adapter: Option<Arc<dyn ToolExecutionAdapter>>,
    secret_resolver: Option<Arc<dyn ToolSecretResolver>>,
    namespace: Option<(u64, alan_ap::InProcessTransport)>,
    progress: Option<super::sandbox::command_process::OutputProgressCallback>,
    observations: Option<Arc<std::sync::Mutex<ToolExecutionObservations>>>,
    codemode_decision_port: Option<Arc<dyn super::CodemodeDecisionPort>>,
    codemode_mcp_read_only_port: Option<Arc<dyn super::CodemodeMcpReadOnlyPort>>,
    trust_posture: crate::policy::TrustPosture,
}

impl ToolContext {
    /// Maximum retained-evidence range, including room for JSON escaping on Tape.
    pub const MAX_EVIDENCE_READ_BYTES: u64 = crate::evidence::MAX_EVIDENCE_READ_BYTES;

    /// Create a tool context from an explicit execution binding.
    pub fn from_binding(binding: ToolExecutionBinding, config: Arc<Config>) -> Self {
        Self {
            namespace_cwd: binding.namespace_cwd,
            cwd_grant_id: binding.cwd_grant_id,
            isolation: binding.isolation,
            scratch_dir: binding.scratch_dir,
            workspace_isolation: binding.workspace_isolation,
            config,
            adapter: binding.adapter,
            secret_resolver: binding.secret_resolver,
            namespace: None,
            progress: None,
            observations: None,
            codemode_decision_port: None,
            codemode_mcp_read_only_port: None,
            trust_posture: crate::policy::TrustPosture::Governed,
        }
    }

    /// Attach a Host-owned, guest-unforgeable observation ledger for this Tool invocation.
    pub fn with_observations(
        mut self,
        observations: Arc<std::sync::Mutex<ToolExecutionObservations>>,
    ) -> Self {
        self.observations = Some(observations);
        self
    }

    /// Record one canonical `alan9` namespace path observed during this Tool invocation.
    pub fn record_observed_read_path(&self, path: impl Into<String>) {
        if let Some(observations) = &self.observations {
            observations
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .record_read_path(path);
        }
    }

    /// Return a snapshot of canonical `alan9` namespace paths observed during this Tool invocation.
    pub fn observed_read_paths(&self) -> Vec<String> {
        self.observations
            .as_ref()
            .map_or_else(Vec::new, |observations| {
                observations
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .read_paths()
                    .to_vec()
            })
    }

    /// Record one canonical third-party MCP invocation (`mcp_<server>_<tool>`) on this
    /// invocation's Host observation ledger.
    pub fn record_observed_mcp_call(&self, canonical_name: impl Into<String>) {
        if let Some(observations) = &self.observations {
            observations
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .record_mcp_call(canonical_name);
        }
    }

    /// Return a snapshot of canonical third-party MCP invocations observed during this Tool run.
    pub fn observed_mcp_calls(&self) -> Vec<String> {
        self.observations
            .as_ref()
            .map_or_else(Vec::new, |observations| {
                observations
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .mcp_calls()
                    .to_vec()
            })
    }

    /// Attach a Process-scoped [`super::CodemodeDecisionPort`] for `alan.llm.decide`.
    pub fn with_codemode_decision_port(
        mut self,
        port: Arc<dyn super::CodemodeDecisionPort>,
    ) -> Self {
        self.codemode_decision_port = Some(port);
        self
    }

    /// Return the Process-scoped [`super::CodemodeDecisionPort`], if bound.
    pub fn codemode_decision_port(&self) -> Option<&Arc<dyn super::CodemodeDecisionPort>> {
        self.codemode_decision_port.as_ref()
    }

    /// Attach a Process-scoped [`super::CodemodeMcpReadOnlyPort`] for `alan.mcp.callReadOnly`.
    pub fn with_codemode_mcp_read_only_port(
        mut self,
        port: Arc<dyn super::CodemodeMcpReadOnlyPort>,
    ) -> Self {
        self.codemode_mcp_read_only_port = Some(port);
        self
    }

    /// Return the Process-scoped [`super::CodemodeMcpReadOnlyPort`], if bound.
    pub fn codemode_mcp_read_only_port(&self) -> Option<&Arc<dyn super::CodemodeMcpReadOnlyPort>> {
        self.codemode_mcp_read_only_port.as_ref()
    }

    /// Record Host-validated, unredacted `codemode` proposals on this invocation's side-channel.
    pub fn record_codemode_proposals(&self, proposals: Vec<serde_json::Value>) {
        if let Some(observations) = &self.observations {
            observations
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .record_codemode_proposals(proposals);
        }
    }

    /// Return Host-validated, unredacted `codemode` proposals collected during this invocation.
    pub fn codemode_proposals(&self) -> Vec<serde_json::Value> {
        self.observations
            .as_ref()
            .map_or_else(Vec::new, |observations| {
                observations
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .codemode_proposals()
                    .to_vec()
            })
    }

    /// Record a compact, redacted `codemode` Action Evaluation Manifest on this invocation's side-channel.
    pub fn record_codemode_evaluation_manifest(&self, manifest: serde_json::Value) {
        if let Some(observations) = &self.observations {
            observations
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .record_codemode_evaluation_manifest(manifest);
        }
    }

    /// Return the compact, redacted `codemode` Action Evaluation Manifest recorded during this run.
    pub fn codemode_evaluation_manifest(&self) -> Option<serde_json::Value> {
        self.observations.as_ref().and_then(|observations| {
            observations
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .codemode_evaluation_manifest()
                .cloned()
        })
    }

    /// Attach a Host-owned secret resolver hook for confined packaged Tool execution.
    pub fn with_secret_resolver(mut self, resolver: Arc<dyn ToolSecretResolver>) -> Self {
        self.secret_resolver = Some(resolver);
        self
    }

    /// Return the Host-owned secret resolver hook, if bound.
    pub fn secret_resolver(&self) -> Option<&Arc<dyn ToolSecretResolver>> {
        self.secret_resolver.as_ref()
    }

    /// Attach the invocation's active trust posture to this Tool context.
    pub fn with_trust_posture(mut self, trust_posture: crate::policy::TrustPosture) -> Self {
        self.trust_posture = trust_posture;
        self
    }

    /// Return the invocation trust posture governing this Tool context.
    pub const fn trust_posture(&self) -> crate::policy::TrustPosture {
        self.trust_posture
    }

    /// Bind the actual receiving Process identity and invocation namespace.
    pub fn with_namespace(mut self, owner: u64, namespace: alan_ap::InProcessTransport) -> Self {
        self.namespace = Some((owner, namespace));
        self
    }

    /// Return the `aP` transport for the invoking Process's namespace, if attached.
    pub fn namespace(&self) -> Option<&alan_ap::InProcessTransport> {
        self.namespace.as_ref().map(|(_, transport)| transport)
    }

    /// Attach an incremental command output progress callback for this Tool run.
    pub fn with_progress(
        mut self,
        progress: super::sandbox::command_process::OutputProgressCallback,
    ) -> Self {
        self.progress = Some(progress);
        self
    }

    /// Return the incremental command output callback, if attached.
    pub fn progress_callback(
        &self,
    ) -> Option<super::sandbox::command_process::OutputProgressCallback> {
        self.progress.clone()
    }

    /// Route AgentFS evidence reads without granting native Host authority.
    pub fn read_namespace_evidence(
        &self,
        path: &str,
        offset: u64,
        length: u64,
    ) -> Option<super::ToolResult> {
        if !path.starts_with("/agent/") {
            return None;
        }
        let namespace = self.namespace.clone();
        let path = path.to_owned();
        Some(Box::pin(async move {
            let (owner, namespace) =
                namespace.context("Tool Process has no namespace descriptor")?;
            crate::runtime::read_action_evidence(namespace, owner, &path, offset, length).await
        }))
    }

    /// Run an explicitly isolated command. No native fallback or workspace promotion.
    pub async fn check_in_guest(
        &self,
        isolation: alan_agent_protocol::ExecutionIsolation,
        command: String,
        files: Vec<(PathBuf, Vec<u8>)>,
        timeout: std::time::Duration,
    ) -> Result<super::ExecResult> {
        let grant = self
            .cwd_grant_id
            .as_deref()
            .context("guest requires a Host Mount")?;
        let owner = self
            .namespace
            .as_ref()
            .context("guest requires an attached process")?
            .0;
        self.workspace_isolation
            .as_ref()
            .context("guest isolation unavailable")?
            .check_in_guest(isolation, owner, grant, command, files, timeout)
            .await
    }

    /// Return the current execution binding.
    pub fn binding(&self) -> ToolExecutionBinding {
        ToolExecutionBinding {
            namespace_cwd: self.namespace_cwd.clone(),
            cwd_grant_id: self.cwd_grant_id.clone(),
            isolation: self.isolation,
            scratch_dir: self.scratch_dir.clone(),
            workspace_isolation: self.workspace_isolation.clone(),
            adapter: self.adapter.clone(),
            secret_resolver: self.secret_resolver.clone(),
        }
    }

    /// Create a sandbox from the Host-projected authority for this Process.
    pub fn sandbox(&self) -> Result<Sandbox> {
        Ok(self
            .execution_adapter()?
            .sandbox()?
            .with_trust_posture(self.trust_posture))
    }

    /// Return the Host sandbox for the grant selected by the logical cwd.
    pub fn shell_sandbox(&self) -> Result<Sandbox> {
        Ok(self
            .execution_adapter()?
            .shell_sandbox()?
            .with_trust_posture(self.trust_posture))
    }

    /// Return the Host-selected native cwd without retaining it in engine state.
    pub fn cwd(&self) -> Result<PathBuf> {
        self.execution_adapter()?.cwd()
    }

    /// Resolve an explicit shell working directory within live Host Mounts and return
    /// `(host_cwd, shell_sandbox)` with the Process trust posture applied.
    pub fn shell_execution_at(&self, path: impl AsRef<Path>) -> Result<(PathBuf, Sandbox)> {
        let (cwd, sandbox) = self
            .execution_adapter()?
            .shell_execution_at(&self.namespace_cwd, path.as_ref())?;
        Ok((cwd, sandbox.with_trust_posture(self.trust_posture)))
    }

    pub fn execution_adapter(&self) -> Result<Arc<dyn ToolExecutionAdapter>> {
        self.adapter
            .clone()
            .context("No project directory is authorized. Run `/project` in Alan Shell to select one. Technical detail: Tool Process has no explicit Host execution adapter")
    }

    /// Resolve a path relative to working directory
    pub fn resolve_path(&self, path: impl AsRef<Path>) -> Result<PathBuf> {
        self.execution_adapter()?
            .resolve_path(&self.namespace_cwd, path.as_ref())
    }

    /// Translate an internal Host adapter path back to an Agent-visible path.
    pub fn visible_path(&self, host_path: &Path) -> PathBuf {
        self.adapter.as_ref().map_or_else(
            || PathBuf::from("<unmapped-host-path>"),
            |adapter| adapter.visible_path(host_path),
        )
    }

    /// Redact Host backing roots from native subprocess output.
    pub fn project_text(&self, text: &str) -> String {
        self.adapter
            .as_ref()
            .map_or_else(|| text.to_string(), |adapter| adapter.project_text(text))
    }

    /// Project every string in a Tool result before it crosses back into AgentFS.
    pub fn project_value(&self, value: &mut serde_json::Value) {
        match value {
            serde_json::Value::String(text) => *text = self.project_text(text),
            serde_json::Value::Array(values) => {
                for value in values {
                    self.project_value(value);
                }
            }
            serde_json::Value::Object(values) => {
                for value in values.values_mut() {
                    self.project_value(value);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
#[derive(Debug)]
pub(crate) struct TestToolExecutionAdapter {
    namespace_root: PathBuf,
    host_root: PathBuf,
    sandbox: Sandbox,
}

#[cfg(test)]
impl TestToolExecutionAdapter {
    fn read_write(namespace_root: impl Into<PathBuf>, host_root: PathBuf) -> Self {
        let host_root = dunce::canonicalize(&host_root)
            .unwrap_or_else(|_| dunce::simplified(&host_root).to_path_buf());
        Self {
            namespace_root: namespace_root.into(),
            sandbox: Sandbox::from_spec(crate::tools::SandboxSpec::seed(host_root.clone())),
            host_root,
        }
    }

    fn host_path(&self, namespace_cwd: &Path, path: &Path) -> Result<PathBuf> {
        let visible = if path.is_absolute() {
            path.to_path_buf()
        } else {
            namespace_cwd.join(path)
        };
        let suffix = visible
            .strip_prefix(&self.namespace_root)
            .with_context(|| format!("path {} is outside the test namespace", visible.display()))?;
        Ok(self.host_root.join(suffix))
    }
}

#[cfg(test)]
impl ToolExecutionAdapter for TestToolExecutionAdapter {
    fn namespace_cwd(&self) -> PathBuf {
        self.namespace_root.clone()
    }

    fn cwd(&self) -> Result<PathBuf> {
        Ok(self.host_root.clone())
    }

    fn resolve_path(&self, namespace_cwd: &Path, path: &Path) -> Result<PathBuf> {
        self.host_path(namespace_cwd, path)
    }

    fn visible_path(&self, host_path: &Path) -> PathBuf {
        host_path.strip_prefix(&self.host_root).map_or_else(
            |_| PathBuf::from("<unmapped-host-path>"),
            |suffix| self.namespace_root.join(suffix),
        )
    }

    fn project_text(&self, text: &str) -> String {
        text.replace(
            self.host_root.to_string_lossy().as_ref(),
            self.namespace_root.to_string_lossy().as_ref(),
        )
    }

    fn sandbox(&self) -> Result<Sandbox> {
        Ok(self.sandbox.clone())
    }
}

#[cfg(test)]
pub(crate) fn test_execution_binding(
    namespace_root: impl Into<PathBuf>,
    host_root: PathBuf,
    scratch_dir: PathBuf,
) -> ToolExecutionBinding {
    let namespace_root = namespace_root.into();
    ToolExecutionBinding::awaiting_host_projection(namespace_root.clone(), scratch_dir)
        .with_adapter(Arc::new(TestToolExecutionAdapter::read_write(
            namespace_root,
            host_root,
        )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(namespace_root: &str, host_root: PathBuf) -> ToolContext {
        let binding = test_execution_binding(
            namespace_root,
            host_root.clone(),
            host_root.join(".scratch"),
        );
        ToolContext::from_binding(binding, Arc::new(Config::default()))
    }

    #[test]
    fn test_tool_context_resolve_path() {
        let source = tempfile::tempdir().unwrap();
        let ctx = context("/mnt/source", source.path().to_path_buf());

        assert_eq!(
            ctx.resolve_path("file.txt").unwrap(),
            dunce::canonicalize(source.path()).unwrap().join("file.txt")
        );
        assert_eq!(
            ctx.resolve_path("/mnt/source/absolute/file.txt").unwrap(),
            dunce::canonicalize(source.path())
                .unwrap()
                .join("absolute/file.txt")
        );
        assert!(ctx.resolve_path("/absolute/file.txt").is_err());
    }

    #[test]
    fn test_tool_context_exposes_process_binding() {
        let source = tempfile::tempdir().unwrap();
        let ctx = context("/mnt/source", source.path().to_path_buf());
        let binding = ctx.binding();

        assert_eq!(binding.namespace_cwd, Path::new("/mnt/source"));
        assert!(binding.has_adapter());
    }

    #[test]
    fn test_tool_context_uses_adapter_sandbox() {
        let source = tempfile::tempdir().unwrap();
        let ctx = context("/mnt/source", source.path().to_path_buf());
        let sandbox = ctx.sandbox().unwrap();
        assert!(sandbox.is_writable(&source.path().join("file.txt")));
    }

    #[test]
    fn test_tool_context_projects_host_backing_paths_to_namespace_paths() {
        let source = tempfile::tempdir().unwrap();
        let ctx = context("/mnt/source", source.path().to_path_buf());
        let host_path = dunce::canonicalize(source.path())
            .unwrap()
            .join("private.txt");

        let projected = ctx.project_text(&format!("failed to read {}", host_path.display()));

        assert_eq!(projected, "failed to read /mnt/source/private.txt");
        assert!(!projected.contains(host_path.parent().unwrap().to_string_lossy().as_ref()));
    }

    #[test]
    fn an_unresolved_binding_has_no_native_tool_authority() {
        let binding = ToolExecutionBinding::awaiting_host_projection(
            PathBuf::from("/lib/pkg/example"),
            PathBuf::from("/tmp/scratch"),
        );
        let ctx = ToolContext::from_binding(binding, Arc::new(Config::default()));

        assert!(ctx.sandbox().is_err());
        assert!(ctx.cwd().is_err());
    }

    #[tokio::test]
    async fn adapter_supplies_the_native_cwd_and_projects_it_back() {
        let source = tempfile::tempdir().unwrap();
        let ctx = context("/mnt/project", source.path().to_path_buf());
        let cwd = ctx.cwd().unwrap();
        let execution = ctx.sandbox().unwrap().exec("pwd", &cwd).await.unwrap();
        assert_eq!(execution.exit_code, 0, "{execution:?}");
        assert_eq!(ctx.project_text(execution.stdout.trim()), "/mnt/project");
    }

    #[test]
    fn replacing_an_adapter_does_not_change_logical_process_state() {
        let project = tempfile::tempdir().unwrap();
        let replacement = tempfile::tempdir().unwrap();
        let mut binding = ToolExecutionBinding::awaiting_host_projection(
            PathBuf::from("/mnt/project"),
            PathBuf::from("/tmp/scratch"),
        );
        binding.set_adapter(Arc::new(TestToolExecutionAdapter::read_write(
            "/mnt/project",
            project.path().to_path_buf(),
        )));
        binding.set_adapter(Arc::new(TestToolExecutionAdapter::read_write(
            "/mnt/project",
            replacement.path().to_path_buf(),
        )));

        assert_eq!(binding.namespace_cwd, Path::new("/mnt/project"));
        assert!(binding.has_adapter());
    }

    #[test]
    fn observations_deduplicate_cap_and_round_trip_through_tool_context() {
        let binding = ToolExecutionBinding::awaiting_host_projection(
            PathBuf::from("/mnt/project"),
            PathBuf::from("/tmp/scratch"),
        );
        let unattached = ToolContext::from_binding(binding.clone(), Arc::new(Config::default()));
        unattached.record_observed_read_path("/mnt/github/org/repo/issues/1");
        assert!(unattached.observed_read_paths().is_empty());

        let ledger = Arc::new(std::sync::Mutex::new(ToolExecutionObservations::default()));
        let attached = ToolContext::from_binding(binding, Arc::new(Config::default()))
            .with_observations(Arc::clone(&ledger));
        attached.record_observed_read_path("");
        attached.record_observed_read_path("/mnt/github/org/repo/issues/1");
        attached.record_observed_read_path("/mnt/github/org/repo/issues/1");
        attached.record_observed_read_path("/mnt/mcp/server/tools/search/schema.json");
        assert_eq!(
            attached.observed_read_paths(),
            vec![
                "/mnt/github/org/repo/issues/1".to_string(),
                "/mnt/mcp/server/tools/search/schema.json".to_string(),
            ]
        );

        let mut capped = ToolExecutionObservations::default();
        for idx in 0..600 {
            capped.record_read_path(format!("/mnt/project/file-{idx}.rs"));
        }
        assert_eq!(capped.read_paths().len(), 512);
        assert_eq!(capped.read_paths()[0], "/mnt/project/file-0.rs");
        assert_eq!(capped.read_paths()[511], "/mnt/project/file-511.rs");

        // After the 512 general cap fills with trusted local paths, untrusted mount reads
        // and child-agent evidence reads must still be preserved fail-closed.
        capped.record_read_path("/mnt/github/org/repo/issues/42");
        capped.record_read_path("/mnt/github/org/repo/issues/43");
        capped.record_read_path("/mnt/mcp/server/doc.json");
        capped.record_read_path("/agent/9/actions/a1/output");
        capped.record_read_path("/agent/9/actions/a1/output");
        assert!(
            capped
                .read_paths()
                .iter()
                .any(|p| p == "/mnt/github/org/repo/issues/42")
        );
        assert!(
            capped
                .read_paths()
                .iter()
                .any(|p| p == "/mnt/mcp/server/doc.json")
        );
        assert!(
            capped
                .read_paths()
                .iter()
                .any(|p| p == "/agent/9/actions/a1")
        );
        // Same untrusted mount kind is deduplicated to keep overflow storage bounded.
        assert_eq!(capped.read_paths().len(), 515);

        // `record_mcp_call` is stored independently of the 512 general path cap and deduplicated.
        capped.record_mcp_call("mcp_docs_search");
        capped.record_mcp_call("mcp_docs_search");
        capped.record_mcp_call("");
        assert_eq!(capped.mcp_calls(), &["mcp_docs_search".to_string()]);
    }
}
