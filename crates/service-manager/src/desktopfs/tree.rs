//! Internal fid table, namespace node tree, pending Yield store, and serialization helpers
//! for [`super::DesktopFs`].

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use alan_ap::{ErrorCode, Fid, FileKind, Offset, OpenMode, Qid, VersionTable};
use chrono::Utc;
use tokio::sync::{Mutex, watch};

pub(super) use crate::fileserver_util::{encode_pretty_json, join_lines, slice_bytes};

use super::DesktopFs;
use super::platform::DesktopPlatform;
use super::policy::{AppAllowlist, normalize_app_key};
use super::types::{
    DesktopActionReceipt, DesktopAppDriver, DesktopFsConfig, DesktopPoint, DesktopStatusSnapshot,
    DesktopYieldKind, DesktopYieldRequirement, MAX_ACT_BYTES, MAX_CTL_BYTES, OverlayState,
    SecureInputState, TakeoverController, TakeoverState, TrustedOverlayWindow,
};

pub(super) const MAX_PENDING_YIELDS: usize = 64;
pub(super) const MAX_APPROVED_YIELDS: usize = 64;

/// Drop-safe RAII guard ensuring `active_actuations` and click-through `overlay.visible`
/// never leak even if an actuation future is dropped or timed out mid-await.
pub(super) struct ActuationOverlayGuard {
    state: Arc<Mutex<FsState>>,
    platform: Arc<dyn DesktopPlatform>,
    overlay_tx: watch::Sender<OverlayState>,
    takeover: TakeoverController,
    active_actuations: Arc<AtomicUsize>,
    active: bool,
}

impl ActuationOverlayGuard {
    pub(super) fn arm(fs: &DesktopFs, active_actuations: Arc<AtomicUsize>) -> Self {
        Self {
            state: Arc::clone(&fs.state),
            platform: Arc::clone(&fs.platform),
            overlay_tx: fs.overlay_tx.clone(),
            takeover: fs.takeover.clone(),
            active_actuations,
            active: true,
        }
    }

    pub(super) async fn finish(mut self) {
        self.active = false;
        let ended = self
            .state
            .lock()
            .await
            .end_actuation_overlay(self.takeover.is_active());
        self.overlay_tx.send_replace(ended.clone());
        let _ = self.platform.sync_overlay(&ended).await;
    }
}

impl Drop for ActuationOverlayGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let takeover_active = self.takeover.is_active();
        if let Ok(mut guard) = self.state.try_lock() {
            let ended = guard.end_actuation_overlay(takeover_active);
            self.overlay_tx.send_replace(ended.clone());
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let platform = Arc::clone(&self.platform);
                handle.spawn(async move {
                    let _ = platform.sync_overlay(&ended).await;
                });
            }
            return;
        }
        // Fallback if state mutex was contended at drop time: only hide the overlay immediately
        // when no other concurrent actuation remains active (or Takeover is engaged), then finish
        // decrementing under the state mutex asynchronously.
        if self.active_actuations.load(Ordering::Acquire) <= 1 || takeover_active {
            let mut hidden = self.overlay_tx.borrow().clone();
            hidden.visible = false;
            hidden.click_through = true;
            hidden.active_app_id = None;
            hidden.active_action = None;
            hidden.cursor_target = None;
            hidden.generation = hidden.generation.saturating_add(1);
            self.overlay_tx.send_replace(hidden);
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let state = Arc::clone(&self.state);
            let platform = Arc::clone(&self.platform);
            let overlay_tx = self.overlay_tx.clone();
            let takeover = self.takeover.clone();
            handle.spawn(async move {
                let ended = state
                    .lock()
                    .await
                    .end_actuation_overlay(takeover.is_active());
                overlay_tx.send_replace(ended.clone());
                let _ = platform.sync_overlay(&ended).await;
            });
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Node {
    Root,
    Status,
    Ctl,
    WindowsDir,
    WindowInfo(u64),
    Screen,
    AppsDir,
    AppDir(String),
    AppMeta(String),
    AppSnapshot(String),
    AppAct(String),
    AppCtl(String),
}

impl Node {
    pub(super) fn static_bytes(&self) -> Option<&'static [u8]> {
        match self {
            Node::Root => Some(b"status\nctl\nwindows\nscreen\napps"),
            Node::Ctl => Some(b"refresh\ntakeover [reason]\ncancel\ndisallow <app_id>\ntaint\n"),
            Node::AppDir(_) => Some(b"meta.json\nsnapshot\nact\nctl"),
            Node::AppCtl(_) => Some(b"refresh\nfocus\ncancel\n"),
            _ => None,
        }
    }

    pub(super) fn is_writable(&self, read_only: bool) -> bool {
        if read_only {
            return false;
        }
        matches!(self, Node::Ctl | Node::AppAct(_) | Node::AppCtl(_))
    }

    pub(super) fn max_write_bytes(&self) -> usize {
        match self {
            Node::AppAct(_) => MAX_ACT_BYTES,
            _ => MAX_CTL_BYTES,
        }
    }

    pub(super) fn is_live_capture(&self) -> bool {
        matches!(self, Node::Screen | Node::AppSnapshot(_))
    }

    pub(super) fn is_allowlist_scoped(&self) -> bool {
        matches!(
            self,
            Node::Screen
                | Node::WindowsDir
                | Node::WindowInfo(_)
                | Node::AppsDir
                | Node::AppDir(_)
                | Node::AppMeta(_)
                | Node::AppSnapshot(_)
                | Node::AppAct(_)
        )
    }
}

