//! App/window resolution, snapshot/screen capture, guarded actuation, and `ctl` execution
//! for [`super::DesktopFs`].

use std::collections::BTreeMap;

use alan_ap::ErrorCode;
use base64::Engine;
use chrono::Utc;
use serde_json::Value;

use super::DesktopFs;
use super::nsh_bridge::{
    NshBridgeEndpoint, build_nsh_act_params, extract_nsh_confirm_challenge,
    extract_ui_elements_from_nsh_snapshot,
};
use super::policy::{
    AppCtlCommand, SensitiveSurfaceMatch, TopCtlCommand, action_fingerprint,
    classify_sensitive_app, classify_sensitive_window, normalize_app_key, parse_app_ctl,
    parse_top_ctl, snapshot_fingerprint, valid_app_id,
};
use super::tree::{Node, PendingYieldDraft, encode_pretty_json};
use super::types::{
    DesktopActionOutcome, DesktopActionReceipt, DesktopActionRequest, DesktopAppDriver,
    DesktopAppRecord, DesktopBackendError, DesktopScreenPayload, DesktopSnapshot,
    DesktopWindowInfo, DesktopYieldKind, MAX_SCREEN_CAPTURE_BYTES,
};

impl DesktopFs {
    pub(super) async fn resolve_discovered_apps(
        &self,
    ) -> Result<(Vec<DesktopAppRecord>, BTreeMap<String, NshBridgeEndpoint>), ErrorCode> {
        let platform_apps = match self.platform.list_apps().await {
            Ok(apps) => apps,
            Err(err) => {
                self.state
                    .lock()
                    .await
                    .record_error(format!("list_apps failed: {err}"));
                return Err(err.code);
            }
        };
        let windows = self.platform.list_windows().await.unwrap_or_default();
        let nsh_endpoints = self.nsh_bridge.discover_all().await;

        let mut bridge_by_key: BTreeMap<String, NshBridgeEndpoint> = BTreeMap::new();
        let mut bridge_ids = Vec::with_capacity(nsh_endpoints.len());
        for ep in nsh_endpoints {
            bridge_ids.push(ep.app_id.clone());
            bridge_by_key.insert(normalize_app_key(&ep.app_id), ep);
        }
        bridge_ids.sort();
        bridge_ids.dedup();

        let allowlist = {
            let mut state = self.state.lock().await;
            state.nsh_bridges_discovered = bridge_ids;
            state.allowlist.clone()
        };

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
                .filter(|w| {
                    w.visible
                        && (normalize_app_key(&w.app_id) == key
                            || app
                                .bundle_id
                                .as_deref()
                                .zip(w.bundle_id.as_deref())
                                .is_some_and(|(a, b)| normalize_app_key(a) == normalize_app_key(b)))
                })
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
        if !valid_app_id(raw_id) {
            return Err(ErrorCode::NotFound);
        }
        let target_key = normalize_app_key(raw_id);
        let (apps, bridges) = self.resolve_discovered_apps().await?;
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
        let (_, bridges) = self.resolve_discovered_apps().await?;
        let windows = self.platform.list_windows().await.map_err(|err| err.code)?;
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
        Ok(out)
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
        let all_windows = self.platform.list_windows().await.unwrap_or_default();
        if let Some(focused) = all_windows.iter().find(|w| w.focused && w.visible) {
            if let Some(sensitive) = classify_sensitive_app(
                &focused.app_id,
                focused.bundle_id.as_deref(),
                &focused.app_name,
            ) && sensitive.kind.gates_snapshot()
            {
                self.state.lock().await.record_error(format!(
                    "screen capture blocked while sensitive credential app `{}` is focused",
                    focused.app_id
                ));
                return Err(ErrorCode::NoAccess);
            }
            if let Some(sensitive) = classify_sensitive_window(&focused.title) {
                self.state.lock().await.record_error(format!(
                    "screen capture blocked while sensitive dialog is focused: {}",
                    sensitive.reason
                ));
                return Err(ErrorCode::NoAccess);
            }
        }

        let capture = match self.platform.capture_screen().await {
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
        let allowlisted_windows = self.resolve_allowlisted_windows().await?;
        let overlay_visible = self.state.lock().await.overlay.visible;
        let payload = DesktopScreenPayload {
            format: capture.format,
            mime_type: capture.mime_type,
            width: capture.width,
            height: capture.height,
            captured_at: capture.captured_at,
            data_base64: base64::engine::general_purpose::STANDARD.encode(&capture.bytes),
            allowlisted_windows,
            overlay_visible,
        };
        encode_pretty_json(&payload)
    }

    pub(super) async fn read_app_snapshot(&self, app_id: &str) -> Result<Vec<u8>, ErrorCode> {
        if self.refresh_secure_input().await? {
            self.state
                .lock()
                .await
                .record_error("snapshot suspended: OS secure input is active");
            return Err(ErrorCode::NoAccess);
        }
        let (app, bridge) = self.resolve_allowlisted_app(app_id).await?;
        if let Some(sensitive) =
            classify_sensitive_app(&app.id, app.bundle_id.as_deref(), &app.display_name)
            && sensitive.kind.gates_snapshot()
        {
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
                        confirm_token: None,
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
            .resolve_allowlisted_windows()
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|w| normalize_app_key(&w.app_id) == normalize_app_key(&app.id))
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
            result: raw_result,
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
            result,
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

    pub(super) async fn execute_app_action(
        &self,
        app_id: &str,
        request: DesktopActionRequest,
    ) -> Result<(), ErrorCode> {
        request.validate()?;
        let (app, bridge) = self.resolve_allowlisted_app(app_id).await?;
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
        if self.takeover.is_active() {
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

        // 3 & 4. Sensitive-surface gate and context-taint gate (single-use human Yield;
        //        approving one action never clears `context_tainted`).
        let sensitive_match =
            classify_sensitive_app(&app.id, app.bundle_id.as_deref(), &app.display_name).or(self
                .check_target_window_sensitivity(&app, request.window_id)
                .await);
        let is_tainted = self.state.lock().await.context_tainted;
        if let Some(sensitive) = sensitive_match {
            let approved = self.state.lock().await.consume_approved_yield(
                request.human_yield_approval_id.as_deref(),
                &app.id,
                &fingerprint,
                DesktopYieldKind::SensitiveSurface,
            );
            if !approved {
                return Err(self
                    .record_yield_gate(
                        req_id,
                        driver,
                        PendingYieldDraft {
                            kind: DesktopYieldKind::SensitiveSurface,
                            app_id: app.id.clone(),
                            bundle_id: app.bundle_id.clone(),
                            reason: sensitive.reason,
                            action_summary,
                            action_fingerprint: fingerprint,
                            confirm_token: None,
                        },
                        None,
                    )
                    .await);
            }
        } else if is_tainted {
            let approved = self.state.lock().await.consume_approved_yield(
                request.human_yield_approval_id.as_deref(),
                &app.id,
                &fingerprint,
                DesktopYieldKind::TaintedContext,
            );
            if !approved {
                let reason = format!(
                    "context_tainted is active: mutating `{}` requires single-action human Yield confirmation",
                    app.id
                );
                return Err(self
                    .record_yield_gate(
                        req_id,
                        driver,
                        PendingYieldDraft {
                            kind: DesktopYieldKind::TaintedContext,
                            app_id: app.id.clone(),
                            bundle_id: app.bundle_id.clone(),
                            reason,
                            action_summary,
                            action_fingerprint: fingerprint,
                            confirm_token: None,
                        },
                        None,
                    )
                    .await);
            }
        }

        // 5. Acquire Takeover cancellation signal and display click-through overlay while acting.
        let mut cancel_signal = self.takeover.begin_signal()?;
        let active_overlay = self.state.lock().await.begin_actuation_overlay(
            &app.id,
            &action_summary,
            request.point,
        );
        self.publish_overlay(active_overlay).await;

        let exec_result = if route_via_nsh && let Some(endpoint) = bridge {
            let params = match build_nsh_act_params(&request) {
                Ok(params) => params,
                Err(code) => {
                    let ended = self
                        .state
                        .lock()
                        .await
                        .end_actuation_overlay(self.takeover.is_active());
                    self.publish_overlay(ended).await;
                    return Err(code);
                }
            };
            let mut race_cancel = cancel_signal.clone();
            tokio::select! {
                biased;
                () = race_cancel.cancelled() => {
                    Err(DesktopBackendError::new(
                        ErrorCode::NoAccess,
                        "nsh-agent/0.3 action cancelled immediately by Takeover",
                    ))
                }
                res = self.nsh_bridge.act(&endpoint, params) => res,
            }
        } else {
            let platform_cancel = cancel_signal.clone();
            tokio::select! {
                biased;
                () = cancel_signal.cancelled() => {
                    Err(DesktopBackendError::new(
                        ErrorCode::NoAccess,
                        "Accessibility action cancelled immediately by Takeover",
                    ))
                }
                res = self.platform.accessibility_act(&app, &request, platform_cancel) => res,
            }
        };

        let ended_overlay = self
            .state
            .lock()
            .await
            .end_actuation_overlay(self.takeover.is_active());
        self.publish_overlay(ended_overlay).await;

        if self.takeover.is_active() || cancel_signal.is_cancelled() {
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
            return Err(ErrorCode::NoAccess);
        }

        match exec_result {
            Ok(value) => {
                if let Some((confirm_token, reason)) = extract_nsh_confirm_challenge(&value) {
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
                                confirm_token,
                            },
                            Some(value),
                        )
                        .await);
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
            Err(err) => {
                self.record_terminal_receipt(
                    req_id,
                    &app.id,
                    driver,
                    DesktopActionOutcome::Denied,
                    None,
                    err.message,
                )
                .await;
                Err(err.code)
            }
        }
    }

    async fn check_target_window_sensitivity(
        &self,
        app: &DesktopAppRecord,
        window_id: Option<u64>,
    ) -> Option<SensitiveSurfaceMatch> {
        let windows = self.platform.list_windows().await.ok()?;
        let app_key = normalize_app_key(&app.id);
        for win in windows {
            let belongs = normalize_app_key(&win.app_id) == app_key
                || app
                    .bundle_id
                    .as_deref()
                    .zip(win.bundle_id.as_deref())
                    .is_some_and(|(a, b)| normalize_app_key(a) == normalize_app_key(b));
            if !belongs {
                continue;
            }
            if window_id.is_some_and(|wanted| win.window_id != wanted) {
                continue;
            }
            if window_id.is_none() && !win.focused && !win.visible {
                continue;
            }
            if let Some(matched) = classify_sensitive_window(&win.title) {
                return Some(matched);
            }
        }
        None
    }

    pub(super) async fn commit_top_ctl(&self, bytes: &[u8]) -> Result<(), ErrorCode> {
        match parse_top_ctl(bytes)? {
            TopCtlCommand::Refresh => {
                let _ = self.refresh_secure_input().await?;
                let _ = self.resolve_discovered_apps().await?;
                let mut state = self.state.lock().await;
                state.bump(&Node::AppsDir);
                state.bump(&Node::WindowsDir);
                state.bump(&Node::Status);
                Ok(())
            }
            TopCtlCommand::Takeover { reason } => {
                let _ = self.trigger_takeover(reason).await;
                Ok(())
            }
            TopCtlCommand::Cancel => {
                self.takeover.cancel_in_flight();
                let _ = self.platform.cancel_pending_actuation().await;
                Ok(())
            }
            TopCtlCommand::Disallow(app_id) => {
                let _ = self.disallow_app(&app_id).await;
                Ok(())
            }
            TopCtlCommand::Taint => {
                self.set_context_tainted(true).await;
                Ok(())
            }
        }
    }

    pub(super) async fn commit_app_ctl(&self, app_id: &str, bytes: &[u8]) -> Result<(), ErrorCode> {
        match parse_app_ctl(bytes)? {
            AppCtlCommand::Refresh => {
                let _ = self.refresh_secure_input().await?;
                let _ = self.resolve_allowlisted_app(app_id).await?;
                let mut state = self.state.lock().await;
                state.bump(&Node::AppMeta(app_id.to_string()));
                state.bump(&Node::AppSnapshot(app_id.to_string()));
                Ok(())
            }
            AppCtlCommand::Focus => {
                let req = DesktopActionRequest {
                    action: "focus".to_string(),
                    target_ref: None,
                    text: None,
                    value: None,
                    args: Vec::new(),
                    steps: Vec::new(),
                    point: None,
                    window_id: None,
                    confirm_token: None,
                    human_yield_approval_id: None,
                    reason: Some("focus via apps/<id>/ctl".to_string()),
                };
                self.execute_app_action(app_id, req).await
            }
            AppCtlCommand::Cancel => {
                let _ = self.resolve_allowlisted_app(app_id).await?;
                self.takeover.cancel_in_flight();
                let _ = self.platform.cancel_pending_actuation().await;
                Ok(())
            }
        }
    }
}
