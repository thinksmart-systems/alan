//! Live `/mnt/browser` human takeover viewport, high-impact confirmation handling, and
//! persistent primary-browser bridge indicator for `Alan.app` (`ADR-0073` Phase B, Tasks 2.2 & 3.1).
//!
//! Security invariants:
//! - Links zero Host internals; communicates strictly over the attached `aP` `/mnt/browser`
//!   file tree and AgentFS `requests/<id>/response`.
//! - Zero credential persistence: sensitive human takeover input (passwords, MFA/OTP, CAPTCHA,
//!   payment details) lives strictly in ephemeral memory, is masked in `Debug`, is NEVER logged,
//!   persisted to preferences/snapshots/Tape/AgentFS, or exposed via `nsh-agent/0.3`, and is
//!   explicitly zeroed on submit, cancel, resume, close, disconnect, or quit.

pub mod ap_client;
mod store;
#[cfg(test)]
mod tests;
pub mod viewport;

use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::worker::Key;

/// Canonical `/mnt/browser` mount path in the attached `aP` namespace.
pub const BROWSER_MOUNT_PATH: &str = "/mnt/browser";
/// Custom `YieldKind` for browser human takeover (`crates/service-manager/src/browserfs/types.rs`).
pub const BROWSER_TAKEOVER_YIELD_KIND: &str = "browser_takeover";
/// Custom `YieldKind` for high-impact browser mutation confirmation.
pub const BROWSER_HIGH_IMPACT_YIELD_KIND: &str = "browser_high_impact_confirmation";
/// Maximum PNG screenshot size accepted from `/mnt/browser/tabs/<id>/screenshot.png` (4 MiB).
pub const MAX_SCREENSHOT_BYTES: usize = 4 * 1024 * 1024;
/// Maximum `snapshot.txt` excerpt read for ref picking in the viewport (32 KiB).
pub const MAX_SNAPSHOT_PREVIEW_BYTES: usize = 32 * 1024;

/// Mirror of `browserfs::BrowserBackendKind`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserBackendKind {
    #[default]
    Isolated,
    PrimaryBridge,
}

impl BrowserBackendKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Isolated => "isolated",
            Self::PrimaryBridge => "primary_bridge",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Isolated => "Isolated Chromium",
            Self::PrimaryBridge => "Primary Browser Bridge",
        }
    }
}

/// Mirror of `browserfs::SensitiveSurfaceKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensitiveSurfaceKind {
    Login,
    Mfa,
    Captcha,
    Payment,
}

impl SensitiveSurfaceKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Login => "Login",
            Self::Mfa => "MFA",
            Self::Captcha => "CAPTCHA",
            Self::Payment => "Payment",
        }
    }
}

/// Mirror of `browserfs::TakeoverReason`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TakeoverReason {
    Login,
    Mfa,
    Captcha,
    Payment,
    Manual,
}

impl TakeoverReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Login => "login",
            Self::Mfa => "mfa",
            Self::Captcha => "captcha",
            Self::Payment => "payment",
            Self::Manual => "manual",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Login => "Login",
            Self::Mfa => "MFA / 2FA",
            Self::Captcha => "CAPTCHA",
            Self::Payment => "Payment",
            Self::Manual => "Manual Takeover",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "login" | "auth" | "signin" => Some(Self::Login),
            "mfa" | "2fa" | "otp" => Some(Self::Mfa),
            "captcha" | "antibot" => Some(Self::Captcha),
            "payment" | "checkout" | "billing" => Some(Self::Payment),
            "manual" => Some(Self::Manual),
            _ => None,
        }
    }
}

/// Mirror of `browserfs::HighImpactKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HighImpactKind {
    FormSubmit,
    PublicPost,
    AccountChange,
    BridgedTabMutation,
}

impl HighImpactKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::FormSubmit => "Form Submission",
            Self::PublicPost => "Public Post",
            Self::AccountChange => "Account Change",
            Self::BridgedTabMutation => "Bridged Tab Mutation",
        }
    }
}

/// Mirror of `browserfs::BrowserActionKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserActionKind {
    Click,
    Type,
    Navigate,
    Press,
    Select,
    Scroll,
    Back,
    Forward,
    Reload,
    Submit,
    Wait,
}

impl BrowserActionKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Click => "click",
            Self::Type => "type",
            Self::Navigate => "navigate",
            Self::Press => "press",
            Self::Select => "select",
            Self::Scroll => "scroll",
            Self::Back => "back",
            Self::Forward => "forward",
            Self::Reload => "reload",
            Self::Submit => "submit",
            Self::Wait => "wait",
        }
    }
}