/// Revocation generation stamp captured when a fid's read snapshot was computed.
#[derive(Clone, Copy, Default)]
pub(super) struct CachedReadStamp {
    pub(super) takeover_gen: u64,
    pub(super) obs_gen: u64,
    pub(super) os_obs_gen: u64,
    pub(super) allow_gen: u64,
    pub(super) is_nsh_semantic: bool,
}

pub(super) struct DesktopFid {
    pub(super) node: Node,
    pub(super) mode: Option<OpenMode>,
    pub(super) write_buf: Vec<u8>,
    pub(super) wrote: bool,
    pub(super) write_failed: bool,
    pub(super) read_snapshot: Option<Vec<u8>>,
    pub(super) read_revoked: bool,
    pub(super) read_stamp: CachedReadStamp,
}

impl DesktopFid {
    pub(super) fn at(node: Node) -> Self {
        Self {
            node,
            mode: None,
            write_buf: Vec::new(),
            wrote: false,
            write_failed: false,
            read_snapshot: None,
            read_revoked: false,
            read_stamp: CachedReadStamp::default(),
        }
    }

    pub(super) fn buffer_write(
        &mut self,
        offset: Offset,
        data: &[u8],
        max_bytes: usize,
    ) -> Result<u32, ErrorCode> {
        crate::fileserver_util::buffer_write(
            &mut self.write_buf,
            &mut self.wrote,
            &mut self.write_failed,
            offset,
            data,
            max_bytes,
        )
    }
}

/// Single-use human Yield approval record bound to one `(app_id, action_fingerprint)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ApprovedYieldGrant {
    pub(super) seq: u64,
    pub(super) app_key: String,
    pub(super) action_fingerprint: String,
    pub(super) kind: DesktopYieldKind,
    /// Server-held per-step `nsh-agent/0.3` confirmTokens injected only after Host `approve_yield`.
    pub(super) confirm_tokens: BTreeMap<usize, String>,
    /// Prior Yield gate kinds already satisfied for this exact `(app_key, action_fingerprint)`
    /// before the bridge requested a follow-up `ConfirmTokenRequired` confirmation.
    pub(super) satisfied_prior_kinds: Vec<DesktopYieldKind>,
}

/// Result of atomically claiming single-use Yield approval(s) for an action invocation.
#[derive(Debug, Default)]
pub(super) struct ClaimedActionApprovals {
    pub(super) prior_satisfied: Option<DesktopYieldKind>,
    pub(super) confirm_tokens: BTreeMap<usize, String>,
}

/// Parameters for registering a new pending human Yield requirement.
pub(super) struct PendingYieldDraft {
    pub(super) kind: DesktopYieldKind,
    pub(super) app_id: String,
    pub(super) bundle_id: Option<String>,
    pub(super) reason: String,
    pub(super) action_summary: String,
    pub(super) action_fingerprint: String,
    pub(super) confirm_tokens: BTreeMap<usize, String>,
    pub(super) satisfied_prior_kinds: Vec<DesktopYieldKind>,
}

