//! Opt-in, default-off primary browser bridge scoping and dual-backend dispatch owned directly
//! by [`BrowserFs`].
//!
//! Safety invariants:
//! - Disabled by default (`PrimaryBridgePolicy::default().enabled == false`).
//! - Never reads `~/Library` or primary-browser SQLite cookie/login files — communicates
//!   exclusively over a controlled loopback CDP or browser extension relay protocol.
//! - Exposes ONLY tabs matching operator-approved domains or tab IDs; every other primary
//!   browser tab is hidden and fails closed with `ErrorCode::NoAccess`.
//! - Bridged tab mutations fail closed unless explicitly permitted (`allow_mutations`),
//!   while a visible active indicator remains projected in `status`, `meta.json`, `snapshot.txt`,
//!   and `events`.

use std::sync::{Arc, RwLock};

use alan_ap::ErrorCode;
use url::Url;

use super::BrowserFs;
use super::policy::{PrimaryBridgePolicy, PrimaryBridgeStatus, validate_browser_url};
use super::types::{
    BackendActionResult, BackendTabSummary, BrowserActionKind, BrowserActionRequest,
    BrowserBackend, BrowserBackendError, BrowserBackendKind, BrowserDownloadEntry,
    BrowserTabSnapshot, BrowserViewportHint, TakeoverReason,
};

pub(super) struct PrimaryBridgeSlot<B: BrowserBackend> {
    relay: Arc<B>,
    policy: RwLock<PrimaryBridgePolicy>,
}

impl<B: BrowserBackend> PrimaryBridgeSlot<B> {
    pub(super) fn new(relay: Arc<B>, policy: PrimaryBridgePolicy) -> Self {
        Self {
            relay,
            policy: RwLock::new(policy),
        }
    }

