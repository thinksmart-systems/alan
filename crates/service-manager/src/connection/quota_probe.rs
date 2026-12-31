//! Provider quota probing, non-secret metadata enrichment, origin checks, and
//! non-destructive persisted snapshot merging.

use std::path::Path;

use alan_agent_engine::LlmProvider;
use alan_llm::quota::{
    AccountQuotaMeta, AccountQuotaSnapshot, BalanceInfo, QuotaAvailability, QuotaProbe,
    QuotaProbeCredential, QuotaSource, probe_anthropic_admin_costs, probe_custom_endpoint_quota,
    probe_openai_admin_costs,
};
use alan_llm::routing::{PresetQuotaStrategy, ProviderPreset, console_url_for};
use anyhow::{Context, Result};

use super::billing::{BillingAdminTarget, billing_admin_target};
use crate::{ConnectionsFile, CredentialKind, ResolvedConnectionProfile};

const PASSIVE_WINDOW_FRESH_SECS: i64 = 300;

pub(super) fn is_snapshot_fresh(
    snapshot: Option<&AccountQuotaSnapshot>,
    profile: &crate::ConnectionProfile,
    stale_secs: u64,
    now_unix: i64,
) -> bool {
    let Some(snapshot) = snapshot else {
        return false;
    };
    // Local-usage-only placeholder snapshots have `source == None` and no upstream data:
    // never treat them as a fresh active/metadata snapshot.
    if snapshot.source.is_none() && !snapshot.has_reported_data() {
        return false;
    }
    // For active-billing accounts, freshness is governed by the last active
    // probe capture rather than subsequent passive-header observations.
    let reference_ts = if is_active_billing_profile(profile) {
        match snapshot.source {
            Some(QuotaSource::PassiveHeaders) => return false,
            Some(QuotaSource::ActiveApi) => {
                let Some(active_ts) = snapshot.effective_active_captured_at_unix() else {
                    return false;
                };
                active_ts
            }
            _ => snapshot.captured_at_unix,
        }
    } else {
        snapshot.captured_at_unix
    };
    let age = now_unix.saturating_sub(reference_ts);
    age >= 0 && age < i64::try_from(stale_secs).unwrap_or(i64::MAX)
}

fn is_placeholder_detail_code(code: &str) -> bool {
    matches!(code, "passive_headers_only" | "no_provider_api")
}

pub(super) fn merge_with_persisted_snapshot(
    existing: Option<AccountQuotaSnapshot>,
    mut fresh: AccountQuotaSnapshot,
    now_unix: i64,
) -> AccountQuotaSnapshot {
    if fresh.source == Some(QuotaSource::ActiveApi) && fresh.active_captured_at_unix.is_none() {
        fresh.active_captured_at_unix = Some(fresh.captured_at_unix);
    }
    let Some(mut existing) = existing else {
        return fresh;
    };
    let captured_at = existing.captured_at_unix;
    let fresh_is_unsupported = fresh.source == Some(QuotaSource::Unsupported);
    let fresh_detail_is_placeholder = fresh
        .meta
        .as_ref()
        .and_then(|meta| meta.detail_code.as_deref())
        .is_none_or(is_placeholder_detail_code);
    let preserved_passive_balance = (fresh_is_unsupported
        && matches!(fresh.balance, BalanceInfo::Unknown)
        && existing.source == Some(QuotaSource::PassiveHeaders)
        && existing.balance.is_reported())
    .then(|| existing.balance.clone());
    let preserved_passive_detail = (fresh_is_unsupported && fresh_detail_is_placeholder)
        .then(|| {
            existing
                .meta
                .as_ref()
                .and_then(|meta| meta.detail_code.as_ref())
                .filter(|code| !is_placeholder_detail_code(code))
                .cloned()
        })
        .flatten();
    let preserved_passive_unavailable = (fresh_is_unsupported
        && fresh
            .meta
            .as_ref()
            .and_then(|meta| meta.is_available)
            .is_none())
    .then(|| {
        existing
            .meta
            .as_ref()
            .and_then(|meta| meta.is_available)
            .filter(|available| !*available)
    })
    .flatten();
    let preserved_refusal_at = (fresh_is_unsupported
        && (preserved_passive_detail.is_some() || preserved_passive_unavailable.is_some()))
    .then_some(existing.refusal_captured_at_unix)
    .flatten();

    existing.windows.retain(|window| {
        if window.source != Some(QuotaSource::PassiveHeaders) {
            return true;
        }
        match window.resets_at_unix {
            Some(resets_at) => resets_at > now_unix,
            None => now_unix.saturating_sub(captured_at) <= PASSIVE_WINDOW_FRESH_SECS,
        }
    });
    existing.merge_active(fresh);
    if let Some(balance) = preserved_passive_balance {
        existing.balance = balance;
        existing.source = Some(QuotaSource::PassiveHeaders);
        existing.availability = QuotaAvailability::Reported;
    }
    if preserved_passive_detail.is_some() || preserved_passive_unavailable.is_some() {
        let meta = existing.meta.get_or_insert_with(AccountQuotaMeta::default);
        if let Some(code) = preserved_passive_detail {
            meta.detail_code = Some(code);
        }
        if let Some(false) = preserved_passive_unavailable {
            meta.is_available = Some(false);
        }
        if let Some(ts) = preserved_refusal_at {
            existing.refusal_captured_at_unix = Some(ts);
        }
    }
    if existing.source == Some(QuotaSource::PassiveHeaders)
        && let Some(meta) = existing.meta.as_mut()
        && meta
            .detail_code
            .as_deref()
            .is_some_and(is_placeholder_detail_code)
    {
        meta.detail_code = None;
    }
    if existing
        .meta
        .as_ref()
        .is_some_and(AccountQuotaMeta::is_empty)
    {
        existing.meta = None;
    }
    existing
}

