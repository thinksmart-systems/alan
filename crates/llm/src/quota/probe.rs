//! `QuotaProbe`, its HTTP implementation, and custom/admin probe helpers.
//!
//! Probes are advisory: a failed or unrecognized upstream response never
//! returns an error and never blocks routing. Active presets degrade to
//! `Unavailable`, best-effort/passive presets degrade to `Unknown`, and no
//! secret is ever logged or projected.

use std::fmt;
use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::StatusCode;
use serde_json::Value;

use super::model::{
    AccountQuotaMeta, AccountQuotaSnapshot, BalanceInfo, QuotaAvailability, QuotaSource,
    ReportedSpend, unix_timestamp,
};
use super::parse::{
    parse_anthropic_cost_report_at, parse_commandcode_usage, parse_deepseek_balance_detail,
    parse_moonshot_balance_with_currency, parse_openai_org_costs_at,
    parse_opencode_console_billing, parse_opencode_go_usage, parse_openrouter_credits_detail,
    parse_openrouter_key, parse_siliconflow_user_info_with_currency,
};
use super::time::format_rfc3339_utc;
use crate::routing::{PresetQuotaStrategy, ProviderPreset};

const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const COMMANDCODE_CREDITS_PATH: &str = "/alpha/billing/credits";
const OPENCODE_BILLING_STATUS_PATH: &str = "/console/api/billing/status";
const SECS_PER_DAY: i64 = 86_400;
const ADMIN_COSTS_LOOKBACK_DAYS: i64 = 29;

/// Bearer token plus optional provider-scoped headers for a quota probe.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct QuotaProbeCredential {
    /// Bearer token or API key.
    pub bearer: String,
    /// Additional non-auth headers (for example `x-opencode-org-id`).
    pub extra_headers: Vec<(String, String)>,
}

impl fmt::Debug for QuotaProbeCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuotaProbeCredential")
            .field("has_bearer", &!self.bearer.trim().is_empty())
            .field("extra_headers_len", &self.extra_headers.len())
            .finish()
    }
}

impl QuotaProbeCredential {
    /// Construct a credential carrying only a bearer token.
    pub fn bearer(bearer: impl Into<String>) -> Self {
        Self {
            bearer: bearer.into(),
            extra_headers: Vec::new(),
        }
    }

    /// Attach additional headers (for example `x-opencode-org-id`).
    pub fn with_extra_headers(mut self, headers: Vec<(String, String)>) -> Self {
        self.extra_headers.extend(headers);
        self
    }

    /// Attach a single extra header.
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_headers.push((name.into(), value.into()));
        self
    }

    fn trimmed_bearer(&self) -> Option<&str> {
        let trimmed = self.bearer.trim();
        (!trimmed.is_empty()).then_some(trimmed)
    }
}

/// Account-scoped quota probe.
#[async_trait]
pub trait QuotaProbe: Send + Sync {
    /// Preset this probe reports for.
    fn preset(&self) -> ProviderPreset;

    /// Probe upstream quota/balance. Never errors; absence stays `Unknown`.
    async fn probe(&self, credential: Option<&str>) -> AccountQuotaSnapshot;

    /// Probe upstream quota/balance with bearer token plus optional extra headers.
    async fn probe_with_credential(
        &self,
        credential: Option<&QuotaProbeCredential>,
    ) -> AccountQuotaSnapshot {
        self.probe(credential.map(|cred| cred.bearer.as_str()))
            .await
    }
}

/// HTTP-backed [`QuotaProbe`] for active and best-effort presets.
pub struct HttpQuotaProbe {
    preset: ProviderPreset,
    client: Option<reqwest::Client>,
    usage_url: Option<String>,
}

impl HttpQuotaProbe {
    /// Build a probe for a preset using its canonical usage URL.
    pub fn for_preset(preset: ProviderPreset) -> Self {
        Self {
            preset,
            client: default_probe_client(),
            usage_url: preset.quota_strategy().usage_url().map(ToString::to_string),
        }
    }

