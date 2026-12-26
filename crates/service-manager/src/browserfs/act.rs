//! Action (`tabs/<id>/act`) commit handlers, stale-ref validation, and single-action
//! high-impact confirmation gating for [`BrowserFs`].

use alan_ap::ErrorCode;
use sha2::{Digest, Sha256};

use super::BrowserFs;
use super::policy::{build_high_impact_yield, classify_action_impact, sanitize_url_for_record};
use super::tree::{
    HighImpactFingerprint, act_completed_receipt, act_confirmation_required_receipt,
    act_rejected_receipt, act_takeover_active_receipt, act_takeover_required_receipt,
};
use super::types::{
    ActionImpact, BrowserActionKind, BrowserActionRequest, BrowserBackend, BrowserBackendError,
    BrowserBackendKind, BrowserElement, BrowserTabSnapshot, HighImpactKind,
};

impl<B: BrowserBackend> BrowserFs<B> {
    /// Host-only single-use confirmation for a pending high-impact browser action Yield.
    ///
    /// Never exposed via `/mnt/browser/ctl` so an untrusted agent cannot self-approve. Approving
    /// a single action NEVER clears tainted-context tracking (`context_tainted_reads`).
    pub async fn approve_high_impact_yield(&self, yield_id: &str) -> Result<(), ErrorCode> {
        let (backend, tab_id, summary) = {
            let mut state = self.state.lock().await;
            let Some(grant) = state.pending_high_impact.remove(yield_id) else {
                return Err(ErrorCode::NotFound);
            };
            let backend = grant.request.backend;
            let tab_id = grant.request.tab_id.clone();
            state.record_approved_high_impact(grant.fingerprint, (backend, tab_id.clone()));
            let summary = format!(
                "human approved single-action high-impact yield `{yield_id}` ({})",
                grant.request.impact.as_str()
            );
            state.bump_tab(backend, &tab_id);
            (backend, tab_id, summary)
        };
        self.emit_tab_event(
            backend,
            &tab_id,
            "high_impact_approved",
            summary,
            None,
            None,
        )
        .await;
        Ok(())
    }

    /// Host-only rejection for a pending high-impact browser action Yield.
    pub async fn reject_high_impact_yield(&self, yield_id: &str) -> Result<(), ErrorCode> {
        let (backend, tab_id, summary) = {
            let mut state = self.state.lock().await;
            let Some(grant) = state.pending_high_impact.remove(yield_id) else {
                return Err(ErrorCode::NotFound);
            };
            let backend = grant.request.backend;
            let tab_id = grant.request.tab_id.clone();
            let summary = format!(
                "human rejected high-impact yield `{yield_id}` ({})",
                grant.request.impact.as_str()
            );
            state.bump_tab(backend, &tab_id);
            (backend, tab_id, summary)
        };
        self.emit_tab_event(
            backend,
            &tab_id,
            "high_impact_rejected",
            summary,
            None,
            None,
        )
        .await;
        Ok(())
    }

