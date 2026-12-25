//! App/window resolution, snapshot/screen capture, guarded actuation, and `ctl` execution
//! for [`super::DesktopFs`].

use std::collections::BTreeMap;

use alan_ap::ErrorCode;
use base64::Engine;
use chrono::Utc;
use serde_json::Value;

use super::DesktopFs;
use super::nsh_bridge::{
    NshActEvaluation, NshBridgeEndpoint, build_nsh_act_params, evaluate_nsh_act_result,
    extract_ui_elements_from_nsh_snapshot, redact_nsh_confirm_tokens,
};
use super::policy::{
    action_fingerprint, check_target_window_sensitivity_in, check_visible_window_sensitivity_in,
    classify_sensitive_app, classify_sensitive_window, is_elevated_system_auth_window,
    normalize_app_key, snapshot_fingerprint, valid_app_id, validate_target_window_id,
    window_belongs_to_app,
};
use super::tree::{ActuationOverlayGuard, PendingYieldDraft, encode_pretty_json};
use super::types::{
    DesktopActionOutcome, DesktopActionReceipt, DesktopActionRequest, DesktopAppDriver,
    DesktopAppRecord, DesktopBackendError, DesktopPoint, DesktopScreenPayload, DesktopSnapshot,
    DesktopWindowInfo, DesktopYieldKind, MAX_SCREEN_CAPTURE_BYTES,
};

enum ActionPrepErr {
    Terminal(DesktopActionOutcome, String),
    Yield(DesktopYieldKind),
}

impl DesktopFs {
    async fn discover_nsh_bridges(&self) -> BTreeMap<String, NshBridgeEndpoint> {
        let nsh_endpoints = self.nsh_bridge.discover_all().await;
        let mut bridge_by_key: BTreeMap<String, NshBridgeEndpoint> = BTreeMap::new();
        let mut bridge_ids = Vec::with_capacity(nsh_endpoints.len());
        for ep in nsh_endpoints {
            bridge_ids.push(ep.app_id.clone());
            bridge_by_key.insert(normalize_app_key(&ep.app_id), ep);
        }
        bridge_ids.sort();
        bridge_ids.dedup();
        self.state.lock().await.nsh_bridges_discovered = bridge_ids;
        bridge_by_key
    }

    pub(super) async fn resolve_discovered_apps(
        &self,
    ) -> Result<(Vec<DesktopAppRecord>, BTreeMap<String, NshBridgeEndpoint>), ErrorCode> {
        self.resolve_discovered_apps_with_windows(None).await
    }

    async fn resolve_discovered_apps_with_windows(
        &self,
        preloaded_windows: Option<&[DesktopWindowInfo]>,
    ) -> Result<(Vec<DesktopAppRecord>, BTreeMap<String, NshBridgeEndpoint>), ErrorCode> {
        let mut bridge_by_key = self.discover_nsh_bridges().await;
        let platform_apps = match self.platform.list_apps().await {
            Ok(apps) => apps,
            Err(err) => {
                self.state
                    .lock()
                    .await
                    .record_error(format!("list_apps failed: {err}"));
                if bridge_by_key.is_empty() {
                    return Err(err.code);
                }
                Vec::new()
            }
        };
        let fetched_windows;
        let windows = match preloaded_windows {
            Some(ws) => ws,
            None => {
                fetched_windows = self.platform.list_windows().await.unwrap_or_default();
                &fetched_windows
            }
        };
        let allowlist = self.state.lock().await.allowlist.clone();

        let mut merged: BTreeMap<String, DesktopAppRecord> = BTreeMap::new();
        for mut app in platform_apps {
            let key = normalize_app_key(&app.id);
            let matched_bridge = bridge_by_key
                .get(&key)
                .or_else(|| {
                    app.bundle_id
                        .as_deref()
                        .and_then(|b| bridge_by_key.get(&normalize_app_key(b)))
                })
                .or_else(|| bridge_by_key.get(&normalize_app_key(&app.display_name)));
            if let Some(ep) = matched_bridge {
                app.driver = DesktopAppDriver::NshAgent;
                app.nsh_protocol = Some(ep.protocol.clone());
                bridge_by_key.insert(key.clone(), ep.clone());
            } else {
                app.driver = DesktopAppDriver::Accessibility;
                app.nsh_protocol = None;
            }
            app.allowlisted = allowlist.allows(&app.id, app.bundle_id.as_deref());
            app.sensitive_surface =
                classify_sensitive_app(&app.id, app.bundle_id.as_deref(), &app.display_name)
                    .map(|m| m.kind.as_str().to_string());
            app.active_window_count = windows
                .iter()
                .filter(|w| w.visible && window_belongs_to_app(w, &app))
                .count();
            merged.insert(key, app);
        }

        // Also surface `nsh-agent/0.3` apps discovered via sockets even if native OS app list
        // is empty (for example on Linux hosts).
        for ep in bridge_by_key.values() {
            let key = normalize_app_key(&ep.app_id);
            merged.entry(key).or_insert_with(|| {
                let allowlisted = allowlist.allows(&ep.app_id, None);
                let sensitive_surface = classify_sensitive_app(&ep.app_id, None, &ep.app_id)
                    .map(|m| m.kind.as_str().to_string());
                DesktopAppRecord {
                    id: ep.app_id.clone(),
                    bundle_id: None,
                    display_name: ep.app_id.clone(),
                    pid: ep.pid,
                    driver: DesktopAppDriver::NshAgent,
                    nsh_protocol: Some(ep.protocol.clone()),
                    allowlisted,
                    sensitive_surface,
                    active_window_count: 0,
                }
            });
        }

        let mut list: Vec<DesktopAppRecord> = merged.into_values().collect();
        list.sort_by(|a, b| a.id.cmp(&b.id));
        Ok((list, bridge_by_key))
    }