    /// Build a probe with an explicit HTTP client and canonical URL.
    ///
    /// Callers supplying a custom client should configure
    /// `reqwest::redirect::Policy::none()` so credentials are never forwarded
    /// across redirects.
    pub fn with_client(preset: ProviderPreset, client: reqwest::Client) -> Self {
        Self {
            client: Some(client),
            ..Self::for_preset(preset)
        }
    }

    /// Build a probe against an explicit URL (tests, local mocks).
    pub fn with_usage_url(preset: ProviderPreset, usage_url: impl Into<String>) -> Self {
        Self {
            preset,
            client: default_probe_client(),
            usage_url: Some(usage_url.into()),
        }
    }

    /// Canonical usage URL, when the preset probes one.
    pub fn usage_url(&self) -> Option<&str> {
        self.usage_url.as_deref()
    }

    fn degraded(&self) -> AccountQuotaSnapshot {
        match self.preset.quota_strategy() {
            PresetQuotaStrategy::Active { .. } => AccountQuotaSnapshot::unavailable(self.preset),
            PresetQuotaStrategy::BestEffort { .. } | PresetQuotaStrategy::Passive => {
                AccountQuotaSnapshot::unknown(self.preset)
            }
        }
    }

    fn default_meta(&self) -> Option<AccountQuotaMeta> {
        self.preset.console_url().map(|url| AccountQuotaMeta {
            console_url: Some(url.to_string()),
            ..AccountQuotaMeta::default()
        })
    }

    fn apply_credential(
        mut request: reqwest::RequestBuilder,
        credential: Option<&QuotaProbeCredential>,
    ) -> reqwest::RequestBuilder {
        let Some(cred) = credential else {
            return request;
        };
        if let Some(bearer) = cred.trimmed_bearer() {
            request = request.bearer_auth(bearer);
        }
        for (name, value) in &cred.extra_headers {
            let name = name.trim();
            let value = value.trim();
            if !name.is_empty() && !value.is_empty() && !name.eq_ignore_ascii_case("authorization")
            {
                request = request.header(name, value);
            }
        }
        request
    }

