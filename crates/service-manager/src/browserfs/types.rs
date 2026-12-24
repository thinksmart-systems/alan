//! Core domain DTOs, action request parsing, snapshot rendering, and [`BrowserBackend`] trait.

use std::fmt;

use alan_ap::ErrorCode;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use super::policy::{
    PrimaryBridgeIndicator, PrimaryBridgeStatus, classify_element_high_impact,
    classify_element_sensitivity, classify_page_sensitivity, looks_like_sensitive_input_value,
    redact_browser_secrets, sanitize_url_for_record, validate_browser_url,
};

/// Canonical `/srv` handle name for `browserfs`.
pub const BROWSER_SRV_HANDLE: &str = "browser";
/// Canonical namespace mount path for `browserfs`.
pub const BROWSER_MOUNT_PATH: &str = "/mnt/browser";
/// Custom `YieldKind` identifier emitted when a browser tab requires live human takeover.
pub const BROWSER_TAKEOVER_YIELD_KIND: &str = "browser_takeover";
/// Custom `YieldKind` identifier emitted when a high-impact browser action requires single-action confirmation.
pub const BROWSER_HIGH_IMPACT_YIELD_KIND: &str = "browser_high_impact_confirmation";

/// Maximum commit-on-clunk control command size accepted by `/mnt/browser/ctl` (64 KiB).
pub const MAX_CTL_BYTES: usize = 64 * 1024;
/// Maximum commit-on-clunk action payload size accepted by `tabs/<id>/act` (64 KiB).
pub const MAX_ACT_BYTES: usize = 64 * 1024;
/// Maximum PNG screenshot size accepted from a browser backend (4 MiB).
pub const MAX_SCREENSHOT_BYTES: usize = 4 * 1024 * 1024;
/// Maximum download size exposed through `downloads/<name>` (25 MiB).
pub const MAX_DOWNLOAD_BYTES: usize = 25 * 1024 * 1024;
/// Maximum structured elements projected in a single `snapshot.txt`.
pub const MAX_SNAPSHOT_ELEMENTS: usize = 256;
/// Maximum text excerpt characters projected in `snapshot.txt`.
pub const MAX_SNAPSHOT_TEXT_CHARS: usize = 8 * 1024;
/// Maximum URL length accepted on `open` / `navigate`.
pub const MAX_URL_BYTES: usize = 8 * 1024;
/// Maximum open tabs permitted per backend to bound workstation memory.
pub const MAX_OPEN_TABS: usize = 32;
/// Maximum explicit wait action duration accepted by `tabs/<id>/act` (15 seconds, leaving
/// transport headroom inside the 30-second fileserver request deadline).
pub const MAX_WAIT_MS: u64 = 15_000;

/// Active browser backend mode served by `/mnt/browser`.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum BrowserBackendKind {
    /// Default Workstation-owned isolated persistent Chromium profile.
    #[default]
    Isolated,
    /// Opt-in, domain/tab-scoped relay to the user's primary browser (never raw cookie reads).
    PrimaryBridge,
}

impl BrowserBackendKind {
    /// Stable lowercase identifier serialized in status and event payloads.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Isolated => "isolated",
            Self::PrimaryBridge => "primary_bridge",
        }
    }

    /// Parse a backend name from `ctl` (`isolated` or `primary_bridge`).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "isolated" => Some(Self::Isolated),
            "primary_bridge" | "primary-bridge" => Some(Self::PrimaryBridge),
            _ => None,
        }
    }
}

/// Sensitive browser workflow step requiring direct human viewport takeover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensitiveSurfaceKind {
    Login,
    Mfa,
    Captcha,
    Payment,
}

impl SensitiveSurfaceKind {
    /// Stable lowercase label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Login => "login",
            Self::Mfa => "mfa",
            Self::Captcha => "captcha",
            Self::Payment => "payment",
        }
    }

    /// Convert into the corresponding [`TakeoverReason`].
    pub const fn to_takeover_reason(self) -> TakeoverReason {
        match self {
            Self::Login => TakeoverReason::Login,
            Self::Mfa => TakeoverReason::Mfa,
            Self::Captcha => TakeoverReason::Captcha,
            Self::Payment => TakeoverReason::Payment,
        }
    }
}

/// Reason a browser tab entered live human takeover mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TakeoverReason {
    Login,
    Mfa,
    Captcha,
    Payment,
    Manual,
}

