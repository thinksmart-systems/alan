//! Alan OS Service Manager and the mandatory system services it supervises.
//!
//! Alan OS Host creates the Kernel and starts one [`ServiceManager`] Process.
//! This crate owns every later system Process, Boot Unit state, readiness,
//! supervision, local entry, Host Mount grants, Connection metadata, and
//! Package Service lifecycle.

mod agent_runtime;
pub use agent_runtime::{recorded_project_question, recorded_project_reply};
mod agent_work;
mod boot_unit;
pub mod browserfs;
pub mod catalog;
pub mod companion_term;
mod connection;
mod connection_profile;
mod control_fs;
pub mod desktopfs;
mod fileserver_service;
pub(crate) mod fileserver_util;
mod flat_fs;
pub mod gdrivefs;
pub mod githubfs;
mod host_mount;
mod local_entry;
pub mod manpages;
pub mod mcpfs;
mod metrics;
mod package;
mod process_launch;
mod process_runner;
mod process_spawn;
mod quartermaster;
pub mod remote_access;
mod runtime;
mod service_credentials;
mod supervised_handle;
pub mod sysfs;
mod temporary_store;

pub use alan_llm::routing::{ProtocolDriver, ProviderPreset};
pub use alan_llmfs::PoolStrategy;
pub use boot_unit::{
    BootDescriptor, BootManifest, BootMount, BootUnit, MountAccess, RestartPolicy,
    SupervisionStrategy,
};
pub use catalog::{
    CatalogBootUnitEntry, CatalogFileserverEntry, CatalogFileserversDocument,
    CatalogInstalledPackageEntry, CatalogPackageCapabilityEntry, CatalogPackagesDocument,
    CatalogReposDocument, CatalogRepositoryEntry, CatalogService, CatalogServicesDocument,
    CatalogSummary, CatalogWorkstationStatus, CatalogWorkstreamEntry, CatalogWorkstreamsDocument,
    MOUNT_PATH as CATALOG_MOUNT_PATH, ResolvedWorkstationTarget,
};
pub use companion_term::{
    ActiveCompanionMountHandle, COMPANION_TERM_MOUNT_PATH, CompanionActivityRefresher,
    CompanionExportHandle, CompanionMountRequest, CompanionMountSpec, CompanionMountStatus,
    CompanionRevocationReason, CompanionSelectionSnapshot, CompanionTccPermissions,
    CompanionTermBoundary, CompanionTermConfig, CompanionTermFs, CompanionTermStatus,
    CompanionTier, CompanionTransportKind, DEFAULT_COMPANION_IDLE_TIMEOUT,
    MAX_COMPANION_IDLE_TIMEOUT, MIN_COMPANION_IDLE_TIMEOUT, OwnerCompanionManager,
    is_prohibited_companion_app, spawn_companion_export, validate_companion_path,
};
pub use connection::billing::{BILLING_CREDENTIAL_ID_SETTING, default_billing_credential_id};
pub use connection::quota::{
    probe_and_persist_account_quotas, probe_and_persist_account_quotas_with_managed_auth,
    probe_and_persist_stale_account_quotas,
};
pub use connection::store::{
    AffinityDoc, ConnectionStoreInspection, CooldownRecord, PoolAffinityDoc, PoolCandidate,
    PoolFile, RoleTarget, RolesFile,
};
pub use connection::usage_ledger::{AccountUsageLedger, UsageDayBucket, UsageLedgerDoc};
pub use connection::{
    ConnectionService, NativeConnectionAction, NativeConnectionRequest, NativeConnectionResponse,
    catalog_cache::cached_models_for_connections, provider_packages,
};
pub use connection_profile::{
    ConnectionCredential, ConnectionProfile, ConnectionStoreBindings, ConnectionsFile,
    CredentialKind, ProviderDescriptor, ResolvedConnectionProfile, default_credential_backend,
    first_party_provider_catalog, normalize_profile_settings, provider_catalog,
    sanitize_identifier, validate_profile_settings,
};
pub use control_fs::{
    ManagerState, RestartDecision, ServiceManagerFs, SystemStatus, UnitSnapshot, UnitStatus,
};
pub use fileserver_service::{FileserverLaunchGrant, FileserverManager, FileserverStatus};
pub use host_mount::{
    CatalogWorkstationRepoHint, GuestProjection, GuestProjectionGuard, HostMountAccess,
    HostMountExport, HostMountExportAdapter, HostMountGrantRecord, HostMountRequest,
    HostMountService, HostMountStatus, HostMountToolProjection, JIT_RO_LEASE_PROVENANCE,
    PackageScriptProjection, ProcessLaunchOrigin, SecretReadOverrideRequest,
    UnavailableHostMountExportAdapter, WORKSTATION_GRANT_ID, WORKSTATION_GRANT_LABEL,
    WORKSTATION_GRANT_PROVENANCE, WORKSTATION_MOUNT_PATH,
};
pub use local_entry::LocalEntryService;
pub use package::{
    CapabilityDiff, CredentialProbe, DEFAULT_REMOTE_ARTIFACT_MAX_BYTES, DEFAULT_REMOTE_MAX_FILES,
    DEFAULT_REMOTE_METADATA_MAX_BYTES, DEFAULT_REMOTE_TIMEOUT_SECS, FileserverGrantDir,
    FileserverMountAccess, FileserverPackageExport, FileserverTransportSpec, ManualFileDiff,
    McpPackageExport, McpTransportSpec, OFFICIAL_TAP_ALIAS, OFFICIAL_TAP_DEFAULT_URL,
    PackageCapabilityBill, PackageCatalog, PackageCommand, PackageCommandResult, PackageEvent,
    PackageEventKind, PackageExport, PackageFacets, PackageFs, PackageItemCommand, PackageKind,
    PackageLockDoc, PackageLockEntry, PackageManifestDoc, PackageProvenance, PackageRecord,
    PackageReferenceLease, PackageRiskFlag, PackageService, PackageSnapshot, PackageSnapshotEntry,
    PackageState, PackageStatusDoc, PackageSyncEntry, ParsedPackageRef, ProviderAuthMode,
    ProviderPackageExport, RemoteFetchLimits, RemoteFetcher, RequiredSecretBill,
    RequiredSecretKind, RootActivationOptions, RootBindingMode, RootFileserverActivation,
    RootPackageBinding, RunnerPinningNote, SecretReadiness, ServicePackageExport, ServiceProtocol,
    ServiceTransportSpec, StagedPackageReview, StagedRequester, StagedReviewKind,
    TapAttestationRef, TapIndexDoc, TapMetaDoc, TapSearchHit, TapStatusDoc, TapTargetEntry,
    TapTargetSummary, ToolPackageExport, canonical_mcp_id, compute_capability_diff,
    compute_package_tree_sha256, diff_manual_trees, parse_package_ref, requested_access_for_facets,
    snapshots_from_mcp_json, snapshots_from_mcp_json_with_pins, tuf, validate_fileserver_grant_dir,
    validate_fileserver_grant_dir_for_env, validate_manual_text_hygiene, validate_package_id,
    validate_package_store_for_migration, validate_tap_alias,
};
pub use process_launch::ProcessLaunchContext;
pub use quartermaster::{
    CLI_IMPORT_MOUNT_PATH, QuartermasterCommandResult, run_q_command_with_package_service,
};
pub use remote_access::{
    PeerRole, REMOTE_ACCESS_EXECUTABLE, REVERSE_EXPORT_MOUNT_PREFIX, RemoteAccessConfig,
    RemoteAccessService, RemoteBootstrapRequest, RemoteHandoffReceipt, RemoteLeaseMetadata,
    RemoteLeaseStatus, RemoteNamespaceAttachment, RemotePeerProvenance, RemoteRevocationSignal,
    RemoteTransportRevocationHook, ReverseExportAccess, ReverseExportMount, RevocationReport,
    validate_export_name,
};
pub use runtime::{
    BOOT_ID_PATH, BOOT_STATE_PATH, InputShadowSelection, LlmClientFactory, ServiceManager,
    ServiceManagerConfig, SessionHandle, SessionLaunchOptions, prepare_fileserver_launch_grant,
};
pub use supervised_handle::SupervisedHandle;