pub(super) async fn resolve_account_quota_credential(
    resolved: &ResolvedConnectionProfile,
    preset: Option<ProviderPreset>,
    managed_auth: Option<&Path>,
    resolve_secret: impl FnOnce(&str) -> Result<Option<String>>,
) -> Result<Option<QuotaProbeCredential>> {
    let Some(id) = resolved.credential_id.as_deref() else {
        return Ok(None);
    };
    match resolved.credential_kind {
        CredentialKind::SecretString => Ok(resolve_secret(id)?
            .filter(|secret| !secret.trim().is_empty())
            .map(QuotaProbeCredential::bearer)),
        CredentialKind::ManagedOauth
            if matches!(
                preset,
                Some(ProviderPreset::OpenCodeGo | ProviderPreset::OpenCodeZen)
            ) && let Some(path) = managed_auth =>
        {
            match alan_llm::resolve_opencode_oauth_auth_parts(Some(path.to_path_buf()), id).await {
                Ok(Some((token, org_id))) if !token.trim().is_empty() => {
                    let mut cred = QuotaProbeCredential::bearer(token);
                    if let Some(org_id) = org_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                    {
                        cred = cred.with_header("x-opencode-org-id", org_id);
                    }
                    Ok(Some(cred))
                }
                Ok(_) => Ok(None),
                Err(error) => {
                    tracing::debug!(
                        preset = preset.map_or("custom", ProviderPreset::as_str),
                        %error,
                        "OpenCode quota credential unavailable"
                    );
                    Ok(None)
                }
            }
        }
        _ => Ok(None),
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "internal quota probe wiring passes explicit dependencies for testability"
)]
pub(super) async fn probe_account_quota_with_client<P: QuotaProbe>(
    connections: &ConnectionsFile,
    account: &str,
    automatic: bool,
    managed_auth: Option<&Path>,
    resolve_credential: impl AsyncFnOnce(Option<ProviderPreset>) -> Result<Option<QuotaProbeCredential>>,
    resolve_billing_secret: impl Fn(&str) -> Result<Option<String>>,
    make_probe: impl FnOnce(ProviderPreset) -> P,
) -> Result<Option<AccountQuotaSnapshot>> {
    let profile = connections
        .profiles
        .get(account)
        .context("unknown quota account")?;
    let settings = &profile.settings;
    let driver = super::project::driver_for_provider(profile.provider);
    let preset = super::project::account_preset(profile.provider, settings);
    let endpoint = effective_endpoint(profile, preset, driver);
    let chatgpt_plan = (preset == Some(ProviderPreset::Chatgpt))
        .then(|| read_chatgpt_plan_type(managed_auth, profile.credential_id.as_deref()))
        .flatten();

    // 1. First-party active / best-effort presets with a canonical usage URL.
    if let Some(preset) = preset
        && let Some(usage) = preset.quota_strategy().usage_url()
    {
        let strategy = preset.quota_strategy();
        if let Some(endpoint) = endpoint
            && same_quota_origin(endpoint, usage)
        {
            if preset == ProviderPreset::OpenCodeZen
                && profile.credential_id.is_none()
                && settings
                    .get("auth_mode")
                    .is_some_and(|mode| mode.eq_ignore_ascii_case("none"))
            {
                let mut free = AccountQuotaSnapshot::unknown(preset);
                free.balance = BalanceInfo::None;
                free.source = Some(QuotaSource::Unsupported);
                free.meta = Some(AccountQuotaMeta {
                    plan: Some("free".to_string()),
                    is_available: Some(true),
                    console_url: console_url_for(Some(preset), driver, Some(endpoint))
                        .map(str::to_string),
                    detail_code: Some("public_free_tier".to_string()),
                });
                return Ok(Some(free));
            }
            match resolve_credential(Some(preset)).await {
                Ok(Some(credential)) if !credential.bearer.trim().is_empty() => {
                    let mut snapshot = make_probe(preset)
                        .probe_with_credential(Some(&credential))
                        .await;
                    attach_default_console_url(
                        &mut snapshot,
                        console_url_for(Some(preset), driver, Some(endpoint)),
                    );
                    return Ok(Some(snapshot));
                }
                Err(_) => {
                    tracing::debug!(
                        account,
                        preset = preset.as_str(),
                        "Quota credential resolution failed"
                    );
                }
                Ok(_) => {}
            }
        }
        return Ok((!automatic).then(|| {
            let mut degraded = match strategy {
                PresetQuotaStrategy::Active { .. } => AccountQuotaSnapshot::unavailable(preset),
                _ => AccountQuotaSnapshot::unknown(preset),
            };
            let is_same = endpoint.is_some_and(|ep| same_quota_origin(ep, usage));
            if is_same {
                attach_default_console_url(
                    &mut degraded,
                    console_url_for(Some(preset), driver, endpoint),
                );
            }
            degraded
        }));
    }

    // 2. Well-known custom endpoints (Moonshot/Kimi, SiliconFlow) under strict origin check.
    if let Some(ep) = endpoint
        && is_well_known_custom_quota_endpoint(ep)
        && matches!(
            profile.provider,
            LlmProvider::OpenAiResponses
                | LlmProvider::OpenAiChatCompletions
                | LlmProvider::OpenAiChatCompletionsCompatible
        )
        && preset.is_none_or(|p| p == ProviderPreset::OpenAi)
    {
        match resolve_credential(preset).await {
            Ok(Some(credential)) if !credential.bearer.trim().is_empty() => {
                if let Some(mut snapshot) = probe_custom_endpoint_quota(ep, Some(&credential)).await
                {
                    attach_default_console_url(
                        &mut snapshot,
                        console_url_for(None, driver, Some(ep)),
                    );
                    if snapshot.has_reported_data() || !automatic {
                        return Ok(Some(snapshot));
                    }
                    return Ok(None);
                }
            }
            Err(_) => {
                tracing::debug!(
                    account,
                    "Custom-endpoint quota credential resolution failed"
                );
            }
            Ok(_) => {}
        }
    }

    // 3. Optional read-only OpenAI / Anthropic Admin billing key (strict official origin).
    if let (Some(billing_id), Some(target)) = (
        profile.billing_credential_id(),
        billing_admin_target(profile),
    ) {
        match resolve_billing_secret(billing_id) {
            Ok(Some(admin_key)) if !admin_key.trim().is_empty() => {
                let spend = match &target {
                    BillingAdminTarget::OpenAi { base_url } => {
                        probe_openai_admin_costs(base_url, &admin_key).await
                    }
                    BillingAdminTarget::Anthropic { base_url } => {
                        probe_anthropic_admin_costs(base_url, &admin_key).await
                    }
                };
                if let Some(spend) = spend {
                    let snap_preset = preset.unwrap_or(ProviderPreset::OpenAi);
                    let mut snapshot = AccountQuotaSnapshot::unknown(snap_preset);
                    snapshot.source = Some(QuotaSource::ActiveApi);
                    snapshot.availability = QuotaAvailability::Reported;
                    snapshot.reported_spend = Some(spend);
                    snapshot.meta = Some(AccountQuotaMeta {
                        plan: chatgpt_plan,
                        is_available: None,
                        console_url: console_url_for(preset, driver, endpoint).map(str::to_string),
                        detail_code: None,
                    });
                    return Ok(Some(snapshot));
                }
            }
            Err(_) => {
                tracing::debug!(account, "Admin billing credential resolution failed");
            }
            Ok(_) => {}
        }
    }

    // 4. Passive or unsupported accounts: skip silent automatic writes, enrich manual/SWR snapshots.
    if automatic {
        return Ok(None);
    }

    let snap_preset = preset.unwrap_or(ProviderPreset::OpenAi);
    let mut snapshot = AccountQuotaSnapshot::unknown(snap_preset);
    snapshot.source = Some(QuotaSource::Unsupported);
    let is_custom_openai_host = preset == Some(ProviderPreset::OpenAi)
        && endpoint.is_some_and(|ep| !same_quota_origin(ep, "https://api.openai.com"));
    let supports_passive = (matches!(
        preset,
        Some(
            ProviderPreset::OpenAi
                | ProviderPreset::Chatgpt
                | ProviderPreset::VertexGemini
                | ProviderPreset::Typesafe
        )
    ) || profile.provider == LlmProvider::AnthropicMessages)
        && !is_custom_openai_host;
    let detail_code = if supports_passive {
        "passive_headers_only"
    } else {
        "no_provider_api"
    };
    let effective_console_url = if is_custom_openai_host {
        console_url_for(None, driver, endpoint).map(str::to_string)
    } else {
        console_url_for(preset, driver, endpoint).map(str::to_string)
    };
    let meta = AccountQuotaMeta {
        plan: chatgpt_plan,
        is_available: None,
        console_url: effective_console_url,
        detail_code: Some(detail_code.to_string()),
    };
    if !meta.is_empty() {
        snapshot.meta = Some(meta);
    }
    Ok(Some(snapshot))
}