impl TakeoverReason {
    /// Stable lowercase label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Login => "login",
            Self::Mfa => "mfa",
            Self::Captcha => "captcha",
            Self::Payment => "payment",
            Self::Manual => "manual",
        }
    }

    /// Parse an explicit reason from `ctl` (`takeover <tab_id> [reason]`).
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

/// Classification of high-impact browser mutations that require taint-gated human confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HighImpactKind {
    FormSubmit,
    PublicPost,
    AccountChange,
    BridgedTabMutation,
}

impl HighImpactKind {
    /// Stable snake_case identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FormSubmit => "form_submit",
            Self::PublicPost => "public_post",
            Self::AccountChange => "account_change",
            Self::BridgedTabMutation => "bridged_tab_mutation",
        }
    }
}

/// Result of classifying a proposed `tabs/<id>/act` mutation before execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionImpact {
    Safe,
    SensitiveTakeover(SensitiveSurfaceKind),
    HighImpact(HighImpactKind),
}

/// Non-secret logical viewport hint surfaced for `Alan.app` / Host live takeover handoff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserViewportHint {
    pub tab_id: String,
    pub backend: BrowserBackendKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
    pub window_title: String,
    pub credential_isolation: String,
}

impl BrowserViewportHint {
    /// Construct a standard viewport hint with direct-human-viewport credential isolation.
    pub fn for_tab(
        tab_id: impl Into<String>,
        backend: BrowserBackendKind,
        target_id: Option<String>,
        window_title: impl Into<String>,
    ) -> Self {
        Self {
            tab_id: tab_id.into(),
            backend,
            target_id,
            window_title: window_title.into(),
            credential_isolation: "direct_human_viewport_only".to_string(),
        }
    }
}

/// Structured takeover Yield descriptor surfaced in `status`, `meta.json`, `act`, and `events`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoverYieldRequest {
    pub yield_id: String,
    pub kind: String,
    pub tab_id: String,
    pub reason: TakeoverReason,
    pub url: String,
    pub title: String,
    pub backend: BrowserBackendKind,
    pub summary: String,
    pub viewport_hint: BrowserViewportHint,
    pub credential_isolation: String,
    pub requested_at: String,
}

/// Structured single-action human confirmation Yield descriptor for high-impact mutations
/// (form submissions, public posts, account changes, and bridged primary-browser mutations).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HighImpactYieldRequest {
    pub yield_id: String,
    pub kind: String,
    pub tab_id: String,
    pub backend: BrowserBackendKind,
    pub impact: HighImpactKind,
    pub action: BrowserActionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_id: Option<String>,
    pub url: String,
    pub summary: String,
    pub requested_at: String,
}

/// Top-level takeover state summary projected in `/mnt/browser/status`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoverStatusSummary {
    pub active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_yield: Option<TakeoverYieldRequest>,
}

/// Structured interactive or semantic element projected in `tabs/<id>/snapshot.txt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserElement {
    pub ref_id: String,
    pub role: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub href: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autocomplete: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensitive: Option<SensitiveSurfaceKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub high_impact: Option<HighImpactKind>,
    #[serde(default)]
    pub in_form: bool,
    #[serde(default)]
    pub disabled: bool,
}

impl BrowserElement {
    /// Return a sanitized copy whose sensitive input values are unconditionally masked.
    pub fn sanitized(&self) -> Self {
        let sensitive = self.sensitive.or_else(|| {
            classify_element_sensitivity(
                &self.role,
                &self.name,
                self.input_type.as_deref(),
                self.autocomplete.as_deref(),
                self.href.as_deref(),
            )
        });
        let high_impact = self.high_impact.or_else(|| {
            if sensitive.is_some() {
                None
            } else {
                classify_element_high_impact(&self.role, &self.name, self.input_type.as_deref())
            }
        });
        let value = match (&self.value, sensitive) {
            (Some(_), Some(_)) => Some("[REDACTED]".to_string()),
            (Some(v), None) if looks_like_sensitive_input_value(v) => {
                Some("[REDACTED]".to_string())
            }
            (other, _) => other.clone(),
        };
        Self {
            ref_id: self.ref_id.clone(),
            role: self.role.clone(),
            name: self.name.clone(),
            value,
            href: self.href.as_deref().map(sanitize_url_for_record),
            input_type: self.input_type.clone(),
            autocomplete: self.autocomplete.clone(),
            sensitive,
            high_impact,
            in_form: self.in_form,
            disabled: self.disabled,
        }
    }
}

