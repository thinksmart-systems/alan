//! Headless behavior tests for `/mnt/browser` Human Takeover Viewport, Yield lifecycle,
//! zero credential persistence, and persistent primary-browser bridge indicator (`Tasks 2.2 & 3.1`).
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "unit tests fail fast on unexpected state"
)]

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use alan_ap::{
    ErrorCode, Fid, FileKind, FileServer, InProcessTransport, Offset, OpenMode, Qid, Stat,
};
use alan_shell::Shell;
use nsh_core::prelude::view;
use nsh_ui_sdk::nsh_ui_agent::AgentSnapshotOptions;
use serde_json::Value;

use super::ap_client::{read_status, read_tab_frame, write_act, write_ctl};
use super::*;
use crate::agent_bridge::{ids, install_agent_bridge};
use crate::client::Snapshot;
use crate::discovery::{Candidate, HostStatus};
use crate::model::{PendingRequest, RequestKind};
use crate::prefs::GuiPrefs;
use crate::state::{Instance, Link, Store};
use crate::worker::{Intent, Update};

/// Minimal valid 1x1 PNG bytes for live screenshot frame decoding tests.
const TINY_PNG: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D', b'R',
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0A, b'I', b'D', b'A', b'T', 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xAE,
    0x42, 0x60, 0x82,
];

struct MockBrowserState {
    status: BrowserStatusDto,
    enforce_takeover_shield: bool,
    screenshot_png: Vec<u8>,
    snapshot_txt: String,
    ctl_writes: Vec<String>,
    act_writes: Vec<String>,
    fids: HashMap<Fid, (String, Vec<u8>, bool)>,
}

struct MockBrowserApFs {
    inner: Mutex<MockBrowserState>,
}

impl MockBrowserApFs {
    fn new(status: BrowserStatusDto, enforce_takeover_shield: bool) -> Self {
        Self {
            inner: Mutex::new(MockBrowserState {
                status,
                enforce_takeover_shield,
                screenshot_png: TINY_PNG.to_vec(),
                snapshot_txt:
                    "tab: tab-1\nelements:\n  [e1] textbox \"Email\"\n  [e2] button \"Continue\"\n"
                        .into(),
                ctl_writes: Vec::new(),
                act_writes: Vec::new(),
                fids: HashMap::new(),
            }),
        }
    }
}

type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