    pub(super) async fn commit_act(
        &self,
        backend: BrowserBackendKind,
        tab_id: &str,
        bytes: &[u8],
    ) -> Result<(), ErrorCode> {
        let req = BrowserActionRequest::parse(bytes)?;
        self.ensure_visible_tab(backend, tab_id).await?;
        let key = (backend, tab_id.to_string());

        let (active_takeover, cached_snapshot, tab_backend, tab_url) = {
            let state = self.state.lock().await;
            let tab = state.tabs.get(&key).ok_or(ErrorCode::NotFound)?;
            (
                tab.takeover.clone(),
                tab.last_snapshot.clone(),
                tab.summary.backend,
                tab.summary.url.clone(),
            )
        };

        if let Some(existing_yield) = active_takeover {
            let receipt = act_takeover_active_receipt(tab_id, &req, existing_yield);
            let mut state = self.state.lock().await;
            if let Some(tab) = state.tabs.get_mut(&key) {
                tab.last_action_receipt = Some(receipt);
            }
            state.bump_tab(backend, tab_id);
            return Err(ErrorCode::NoAccess);
        }

        // Always re-inspect the live DOM before page-element mutations and fail closed on
        // snapshot errors so dynamic login/MFA/CAPTCHA/payment modals or redirects cannot bypass
        // takeover enforcement.
        let requires_live_dom = matches!(
            req.action,
            BrowserActionKind::Click
                | BrowserActionKind::Type
                | BrowserActionKind::Select
                | BrowserActionKind::Submit
                | BrowserActionKind::Press
        );
        let snapshot = if requires_live_dom {
            match self.backend_snapshot_tab(backend, tab_id).await {
                Ok(fresh) => Some(fresh.sanitized()),
                Err(err) => {
                    self.record_act_rejection(backend, tab_id, &req, &err, None, false)
                        .await;
                    return Err(err.code);
                }
            }
        } else {
            cached_snapshot.clone()
        };

        // Bind ref-less `submit` explicitly to the first visible `<form>` ref from the sanitized
        // live DOM snapshot so `cdp.rs` never falls back to `document.querySelector('form')` and
        // cannot accidentally submit a hidden `<form>` ahead of the validated visible form.
        let mut effective_req = req.clone();
        let missing_visible_form = if effective_req.action == BrowserActionKind::Submit
            && effective_req.ref_id.is_none()
        {
            if let Some(first_form) = snapshot.as_ref().and_then(|s| {
                s.elements
                    .iter()
                    .find(|el| el.role.eq_ignore_ascii_case("form"))
            }) {
                effective_req.ref_id = Some(first_form.ref_id.clone());
                false
            } else {
                true
            }
        } else {
            false
        };

        let impact = classify_action_impact(&effective_req, snapshot.as_ref(), tab_backend);
        let high_impact = match impact {
            ActionImpact::HighImpact(kind) => Some(kind),
            _ => None,
        };

        if let ActionImpact::SensitiveTakeover(surface) = impact {
            let yield_req = self
                .enter_takeover(backend, tab_id, surface.to_takeover_reason())
                .await?;
            // Notice: `req.text` is intentionally discarded and NEVER written to AgentFS or events.
            let receipt =
                act_takeover_required_receipt(tab_id, &effective_req, surface, yield_req.clone());
            {
                let mut state = self.state.lock().await;
                if let Some(tab) = state.tabs.get_mut(&key) {
                    tab.sensitive_surface = Some(surface);
                    tab.last_action_receipt = Some(receipt);
                    tab.last_action_summary = Some(format!(
                        "blocked {} on {} surface (human takeover active)",
                        effective_req.action.as_str(),
                        surface.as_str()
                    ));
                }
                state.bump_tab(backend, tab_id);
            }
            self.emit_tab_event(
                backend,
                tab_id,
                "action_blocked_takeover",
                format!(
                    "blocked {} on {} surface; awaiting direct human completion",
                    effective_req.action.as_str(),
                    surface.as_str()
                ),
                Some(yield_req),
                None,
            )
            .await;
            return Err(ErrorCode::NoAccess);
        }

        if missing_visible_form {
            let err = BrowserBackendError::new(
                ErrorCode::NotFound,
                "BROWSER_STALE_REF",
                "ref-less submit requires a visible form in the live DOM snapshot",
            )
            .with_remediation(
                "Re-read tabs/<id>/snapshot.txt and target a visible form or submit button ref.",
            );
            self.record_act_rejection(backend, tab_id, &effective_req, &err, high_impact, false)
                .await;
            return Err(err.code);
        }

        // Verify referenced DOM element still exists and has not drifted to a different control
        // since the Agent's last observed `snapshot.txt`.
        if requires_live_dom
            && let Some(ref_id) = effective_req.ref_id.as_deref()
            && let Some(live_snap) = snapshot.as_ref()
            && let Err(err) = validate_live_element_ref(ref_id, live_snap, cached_snapshot.as_ref())
        {
            self.record_act_rejection(backend, tab_id, &effective_req, &err, high_impact, false)
                .await;
            return Err(err.code);
        }

        // Enforce primary-bridge policy & destination scope BEFORE high-impact confirmation so
        // read-only bridges or off-domain targets fail immediately with their specific policy code.
        if let Err(err) = self
            .validate_bridge_action_scope(backend, tab_id, &effective_req, snapshot.as_ref())
            .await
        {
            self.record_act_rejection(backend, tab_id, &effective_req, &err, high_impact, false)
                .await;
            return Err(err.code);
        }

        // Fail closed on high-impact external mutations (form submissions, public posts, account
        // changes, and bridged-tab mutations) unless an explicit single-use Host confirmation has
        // been granted for this exact action fingerprint.
        if let Some(kind) = high_impact {
            let live_el = effective_req.ref_id.as_deref().and_then(|ref_id| {
                snapshot
                    .as_ref()
                    .and_then(|s| s.elements.iter().find(|el| el.ref_id == ref_id))
            });
            let effective_url = snapshot
                .as_ref()
                .map(|s| s.url.as_str())
                .filter(|u| !u.is_empty())
                .unwrap_or(&tab_url);
            let fingerprint = HighImpactFingerprint::compute(
                backend,
                tab_id,
                effective_url,
                &effective_req,
                live_el,
                kind,
            );
            let approved = {
                let mut state = self.state.lock().await;
                state.consume_high_impact_approval(&fingerprint)
            };
            if !approved {
                let yield_req =
                    build_high_impact_yield(tab_id, backend, kind, &effective_req, effective_url);
                let receipt = act_confirmation_required_receipt(
                    tab_id,
                    &effective_req,
                    kind,
                    yield_req.clone(),
                );
                {
                    let mut state = self.state.lock().await;
                    state.record_pending_high_impact(fingerprint, yield_req.clone());
                    if let Some(tab) = state.tabs.get_mut(&key) {
                        tab.last_action_receipt = Some(receipt);
                        tab.last_action_summary = Some(format!(
                            "blocked high-impact {} ({}; confirmation required)",
                            effective_req.action.as_str(),
                            kind.as_str()
                        ));
                    }
                    state.bump_tab(backend, tab_id);
                }
                self.emit_tab_event(
                    backend,
                    tab_id,
                    "action_blocked_confirmation",
                    format!(
                        "blocked high-impact {} ({}); awaiting single-action human confirmation",
                        effective_req.action.as_str(),
                        kind.as_str()
                    ),
                    None,
                    Some(yield_req),
                )
                .await;
                return Err(ErrorCode::NoAccess);
            }
        }

        // Revalidate backend, tab existence, and takeover state right before dispatching to the
        // backend so concurrent `takeover`/`close`/`switch_backend` during live DOM inspection
        // cannot race past enforcement.
        if self.active_backend() != backend {
            return Err(ErrorCode::NotFound);
        }
        {
            let mut state = self.state.lock().await;
            let Some(tab) = state.tabs.get_mut(&key) else {
                return Err(ErrorCode::NotFound);
            };
            if let Some(existing_yield) = tab.takeover.clone() {
                tab.last_action_receipt = Some(act_takeover_active_receipt(
                    tab_id,
                    &effective_req,
                    existing_yield,
                ));
                state.bump_tab(backend, tab_id);
                return Err(ErrorCode::NoAccess);
            }
        }

        match self
            .backend_perform_action(backend, tab_id, &effective_req, snapshot.as_ref())
            .await
        {
            Ok(outcome) => {
                let safe_summary = effective_req.safe_summary();
                let receipt = act_completed_receipt(
                    tab_id,
                    &effective_req,
                    safe_summary.clone(),
                    high_impact,
                );
                {
                    let mut state = self.state.lock().await;
                    if let Some(tab) = state.tabs.get_mut(&key) {
                        if !outcome.url.is_empty() {
                            tab.summary.url = sanitize_url_for_record(&outcome.url);
                        }
                        if !outcome.title.is_empty() {
                            tab.summary.title = outcome.title;
                        }
                        tab.last_snapshot = None;
                        tab.last_action_receipt = Some(receipt);
                        tab.last_action_summary = Some(safe_summary.clone());
                        tab.revision = tab.revision.saturating_add(1);
                    }
                    state.last_error = None;
                    state.bump_tab(backend, tab_id);
                }
                let event_kind = if effective_req.action == BrowserActionKind::Navigate {
                    "navigated"
                } else {
                    "action_completed"
                };
                self.emit_tab_event(backend, tab_id, event_kind, safe_summary, None, None)
                    .await;
                Ok(())
            }
            Err(err) => {
                let unknown_outcome = effective_req.action.is_mutating()
                    && err.code == ErrorCode::Io
                    && err.error_code != "BROWSER_NAVIGATION_FAILED";
                self.record_act_rejection(
                    backend,
                    tab_id,
                    &effective_req,
                    &err,
                    high_impact,
                    unknown_outcome,
                )
                .await;
                Err(err.code)
            }
        }
    }

