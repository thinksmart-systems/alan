//! Tool registry and execution infrastructure.
//!
//! This module provides the `Tool` trait, `ToolRegistry`, `ToolContext`,
//! and `Sandbox` abstractions. Concrete tool implementations live in the
//! `alan-tools` crate.

mod codemode_ports;
mod context;
mod registry;
mod reified_namespace;
mod sandbox;
mod sandbox_backend;

pub use alan_agent_protocol::ToolCapability;
pub use alan_ap;
pub use codemode_ports::{
    CodemodeDecisionError, CodemodeDecisionOutcome, CodemodeDecisionPort, CodemodeMcpError,
    CodemodeMcpPolicyGate, CodemodeMcpProposalPort, CodemodeMcpReadOnlyPort,
    MAX_CODEMODE_DECISION_CHOICE_BYTES, MAX_CODEMODE_DECISION_CHOICES,
    MAX_CODEMODE_DECISION_PROMPT_BYTES, MIN_CODEMODE_DECISION_CHOICES, McpProposalError,
    validate_decision_inputs,
};
pub(crate) use codemode_ports::{
    NamespaceSystem1DecisionPort, ProcessToolPolicyState, evaluate_read_only_mcp_policy,
};
pub use tokio_util::sync::CancellationToken;

/// System and control-plane namespace prefixes clamped to read-only in a Tool's
/// least-privilege namespace view. Explicitly granted data mounts (Host Mounts,
/// `/memory`, EmbeddedAlan `/mnt/<app>`, etc.) retain their Kernel-granted access.
pub const TOOL_READ_ONLY_SYSTEM_PREFIXES: &[&str] = &[
    "/proc",
    "/agent",
    "/srv",
    "/lib",
    "/man",
    "/bin",
    "/mnt/llm",
    "/mnt/route",
    "/mnt/branch",
    "/mnt/connections",
    "/mnt/service-manager",
    "/mnt/package",
    "/mnt/packages",
    "/mnt/host-mount",
    "/mnt/host-mounts",
];
#[cfg(test)]
pub(crate) use context::test_execution_binding;
pub use context::{
    ToolContext, ToolExecutionAdapter, ToolExecutionAuthority, ToolExecutionBinding,
    ToolExecutionObservations, ToolSecretResolver,
};
pub use registry::{
    Tool, ToolProcessInvocation, ToolProcessOutcome, ToolProcessRunner, ToolRegistry, ToolResult,
};
pub use reified_namespace::{
    DEFAULT_PRIMARY_MOUNT_NAMESPACE_PATH, DEFAULT_SCRATCH_TMP_NAMESPACE_PATH,
    LinuxReifiedNamespaceRunner, ReifiedExecutionSubstrateMount, ReifiedHostMount,
    ReifiedMountAccess, ReifiedMountDeclaration, ReifiedMountSource, ReifiedNamespaceCommandSpec,
    ReifiedNamespacePlan, ReifiedNamespacePlanError, ReifiedNamespacePlanInput,
    ReifiedNamespaceRunError, ReifiedNamespaceRunner, ReifiedScratchTmpMount, ReifiedSecretMask,
    ReifiedSecretMaskKind, default_execution_substrate,
};
pub use sandbox::{
    ExecResult, NetworkPosture, OutputProgressCallback, PROTECTED_SUBPATHS, Sandbox,
    SandboxHostMount, SandboxSpec, git_subcommand, normalize_shell_line_continuations,
};
pub(crate) use sandbox::{parse_standalone_cd, review_command};
#[cfg(target_os = "linux")]
pub use sandbox_backend::apply_codemode_worker_landlock;
pub use sandbox_backend::{
    LandlockFsPlan, LinuxReificationCapability, LinuxReificationCapabilityReport,
    LinuxReificationStatus, LinuxReifiedNamespaceBackendReadiness, MAX_LAYER2_SCAN_ENTRIES,
    SandboxBackendKind, active_backend_name, active_backend_path_mode,
    codemode_confinement_available, codemode_worker_seatbelt_profile, confines_network,
    detect_backend, detect_projection_backend, linux_reified_namespace_backend_readiness,
    os_backend_active, plan_landlock_fs_anchored, preferred_linux_backend_with_reification,
    preferred_linux_backend_with_reification_and_runner, probe_linux_reification, seatbelt_profile,
};

/// Even a malformed guest request must bypass native shell shortcuts and retries.
pub fn requests_guest_execution(args: &serde_json::Value) -> bool {
    args.get("isolation").is_some() || args.get("inputs").is_some()
}