fn attach_default_console_url(snapshot: &mut AccountQuotaSnapshot, console_url: Option<&str>) {
    let Some(url) = console_url else {
        return;
    };
    let meta = snapshot.meta.get_or_insert_with(AccountQuotaMeta::default);
    if meta.console_url.is_none() {
        meta.console_url = Some(url.to_string());
    }
}

fn effective_endpoint(
    profile: &crate::ConnectionProfile,
    preset: Option<ProviderPreset>,
    driver: alan_llm::routing::ProtocolDriver,
) -> Option<&str> {
    profile
        .settings
        .get("base_url")
        .map(String::as_str)
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            if let Some(preset) = preset {
                let endpoint = preset.base_url(driver)?;
                let default = ConnectionsFile::profile_descriptor(profile.provider)
                    .default_settings
                    .iter()
                    .find_map(|&(key, value)| (key == "base_url").then_some(value));
                // An implicit preset endpoint must agree with the adapter's configured default.
                (!profile.source.starts_with("pkg:")
                    && default.is_none_or(|default| same_quota_origin(default, endpoint)))
                .then_some(endpoint)
            } else if profile.provider == LlmProvider::AnthropicMessages {
                (!profile.source.starts_with("pkg:")).then_some("https://api.anthropic.com/v1")
            } else {
                None
            }
        })
}

