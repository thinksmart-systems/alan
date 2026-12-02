//! `QuotaProbe` and its HTTP implementation.
//!
//! Probes are advisory: a failed or unrecognized upstream response never
//! returns an error and never blocks routing. Active presets degrade to
//! `Unavailable`, best-effort/passive presets degrade to `Unknown`, and no
//! secret is ever logged or projected.

use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;

use super::model::{AccountQuotaSnapshot, BalanceInfo};
use super::parse::{
    parse_commandcode_usage, parse_deepseek_balance, parse_opencode_go_usage,
    parse_openrouter_credits,
};
use crate::routing::{PresetQuotaStrategy, ProviderPreset};

const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const COMMANDCODE_CREDITS_PATH: &str = "/alpha/billing/credits";

/// Account-scoped quota probe.
#[async_trait]
pub trait QuotaProbe: Send + Sync {
    /// Preset this probe reports for.
    fn preset(&self) -> ProviderPreset;

    /// Probe upstream quota/balance. Never errors; absence stays `Unknown`.
    async fn probe(&self, credential: Option<&str>) -> AccountQuotaSnapshot;
}

/// HTTP-backed [`QuotaProbe`] for active and best-effort presets.
pub struct HttpQuotaProbe {
    preset: ProviderPreset,
    client: reqwest::Client,
    usage_url: Option<String>,
}

impl HttpQuotaProbe {
    /// Build a probe for a preset using its canonical usage URL.
    pub fn for_preset(preset: ProviderPreset) -> Self {
        Self {
            preset,
            client: reqwest::Client::new(),
            usage_url: preset.quota_strategy().usage_url().map(ToString::to_string),
        }
    }

    /// Build a probe with an explicit HTTP client and canonical URL.
    pub fn with_client(preset: ProviderPreset, client: reqwest::Client) -> Self {
        Self {
            client,
            ..Self::for_preset(preset)
        }
    }

    /// Build a probe against an explicit URL (tests, local mocks).
    pub fn with_usage_url(preset: ProviderPreset, usage_url: impl Into<String>) -> Self {
        Self {
            preset,
            client: reqwest::Client::new(),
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

    fn snapshot_from_value(&self, value: &Value) -> AccountQuotaSnapshot {
        match self.preset {
            ProviderPreset::OpenCodeGo => match parse_opencode_go_usage(value) {
                Some(windows) => {
                    AccountQuotaSnapshot::reported(self.preset, windows, BalanceInfo::Unknown)
                }
                None => AccountQuotaSnapshot::unknown(self.preset),
            },
            ProviderPreset::OpenRouter => match parse_openrouter_credits(value) {
                Some(balance) => AccountQuotaSnapshot::reported(self.preset, Vec::new(), balance),
                None => AccountQuotaSnapshot::unknown(self.preset),
            },
            ProviderPreset::DeepSeek => match parse_deepseek_balance(value) {
                Some(balance) => AccountQuotaSnapshot::reported(self.preset, Vec::new(), balance),
                None => AccountQuotaSnapshot::unknown(self.preset),
            },
            ProviderPreset::CommandCode => {
                let usage = parse_commandcode_usage(value);
                AccountQuotaSnapshot::reported(self.preset, usage.windows, usage.balance)
            }
            ProviderPreset::OpenAi
            | ProviderPreset::Chatgpt
            | ProviderPreset::VertexGemini
            | ProviderPreset::Typesafe
            | ProviderPreset::OpenCodeZen => AccountQuotaSnapshot::unknown(self.preset),
        }
    }

    async fn commandcode_org_id(&self, usage_url: &str, key: &str) -> Option<String> {
        let mut identity_url = reqwest::Url::parse(usage_url).ok()?;
        if !identity_url.path().ends_with(COMMANDCODE_CREDITS_PATH) {
            return None;
        }
        identity_url.set_path("/alpha/whoami");
        identity_url.set_query(None);
        identity_url.set_fragment(None);
        let identity = self
            .client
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
        let Some(url) = self.usage_url.as_deref() else {
            return AccountQuotaSnapshot::unknown(self.preset);
        };
        let mut request = self.client.get(url).timeout(PROBE_TIMEOUT);
        if let Some(credential) = credential.map(str::trim).filter(|value| !value.is_empty()) {
            request = request.bearer_auth(credential);
            if self.preset == ProviderPreset::CommandCode
                && let Some(org_id) = self.commandcode_org_id(url, credential).await
            {
                request = request.query(&[("orgId", org_id)]);
            }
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
        match response.json::<Value>().await {
            Ok(value) => self.snapshot_from_value(&value),
            Err(error) => {
                tracing::debug!(
                    preset = self.preset.as_str(),
                    error = %error,
                    "quota probe body was not JSON; degrading"
                );
                self.degraded()
            }
        }
    }
}