pub(super) struct FsState {
    pub(super) read_only: bool,
    pub(super) allowlist: AppAllowlist,
    pub(super) allow_full_screen_capture: bool,
    pub(super) context_tainted: bool,
    pub(super) allow_unverified_secure_input: bool,
    pub(super) secure_input_state: SecureInputState,
    pub(super) secure_input_active: bool,
    pub(super) overlay: OverlayState,
    pub(super) trusted_overlay: Option<TrustedOverlayWindow>,
    pub(super) active_actuations: usize,
    pub(super) active_actuations_count: Arc<AtomicUsize>,
    pub(super) pending_yields: BTreeMap<String, DesktopYieldRequirement>,
    pub(super) pending_confirm_tokens: BTreeMap<String, BTreeMap<usize, String>>,
    pub(super) pending_satisfied_kinds: BTreeMap<String, Vec<DesktopYieldKind>>,
    pub(super) approved_yields: BTreeMap<String, ApprovedYieldGrant>,
    pub(super) last_receipts: BTreeMap<String, DesktopActionReceipt>,
    pub(super) nsh_bridges_discovered: Vec<String>,
    pub(super) last_error: Option<String>,
    pub(super) next_yield_seq: u64,
    pub(super) next_approved_seq: u64,
    pub(super) next_request_seq: u64,
    pub(super) snapshot_revision: u64,
    pub(super) observation_gen: u64,
    pub(super) os_capture_obs_gen: u64,
    pub(super) allowlist_gen: u64,
    versions: VersionTable,
    pub(super) fids: HashMap<Fid, DesktopFid>,
}

impl FsState {
    pub(super) fn new(config: DesktopFsConfig) -> Self {
        let mut allowlist = AppAllowlist::new();
        for app in config.allowlisted_apps {
            let _ = allowlist.insert(&app);
        }
        Self {
            read_only: config.read_only,
            allowlist,
            allow_full_screen_capture: config.allow_full_screen_capture,
            context_tainted: config.context_tainted,
            allow_unverified_secure_input: config.allow_unverified_secure_input,
            secure_input_state: SecureInputState::Inactive,
            secure_input_active: false,
            overlay: OverlayState {
                enabled: config.overlay_enabled,
                visible: false,
                click_through: true,
                suspended_for_secure_input: false,
                active_app_id: None,
                active_action: None,
                cursor_target: None,
                generation: 0,
            },
            trusted_overlay: None,
            active_actuations: 0,
            active_actuations_count: Arc::new(AtomicUsize::new(0)),
            pending_yields: BTreeMap::new(),
            pending_confirm_tokens: BTreeMap::new(),
            pending_satisfied_kinds: BTreeMap::new(),
            approved_yields: BTreeMap::new(),
            last_receipts: BTreeMap::new(),
            nsh_bridges_discovered: Vec::new(),
            last_error: None,
            next_yield_seq: 0,
            next_approved_seq: 0,
            next_request_seq: 0,
            snapshot_revision: 0,
            observation_gen: 0,
            os_capture_obs_gen: 0,
            allowlist_gen: 0,
            versions: VersionTable::new(),
            fids: HashMap::new(),
        }
    }

    pub(super) fn node_of(&self, fid: Fid) -> Result<Node, ErrorCode> {
        if fid == Fid::ROOT {
            return Ok(Node::Root);
        }
        self.fids
            .get(&fid)
            .map(|f| f.node.clone())
            .ok_or(ErrorCode::NotFound)
    }

    pub(super) fn qid(&self, node: &Node) -> Qid {
        let (kind, path) = node_identity(node);
        Qid {
            kind,
            version: self.versions.get(path),
            path,
        }
    }

    pub(super) fn bump(&mut self, node: &Node) {
        self.versions.bump(node_identity(node).1);
    }

    pub(super) fn next_request_id(&mut self) -> String {
        self.next_request_seq = self.next_request_seq.saturating_add(1);
        format!("desktop-act-{}", self.next_request_seq)
    }