/// Mirror of `browserfs::BrowserViewportHint`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserViewportHintDto {
    #[serde(default)]
    pub tab_id: String,
    #[serde(default)]
    pub backend: BrowserBackendKind,
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub window_title: String,
    #[serde(default)]
    pub credential_isolation: String,
}

/// Mirror of `browserfs::TakeoverYieldRequest`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoverYieldDto {
    pub yield_id: String,
    #[serde(default)]
    pub kind: String,
    pub tab_id: String,
    pub reason: TakeoverReason,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub backend: BrowserBackendKind,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub viewport_hint: BrowserViewportHintDto,
    #[serde(default)]
    pub credential_isolation: String,
    #[serde(default)]
    pub requested_at: String,
}

/// Mirror of `browserfs::HighImpactYieldRequest`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HighImpactYieldDto {
    pub yield_id: String,
    #[serde(default)]
    pub kind: String,
    pub tab_id: String,
    #[serde(default)]
    pub backend: BrowserBackendKind,
    pub impact: HighImpactKind,
    pub action: BrowserActionKind,
    #[serde(default)]
    pub ref_id: Option<String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub requested_at: String,
}

/// Mirror of `browserfs::TakeoverStatusSummary`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoverStatusDto {
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub pending_yield: Option<TakeoverYieldDto>,
}

/// Mirror of `browserfs::StatusTabEntry`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusTabDto {
    pub id: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub backend: BrowserBackendKind,
    #[serde(default)]
    pub takeover_active: bool,
    #[serde(default)]
    pub sensitive_surface: Option<SensitiveSurfaceKind>,
}

/// Mirror of `browserfs::PrimaryBridgeIndicator`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrimaryBridgeIndicatorDto {
    #[serde(default)]
    pub visible: bool,
    #[serde(default)]
    pub badge_label: Option<String>,
    #[serde(default)]
    pub banner_text: Option<String>,
    #[serde(default)]
    pub scoped_domains: Vec<String>,
    #[serde(default)]
    pub scoped_tab_ids: Vec<String>,
}

/// Mirror of `browserfs::PrimaryBridgeStatus`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrimaryBridgeStatusDto {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub ephemeral_lease: bool,
    #[serde(default)]
    pub allow_mutations: bool,
    #[serde(default)]
    pub allowed_domains: Vec<String>,
    #[serde(default)]
    pub allowed_tab_ids: Vec<String>,
    #[serde(default)]
    pub indicator: PrimaryBridgeIndicatorDto,
}

/// Mirror of `browserfs::BrowserCtlReceipt`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserCtlReceiptDto {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub verb: String,
    #[serde(default)]
    pub tab_id: Option<String>,
    #[serde(default)]
    pub backend: BrowserBackendKind,
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub remediation: Option<String>,
    #[serde(default)]
    pub timestamp: String,
}

/// Mirror of `browserfs::BrowserStatusSnapshot` projected at `/mnt/browser/status`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserStatusDto {
    #[serde(default)]
    pub backend: BrowserBackendKind,
    #[serde(default)]
    pub mount_access: String,
    #[serde(default)]
    pub profile_mode: String,
    #[serde(default)]
    pub profile_isolated: bool,
    #[serde(default)]
    pub context_tainted_reads: u64,
    #[serde(default)]
    pub active_tab_count: usize,
    #[serde(default)]
    pub active_tab_id: Option<String>,
    #[serde(default)]
    pub last_opened_tab_id: Option<String>,
    #[serde(default)]
    pub tabs: Vec<StatusTabDto>,
    #[serde(default)]
    pub takeover: TakeoverStatusDto,
    #[serde(default)]
    pub pending_confirmations: Vec<HighImpactYieldDto>,
    #[serde(default)]
    pub primary_bridge: PrimaryBridgeStatusDto,
    #[serde(default)]
    pub downloads_count: usize,
    #[serde(default)]
    pub last_ctl_result: Option<BrowserCtlReceiptDto>,
    #[serde(default)]
    pub last_error: Option<String>,
}

impl BrowserStatusDto {
    /// True when the opt-in primary browser bridge active indicator must remain persistently visible.
    pub fn primary_bridge_indicator_visible(&self) -> bool {
        self.primary_bridge.indicator.visible || self.primary_bridge.active
    }

