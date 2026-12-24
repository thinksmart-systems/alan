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
    BrowserUpdate, BrowserViewportHintDto, valid_element_ref, valid_tab_id, zeroize_string,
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
                        .is_some_and(|b| b.open && b.auto_refresh && !b.loading_frame)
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

        self.browser.update(|b| {
            b.clear_sensitive_inputs();
            b.open = true;
            b.instance_key = Some(inst_key);
            b.selected_tab_id = chosen_tab;
            b.linked_attention_id = linked_attention_id;
            b.last_error = None;
            b.last_notice = None;
            b.dismissed_takeover_yield_id = None;
        });
        self.refresh_browser_frame();
    }

    /// Close the Browser Takeover Viewport and immediately wipe all ephemeral sensitive inputs.
    pub fn close_browser_viewport(&self) {
        let active_yield = self
            .active_browser_status_untracked()
            .and_then(|(_, st)| st.takeover.pending_yield.map(|y| y.yield_id));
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

    /// Click an element ref in the live takeover tab.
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
            text: None,
            key: None,
            delta_y: None,
        });
    }

    /// Scroll the live takeover tab vertically (`delta_y` pixels).
    pub fn browser_takeover_scroll(&self, delta_y: i32) {
        self.dispatch_browser_act(BrowserActPayload {
            action: BrowserActionKind::Scroll,
            ref_id: None,
            text: None,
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
            text: None,
            key: None,
            delta_y: None,
        });
    }

    /// Press a keyboard key (e.g. `Enter`, `Tab`, `Escape`) in the live takeover tab.
    pub fn browser_takeover_press_key(&self, key_name: String) {
        let trimmed = key_name.trim().to_string();
        if trimmed.is_empty() || trimmed.len() > 64 {
            self.browser.update(|b| {
                b.last_error = Some("Enter a valid key name (e.g. Enter, Tab, Escape).".into());
            });
            return;
        }
        let ref_id = self.browser.with_untracked(|b| {
            let r = b.action_ref_draft.trim();
            valid_element_ref(r).then(|| r.to_string())
        });
        self.dispatch_browser_act(BrowserActPayload {
            action: BrowserActionKind::Press,
            ref_id,
            text: None,
            key: Some(trimmed),
            delta_y: None,
        });
    }

    /// Deliver sensitive human-entered text directly to the target browser element, IMMEDIATELY
    /// zeroing the ephemeral input buffer in UI state before returning. Never logs or persists text.
    pub fn browser_takeover_send_sensitive_text(&self) {
        let mut ref_id = String::new();
        let mut secret = String::new();
        self.browser.update(|b| {
            ref_id = b.action_ref_draft.trim().to_string();
            secret = std::mem::take(&mut b.sensitive_input_draft);
            b.clear_sensitive_inputs();
        });
        if secret.is_empty() {
            return;
        }
        if !valid_element_ref(&ref_id) {
            zeroize_string(&mut secret);
            self.browser.update(|b| {
                b.last_error = Some(
                    "Specify a target element ref (e.g. e1) or type directly in the isolated Chromium window."
                        .to_string(),
                );
            });
            return;
        }
        self.dispatch_browser_act(BrowserActPayload {
            action: BrowserActionKind::Type,
            ref_id: Some(ref_id),
            text: Some(secret),
            key: None,
            delta_y: None,
        });
    }

    /// Explicitly hand off focus to the local isolated Chromium window for direct credential entry.
    pub fn focus_browser_takeover_window(&self) {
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
        match focus_local_browser_window(&hint) {
            Ok(msg) => {
                self.browser.update(|b| {
                    b.last_error = None;
                    b.last_notice = Some(msg);
                });
            }
            Err(err) => {
                self.browser.update(|b| {
                    b.last_error = Some(err);
                });
            }
        }
    }

    /// Complete human takeover: wipe ephemeral inputs, write `release <tab_id>` to
    /// `/mnt/browser/ctl`, and resolve any linked AgentFS takeover Yield with non-secret approval.
    pub fn resume_agent_after_takeover(&self) {
        self.browser.update(|b| b.clear_sensitive_inputs());
        let linked = self.find_linked_takeover_attention();
        if let Some((key, tab_id)) = self.resolve_viewport_tab() {
            let mut req_id = 0;
            self.browser.update(|b| {
                req_id = b.next_request_id();
            });
            self.send(Intent::Browser(BrowserIntent {
                key,
                request_id: req_id,
                op: BrowserOp::Ctl {
                    command: format!("release {tab_id}"),
                },
            }));
        }
        if let Some(att) = linked {
            // Never transmit any credential or user keystrokes into AgentFS or Tape.
            self.respond(&att, "approve");
        }
        self.browser.update(|b| {
            b.clear_sensitive_inputs();
            b.open = false;
            b.linked_attention_id = None;
            b.last_error = None;
            b.last_notice = Some("Human takeover released; agent resumed.".to_string());
        });
        self.toast.set(Some((
            "Browser takeover released — agent resumed".into(),
            true,
        )));
    }

    /// Cancel human takeover: wipe ephemeral inputs, release takeover lock on `/mnt/browser/ctl`,
    /// reject any linked AgentFS takeover Yield, and close the viewport cleanly.
    pub fn cancel_browser_takeover(&self) {
        self.browser.update(|b| b.clear_sensitive_inputs());
        let linked = self.find_linked_takeover_attention();
        let active_yield = self
            .active_browser_status_untracked()
            .and_then(|(_, st)| st.takeover.pending_yield.map(|y| y.yield_id));
        if let Some((key, tab_id)) = self.resolve_viewport_tab() {
            let mut req_id = 0;
            self.browser.update(|b| {
                req_id = b.next_request_id();
            });
            self.send(Intent::Browser(BrowserIntent {
                key,
                request_id: req_id,
                op: BrowserOp::Ctl {
                    command: format!("release {tab_id}"),
                },
            }));
        }
        if let Some(att) = linked {
            self.respond(&att, "reject");
        }
        self.browser.update(|b| {
            b.close_and_wipe(active_yield.as_deref());
            b.linked_attention_id = None;
            b.last_notice = Some("Browser takeover cancelled.".to_string());
        });
        self.toast
            .set(Some(("Browser takeover cancelled".into(), true)));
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
                let linked_id = self.find_matching_browser_attention(key, Some(&pending.tab_id));
                self.open_browser_viewport(
                    Some(key.to_string()),
                    Some(pending.tab_id.clone()),
                    linked_id,
                );
            }
        }
    }

    /// Wipe sensitive takeover inputs immediately when an attached instance disconnects or detaches.
    pub(crate) fn clear_browser_on_disconnect(&self, key: &str) {
        let matches_viewport = self
            .browser
            .with_untracked(|b| b.instance_key.as_deref() == Some(key));
        if matches_viewport {
            self.browser.update(|b| {
                b.clear_sensitive_inputs();
                b.open = false;
                b.loading_frame = false;
                b.frame = None;
                b.instance_key = None;
                b.linked_attention_id = None;
            });
        }
    }

    /// Wipe sensitive takeover inputs immediately on app quit.
    pub(crate) fn clear_browser_on_quit(&self) {
        self.browser.update(|b| {
            b.clear_sensitive_inputs();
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
                ok,
                message,
                blocked_by_takeover,
                ..
            } => {
                self.browser.update(|b| {
                    if ok {
                        b.last_error = None;
                        b.last_notice = Some(message);
                    } else {
                        b.last_error = Some(message);
                    }
                    if blocked_by_takeover && let Some(frame) = b.frame.as_mut() {
                        frame.blocked_by_takeover = true;
                    }
                });
                if ok && self.browser.with_untracked(|b| b.open) {
                    self.refresh_browser_frame();
                }
            }
        }
    }

    /// Locate a matching AgentFS high-impact or takeover `Attention` for `tab_id` (if any).
    pub(crate) fn find_matching_browser_attention(
        &self,
        key: &str,
        tab_id: Option<&str>,
    ) -> Option<String> {
        let all = untracked(|| self.attention());
        all.into_iter()
            .find(|att| {
                att.key == key
                    && att
                        .request
                        .browser
                        .as_ref()
                        .is_some_and(|meta| tab_id.is_none() || meta.tab_id.as_deref() == tab_id)
            })
            .map(|att| att.identity())
    }

    /// Resolve the active AgentFS `Attention` linked to the open takeover viewport, if still pending.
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
            && let Some(found) = all.iter().find(|a| a.identity() == id)
        {
            return Some(found.clone());
        }
        let key = key?;
        all.into_iter().find(|a| {
            a.key == key
                && a.request.browser.as_ref().is_some_and(|meta| {
                    meta.is_takeover && (tab_id.is_none() || meta.tab_id == tab_id)
                })
        })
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