    pub(super) fn next_snapshot_revision(&mut self) -> u64 {
        self.snapshot_revision = self.snapshot_revision.saturating_add(1);
        self.snapshot_revision
    }

    pub(super) fn record_error(&mut self, message: impl Into<String>) {
        self.last_error = Some(message.into());
        self.bump(&Node::Status);
    }

    pub(super) fn clear_error(&mut self) {
        if self.last_error.is_some() {
            self.last_error = None;
            self.bump(&Node::Status);
        }
    }

    pub(super) fn set_receipt(&mut self, app_id: &str, receipt: DesktopActionReceipt) {
        let key = normalize_app_key(app_id);
        self.last_receipts.insert(key, receipt);
        self.bump(&Node::AppAct(app_id.to_string()));
        self.bump(&Node::Status);
    }

    pub(super) fn last_receipt(&self, app_id: &str) -> Option<&DesktopActionReceipt> {
        self.last_receipts.get(&normalize_app_key(app_id))
    }

    /// Record or reuse a pending Yield requirement for `(kind, app_id, action_fingerprint)`.
    ///
    /// Any server-side `confirm_token` is retained privately in `pending_confirm_tokens` and
    /// never exposed in the public [`DesktopYieldRequirement`].
    pub(super) fn register_pending_yield(
        &mut self,
        draft: PendingYieldDraft,
    ) -> DesktopYieldRequirement {
        let confirm_required = draft.kind == DesktopYieldKind::ConfirmTokenRequired
            || !draft.confirm_tokens.is_empty();
        if let Some(existing_id) = self
            .pending_yields
            .values()
            .find(|y| {
                y.kind == draft.kind
                    && normalize_app_key(&y.app_id) == normalize_app_key(&draft.app_id)
                    && y.action_fingerprint == draft.action_fingerprint
            })
            .map(|y| y.yield_id.clone())
        {
            if !draft.confirm_tokens.is_empty() {
                let entry = self
                    .pending_confirm_tokens
                    .entry(existing_id.clone())
                    .or_default();
                for (step_idx, tok) in &draft.confirm_tokens {
                    entry.insert(*step_idx, tok.clone());
                }
            }
            if !draft.satisfied_prior_kinds.is_empty() {
                let entry = self
                    .pending_satisfied_kinds
                    .entry(existing_id.clone())
                    .or_default();
                for kind in &draft.satisfied_prior_kinds {
                    if !entry.contains(kind) {
                        entry.push(*kind);
                    }
                }
            }
            if let Some(existing) = self.pending_yields.get(&existing_id) {
                return existing.clone();
            }
        }
        while self.pending_yields.len() >= MAX_PENDING_YIELDS {
            let Some(oldest_id) = oldest_yield_id(self.pending_yields.keys()) else {
                break;
            };
            self.pending_yields.remove(&oldest_id);
            self.pending_confirm_tokens.remove(&oldest_id);
            self.pending_satisfied_kinds.remove(&oldest_id);
        }
        while self.pending_confirm_tokens.len() >= MAX_PENDING_YIELDS {
            let Some(oldest_id) = oldest_yield_id(self.pending_confirm_tokens.keys()) else {
                break;
            };
            self.pending_confirm_tokens.remove(&oldest_id);
        }
        self.next_yield_seq = self.next_yield_seq.saturating_add(1);
        let yield_id = format!("desktop-yield-{}", self.next_yield_seq);
        let req = DesktopYieldRequirement {
            yield_id: yield_id.clone(),
            kind: draft.kind,
            app_id: draft.app_id,
            bundle_id: draft.bundle_id,
            reason: draft.reason,
            action_summary: draft.action_summary,
            action_fingerprint: draft.action_fingerprint,
            confirm_token_required: confirm_required,
            created_at: Utc::now().to_rfc3339(),
        };
        if !draft.confirm_tokens.is_empty() {
            self.pending_confirm_tokens
                .insert(yield_id.clone(), draft.confirm_tokens);
        }
        if !draft.satisfied_prior_kinds.is_empty() {
            self.pending_satisfied_kinds
                .insert(yield_id.clone(), draft.satisfied_prior_kinds);
        }
        self.pending_yields.insert(yield_id, req.clone());
        self.bump(&Node::Status);
        req
    }