    async fn fetch_json(
        &self,
        url: &str,
        credential: Option<&QuotaProbeCredential>,
    ) -> FetchOutcome {
        let Some(client) = self.client.as_ref() else {
            return FetchOutcome::TransportError;
        };
        let request = Self::apply_credential(client.get(url).timeout(PROBE_TIMEOUT), credential);
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                tracing::debug!(
                    preset = self.preset.as_str(),
                    error = %error,
                    "quota probe transport failed; degrading"
                );
                return FetchOutcome::TransportError;
            }
        };
        let status = response.status();
        if !status.is_success() {
            tracing::debug!(
                preset = self.preset.as_str(),
                status = status.as_u16(),
                "quota probe returned non-success; degrading"
            );
            return FetchOutcome::HttpStatus(status);
        }
        match response.json::<Value>().await {
            Ok(value) => FetchOutcome::Json(value),
            Err(error) => {
                tracing::debug!(
                    preset = self.preset.as_str(),
                    error = %error,
                    "quota probe body was not JSON; degrading"
                );
                FetchOutcome::InvalidJson
            }
        }
    }

    async fn probe_openrouter(
        &self,
        credits_url: &str,
        credential: Option<&QuotaProbeCredential>,
    ) -> AccountQuotaSnapshot {
        let key_url = derive_openrouter_key_url(credits_url);
        let (credits_outcome, key_outcome) = match key_url.as_deref() {
            Some(key_url) => {
                tokio::join!(
                    self.fetch_json(credits_url, credential),
                    self.fetch_json(key_url, credential)
                )
            }
            None => (
                self.fetch_json(credits_url, credential).await,
                FetchOutcome::Skipped,
            ),
        };

        let credits_detail = match &credits_outcome {
            FetchOutcome::Json(value) => parse_openrouter_credits_detail(value),
            _ => None,
        };
        let key_info = match &key_outcome {
            FetchOutcome::Json(value) => parse_openrouter_key(value),
            _ => None,
        };

        if credits_detail.is_none() && key_info.is_none() {
            return match credits_outcome {
                FetchOutcome::Json(_) => AccountQuotaSnapshot::unknown(self.preset),
                _ => self.degraded(),
            };
        }

        let mut balances = Vec::new();
        let balance = match credits_detail {
            Some((bal, breakdown)) => {
                balances.push(breakdown);
                bal
            }
            None => BalanceInfo::Unknown,
        };

        let mut windows = Vec::new();
        let mut reported_spend = None;
        let mut plan = None;
        if let Some(info) = key_info {
            if let Some(key_bal) = info.key_balance {
                balances.push(key_bal);
            }
            windows = info.windows;
            reported_spend = info.reported_spend;
            plan = info.plan;
        }

        let credits_forbidden = matches!(
            credits_outcome,
            FetchOutcome::HttpStatus(StatusCode::FORBIDDEN)
        );
        let detail_code =
            (credits_forbidden && !balance.is_reported()).then(|| "key_scope_only".to_string());

        let mut snapshot = AccountQuotaSnapshot::reported(self.preset, windows, balance);
        snapshot.source = Some(QuotaSource::ActiveApi);
        snapshot.balances = balances;
        snapshot.reported_spend = reported_spend;
        snapshot.meta = Some(AccountQuotaMeta {
            plan,
            is_available: None,
            console_url: self.preset.console_url().map(str::to_string),
            detail_code,
        });
        if snapshot.has_reported_data() {
            snapshot.availability = QuotaAvailability::Reported;
        }
        snapshot
    }

    async fn probe_opencode_go(
        &self,
        usage_url: &str,
        credential: Option<&QuotaProbeCredential>,
    ) -> AccountQuotaSnapshot {
        let usage_value = match self.fetch_json(usage_url, credential).await {
            FetchOutcome::Json(value) => value,
            _ => return self.degraded(),
        };

        let mut snapshot = match parse_opencode_go_usage(&usage_value) {
            Some(windows) => {
                let mut snap =
                    AccountQuotaSnapshot::reported(self.preset, windows, BalanceInfo::Unknown);
                snap.source = Some(QuotaSource::ActiveApi);
                snap.meta = self.default_meta();
                snap
            }
            None => AccountQuotaSnapshot::unknown(self.preset),
        };

        // Best-effort same-origin billing fallback; ignore 403/404/non-JSON silently.
        if let Some(billing_url) = derive_same_origin_path(usage_url, OPENCODE_BILLING_STATUS_PATH)
            && let FetchOutcome::Json(billing_value) =
                self.fetch_json(&billing_url, credential).await
            && let Some(billing) = parse_opencode_console_billing(&billing_value)
        {
            snapshot.balance = billing.balance;
            snapshot.balances.push(billing.breakdown);
            snapshot.source = Some(QuotaSource::ActiveApi);
            let meta = snapshot.meta.get_or_insert_with(|| AccountQuotaMeta {
                console_url: self.preset.console_url().map(str::to_string),
                ..AccountQuotaMeta::default()
            });
            if meta.plan.is_none() {
                meta.plan = billing.plan;
            }
            if snapshot.has_reported_data() {
                snapshot.availability = QuotaAvailability::Reported;
            }
        }

        snapshot
    }

    async fn probe_opencode_zen(
        &self,
        billing_url: &str,
        credential: Option<&QuotaProbeCredential>,
    ) -> AccountQuotaSnapshot {
        if credential
            .and_then(QuotaProbeCredential::trimmed_bearer)
            .is_some_and(|token| token.eq_ignore_ascii_case("public"))
        {
            let mut snapshot = AccountQuotaSnapshot::unknown(self.preset);
            snapshot.balance = BalanceInfo::None;
            snapshot.source = Some(QuotaSource::Unsupported);
            snapshot.meta = Some(AccountQuotaMeta {
                plan: Some("free".to_string()),
                is_available: Some(true),
                console_url: self.preset.console_url().map(str::to_string),
                detail_code: Some("public_free_tier".to_string()),
            });
            return snapshot;
        }

        match self.fetch_json(billing_url, credential).await {
            FetchOutcome::Json(value) => match parse_opencode_console_billing(&value) {
                Some(billing) => {
                    let mut snapshot =
                        AccountQuotaSnapshot::reported(self.preset, Vec::new(), billing.balance);
                    snapshot.source = Some(QuotaSource::ActiveApi);
                    snapshot.balances.push(billing.breakdown);
                    snapshot.meta = Some(AccountQuotaMeta {
                        plan: billing.plan,
                        is_available: None,
                        console_url: self.preset.console_url().map(str::to_string),
                        detail_code: None,
                    });
                    if snapshot.has_reported_data() {
                        snapshot.availability = QuotaAvailability::Reported;
                    }
                    snapshot
                }
                None => AccountQuotaSnapshot::unknown(self.preset),
            },
            FetchOutcome::HttpStatus(StatusCode::FORBIDDEN) => {
                let mut snapshot = AccountQuotaSnapshot::unknown(self.preset);
                snapshot.source = Some(QuotaSource::Unsupported);
                snapshot.meta = Some(AccountQuotaMeta {
                    plan: None,
                    is_available: None,
                    console_url: self.preset.console_url().map(str::to_string),
                    detail_code: Some("billing_scope_unavailable".to_string()),
                });
                snapshot
            }
            _ => self.degraded(),
        }
    }

    async fn probe_deepseek(
        &self,
        url: &str,
        credential: Option<&QuotaProbeCredential>,
    ) -> AccountQuotaSnapshot {
        let value = match self.fetch_json(url, credential).await {
            FetchOutcome::Json(value) => value,
            _ => return self.degraded(),
        };
        match parse_deepseek_balance_detail(&value) {
            Some(detail) => {
                let mut snapshot =
                    AccountQuotaSnapshot::reported(self.preset, Vec::new(), detail.balance);
                snapshot.source = Some(QuotaSource::ActiveApi);
                snapshot.balances = detail.balances;
                snapshot.meta = Some(AccountQuotaMeta {
                    plan: None,
                    is_available: detail.is_available,
                    console_url: self.preset.console_url().map(str::to_string),
                    detail_code: None,
                });
                snapshot
            }
            None => AccountQuotaSnapshot::unknown(self.preset),
        }
    }

    async fn probe_commandcode(
        &self,
        url: &str,
        credential: Option<&QuotaProbeCredential>,
    ) -> AccountQuotaSnapshot {
        let Some(client) = self.client.as_ref() else {
            return self.degraded();
        };
        let mut request =
            Self::apply_credential(client.get(url).timeout(PROBE_TIMEOUT), credential);
        if let Some(bearer) = credential.and_then(QuotaProbeCredential::trimmed_bearer)
            && let Some(org_id) = self.commandcode_org_id(url, bearer).await
        {
            request = request.query(&[("orgId", org_id)]);
        }
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                tracing::debug!(
                    preset = self.preset.as_str(),
                    error = %error,
                    "quota probe transport failed; degrading"
                );
                return self.degraded();
            }
        };
        if !response.status().is_success() {
            tracing::debug!(
                preset = self.preset.as_str(),
                status = response.status().as_u16(),
                "quota probe returned non-success; degrading"
            );
            return self.degraded();
        }
        let value = match response.json::<Value>().await {
            Ok(value) => value,
            Err(error) => {
                tracing::debug!(
                    preset = self.preset.as_str(),
                    error = %error,
                    "quota probe body was not JSON; degrading"
                );
                return self.degraded();
            }
        };
        let usage = parse_commandcode_usage(&value);
        let mut snapshot =
            AccountQuotaSnapshot::reported(self.preset, usage.windows, usage.balance);
        snapshot.balances = usage.balances;
        if snapshot.has_reported_data() {
            snapshot.source = Some(QuotaSource::ActiveApi);
            snapshot.availability = QuotaAvailability::Reported;
        }
        let meta = AccountQuotaMeta {
            plan: None,
            is_available: usage.is_available,
            console_url: self.preset.console_url().map(str::to_string),
            detail_code: None,
        };
        if !meta.is_empty() {
            snapshot.meta = Some(meta);
        }
        snapshot
    }

    async fn commandcode_org_id(&self, usage_url: &str, key: &str) -> Option<String> {
        let mut identity_url = reqwest::Url::parse(usage_url).ok()?;
        if !identity_url.path().ends_with(COMMANDCODE_CREDITS_PATH) {
            return None;
        }
        identity_url.set_path("/alpha/whoami");
        identity_url.set_query(None);
        identity_url.set_fragment(None);
        let client = self.client.as_ref()?;
        let identity = client
            .get(identity_url)
            .timeout(PROBE_TIMEOUT)
            .bearer_auth(key)
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?
            .json::<Value>()
            .await
            .ok()?;
        identity
            .pointer("/org/id")
            .and_then(Value::as_str)
            .filter(|id| !id.trim().is_empty())
            .map(str::to_owned)
    }
}

