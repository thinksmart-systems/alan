//! Internal fid table, node identity, per-tab event streams, and state helpers for `BrowserFs`.

use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};

use alan_ap::{ErrorCode, Fid, FileKind, Offset, OpenMode, Qid, Stream};
use chrono::Utc;
use sha2::{Digest, Sha256};

use super::policy::{
    PrimaryBridgeIndicator, PrimaryBridgeStatus, redact_browser_secrets, sanitize_url_for_record,
};
use super::types::{
    BackendTabSummary, BrowserActionReceipt, BrowserActionRequest, BrowserBackendError,
    BrowserBackendKind, BrowserCtlReceipt, BrowserElement, BrowserStatusSnapshot, BrowserTabEvent,
    BrowserTabMeta, BrowserTabSnapshot, HighImpactKind, HighImpactYieldRequest, MAX_ACT_BYTES,
    MAX_CTL_BYTES, SensitiveSurfaceKind, StatusTabEntry, TakeoverReason, TakeoverStatusSummary,
    TakeoverYieldRequest,
};

const MAX_PENDING_CONFIRMATIONS: usize = 64;
const MAX_APPROVED_CONFIRMATIONS: usize = 64;

pub(super) type TabKey = (BrowserBackendKind, String);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Node {
    Root,
    Status,
    Ctl,
    TabsDir,
    TabDir(BrowserBackendKind, String),
    TabMeta(BrowserBackendKind, String),
    TabUrl(BrowserBackendKind, String),
    TabSnapshot(BrowserBackendKind, String),
    TabScreenshot(BrowserBackendKind, String),
    TabAct(BrowserBackendKind, String),
    TabEvents(BrowserBackendKind, String),
    DownloadsDir,
    DownloadFile(String),
}

impl Node {
    pub(super) fn static_bytes(&self) -> Option<&'static [u8]> {
        match self {
            Node::Root => Some(b"status\nctl\ntabs\ndownloads"),
            Node::Ctl => Some(
                b"open <url>\nclose <tab_id>\ntakeover <tab_id> [login|mfa|captcha|payment|manual]\nrelease <tab_id>\nswitch_backend <isolated|primary_bridge>\n",
            ),
            Node::TabDir(_, _) => {
                Some(b"meta.json\nurl\nsnapshot.txt\nscreenshot.png\nact\nevents")
            }
            _ => None,
        }
    }

    pub(super) fn is_writable(&self, read_only: bool) -> bool {
        if read_only {
            return false;
        }
        matches!(self, Node::Ctl | Node::TabAct(_, _))
    }

    pub(super) fn max_write_bytes(&self) -> usize {
        match self {
            Node::Ctl => MAX_CTL_BYTES,
            Node::TabAct(_, _) => MAX_ACT_BYTES,
            _ => 0,
        }
    }
}

pub(super) struct BrowserFid {
    pub(super) node: Node,
    pub(super) mode: Option<OpenMode>,
    pub(super) write_buf: Vec<u8>,
    pub(super) wrote: bool,
    pub(super) write_failed: bool,
    pub(super) read_snapshot: Option<Vec<u8>>,
    pub(super) read_snapshot_version: u32,
}

impl BrowserFid {
    pub(super) fn at(node: Node) -> Self {
        Self {
            node,
            mode: None,
            write_buf: Vec::new(),
            wrote: false,
            write_failed: false,
            read_snapshot: None,
            read_snapshot_version: 0,
        }
    }

    pub(super) fn buffer_write(
        &mut self,
        offset: Offset,
        data: &[u8],
        max_bytes: usize,
    ) -> Result<u32, ErrorCode> {
        if self.write_failed {
            return Err(ErrorCode::BadRequest);
        }
        let Ok(start) = usize::try_from(offset) else {
            self.write_failed = true;
            return Err(ErrorCode::BadRequest);
        };
        let Some(end) = start.checked_add(data.len()).filter(|e| *e <= max_bytes) else {
            self.write_failed = true;
            return Err(ErrorCode::BadRequest);
        };
        if self.write_buf.len() < end {
            self.write_buf.resize(end, 0);
        }
        self.write_buf[start..end].copy_from_slice(data);
        self.wrote = true;
        Ok(data.len() as u32)
    }
}

pub(super) struct TabState {
    pub(super) summary: BackendTabSummary,
    pub(super) takeover: Option<TakeoverYieldRequest>,
    pub(super) sensitive_surface: Option<SensitiveSurfaceKind>,
    pub(super) last_snapshot: Option<BrowserTabSnapshot>,
    pub(super) last_action_receipt: Option<BrowserActionReceipt>,
    pub(super) last_action_summary: Option<String>,
    pub(super) events: Stream,
    pub(super) next_event_cursor: u64,
    pub(super) revision: u64,
}

