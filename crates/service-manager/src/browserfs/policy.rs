//! Security validators, primary-bridge policy, credential redaction, and surface classifiers
//! for `browserfs`.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use alan_ap::ErrorCode;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use url::Url;

use super::types::{
    ActionImpact, BROWSER_HIGH_IMPACT_YIELD_KIND, BROWSER_TAKEOVER_YIELD_KIND, BrowserActionKind,
    BrowserActionRequest, BrowserBackendError, BrowserBackendKind, BrowserElement,
    BrowserTabSnapshot, BrowserViewportHint, HighImpactKind, HighImpactYieldRequest, MAX_URL_BYTES,
    SensitiveSurfaceKind, TakeoverReason, TakeoverYieldRequest, valid_tab_id,
};

/// Persistent visible indicator metadata projected whenever the primary browser bridge is active.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrimaryBridgeIndicator {
    pub visible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banner_text: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scoped_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scoped_tab_ids: Vec<String>,
}

impl PrimaryBridgeIndicator {
    /// Inactive hidden indicator (default when isolated Chromium is active).
    pub fn inactive() -> Self {
        Self::default()
    }

    /// Visible active indicator for an explicitly scoped primary browser bridge.
    pub fn active(scoped_domains: Vec<String>, scoped_tab_ids: Vec<String>) -> Self {
        let mut scope_parts = Vec::new();
        if !scoped_domains.is_empty() {
            scope_parts.push(format!("domains: {}", scoped_domains.join(", ")));
        }
        if !scoped_tab_ids.is_empty() {
            scope_parts.push(format!("tabs: {}", scoped_tab_ids.join(", ")));
        }
        let scope_summary = if scope_parts.is_empty() {
            "unscoped".to_string()
        } else {
            scope_parts.join("; ")
        };
        Self {
            visible: true,
            badge_label: Some("Alan Primary Bridge Active".to_string()),
            banner_text: Some(format!(
                "Alan is connected to approved primary browser scope ({scope_summary})"
            )),
            scoped_domains,
            scoped_tab_ids,
        }
    }
}

/// Operator-controlled policy for the opt-in primary browser bridge.
///
/// Defaults strictly to disabled (`enabled = false`, `allow_mutations = false`, empty scope,
/// `ephemeral_lease = true` so enablement never persists across restarts without renewal).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrimaryBridgePolicy {
    pub enabled: bool,
    pub ephemeral_lease: bool,
    #[serde(default)]
    pub allowed_domains: Vec<String>,
    #[serde(default)]
    pub allowed_tab_ids: Vec<String>,
    #[serde(default)]
    pub allow_mutations: bool,
}

impl Default for PrimaryBridgePolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            ephemeral_lease: true,
            allowed_domains: Vec::new(),
            allowed_tab_ids: Vec::new(),
            allow_mutations: false,
        }
    }
}

impl PrimaryBridgePolicy {
    /// Build a validated opt-in primary bridge policy scoped to approved domains/tabs.
    pub fn enabled_for(
        domains: impl IntoIterator<Item = String>,
        tab_ids: impl IntoIterator<Item = String>,
        allow_mutations: bool,
    ) -> Result<Self, BrowserBackendError> {
        let mut normalized_domains = BTreeSet::new();
        for raw in domains {
            normalized_domains.insert(normalize_bridge_domain(&raw)?);
        }
        let mut normalized_tabs = BTreeSet::new();
        for raw in tab_ids {
            let trimmed = raw.trim();
            if !valid_tab_id(trimmed) {
                return Err(BrowserBackendError::new(
                    ErrorCode::BadRequest,
                    "PRIMARY_BRIDGE_INVALID_TAB_ID",
                    format!("invalid primary bridge tab id `{trimmed}`"),
                ));
            }
            normalized_tabs.insert(trimmed.to_string());
        }
        if normalized_domains.is_empty() && normalized_tabs.is_empty() {
            return Err(BrowserBackendError::new(
                ErrorCode::BadRequest,
                "PRIMARY_BRIDGE_UNSCOPED",
                "primary browser bridge requires at least one approved domain or tab id",
            )
            .with_remediation(
                "Pass at least one explicit --primary-bridge-domain or --primary-bridge-tab.",
            ));
        }
        Ok(Self {
            enabled: true,
            ephemeral_lease: true,
            allowed_domains: normalized_domains.into_iter().collect(),
            allowed_tab_ids: normalized_tabs.into_iter().collect(),
            allow_mutations,
        })
    }