    pub(super) async fn resolve_allowlisted_app(
        &self,
        raw_id: &str,
    ) -> Result<(DesktopAppRecord, Option<NshBridgeEndpoint>), ErrorCode> {
        self.resolve_allowlisted_app_with_windows(raw_id, None)
            .await
    }

    async fn resolve_allowlisted_app_with_windows(
        &self,
        raw_id: &str,
        preloaded_windows: Option<&[DesktopWindowInfo]>,
    ) -> Result<(DesktopAppRecord, Option<NshBridgeEndpoint>), ErrorCode> {
        if !valid_app_id(raw_id) {
            return Err(ErrorCode::NotFound);
        }
        let target_key = normalize_app_key(raw_id);
        let (apps, bridges) = self
            .resolve_discovered_apps_with_windows(preloaded_windows)
            .await?;
        let found = apps.into_iter().find(|app| {
            normalize_app_key(&app.id) == target_key
                || app
                    .bundle_id
                    .as_deref()
                    .is_some_and(|b| normalize_app_key(b) == target_key)
        });
        let allowlisted_direct = self
            .state
            .lock()
            .await
            .allowlist
            .allows(raw_id, found.as_ref().and_then(|a| a.bundle_id.as_deref()));

        if !allowlisted_direct {
            self.state.lock().await.record_error(format!(
                "app `{raw_id}` denied fail-closed: not in explicit per-app allowlist"
            ));
            return Err(ErrorCode::NoAccess);
        }
        let app = found.ok_or(ErrorCode::NotFound)?;
        let bridge = bridges
            .get(&normalize_app_key(&app.id))
            .or_else(|| {
                app.bundle_id
                    .as_deref()
                    .and_then(|b| bridges.get(&normalize_app_key(b)))
            })
            .cloned();
        Ok((app, bridge))
    }

    pub(super) async fn resolve_allowlisted_windows(
        &self,
    ) -> Result<Vec<DesktopWindowInfo>, ErrorCode> {
        let windows = self.platform.list_windows().await.map_err(|err| err.code)?;
        Ok(self.filter_allowlisted_windows(windows).await)
    }

    async fn filter_allowlisted_windows(
        &self,
        windows: Vec<DesktopWindowInfo>,
    ) -> Vec<DesktopWindowInfo> {
        let bridges = self.discover_nsh_bridges().await;
        let allowlist = self.state.lock().await.allowlist.clone();
        let mut out = Vec::new();
        for mut win in windows {
            if !win.visible || !allowlist.allows(&win.app_id, win.bundle_id.as_deref()) {
                continue;
            }
            if classify_sensitive_app(&win.app_id, win.bundle_id.as_deref(), &win.app_name)
                .is_some_and(|m| m.kind.gates_snapshot())
                || classify_sensitive_window(&win.title).is_some()
            {
                continue;
            }
            let key = normalize_app_key(&win.app_id);
            if bridges.contains_key(&key)
                || win
                    .bundle_id
                    .as_deref()
                    .is_some_and(|b| bridges.contains_key(&normalize_app_key(b)))
            {
                win.driver = DesktopAppDriver::NshAgent;
            }
            out.push(win);
        }
        out.sort_by_key(|w| w.window_id);
        out
    }