impl FileServer for MockBrowserApFs {
    fn walk<'life0, 'life1, 'async_trait>(
        &'life0 self,
        fid: Fid,
        newfid: Fid,
        names: &'life1 [String],
    ) -> BoxFut<'async_trait, Result<Qid, ErrorCode>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let mut g = self.inner.lock().unwrap();
            let base = if fid == Fid::ROOT {
                String::new()
            } else {
                g.fids.get(&fid).ok_or(ErrorCode::NotFound)?.0.clone()
            };
            let mut path = base;
            for name in names {
                if !path.is_empty() {
                    path.push('/');
                }
                path.push_str(name);
            }
            let kind = if matches!(
                path.as_str(),
                "" | "mnt" | "mnt/browser" | "mnt/browser/tabs" | "mnt/browser/tabs/tab-1"
            ) {
                FileKind::Dir
            } else {
                FileKind::File
            };
            g.fids.insert(newfid, (path, Vec::new(), false));
            Ok(Qid {
                kind,
                version: 1,
                path: newfid.as_u64(),
            })
        })
    }

    fn open<'life0, 'async_trait>(
        &'life0 self,
        fid: Fid,
        _mode: OpenMode,
    ) -> BoxFut<'async_trait, Result<Qid, ErrorCode>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let g = self.inner.lock().unwrap();
            if fid != Fid::ROOT && !g.fids.contains_key(&fid) {
                return Err(ErrorCode::NotFound);
            }
            Ok(Qid {
                kind: FileKind::File,
                version: 1,
                path: fid.as_u64(),
            })
        })
    }

    fn read<'life0, 'async_trait>(
        &'life0 self,
        fid: Fid,
        offset: Offset,
        count: u32,
    ) -> BoxFut<'async_trait, Result<Vec<u8>, ErrorCode>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let g = self.inner.lock().unwrap();
            let path = g.fids.get(&fid).ok_or(ErrorCode::NotFound)?.0.as_str();
            let bytes = match path {
                "mnt/browser/status" => serde_json::to_vec(&g.status).unwrap(),
                "mnt/browser/tabs/tab-1/snapshot.txt" => g.snapshot_txt.as_bytes().to_vec(),
                "mnt/browser/tabs/tab-1/screenshot.png" => {
                    if g.enforce_takeover_shield && g.status.takeover.active {
                        return Err(ErrorCode::NoAccess);
                    }
                    g.screenshot_png.clone()
                }
                _ => return Err(ErrorCode::NotFound),
            };
            let start = (offset as usize).min(bytes.len());
            let end = start.saturating_add(count as usize).min(bytes.len());
            Ok(bytes[start..end].to_vec())
        })
    }

    fn write<'life0, 'life1, 'async_trait>(
        &'life0 self,
        fid: Fid,
        _offset: Offset,
        data: &'life1 [u8],
    ) -> BoxFut<'async_trait, Result<u32, ErrorCode>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let mut g = self.inner.lock().unwrap();
            let entry = g.fids.get_mut(&fid).ok_or(ErrorCode::NotFound)?;
            entry.1.extend_from_slice(data);
            entry.2 = true;
            Ok(data.len() as u32)
        })
    }

    fn stat<'life0, 'async_trait>(
        &'life0 self,
        fid: Fid,
    ) -> BoxFut<'async_trait, Result<Stat, ErrorCode>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let g = self.inner.lock().unwrap();
            let path = if fid == Fid::ROOT {
                ""
            } else {
                g.fids.get(&fid).ok_or(ErrorCode::NotFound)?.0.as_str()
            };
            Ok(Stat {
                name: path.rsplit('/').next().unwrap_or("").into(),
                qid: Qid {
                    kind: FileKind::File,
                    version: 1,
                    path: fid.as_u64(),
                },
                length: 0,
                executable: false,
                writable: true,
            })
        })
    }

    fn create<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _fid: Fid,
        _newfid: Fid,
        _name: &'life1 str,
        _kind: FileKind,
    ) -> BoxFut<'async_trait, Result<Qid, ErrorCode>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async { Err(ErrorCode::Unsupported) })
    }

    fn remove<'life0, 'async_trait>(
        &'life0 self,
        _fid: Fid,
    ) -> BoxFut<'async_trait, Result<(), ErrorCode>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async { Err(ErrorCode::Unsupported) })
    }

    fn clunk<'life0, 'async_trait>(
        &'life0 self,
        fid: Fid,
    ) -> BoxFut<'async_trait, Result<(), ErrorCode>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let mut g = self.inner.lock().unwrap();
            let Some((path, buf, wrote)) = g.fids.remove(&fid) else {
                return Ok(());
            };
            if wrote {
                let text = String::from_utf8_lossy(&buf).trim().to_string();
                if path == "mnt/browser/ctl" {
                    g.ctl_writes.push(text.clone());
                    if text.starts_with("release ") {
                        g.status.takeover.active = false;
                        g.status.takeover.pending_yield = None;
                    } else if text == "switch_backend isolated" {
                        g.status.backend = BrowserBackendKind::Isolated;
                        g.status.primary_bridge.active = false;
                        g.status.primary_bridge.indicator.visible = false;
                    }
                } else if path.ends_with("/act") {
                    if g.enforce_takeover_shield && g.status.takeover.active {
                        return Err(ErrorCode::NoAccess);
                    }
                    g.act_writes.push(text);
                }
            }
            Ok(())
        })
    }
}