/// Structured DOM/accessibility snapshot for a browser tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserTabSnapshot {
    pub tab_id: String,
    pub url: String,
    pub title: String,
    pub backend: BrowserBackendKind,
    #[serde(default)]
    pub elements: Vec<BrowserElement>,
    #[serde(default)]
    pub page_text_excerpt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected_sensitive: Option<SensitiveSurfaceKind>,
}

impl BrowserTabSnapshot {
    /// Produce a fully sanitized snapshot with all sensitive input values masked.
    pub fn sanitized(&self) -> Self {
        let elements: Vec<BrowserElement> = self
            .elements
            .iter()
            .take(MAX_SNAPSHOT_ELEMENTS)
            .map(BrowserElement::sanitized)
            .collect();
        let detected_sensitive = self
            .detected_sensitive
            .or_else(|| classify_page_sensitivity(&self.url, &self.title, &elements));
        let excerpt: String = redact_browser_secrets(&self.page_text_excerpt)
            .chars()
            .take(MAX_SNAPSHOT_TEXT_CHARS)
            .collect();
        Self {
            tab_id: self.tab_id.clone(),
            url: sanitize_url_for_record(&self.url),
            title: self.title.clone(),
            backend: self.backend,
            elements,
            page_text_excerpt: excerpt,
            detected_sensitive,
        }
    }

    /// Render deterministic human- and agent-readable `tabs/<id>/snapshot.txt`.
    pub fn render_text(&self, indicator: Option<&PrimaryBridgeIndicator>) -> String {
        let clean = self.sanitized();
        let mut out = format!(
            "tab: {}\nbackend: {}\nurl: {}\ntitle: {}\n",
            clean.tab_id,
            clean.backend.as_str(),
            clean.url,
            clean.title
        );
        if let Some(ind) = indicator
            && ind.visible
            && let Some(banner) = ind.banner_text.as_deref()
        {
            out.push_str(&format!("bridge_indicator: {banner}\n"));
        }
        if let Some(sensitive) = clean.detected_sensitive {
            out.push_str(&format!(
                "sensitive_surface: {} (human takeover required before interacting with sensitive elements)\n",
                sensitive.as_str()
            ));
        }
        out.push_str("elements:\n");
        for el in &clean.elements {
            out.push_str(&format!("  [{}] {}", el.ref_id, el.role));
            if !el.name.is_empty() {
                out.push_str(&format!(" \"{}\"", escape_inline(&el.name)));
            }
            if let Some(input_type) = el.input_type.as_deref() {
                out.push_str(&format!(" type={input_type}"));
            }
            if let Some(val) = el.value.as_deref() {
                out.push_str(&format!(" value=\"{}\"", escape_inline(val)));
            }
            if let Some(href) = el.href.as_deref() {
                out.push_str(&format!(" href=\"{}\"", escape_inline(href)));
            }
            if let Some(sensitive) = el.sensitive {
                out.push_str(&format!(" sensitive={}", sensitive.as_str()));
            }
            if let Some(impact) = el.high_impact {
                out.push_str(&format!(" impact={}", impact.as_str()));
            }
            if el.disabled {
                out.push_str(" disabled=true");
            }
            out.push('\n');
        }
        if !clean.page_text_excerpt.trim().is_empty() {
            out.push_str("text:\n");
            out.push_str(clean.page_text_excerpt.trim());
            out.push('\n');
        }
        out
    }
}

/// Summary of one tab returned by a [`BrowserBackend`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendTabSummary {
    pub id: String,
    pub url: String,
    pub title: String,
    pub backend: BrowserBackendKind,
    #[serde(default)]
    pub loading: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
}

/// Summary of one tab projected inside `/mnt/browser/status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusTabEntry {
    pub id: String,
    pub url: String,
    pub title: String,
    pub backend: BrowserBackendKind,
    pub takeover_active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensitive_surface: Option<SensitiveSurfaceKind>,
}

/// Metadata projected at `/mnt/browser/tabs/<id>/meta.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserTabMeta {
    pub id: String,
    pub url: String,
    pub title: String,
    pub backend: BrowserBackendKind,
    pub loading: bool,
    pub bridged: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bridge_indicator: Option<PrimaryBridgeIndicator>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub takeover: Option<TakeoverYieldRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensitive_surface: Option<SensitiveSurfaceKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_action: Option<String>,
    pub revision: u64,
}

/// Supported ref-based browser actions written to `tabs/<id>/act`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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
    /// Stable lowercase action name.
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

    /// Whether this action mutates page state or performs outbound navigation/submission.
    pub const fn is_mutating(self) -> bool {
        !matches!(self, Self::Scroll | Self::Wait)
    }
}