impl TabState {
    pub(super) fn new(summary: BackendTabSummary) -> Self {
        Self {
            summary,
            takeover: None,
            sensitive_surface: None,
            last_snapshot: None,
            last_action_receipt: None,
            last_action_summary: None,
            events: Stream::new(),
            next_event_cursor: 0,
            revision: 1,
        }
    }

    pub(super) fn meta(&self, bridge_indicator: Option<PrimaryBridgeIndicator>) -> BrowserTabMeta {
        let bridged = self.summary.backend == BrowserBackendKind::PrimaryBridge;
        BrowserTabMeta {
            id: self.summary.id.clone(),
            url: sanitize_url_for_record(&self.summary.url),
            title: self.summary.title.clone(),
            backend: self.summary.backend,
            loading: self.summary.loading,
            bridged,
            bridge_indicator: if bridged { bridge_indicator } else { None },
            takeover: self.takeover.clone(),
            sensitive_surface: self.sensitive_surface,
            last_action: self.last_action_summary.clone(),
            revision: self.revision,
        }
    }

    pub(super) fn prepare_event(
        &mut self,
        kind: &str,
        summary: impl Into<String>,
        takeover_yield: Option<TakeoverYieldRequest>,
        high_impact_yield: Option<HighImpactYieldRequest>,
        bridge_indicator: Option<PrimaryBridgeIndicator>,
    ) -> (Vec<u8>, Stream) {
        self.next_event_cursor = self.next_event_cursor.saturating_add(1);
        let event = BrowserTabEvent {
            cursor: self.next_event_cursor,
            timestamp: Utc::now().to_rfc3339(),
            tab_id: self.summary.id.clone(),
            backend: self.summary.backend,
            kind: kind.to_string(),
            url: Some(sanitize_url_for_record(&self.summary.url)),
            summary: redact_browser_secrets(&summary.into()),
            takeover_yield,
            high_impact_yield,
            bridge_indicator,
        };
        let mut encoded = serde_json::to_vec(&event).unwrap_or_default();
        if !encoded.is_empty() {
            encoded.push(b'\n');
        }
        (encoded, self.events.clone())
    }
}

/// Cryptographic binding for a single high-impact browser action so Host confirmation cannot be
/// replayed across tabs, backends, elements, URLs, or modified text arguments.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct HighImpactFingerprint {
    digest: [u8; 32],
}

impl HighImpactFingerprint {
    pub(super) fn compute(
        backend: BrowserBackendKind,
        tab_id: &str,
        tab_url: &str,
        req: &BrowserActionRequest,
        live_el: Option<&BrowserElement>,
        impact: HighImpactKind,
    ) -> Self {
        let mut h = Sha256::new();
        for part in [
            backend.as_str(),
            tab_id,
            &sanitize_url_for_record(tab_url),
            impact.as_str(),
            req.action.as_str(),
            req.ref_id.as_deref().unwrap_or(""),
            req.url.as_deref().unwrap_or(""),
            req.key.as_deref().unwrap_or(""),
            req.value.as_deref().unwrap_or(""),
            req.text.as_deref().unwrap_or(""),
        ] {
            h.update((part.len() as u64).to_le_bytes());
            h.update(part.as_bytes());
        }
        if let Some(el) = live_el {
            for part in [
                el.role.as_str(),
                el.name.as_str(),
                el.input_type.as_deref().unwrap_or(""),
                el.href.as_deref().unwrap_or(""),
            ] {
                h.update((part.len() as u64).to_le_bytes());
                h.update(part.as_bytes());
            }
        }
        Self {
            digest: h.finalize().into(),
        }
    }
}

pub(super) struct PendingHighImpactGrant {
    pub(super) fingerprint: HighImpactFingerprint,
    pub(super) request: HighImpactYieldRequest,
}

pub(super) struct ApprovedHighImpactGrant {
    pub(super) seq: u64,
    pub(super) count: usize,
    pub(super) tab_key: TabKey,
}