#[async_trait]
impl QuotaProbe for HttpQuotaProbe {
    fn preset(&self) -> ProviderPreset {
        self.preset
    }

    async fn probe(&self, credential: Option<&str>) -> AccountQuotaSnapshot {
        let cred = credential.map(QuotaProbeCredential::bearer);
        self.probe_with_credential(cred.as_ref()).await
    }

    async fn probe_with_credential(
        &self,
        credential: Option<&QuotaProbeCredential>,
    ) -> AccountQuotaSnapshot {
        let Some(url) = self.usage_url.as_deref() else {
            return AccountQuotaSnapshot::unknown(self.preset);
        };
        match self.preset {
            ProviderPreset::OpenRouter => self.probe_openrouter(url, credential).await,
            ProviderPreset::OpenCodeGo => self.probe_opencode_go(url, credential).await,
            ProviderPreset::OpenCodeZen => self.probe_opencode_zen(url, credential).await,
            ProviderPreset::DeepSeek => self.probe_deepseek(url, credential).await,
            ProviderPreset::CommandCode => self.probe_commandcode(url, credential).await,
            ProviderPreset::OpenAi
            | ProviderPreset::Chatgpt
            | ProviderPreset::VertexGemini
            | ProviderPreset::Typesafe => AccountQuotaSnapshot::unknown(self.preset),
        }
    }
}

