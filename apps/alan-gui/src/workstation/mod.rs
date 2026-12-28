//! Local Persistent VM Workstation state, placement switching, and lifecycle orchestration
//! (`ADR-0073` Phase B, Task 3.1).
//!
//! Keeps `apps/alan-gui` strictly dependency-light (linking only `alan-ap`, `alan-shell`, and
//! `alan-agent-protocol`): all VM lifecycle and snapshot commands execute through cancellable
//! async subprocess calls to `alan workstation ... --json` with request-ID correlation, and
//! live attachment reuses the standard `aP` `discovery::inspect_live` + `Store::attach` path.

pub mod cli;
mod store;
#[cfg(test)]
mod tests;

use std::path::PathBuf;

use nsh_ui_sdk::{AgentChoice, AgentItem};
use serde::{Deserialize, Serialize};

pub use cli::{
    RealWorkstationCliRunner, WorkstationCancelToken, WorkstationCliRequest, WorkstationCliRunner,
};
pub use store::WorkstationRuntimeHandles;

/// Default Local VM Workstation name inside System Store.
pub const DEFAULT_WORKSTATION_NAME: &str = "default";
/// Default sparse virtual disk capacity in GiB.
pub const DEFAULT_DISK_SIZE_GIB: u64 = 20;
/// Default guest virtual CPU count.
pub const DEFAULT_VM_CPUS: u8 = 2;
/// Default guest memory in MiB.
pub const DEFAULT_VM_MEMORY_MIB: u32 = 2048;

/// User-selected Workstation placement mode (`ADR-0073` Task 3.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkstationPlacement {
    /// Zero-overhead local native Host (`alan host serve`) with Secret Guard + Sandboxed Workstreams.
    #[default]
    LocalHostNative,
    /// Persistent dual-volume Local VM Workstation (`apple/container` on macOS or KVM on Linux).
    LocalVm,
}

impl WorkstationPlacement {
    pub const ALL: [Self; 2] = [Self::LocalHostNative, Self::LocalVm];

    pub const fn label(self) -> &'static str {
        match self {
            Self::LocalHostNative => "Local Host-Native",
            Self::LocalVm => "Local VM Workstation",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::LocalHostNative => "Host-Native",
            Self::LocalVm => "Local VM",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::LocalHostNative => {
                "Zero-overhead native workstation protected by Two-Layer Secret Guard and Sandboxed Workstreams."
            }
            Self::LocalVm => {
                "Isolated persistent Linux VM with snapshottable private disk and optional Secret-Guard-filtered RO host projection."
            }
        }
    }
}

impl AgentChoice for WorkstationPlacement {
    fn to_wire(&self) -> &'static str {
        match self {
            Self::LocalHostNative => "local_host_native",
            Self::LocalVm => "local_vm",
        }
    }

    fn from_wire(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "local_host_native" | "local-host-native" | "host_native" | "host" | "native" => {
                Some(Self::LocalHostNative)
            }
            "local_vm" | "local-vm" | "vm" => Some(Self::LocalVm),
            _ => None,
        }
    }

    fn agent_items() -> Vec<AgentItem> {
        vec![
            AgentItem::new("local_host_native", "Local Host-Native"),
            AgentItem::new("local_vm", "Local VM Workstation"),
        ]
    }
}

/// Mirror of `alan_os_host::workstation_vm::WorkstationLifecycleState`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkstationLifecycleState {
    #[default]
    Stopped,
    Running,
}

impl WorkstationLifecycleState {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Stopped => "Stopped",
            Self::Running => "Running",
        }
    }

    pub const fn wire(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Running => "running",
        }
    }
}

/// Mirror of `alan_os_host::workstation_vm::VmBackendKind`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VmBackendKind {
    AppleContainer,
    LibkrunKvm,
    Simulated,
    #[default]
    Unavailable,
}