pub(super) struct FsState {
    pub(super) read_only: bool,
    pub(super) tabs: BTreeMap<TabKey, TabState>,
    pub(super) active_takeovers: BTreeMap<TabKey, TakeoverYieldRequest>,
    pub(super) tab_mutation_epoch: u64,
    pub(super) active_tab_id: Option<TabKey>,
    pub(super) last_opened_tab_id: Option<TabKey>,
    pub(super) context_tainted_reads: u64,
    pub(super) pending_high_impact: BTreeMap<String, PendingHighImpactGrant>,
    pub(super) approved_high_impact: BTreeMap<HighImpactFingerprint, ApprovedHighImpactGrant>,
    next_approval_seq: u64,
    pub(super) last_ctl_result: Option<BrowserCtlReceipt>,
    pub(super) last_error: Option<String>,
    pub(super) versions: HashMap<u64, u32>,
    pub(super) fids: HashMap<Fid, BrowserFid>,
}

impl FsState {
    pub(super) fn new(read_only: bool) -> Self {
        Self {
            read_only,
            tabs: BTreeMap::new(),
            active_takeovers: BTreeMap::new(),
            tab_mutation_epoch: 0,
            active_tab_id: None,
            last_opened_tab_id: None,
            context_tainted_reads: 0,
            pending_high_impact: BTreeMap::new(),
            approved_high_impact: BTreeMap::new(),
            next_approval_seq: 0,
            last_ctl_result: None,
            last_error: None,
            versions: HashMap::new(),
            fids: HashMap::new(),
        }
    }

    pub(super) fn bump_tab_mutation_epoch(&mut self) {
        self.tab_mutation_epoch = self.tab_mutation_epoch.saturating_add(1);
    }

    pub(super) fn record_pending_high_impact(
        &mut self,
        fingerprint: HighImpactFingerprint,
        request: HighImpactYieldRequest,
    ) {
        if self.pending_high_impact.len() >= MAX_PENDING_CONFIRMATIONS
            && let Some(oldest_key) = self.pending_high_impact.keys().next().cloned()
        {
            self.pending_high_impact.remove(&oldest_key);
        }
        self.pending_high_impact.insert(
            request.yield_id.clone(),
            PendingHighImpactGrant {
                fingerprint,
                request,
            },
        );
    }

    pub(super) fn record_approved_high_impact(
        &mut self,
        fingerprint: HighImpactFingerprint,
        tab_key: TabKey,
    ) {
        self.next_approval_seq = self.next_approval_seq.saturating_add(1);
        let seq = self.next_approval_seq;
        if let Some(entry) = self.approved_high_impact.get_mut(&fingerprint) {
            entry.count = entry.count.saturating_add(1);
            entry.seq = seq;
            entry.tab_key = tab_key;
            return;
        }
        while self.approved_high_impact.len() >= MAX_APPROVED_CONFIRMATIONS {
            let Some(oldest_fp) = self
                .approved_high_impact
                .iter()
                .min_by_key(|(_, grant)| grant.seq)
                .map(|(fp, _)| fp.clone())
            else {
                break;
            };
            self.approved_high_impact.remove(&oldest_fp);
        }
        self.approved_high_impact.insert(
            fingerprint,
            ApprovedHighImpactGrant {
                seq,
                count: 1,
                tab_key,
            },
        );
    }

    pub(super) fn consume_high_impact_approval(
        &mut self,
        fingerprint: &HighImpactFingerprint,
    ) -> bool {
        let Some(grant) = self.approved_high_impact.get_mut(fingerprint) else {
            return false;
        };
        if grant.count <= 1 {
            self.approved_high_impact.remove(fingerprint);
        } else {
            grant.count -= 1;
        }
        true
    }

    pub(super) fn clear_tab_confirmations(&mut self, backend: BrowserBackendKind, tab_id: &str) {
        self.pending_high_impact.retain(|_, grant| {
            !(grant.request.backend == backend && grant.request.tab_id == tab_id)
        });
        self.approved_high_impact
            .retain(|_, grant| !(grant.tab_key.0 == backend && grant.tab_key.1 == tab_id));
    }

    pub(super) fn prune_tab_versions(&mut self, backend: BrowserBackendKind, tab_id: &str) {
        for node in [
            Node::TabDir(backend, tab_id.to_string()),
            Node::TabMeta(backend, tab_id.to_string()),
            Node::TabUrl(backend, tab_id.to_string()),
            Node::TabSnapshot(backend, tab_id.to_string()),
            Node::TabScreenshot(backend, tab_id.to_string()),
            Node::TabAct(backend, tab_id.to_string()),
            Node::TabEvents(backend, tab_id.to_string()),
        ] {
            self.versions.remove(&node_identity(&node).1);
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
            version: self.versions.get(&path).copied().unwrap_or(0),
            path,
        }
    }