fn takeover_status(primary_bridge_active: bool) -> BrowserStatusDto {
    BrowserStatusDto {
        backend: if primary_bridge_active {
            BrowserBackendKind::PrimaryBridge
        } else {
            BrowserBackendKind::Isolated
        },
        mount_access: "read_write".into(),
        profile_mode: "isolated_persistent".into(),
        profile_isolated: !primary_bridge_active,
        context_tainted_reads: 3,
        active_tab_count: 1,
        active_tab_id: Some("tab-1".into()),
        last_opened_tab_id: Some("tab-1".into()),
        tabs: vec![StatusTabDto {
            id: "tab-1".into(),
            url: "https://auth.example.com/login".into(),
            title: "Sign in — Example".into(),
            backend: if primary_bridge_active {
                BrowserBackendKind::PrimaryBridge
            } else {
                BrowserBackendKind::Isolated
            },
            takeover_active: true,
            sensitive_surface: Some(SensitiveSurfaceKind::Login),
        }],
        takeover: TakeoverStatusDto {
            active: true,
            pending_yield: Some(TakeoverYieldDto {
                yield_id: "yield-login-1".into(),
                kind: BROWSER_TAKEOVER_YIELD_KIND.into(),
                tab_id: "tab-1".into(),
                reason: TakeoverReason::Login,
                url: "https://auth.example.com/login".into(),
                title: "Sign in — Example".into(),
                backend: BrowserBackendKind::Isolated,
                summary: "Complete login directly in the live browser viewport.".into(),
                viewport_hint: BrowserViewportHintDto {
                    tab_id: "tab-1".into(),
                    backend: BrowserBackendKind::Isolated,
                    target_id: Some("cdp-target-1".into()),
                    window_title: "Sign in — Example (Isolated Chromium)".into(),
                    credential_isolation: "direct_human_viewport_only".into(),
                },
                credential_isolation: "direct_human_viewport_only".into(),
                requested_at: "2026-12-24T12:00:00Z".into(),
            }),
        },
        pending_confirmations: vec![HighImpactYieldDto {
            yield_id: "yield-hi-1".into(),
            kind: BROWSER_HIGH_IMPACT_YIELD_KIND.into(),
            tab_id: "tab-1".into(),
            backend: BrowserBackendKind::Isolated,
            impact: HighImpactKind::FormSubmit,
            action: BrowserActionKind::Submit,
            ref_id: Some("e2".into()),
            url: "https://auth.example.com/submit".into(),
            summary: "Submit external form on auth.example.com".into(),
            requested_at: "2026-12-24T12:00:01Z".into(),
        }],
        primary_bridge: PrimaryBridgeStatusDto {
            enabled: primary_bridge_active,
            active: primary_bridge_active,
            ephemeral_lease: true,
            allow_mutations: false,
            allowed_domains: if primary_bridge_active {
                vec!["example.com".into()]
            } else {
                vec![]
            },
            allowed_tab_ids: vec![],
            indicator: PrimaryBridgeIndicatorDto {
                visible: primary_bridge_active,
                badge_label: primary_bridge_active.then(|| "Alan Primary Bridge Active".into()),
                banner_text: primary_bridge_active.then(|| {
                    "Alan is connected to approved primary browser scope (domains: example.com)"
                        .into()
                }),
                scoped_domains: if primary_bridge_active {
                    vec!["example.com".into()]
                } else {
                    vec![]
                },
                scoped_tab_ids: vec![],
            },
        },
        downloads_count: 0,
        last_ctl_result: None,
        last_error: None,
    }
}

fn live_instance(
    boot_id: &str,
    browser: Option<BrowserStatusDto>,
    requests: Vec<PendingRequest>,
) -> Instance {
    Instance {
        candidate: Candidate {
            runtime_dir: PathBuf::from(format!("/tmp/alan-test-{boot_id}")),
            status: HostStatus {
                version: 2,
                local_attachment_protocol_version: 2,
                boot_id: boot_id.into(),
                pid: 1234,
                owner_kind: "desktop_app".into(),
                readiness: "ready".into(),
                socket: PathBuf::from(format!("/tmp/alan-test-{boot_id}/namespace.ap.sock")),
            },
        },
        agent: Some("/agent/8".into()),
        focus_epoch: 1,
        link: Link::Live,
        snap: Snapshot {
            root_agent: "/agent/8".into(),
            agent: "/agent/8".into(),
            requests,
            browser,
            ..Default::default()
        },
        live: String::new(),
        output_watermark: 0,
        writes: Vec::new(),
        managed: true,
        ephemeral: false,
        project_name: Some("Workstation".into()),
        project_dir: None,
        posture: "governed".into(),
    }
}