impl VmBackendKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::AppleContainer => "Apple Container (Virtualization.framework)",
            Self::LibkrunKvm => "Linux KVM (libkrun)",
            Self::Simulated => "Simulated VM Substrate",
            Self::Unavailable => "Unavailable",
        }
    }

    pub const fn wire(self) -> &'static str {
        match self {
            Self::AppleContainer => "apple_container",
            Self::LibkrunKvm => "libkrun_kvm",
            Self::Simulated => "simulated",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Mirror of `alan_os_host::workstation_vm::DiskCloneBacking`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiskCloneBacking {
    ApfsClonefile,
    LinuxFiclone,
    #[default]
    SparseCopy,
}

impl DiskCloneBacking {
    pub const fn label(self) -> &'static str {
        match self {
            Self::ApfsClonefile => "APFS CoW",
            Self::LinuxFiclone => "Linux FICLONE",
            Self::SparseCopy => "Sparse copy",
        }
    }
}

/// Mirror of `alan_os_host::workstation_vm::WorkstationSnapshotRecord`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkstationSnapshotRecord {
    pub id: String,
    #[serde(default)]
    pub created_at_ms: u128,
    #[serde(default)]
    pub backing: DiskCloneBacking,
    #[serde(default)]
    pub disk_image_logical_bytes: u64,
    #[serde(default)]
    pub disk_image_allocated_bytes: u64,
    #[serde(default)]
    pub personal_data_bytes: u64,
    #[serde(default)]
    pub personal_file_count: usize,
    #[serde(default)]
    pub note: Option<String>,
}

/// Mirror of `alan_os_host::workstation_vm::WorkstationStatus` from `alan workstation status --json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkstationStatusReport {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub placement: WorkstationPlacement,
    #[serde(default)]
    pub backend: VmBackendKind,
    #[serde(default)]
    pub backend_available: bool,
    #[serde(default)]
    pub backend_detail: String,
    #[serde(default)]
    pub state: WorkstationLifecycleState,
    #[serde(default)]
    pub provisioned: bool,
    #[serde(default)]
    pub disk_notice: Option<String>,
    #[serde(default)]
    pub vm_id: String,
    #[serde(default)]
    pub boot_id: Option<String>,
    #[serde(default)]
    pub host_pid: Option<u32>,
    #[serde(default)]
    pub endpoint_dir: Option<PathBuf>,
    #[serde(default)]
    pub socket: Option<PathBuf>,
    #[serde(default)]
    pub disk_dir: PathBuf,
    #[serde(default)]
    pub disk_image_logical_bytes: u64,
    #[serde(default)]
    pub disk_image_allocated_bytes: u64,
    #[serde(default)]
    pub personal_data_bytes: u64,
    #[serde(default)]
    pub personal_file_count: usize,
    #[serde(default)]
    pub host_projection_enabled: bool,
    #[serde(default)]
    pub host_projection_mount: Option<String>,
    #[serde(default)]
    pub snapshots: Vec<WorkstationSnapshotRecord>,
    #[serde(default)]
    pub last_snapshot: Option<String>,
}

/// Active async CLI operation tracked for UI feedback and cancellation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkstationOperation {
    RefreshStatus,
    Boot,
    Stop,
    Snapshot,
    Rollback,
    Reset,
}

impl WorkstationOperation {
    pub const fn label(self) -> &'static str {
        match self {
            Self::RefreshStatus => "Checking VM status…",
            Self::Boot => "Booting Local VM…",
            Self::Stop => "Stopping Local VM…",
            Self::Snapshot => "Creating snapshot…",
            Self::Rollback => "Rolling back snapshot…",
            Self::Reset => "Resetting VM disk…",
        }
    }

    pub const fn wire(self) -> &'static str {
        match self {
            Self::RefreshStatus => "status",
            Self::Boot => "boot",
            Self::Stop => "stop",
            Self::Snapshot => "snapshot",
            Self::Rollback => "rollback",
            Self::Reset => "reset",
        }
    }

    /// True for lifecycle or disk mutations that must never be silently killed by a status refresh.
    pub const fn is_mutating(self) -> bool {
        !matches!(self, Self::RefreshStatus)
    }
}