    pub(super) fn bump(&mut self, node: &Node) {
        let key = node_identity(node).1;
        let v = self.versions.entry(key).or_insert(0);
        *v = v.wrapping_add(1);
    }

    pub(super) fn bump_tab(&mut self, backend: BrowserBackendKind, tab_id: &str) {
        self.bump(&Node::TabsDir);
        self.bump(&Node::TabMeta(backend, tab_id.to_string()));
        self.bump(&Node::TabUrl(backend, tab_id.to_string()));
        self.bump(&Node::TabSnapshot(backend, tab_id.to_string()));
        self.bump(&Node::TabScreenshot(backend, tab_id.to_string()));
        self.bump(&Node::TabAct(backend, tab_id.to_string()));
        self.bump(&Node::Status);
    }

    pub(super) fn sync_backend_tabs(
        &mut self,
        backend_tabs: Vec<BackendTabSummary>,
        active_backend: BrowserBackendKind,
        allow_eviction: bool,
    ) -> Vec<String> {
        let mut evicted_takeovers = Vec::new();
        if allow_eviction {
            let visible_ids: std::collections::BTreeSet<String> =
                backend_tabs.iter().map(|t| t.id.clone()).collect();
            let mut evicted_ids: std::collections::BTreeSet<String> = self
                .tabs
                .keys()
                .filter(|(backend, id)| *backend == active_backend && !visible_ids.contains(id))
                .map(|(_, id)| id.clone())
                .collect();
            for (backend, id) in self.active_takeovers.keys() {
                if *backend == active_backend && !visible_ids.contains(id) {
                    evicted_ids.insert(id.clone());
                }
            }
            for grant in self.pending_high_impact.values() {
                if grant.request.backend == active_backend
                    && !visible_ids.contains(&grant.request.tab_id)
                {
                    evicted_ids.insert(grant.request.tab_id.clone());
                }
            }
            self.tabs
                .retain(|(backend, id), _| *backend != active_backend || visible_ids.contains(id));
            for id in evicted_ids {
                let key = (active_backend, id.clone());
                if self.active_takeovers.remove(&key).is_some() {
                    evicted_takeovers.push(id.clone());
                }
                self.clear_tab_confirmations(active_backend, &id);
                self.prune_tab_versions(active_backend, &id);
                if self.last_opened_tab_id.as_ref() == Some(&key) {
                    self.last_opened_tab_id = None;
                }
            }
        }

        for mut summary in backend_tabs {
            summary.backend = active_backend;
            let key = (active_backend, summary.id.clone());
            match self.tabs.get_mut(&key) {
                Some(existing) => {
                    existing.summary = summary;
                    if existing.takeover.is_none()
                        && let Some(active) = self.active_takeovers.get(&key)
                    {
                        existing.takeover = Some(active.clone());
                    }
                }
                None => {
                    let mut created = TabState::new(summary);
                    if let Some(active) = self.active_takeovers.get(&key) {
                        created.takeover = Some(active.clone());
                    }
                    self.tabs.insert(key, created);
                }
            }
        }
        if let Some(active) = self.active_tab_id.as_ref()
            && active.0 == active_backend
            && !self.tabs.contains_key(active)
        {
            self.active_tab_id = self
                .tabs
                .keys()
                .find(|(backend, _)| *backend == active_backend)
                .cloned();
        }
        evicted_takeovers
    }

    pub(super) fn visible_tab_ids(&self, backend: BrowserBackendKind) -> Vec<String> {
        self.tabs
            .iter()
            .filter(|((b, _), _)| *b == backend)
            .map(|((_, id), _)| id.clone())
            .collect()
    }