enum FetchOutcome {
    Json(Value),
    HttpStatus(StatusCode),
    TransportError,
    InvalidJson,
    Skipped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CustomEndpointKind {
    MoonshotCn,
    MoonshotAi,
    SiliconFlowCn,
    SiliconFlowCom,
}

impl CustomEndpointKind {
    fn probe_path(self) -> &'static str {
        match self {
            Self::MoonshotCn | Self::MoonshotAi => "/v1/users/me/balance",
            Self::SiliconFlowCn | Self::SiliconFlowCom => "/v1/user/info",
        }
    }

    fn default_currency(self) -> &'static str {
        match self {
            Self::MoonshotCn | Self::SiliconFlowCn => "CNY",
            Self::MoonshotAi | Self::SiliconFlowCom => "USD",
        }
    }

    fn console_url(self) -> &'static str {
        match self {
            Self::MoonshotCn => "https://platform.moonshot.cn/console/account",
            Self::MoonshotAi => "https://platform.moonshot.ai/console/account",
            Self::SiliconFlowCn => "https://cloud.siliconflow.cn/expensebill",
            Self::SiliconFlowCom => "https://cloud.siliconflow.com/expensebill",
        }
    }

    fn parse(self, value: &Value) -> Option<(BalanceInfo, super::model::BalanceBreakdown)> {
        match self {
            Self::MoonshotCn | Self::MoonshotAi => {
                parse_moonshot_balance_with_currency(value, self.default_currency())
            }
            Self::SiliconFlowCn | Self::SiliconFlowCom => {
                parse_siliconflow_user_info_with_currency(value, self.default_currency())
            }
        }
    }
}