    /// Resolve the best target tab ID for the takeover viewport (pending takeover tab first).
    pub fn preferred_tab_id(&self) -> Option<&str> {
        self.takeover
            .pending_yield
            .as_ref()
            .map(|y| y.tab_id.as_str())
            .or_else(|| {
                self.tabs
                    .iter()
                    .find(|t| t.takeover_active)
                    .map(|t| t.id.as_str())
            })
            .or(self.active_tab_id.as_deref())
            .or_else(|| self.tabs.first().map(|t| t.id.as_str()))
    }
}

/// Decoded live screenshot frame + sanitized DOM ref excerpt read from `/mnt/browser/tabs/<id>/`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BrowserViewportFrame {
    pub tab_id: String,
    pub png_bytes_len: usize,
    pub data_uri: Option<Arc<str>>,
    /// True when `/mnt/browser/tabs/<id>/screenshot.png` returned `NoAccess` because
    /// `browserfs` actively blocks agent screenshot reads during credential-isolated takeover.
    pub blocked_by_takeover: bool,
    pub snapshot_text: Option<String>,
    pub error: Option<String>,
    pub captured_at: String,
}

/// Truthful window-focus handoff capability for the currently inspected `/mnt/browser` instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowserWindowHandoffTarget {
    /// Local macOS Host-Native Chromium can be focused directly via `open -a`.
    LocalMacOsHostNative,
    /// Local VM Workstation runs Chromium inside the Linux VM guest.
    LocalVm { workstation_name: String },
    /// Remote peer runs Chromium on the remote host.
    RemotePeer { device_label: String },
    /// Linux desktop switches windows manually without macOS `open -a`.
    LinuxDesktop,
}

impl BrowserWindowHandoffTarget {
    pub fn can_focus_local_window(&self) -> bool {
        matches!(self, Self::LocalMacOsHostNative)
    }

    pub fn guidance(&self, window_title: &str) -> String {
        match self {
            Self::LocalMacOsHostNative => format!(
                "Switch to `{window_title}` directly for credential entry, then click Resume Agent."
            ),
            Self::LocalVm { workstation_name } => format!(
                "Browser runs inside Local VM Workstation `{workstation_name}` (`{window_title}`); host window focus is unavailable. Complete this step in the VM browser session, then click Resume Agent."
            ),
            Self::RemotePeer { device_label } => format!(
                "Browser runs on remote host `{device_label}` (`{window_title}`); local window focus is unavailable. Complete this step on `{device_label}`, then click Resume Agent."
            ),
            Self::LinuxDesktop => format!(
                "Switch to your browser window (`{window_title}`) directly to complete this step, then click Resume Agent."
            ),
        }
    }
}

/// Resolve whether `Focus Browser Window` (`open -a Chromium`) is valid for this context.
pub fn resolve_browser_handoff_target(
    supports_macos_open: bool,
    placement: crate::workstation::WorkstationPlacement,
    workstation_name: &str,
    remote_device_label: Option<&str>,
    is_vm_instance: bool,
) -> BrowserWindowHandoffTarget {
    if let Some(label) = remote_device_label {
        return BrowserWindowHandoffTarget::RemotePeer {
            device_label: label.to_string(),
        };
    }
    if is_vm_instance || placement == crate::workstation::WorkstationPlacement::LocalVm {
        return BrowserWindowHandoffTarget::LocalVm {
            workstation_name: workstation_name.to_string(),
        };
    }
    if !supports_macos_open {
        return BrowserWindowHandoffTarget::LinuxDesktop;
    }
    BrowserWindowHandoffTarget::LocalMacOsHostNative
}

/// Separate reactive signal holding ephemeral inspection input drafts so typing never mutates
/// `BrowserViewportState` or triggers frame/PNG re-renders.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct BrowserDrafts {
    pub action_ref_draft: String,
    pub action_key_draft: String,
}

impl fmt::Debug for BrowserDrafts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowserDrafts")
            .field("action_ref_draft", &self.action_ref_draft)
            .field("action_key_draft", &self.action_key_draft)
            .finish()
    }
}

impl Drop for BrowserDrafts {
    fn drop(&mut self) {
        self.clear();
    }
}

impl BrowserDrafts {
    pub fn clear(&mut self) {
        zeroize_string(&mut self.action_ref_draft);
        zeroize_string(&mut self.action_key_draft);
    }

    pub fn is_empty(&self) -> bool {
        self.action_ref_draft.is_empty() && self.action_key_draft.is_empty()
    }
}

/// Non-credential interactive browser action payload dispatched over `/mnt/browser/tabs/<id>/act`
/// during non-takeover inspection only.
///
/// Credentials (passwords, MFA/OTP, CAPTCHA, payment inputs) are NEVER forwarded through `/act`;
/// they stay strictly inside the direct human browser window (`direct_human_viewport_only`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BrowserActPayload {
    pub action: BrowserActionKind,
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
    pub ref_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delta_y: Option<i32>,
}

