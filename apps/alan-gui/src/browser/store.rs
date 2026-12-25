//! Reactive `Store` orchestration for `/mnt/browser` takeover viewport, interactive controls,
//! Yield resolution, and zero-credential-persistence cleanup.

use std::time::Duration;

use nsh_core::prelude::*;

use crate::client::Snapshot;
use crate::state::{Attention, Link, Store, spawn_detached};
use crate::worker::{Intent, Key};

use super::ap_client::focus_local_browser_window;
use super::{
    BrowserActPayload, BrowserActionKind, BrowserIntent, BrowserOp, BrowserStatusDto,
    BrowserUpdate, BrowserViewportHintDto, BrowserWindowHandoffTarget, PendingTakeoverResolution,
    resolve_browser_handoff_target, valid_element_ref, valid_tab_id,
};

const FRAME_POLL_INTERVAL: Duration = Duration::from_millis(1500);

impl Store {
    /// Install a lightweight background refresher that polls `/mnt/browser/tabs/<id>/screenshot.png`
    /// only while the live Browser Takeover Viewport is open and `auto_refresh` is enabled.
    pub(crate) fn install_browser_viewport_poller(&self) {
        let store = *self;
        spawn_detached(async move {
            loop {
                nsh_core::element::timer(FRAME_POLL_INTERVAL).await;
                if store.quitting.try_get().unwrap_or(true) {
                    break;
                }
                let should_refresh = untracked(|| {
                    store
                        .browser
                        .try_get()
                        .is_some_and(|b| b.should_auto_refresh_frame())
                });
                if should_refresh {
                    store.refresh_browser_frame();
                }
            }
        });
    }

    /// Return the active `(instance_key, BrowserStatusDto)` for the focused live instance,
    /// falling back to any live instance with an active takeover, pending confirmation, or
    /// visible primary-browser bridge indicator.
    pub fn active_browser_status(&self) -> Option<(Key, BrowserStatusDto)> {
        let focus = self.focus.get();
        let open_key = self.browser.with(|b| b.instance_key.clone());
        self.instances.with(|list| {
            let pick = |target: Option<&str>| -> Option<(Key, BrowserStatusDto)> {
                let target = target?;
                list.iter()
                    .find(|i| i.key() == target && i.link == Link::Live)
                    .and_then(|i| i.snap.browser.clone().map(|b| (i.key().to_string(), b)))
            };
            pick(open_key.as_deref())
                .or_else(|| pick(focus.as_deref()))
                .or_else(|| {
                    list.iter().filter(|i| i.link == Link::Live).find_map(|i| {
                        let b = i.snap.browser.as_ref()?;
                        (b.takeover.active
                            || b.primary_bridge_indicator_visible()
                            || !b.pending_confirmations.is_empty())
                        .then(|| (i.key().to_string(), b.clone()))
                    })
                })
                .or_else(|| {
                    list.iter()
                        .filter(|i| i.link == Link::Live)
                        .find_map(|i| i.snap.browser.clone().map(|b| (i.key().to_string(), b)))
                })
        })
    }

    /// Non-reactive variant for actions and `nsh-agent/0.3` handlers.
    pub(crate) fn active_browser_status_untracked(&self) -> Option<(Key, BrowserStatusDto)> {
        untracked(|| self.active_browser_status())
    }

    /// Open the live `/mnt/browser` Human Takeover Viewport for a specific instance/tab/Yield.
    pub fn open_browser_viewport(
        &self,
        key: Option<Key>,
        tab_id: Option<String>,
        linked_attention_id: Option<String>,
    ) {
        let resolved = key
            .and_then(|k| {
                self.instances.with_untracked(|list| {
                    list.iter()
                        .find(|i| i.key() == k && i.link == Link::Live)
                        .map(|i| (k.clone(), i.snap.browser.clone()))
                })
            })
            .or_else(|| {
                self.active_browser_status_untracked()
                    .map(|(k, st)| (k, Some(st)))
            });

        let Some((inst_key, maybe_status)) = resolved else {
            self.toast.set(Some((
                "No live instance with `/mnt/browser` is attached.".into(),
                false,
            )));
            return;
        };

        let chosen_tab = tab_id.or_else(|| {
            maybe_status
                .as_ref()
                .and_then(|s| s.preferred_tab_id().map(ToString::to_string))
        });

        self.clear_browser_drafts();
        self.browser.update(|b| {
            b.open = true;
            b.instance_key = Some(inst_key);
            b.selected_tab_id = chosen_tab;
            b.linked_attention_id = linked_attention_id;
            b.pending_resolution = None;
            b.last_error = None;
            b.last_notice = None;
            b.dismissed_takeover_yield_id = None;
        });
        self.refresh_browser_frame();
    }