    pub(super) async fn record_act_rejection(
        &self,
        backend: BrowserBackendKind,
        tab_id: &str,
        req: &BrowserActionRequest,
        err: &BrowserBackendError,
        impact: Option<HighImpactKind>,
        unknown_outcome: bool,
    ) {
        let receipt = act_rejected_receipt(tab_id, req, err, impact, unknown_outcome);
        let key = (backend, tab_id.to_string());
        let label = if unknown_outcome {
            "unknown outcome"
        } else {
            "rejected"
        };
        let event_kind = if unknown_outcome {
            "action_unknown_outcome"
        } else {
            "action_rejected"
        };
        {
            let mut state = self.state.lock().await;
            if let Some(tab) = state.tabs.get_mut(&key) {
                tab.last_action_receipt = Some(receipt);
                tab.last_action_summary = Some(format!(
                    "{label} {}: {}",
                    req.action.as_str(),
                    err.error_code
                ));
            }
            state.last_error = Some(err.to_string());
            state.bump_tab(backend, tab_id);
        }
        self.emit_tab_event(
            backend,
            tab_id,
            event_kind,
            format!("{label} {}: {}", req.action.as_str(), err.error_code),
            None,
            None,
        )
        .await;
    }
}

fn validate_live_element_ref(
    ref_id: &str,
    live_snap: &BrowserTabSnapshot,
    cached_snap: Option<&BrowserTabSnapshot>,
) -> Result<(), BrowserBackendError> {
    let Some(live_el) = live_snap.elements.iter().find(|el| el.ref_id == ref_id) else {
        return Err(BrowserBackendError::new(
            ErrorCode::NotFound,
            "BROWSER_STALE_REF",
            format!("element ref `{ref_id}` is no longer present in live DOM"),
        )
        .with_remediation("Re-read tabs/<id>/snapshot.txt to observe current element refs."));
    };
    if let Some(prev_el) =
        cached_snap.and_then(|snap| snap.elements.iter().find(|el| el.ref_id == ref_id))
        && !element_identity_matches(prev_el, live_el)
    {
        return Err(BrowserBackendError::new(
            ErrorCode::BadRequest,
            "BROWSER_STALE_REF",
            format!("element ref `{ref_id}` changed in live DOM since the last observed snapshot"),
        )
        .with_remediation("Re-read tabs/<id>/snapshot.txt and re-target the updated ref."));
    }
    Ok(())
}