    pub(super) fn record_approved_yield(
        &mut self,
        yield_id: String,
        mut grant: ApprovedYieldGrant,
    ) {
        self.next_approved_seq = self.next_approved_seq.saturating_add(1);
        grant.seq = self.next_approved_seq;
        if !self.approved_yields.contains_key(&yield_id) {
            while self.approved_yields.len() >= MAX_APPROVED_YIELDS {
                let Some(oldest_id) = self
                    .approved_yields
                    .iter()
                    .min_by_key(|(_, g)| g.seq)
                    .map(|(id, _)| id.clone())
                else {
                    break;
                };
                self.approved_yields.remove(&oldest_id);
            }
        }
        self.approved_yields.insert(yield_id, grant);
    }

    /// Atomically validate and consume single-use Host Yield approvals for an action invocation.
    ///
    /// - Supports both a single follow-up `ConfirmTokenRequired` approval carrying
    ///   `satisfied_prior_kinds` (so tainted/sensitive + `confirmToken` retries compose cleanly
    ///   without an endless approval loop) and distinct grants supplied together via
    ///   `human_yield_approval_ids`.
    /// - Never consumes any grant if a required gate is missing.
    pub(super) fn claim_action_approvals(
        &mut self,
        approval_ids: &[&str],
        app_id: &str,
        action_fingerprint: &str,
        required_prior: Option<DesktopYieldKind>,
        route_via_nsh: bool,
    ) -> Result<ClaimedActionApprovals, DesktopYieldKind> {
        let app_key = normalize_app_key(app_id);
        let confirm_id = if route_via_nsh {
            approval_ids
                .iter()
                .copied()
                .find(|id| {
                    self.approved_yields.get(*id).is_some_and(|grant| {
                        grant.app_key == app_key
                            && grant.action_fingerprint == action_fingerprint
                            && grant.kind == DesktopYieldKind::ConfirmTokenRequired
                    })
                })
                .map(str::to_string)
        } else {
            None
        };

        let mut prior_id_to_consume: Option<String> = None;
        if let Some(req_kind) = required_prior {
            let direct_id = approval_ids
                .iter()
                .copied()
                .find(|id| {
                    self.approved_yields.get(*id).is_some_and(|grant| {
                        grant.app_key == app_key
                            && grant.action_fingerprint == action_fingerprint
                            && grant.kind == req_kind
                    })
                })
                .map(str::to_string);
            let covered_by_confirm = confirm_id.as_deref().is_some_and(|id| {
                self.approved_yields
                    .get(id)
                    .is_some_and(|grant| grant.satisfied_prior_kinds.contains(&req_kind))
            });
            if let Some(id) = direct_id {
                prior_id_to_consume = Some(id);
            } else if !covered_by_confirm {
                return Err(req_kind);
            }
        }

        let mut consumed = false;
        if let Some(id) = prior_id_to_consume {
            self.approved_yields.remove(&id);
            consumed = true;
        }
        let confirm_tokens = if let Some(id) = confirm_id {
            consumed = true;
            self.approved_yields
                .remove(&id)
                .map(|grant| grant.confirm_tokens)
                .unwrap_or_default()
        } else {
            BTreeMap::new()
        };
        if consumed {
            self.bump(&Node::Status);
        }
        Ok(ClaimedActionApprovals {
            prior_satisfied: required_prior,
            confirm_tokens,
        })
    }

    /// Consume a single-use host-approved Yield token matching `(app_id, action_fingerprint, kind)`
    /// for read-only nodes such as `apps/<id>/snapshot` that do not carry a request payload ID.
    pub(super) fn consume_any_approved_yield(
        &mut self,
        app_id: &str,
        action_fingerprint: &str,
        expected_kind: DesktopYieldKind,
    ) -> bool {
        let app_key = normalize_app_key(app_id);
        let matched_id = self
            .approved_yields
            .iter()
            .find(|(_, grant)| {
                grant.app_key == app_key
                    && grant.action_fingerprint == action_fingerprint
                    && grant.kind == expected_kind
            })
            .map(|(id, _)| id.clone());
        if let Some(id) = matched_id {
            self.approved_yields.remove(&id);
            self.bump(&Node::Status);
            true
        } else {
            false
        }
    }