    pub(crate) fn clear_browser_drafts(&self) {
        self.browser_drafts.update(|d| d.clear());
    }

    /// Close the Browser Takeover Viewport and immediately wipe all ephemeral sensitive inputs.
    pub fn close_browser_viewport(&self) {
        let active_yield = self
            .active_browser_status_untracked()
            .and_then(|(_, st)| st.takeover.pending_yield.map(|y| y.yield_id));
        self.clear_browser_drafts();
        self.browser.update(|b| {
            b.close_and_wipe(active_yield.as_deref());
        });
    }

    /// Trigger an asynchronous refresh of `/mnt/browser/tabs/<id>/screenshot.png` + `snapshot.txt`.
    pub fn refresh_browser_frame(&self) {
        let Some((key, tab_id)) = self.resolve_viewport_tab() else {
            return;
        };
        let mut req_id = 0;
        self.browser.update(|b| {
            req_id = b.next_request_id();
            b.frame_request_id = req_id;
            b.loading_frame = true;
        });
        self.send(Intent::Browser(BrowserIntent {
            key,
            request_id: req_id,
            op: BrowserOp::RefreshFrame { tab_id },
        }));
    }

    /// Click an element ref in the inspected browser tab (non-takeover inspection only).
    pub fn browser_takeover_click(&self, ref_id: String) {
        let trimmed = ref_id.trim().to_string();
        if !valid_element_ref(&trimmed) {
            self.browser.update(|b| {
                b.last_error = Some("Enter a valid element ref (e.g. e1).".to_string());
            });
            return;
        }
        self.dispatch_browser_act(BrowserActPayload {
            action: BrowserActionKind::Click,
            ref_id: Some(trimmed),
            key: None,
            delta_y: None,
        });
    }

    /// Scroll the inspected browser tab vertically (`delta_y` pixels).
    pub fn browser_takeover_scroll(&self, delta_y: i32) {
        self.dispatch_browser_act(BrowserActPayload {
            action: BrowserActionKind::Scroll,
            ref_id: None,
            key: None,
            delta_y: Some(delta_y),
        });
    }

    /// Send a navigation/reload action (`back`, `forward`, `reload`).
    pub fn browser_takeover_nav(&self, action: BrowserActionKind) {
        if !matches!(
            action,
            BrowserActionKind::Back | BrowserActionKind::Forward | BrowserActionKind::Reload
        ) {
            return;
        }
        self.dispatch_browser_act(BrowserActPayload {
            action,
            ref_id: None,
            key: None,
            delta_y: None,
        });
    }

    /// Press a non-credential navigation key (e.g. `Enter`, `Tab`, `Escape`) during inspection.
    pub fn browser_takeover_press_key(&self, key_name: String) {
        let trimmed = key_name.trim().to_string();
        if trimmed.is_empty() || trimmed.len() > 64 {
            self.browser.update(|b| {
                b.last_error = Some("Enter a valid key name (e.g. Enter, Tab, Escape).".into());
            });
            return;
        }
        let ref_id = self.browser_drafts.with_untracked(|d| {
            let r = d.action_ref_draft.trim();
            valid_element_ref(r).then(|| r.to_string())
        });
        self.dispatch_browser_act(BrowserActPayload {
            action: BrowserActionKind::Press,
            ref_id,
            key: Some(trimmed),
            delta_y: None,
        });
    }