/// In-flight CLI operation tied to a monotonic `request_id`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkstationInFlight {
    pub request_id: u64,
    pub op: WorkstationOperation,
}

/// Outcome of switching placement between Local Host-Native and Local VM Workstation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlacementSelectionOutcome {
    Selected(WorkstationPlacement),
    /// Local VM was selected while the substrate is unavailable; placement stays `LocalVm`
    /// (fail-closed, never silently downgrades to Host-Native) with actionable remediation.
    FailClosedUnavailable(String),
}

/// UI-thread projection of Workstation placement, live VM substrate/disk/snapshots, and async ops.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkstationState {
    pub placement: WorkstationPlacement,
    pub workstation_name: String,
    pub disk_size_gib: u64,
    pub cpus: u8,
    pub memory_mib: u32,
    pub host_root_draft: String,
    pub network_enabled: bool,
    pub snapshot_id_draft: String,
    pub snapshot_note_draft: String,
    pub reset_purge_snapshots: bool,
    pub status: Option<WorkstationStatusReport>,
    pub known_boot_ids: Vec<String>,
    pub in_flight: Option<WorkstationInFlight>,
    pub active_request_id: u64,
    pub last_error: Option<String>,
    pub last_notice: Option<String>,
}

impl Default for WorkstationState {
    fn default() -> Self {
        Self {
            placement: WorkstationPlacement::LocalHostNative,
            workstation_name: DEFAULT_WORKSTATION_NAME.to_string(),
            disk_size_gib: DEFAULT_DISK_SIZE_GIB,
            cpus: DEFAULT_VM_CPUS,
            memory_mib: DEFAULT_VM_MEMORY_MIB,
            host_root_draft: String::new(),
            network_enabled: false,
            snapshot_id_draft: String::new(),
            snapshot_note_draft: String::new(),
            reset_purge_snapshots: false,
            status: None,
            known_boot_ids: Vec::new(),
            in_flight: None,
            active_request_id: 0,
            last_error: None,
            last_notice: None,
        }
    }
}

impl WorkstationState {
    /// Restore saved placement preference from `GuiPrefs`.
    pub fn apply_saved_prefs(&mut self, placement: Option<&str>, name: Option<&str>) {
        if let Some(parsed) = placement.and_then(WorkstationPlacement::from_wire) {
            self.placement = parsed;
        }
        if let Some(valid) = name.and_then(|n| validate_identifier("workstation name", n).ok()) {
            self.workstation_name = valid;
        }
    }

    pub fn is_busy(&self) -> bool {
        self.in_flight.is_some()
    }

    pub fn mutating_in_flight(&self) -> Option<WorkstationOperation> {
        self.in_flight.map(|f| f.op).filter(|op| op.is_mutating())
    }

    pub fn is_vm_running(&self) -> bool {
        self.status
            .as_ref()
            .is_some_and(|s| s.state == WorkstationLifecycleState::Running)
    }

    pub fn is_substrate_unavailable(&self) -> bool {
        self.status.as_ref().is_some_and(|s| !s.backend_available)
    }

    /// True when the user explicitly chose Local VM Workstation while the substrate is unavailable.
    pub fn is_fail_closed_blocked(&self) -> bool {
        self.placement == WorkstationPlacement::LocalVm && self.is_substrate_unavailable()
    }

    /// Actionable fail-closed explanation whenever Local VM is unavailable.
    pub fn unavailable_remediation(&self) -> String {
        let detail = self
            .status
            .as_ref()
            .map(|s| s.backend_detail.trim())
            .filter(|d| !d.is_empty())
            .unwrap_or("Local VM virtualization substrate was not detected on this machine.");
        format!(
            "Local VM Workstation is unavailable ({detail}). Alan will not silently downgrade to Local Host-Native while Local VM is selected; install/enable the VM substrate or explicitly switch back to Local Host-Native."
        )
    }