    pub(super) fn status_snapshot(
        &self,
        active_backend: BrowserBackendKind,
        profile_mode: &str,
        profile_isolated: bool,
        primary_bridge: PrimaryBridgeStatus,
        downloads_count: usize,
    ) -> BrowserStatusSnapshot {
        let tabs: Vec<StatusTabEntry> = self
            .tabs
            .iter()
            .filter(|((backend, _), _)| *backend == active_backend)
            .map(|(_, tab)| StatusTabEntry {
                id: tab.summary.id.clone(),
                url: sanitize_url_for_record(&tab.summary.url),
                title: tab.summary.title.clone(),
                backend: tab.summary.backend,
                takeover_active: tab.takeover.is_some(),
                sensitive_surface: tab.sensitive_surface,
            })
            .collect();
        let pending_yield = self
            .tabs
            .iter()
            .filter(|((backend, _), _)| *backend == active_backend)
            .find_map(|(_, tab)| tab.takeover.clone());
        let takeover = TakeoverStatusSummary {
            active: pending_yield.is_some(),
            pending_yield,
        };
        let active_tab_id = self
            .active_tab_id
            .as_ref()
            .filter(|(backend, _)| *backend == active_backend)
            .map(|(_, id)| id.clone())
            .or_else(|| tabs.first().map(|t| t.id.clone()));
        let last_opened_tab_id = self
            .last_opened_tab_id
            .as_ref()
            .filter(|(backend, _)| *backend == active_backend)
            .map(|(_, id)| id.clone());
        let pending_confirmations: Vec<HighImpactYieldRequest> = self
            .pending_high_impact
            .values()
            .filter(|grant| grant.request.backend == active_backend)
            .map(|grant| grant.request.clone())
            .collect();
        BrowserStatusSnapshot {
            backend: active_backend,
            mount_access: if self.read_only {
                "read_only".to_string()
            } else {
                "read_write".to_string()
            },
            profile_mode: profile_mode.to_string(),
            profile_isolated,
            context_tainted_reads: self.context_tainted_reads,
            active_tab_count: tabs.len(),
            active_tab_id,
            last_opened_tab_id,
            tabs,
            takeover,
            pending_confirmations,
            primary_bridge,
            downloads_count,
            last_ctl_result: self.last_ctl_result.clone(),
            last_error: self.last_error.clone(),
        }
    }
}

pub(super) fn ctl_takeover_receipt(
    tab_id: &str,
    backend: BrowserBackendKind,
    reason: TakeoverReason,
    yield_req: TakeoverYieldRequest,
) -> BrowserCtlReceipt {
    BrowserCtlReceipt {
        ok: true,
        verb: "takeover".to_string(),
        tab_id: Some(tab_id.to_string()),
        backend,
        error_code: None,
        message: format!("entered human takeover ({})", reason.as_str()),
        remediation: Some(
            "Complete sensitive step directly in live browser viewport, then write `release <tab_id>` to /mnt/browser/ctl."
                .to_string(),
        ),
        yield_request: Some(yield_req),
        timestamp: Utc::now().to_rfc3339(),
    }
}

pub(super) fn ctl_failure_receipt(
    verb: &str,
    tab_id: Option<&str>,
    backend: BrowserBackendKind,
    err: &BrowserBackendError,
) -> BrowserCtlReceipt {
    BrowserCtlReceipt {
        ok: false,
        verb: verb.to_string(),
        tab_id: tab_id.map(ToString::to_string),
        backend,
        error_code: Some(err.error_code.clone()),
        message: err.message.clone(),
        remediation: err.remediation.clone(),
        yield_request: None,
        timestamp: Utc::now().to_rfc3339(),
    }
}

pub(super) fn act_takeover_active_receipt(
    tab_id: &str,
    req: &BrowserActionRequest,
    existing_yield: TakeoverYieldRequest,
) -> BrowserActionReceipt {
    BrowserActionReceipt {
        ok: false,
        status: "takeover_active".to_string(),
        tab_id: tab_id.to_string(),
        action: req.action,
        ref_id: req.ref_id.clone(),
        error_code: Some("BROWSER_TAKEOVER_ACTIVE".to_string()),
        message: "agent browser actions are paused while human takeover is active".to_string(),
        remediation: Some(
            "Wait for the human to finish in the live browser viewport and write `release <tab_id>` to /mnt/browser/ctl."
                .to_string(),
        ),
        yield_request: Some(existing_yield),
        high_impact_yield: None,
        impact: None,
        timestamp: Utc::now().to_rfc3339(),
    }
}

pub(super) fn act_takeover_required_receipt(
    tab_id: &str,
    req: &BrowserActionRequest,
    surface: SensitiveSurfaceKind,
    yield_req: TakeoverYieldRequest,
) -> BrowserActionReceipt {
    BrowserActionReceipt {
        ok: false,
        status: "takeover_required".to_string(),
        tab_id: tab_id.to_string(),
        action: req.action,
        ref_id: req.ref_id.clone(),
        error_code: Some("BROWSER_TAKEOVER_REQUIRED".to_string()),
        message: format!(
            "blocked agent action on {} surface; human viewport takeover required",
            surface.as_str()
        ),
        remediation: Some(
            "Complete login, MFA, CAPTCHA, or payment directly in the live browser viewport, then release takeover."
                .to_string(),
        ),
        yield_request: Some(yield_req),
        high_impact_yield: None,
        impact: None,
        timestamp: Utc::now().to_rfc3339(),
    }
}