pub(crate) fn match_custom_endpoint(base_url: &str) -> Option<(CustomEndpointKind, reqwest::Url)> {
    let mut url = reqwest::Url::parse(base_url.trim()).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let kind = match host.as_str() {
        "api.moonshot.cn" => CustomEndpointKind::MoonshotCn,
        "api.moonshot.ai" => CustomEndpointKind::MoonshotAi,
        "api.siliconflow.cn" => CustomEndpointKind::SiliconFlowCn,
        "api.siliconflow.com" => CustomEndpointKind::SiliconFlowCom,
        _ => return None,
    };
    url.set_path(kind.probe_path());
    url.set_query(None);
    url.set_fragment(None);
    Some((kind, url))
}

/// Best-effort quota probe for strictly matched well-known custom endpoints:
/// `api.moonshot.cn`, `api.moonshot.ai`, `api.siliconflow.cn`, and `api.siliconflow.com`.
///
/// Always uses an internal no-redirect HTTP client (`Policy::none()`) and returns
/// `None` for any non-matching host, non-HTTPS scheme, non-default port, or URL
/// containing userinfo so credentials are never sent or redirected to unintended hosts.
pub async fn probe_custom_endpoint_quota(
    base_url: &str,
    credential: Option<&QuotaProbeCredential>,
) -> Option<AccountQuotaSnapshot> {
    let (kind, probe_url) = match_custom_endpoint(base_url)?;
    Some(probe_custom_endpoint_with_url(probe_url, kind, credential).await)
}

pub(crate) async fn probe_custom_endpoint_with_url(
    probe_url: reqwest::Url,
    kind: CustomEndpointKind,
    credential: Option<&QuotaProbeCredential>,
) -> AccountQuotaSnapshot {
    let Some(client) = default_probe_client() else {
        return AccountQuotaSnapshot::unknown(ProviderPreset::OpenAi);
    };
    let request =
        HttpQuotaProbe::apply_credential(client.get(probe_url).timeout(PROBE_TIMEOUT), credential);
    let response = match request.send().await {
        Ok(response) if response.status().is_success() => response,
        _ => return AccountQuotaSnapshot::unknown(ProviderPreset::OpenAi),
    };
    let Ok(value) = response.json::<Value>().await else {
        return AccountQuotaSnapshot::unknown(ProviderPreset::OpenAi);
    };
    match kind.parse(&value) {
        Some((balance, breakdown)) => {
            let mut snapshot =
                AccountQuotaSnapshot::reported(ProviderPreset::OpenAi, Vec::new(), balance);
            snapshot.source = Some(QuotaSource::ActiveApi);
            snapshot.balances.push(breakdown);
            snapshot.meta = Some(AccountQuotaMeta {
                plan: None,
                is_available: None,
                console_url: Some(kind.console_url().to_string()),
                detail_code: None,
            });
            snapshot
        }
        None => AccountQuotaSnapshot::unknown(ProviderPreset::OpenAi),
    }
}

/// Best-effort probe of OpenAI's organization costs API (`GET /v1/organization/costs`)
/// using an explicit OpenAI admin key.
///
/// Strictly requires the official `https://api.openai.com` origin (HTTPS, default
/// port, no userinfo) and always uses an internal no-redirect HTTP client
/// (`Policy::none()`) so high-privilege admin keys are never sent or redirected
/// to arbitrary hosts.
pub async fn probe_openai_admin_costs(base_url: &str, admin_key: &str) -> Option<ReportedSpend> {
    let url = match_openai_admin_origin(base_url)?;
    probe_openai_admin_costs_with_url(url, admin_key).await
}

pub(crate) fn match_openai_admin_origin(base_url: &str) -> Option<reqwest::Url> {
    match_official_https_origin(base_url, "api.openai.com", "/v1/organization/costs")
}

pub(crate) async fn probe_openai_admin_costs_with_url(
    url: reqwest::Url,
    admin_key: &str,
) -> Option<ReportedSpend> {
    let admin_key = admin_key.trim();
    if admin_key.is_empty() {
        return None;
    }
    let client = default_probe_client()?;
    let now_unix = unix_timestamp();
    let today_utc_start = now_unix - now_unix.rem_euclid(SECS_PER_DAY);
    let start_time = today_utc_start.saturating_sub(ADMIN_COSTS_LOOKBACK_DAYS * SECS_PER_DAY);

    let response = client
        .get(url)
        .timeout(PROBE_TIMEOUT)
        .bearer_auth(admin_key)
        .query(&[
            ("start_time", start_time.to_string()),
            ("bucket_width", "1d".to_string()),
            ("limit", "31".to_string()),
        ])
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let value = response.json::<Value>().await.ok()?;
    parse_openai_org_costs_at(&value, now_unix)
}