    /// Whether the bridge is enabled and carries a non-empty explicit scope.
    pub fn is_usable(&self) -> bool {
        self.enabled && (!self.allowed_domains.is_empty() || !self.allowed_tab_ids.is_empty())
    }

    /// Whether `url` is explicitly covered by `allowed_domains`.
    pub fn is_url_allowed(&self, url: &str) -> bool {
        if !self.enabled || self.allowed_domains.is_empty() {
            return false;
        }
        let Ok(parsed) = Url::parse(url) else {
            return false;
        };
        if !matches!(parsed.scheme(), "http" | "https") {
            return false;
        }
        let Some(host) = parsed.host_str() else {
            return false;
        };
        self.allowed_domains
            .iter()
            .any(|domain| domain_matches_host(domain, host))
    }

    /// Whether a primary-browser tab `(tab_id, url)` is exposed by this policy.
    ///
    /// Rejects non-`http(s)` internal browser schemes (`chrome://`, `file://`, etc.) and uses
    /// intersection (`AND`) when both `allowed_tab_ids` and `allowed_domains` are configured so
    /// adding a domain constraint strictly narrows tab access.
    pub fn is_tab_allowed(&self, tab_id: &str, url: &str) -> bool {
        if !self.enabled {
            return false;
        }
        let Ok(parsed) = Url::parse(url) else {
            return false;
        };
        if !matches!(parsed.scheme(), "http" | "https") {
            return false;
        }
        let tab_ok =
            self.allowed_tab_ids.is_empty() || self.allowed_tab_ids.iter().any(|id| id == tab_id);
        let domain_ok = self.allowed_domains.is_empty() || self.is_url_allowed(url);
        (!self.allowed_tab_ids.is_empty() || !self.allowed_domains.is_empty())
            && tab_ok
            && domain_ok
    }

    /// Produce the visible indicator metadata for the current activation state.
    pub fn indicator(&self, active: bool) -> PrimaryBridgeIndicator {
        if self.enabled && active {
            PrimaryBridgeIndicator::active(
                self.allowed_domains.clone(),
                self.allowed_tab_ids.clone(),
            )
        } else {
            PrimaryBridgeIndicator::inactive()
        }
    }
}

/// Primary browser bridge status projected in `/mnt/browser/status`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrimaryBridgeStatus {
    pub enabled: bool,
    pub active: bool,
    pub ephemeral_lease: bool,
    pub allow_mutations: bool,
    #[serde(default)]
    pub allowed_domains: Vec<String>,
    #[serde(default)]
    pub allowed_tab_ids: Vec<String>,
    pub indicator: PrimaryBridgeIndicator,
}

/// Validate an external browser navigation URL (`http://` or `https://` only, zero userinfo).
pub fn validate_browser_url(raw: &str) -> Result<String, ErrorCode> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_URL_BYTES
        || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return Err(ErrorCode::BadRequest);
    }
    let parsed = Url::parse(trimmed).map_err(|_| ErrorCode::BadRequest)?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(ErrorCode::BadRequest);
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err(ErrorCode::BadRequest);
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ErrorCode::BadRequest);
    }
    Ok(parsed.to_string())
}