/// Whether `profile` has an active billing/usage probe eligible for post-turn refresh.
pub(super) fn is_active_billing_profile(profile: &crate::ConnectionProfile) -> bool {
    let preset = super::project::account_preset(profile.provider, &profile.settings);
    if matches!(
        preset,
        Some(
            ProviderPreset::OpenRouter
                | ProviderPreset::DeepSeek
                | ProviderPreset::OpenCodeGo
                | ProviderPreset::CommandCode
        )
    ) {
        return true;
    }
    if profile.billing_credential_id().is_some() && billing_admin_target(profile).is_some() {
        return true;
    }
    let driver = super::project::driver_for_provider(profile.provider);
    effective_endpoint(profile, preset, driver).is_some_and(is_well_known_custom_quota_endpoint)
}

pub(super) fn is_well_known_custom_quota_endpoint(base_url: &str) -> bool {
    const WELL_KNOWN_ORIGINS: [&str; 4] = [
        "https://api.moonshot.cn",
        "https://api.moonshot.ai",
        "https://api.siliconflow.cn",
        "https://api.siliconflow.com",
    ];
    WELL_KNOWN_ORIGINS
        .iter()
        .any(|origin| same_quota_origin(base_url, origin))
}

pub(crate) fn same_quota_origin(endpoint: &str, usage: &str) -> bool {
    alan_llmfs::validate_base_url(endpoint).is_ok()
        && matches!(
            (reqwest::Url::parse(endpoint), reqwest::Url::parse(usage)),
            (Ok(endpoint), Ok(usage)) if endpoint.origin() == usage.origin()
        )
}

/// Read strictly non-secret ChatGPT `plan_type` metadata from Host managed `auth.json`.
///
/// Never reads or exposes OAuth tokens, JWTs, emails, or user identifiers.
pub(crate) fn read_chatgpt_plan_type(
    managed_auth: Option<&Path>,
    credential_id: Option<&str>,
) -> Option<String> {
    let path = managed_auth?;
    let raw = std::fs::read_to_string(path).ok()?;
    let doc: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let cred_id = credential_id
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .unwrap_or("chatgpt");
    let plan = doc
        .get("chatgpt_accounts")
        .and_then(|accounts| accounts.get(cred_id))
        .and_then(|entry| entry.get("plan_type"))
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            (cred_id == "chatgpt")
                .then(|| {
                    doc.get("chatgpt")
                        .and_then(|entry| entry.get("plan_type"))
                        .and_then(serde_json::Value::as_str)
                })
                .flatten()
        })?;
    sanitize_non_secret_plan(plan)
}

pub(super) fn sanitize_non_secret_plan(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 48
        || trimmed.contains('.')
        || !trimmed
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | ' '))
    {
        return None;
    }
    Some(trimmed.to_string())
}