    /// Bump revocation generations and invalidate cached read snapshots on open observation
    /// fids so both in-flight captures and nonzero-offset partial reads fail closed.
    ///
    /// When `allowlist_changed` is false (Takeover / secure input), live capture fids
    /// (`screen`, `apps/<id>/snapshot`) are invalidated while action receipts (`apps/<id>/act`)
    /// remain readable so callers can inspect why an action was halted or suspended.
    pub(super) fn invalidate_observation_fids(&mut self, allowlist_changed: bool) {
        self.observation_gen = self.observation_gen.saturating_add(1);
        self.os_capture_obs_gen = self.os_capture_obs_gen.saturating_add(1);
        if allowlist_changed {
            self.allowlist_gen = self.allowlist_gen.saturating_add(1);
        }
        for fid in self.fids.values_mut() {
            let affected = if allowlist_changed {
                fid.node.is_allowlist_scoped()
            } else {
                fid.node.is_live_capture()
            };
            if affected && fid.read_snapshot.take().is_some() {
                fid.read_revoked = true;
            }
        }
    }

    /// Invalidate cached OS-level capture fids (`screen` and Accessibility snapshots) without
    /// revoking in-app `nsh-agent/0.3` semantic snapshots that enforce `secret` non-interference.
    pub(super) fn invalidate_os_capture_fids(&mut self) {
        self.os_capture_obs_gen = self.os_capture_obs_gen.saturating_add(1);
        for fid in self.fids.values_mut() {
            let is_os_capture = matches!(fid.node, Node::Screen)
                || (matches!(fid.node, Node::AppSnapshot(_)) && !fid.read_stamp.is_nsh_semantic);
            if is_os_capture && fid.read_snapshot.take().is_some() {
                fid.read_revoked = true;
            }
        }
    }

    pub(super) fn blocks_os_capture(&self) -> bool {
        self.secure_input_state
            .blocks_sensitive_capture(self.allow_unverified_secure_input)
    }