    /// Determine whether local macOS `open -a Chromium` handoff is valid for the active browser instance.
    pub fn browser_window_handoff_target(&self) -> BrowserWindowHandoffTarget {
        let key = self
            .browser
            .with(|b| b.instance_key.clone())
            .or_else(|| self.active_browser_status().map(|(k, _)| k));
        let remote_label = key.as_deref().and_then(|k| {
            self.remote
                .with(|r| r.attachment_for_boot(k).map(|a| a.device_label.clone()))
                .or_else(|| {
                    self.instances.with(|list| {
                        list.iter()
                            .find(|i| {
                                i.key() == k && i.candidate.status.owner_kind == "remote_proxy"
                            })
                            .map(|i| i.label())
                    })
                })
        });
        let (placement, workstation_name, vm_boot, vm_ep) = self.workstation.with(|w| {
            (
                w.placement,
                w.workstation_name.clone(),
                w.status.as_ref().and_then(|s| s.boot_id.clone()),
                w.status.as_ref().and_then(|s| s.endpoint_dir.clone()),
            )
        });
        let is_vm_instance = key.as_deref().is_some_and(|k| {
            vm_boot.as_deref() == Some(k)
                || vm_ep.as_ref().is_some_and(|ep| {
                    self.instances.with(|list| {
                        list.iter()
                            .find(|i| i.key() == k)
                            .is_some_and(|i| crate::state::same_dir(ep, &i.candidate.runtime_dir))
                    })
                })
        });
        resolve_browser_handoff_target(
            crate::platform_chrome::PlatformChrome::current().macos_shortcuts,
            placement,
            &workstation_name,
            remote_label.as_deref(),
            is_vm_instance,
        )
    }

    /// Explicitly hand off focus to the local isolated Chromium window for direct credential entry.
    ///
    /// Runs `open -a` off the UI thread on macOS Local Host-Native only; shows truthful guidance
    /// without invoking `open -a` for `LocalVm`, remote attachments, or Linux.
    pub fn focus_browser_takeover_window(&self) {
        if nsh_ui_sdk::is_agent_action_in_progress() {
            self.browser.update(|b| {
                b.last_error = None;
                b.last_notice =
                    Some("Suppressed window focus during automated agent action.".into());
            });
            return;
        }
        let hint = self
            .active_browser_status_untracked()
            .and_then(|(_, st)| st.takeover.pending_yield.map(|y| y.viewport_hint))
            .unwrap_or_else(|| BrowserViewportHintDto {
                tab_id: self
                    .browser
                    .with_untracked(|b| b.selected_tab_id.clone().unwrap_or_default()),
                window_title: "Alan Workstation Browser".to_string(),
                credential_isolation: "direct_human_viewport_only".to_string(),
                ..Default::default()
            });
        let target = untracked(|| self.browser_window_handoff_target());
        if !target.can_focus_local_window() {
            self.browser.update(|b| {
                b.last_error = None;
                b.last_notice = Some(target.guidance(&hint.window_title));
            });
            return;
        }
        let store = *self;
        spawn_detached(async move {
            let result = blocking(move || focus_local_browser_window(&hint))
                .await
                .map_err(|err| format!("{err}"))
                .and_then(|inner| inner);
            if untracked(|| store.browser.try_get()).is_none() {
                return;
            }
            store.browser.update(|b| match result {
                Ok(msg) => {
                    b.last_error = None;
                    b.last_notice = Some(msg);
                }
                Err(err) => {
                    b.last_error = Some(err);
                }
            });
        });
    }

    /// Complete human takeover: write `release <tab_id>` to `/mnt/browser/ctl` and gate the
    /// linked AgentFS takeover Yield approval + viewport close on confirmed `release` success.
    pub fn resume_agent_after_takeover(&self) {
        self.resolve_browser_takeover(true);
    }

    /// Cancel human takeover: write `release <tab_id>` to `/mnt/browser/ctl` and gate the
    /// linked AgentFS takeover Yield rejection + viewport close on confirmed `release` success.
    pub fn cancel_browser_takeover(&self) {
        self.resolve_browser_takeover(false);
    }

    fn resolve_browser_takeover(&self, approve: bool) {
        if self.browser.with_untracked(|b| b.is_releasing()) {
            return;
        }
        self.clear_browser_drafts();
        let linked = self.find_linked_takeover_attention();
        let active_yield = self
            .active_browser_status_untracked()
            .and_then(|(_, st)| st.takeover.pending_yield.map(|y| y.yield_id));
        if let Some((key, tab_id)) = self.resolve_viewport_tab() {
            let mut req_id = 0;
            self.browser.update(|b| {
                req_id = b.next_request_id();
                b.pending_resolution = Some(PendingTakeoverResolution {
                    request_id: req_id,
                    approve,
                    linked_attention: linked,
                    active_yield_id: active_yield,
                });
                b.last_error = None;
                b.last_notice = Some(if approve {
                    "Releasing human takeover on /mnt/browser…".to_string()
                } else {
                    "Cancelling human takeover on /mnt/browser…".to_string()
                });
            });
            self.send(Intent::Browser(BrowserIntent {
                key,
                request_id: req_id,
                op: BrowserOp::Ctl {
                    command: format!("release {tab_id}"),
                },
            }));
            return;
        }
        // Fallback when no `/mnt/browser` tab is mounted (pure AgentFS takeover Yield only).
        self.finalize_takeover_resolution(approve, linked, active_yield);
    }