    pub(super) async fn read_screen_payload(&self) -> Result<Vec<u8>, ErrorCode> {
        if self.takeover.is_active() {
            self.state
                .lock()
                .await
                .record_error("screen capture blocked while Takeover is active");
            return Err(ErrorCode::NoAccess);
        }
        if self.refresh_secure_input().await? {
            self.state
                .lock()
                .await
                .record_error("screen capture suspended: OS secure input is active");
            return Err(ErrorCode::NoAccess);
        }
        // Fail closed when window enumeration fails; never capture an uninspected desktop.
        let all_windows = match self.platform.list_windows().await {
            Ok(windows) => windows,
            Err(err) => {
                self.state.lock().await.record_error(format!(
                    "screen capture failed closed: unable to inspect visible windows ({err})"
                ));
                return Err(ErrorCode::NoAccess);
            }
        };
        // Check EVERY visible window (not just focused) so background Keychain/password-manager
        // windows or elevated auth sheets are never captured into `/mnt/desktop/screen`.
        for win in all_windows.iter().filter(|w| w.visible) {
            if let Some(sensitive) =
                classify_sensitive_app(&win.app_id, win.bundle_id.as_deref(), &win.app_name)
                && sensitive.kind.gates_snapshot()
            {
                self.state.lock().await.record_error(format!(
                    "screen capture blocked while sensitive credential app `{}` is visible",
                    win.app_id
                ));
                return Err(ErrorCode::NoAccess);
            }
            if let Some(sensitive) = classify_sensitive_window(&win.title) {
                self.state.lock().await.record_error(format!(
                    "screen capture blocked while sensitive dialog is visible: {}",
                    sensitive.reason
                ));
                return Err(ErrorCode::NoAccess);
            }
        }

        // Reuse the single `list_windows` probe above instead of spawning a duplicate OS query.
        let allowlisted_windows = self.filter_allowlisted_windows(all_windows).await;
        let allow_full_screen = self.state.lock().await.allow_full_screen_capture;
        let (capture_window_id, capture_scope) = if allow_full_screen {
            (None, "full_screen".to_string())
        } else {
            let Some(target) = allowlisted_windows
                .iter()
                .find(|w| w.focused && w.window_id != 0)
                .or_else(|| allowlisted_windows.iter().find(|w| w.window_id != 0))
            else {
                self.state.lock().await.record_error(
                    "screen capture denied: no visible allowlisted window to capture (whole-screen capture is disabled)",
                );
                return Err(ErrorCode::NoAccess);
            };
            (Some(target.window_id), "window".to_string())
        };

        let capture = match self.platform.capture_screen(capture_window_id).await {
            Ok(cap) => cap,
            Err(err) => {
                self.state
                    .lock()
                    .await
                    .record_error(format!("screen capture failed: {err}"));
                return Err(err.code);
            }
        };
        if capture.bytes.len() > MAX_SCREEN_CAPTURE_BYTES {
            self.state
                .lock()
                .await
                .record_error("screen capture exceeded maximum allowed payload size");
            return Err(ErrorCode::Io);
        }
        let overlay_visible = self.state.lock().await.overlay.visible;
        let payload = DesktopScreenPayload {
            format: capture.format,
            mime_type: capture.mime_type,
            width: capture.width,
            height: capture.height,
            captured_at: capture.captured_at,
            capture_scope,
            captured_window_id: capture_window_id,
            data_base64: base64::engine::general_purpose::STANDARD.encode(&capture.bytes),
            allowlisted_windows,
            overlay_visible,
        };
        encode_pretty_json(&payload)
    }