    pub(super) fn secure_input_block_reason(
        &self,
        driver: DesktopAppDriver,
    ) -> Option<&'static str> {
        if self.secure_input_active {
            return Some("OS secure input is active");
        }
        if driver == DesktopAppDriver::Accessibility && self.blocks_os_capture() {
            return Some("OS secure input posture is unverifiable");
        }
        None
    }

    pub(super) fn apply_secure_input_state(
        &mut self,
        next_state: SecureInputState,
    ) -> Option<OverlayState> {
        let active = next_state == SecureInputState::Active;
        let blocks_os = next_state.blocks_sensitive_capture(self.allow_unverified_secure_input);
        let prev_blocks_os = self.blocks_os_capture();
        let state_changed =
            self.secure_input_state != next_state || self.secure_input_active != active;
        let overlay_changed =
            self.overlay.suspended_for_secure_input != active || (active && self.overlay.visible);
        self.secure_input_state = next_state;
        self.secure_input_active = active;
        if active {
            self.invalidate_observation_fids(false);
            self.overlay.visible = false;
            self.overlay.click_through = true;
            self.overlay.suspended_for_secure_input = true;
            self.overlay.active_app_id = None;
            self.overlay.active_action = None;
            self.overlay.cursor_target = None;
        } else {
            if blocks_os && !prev_blocks_os {
                self.invalidate_os_capture_fids();
            }
            self.overlay.suspended_for_secure_input = false;
            self.overlay.click_through = true;
        }
        if state_changed || overlay_changed {
            self.bump(&Node::Status);
        }
        if overlay_changed {
            self.overlay.generation = self.overlay.generation.saturating_add(1);
            Some(self.overlay.clone())
        } else {
            None
        }
    }

    pub(super) fn begin_actuation_overlay(
        &mut self,
        app_id: &str,
        action_summary: &str,
        cursor_target: Option<DesktopPoint>,
    ) -> (OverlayState, Arc<AtomicUsize>) {
        self.active_actuations = self.active_actuations.saturating_add(1);
        self.active_actuations_count
            .store(self.active_actuations, Ordering::Release);
        self.overlay.click_through = true;
        self.overlay.suspended_for_secure_input = self.secure_input_active;
        self.overlay.visible = self.overlay.enabled && !self.secure_input_active;
        self.overlay.active_app_id = Some(app_id.to_string());
        self.overlay.active_action = Some(action_summary.to_string());
        self.overlay.cursor_target = cursor_target;
        self.overlay.generation = self.overlay.generation.saturating_add(1);
        self.bump(&Node::Status);
        (
            self.overlay.clone(),
            Arc::clone(&self.active_actuations_count),
        )
    }

    pub(super) fn end_actuation_overlay(&mut self, takeover_active: bool) -> OverlayState {
        self.active_actuations = self.active_actuations.saturating_sub(1);
        self.active_actuations_count
            .store(self.active_actuations, Ordering::Release);
        self.overlay.click_through = true;
        if self.active_actuations == 0 || takeover_active {
            self.overlay.visible = false;
            self.overlay.active_app_id = None;
            self.overlay.active_action = None;
            self.overlay.cursor_target = None;
        }
        self.overlay.generation = self.overlay.generation.saturating_add(1);
        self.bump(&Node::Status);
        self.overlay.clone()
    }

    pub(super) fn hide_overlay_for_takeover(&mut self) -> OverlayState {
        self.overlay.click_through = true;
        self.overlay.visible = false;
        self.overlay.active_app_id = None;
        self.overlay.active_action = None;
        self.overlay.cursor_target = None;
        self.overlay.generation = self.overlay.generation.saturating_add(1);
        self.bump(&Node::Status);
        self.overlay.clone()
    }

    pub(super) fn status_snapshot(
        &self,
        platform: &str,
        takeover: TakeoverState,
    ) -> DesktopStatusSnapshot {
        DesktopStatusSnapshot {
            mount_access: if self.read_only {
                "read_only".to_string()
            } else {
                "read_write".to_string()
            },
            platform: platform.to_string(),
            allowlisted_apps: self.allowlist.list(),
            allow_full_screen_capture: self.allow_full_screen_capture,
            context_tainted: self.context_tainted,
            secure_input_active: self.secure_input_active,
            secure_input_state: self.secure_input_state,
            takeover,
            overlay: self.overlay.clone(),
            pending_yields: self.pending_yields.values().cloned().collect(),
            active_actuations: self.active_actuations,
            nsh_bridges_discovered: self.nsh_bridges_discovered.clone(),
            last_error: self.last_error.clone(),
        }
    }
}

fn oldest_yield_id<'a>(keys: impl Iterator<Item = &'a String>) -> Option<String> {
    keys.min_by_key(|id| {
        let seq = id
            .rsplit('-')
            .next()
            .and_then(|part| part.parse::<u64>().ok())
            .unwrap_or(u64::MAX);
        (seq, (*id).clone())
    })
    .cloned()
}

fn node_identity(node: &Node) -> (FileKind, u64) {
    let kind = match node {
        Node::Root | Node::WindowsDir | Node::AppsDir | Node::AppDir(_) => FileKind::Dir,
        Node::Status
        | Node::Ctl
        | Node::WindowInfo(_)
        | Node::Screen
        | Node::AppMeta(_)
        | Node::AppSnapshot(_)
        | Node::AppAct(_)
        | Node::AppCtl(_) => FileKind::File,
    };
    crate::fileserver_util::node_identity(kind, node)
}