/// Action request written to `/mnt/browser/tabs/<id>/act` (commit-on-clunk).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserActionRequest {
    pub action: BrowserActionKind,
    #[serde(default, rename = "ref", alias = "ref_id")]
    pub ref_id: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub delta_y: Option<i32>,
    #[serde(default)]
    pub wait_ms: Option<u64>,
}

impl fmt::Debug for BrowserActionRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowserActionRequest")
            .field("action", &self.action)
            .field("ref_id", &self.ref_id)
            .field("text", &self.text.as_ref().map(|_| "[REDACTED]"))
            .field("key", &self.key)
            .field("url", &self.url.as_deref().map(sanitize_url_for_record))
            .field("value", &self.value)
            .field("delta_y", &self.delta_y)
            .field("wait_ms", &self.wait_ms)
            .finish()
    }
}

impl BrowserActionRequest {
    /// Parse either JSON or single-line Plan 9 shorthand (`click e1`, `type e2 hello`, etc.).
    pub fn parse(bytes: &[u8]) -> Result<Self, ErrorCode> {
        let raw = std::str::from_utf8(bytes).map_err(|_| ErrorCode::BadRequest)?;
        if raw.contains('\0') {
            return Err(ErrorCode::BadRequest);
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(ErrorCode::BadRequest);
        }
        let req = if trimmed.starts_with('{') {
            serde_json::from_str::<Self>(trimmed).map_err(|_| ErrorCode::BadRequest)?
        } else {
            Self::parse_shorthand(trimmed)?
        };
        req.validate()?;
        Ok(req)
    }

    fn parse_shorthand(line: &str) -> Result<Self, ErrorCode> {
        if line.contains('\n') || line.contains('\r') {
            return Err(ErrorCode::BadRequest);
        }
        let trimmed = line.trim();
        let (verb, rest) = split_first_token(trimmed).ok_or(ErrorCode::BadRequest)?;
        let (arg1, arg2) = match split_first_token(rest) {
            Some((first, tail)) => (Some(first), (!tail.is_empty()).then_some(tail)),
            None => (None, None),
        };
        let base = Self {
            action: BrowserActionKind::Wait,
            ref_id: None,
            text: None,
            key: None,
            url: None,
            value: None,
            delta_y: None,
            wait_ms: None,
        };
        match verb {
            "click" => Ok(Self {
                action: BrowserActionKind::Click,
                ref_id: Some(arg1.ok_or(ErrorCode::BadRequest)?.to_string()),
                ..base
            }),
            "submit" => Ok(Self {
                action: BrowserActionKind::Submit,
                ref_id: arg1.map(ToString::to_string),
                ..base
            }),
            "type" => Ok(Self {
                action: BrowserActionKind::Type,
                ref_id: Some(arg1.ok_or(ErrorCode::BadRequest)?.to_string()),
                text: Some(arg2.ok_or(ErrorCode::BadRequest)?.to_string()),
                ..base
            }),
            "navigate" if arg2.is_none() => Ok(Self {
                action: BrowserActionKind::Navigate,
                url: Some(arg1.ok_or(ErrorCode::BadRequest)?.to_string()),
                ..base
            }),
            "press" => match (arg1, arg2) {
                (Some(ref_id), Some(key)) => Ok(Self {
                    action: BrowserActionKind::Press,
                    ref_id: Some(ref_id.to_string()),
                    key: Some(key.to_string()),
                    ..base
                }),
                (Some(key), None) => Ok(Self {
                    action: BrowserActionKind::Press,
                    key: Some(key.to_string()),
                    ..base
                }),
                _ => Err(ErrorCode::BadRequest),
            },
            "select" => Ok(Self {
                action: BrowserActionKind::Select,
                ref_id: Some(arg1.ok_or(ErrorCode::BadRequest)?.to_string()),
                value: Some(arg2.ok_or(ErrorCode::BadRequest)?.to_string()),
                ..base
            }),
            "scroll" => Ok(Self {
                action: BrowserActionKind::Scroll,
                delta_y: Some(
                    arg1.ok_or(ErrorCode::BadRequest)?
                        .parse::<i32>()
                        .map_err(|_| ErrorCode::BadRequest)?,
                ),
                ..base
            }),
            "back" if arg1.is_none() => Ok(Self {
                action: BrowserActionKind::Back,
                ..base
            }),
            "forward" if arg1.is_none() => Ok(Self {
                action: BrowserActionKind::Forward,
                ..base
            }),
            "reload" if arg1.is_none() => Ok(Self {
                action: BrowserActionKind::Reload,
                ..base
            }),
            "wait" => Ok(Self {
                action: BrowserActionKind::Wait,
                wait_ms: Some(
                    arg1.unwrap_or("250")
                        .parse::<u64>()
                        .map_err(|_| ErrorCode::BadRequest)?,
                ),
                ..base
            }),
            _ => Err(ErrorCode::BadRequest),
        }
    }