    fn finalize_takeover_resolution(
        &self,
        approve: bool,
        linked: Option<Attention>,
        active_yield_id: Option<String>,
    ) {
        if let Some(att) = linked {
            // Never transmit any credential or user keystrokes into AgentFS or Tape.
            self.respond(&att, if approve { "approve" } else { "reject" });
        }
        let notice = if approve {
            "Human takeover released; agent resumed."
        } else {
            "Browser takeover cancelled."
        };
        let toast_msg = if approve {
            "Browser takeover released — agent resumed"
        } else {
            "Browser takeover cancelled"
        };
        self.clear_browser_drafts();
        self.browser.update(|b| {
            if approve {
                b.open = false;
                b.loading_frame = false;
                b.pending_resolution = None;
            } else {
                b.close_and_wipe(active_yield_id.as_deref());
            }
            b.linked_attention_id = None;
            b.last_error = None;
            b.last_notice = Some(notice.to_string());
        });
        self.toast.set(Some((toast_msg.into(), true)));
    }

    /// Immediately switch `/mnt/browser` back from opt-in Primary Browser Bridge to Isolated Chromium.
    pub fn switch_browser_to_isolated(&self) {
        let Some((key, _)) = self.active_browser_status_untracked() else {
            return;
        };
        let mut req_id = 0;
        self.browser.update(|b| {
            req_id = b.next_request_id();
        });
        self.send(Intent::Browser(BrowserIntent {
            key,
            request_id: req_id,
            op: BrowserOp::Ctl {
                command: "switch_backend isolated".to_string(),
            },
        }));
    }

    /// Synchronize browser takeover state when an instance snapshot updates.
    pub(crate) fn sync_browser_snapshot(&self, key: &str, snap: &Snapshot) {
        let Some(browser) = &snap.browser else {
            return;
        };
        if let Some(pending) = &browser.takeover.pending_yield {
            let should_auto_open = self.browser.with_untracked(|b| {
                !b.open
                    && b.dismissed_takeover_yield_id.as_deref() != Some(pending.yield_id.as_str())
            });
            if should_auto_open {
                let linked_id = self
                    .find_matching_takeover_attention(key, Some(&pending.tab_id))
                    .map(|att| att.identity());
                self.open_browser_viewport(
                    Some(key.to_string()),
                    Some(pending.tab_id.clone()),
                    linked_id,
                );
            }
        }
    }

    /// Wipe ephemeral viewport inputs immediately when an attached instance disconnects or detaches.
    pub(crate) fn clear_browser_on_disconnect(&self, key: &str) {
        let matches_viewport = self
            .browser
            .with_untracked(|b| b.instance_key.as_deref() == Some(key));
        if matches_viewport {
            self.clear_browser_drafts();
            self.browser.update(|b| {
                b.open = false;
                b.loading_frame = false;
                b.pending_resolution = None;
                b.frame = None;
                b.frame_revision = b.frame_revision.wrapping_add(1);
                b.instance_key = None;
                b.linked_attention_id = None;
            });
        }
    }

    /// Wipe ephemeral viewport inputs immediately on app quit.
    pub(crate) fn clear_browser_on_quit(&self) {
        self.clear_browser_drafts();
        self.browser.update(|b| {
            b.pending_resolution = None;
            b.open = false;
        });
    }

    /// Apply a `BrowserUpdate` arriving from the `aP` worker.
    pub(crate) fn apply_browser_update(&self, update: BrowserUpdate) {
        match update {
            BrowserUpdate::Frame {
                key,
                request_id,
                frame,
            } => {
                self.browser.update(|b| {
                    b.apply_frame_if_current(&key, request_id, frame);
                });
            }
            BrowserUpdate::OpResult {
                request_id,
                ok,
                message,
                blocked_by_takeover,
                ..
            } => {
                let mut completed_resolution: Option<PendingTakeoverResolution> = None;
                self.browser.update(|b| {
                    if b.pending_resolution
                        .as_ref()
                        .is_some_and(|p| p.request_id == request_id)
                    {
                        completed_resolution = b.pending_resolution.take();
                    }
                    if ok {
                        b.last_error = None;
                        b.last_notice = Some(message.clone());
                    } else {
                        b.last_error = Some(message.clone());
                    }
                    if blocked_by_takeover && let Some(frame) = b.frame.as_mut() {
                        frame.blocked_by_takeover = true;
                        b.frame_revision = b.frame_revision.wrapping_add(1);
                    }
                });
                if let Some(res) = completed_resolution {
                    if ok {
                        self.finalize_takeover_resolution(
                            res.approve,
                            res.linked_attention,
                            res.active_yield_id,
                        );
                    } else {
                        self.toast.set(Some((
                            format!("Could not release browser takeover: {message}"),
                            false,
                        )));
                    }
                    return;
                }
                if ok && self.browser.with_untracked(|b| b.open) {
                    self.refresh_browser_frame();
                }
            }
        }
    }