/// Validate a local loopback CDP or extension relay endpoint URL.
pub fn validate_loopback_endpoint_url(raw: &str) -> Result<Url, BrowserBackendError> {
    let trimmed = raw.trim();
    let parsed = Url::parse(trimmed).map_err(|_| {
        BrowserBackendError::new(
            ErrorCode::BadRequest,
            "INVALID_CDP_ENDPOINT",
            "CDP or relay endpoint URL is malformed",
        )
    })?;
    if !matches!(parsed.scheme(), "http" | "https" | "ws" | "wss") {
        return Err(BrowserBackendError::new(
            ErrorCode::BadRequest,
            "INVALID_CDP_SCHEME",
            "CDP or relay endpoint must use http(s) or ws(s)",
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(BrowserBackendError::new(
            ErrorCode::BadRequest,
            "INVALID_CDP_CREDENTIALS",
            "CDP or relay endpoint must not embed credentials in URL",
        ));
    }
    let host = parsed.host_str().unwrap_or("");
    if !matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]") {
        return Err(BrowserBackendError::new(
            ErrorCode::NoAccess,
            "NON_LOOPBACK_CDP_ENDPOINT",
            format!("CDP or relay endpoint host `{host}` must be loopback"),
        ));
    }
    Ok(parsed)
}

/// Normalize and validate an operator-approved primary browser bridge domain.
pub fn normalize_bridge_domain(raw: &str) -> Result<String, BrowserBackendError> {
    let trimmed = raw.trim().to_ascii_lowercase();
    let candidate = trimmed
        .strip_prefix("*.")
        .unwrap_or(&trimmed)
        .trim_end_matches('.');
    if candidate.is_empty()
        || candidate.len() > 253
        || candidate.contains(['/', '\\', ':', '*', '?', '#', '@', ' ', '\0'])
        || !candidate.contains('.')
        || candidate
            .split('.')
            .any(|label| label.is_empty() || label.starts_with('-') || label.ends_with('-'))
        || !candidate
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-'))
    {
        return Err(BrowserBackendError::new(
            ErrorCode::BadRequest,
            "PRIMARY_BRIDGE_INVALID_DOMAIN",
            format!("invalid primary bridge domain `{raw}`"),
        ));
    }
    Ok(candidate.to_string())
}

/// Exact domain or strict subdomain boundary match (`sub.example.com` matches `example.com`,
/// while `evil-example.com` does NOT).
pub fn domain_matches_host(approved_domain: &str, host: &str) -> bool {
    let domain = approved_domain.trim().to_ascii_lowercase();
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if domain.is_empty() || host.is_empty() {
        return false;
    }
    host == domain
        || host
            .strip_suffix(&domain)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

/// Strip embedded userinfo and redact secret-like query parameter values from a URL.
pub fn sanitize_url_for_record(raw: &str) -> String {
    let Ok(mut parsed) = Url::parse(raw) else {
        return redact_browser_secrets(raw);
    };
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);
    if parsed.query().is_some() {
        let pairs: Vec<(String, String)> = parsed
            .query_pairs()
            .map(|(k, v)| {
                let lower = k.to_ascii_lowercase();
                if is_sensitive_query_key(&lower) {
                    (k.into_owned(), "[REDACTED]".to_string())
                } else {
                    (k.into_owned(), v.into_owned())
                }
            })
            .collect();
        parsed.query_pairs_mut().clear().extend_pairs(pairs);
    }
    parsed.set_fragment(None);
    parsed.to_string()
}

fn is_sensitive_query_key(key: &str) -> bool {
    matches!(
        key,
        "token"
            | "access_token"
            | "refresh_token"
            | "id_token"
            | "code"
            | "auth"
            | "key"
            | "api_key"
            | "apikey"
            | "secret"
            | "password"
            | "passwd"
            | "pwd"
            | "session"
            | "session_id"
            | "cvv"
            | "cvc"
            | "card"
            | "otp"
    ) || key.contains("token")
        || key.contains("secret")
        || key.contains("password")
}