fn element_identity_matches(prev: &BrowserElement, live: &BrowserElement) -> bool {
    prev.role == live.role
        && prev.name == live.name
        && prev.input_type == live.input_type
        && prev.href == live.href
        && prev.sensitive == live.sensitive
        && prev.in_form == live.in_form
}

/// Host-only environment variable carrying the per-launch 256-bit confirmation HMAC key into
/// a confined `browser-fileserver` subprocess (never exposed in AgentFS, status, or child Chrome).
pub const BROWSER_HOST_CONFIRM_KEY_ENV: &str = "ALAN_BROWSERFS_HOST_CONFIRM_KEY";

/// Generate a fresh per-launch 32-byte random key for Host-authenticated yield confirmations.
pub fn generate_browser_confirm_key() -> [u8; 32] {
    let mut key = [0u8; 32];
    key[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    key[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    key
}

/// Parse a 64-character hex-encoded 32-byte Host confirmation key.
pub fn parse_browser_confirm_key_hex(raw: &str) -> Option<[u8; 32]> {
    let bytes = hex::decode(raw.trim()).ok()?;
    bytes.try_into().ok()
}

/// Compute an RFC 2104 HMAC-SHA256 hex tag authenticating a Host `confirm_yield` decision.
pub fn compute_browser_confirm_mac(key: &[u8; 32], yield_id: &str, approve: bool) -> String {
    let decision = if approve { "approve" } else { "reject" };
    hex::encode(hmac_sha256_domain(
        key,
        b"alan-browser-confirm-v1\0",
        &[yield_id, decision],
    ))
}

/// Constant-time verification of a Host `confirm_yield` HMAC-SHA256 hex tag.
pub fn verify_browser_confirm_mac(
    key: &[u8; 32],
    yield_id: &str,
    approve: bool,
    provided_hex: &str,
) -> bool {
    let decision = if approve { "approve" } else { "reject" };
    verify_hmac_hex(
        hmac_sha256_domain(key, b"alan-browser-confirm-v1\0", &[yield_id, decision]),
        provided_hex,
    )
}

/// Compute an RFC 2104 HMAC-SHA256 hex tag authenticating a Host takeover `release` command.
pub fn compute_browser_release_mac(key: &[u8; 32], tab_id: &str) -> String {
    hex::encode(hmac_sha256_domain(
        key,
        b"alan-browser-release-v1\0",
        &[tab_id],
    ))
}

/// Constant-time verification of a Host takeover `release` HMAC-SHA256 hex tag.
pub fn verify_browser_release_mac(key: &[u8; 32], tab_id: &str, provided_hex: &str) -> bool {
    verify_hmac_hex(
        hmac_sha256_domain(key, b"alan-browser-release-v1\0", &[tab_id]),
        provided_hex,
    )
}

fn verify_hmac_hex(expected: [u8; 32], provided_hex: &str) -> bool {
    let Ok(provided) = hex::decode(provided_hex.trim()) else {
        return false;
    };
    if provided.len() != 32 {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in expected.iter().zip(provided.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

fn hmac_sha256_domain(key: &[u8; 32], domain: &[u8], fields: &[&str]) -> [u8; 32] {
    const BLOCK_LEN: usize = 64;
    let mut ipad = [0x36u8; BLOCK_LEN];
    let mut opad = [0x5cu8; BLOCK_LEN];
    for (i, byte) in key.iter().enumerate() {
        ipad[i] ^= byte;
        opad[i] ^= byte;
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(domain);
    for (idx, field) in fields.iter().enumerate() {
        if idx > 0 {
            inner.update(b"\0");
        }
        inner.update(field.as_bytes());
    }
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    outer.finalize().into()
}