    fn validate(&self) -> Result<(), ErrorCode> {
        if let Some(ref_id) = self.ref_id.as_deref()
            && !valid_element_ref(ref_id)
        {
            return Err(ErrorCode::BadRequest);
        }
        match self.action {
            BrowserActionKind::Click if self.ref_id.is_none() => return Err(ErrorCode::BadRequest),
            BrowserActionKind::Type if self.ref_id.is_none() || self.text.is_none() => {
                return Err(ErrorCode::BadRequest);
            }
            BrowserActionKind::Navigate => {
                let url = self.url.as_deref().ok_or(ErrorCode::BadRequest)?;
                validate_browser_url(url)?;
            }
            BrowserActionKind::Press
                if self
                    .key
                    .as_deref()
                    .is_none_or(|k| (k != " " && k.trim().is_empty()) || k.len() > 64) =>
            {
                return Err(ErrorCode::BadRequest);
            }
            BrowserActionKind::Select if self.ref_id.is_none() || self.value.is_none() => {
                return Err(ErrorCode::BadRequest);
            }
            BrowserActionKind::Scroll if self.delta_y.is_none() => {
                return Err(ErrorCode::BadRequest);
            }
            BrowserActionKind::Wait if self.wait_ms.is_some_and(|ms| ms > MAX_WAIT_MS) => {
                return Err(ErrorCode::BadRequest);
            }
            _ => {}
        }
        Ok(())
    }

    /// Return a strictly non-secret human summary for events and tab metadata.
    pub fn safe_summary(&self) -> String {
        match self.action {
            BrowserActionKind::Click => {
                format!("click {}", self.ref_id.as_deref().unwrap_or("element"))
            }
            BrowserActionKind::Type => format!(
                "type {} chars into {}",
                self.text.as_deref().map_or(0, |s| s.chars().count()),
                self.ref_id.as_deref().unwrap_or("element")
            ),
            BrowserActionKind::Navigate => format!(
                "navigate {}",
                self.url
                    .as_deref()
                    .map(sanitize_url_for_record)
                    .unwrap_or_default()
            ),
            BrowserActionKind::Press => format!("press {}", self.key.as_deref().unwrap_or("")),
            BrowserActionKind::Select => {
                format!("select on {}", self.ref_id.as_deref().unwrap_or("element"))
            }
            BrowserActionKind::Scroll => format!("scroll {}", self.delta_y.unwrap_or(0)),
            BrowserActionKind::Back => "back".to_string(),
            BrowserActionKind::Forward => "forward".to_string(),
            BrowserActionKind::Reload => "reload".to_string(),
            BrowserActionKind::Submit => {
                format!("submit {}", self.ref_id.as_deref().unwrap_or("form"))
            }
            BrowserActionKind::Wait => format!("wait {}ms", self.wait_ms.unwrap_or(0)),
        }
    }
}

/// Non-secret receipt projected when reading `tabs/<id>/act`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserActionReceipt {
    pub ok: bool,
    pub status: String,
    pub tab_id: String,
    pub action: BrowserActionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yield_request: Option<TakeoverYieldRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub high_impact_yield: Option<HighImpactYieldRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub impact: Option<HighImpactKind>,
    pub timestamp: String,
}

/// Non-secret receipt for the latest commit-on-clunk command on `/mnt/browser/ctl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserCtlReceipt {
    pub ok: bool,
    pub verb: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<String>,
    pub backend: BrowserBackendKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yield_request: Option<TakeoverYieldRequest>,
    pub timestamp: String,
}

impl BrowserCtlReceipt {
    /// Construct a successful `ctl` receipt.
    pub fn ok(
        verb: &str,
        tab_id: Option<String>,
        backend: BrowserBackendKind,
        message: impl Into<String>,
    ) -> Self {
        Self {
            ok: true,
            verb: verb.to_string(),
            tab_id,
            backend,
            error_code: None,
            message: message.into(),
            remediation: None,
            yield_request: None,
            timestamp: chrono::Utc::now().to_rfc3339(),
        }
    }
}

