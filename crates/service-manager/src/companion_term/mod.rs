//! Plan 9-style Owner Companion reverse terminal projection (`/mnt/term`, ADR-0073 §3).
//!
//! Preserves M4's strict lease-only isolation for ordinary remote peer `/mnt/term/<name>`
//! exports while providing an opt-in, human-present **Owner Companion `/mnt/term`** tree
//! mounted exclusively inside `Personal` Root's namespace over either:
//! - local Unix sockets (Phase B Local VM Workstation / local `Alan.app` attachments), or
//! - ADR-0072 Iroh QUIC connections (dedicated remote Mac Workstation attachments by an
//!   authorized `PeerRole::OwnerCompanion` device).
//!
//! Tree surface:
//! - `/mnt/term/status` — tier, active lease expiry, overlay state, TCC permissions
//! - Tier 1 (read-only): `/mnt/term/selection` and `/mnt/term/screen`
//! - Tier 2 (per-app allowlist + TCC + visible overlay): `/mnt/term/ui/<app>/{meta.json,snapshot,act,ctl}`
//!
//! Raw primary-Mac shell, ambient `$HOME`, and primary-Mac credentials are structurally
//! prohibited on both client (`CompanionTermFs`) and server (`CompanionTermBoundary`).

mod boundary;
mod export;
mod manager;
mod term_fs;
#[cfg(test)]
mod tests;
mod types;

pub use boundary::{CompanionTermBoundary, validate_companion_path};
pub use export::{CompanionActivityRefresher, CompanionExportHandle, spawn_companion_export};
pub use manager::{ActiveCompanionMountHandle, OwnerCompanionManager};
pub use term_fs::CompanionTermFs;
pub use types::{
    COMPANION_TERM_MOUNT_PATH, CompanionMountRequest, CompanionMountSpec, CompanionMountStatus,
    CompanionRevocationReason, CompanionSelectionSnapshot, CompanionTccPermissions,
    CompanionTermConfig, CompanionTermStatus, CompanionTier, CompanionTransportKind,
    DEFAULT_COMPANION_IDLE_TIMEOUT, MAX_COMPANION_IDLE_TIMEOUT, MIN_COMPANION_IDLE_TIMEOUT,
    is_prohibited_companion_app,
};