#[tokio::test]
async fn ap_client_reads_status_live_png_frame_and_respects_takeover_shield() {
    // 1. Live frame readable (e.g. non-shielded stream or pre-takeover preview).
    let fs_open = Arc::new(MockBrowserApFs::new(takeover_status(true), false));
    let shell_open = Shell::new(InProcessTransport::new(fs_open.clone()));

    let status = read_status(&shell_open)
        .await
        .expect("read /mnt/browser/status");
    assert!(status.takeover.active);
    assert!(status.primary_bridge_indicator_visible());
    assert_eq!(status.preferred_tab_id(), Some("tab-1"));

    let frame = read_tab_frame(&shell_open, "tab-1").await;
    assert!(!frame.blocked_by_takeover);
    assert!(frame.error.is_none());
    assert_eq!(frame.png_bytes_len, TINY_PNG.len());
    assert!(
        frame
            .data_uri
            .as_deref()
            .is_some_and(|u| u.starts_with("data:image/png;base64,iVBORw0KGgo"))
    );
    assert!(
        frame
            .snapshot_text
            .as_deref()
            .unwrap_or("")
            .contains("[e1]")
    );

    // Interactive action + ctl round-trip.
    write_act(
        &shell_open,
        "tab-1",
        &BrowserActPayload {
            action: BrowserActionKind::Scroll,
            ref_id: None,
            text: None,
            key: None,
            delta_y: Some(320),
        },
    )
    .await
    .unwrap();
    write_ctl(&shell_open, "release tab-1").await.unwrap();
    write_ctl(&shell_open, "switch_backend isolated")
        .await
        .unwrap();
    {
        let g = fs_open.inner.lock().unwrap();
        assert_eq!(
            g.ctl_writes,
            vec!["release tab-1", "switch_backend isolated"]
        );
        assert_eq!(g.act_writes.len(), 1);
        assert!(g.act_writes[0].contains("\"scroll\""));
    }

    // 2. Credential-isolated takeover shield (real browserfs returns NoAccess on screenshot.png).
    let fs_shield = Arc::new(MockBrowserApFs::new(takeover_status(false), true));
    let shell_shield = Shell::new(InProcessTransport::new(fs_shield));
    let shielded = read_tab_frame(&shell_shield, "tab-1").await;
    assert!(shielded.blocked_by_takeover);
    assert!(shielded.data_uri.is_none());
    assert!(shielded.error.is_none());
}