/// Operation dispatched through the `aP` worker onto `/mnt/browser` (or the authenticated
/// Host local command socket for privileged takeover release).
#[derive(Debug)]
pub enum BrowserOp {
    RefreshFrame {
        tab_id: String,
    },
    /// Authenticate and release human takeover via `LocalRequest::ReleaseBrowserTakeover`.
    ReleaseTakeover {
        tab_id: String,
    },
    Ctl {
        command: String,
    },
    Act {
        tab_id: String,
        payload: BrowserActPayload,
    },
}

/// Worker intent for `/mnt/browser` operations (carried as a single variant in `worker::Intent`).
#[derive(Debug)]
pub struct BrowserIntent {
    pub key: Key,
    pub request_id: u64,
    pub op: BrowserOp,
}

/// Worker update returned from `/mnt/browser` operations (carried as a single variant in `worker::Update`).
#[derive(Debug)]
pub enum BrowserUpdate {
    Frame {
        key: Key,
        request_id: u64,
        frame: BrowserViewportFrame,
    },
    OpResult {
        key: Key,
        request_id: u64,
        ok: bool,
        message: String,
        blocked_by_takeover: bool,
    },
}

/// Structured browser metadata extracted from an AgentFS `PendingRequest`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BrowserYieldMeta {
    pub is_takeover: bool,
    pub is_high_impact: bool,
    pub tab_id: Option<String>,
    pub reason: Option<String>,
    pub url: Option<String>,
    pub yield_id: Option<String>,
}

/// Detect whether an AgentFS `PendingRequest` originated from `/mnt/browser` takeover or
/// taint-gated high-impact confirmation.
pub fn parse_browser_yield_metadata(
    raw_kind: &str,
    prompt: &str,
    payload: &Value,
) -> Option<BrowserYieldMeta> {
    let kind_norm = raw_kind.trim().to_ascii_lowercase();
    let is_takeover = kind_norm == BROWSER_TAKEOVER_YIELD_KIND;
    let is_high_impact = kind_norm == BROWSER_HIGH_IMPACT_YIELD_KIND;
    let details = payload.get("details");
    let mentions_browser = prompt.contains("/mnt/browser")
        || payload
            .get("title")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("/mnt/browser"))
        || details
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("/mnt/browser"))
        || details
            .and_then(|d| d.get("path"))
            .and_then(Value::as_str)
            .is_some_and(|s| s.starts_with("/mnt/browser"));
    if !is_takeover && !is_high_impact && !mentions_browser {
        return None;
    }
    let str_field = |key: &str| -> Option<String> {
        payload
            .get(key)
            .and_then(Value::as_str)
            .or_else(|| details.and_then(|d| d.get(key)).and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };
    let tab_id = str_field("tab_id").or_else(|| extract_tab_id_from_text(prompt));
    let reason = str_field("reason").or_else(|| str_field("impact"));
    let url = str_field("url");
    let yield_id = str_field("yield_id");
    Some(BrowserYieldMeta {
        is_takeover,
        is_high_impact: is_high_impact || (!is_takeover && mentions_browser),
        tab_id,
        reason,
        url,
        yield_id,
    })
}

fn extract_tab_id_from_text(text: &str) -> Option<String> {
    let rest = text.split("/mnt/browser/tabs/").nth(1)?;
    let seg = rest
        .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))
        .next()?;
    valid_tab_id(seg).then(|| seg.to_string())
}

/// Pending `/mnt/browser/ctl` `release <tab_id>` resolution awaiting worker confirmation
/// before answering any linked AgentFS takeover Yield or closing the viewport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingTakeoverResolution {
    pub request_id: u64,
    pub approve: bool,
    pub linked_attention: Option<crate::state::Attention>,
    pub active_yield_id: Option<String>,
}

/// UI-thread state for the live `/mnt/browser` takeover viewport.
///
/// Zero credential persistence: credentials are never entered into or stored by `Alan.app`
/// (`direct_human_viewport_only` in the local browser window), and all ephemeral inspection
/// input drafts are explicitly zeroed on close, cancel, resume, disconnect, and quit.
#[derive(Clone, PartialEq, Eq)]
pub struct BrowserViewportState {
    pub open: bool,
    pub instance_key: Option<Key>,
    pub selected_tab_id: Option<String>,
    pub linked_attention_id: Option<String>,
    pub pending_resolution: Option<PendingTakeoverResolution>,
    pub frame: Option<BrowserViewportFrame>,
    pub frame_revision: u64,
    pub loading_frame: bool,
    pub auto_refresh: bool,
    pub last_notice: Option<String>,
    pub last_error: Option<String>,
    pub request_seq: u64,
    pub frame_request_id: u64,
    pub dismissed_takeover_yield_id: Option<String>,
}