#[cfg(test)]
mod step_confirm_tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use alan_ap::{ErrorCode, Fid, FileServer, OpenMode};
    use serde_json::{Value, json};

    use crate::desktopfs::{
        DesktopActionOutcome, DesktopActionReceipt, DesktopAppDriver, DesktopAppRecord, DesktopFs,
        DesktopFsConfig, MemoryDesktopPlatform, MemoryNshAgentBridge,
    };

    async fn send_act(desktop: &DesktopFs, req: &Value) -> Result<(), ErrorCode> {
        let act_path = ["apps", "alan-gui", "act"].map(str::to_string);
        let fid = Fid::new(60);
        desktop.walk(Fid::ROOT, fid, &act_path).await.unwrap();
        desktop.open(fid, OpenMode::Write).await.unwrap();
        desktop
            .write(fid, 0, &serde_json::to_vec(req).unwrap())
            .await
            .unwrap();
        desktop.clunk(fid).await
    }

    async fn read_receipt(desktop: &DesktopFs) -> (String, DesktopActionReceipt) {
        let act_path = ["apps", "alan-gui", "act"].map(str::to_string);
        let rfid = Fid::new(61);
        desktop.walk(Fid::ROOT, rfid, &act_path).await.unwrap();
        desktop.open(rfid, OpenMode::Read).await.unwrap();
        let raw = desktop.read(rfid, 0, 8192).await.unwrap();
        desktop.clunk(rfid).await.unwrap();
        let text = String::from_utf8(raw.clone()).unwrap();
        let receipt: DesktopActionReceipt = serde_json::from_slice(&raw).unwrap();
        (text, receipt)
    }

    #[tokio::test]
    async fn multistep_nsh_batch_preserves_distinct_tokens_and_refuses_partial_replay() {
        let platform = Arc::new(MemoryDesktopPlatform::new());
        platform.seed_app(DesktopAppRecord {
            id: "alan-gui".to_string(),
            bundle_id: Some("alan-gui".to_string()),
            display_name: "Alan".to_string(),
            pid: Some(804),
            driver: DesktopAppDriver::NshAgent,
            nsh_protocol: Some("nsh-agent/0.3".to_string()),
            allowlisted: false,
            sensitive_surface: None,
            active_window_count: 1,
        });
        let nsh = Arc::new(MemoryNshAgentBridge::new());
        nsh.register_app("alan-gui", json!({ "elements": [] }));
        let steps = json!([
            { "ref": "btn-a", "action": "press", "args": [] },
            { "ref": "btn-b", "action": "press", "args": [] }
        ]);
        // 1. Simultaneous multi-step challenges (zero steps executed): both distinct tokens are
        //    retained and injected strictly into their own step indices.
        nsh.require_step_confirm_tokens(
            "alan-gui",
            BTreeMap::from([(0, "tok-0".to_string()), (1, "tok-1".to_string())]),
            false,
        );
        let desktop = Arc::new(DesktopFs::new(
            platform.clone(),
            nsh.clone(),
            DesktopFsConfig::new().with_allowlisted_apps(["alan-gui"]),
        ));
        let req = json!({ "action": "batch", "steps": steps });
        assert_eq!(
            send_act(&desktop, &req).await.unwrap_err(),
            ErrorCode::NoAccess
        );
        let (text, receipt) = read_receipt(&desktop).await;
        assert!(!text.contains("tok-0") && !text.contains("tok-1"));
        let yid = receipt.yield_request.expect("yield").yield_id;
        desktop.approve_yield(&yid).await.unwrap();
        send_act(
            &desktop,
            &json!({ "action": "batch", "steps": steps, "human_yield_approval_id": yid }),
        )
        .await
        .unwrap();
        let last = nsh.recorded_actions().pop().expect("recorded");
        let sent = last.params["steps"].as_array().unwrap();
        assert_eq!(sent[0]["confirmToken"], "tok-0");
        assert_eq!(sent[1]["confirmToken"], "tok-1");

        // 2. Partial batch execution (step 0 already ran `ok: true`, step 1 needs confirm):
        //    must NOT mint a whole-batch retry Yield that would replay step 0 twice.
        nsh.require_step_confirm_tokens(
            "alan-gui",
            BTreeMap::from([(1, "tok-only-step-1".to_string())]),
            false,
        );
        assert_eq!(
            send_act(&desktop, &req).await.unwrap_err(),
            ErrorCode::NoAccess
        );
        let (text2, receipt2) = read_receipt(&desktop).await;
        assert!(!text2.contains("tok-only-step-1"));
        assert_eq!(receipt2.outcome, DesktopActionOutcome::UnknownOutcome);
        assert!(receipt2.yield_request.is_none());
        assert!(receipt2.message.contains("apps/alan-gui/snapshot"));
    }
}