    /// Switch selected placement. Never silently downgrades `LocalVm` when the VM substrate is
    /// unavailable; instead preserves `LocalVm` and surfaces a fail-closed actionable error.
    pub fn select_placement(&mut self, next: WorkstationPlacement) -> PlacementSelectionOutcome {
        self.placement = next;
        match next {
            WorkstationPlacement::LocalHostNative => {
                self.last_error = None;
                self.last_notice = Some("Switched placement to Local Host-Native.".to_string());
                PlacementSelectionOutcome::Selected(next)
            }
            WorkstationPlacement::LocalVm => {
                if self.is_substrate_unavailable() {
                    let msg = self.unavailable_remediation();
                    self.last_error = Some(msg.clone());
                    self.last_notice = None;
                    PlacementSelectionOutcome::FailClosedUnavailable(msg)
                } else {
                    self.last_error = None;
                    self.last_notice = Some("Selected Local VM Workstation placement.".to_string());
                    PlacementSelectionOutcome::Selected(next)
                }
            }
        }
    }

    /// Validate that a VM boot can proceed (fail closed if substrate is unavailable or VM is live).
    pub fn validate_boot(&self) -> Result<String, String> {
        let name = validate_identifier("workstation name", &self.workstation_name)?;
        if let Some(status) = &self.status {
            if !status.backend_available {
                return Err(self.unavailable_remediation());
            }
            if status.state == WorkstationLifecycleState::Running {
                return Err(format!("Local VM Workstation `{name}` is already running."));
            }
        }
        Ok(name)
    }

    /// Validate an offline storage mutation (`snapshot`, `rollback`, `reset`).
    pub fn validate_offline_mutation(&self, action: &str) -> Result<String, String> {
        let name = validate_identifier("workstation name", &self.workstation_name)?;
        if self.is_vm_running() {
            return Err(format!(
                "Stop Local VM Workstation `{name}` before running {action}."
            ));
        }
        Ok(name)
    }

    /// Reserve a fresh monotonic `request_id` for a new async CLI operation.
    pub fn begin_operation(&mut self, op: WorkstationOperation) -> u64 {
        self.active_request_id = self.active_request_id.wrapping_add(1).max(1);
        let id = self.active_request_id;
        self.in_flight = Some(WorkstationInFlight { request_id: id, op });
        if op != WorkstationOperation::RefreshStatus {
            self.last_error = None;
            self.last_notice = None;
        }
        id
    }

    pub fn is_request_current(&self, request_id: u64) -> bool {
        request_id == self.active_request_id
            && self
                .in_flight
                .is_some_and(|flight| flight.request_id == request_id)
    }

    /// Cancel the in-flight operation and invalidate its `request_id` so any late completion
    /// is discarded cleanly.
    pub fn cancel_in_flight(&mut self) -> bool {
        if self.in_flight.is_none() {
            return false;
        }
        self.active_request_id = self.active_request_id.wrapping_add(1).max(1);
        self.in_flight = None;
        self.last_notice = Some("Cancelled workstation operation.".to_string());
        true
    }

    /// Record a `boot_id` known to belong to this Local VM Workstation so
    /// retained tiles stay classified as Local VM across stops and reboots.
    pub fn remember_boot_id(&mut self, boot_id: impl Into<String>) {
        let boot_id = boot_id.into();
        if !boot_id.is_empty() && !self.known_boot_ids.iter().any(|b| b == &boot_id) {
            self.known_boot_ids.push(boot_id);
        }
    }

    /// True if `boot_id` is either the live VM boot or any previously observed VM boot.
    pub fn owns_boot(&self, boot_id: &str) -> bool {
        !boot_id.is_empty()
            && (self.status.as_ref().and_then(|s| s.boot_id.as_deref()) == Some(boot_id)
                || self.known_boot_ids.iter().any(|b| b == boot_id))
    }