    pub(super) async fn read_app_snapshot(&self, app_id: &str) -> Result<Vec<u8>, ErrorCode> {
        if self.takeover.is_active() {
            self.state
                .lock()
                .await
                .record_error("snapshot rejected: Takeover halt is active");
            return Err(ErrorCode::NoAccess);
        }
        if self.refresh_secure_input().await? {
            self.state
                .lock()
                .await
                .record_error("snapshot suspended: OS secure input is active");
            return Err(ErrorCode::NoAccess);
        }
        let all_windows = match self.platform.list_windows().await {
            Ok(windows) => windows,
            Err(err) => {
                self.state.lock().await.record_error(format!(
                    "window sensitivity check failed closed: unable to list windows ({err})"
                ));
                return Err(ErrorCode::NoAccess);
            }
        };
        let (app, bridge) = self
            .resolve_allowlisted_app_with_windows(app_id, Some(&all_windows))
            .await?;
        let sensitive_snapshot =
            classify_sensitive_app(&app.id, app.bundle_id.as_deref(), &app.display_name)
                .filter(|m| m.kind.gates_snapshot())
                .or_else(|| check_target_window_sensitivity_in(&all_windows, &app));
        if let Some(sensitive) = sensitive_snapshot {
            let fp = snapshot_fingerprint(&app.id);
            let approved = self.state.lock().await.consume_any_approved_yield(
                &app.id,
                &fp,
                DesktopYieldKind::SensitiveSurface,
            );
            if !approved {
                let yield_req = self
                    .state
                    .lock()
                    .await
                    .register_pending_yield(PendingYieldDraft {
                        kind: DesktopYieldKind::SensitiveSurface,
                        app_id: app.id.clone(),
                        bundle_id: app.bundle_id.clone(),
                        reason: sensitive.reason.clone(),
                        action_summary: format!("snapshot({})", app.id),
                        action_fingerprint: fp,
                        confirm_tokens: BTreeMap::new(),
                        satisfied_prior_kinds: Vec::new(),
                    });
                self.state.lock().await.record_error(format!(
                    "{} (yield: {})",
                    sensitive.reason, yield_req.yield_id
                ));
                self.publish_pending_yields().await;
                return Err(ErrorCode::NoAccess);
            }
        }

        let windows: Vec<DesktopWindowInfo> = self
            .filter_allowlisted_windows(all_windows)
            .await
            .into_iter()
            .filter(|w| window_belongs_to_app(w, &app))
            .collect();

        // Always prefer `nsh-agent/0.3` semantic bridge over Accessibility scraping.
        if let Some(endpoint) = bridge {
            let raw = match self.nsh_bridge.snapshot(&endpoint).await {
                Ok(raw) => raw,
                Err(err) => {
                    self.state
                        .lock()
                        .await
                        .record_error(format!("nsh-agent/0.3 snapshot failed: {err}"));
                    return Err(err.code);
                }
            };
            let elements = extract_ui_elements_from_nsh_snapshot(&raw);
            let revision = self.state.lock().await.next_snapshot_revision();
            let snapshot = DesktopSnapshot {
                app_id: app.id,
                driver: DesktopAppDriver::NshAgent,
                protocol: Some(endpoint.protocol),
                captured_at: Utc::now().to_rfc3339(),
                revision,
                windows,
                elements,
                nsh_snapshot: Some(raw),
            };
            return encode_pretty_json(&snapshot);
        }

        let mut snapshot = match self.platform.accessibility_snapshot(&app).await {
            Ok(snap) => snap,
            Err(err) => {
                self.state
                    .lock()
                    .await
                    .record_error(format!("accessibility snapshot failed: {err}"));
                return Err(err.code);
            }
        };
        if snapshot.windows.is_empty() {
            snapshot.windows = windows;
        }
        snapshot.driver = DesktopAppDriver::Accessibility;
        encode_pretty_json(&snapshot)
    }

    async fn record_yield_gate(
        &self,
        req_id: String,
        driver: DesktopAppDriver,
        draft: PendingYieldDraft,
        raw_result: Option<Value>,
    ) -> ErrorCode {
        let app_id = draft.app_id.clone();
        let reason = draft.reason.clone();
        let yield_req = self.state.lock().await.register_pending_yield(draft);
        let receipt = DesktopActionReceipt {
            request_id: req_id,
            app_id: app_id.clone(),
            driver,
            outcome: DesktopActionOutcome::YieldRequired,
            yield_request: Some(yield_req.clone()),
            result: raw_result.map(|v| redact_nsh_confirm_tokens(&v)),
            message: reason.clone(),
            completed_at: Utc::now().to_rfc3339(),
        };
        {
            let mut state = self.state.lock().await;
            state.set_receipt(&app_id, receipt);
            state.record_error(format!("{reason} (yield: {})", yield_req.yield_id));
        }
        self.publish_pending_yields().await;
        ErrorCode::NoAccess
    }