    pub(super) fn policy(&self) -> PrimaryBridgePolicy {
        self.policy
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(super) fn set_policy(&self, policy: PrimaryBridgePolicy) {
        *self.policy.write().unwrap_or_else(|e| e.into_inner()) = policy;
    }

    fn require_usable_policy(&self) -> Result<PrimaryBridgePolicy, BrowserBackendError> {
        let policy = self.policy();
        if !policy.enabled {
            return Err(BrowserBackendError::new(
                ErrorCode::NoAccess,
                "PRIMARY_BRIDGE_DISABLED",
                "primary browser bridge is disabled",
            )
            .with_remediation(
                "Enable primary browser bridge explicitly with approved domains or tab IDs.",
            ));
        }
        if !policy.is_usable() {
            return Err(BrowserBackendError::new(
                ErrorCode::NoAccess,
                "PRIMARY_BRIDGE_UNSCOPED",
                "primary browser bridge has no approved domains or tab IDs",
            ));
        }
        Ok(policy)
    }

    async fn require_allowed_tab(
        &self,
        tab_id: &str,
    ) -> Result<(PrimaryBridgePolicy, BackendTabSummary), BrowserBackendError> {
        let policy = self.require_usable_policy()?;
        let all_tabs = self.relay.list_tabs().await?;
        let Some(mut tab) = all_tabs.into_iter().find(|t| t.id == tab_id) else {
            return Err(BrowserBackendError::new(
                ErrorCode::NotFound,
                "BROWSER_TAB_NOT_FOUND",
                format!("bridged tab `{tab_id}` not found"),
            ));
        };
        if !policy.is_tab_allowed(&tab.id, &tab.url) {
            return Err(BrowserBackendError::new(
                ErrorCode::NoAccess,
                "PRIMARY_BRIDGE_SCOPE_DENIED",
                format!("tab `{tab_id}` is outside the approved primary browser bridge scope"),
            )
            .with_remediation(
                "Only tabs matching explicitly approved domains or tab IDs are accessible.",
            ));
        }
        tab.backend = BrowserBackendKind::PrimaryBridge;
        Ok((policy, tab))
    }

    async fn validate_action_scope(
        &self,
        tab_id: &str,
        action: &BrowserActionRequest,
        live_snapshot: Option<&BrowserTabSnapshot>,
    ) -> Result<(), BrowserBackendError> {
        let (policy, tab) = self.require_allowed_tab(tab_id).await?;
        if action.action == BrowserActionKind::Navigate {
            let target_url = action.url.as_deref().unwrap_or("");
            if !bridge_destination_allowed(&policy, &tab.url, target_url) {
                return Err(BrowserBackendError::new(
                    ErrorCode::NoAccess,
                    "PRIMARY_BRIDGE_DOMAIN_DENIED",
                    "cannot navigate a bridged tab outside the approved domain or tab origin",
                ));
            }
        }
        if action.action.is_mutating() && !policy.allow_mutations {
            return Err(BrowserBackendError::new(
                ErrorCode::NoAccess,
                "PRIMARY_BRIDGE_MUTATION_BLOCKED",
                "mutating a bridged primary-browser tab requires explicit human Yield authorization",
            )
            .with_remediation(
                "Keep primary browser bridge read-only or grant explicit mutation confirmation.",
            ));
        }
        // When mutations are permitted on a bridged tab, prevent clicking links, submitting
        // forms (with or without an explicit ref), or pressing Enter/Space from dispatching to a
        // destination outside the approved domain allowlist (or approved tab origin).
        let is_activation_press = action.action == BrowserActionKind::Press
            && matches!(
                action
                    .key
                    .as_deref()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase()
                    .as_str(),
                "" | "enter" | "return" | "space" | " "
            );
        if matches!(
            action.action,
            BrowserActionKind::Click | BrowserActionKind::Submit
        ) || is_activation_press
        {
            let fetched;
            let snapshot = match live_snapshot {
                Some(snap) => snap,
                None => {
                    fetched = self.relay.snapshot_tab(tab_id).await?;
                    &fetched
                }
            };
            if let Some(ref_id) = action.ref_id.as_deref() {
                let Some(el) = snapshot.elements.iter().find(|el| el.ref_id == ref_id) else {
                    return Err(BrowserBackendError::new(
                        ErrorCode::NotFound,
                        "BROWSER_STALE_REF",
                        format!("element ref `{ref_id}` not found in live bridged tab snapshot"),
                    ));
                };
                if let Some(href) = el.href.as_deref() {
                    validate_bridge_href(&policy, &tab.url, href)?;
                }
                if el.in_form && is_activation_press {
                    // Pressing Enter/Space inside a form can invoke the form's default submitter,
                    // which may carry an off-domain `formaction` override even when `form.action`
                    // stays on-domain.
                    for form_el in snapshot.elements.iter().filter(|e| {
                        e.role.eq_ignore_ascii_case("form")
                            || (e.in_form && e.role.eq_ignore_ascii_case("button"))
                    }) {
                        if let Some(href) = form_el.href.as_deref() {
                            validate_bridge_href(&policy, &tab.url, href)?;
                        }
                    }
                } else if el.href.is_none() && el.in_form {
                    for form in snapshot
                        .elements
                        .iter()
                        .filter(|e| e.role.eq_ignore_ascii_case("form"))
                    {
                        if let Some(href) = form.href.as_deref() {
                            validate_bridge_href(&policy, &tab.url, href)?;
                        }
                    }
                }
            } else if action.action == BrowserActionKind::Submit {
                // Ref-less `submit` targets the document's first `<form>`; fail closed if no form
                // is visible in the live snapshot or its destination escapes bridge scope.
                let Some(first_form) = snapshot
                    .elements
                    .iter()
                    .find(|el| el.role.eq_ignore_ascii_case("form"))
                else {
                    return Err(BrowserBackendError::new(
                        ErrorCode::NotFound,
                        "BROWSER_STALE_REF",
                        "ref-less submit requires a visible form in the live bridged tab snapshot",
                    ));
                };
                if let Some(href) = first_form.href.as_deref() {
                    validate_bridge_href(&policy, &tab.url, href)?;
                }
            } else if is_activation_press {
                for el in snapshot
                    .elements
                    .iter()
                    .filter(|e| e.role.eq_ignore_ascii_case("form") || e.in_form)
                {
                    if let Some(href) = el.href.as_deref() {
                        validate_bridge_href(&policy, &tab.url, href)?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn validate_bridge_href(
    policy: &PrimaryBridgePolicy,
    tab_url: &str,
    href: &str,
) -> Result<(), BrowserBackendError> {
    let resolved = Url::parse(tab_url)
        .ok()
        .and_then(|base| base.join(href).ok())
        .or_else(|| Url::parse(href).ok());
    let allowed = resolved
        .as_ref()
        .is_some_and(|u| bridge_destination_allowed(policy, tab_url, u.as_str()));
    if !allowed {
        return Err(BrowserBackendError::new(
            ErrorCode::NoAccess,
            "PRIMARY_BRIDGE_DOMAIN_DENIED",
            "link or form destination is outside the approved primary browser bridge scope",
        )
        .with_remediation(
            "Open off-domain destinations in the isolated Workstation browser instead.",
        ));
    }
    Ok(())
}

impl<B: BrowserBackend> BrowserFs<B> {
    /// Update the operator's primary browser bridge policy at runtime; disabling or clearing
    /// scope immediately reverts the active backend back to `Isolated`.
    pub fn update_primary_bridge_policy(&self, policy: PrimaryBridgePolicy) {
        if let Some(bridge) = self.primary_bridge.as_ref() {
            let usable = policy.is_usable();
            bridge.set_policy(policy);
            if !usable {
                *self
                    .active_backend
                    .write()
                    .unwrap_or_else(|e| e.into_inner()) = BrowserBackendKind::Isolated;
            }
        }
    }

    pub(super) fn active_backend(&self) -> BrowserBackendKind {
        *self
            .active_backend
            .read()
            .unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn profile_isolated(&self) -> bool {
        self.active_backend() == BrowserBackendKind::Isolated && self.isolated.profile_isolated()
    }

    pub(super) fn profile_mode_label(&self) -> &'static str {
        match self.active_backend() {
            BrowserBackendKind::Isolated => self.isolated.profile_mode_label(),
            BrowserBackendKind::PrimaryBridge => "primary_browser_scoped_bridge",
        }
    }

    pub(super) fn primary_bridge_status(&self) -> PrimaryBridgeStatus {
        let active = self.active_backend() == BrowserBackendKind::PrimaryBridge;
        let Some(bridge) = self.primary_bridge.as_ref() else {
            return PrimaryBridgeStatus::default();
        };
        let policy = bridge.policy();
        let active_usable = active && policy.is_usable();
        PrimaryBridgeStatus {
            enabled: policy.enabled,
            active: active_usable,
            ephemeral_lease: policy.ephemeral_lease,
            allow_mutations: policy.allow_mutations,
            allowed_domains: policy.allowed_domains.clone(),
            allowed_tab_ids: policy.allowed_tab_ids.clone(),
            indicator: policy.indicator(active_usable),
        }
    }

    fn bridge_or_denied(&self) -> Result<&PrimaryBridgeSlot<B>, BrowserBackendError> {
        let Some(bridge) = self.primary_bridge.as_ref() else {
            return Err(BrowserBackendError::new(
                ErrorCode::NoAccess,
                "PRIMARY_BRIDGE_DISABLED",
                "primary browser bridge is disabled by default",
            )
            .with_remediation(
                "Enable the primary browser bridge explicitly with a loopback relay and approved domains/tabs.",
            ));
        };
        let _ = bridge.require_usable_policy()?;
        Ok(bridge)
    }

    pub(super) fn switch_active_backend(
        &self,
        target: BrowserBackendKind,
    ) -> Result<PrimaryBridgeStatus, BrowserBackendError> {
        match target {
            BrowserBackendKind::Isolated => {
                *self
                    .active_backend
                    .write()
                    .unwrap_or_else(|e| e.into_inner()) = BrowserBackendKind::Isolated;
                Ok(self.primary_bridge_status())
            }
            BrowserBackendKind::PrimaryBridge => {
                let _ = self.bridge_or_denied()?;
                *self
                    .active_backend
                    .write()
                    .unwrap_or_else(|e| e.into_inner()) = BrowserBackendKind::PrimaryBridge;
                Ok(self.primary_bridge_status())
            }
        }
    }

    pub(super) async fn validate_bridge_action_scope(
        &self,
        backend: BrowserBackendKind,
        tab_id: &str,
        action: &BrowserActionRequest,
        live_snapshot: Option<&BrowserTabSnapshot>,
    ) -> Result<(), BrowserBackendError> {
        if backend != BrowserBackendKind::PrimaryBridge {
            return Ok(());
        }
        self.bridge_or_denied()?
            .validate_action_scope(tab_id, action, live_snapshot)
            .await
    }

    pub(super) async fn backend_list_tabs(
        &self,
        backend: BrowserBackendKind,
    ) -> Result<Vec<BackendTabSummary>, BrowserBackendError> {
        match backend {
            BrowserBackendKind::Isolated => self.isolated.list_tabs().await,
            BrowserBackendKind::PrimaryBridge => {
                let bridge = self.bridge_or_denied()?;
                let policy = bridge.require_usable_policy()?;
                let tabs = bridge.relay.list_tabs().await?;
                Ok(tabs
                    .into_iter()
                    .filter(|t| policy.is_tab_allowed(&t.id, &t.url))
                    .map(|mut t| {
                        t.backend = BrowserBackendKind::PrimaryBridge;
                        t
                    })
                    .collect())
            }
        }
    }

    pub(super) async fn backend_open_tab(
        &self,
        backend: BrowserBackendKind,
        url: &str,
    ) -> Result<BackendTabSummary, BrowserBackendError> {
        match backend {
            BrowserBackendKind::Isolated => self.isolated.open_tab(url).await,
            BrowserBackendKind::PrimaryBridge => {
                let bridge = self.bridge_or_denied()?;
                let policy = bridge.require_usable_policy()?;
                if !policy.allow_mutations {
                    return Err(BrowserBackendError::new(
                        ErrorCode::NoAccess,
                        "PRIMARY_BRIDGE_MUTATION_BLOCKED",
                        "opening a new tab in the primary browser requires explicit mutation authorization",
                    )
                    .with_remediation(
                        "Keep primary browser bridge read-only or grant explicit mutation confirmation.",
                    ));
                }
                if !policy.allowed_tab_ids.is_empty() {
                    return Err(BrowserBackendError::new(
                        ErrorCode::NoAccess,
                        "PRIMARY_BRIDGE_TAB_SCOPE_DENIED",
                        "cannot open new tabs when primary browser bridge is restricted to explicit tab IDs",
                    )
                    .with_remediation(
                        "Operate only on approved tab IDs or switch to the isolated Workstation browser.",
                    ));
                }
                let validated = validate_browser_url(url).map_err(|code| {
                    BrowserBackendError::new(code, "BROWSER_INVALID_URL", "invalid navigation URL")
                })?;
                if !policy.is_url_allowed(&validated) {
                    return Err(BrowserBackendError::new(
                        ErrorCode::NoAccess,
                        "PRIMARY_BRIDGE_DOMAIN_DENIED",
                        "URL domain is outside the approved primary browser bridge allowlist",
                    )
                    .with_remediation(
                        "Switch to the isolated Workstation browser or approve this domain explicitly.",
                    ));
                }
                let mut tab = bridge.relay.open_tab(&validated).await?;
                tab.backend = BrowserBackendKind::PrimaryBridge;
                Ok(tab)
            }
        }
    }

    pub(super) async fn backend_close_tab(
        &self,
        backend: BrowserBackendKind,
        tab_id: &str,
    ) -> Result<(), BrowserBackendError> {
        match backend {
            BrowserBackendKind::Isolated => self.isolated.close_tab(tab_id).await,
            BrowserBackendKind::PrimaryBridge => {
                let bridge = self.bridge_or_denied()?;
                let (policy, _) = bridge.require_allowed_tab(tab_id).await?;
                if !policy.allow_mutations {
                    return Err(BrowserBackendError::new(
                        ErrorCode::NoAccess,
                        "PRIMARY_BRIDGE_MUTATION_BLOCKED",
                        "closing a bridged primary-browser tab requires explicit mutation authorization",
                    ));
                }
                bridge.relay.close_tab(tab_id).await
            }
        }
    }

    pub(super) async fn backend_snapshot_tab(
        &self,
        backend: BrowserBackendKind,
        tab_id: &str,
    ) -> Result<BrowserTabSnapshot, BrowserBackendError> {
        match backend {
            BrowserBackendKind::Isolated => self.isolated.snapshot_tab(tab_id).await,
            BrowserBackendKind::PrimaryBridge => {
                let bridge = self.bridge_or_denied()?;
                let _ = bridge.require_allowed_tab(tab_id).await?;
                let mut snapshot = bridge.relay.snapshot_tab(tab_id).await?;
                snapshot.backend = BrowserBackendKind::PrimaryBridge;
                Ok(snapshot.sanitized())
            }
        }
    }

    pub(super) async fn backend_screenshot_tab(
        &self,
        backend: BrowserBackendKind,
        tab_id: &str,
    ) -> Result<Vec<u8>, BrowserBackendError> {
        match backend {
            BrowserBackendKind::Isolated => self.isolated.screenshot_tab(tab_id).await,
            BrowserBackendKind::PrimaryBridge => {
                let bridge = self.bridge_or_denied()?;
                let _ = bridge.require_allowed_tab(tab_id).await?;
                bridge.relay.screenshot_tab(tab_id).await
            }
        }
    }

    pub(super) async fn backend_perform_action(
        &self,
        backend: BrowserBackendKind,
        tab_id: &str,
        action: &BrowserActionRequest,
        live_snapshot: Option<&BrowserTabSnapshot>,
    ) -> Result<BackendActionResult, BrowserBackendError> {
        match backend {
            BrowserBackendKind::Isolated => self.isolated.perform_action(tab_id, action).await,
            BrowserBackendKind::PrimaryBridge => {
                let bridge = self.bridge_or_denied()?;
                bridge
                    .validate_action_scope(tab_id, action, live_snapshot)
                    .await?;
                bridge.relay.perform_action(tab_id, action).await
            }
        }
    }

    pub(super) async fn backend_begin_takeover(
        &self,
        backend: BrowserBackendKind,
        tab_id: &str,
        reason: TakeoverReason,
    ) -> Result<BrowserViewportHint, BrowserBackendError> {
        match backend {
            BrowserBackendKind::Isolated => self.isolated.begin_takeover(tab_id, reason).await,
            BrowserBackendKind::PrimaryBridge => {
                let bridge = self.bridge_or_denied()?;
                let _ = bridge.require_allowed_tab(tab_id).await?;
                let mut hint = bridge.relay.begin_takeover(tab_id, reason).await?;
                hint.backend = BrowserBackendKind::PrimaryBridge;
                Ok(hint)
            }
        }
    }

    pub(super) async fn backend_release_takeover(
        &self,
        backend: BrowserBackendKind,
        tab_id: &str,
    ) -> Result<(), BrowserBackendError> {
        match backend {
            BrowserBackendKind::Isolated => self.isolated.release_takeover(tab_id).await,
            BrowserBackendKind::PrimaryBridge => {
                let bridge = self.bridge_or_denied()?;
                let _ = bridge.require_allowed_tab(tab_id).await?;
                bridge.relay.release_takeover(tab_id).await
            }
        }
    }

    pub(super) async fn backend_list_downloads(
        &self,
        backend: BrowserBackendKind,
    ) -> Result<Vec<BrowserDownloadEntry>, BrowserBackendError> {
        match backend {
            BrowserBackendKind::Isolated => self.isolated.list_downloads().await,
            BrowserBackendKind::PrimaryBridge => {
                // Primary browser host Downloads folder is never exposed through the bridge.
                let _ = self.bridge_or_denied()?;
                Ok(Vec::new())
            }
        }
    }

    pub(super) async fn backend_read_download(
        &self,
        backend: BrowserBackendKind,
        name: &str,
        offset: u64,
        count: u32,
    ) -> Result<Vec<u8>, BrowserBackendError> {
        match backend {
            BrowserBackendKind::Isolated => self.isolated.read_download(name, offset, count).await,
            BrowserBackendKind::PrimaryBridge => {
                let _ = self.bridge_or_denied()?;
                Err(BrowserBackendError::new(
                    ErrorCode::NoAccess,
                    "PRIMARY_BRIDGE_DOWNLOADS_DENIED",
                    "host primary-browser downloads are never exposed through the bridge",
                ))
            }
        }
    }
}

fn bridge_destination_allowed(
    policy: &PrimaryBridgePolicy,
    current_tab_url: &str,
    target_url: &str,
) -> bool {
    if !policy.allowed_domains.is_empty() {
        return policy.is_url_allowed(target_url);
    }
    if !policy.enabled || policy.allowed_tab_ids.is_empty() {
        return false;
    }
    let (Ok(current), Ok(target)) = (Url::parse(current_tab_url), Url::parse(target_url)) else {
        return false;
    };
    if !matches!(current.scheme(), "http" | "https") || !matches!(target.scheme(), "http" | "https")
    {
        return false;
    }
    let (Some(cur_host), Some(dst_host)) = (current.host_str(), target.host_str()) else {
        return false;
    };
    cur_host.eq_ignore_ascii_case(dst_host)
        && current.port_or_known_default() == target.port_or_known_default()
}