    /// Locate a matching AgentFS **takeover** `Attention` (`meta.is_takeover == true`) for `tab_id`.
    pub(crate) fn find_matching_takeover_attention(
        &self,
        key: &str,
        tab_id: Option<&str>,
    ) -> Option<Attention> {
        let all = untracked(|| self.attention());
        all.into_iter().find(|att| {
            att.key == key
                && att.request.browser.as_ref().is_some_and(|meta| {
                    meta.is_takeover && (tab_id.is_none() || meta.tab_id.as_deref() == tab_id)
                })
        })
    }

    /// Locate a matching AgentFS **high-impact** confirmation `Attention`
    /// (`meta.is_high_impact && !meta.is_takeover`) for `tab_id` (and `yield_id` when present).
    pub(crate) fn find_matching_high_impact_attention(
        &self,
        key: &str,
        tab_id: Option<&str>,
        yield_id: Option<&str>,
    ) -> Option<Attention> {
        let all = untracked(|| self.attention());
        all.into_iter().find(|att| {
            att.key == key
                && att.request.browser.as_ref().is_some_and(|meta| {
                    meta.is_high_impact
                        && !meta.is_takeover
                        && (tab_id.is_none() || meta.tab_id.as_deref() == tab_id)
                        && (yield_id.is_none()
                            || meta.yield_id.is_none()
                            || meta.yield_id.as_deref() == yield_id)
                })
        })
    }

    /// Resolve the active AgentFS **takeover** `Attention` linked to the open viewport, if still
    /// pending. Strictly refuses to match non-takeover high-impact Yields.
    pub(crate) fn find_linked_takeover_attention(&self) -> Option<Attention> {
        let (linked_id, key, tab_id) = self.browser.with_untracked(|b| {
            (
                b.linked_attention_id.clone(),
                b.instance_key.clone(),
                b.selected_tab_id.clone(),
            )
        });
        let all = untracked(|| self.attention());
        if let Some(id) = linked_id
            && let Some(found) = all.iter().find(|a| {
                a.identity() == id && a.request.browser.as_ref().is_some_and(|m| m.is_takeover)
            })
        {
            return Some(found.clone());
        }
        let key = key?;
        self.find_matching_takeover_attention(&key, tab_id.as_deref())
    }

    fn resolve_viewport_tab(&self) -> Option<(Key, String)> {
        let (inst_key, tab_id) = self
            .browser
            .with_untracked(|b| (b.instance_key.clone(), b.selected_tab_id.clone()));
        let (key, status) = match inst_key {
            Some(k) => {
                let st = self.instances.with_untracked(|list| {
                    list.iter()
                        .find(|i| i.key() == k && i.link == Link::Live)
                        .and_then(|i| i.snap.browser.clone())
                });
                (k, st)
            }
            None => {
                let (k, st) = self.active_browser_status_untracked()?;
                (k, Some(st))
            }
        };
        let resolved_tab = tab_id.filter(|id| valid_tab_id(id)).or_else(|| {
            status
                .as_ref()
                .and_then(|s| s.preferred_tab_id().map(ToString::to_string))
        })?;
        Some((key, resolved_tab))
    }

    fn dispatch_browser_act(&self, payload: BrowserActPayload) {
        let Some((key, tab_id)) = self.resolve_viewport_tab() else {
            self.browser.update(|b| {
                b.last_error = Some("No active browser tab is selected.".to_string());
            });
            return;
        };
        let mut req_id = 0;
        self.browser.update(|b| {
            req_id = b.next_request_id();
            b.last_error = None;
        });
        self.send(Intent::Browser(BrowserIntent {
            key,
            request_id: req_id,
            op: BrowserOp::Act { tab_id, payload },
        }));
    }
}