    async fn record_terminal_receipt(
        &self,
        req_id: String,
        app_id: &str,
        driver: DesktopAppDriver,
        outcome: DesktopActionOutcome,
        result: Option<Value>,
        message: String,
    ) {
        let receipt = DesktopActionReceipt {
            request_id: req_id,
            app_id: app_id.to_string(),
            driver,
            outcome,
            yield_request: None,
            result: result.map(|v| redact_nsh_confirm_tokens(&v)),
            message: message.clone(),
            completed_at: Utc::now().to_rfc3339(),
        };
        let mut state = self.state.lock().await;
        state.set_receipt(app_id, receipt);
        if outcome == DesktopActionOutcome::Completed {
            state.clear_error();
        } else {
            state.record_error(message);
        }
    }

    /// Register or clear the trusted click-through Companion presence overlay window identity
    /// so coordinate-hit validation skips ONLY that trusted overlay without weakening occlusion
    /// checks for `Alan.app`'s normal windows or any unrelated foreground window.
    pub async fn set_trusted_overlay_window(
        &self,
        overlay: Option<super::types::TrustedOverlayWindow>,
    ) {
        let mut state = self.state.lock().await;
        state.trusted_overlay = overlay;
        state.bump(&super::tree::Node::WindowsDir);
    }

    async fn validate_coordinate_point(
        &self,
        windows: &[DesktopWindowInfo],
        app: &DesktopAppRecord,
        window_id: Option<u64>,
        point: DesktopPoint,
    ) -> Result<(), (ErrorCode, String)> {
        let trusted_overlay = self.state.lock().await.trusted_overlay.clone();
        // `list_windows()` returns visible windows in front-to-back z-order (matching macOS
        // `CGWindowListCopyWindowInfo`). Skip ONLY the trusted click-through Companion presence
        // overlay so foreground/floating windows of `Alan.app` or other apps still fail closed.
        let Some(topmost) = windows
            .iter()
            .filter(|w| {
                w.visible
                    && !trusted_overlay
                        .as_ref()
                        .is_some_and(|ov| ov.matches_window_info(w))
            })
            .find(|w| w.bounds.contains(point))
        else {
            return Err((
                ErrorCode::NoAccess,
                format!(
                    "coordinate ({}, {}) is outside visible window bounds of allowlisted app `{}`",
                    point.x, point.y, app.id
                ),
            ));
        };
        if !window_belongs_to_app(topmost, app) {
            return Err((
                ErrorCode::NoAccess,
                format!(
                    "coordinate ({}, {}) is occluded by foreground window `{}` owned by `{}`",
                    point.x, point.y, topmost.title, topmost.app_id
                ),
            ));
        }
        if let Some(wanted) = window_id
            && topmost.window_id != wanted
        {
            return Err((
                ErrorCode::NoAccess,
                format!(
                    "coordinate ({}, {}) hits window `{}` rather than requested target window `{wanted}`",
                    point.x, point.y, topmost.window_id
                ),
            ));
        }
        Ok(())
    }