pub(super) fn act_confirmation_required_receipt(
    tab_id: &str,
    req: &BrowserActionRequest,
    impact: HighImpactKind,
    yield_req: HighImpactYieldRequest,
) -> BrowserActionReceipt {
    BrowserActionReceipt {
        ok: false,
        status: "confirmation_required".to_string(),
        tab_id: tab_id.to_string(),
        action: req.action,
        ref_id: req.ref_id.clone(),
        error_code: Some("BROWSER_HIGH_IMPACT_CONFIRMATION_REQUIRED".to_string()),
        message: format!(
            "blocked high-impact {} action; explicit single-action human Yield confirmation required",
            impact.as_str()
        ),
        remediation: Some(
            "Request explicit single-action human approval for this yield_id before retrying; approval does not clear tainted context."
                .to_string(),
        ),
        yield_request: None,
        high_impact_yield: Some(yield_req),
        impact: Some(impact),
        timestamp: Utc::now().to_rfc3339(),
    }
}

pub(super) fn act_completed_receipt(
    tab_id: &str,
    req: &BrowserActionRequest,
    safe_summary: String,
    impact: Option<HighImpactKind>,
) -> BrowserActionReceipt {
    BrowserActionReceipt {
        ok: true,
        status: "completed".to_string(),
        tab_id: tab_id.to_string(),
        action: req.action,
        ref_id: req.ref_id.clone(),
        error_code: None,
        message: safe_summary,
        remediation: None,
        yield_request: None,
        high_impact_yield: None,
        impact,
        timestamp: Utc::now().to_rfc3339(),
    }
}

pub(super) fn act_rejected_receipt(
    tab_id: &str,
    req: &BrowserActionRequest,
    err: &BrowserBackendError,
    impact: Option<HighImpactKind>,
    unknown_outcome: bool,
) -> BrowserActionReceipt {
    let status = if unknown_outcome {
        "unknown_outcome"
    } else {
        "rejected"
    };
    let remediation = if unknown_outcome {
        Some(
            "Action may have already taken effect before the browser connection failed; inspect tabs/<id>/snapshot.txt and tabs/<id>/url before retrying."
                .to_string(),
        )
    } else {
        err.remediation.clone()
    };
    BrowserActionReceipt {
        ok: false,
        status: status.to_string(),
        tab_id: tab_id.to_string(),
        action: req.action,
        ref_id: req.ref_id.clone(),
        error_code: Some(err.error_code.clone()),
        message: err.message.clone(),
        remediation,
        yield_request: None,
        high_impact_yield: None,
        impact,
        timestamp: Utc::now().to_rfc3339(),
    }
}

pub(super) fn parse_single_line_ctl(bytes: &[u8]) -> Result<String, ErrorCode> {
    let text = std::str::from_utf8(bytes).map_err(|_| ErrorCode::BadRequest)?;
    if text.contains('\0') {
        return Err(ErrorCode::BadRequest);
    }
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.contains('\r') {
        return Err(ErrorCode::BadRequest);
    }
    Ok(trimmed.to_string())
}

pub(super) fn join_lines(lines: impl IntoIterator<Item = String>) -> Vec<u8> {
    lines
        .into_iter()
        .collect::<Vec<_>>()
        .join("\n")
        .into_bytes()
}

pub(super) fn encode_pretty_json<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, ErrorCode> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(|_| ErrorCode::Io)?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub(super) fn slice_bytes(bytes: &[u8], offset: Offset, count: u32) -> Vec<u8> {
    let start = usize::try_from(offset)
        .unwrap_or(usize::MAX)
        .min(bytes.len());
    let end = start.saturating_add(count as usize).min(bytes.len());
    bytes[start..end].to_vec()
}

fn node_identity(node: &Node) -> (FileKind, u64) {
    let kind = match node {
        Node::Root | Node::TabsDir | Node::TabDir(_, _) | Node::DownloadsDir => FileKind::Dir,
        Node::TabEvents(_, _) => FileKind::Stream,
        Node::Status
        | Node::Ctl
        | Node::TabMeta(_, _)
        | Node::TabUrl(_, _)
        | Node::TabSnapshot(_, _)
        | Node::TabScreenshot(_, _)
        | Node::TabAct(_, _)
        | Node::DownloadFile(_) => FileKind::File,
    };
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    node.hash(&mut hasher);
    (kind, hasher.finish())
}