impl Default for BrowserViewportState {
    fn default() -> Self {
        Self {
            open: false,
            instance_key: None,
            selected_tab_id: None,
            linked_attention_id: None,
            pending_resolution: None,
            frame: None,
            frame_revision: 0,
            loading_frame: false,
            auto_refresh: true,
            last_notice: None,
            last_error: None,
            request_seq: 0,
            frame_request_id: 0,
            dismissed_takeover_yield_id: None,
        }
    }
}

impl fmt::Debug for BrowserViewportState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowserViewportState")
            .field("open", &self.open)
            .field("instance_key", &self.instance_key)
            .field("selected_tab_id", &self.selected_tab_id)
            .field("linked_attention_id", &self.linked_attention_id)
            .field("pending_resolution", &self.pending_resolution.is_some())
            .field("frame_revision", &self.frame_revision)
            .field("loading_frame", &self.loading_frame)
            .field("auto_refresh", &self.auto_refresh)
            .field("last_notice", &self.last_notice)
            .field("last_error", &self.last_error)
            .field("request_seq", &self.request_seq)
            .finish()
    }
}

impl BrowserViewportState {
    pub fn should_auto_refresh_frame(&self) -> bool {
        self.open
            && self.auto_refresh
            && !self.loading_frame
            && !self.frame.as_ref().is_some_and(|f| f.blocked_by_takeover)
    }

    pub fn is_releasing(&self) -> bool {
        self.pending_resolution.is_some()
    }

    pub fn next_request_id(&mut self) -> u64 {
        self.request_seq = self.request_seq.wrapping_add(1).max(1);
        self.request_seq
    }

    pub fn close_and_wipe(&mut self, active_yield_id: Option<&str>) {
        self.open = false;
        self.loading_frame = false;
        self.pending_resolution = None;
        if let Some(id) = active_yield_id {
            self.dismissed_takeover_yield_id = Some(id.to_string());
        }
    }

    /// Apply a frame update only if it matches the latest frame request and open instance.
    pub fn apply_frame_if_current(
        &mut self,
        key: &str,
        request_id: u64,
        frame: BrowserViewportFrame,
    ) -> bool {
        if request_id != self.frame_request_id {
            return false;
        }
        if self.instance_key.as_deref() != Some(key) {
            return false;
        }
        self.loading_frame = false;
        self.frame = Some(frame);
        self.frame_revision = self.frame_revision.wrapping_add(1);
        true
    }
}

/// Safe in-place zeroing of a `String`'s heap buffer before deallocation.
pub fn zeroize_string(s: &mut String) {
    if !s.is_empty() {
        let mut bytes = std::mem::take(s).into_bytes();
        bytes.fill(0);
    }
}

/// Validate a `/mnt/browser/tabs/<id>` segment (`[a-zA-Z0-9_-]`, 1..=128 chars).
pub fn valid_tab_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id != "."
        && id != ".."
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// Validate a DOM element ref (`e1`, `e42`, etc.).
pub fn valid_element_ref(ref_id: &str) -> bool {
    !ref_id.is_empty()
        && ref_id.len() <= 32
        && ref_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// Encode valid PNG bytes as a `data:image/png;base64,...` URI for `nsh_core::element::image`.
pub fn encode_png_data_uri(png: &[u8]) -> Option<Arc<str>> {
    const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if png.len() < PNG_MAGIC.len()
        || png.len() > MAX_SCREENSHOT_BYTES
        || !png.starts_with(PNG_MAGIC)
    {
        return None;
    }
    let mut uri = String::with_capacity(22 + png.len().div_ceil(3) * 4);
    uri.push_str("data:image/png;base64,");
    encode_base64_into(png, &mut uri);
    Some(Arc::from(uri))
}

fn encode_base64_into(input: &[u8], out: &mut String) {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (chunks, rem) = input.as_chunks::<3>();
    for chunk in chunks {
        let n = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | (chunk[2] as u32);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(n & 0x3f) as usize] as char);
    }
    match rem.len() {
        1 => {
            let n = (rem[0] as u32) << 16;
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push('=');
            out.push('=');
        }
        2 => {
            let n = ((rem[0] as u32) << 16) | ((rem[1] as u32) << 8);
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
}