/// Append-only NDJSON event projected on `tabs/<id>/events` (`FileKind::Stream`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserTabEvent {
    pub cursor: u64,
    pub timestamp: String,
    pub tab_id: String,
    pub backend: BrowserBackendKind,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub takeover_yield: Option<TakeoverYieldRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub high_impact_yield: Option<HighImpactYieldRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bridge_indicator: Option<PrimaryBridgeIndicator>,
}

/// Read-only status document projected at `/mnt/browser/status`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserStatusSnapshot {
    pub backend: BrowserBackendKind,
    pub mount_access: String,
    pub profile_mode: String,
    pub profile_isolated: bool,
    pub context_tainted_reads: u64,
    pub active_tab_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tab_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_opened_tab_id: Option<String>,
    #[serde(default)]
    pub tabs: Vec<StatusTabEntry>,
    pub takeover: TakeoverStatusSummary,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_confirmations: Vec<HighImpactYieldRequest>,
    pub primary_bridge: PrimaryBridgeStatus,
    pub downloads_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_ctl_result: Option<BrowserCtlReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// Metadata for one file in `/mnt/browser/downloads/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserDownloadEntry {
    pub name: String,
    pub size_bytes: u64,
}

/// Result returned by a [`BrowserBackend`] after executing a non-sensitive action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendActionResult {
    pub url: String,
    pub title: String,
    pub message: String,
}

/// Structured backend error carrying a stable `error_code` and optional `remediation`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserBackendError {
    pub code: ErrorCode,
    pub error_code: String,
    pub message: String,
    pub remediation: Option<String>,
}

impl BrowserBackendError {
    /// Construct a new structured backend error.
    pub fn new(code: ErrorCode, error_code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code,
            error_code: error_code.into(),
            message: redact_browser_secrets(&message.into()),
            remediation: None,
        }
    }

    /// Attach an actionable remediation hint.
    pub fn with_remediation(mut self, remediation: impl Into<String>) -> Self {
        self.remediation = Some(remediation.into());
        self
    }
}

impl fmt::Display for BrowserBackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.error_code, self.message)
    }
}

impl std::error::Error for BrowserBackendError {}

/// Backend trait powering [`super::BrowserFs`].
#[async_trait]
pub trait BrowserBackend: Send + Sync {
    fn active_backend(&self) -> BrowserBackendKind;
    fn profile_isolated(&self) -> bool;
    fn profile_mode_label(&self) -> &'static str;
    async fn list_tabs(&self) -> Result<Vec<BackendTabSummary>, BrowserBackendError>;
    async fn open_tab(&self, url: &str) -> Result<BackendTabSummary, BrowserBackendError>;
    async fn close_tab(&self, tab_id: &str) -> Result<(), BrowserBackendError>;
    async fn snapshot_tab(&self, tab_id: &str) -> Result<BrowserTabSnapshot, BrowserBackendError>;
    async fn screenshot_tab(&self, tab_id: &str) -> Result<Vec<u8>, BrowserBackendError>;
    async fn perform_action(
        &self,
        tab_id: &str,
        action: &BrowserActionRequest,
    ) -> Result<BackendActionResult, BrowserBackendError>;
    async fn begin_takeover(
        &self,
        tab_id: &str,
        reason: TakeoverReason,
    ) -> Result<BrowserViewportHint, BrowserBackendError>;
    async fn release_takeover(&self, tab_id: &str) -> Result<(), BrowserBackendError>;
    async fn list_downloads(&self) -> Result<Vec<BrowserDownloadEntry>, BrowserBackendError>;
    async fn read_download(
        &self,
        name: &str,
        offset: u64,
        count: u32,
    ) -> Result<Vec<u8>, BrowserBackendError>;
}

/// Validate a tab identifier path segment.
pub fn valid_tab_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id != "."
        && id != ".."
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// Validate an element reference such as `e1`, `e42`.
pub fn valid_element_ref(ref_id: &str) -> bool {
    !ref_id.is_empty()
        && ref_id.len() <= 32
        && ref_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// Validate a single-segment filename under `downloads/`.
pub fn valid_download_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', '\0', '\r', '\n'])
}

fn split_first_token(input: &str) -> Option<(&str, &str)> {
    let trimmed = input.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.find(char::is_whitespace) {
        Some(idx) => Some((&trimmed[..idx], trimmed[idx..].trim_start())),
        None => Some((trimmed, "")),
    }
}

fn escape_inline(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace(['\r', '\n'], " ")
}