    /// Apply a completed `status`/`boot`/`stop`/`rollback`/`reset` response only if `request_id`
    /// matches the currently active operation. Returns `false` if stale and discarded.
    pub fn apply_status_response(
        &mut self,
        request_id: u64,
        op: WorkstationOperation,
        result: Result<WorkstationStatusReport, String>,
    ) -> bool {
        if !self.is_request_current(request_id) {
            return false;
        }
        self.in_flight = None;
        match result {
            Ok(status) => {
                if let Some(prev_boot) = self.status.as_ref().and_then(|s| s.boot_id.clone()) {
                    self.remember_boot_id(prev_boot);
                }
                if let Some(next_boot) = status.boot_id.clone() {
                    self.remember_boot_id(next_boot);
                }
                let unavailable = !status.backend_available;
                self.status = Some(status);
                if self.placement == WorkstationPlacement::LocalVm && unavailable {
                    self.last_error = Some(self.unavailable_remediation());
                } else {
                    self.last_error = None;
                }
                self.last_notice = match op {
                    WorkstationOperation::RefreshStatus => self.last_notice.clone(),
                    WorkstationOperation::Boot => {
                        Some("Local VM Workstation booted and ready for aP attach.".to_string())
                    }
                    WorkstationOperation::Stop => {
                        Some("Local VM Workstation stopped cleanly.".to_string())
                    }
                    WorkstationOperation::Rollback => {
                        Some("Rolled back Local VM Workstation to snapshot.".to_string())
                    }
                    WorkstationOperation::Reset => {
                        Some("Reset Local VM Workstation private disk.".to_string())
                    }
                    WorkstationOperation::Snapshot => self.last_notice.clone(),
                };
            }
            Err(err) => {
                self.last_error = Some(err);
            }
        }
        true
    }

    /// Apply a completed `snapshot` response only if `request_id` matches the active operation.
    pub fn apply_snapshot_response(
        &mut self,
        request_id: u64,
        result: Result<WorkstationSnapshotRecord, String>,
    ) -> bool {
        if !self.is_request_current(request_id) {
            return false;
        }
        self.in_flight = None;
        match result {
            Ok(record) => {
                let id = record.id.clone();
                if let Some(status) = self.status.as_mut() {
                    status.snapshots.retain(|s| s.id != record.id);
                    status.snapshots.push(record);
                    status.last_snapshot = Some(id.clone());
                }
                self.snapshot_id_draft.clear();
                self.snapshot_note_draft.clear();
                self.last_error = None;
                self.last_notice = Some(format!("Created snapshot `{id}`."));
            }
            Err(err) => {
                self.last_error = Some(err);
            }
        }
        true
    }
}

/// Validate a workstation name or snapshot identifier (`[a-zA-Z0-9][a-zA-Z0-9_-]*`, 1..=64 chars).
pub fn validate_identifier(kind: &str, raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("{kind} cannot be empty"));
    }
    if trimmed.len() > 64 {
        return Err(format!("{kind} must be 64 characters or fewer"));
    }
    if trimmed.starts_with('-') {
        return Err(format!("{kind} `{trimmed}` cannot start with `-`"));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(format!(
            "{kind} `{trimmed}` may contain only ASCII letters, digits, `-`, and `_`"
        ));
    }
    Ok(trimmed.to_string())
}

/// Format byte sizes compactly for disk usage and snapshot readouts.
pub fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * KIB;
    const GIB: u64 = 1024 * MIB;
    if bytes >= GIB {
        format!("{:.1} GiB", bytes as f64 / GIB as f64)
    } else if bytes >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB as f64)
    } else if bytes >= KIB {
        format!("{:.1} KiB", bytes as f64 / KIB as f64)
    } else {
        format!("{bytes} B")
    }
}