/// Redact all bearer tokens and cookie headers from diagnostic text.
pub fn redact_browser_secrets(input: &str) -> String {
    let mut out = input.to_string();
    for prefix in ["Bearer ", "bearer ", "Cookie: ", "cookie: ", "Set-Cookie: "] {
        let mut search_from = 0;
        while let Some(rel_idx) = out[search_from..].find(prefix) {
            let start = search_from + rel_idx + prefix.len();
            let end = out[start..]
                .find(['\n', '\r', ';', '"', '\''])
                .map_or(out.len(), |rel| start + rel);
            out.replace_range(start..end, "[REDACTED]");
            search_from = start + "[REDACTED]".len();
        }
    }
    out
}

pub(super) fn looks_like_sensitive_input_value(value: &str) -> bool {
    let digits_only: String = value.chars().filter(char::is_ascii_digit).collect();
    (13..=19).contains(&digits_only.len())
        && value
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, ' ' | '-'))
}

/// Validate that a Chromium profile or downloads path is strictly isolated from primary-browser
/// user-data, cookie, and credential stores (especially `~/Library/*`).
pub fn validate_isolated_profile_dir(path: &Path) -> Result<PathBuf, BrowserBackendError> {
    if !path.is_absolute() {
        return Err(BrowserBackendError::new(
            ErrorCode::BadRequest,
            "BROWSER_PROFILE_NOT_ABSOLUTE",
            "isolated browser profile path must be absolute",
        ));
    }
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(BrowserBackendError::new(
            ErrorCode::BadRequest,
            "BROWSER_PROFILE_TRAVERSAL",
            "isolated browser profile path must not contain `..` traversal",
        ));
    }
    check_path_not_primary_browser_store(path)?;

    let mut existing = path.to_path_buf();
    let mut suffix = Vec::new();
    while std::fs::symlink_metadata(&existing).is_err() {
        let Some(name) = existing.file_name() else {
            break;
        };
        suffix.push(name.to_os_string());
        if !existing.pop() {
            break;
        }
    }
    if let Ok(meta) = std::fs::symlink_metadata(&existing) {
        if meta.file_type().is_symlink() {
            let link_target = std::fs::read_link(&existing).map_err(|_| {
                BrowserBackendError::new(
                    ErrorCode::NoAccess,
                    "PRIMARY_BROWSER_STORE_FORBIDDEN",
                    "isolated browser profile path cannot traverse an unreadable symlink",
                )
            })?;
            let resolved_target = if link_target.is_absolute() {
                link_target
            } else {
                existing
                    .parent()
                    .map_or_else(|| link_target.clone(), |p| p.join(&link_target))
            };
            check_path_not_primary_browser_store(&resolved_target)?;
        }
        if let Ok(mut canonical) = std::fs::canonicalize(&existing) {
            for seg in suffix.into_iter().rev() {
                canonical.push(seg);
            }
            check_path_not_primary_browser_store(&canonical)?;
            return Ok(canonical);
        } else if meta.file_type().is_symlink() {
            return Err(BrowserBackendError::new(
                ErrorCode::NoAccess,
                "PRIMARY_BROWSER_STORE_FORBIDDEN",
                "isolated browser profile path cannot be a broken symlink",
            ));
        }
    }
    Ok(path.to_path_buf())
}