    pub(super) async fn execute_app_action(
        &self,
        app_id: &str,
        request: DesktopActionRequest,
    ) -> Result<(), ErrorCode> {
        request.validate()?;
        // Capture the cancellation baseline BEFORE resolving app authority or awaiting
        // async probes so any concurrent `disallow_app` / `ctl disallow` / Takeover cannot
        // be missed across awaits.
        let initial_signal = self.takeover.begin_signal();
        let all_windows = match self.platform.list_windows().await {
            Ok(windows) => windows,
            Err(err) => {
                self.state.lock().await.record_error(format!(
                    "actuation failed closed: unable to inspect visible windows ({err})"
                ));
                return Err(ErrorCode::NoAccess);
            }
        };
        let (app, bridge) = self
            .resolve_allowlisted_app_with_windows(app_id, Some(&all_windows))
            .await?;
        let route_via_nsh = bridge.is_some()
            && !(request.action == "focus"
                && request.target_ref.is_none()
                && request.steps.is_empty());
        let driver = if route_via_nsh {
            DesktopAppDriver::NshAgent
        } else {
            DesktopAppDriver::Accessibility
        };
        let req_id = self.state.lock().await.next_request_id();
        let action_summary = request.summary();
        let fingerprint = action_fingerprint(&app.id, &request);

        // 1. Takeover gate (fail closed immediately).
        let mut cancel_signal = match initial_signal {
            Ok(sig) if !self.takeover.is_active() => sig,
            _ => {
                self.record_terminal_receipt(
                    req_id,
                    &app.id,
                    driver,
                    DesktopActionOutcome::CancelledByTakeover,
                    None,
                    "actuation rejected: Takeover halt is active".to_string(),
                )
                .await;
                return Err(ErrorCode::NoAccess);
            }
        };

        // 2. Secure-input detection (auto-suspend overlay + fail closed; never overridable).
        if self.refresh_secure_input().await? {
            self.record_terminal_receipt(
                req_id,
                &app.id,
                driver,
                DesktopActionOutcome::SuspendedSecureInput,
                None,
                "actuation suspended: OS secure input is active".to_string(),
            )
            .await;
            return Err(ErrorCode::NoAccess);
        }

        // 3. Global & target visible sensitive-surface gate (matching `read_screen_payload`):
        //    - Elevated OS auth sheets (`SecurityAgent`, `LocalAuthenticationUIAgent`,
        //      `CoreServicesUIAgent`) hard-block actuation immediately.
        //    - Any other visible credential/password-manager app or sensitive dialog window
        //      gates actuation behind single-action `SensitiveSurface` human Yield.
        if let Some(auth_win) = all_windows
            .iter()
            .find(|w| w.visible && is_elevated_system_auth_window(w))
        {
            self.record_terminal_receipt(
                req_id,
                &app.id,
                driver,
                DesktopActionOutcome::Denied,
                None,
                format!(
                    "actuation blocked while elevated OS auth prompt `{}` is visible",
                    auth_win.app_id
                ),
            )
            .await;
            return Err(ErrorCode::NoAccess);
        }
        let sensitive_match =
            classify_sensitive_app(&app.id, app.bundle_id.as_deref(), &app.display_name)
                .or_else(|| check_visible_window_sensitivity_in(&all_windows, &app));
        // 4. Target window_id and coordinate-click bounds enforcement before claiming Yield
        //    approvals so an invalid target never consumes a human approval token.
        if !route_via_nsh {
            if let Some(point) = request.point {
                if let Err((code, reason)) = self
                    .validate_coordinate_point(&all_windows, &app, request.window_id, point)
                    .await
                {
                    self.record_terminal_receipt(
                        req_id,
                        &app.id,
                        driver,
                        DesktopActionOutcome::Denied,
                        None,
                        reason,
                    )
                    .await;
                    return Err(code);
                }
            } else if let Some(wanted_wid) = request.window_id
                && let Err((code, reason)) =
                    validate_target_window_id(&all_windows, &app, wanted_wid)
            {
                self.record_terminal_receipt(
                    req_id,
                    &app.id,
                    driver,
                    DesktopActionOutcome::Denied,
                    None,
                    reason,
                )
                .await;
                return Err(code);
            }
        }

        // 5 & 6. Atomically revalidate live authority (Takeover, in-flight cancellation,
        //        allowlist membership, read-only, secure input), claim single-use Yield
        //        approvals, and arm the click-through presence overlay in ONE critical section
        //        so concurrent `disallow_app` / Takeover revocation cannot race past dispatch.
        let approval_ids = request.approval_ids();
        let prep_result = {
            let mut state = self.state.lock().await;
            if self.takeover.is_active() {
                Err(ActionPrepErr::Terminal(
                    DesktopActionOutcome::CancelledByTakeover,
                    "actuation rejected: Takeover halt is active".to_string(),
                ))
            } else if cancel_signal.is_cancelled()
                || !state.allowlist.allows(&app.id, app.bundle_id.as_deref())
            {
                Err(ActionPrepErr::Terminal(
                    DesktopActionOutcome::Denied,
                    format!(
                        "actuation cancelled before dispatch: allowlist grant for `{}` was revoked",
                        app.id
                    ),
                ))
            } else if state.read_only {
                Err(ActionPrepErr::Terminal(
                    DesktopActionOutcome::Denied,
                    "actuation rejected: desktopfs is mounted read-only".to_string(),
                ))
            } else if state.secure_input_active {
                Err(ActionPrepErr::Terminal(
                    DesktopActionOutcome::SuspendedSecureInput,
                    "actuation suspended: OS secure input is active".to_string(),
                ))
            } else {
                let required_prior = if sensitive_match.is_some() {
                    Some(DesktopYieldKind::SensitiveSurface)
                } else if state.context_tainted {
                    Some(DesktopYieldKind::TaintedContext)
                } else {
                    None
                };
                match state.claim_action_approvals(
                    &approval_ids,
                    &app.id,
                    &fingerprint,
                    required_prior,
                    route_via_nsh,
                ) {
                    Ok(claimed) => {
                        let (active_overlay, active_count) =
                            state.begin_actuation_overlay(&app.id, &action_summary, request.point);
                        Ok((claimed, active_overlay, active_count))
                    }
                    Err(missing_kind) => Err(ActionPrepErr::Yield(missing_kind)),
                }
            }
        };
        let (claimed, active_overlay, active_count) = match prep_result {
            Ok(triple) => triple,
            Err(ActionPrepErr::Yield(missing_kind)) => {
                let reason = match missing_kind {
                    DesktopYieldKind::SensitiveSurface => sensitive_match
                        .map(|m| m.reason)
                        .unwrap_or_else(|| format!("target `{}` is a sensitive surface", app.id)),
                    DesktopYieldKind::TaintedContext => format!(
                        "context_tainted is active: mutating `{}` requires single-action human Yield confirmation",
                        app.id
                    ),
                    DesktopYieldKind::ConfirmTokenRequired => {
                        format!("mutating `{}` requires single-action confirmation", app.id)
                    }
                };
                return Err(self
                    .record_yield_gate(
                        req_id,
                        driver,
                        PendingYieldDraft {
                            kind: missing_kind,
                            app_id: app.id.clone(),
                            bundle_id: app.bundle_id.clone(),
                            reason,
                            action_summary,
                            action_fingerprint: fingerprint,
                            confirm_tokens: BTreeMap::new(),
                            satisfied_prior_kinds: Vec::new(),
                        },
                        None,
                    )
                    .await);
            }
            Err(ActionPrepErr::Terminal(outcome, reason)) => {
                self.record_terminal_receipt(req_id, &app.id, driver, outcome, None, reason)
                    .await;
                return Err(ErrorCode::NoAccess);
            }
        };
        let injected_confirm_tokens = claimed.confirm_tokens;

        // 7. Arm drop-safe click-through overlay guard and verify a visible presence overlay
        //    renderer actually displays the indicator before dispatching any GUI mutation,
        //    racing against Takeover/allowlist cancellation so waiting never blocks revocation.
        let overlay_guard = ActuationOverlayGuard::arm(self, active_count);
        let overlay_res = tokio::select! {
            biased;
            () = cancel_signal.cancelled() => Err(DesktopBackendError::new(
                ErrorCode::NoAccess,
                "actuation cancelled while awaiting visible presence overlay confirmation",
            )),
            res = self.try_activate_overlay(&active_overlay) => res,
        };
        if let Err(err) = overlay_res {
            overlay_guard.finish().await;
            let outcome = if self.takeover.is_active() || cancel_signal.is_cancelled() {
                DesktopActionOutcome::CancelledByTakeover
            } else {
                DesktopActionOutcome::Denied
            };
            self.record_terminal_receipt(req_id, &app.id, driver, outcome, None, err.message)
                .await;
            return Err(err.code);
        }

        enum DispatchOutcome {
            Completed(Value),
            CancelledPreDispatch,
            CancelledAfterNshDispatch,
            CancelledLocal,
            Failed(DesktopBackendError),
        }

        let dispatch = if route_via_nsh && let Some(endpoint) = bridge {
            let params = match build_nsh_act_params(&request, &injected_confirm_tokens) {
                Ok(params) => params,
                Err(code) => {
                    overlay_guard.finish().await;
                    return Err(code);
                }
            };
            if self.takeover.is_active() || cancel_signal.is_cancelled() {
                DispatchOutcome::CancelledPreDispatch
            } else {
                let mut race_cancel = cancel_signal.clone();
                tokio::select! {
                    biased;
                    () = race_cancel.cancelled() => DispatchOutcome::CancelledAfterNshDispatch,
                    res = self.nsh_bridge.act(&endpoint, params) => match res {
                        Ok(value) => DispatchOutcome::Completed(value),
                        Err(err) => DispatchOutcome::Failed(err),
                    },
                }
            }
        } else if self.takeover.is_active() || cancel_signal.is_cancelled() {
            DispatchOutcome::CancelledPreDispatch
        } else {
            let platform_cancel = cancel_signal.clone();
            tokio::select! {
                biased;
                () = cancel_signal.cancelled() => DispatchOutcome::CancelledLocal,
                res = self.platform.accessibility_act(&app, &request, platform_cancel) => match res {
                    Ok(value) => DispatchOutcome::Completed(value),
                    Err(err) if self.takeover.is_active() || cancel_signal.is_cancelled() => {
                        let _ = err;
                        DispatchOutcome::CancelledLocal
                    }
                    Err(err) => DispatchOutcome::Failed(err),
                },
            }
        };

        overlay_guard.finish().await;

        match dispatch {
            DispatchOutcome::CancelledPreDispatch | DispatchOutcome::CancelledLocal => {
                self.takeover.record_cancelled_action();
                let _ = self.platform.cancel_pending_actuation().await;
                self.record_terminal_receipt(
                    req_id,
                    &app.id,
                    driver,
                    DesktopActionOutcome::CancelledByTakeover,
                    None,
                    "actuation halted immediately by Takeover".to_string(),
                )
                .await;
                Err(ErrorCode::NoAccess)
            }
            DispatchOutcome::CancelledAfterNshDispatch => {
                // Dropping the client IPC socket does NOT prove the remote `nsh-agent/0.3`
                // app aborted an already-queued request; preserve `UnknownOutcome` and direct
                // the caller to inspect `apps/<id>/snapshot` before retrying.
                self.takeover.record_cancelled_action();
                let _ = self.platform.cancel_pending_actuation().await;
                self.record_terminal_receipt(
                    req_id,
                    &app.id,
                    driver,
                    DesktopActionOutcome::UnknownOutcome,
                    None,
                    format!(
                        "cancelled after nsh-agent/0.3 IPC dispatch: the remote app may still execute the queued action; inspect apps/{}/snapshot before retrying",
                        app.id
                    ),
                )
                .await;
                Err(ErrorCode::NoAccess)
            }
            DispatchOutcome::Completed(value) => {
                if route_via_nsh {
                    match evaluate_nsh_act_result(&value) {
                        NshActEvaluation::ConfirmRequired {
                            confirm_tokens,
                            reason,
                        } => {
                            let mut merged_tokens = injected_confirm_tokens;
                            for (step_idx, tok) in confirm_tokens {
                                merged_tokens.insert(step_idx, tok);
                            }
                            return Err(self
                                .record_yield_gate(
                                    req_id,
                                    driver,
                                    PendingYieldDraft {
                                        kind: DesktopYieldKind::ConfirmTokenRequired,
                                        app_id: app.id.clone(),
                                        bundle_id: app.bundle_id.clone(),
                                        reason,
                                        action_summary,
                                        action_fingerprint: fingerprint,
                                        confirm_tokens: merged_tokens,
                                        satisfied_prior_kinds: claimed
                                            .prior_satisfied
                                            .into_iter()
                                            .collect(),
                                    },
                                    Some(value),
                                )
                                .await);
                        }
                        NshActEvaluation::PartialExecution {
                            completed_steps,
                            reason,
                        } => {
                            self.record_terminal_receipt(
                                req_id,
                                &app.id,
                                driver,
                                DesktopActionOutcome::UnknownOutcome,
                                Some(value),
                                format!(
                                    "partial batch execution (completed step indices {completed_steps:?}; {reason}): refusing whole-batch retry to avoid replaying completed effects; inspect apps/{}/snapshot and submit only remaining unexecuted steps",
                                    app.id
                                ),
                            )
                            .await;
                            return Err(ErrorCode::NoAccess);
                        }
                        NshActEvaluation::Failed { code, reason } => {
                            self.record_terminal_receipt(
                                req_id,
                                &app.id,
                                driver,
                                DesktopActionOutcome::Denied,
                                Some(value),
                                reason,
                            )
                            .await;
                            return Err(code);
                        }
                        NshActEvaluation::Succeeded => {}
                    }
                }
                self.record_terminal_receipt(
                    req_id,
                    &app.id,
                    driver,
                    DesktopActionOutcome::Completed,
                    Some(value),
                    "completed".to_string(),
                )
                .await;
                Ok(())
            }
            DispatchOutcome::Failed(err) => {
                // Preserve unknown outcomes on post-dispatch transport/timeout I/O failures so
                // callers inspect live app state instead of blindly duplicating non-idempotent UI actions.
                let (outcome, message) = if err.code == ErrorCode::Io {
                    (
                        DesktopActionOutcome::UnknownOutcome,
                        format!(
                            "unknown outcome after dispatch ({}): external UI state may have changed; inspect apps/{}/snapshot before retrying",
                            err.message, app.id
                        ),
                    )
                } else {
                    (DesktopActionOutcome::Denied, err.message)
                };
                self.record_terminal_receipt(req_id, &app.id, driver, outcome, None, message)
                    .await;
                Err(err.code)
            }
        }
    }
}