/// Best-effort probe of Anthropic's organization cost report API
/// (`GET /v1/organizations/cost_report`) using an explicit Anthropic admin key.
///
/// Strictly requires the official `https://api.anthropic.com` origin (HTTPS,
/// default port, no userinfo) and always uses an internal no-redirect HTTP client
/// (`Policy::none()`) so high-privilege admin keys are never sent or redirected
/// to arbitrary hosts.
pub async fn probe_anthropic_admin_costs(base_url: &str, admin_key: &str) -> Option<ReportedSpend> {
    let url = match_anthropic_admin_origin(base_url)?;
    probe_anthropic_admin_costs_with_url(url, admin_key).await
}

pub(crate) fn match_anthropic_admin_origin(base_url: &str) -> Option<reqwest::Url> {
    match_official_https_origin(
        base_url,
        "api.anthropic.com",
        "/v1/organizations/cost_report",
    )
}

pub(crate) async fn probe_anthropic_admin_costs_with_url(
    url: reqwest::Url,
    admin_key: &str,
) -> Option<ReportedSpend> {
    let admin_key = admin_key.trim();
    if admin_key.is_empty() {
        return None;
    }
    let client = default_probe_client()?;
    let now_unix = unix_timestamp();
    // Align to UTC-midnight bucket boundaries with `ending_at` at tomorrow's UTC
    // midnight so Anthropic's exclusive `ending_at` filter includes today's 1d bucket.
    let today_utc_start = now_unix - now_unix.rem_euclid(SECS_PER_DAY);
    let starting_at = format_rfc3339_utc(
        today_utc_start.saturating_sub(ADMIN_COSTS_LOOKBACK_DAYS * SECS_PER_DAY),
    );
    let ending_at = format_rfc3339_utc(today_utc_start.saturating_add(SECS_PER_DAY));

    let response = client
        .get(url)
        .timeout(PROBE_TIMEOUT)
        .header("x-api-key", admin_key)
        .header("anthropic-version", "2023-06-01")
        .query(&[
            ("starting_at", starting_at),
            ("ending_at", ending_at),
            ("bucket_width", "1d".to_string()),
            ("limit", "31".to_string()),
        ])
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let value = response.json::<Value>().await.ok()?;
    parse_anthropic_cost_report_at(&value, now_unix)
}

static NO_REDIRECT_PROBE_CLIENT: LazyLock<Option<reqwest::Client>> = LazyLock::new(|| {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()
});

fn default_probe_client() -> Option<reqwest::Client> {
    NO_REDIRECT_PROBE_CLIENT.clone()
}

fn match_official_https_origin(
    base_url: &str,
    expected_host: &str,
    path: &str,
) -> Option<reqwest::Url> {
    let mut url = reqwest::Url::parse(base_url.trim()).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let host = url.host_str()?;
    if !host.eq_ignore_ascii_case(expected_host) {
        return None;
    }
    url.set_path(path);
    url.set_query(None);
    url.set_fragment(None);
    Some(url)
}

fn derive_openrouter_key_url(credits_url: &str) -> Option<String> {
    let mut parsed = reqwest::Url::parse(credits_url).ok()?;
    let path = parsed.path().trim_end_matches('/');
    let prefix = path.strip_suffix("/credits")?;
    let key_path = format!("{prefix}/key");
    parsed.set_path(&key_path);
    parsed.set_query(None);
    parsed.set_fragment(None);
    Some(parsed.into())
}

fn derive_same_origin_path(base_url: &str, path: &str) -> Option<String> {
    let mut parsed = reqwest::Url::parse(base_url.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    parsed.set_path(path);
    parsed.set_query(None);
    parsed.set_fragment(None);
    Some(parsed.into())
}