fn check_path_not_primary_browser_store(path: &Path) -> Result<(), BrowserBackendError> {
    let parts: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(os) => Some(os.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();

    if let Some(lib_idx) = parts.iter().position(|seg| seg == "library") {
        let is_alan_system_store = parts.get(lib_idx + 1).map(String::as_str)
            == Some("application support")
            && parts.get(lib_idx + 2).map(String::as_str) == Some("alan")
            && parts.get(lib_idx + 3).map(String::as_str) == Some("system store");
        if !is_alan_system_store {
            return Err(BrowserBackendError::new(
                ErrorCode::NoAccess,
                "PRIMARY_BROWSER_STORE_FORBIDDEN",
                "isolated browser profile cannot use ~/Library outside Alan's System Store",
            )
            .with_remediation(
                "Use a dedicated Workstation profile directory under Alan's System Store.",
            ));
        }
    }

    const FORBIDDEN_SEGMENTS: &[&str] = &[
        "host store",
        ".alan",
        ".alan-dev",
        ".ssh",
        ".aws",
        ".azure",
        ".gnupg",
        ".kube",
        ".docker",
        ".netrc",
        ".npmrc",
        ".pypirc",
        "safari",
        "keychains",
        "cookies",
        "bravesoftware",
        "firefox",
        "mozilla",
        ".mozilla",
        "google-chrome",
        "microsoft edge",
        "vivaldi",
        "opera",
        "login data",
        "cookies.sqlite",
        "logins.json",
    ];
    for seg in &parts {
        if FORBIDDEN_SEGMENTS.contains(&seg.as_str()) {
            return Err(BrowserBackendError::new(
                ErrorCode::NoAccess,
                "PRIMARY_BROWSER_STORE_FORBIDDEN",
                format!("isolated browser profile path references forbidden store segment `{seg}`"),
            ));
        }
    }

    for window in parts.windows(2) {
        let pair = (window[0].as_str(), window[1].as_str());
        if matches!(
            pair,
            ("google", "chrome" | "chrome beta" | "chrome canary")
                | (
                    ".config",
                    "chromium" | "google-chrome" | "bravesoftware" | "vivaldi"
                )
                | ("application support", "chromium" | "arc" | "zen" | "google")
        ) {
            return Err(BrowserBackendError::new(
                ErrorCode::NoAccess,
                "PRIMARY_BROWSER_STORE_FORBIDDEN",
                "isolated browser profile cannot point into a primary browser user-data directory",
            ));
        }
    }
    Ok(())
}

/// Resolve dedicated Workstation-owned isolated profile and downloads directories under Alan's
/// System Store (or validated explicit overrides). Never resolves into primary-browser `~/Library`
/// profiles or cookie stores.
pub fn resolve_browser_storage_dirs(
    profile_override: Option<&str>,
    downloads_override: Option<&str>,
    home: Option<&Path>,
    xdg_data_home: Option<&Path>,
) -> Result<(PathBuf, PathBuf), BrowserBackendError> {
    let default_root = || -> Option<PathBuf> {
        let data_dir = if cfg!(target_os = "macos") {
            home.map(|h| h.join("Library").join("Application Support"))?
        } else {
            xdg_data_home
                .filter(|path| path.is_absolute())
                .map(Path::to_path_buf)
                .or_else(|| home.map(|h| h.join(".local").join("share")))?
        };
        Some(data_dir.join("Alan").join("System Store").join("browser"))
    };

    let raw_profile = match profile_override
        .map(str::trim)
        .filter(|val| !val.is_empty() && !val.contains(['\0', '\n', '\r']))
    {
        Some(val) => PathBuf::from(val),
        None => default_root()
            .map(|root| root.join("profile"))
            .ok_or_else(|| {
                BrowserBackendError::new(
                    ErrorCode::Io,
                    "BROWSER_PROFILE_UNRESOLVED",
                    "could not resolve Workstation browser profile directory",
                )
            })?,
    };
    let raw_downloads = match downloads_override
        .map(str::trim)
        .filter(|val| !val.is_empty() && !val.contains(['\0', '\n', '\r']))
    {
        Some(val) => PathBuf::from(val),
        None => default_root()
            .map(|root| root.join("downloads"))
            .unwrap_or_else(|| raw_profile.join("downloads")),
    };
    Ok((
        validate_isolated_profile_dir(&raw_profile)?,
        validate_isolated_profile_dir(&raw_downloads)?,
    ))
}

/// Classify whether an element belongs to a login, MFA, CAPTCHA, or payment surface.
pub fn classify_element_sensitivity(
    role: &str,
    name: &str,
    input_type: Option<&str>,
    autocomplete: Option<&str>,
    href: Option<&str>,
) -> Option<SensitiveSurfaceKind> {
    let role_l = role.to_ascii_lowercase();
    let name_l = name.to_ascii_lowercase();
    let type_l = input_type.unwrap_or("").to_ascii_lowercase();
    let auto_l = autocomplete.unwrap_or("").to_ascii_lowercase();
    let href_l = href.unwrap_or("").to_ascii_lowercase();

    if contains_any(
        &name_l,
        &[
            "captcha",
            "recaptcha",
            "hcaptcha",
            "turnstile",
            "altcha",
            "verify you are human",
            "i'm not a robot",
            "i am not a robot",
            "human verification",
        ],
    ) || contains_any(&role_l, &["captcha"])
        || contains_any(&href_l, &["recaptcha", "hcaptcha", "turnstile"])
    {
        return Some(SensitiveSurfaceKind::Captcha);
    }
    if auto_l.starts_with("cc-")
        || contains_any(
            &name_l,
            &[
                "credit card",
                "card number",
                "cvv",
                "cvc",
                "expiration date",
                "expiry",
                "pay now",
                "place order",
                "complete purchase",
                "confirm payment",
                "buy now",
                "checkout",
            ],
        )
    {
        return Some(SensitiveSurfaceKind::Payment);
    }
    if auto_l == "one-time-code"
        || contains_any(
            &name_l,
            &[
                "one-time code",
                "verification code",
                "authenticator",
                "2fa",
                "mfa",
                "two-factor",
                "otp",
                "passkey",
            ],
        )
    {
        return Some(SensitiveSurfaceKind::Mfa);
    }
    if type_l == "password"
        || matches!(auto_l.as_str(), "current-password" | "new-password")
        || contains_any(&name_l, &["password", "passcode"])
    {
        return Some(SensitiveSurfaceKind::Login);
    }
    None
}

/// Classify whether a non-sensitive interactive element represents a high-impact external mutation.
pub fn classify_element_high_impact(
    role: &str,
    name: &str,
    input_type: Option<&str>,
) -> Option<HighImpactKind> {
    let role_l = role.to_ascii_lowercase();
    let name_l = name.to_ascii_lowercase();
    let type_l = input_type.unwrap_or("").to_ascii_lowercase();
    let is_clickable = matches!(
        role_l.as_str(),
        "button" | "link" | "menuitem" | "submit" | "form"
    ) || matches!(type_l.as_str(), "submit" | "image");
    if !is_clickable {
        return None;
    }
    if contains_any(
        &name_l,
        &[
            "delete account",
            "close account",
            "change email",
            "update security",
            "revoke",
            "add ssh key",
            "create token",
            "account settings",
            "transfer ownership",
        ],
    ) {
        return Some(HighImpactKind::AccountChange);
    }
    if contains_any(
        &name_l,
        &[
            "publish",
            "post comment",
            "post reply",
            "tweet",
            "send message",
            "send email",
            "post",
            "comment",
        ],
    ) {
        return Some(HighImpactKind::PublicPost);
    }
    if matches!(type_l.as_str(), "submit" | "image")
        || contains_any(&name_l, &["submit", "confirm", "apply changes"])
    {
        return Some(HighImpactKind::FormSubmit);
    }
    None
}

/// Classify whether a page overall presents a login, MFA, CAPTCHA, or payment workflow.
pub fn classify_page_sensitivity(
    url: &str,
    title: &str,
    elements: &[BrowserElement],
) -> Option<SensitiveSurfaceKind> {
    for target in [
        SensitiveSurfaceKind::Captcha,
        SensitiveSurfaceKind::Payment,
        SensitiveSurfaceKind::Mfa,
        SensitiveSurfaceKind::Login,
    ] {
        if elements.iter().any(|el| el.sensitive == Some(target)) {
            return Some(target);
        }
    }
    let combined = format!(
        "{} {}",
        url.to_ascii_lowercase(),
        title.to_ascii_lowercase()
    );
    if contains_any(
        &combined,
        &[
            "captcha",
            "verify you are human",
            "challenge-platform",
            "just a moment",
        ],
    ) {
        return Some(SensitiveSurfaceKind::Captcha);
    }
    if contains_any(&combined, &["/checkout", "/payment", "/billing/pay"]) {
        return Some(SensitiveSurfaceKind::Payment);
    }
    if contains_any(
        &combined,
        &["/mfa", "/2fa", "/two-factor", "/verify-otp", "/totp"],
    ) {
        return Some(SensitiveSurfaceKind::Mfa);
    }
    if contains_any(
        &combined,
        &["/login", "/signin", "/sign-in", "/oauth/authorize"],
    ) {
        return Some(SensitiveSurfaceKind::Login);
    }
    None
}

/// Classify the security impact of an action before executing it on a tab.
///
/// Evaluates both element-level AND page-level sensitive surfaces (CAPTCHA, payment, MFA, login)
/// before falling through to `HighImpact` so clicking a generic Submit/Sign-In button or pressing
/// Enter on a sensitive page always triggers human takeover instead of executing directly.
pub fn classify_action_impact(
    req: &BrowserActionRequest,
    snapshot: Option<&BrowserTabSnapshot>,
    backend: BrowserBackendKind,
) -> ActionImpact {
    if let Some(snap) = snapshot {
        let target_el = req
            .ref_id
            .as_deref()
            .and_then(|ref_id| snap.elements.iter().find(|e| e.ref_id == ref_id));

        if let Some(el) = target_el
            && let Some(sensitive) = el.sensitive
        {
            return ActionImpact::SensitiveTakeover(sensitive);
        }

        if let Some(page_sensitive) = snap.detected_sensitive {
            if page_sensitive == SensitiveSurfaceKind::Captcha
                && matches!(
                    req.action,
                    BrowserActionKind::Click
                        | BrowserActionKind::Submit
                        | BrowserActionKind::Press
                        | BrowserActionKind::Type
                        | BrowserActionKind::Select
                )
            {
                return ActionImpact::SensitiveTakeover(SensitiveSurfaceKind::Captcha);
            }
            if is_sensitive_page_submission_action(req, target_el) {
                return ActionImpact::SensitiveTakeover(page_sensitive);
            }
        }

        if let Some(el) = target_el
            && let Some(high) = el.high_impact
        {
            return ActionImpact::HighImpact(high);
        }

        if is_implicit_form_enter_submit(req, target_el, snap) {
            return ActionImpact::HighImpact(HighImpactKind::FormSubmit);
        }
    }

    if backend == BrowserBackendKind::PrimaryBridge && req.action.is_mutating() {
        return ActionImpact::HighImpact(HighImpactKind::BridgedTabMutation);
    }
    if matches!(req.action, BrowserActionKind::Submit) {
        return ActionImpact::HighImpact(HighImpactKind::FormSubmit);
    }
    ActionImpact::Safe
}

fn is_implicit_form_enter_submit(
    req: &BrowserActionRequest,
    target_el: Option<&BrowserElement>,
    snap: &BrowserTabSnapshot,
) -> bool {
    if req.action != BrowserActionKind::Press {
        return false;
    }
    let raw_key = req.key.as_deref().unwrap_or("");
    let key = raw_key.trim().to_ascii_lowercase();
    if raw_key == " " || matches!(key.as_str(), "space" | "spacebar") {
        return target_el.is_some_and(|el| {
            el.in_form
                && (el.role.eq_ignore_ascii_case("button")
                    || el.input_type.as_deref().is_some_and(|t| {
                        matches!(t.to_ascii_lowercase().as_str(), "submit" | "image")
                    }))
        });
    }
    if !matches!(key.as_str(), "" | "enter" | "return") {
        return false;
    }
    if let Some(el) = target_el {
        return el.in_form
            || el.role.eq_ignore_ascii_case("form")
            || el
                .input_type
                .as_deref()
                .is_some_and(|t| matches!(t.to_ascii_lowercase().as_str(), "submit" | "image"));
    }
    snap.elements.iter().any(|el| {
        el.in_form
            || el.role.eq_ignore_ascii_case("form")
            || el
                .input_type
                .as_deref()
                .is_some_and(|t| matches!(t.to_ascii_lowercase().as_str(), "submit" | "image"))
    })
}

fn is_sensitive_page_submission_action(
    req: &BrowserActionRequest,
    target_el: Option<&BrowserElement>,
) -> bool {
    match req.action {
        BrowserActionKind::Submit => true,
        BrowserActionKind::Press => {
            let key = req.key.as_deref().unwrap_or("").trim().to_ascii_lowercase();
            matches!(key.as_str(), "" | "enter" | "return" | "space" | " ")
        }
        BrowserActionKind::Click => target_el.is_some_and(|el| {
            el.high_impact.is_some()
                || el
                    .input_type
                    .as_deref()
                    .is_some_and(|t| matches!(t.to_ascii_lowercase().as_str(), "submit" | "image"))
                || (el.role.eq_ignore_ascii_case("button")
                    && contains_any(
                        &el.name.to_ascii_lowercase(),
                        &[
                            "sign in",
                            "log in",
                            "login",
                            "continue",
                            "verify",
                            "confirm",
                            "submit",
                            "pay",
                            "purchase",
                            "order",
                            "checkout",
                            "authorize",
                            "approve",
                        ],
                    ))
        }),
        _ => false,
    }
}

/// Build a [`TakeoverYieldRequest`] carrying strictly non-secret metadata.
pub fn build_takeover_yield(
    tab_id: &str,
    reason: TakeoverReason,
    url: &str,
    title: &str,
    backend: BrowserBackendKind,
    viewport_hint: BrowserViewportHint,
) -> TakeoverYieldRequest {
    let clean_url = sanitize_url_for_record(url);
    let summary = format!(
        "Human takeover required on tab `{tab_id}` ({}) at {clean_url}; complete directly in the live browser viewport and release takeover.",
        reason.as_str()
    );
    TakeoverYieldRequest {
        yield_id: format!("takeover-{}", uuid::Uuid::new_v4()),
        kind: BROWSER_TAKEOVER_YIELD_KIND.to_string(),
        tab_id: tab_id.to_string(),
        reason,
        url: clean_url,
        title: title.to_string(),
        backend,
        summary,
        viewport_hint,
        credential_isolation: "direct_human_viewport_only".to_string(),
        requested_at: Utc::now().to_rfc3339(),
    }
}

/// Build a non-secret [`HighImpactYieldRequest`] for single-action human confirmation.
pub fn build_high_impact_yield(
    tab_id: &str,
    backend: BrowserBackendKind,
    impact: HighImpactKind,
    req: &BrowserActionRequest,
    url: &str,
) -> HighImpactYieldRequest {
    let clean_url = sanitize_url_for_record(url);
    let summary = format!(
        "Explicit single-action human confirmation required for {} ({}) on tab `{tab_id}` at {clean_url}.",
        impact.as_str(),
        req.safe_summary()
    );
    HighImpactYieldRequest {
        yield_id: format!("confirm-{}", uuid::Uuid::new_v4()),
        kind: BROWSER_HIGH_IMPACT_YIELD_KIND.to_string(),
        tab_id: tab_id.to_string(),
        backend,
        impact,
        action: req.action,
        ref_id: req.ref_id.clone(),
        url: clean_url,
        summary,
        requested_at: Utc::now().to_rfc3339(),
    }
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| haystack.contains(needle))
}