#[test]
fn takeover_yield_lifecycle_opens_viewport_resumes_and_cancels_cleanly() {
    let takeover_req = PendingRequest::from_files(
        "r10",
        BROWSER_TAKEOVER_YIELD_KIND,
        "Complete login in /mnt/browser/tabs/tab-1",
        r#"{"title":"Login required","tab_id":"tab-1","reason":"login","url":"https://auth.example.com/login","options":["approve","reject"]}"#,
    );
    assert_eq!(takeover_req.kind, RequestKind::Confirmation);
    let meta = takeover_req.browser.as_ref().expect("browser metadata");
    assert!(meta.is_takeover);
    assert_eq!(meta.tab_id.as_deref(), Some("tab-1"));
    assert_eq!(meta.reason.as_deref(), Some("login"));

    let hi_req = PendingRequest::from_files(
        "r11",
        BROWSER_HIGH_IMPACT_YIELD_KIND,
        "Confirm form submit on /mnt/browser/tabs/tab-1/act",
        r#"{"title":"Submit external form","tab_id":"tab-1","impact":"form_submit"}"#,
    );
    assert_eq!(hi_req.kind, RequestKind::Confirmation);
    assert!(hi_req.browser.as_ref().is_some_and(|m| m.is_high_impact));

    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        let _reg = install_agent_bridge(store);
        (view(), store)
    });

    harness.with_agent(move |_| {
        let mut rx = store.record_intents();
        let inst = live_instance("boot-b1", Some(takeover_status(false)), vec![takeover_req]);
        store.instances.set(vec![inst.clone()]);
        store.focus.set(Some("boot-b1".into()));

        // Snapshot sync automatically opens the live takeover viewport for an undismissed yield.
        store.sync_browser_snapshot("boot-b1", &inst.snap);
        assert!(store.browser.with_untracked(|b| b.open));
        assert_eq!(
            store.browser.with_untracked(|b| b.selected_tab_id.clone()),
            Some("tab-1".into())
        );
        // Opening automatically issued a frame refresh intent.
        assert!(matches!(
            rx.try_recv(),
            Ok(Intent::Browser(BrowserIntent {
                op: BrowserOp::RefreshFrame { ref tab_id },
                ..
            })) if tab_id == "tab-1"
        ));

        // Render takeover overlay & top bar pills headlessly without panicking.
        let _overlay = super::viewport::render_overlay(store);
        let _pills = super::viewport::render_top_bar_pills(store);

        // Resume Agent emits `release tab-1` + non-secret `{"choice":"approve"}` and closes viewport.
        store.resume_agent_after_takeover();
        let mut saw_release = false;
        let mut saw_approve = false;
        while let Ok(intent) = rx.try_recv() {
            match intent {
                Intent::Browser(BrowserIntent {
                    op: BrowserOp::Ctl { command },
                    ..
                }) if command == "release tab-1" => saw_release = true,
                Intent::Respond {
                    request_id, bytes, ..
                } if request_id == "r10" => {
                    assert!(String::from_utf8_lossy(&bytes).contains("approve"));
                    saw_approve = true;
                }
                _ => {}
            }
        }
        assert!(saw_release, "expected `/mnt/browser/ctl` release command");
        assert!(saw_approve, "expected AgentFS takeover Yield approval");
        assert!(!store.browser.with_untracked(|b| b.open));

        // Reopen and verify Cancel Takeover emits `release tab-1` + `reject`.
        store.open_browser_viewport(Some("boot-b1".into()), Some("tab-1".into()), None);
        let _ = rx.try_recv(); // drain RefreshFrame
        store.cancel_browser_takeover();
        let mut saw_cancel_release = false;
        let mut saw_reject = false;
        while let Ok(intent) = rx.try_recv() {
            match intent {
                Intent::Browser(BrowserIntent {
                    op: BrowserOp::Ctl { command },
                    ..
                }) if command == "release tab-1" => saw_cancel_release = true,
                Intent::Respond {
                    request_id, bytes, ..
                } if request_id == "r10" => {
                    assert!(String::from_utf8_lossy(&bytes).contains("reject"));
                    saw_reject = true;
                }
                _ => {}
            }
        }
        assert!(saw_cancel_release);
        assert!(saw_reject);
        assert!(!store.browser.with_untracked(|b| b.open));
    });
}

