//! Alan OS Host: one independent system instance per Alan invocation.
//!
//! This crate owns platform lifetime, boot identity, System/Host Store paths,
//! native adapters, and local aP attachment. Alan OS service lifecycle belongs
//! to `alan-service-manager`.

mod boot;
pub mod cow_workspaces;
pub mod credential_backend;
pub mod embed;
pub mod host_mounts;
pub mod installation;
#[cfg(any(target_os = "linux", all(unix, test)))]
pub mod krun;
mod legacy_connections;
mod local;
pub mod macos_nfs_reification;
mod one_shot;
pub mod paths;
pub mod remote_fetcher;
pub mod remote_iroh;
pub mod reset;
mod secret_store;
pub mod workstation_vm;

pub use alan_service_manager::{
    CATALOG_MOUNT_PATH, COMPANION_TERM_MOUNT_PATH, CompanionExportHandle, CompanionMountRequest,
    CompanionMountStatus, CompanionRevocationReason, CompanionSelectionSnapshot,
    CompanionTccPermissions, CompanionTermConfig, CompanionTermFs, CompanionTermStatus,
    CompanionTier, CompanionTransportKind, DEFAULT_COMPANION_IDLE_TIMEOUT, WORKSTATION_GRANT_ID,
    WORKSTATION_MOUNT_PATH,
};
pub use boot::HostBootConfig;
pub use cow_workspaces::{
    CloneFallbackPolicy, ConflictReason, CowArenaWorkspaceAdapter, CowBranchWorkspaceAdapter,
    CowHostRuntime, CowWorkspaceConfig, CowWorkspaceError, CowWorkspaceIsolationAdapter,
    CowWorkspaceManager, CowWorkspaceSummary, CreateWorkspaceOptions, DiffPathEntry, DiffSummary,
    ExitFlushReport, FileChangeKind, FlushedWorkspaceEvidence, GcReport, GitBranchExportReport,
    IntentProvenance, PatchExportReport, SyncBackReport, SyncConflict, WorkspaceBacking,
    WorkspaceRef,
};
pub use credential_backend::{
    CredentialBackend, CredentialBackendReport, CredentialState, CredentialTrustLevel,
    ENV_CREDENTIAL_BACKEND, ENV_CREDENTIAL_KEY_FILE, ENV_SYSTEMD_CREDS_BIN,
    ENV_SYSTEMD_CREDS_KEY_MODE, EnvelopeCredentialBackend, EnvelopeKeySource,
    LocalTomlCredentialBackend, SystemdCredsCredentialBackend, SystemdCredsKeyMode,
    select_credential_backend,
};
pub use embed::{
    AgentSessionHandle, ContentPart, EmbedEvent, EmbedEventStream, EmbeddedAlan, EmbeddedConfig,
    HookDecision, HostMountAccess, HostMountGrantRecord, InputIntent, InputMode, LlmSource,
    RootAgentClient, SessionOptions, SharedLlmProvider, StorageMode, SystemPromptMode,
    ToolPolicyHook,
};
pub use host_mounts::saved_grants::{
    SavedGitPushRule, SavedProjectGrantRecord, SavedProjectGrantStore,
};
pub use host_mounts::workstation::{WorkstationConfig, WorkstationReadRootConfig};
pub use legacy_connections::{
    ConnectionMigrationReport, LegacyConnectionPaths, migrate_legacy_connections,
};
pub use local::{
    AlanOsHost, AttachedNamespace, HostAlreadyRunning, HostCommandPlane, HostEndpointPaths,
    HostOwnerKind, HostProcessReference, HostProjectMount, HostReadiness, HostStatus,
    LocalAttachment, MountPeerRequest, OpenSessionRequest, OpenedSession, PEER_MOUNT_PREFIX,
    PeerMountRecord, ProjectMountRejected, RemoteReachabilityInfo, RemoteReachabilityStatus,
    ResumeSessionRequest, SessionMountSpec, UnsupportedProcesslessAttachment, request_host_stop,
    run_host_process,
};
pub use macos_nfs_reification::{
    NfsLoopbackServer, NfsServerConfig, NfsService, ReifiedMountGcReport, ReifiedMountHandle,
    ReifiedMountManager, gc_stale_reified_mounts, mount_nfs_options,
};
pub use one_shot::{account_models, complete_one_shot_prompt};
pub use paths::{AgentRuntimeStorePaths, HostStorePaths, SystemStorePaths};
pub use remote_fetcher::{ConfinedFetchLimits, ConfinedRemoteFetcher};
pub use reset::{ResetReport, ResetScope, reset_alan_stores};
pub use secret_store::{EphemeralAdcFile, SecretStore, apply_profile_to_config};
