//! Control-file (`ctl`) commit handlers for [`BrowserFs`].

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use alan_ap::ErrorCode;

use super::BrowserFs;
use super::act::{verify_browser_confirm_mac, verify_browser_release_mac};
use super::policy::{sanitize_url_for_record, validate_browser_url};
use super::tree::{
    Node, TabState, ctl_failure_receipt, ctl_takeover_receipt, parse_single_line_ctl,
};
use super::types::{
    BrowserBackend, BrowserBackendError, BrowserBackendKind, BrowserCtlReceipt, MAX_OPEN_TABS,
    TakeoverReason,
};

impl<B: BrowserBackend> BrowserFs<B> {
    pub(super) async fn commit_ctl(&self, bytes: &[u8]) -> Result<(), ErrorCode> {
        let cmd = parse_single_line_ctl(bytes)?;
        let parts: Vec<&str> = cmd.split_whitespace().collect();
        let active_backend = self.active_backend();
        match parts.as_slice() {
            ["open", raw_url] => {
                let url = validate_browser_url(raw_url)?;
                let current_tabs = self.sync_tabs_for(active_backend).await?;
                // Atomically reserve a pending-open slot under `state` before awaiting tab
                // creation so concurrent `open` commands can never exceed `MAX_OPEN_TABS`.
                let open_guard = {
                    let state = self.state.lock().await;
                    let existing = current_tabs
                        .len()
                        .max(state.visible_tab_ids(active_backend).len());
                    let counter = self.pending_open_counter(active_backend);
                    let reserved = counter.load(Ordering::SeqCst);
                    if existing.saturating_add(reserved) >= MAX_OPEN_TABS {
                        drop(state);
                        let err = BrowserBackendError::new(
                            ErrorCode::BadRequest,
                            "BROWSER_TAB_LIMIT_EXCEEDED",
                            format!(
                                "open tab limit ({MAX_OPEN_TABS}) reached; close an existing tab first"
                            ),
                        );
                        self.record_ctl_failure("open", None, active_backend, &err)
                            .await;
                        return Err(err.code);
                    }
                    counter.fetch_add(1, Ordering::SeqCst);
                    PendingOpenGuard(Arc::clone(counter))
                };
                // Bind creation strictly to `active_backend` (the same backend whose tabs were
                // listed and whose capacity slot was reserved) so an overlapping `switch_backend`
                // can never open a tab in the other browser or bypass its tab limit.
                match self.backend_open_tab(active_backend, &url).await {
                    Ok(mut tab) => {
                        tab.backend = active_backend;
                        let tab_id = tab.id.clone();
                        let key = (active_backend, tab_id.clone());
                        let receipt = BrowserCtlReceipt::ok(
                            "open",
                            Some(tab_id.clone()),
                            active_backend,
                            format!("opened tab `{tab_id}`"),
                        );
                        {
                            let mut state = self.state.lock().await;
                            state.tabs.insert(key.clone(), TabState::new(tab));
                            if self.active_backend() == active_backend {
                                state.active_tab_id = Some(key.clone());
                            }
                            state.last_opened_tab_id = Some(key);
                            state.last_ctl_result = Some(receipt);
                            state.last_error = None;
                            state.bump_tab_mutation_epoch();
                            state.bump_tab(active_backend, &tab_id);
                            // Release reservation under the same lock that recorded the tab so
                            // no concurrent `open` sees a gap between reservation and tab insert.
                            drop(open_guard);
                        }
                        self.emit_tab_event(
                            active_backend,
                            &tab_id,
                            "tab_opened",
                            format!("opened {}", sanitize_url_for_record(&url)),
                            None,
                            None,
                        )
                        .await;
                        Ok(())
                    }
                    Err(err) => {
                        drop(open_guard);
                        self.record_ctl_failure("open", None, active_backend, &err)
                            .await;
                        Err(err.code)
                    }
                }
            }
            ["close", tab_id] => {
                self.ensure_visible_tab(active_backend, tab_id).await?;
                match self.backend_close_tab(active_backend, tab_id).await {
                    Ok(()) => {
                        self.emit_tab_event(
                            active_backend,
                            tab_id,
                            "tab_closed",
                            "closed tab",
                            None,
                            None,
                        )
                        .await;
                        let key = (active_backend, (*tab_id).to_string());
                        let mut state = self.state.lock().await;
                        state.tabs.remove(&key);
                        state.active_takeovers.remove(&key);
                        state.clear_tab_confirmations(active_backend, tab_id);
                        state.prune_tab_versions(active_backend, tab_id);
                        state.bump_tab_mutation_epoch();
                        if state.active_tab_id.as_ref() == Some(&key) {
                            state.active_tab_id = state
                                .tabs
                                .keys()
                                .find(|(b, _)| *b == active_backend)
                                .cloned();
                        }
                        state.last_ctl_result = Some(BrowserCtlReceipt::ok(
                            "close",
                            Some((*tab_id).to_string()),
                            active_backend,
                            format!("closed tab `{tab_id}`"),
                        ));
                        state.last_error = None;
                        state.bump(&Node::TabsDir);
                        state.bump(&Node::Status);
                        Ok(())
                    }
                    Err(err) => {
                        self.record_ctl_failure("close", Some(tab_id), active_backend, &err)
                            .await;
                        Err(err.code)
                    }
                }
            }
            ["takeover", tab_id] | ["takeover", tab_id, _] => {
                let reason = match parts.get(2) {
                    Some(raw) => TakeoverReason::parse(raw).ok_or(ErrorCode::BadRequest)?,
                    None => TakeoverReason::Manual,
                };
                self.ensure_visible_tab(active_backend, tab_id).await?;
                let yield_req = self.enter_takeover(active_backend, tab_id, reason).await?;
                let mut state = self.state.lock().await;
                state.last_ctl_result = Some(ctl_takeover_receipt(
                    tab_id,
                    active_backend,
                    reason,
                    yield_req,
                ));
                state.last_error = None;
                state.bump(&Node::Status);
                Ok(())
            }
            ["release", tab_id] | ["release", tab_id, _] => {
                let provided_mac = parts.get(2).copied();
                let authenticated = match (self.host_confirm_key.as_ref(), provided_mac) {
                    (Some(key), Some(mac_hex)) => verify_browser_release_mac(key, tab_id, mac_hex),
                    (Some(_), None) | (None, Some(_)) => false,
                    (None, None) => true,
                };
                if !authenticated {
                    let err = BrowserBackendError::new(
                        ErrorCode::NoAccess,
                        "BROWSER_RELEASE_AUTH_FAILED",
                        "releasing human browser takeover requires Host authentication",
                    );
                    self.record_ctl_failure("release", Some(tab_id), active_backend, &err)
                        .await;
                    return Err(err.code);
                }
                self.ensure_visible_tab(active_backend, tab_id).await?;
                if let Err(err) = self.backend_release_takeover(active_backend, tab_id).await {
                    self.record_ctl_failure("release", Some(tab_id), active_backend, &err)
                        .await;
                    return Err(err.code);
                }
                {
                    let key = (active_backend, (*tab_id).to_string());
                    let mut state = self.state.lock().await;
                    state.active_takeovers.remove(&key);
                    if let Some(tab) = state.tabs.get_mut(&key) {
                        tab.takeover = None;
                        tab.revision = tab.revision.saturating_add(1);
                    }
                    state.bump_tab_mutation_epoch();
                    state.last_ctl_result = Some(BrowserCtlReceipt::ok(
                        "release",
                        Some((*tab_id).to_string()),
                        active_backend,
                        format!("released human takeover on `{tab_id}`"),
                    ));
                    state.last_error = None;
                    state.bump_tab(active_backend, tab_id);
                }
                self.emit_tab_event(
                    active_backend,
                    tab_id,
                    "takeover_released",
                    "human released browser takeover",
                    None,
                    None,
                )
                .await;
                Ok(())
            }
            ["switch_backend", target_raw] => {
                let target = BrowserBackendKind::parse(target_raw).ok_or(ErrorCode::BadRequest)?;
                match self.switch_active_backend(target) {
                    Ok(_) => {
                        let _ = self.sync_tabs_for(target).await;
                        let mut state = self.state.lock().await;
                        state.last_ctl_result = Some(BrowserCtlReceipt::ok(
                            "switch_backend",
                            None,
                            target,
                            format!("switched active backend to `{}`", target.as_str()),
                        ));
                        state.last_error = None;
                        state.bump(&Node::TabsDir);
                        state.bump(&Node::Status);
                        Ok(())
                    }
                    Err(err) => {
                        self.record_ctl_failure("switch_backend", None, active_backend, &err)
                            .await;
                        Err(err.code)
                    }
                }
            }
            ["confirm_yield", yield_id, decision, mac_hex] => {
                let approve = match *decision {
                    "approve" => true,
                    "reject" => false,
                    _ => return Err(ErrorCode::BadRequest),
                };
                let authenticated = self
                    .host_confirm_key
                    .as_ref()
                    .is_some_and(|key| verify_browser_confirm_mac(key, yield_id, approve, mac_hex));
                if !authenticated {
                    let err = BrowserBackendError::new(
                        ErrorCode::NoAccess,
                        "BROWSER_CONFIRM_AUTH_FAILED",
                        "confirming a high-impact browser yield requires Host authentication",
                    );
                    self.record_ctl_failure("confirm_yield", None, active_backend, &err)
                        .await;
                    return Err(err.code);
                }
                if approve {
                    self.approve_high_impact_yield(yield_id).await?;
                } else {
                    self.reject_high_impact_yield(yield_id).await?;
                }
                let mut state = self.state.lock().await;
                state.last_ctl_result = Some(BrowserCtlReceipt::ok(
                    "confirm_yield",
                    None,
                    active_backend,
                    format!(
                        "host {} high-impact yield `{yield_id}`",
                        if approve { "approved" } else { "rejected" }
                    ),
                ));
                state.last_error = None;
                state.bump(&Node::Status);
                Ok(())
            }
            _ => Err(ErrorCode::BadRequest),
        }
    }

    async fn record_ctl_failure(
        &self,
        verb: &str,
        tab_id: Option<&str>,
        backend: BrowserBackendKind,
        err: &BrowserBackendError,
    ) {
        let mut state = self.state.lock().await;
        state.last_error = Some(err.to_string());
        state.last_ctl_result = Some(ctl_failure_receipt(verb, tab_id, backend, err));
        state.bump(&Node::Status);
    }
}

struct PendingOpenGuard(Arc<AtomicUsize>);

impl Drop for PendingOpenGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}