#[test]
fn zero_credential_persistence_across_debug_submit_cancel_close_disconnect_quit_and_agent_bridge() {
    const SECRET: &str = "SuperSecret-MFA-994821-CC4111";

    // 1. Debug formatting of state and payloads unconditionally redacts sensitive input.
    let mut st = BrowserViewportState::default();
    st.open = true;
    st.sensitive_input_draft = SECRET.into();
    let debug_state = format!("{st:?}");
    assert!(!debug_state.contains(SECRET));
    assert!(debug_state.contains("[REDACTED]"));

    let payload = BrowserActPayload {
        action: BrowserActionKind::Type,
        ref_id: Some("e1".into()),
        text: Some(SECRET.into()),
        key: None,
        delta_y: None,
    };
    let debug_payload = format!("{payload:?}");
    assert!(!debug_payload.contains(SECRET));
    assert!(debug_payload.contains("[REDACTED]"));

    st.clear_sensitive_inputs();
    assert!(!st.has_sensitive_input());

    // 2. GuiPrefs never stores browser credentials.
    let prefs_json = serde_json::to_string(&GuiPrefs::default()).unwrap();
    assert!(!prefs_json.contains("sensitive"));
    assert!(!prefs_json.contains("browser"));

    // 3. Full Store + AgentCoreHarness verification across submit, cancel, close, disconnect, quit.
    let (mut harness, store) = nsh_ui_sdk::AgentCoreHarness::mount_with(|| {
        let store = Store::new();
        let _reg = install_agent_bridge(store);
        (view(), store)
    });

    harness.with_agent(move |registry| {
        let mut rx = store.record_intents();
        store.instances.set(vec![live_instance(
            "boot-sec",
            Some(takeover_status(true)),
            vec![],
        )]);
        store.focus.set(Some("boot-sec".into()));
        store.open_browser_viewport(Some("boot-sec".into()), Some("tab-1".into()), None);
        let _ = rx.try_recv();

        // Seed secret input and verify `nsh-agent/0.3` snapshot NEVER exposes it.
        store.browser.update(|b| {
            b.action_ref_draft = "e1".into();
            b.sensitive_input_draft = SECRET.into();
        });
        let components = registry.snapshot(&AgentSnapshotOptions {
            include_off_page: Some(true),
            limit: Some(0),
            ..Default::default()
        });
        let snap_json = serde_json::to_string(&components).unwrap();
        assert!(
            !snap_json.contains(SECRET),
            "nsh-agent/0.3 snapshot must never expose sensitive takeover input"
        );

        // Primary bridge indicator IS visibly exposed in `BROWSER_STATUS`.
        let browser_status = components
            .iter()
            .find(|c| {
                c.r#ref == ids::BROWSER_STATUS
                    || crate::agent_bridge::resolve_control_id(registry, &c.r#ref).as_deref()
                        == Some(ids::BROWSER_STATUS)
                    || c.state.get("id").and_then(Value::as_str) == Some(ids::BROWSER_STATUS)
            })
            .expect("BROWSER_STATUS control");
        assert_eq!(
            browser_status
                .state
                .get("primary_bridge_active")
                .and_then(Value::as_bool),
            Some(true)
        );
        assert!(
            browser_status
                .state
                .get("primary_bridge_banner")
                .and_then(Value::as_str)
                .is_some_and(|s| s.contains("example.com"))
        );

        // (a) Submit wipes sensitive_input_draft immediately.
        store.browser_takeover_send_sensitive_text();
        assert!(!store.browser.with_untracked(|b| b.has_sensitive_input()));
        assert!(matches!(
            rx.try_recv(),
            Ok(Intent::Browser(BrowserIntent {
                op: BrowserOp::Act { .. },
                ..
            }))
        ));

        // (b) Close wipes sensitive_input_draft immediately.
        store
            .browser
            .update(|b| b.sensitive_input_draft = SECRET.into());
        store.close_browser_viewport();
        assert!(!store.browser.with_untracked(|b| b.has_sensitive_input()));

        // (c) Cancel wipes sensitive_input_draft immediately.
        store.open_browser_viewport(Some("boot-sec".into()), Some("tab-1".into()), None);
        store
            .browser
            .update(|b| b.sensitive_input_draft = SECRET.into());
        store.cancel_browser_takeover();
        assert!(!store.browser.with_untracked(|b| b.has_sensitive_input()));

        // (d) Instance disconnect (Update::Lost / Update::Detached) wipes sensitive_input_draft immediately.
        store.open_browser_viewport(Some("boot-sec".into()), Some("tab-1".into()), None);
        store
            .browser
            .update(|b| b.sensitive_input_draft = SECRET.into());
        store.apply_batch(vec![Update::Lost {
            key: "boot-sec".into(),
            reason: "socket closed".into(),
        }]);
        assert!(!store.browser.with_untracked(|b| b.has_sensitive_input()));
        assert!(!store.browser.with_untracked(|b| b.open));

        // (e) Quit wipes sensitive_input_draft immediately.
        store
            .browser
            .update(|b| b.sensitive_input_draft = SECRET.into());
        store.clear_browser_on_quit();
        assert!(!store.browser.with_untracked(|b| b.has_sensitive_input()));

        // Verify `switch_browser_to_isolated` emits the exact `/mnt/browser/ctl` command.
        while rx.try_recv().is_ok() {}
        store.instances.set(vec![live_instance(
            "boot-sec",
            Some(takeover_status(true)),
            vec![],
        )]);
        store.switch_browser_to_isolated();
        assert!(matches!(
            rx.try_recv(),
            Ok(Intent::Browser(BrowserIntent {
                op: BrowserOp::Ctl { ref command },
                ..
            })) if command == "switch_backend isolated"
        ));
    });
}
