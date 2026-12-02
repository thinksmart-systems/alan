//! Per-model `ProtocolDriver` resolution for multi-endpoint provider presets.
//!
//! Presets such as `commandcode`, `opencode_go`, `opencode_zen`, and `openai`
//! expose multiple protocol endpoints (for example `/chat/completions` and
//! `/messages`) behind a single account credential. This module derives an
//! ephemeral `ConnectionsFile` targeting a model's secondary driver while
//! keeping durable account metadata anchored to the account's primary driver.

use alan_agent_engine::LlmProvider;
use alan_llm::routing::{ProtocolDriver, ProviderPreset};

use super::catalog::PublishedCatalog;
use super::project;
use crate::{ConnectionProfile, ConnectionsFile, CredentialKind};

/// Filter discovered/cached catalog entries so accounts only advertise secondary
/// drivers they can actually dispatch (currently `SecretString` accounts whose
/// preset defines an endpoint and unambiguous base URL for that driver).
pub(super) fn filter_supported_models(
    connections: &ConnectionsFile,
    profile_id: &str,
    mut models: Vec<alan_llm::ProviderModel>,
) -> Vec<alan_llm::ProviderModel> {
    let Some(profile) = connections.profiles.get(profile_id) else {
        return models;
    };
    let primary_driver = project::driver_for_provider(profile.provider);
    let preset = project::account_preset(profile.provider, &profile.settings);
    let current_base = profile.settings.get("base_url").map(String::as_str);
    let is_secret = connections
        .resolve_profile(Some(profile_id))
        .is_ok_and(|resolved| resolved.credential_kind == CredentialKind::SecretString);
    models.retain(|model| match model.driver {
        None => true,
        Some(driver) if driver == primary_driver => true,
        Some(driver) => {
            is_secret
                && preset.is_some_and(|p| {
                    rewrite_base_url_for_driver(current_base, p, primary_driver, driver).is_some()
                })
        }
    });
    models
}

/// Resolve the override `ProtocolDriver` and target base URL for `model` on `profile`,
/// if it differs from the account's primary driver and can be routed without
/// redirecting a custom endpoint to an unrelated public host.
fn resolve_secondary_driver_endpoint(
    profile: &ConnectionProfile,
    model: &str,
    published: Option<&PublishedCatalog>,
) -> Option<(ProtocolDriver, String)> {
    let preset = project::account_preset(profile.provider, &profile.settings)?;
    let primary_driver = project::driver_for_provider(profile.provider);
    let candidate = published
        .and_then(|cat| cat.models.iter().find(|entry| entry.slug == model))
        .and_then(|entry| entry.driver)
        .or_else(|| inferred_secondary_driver(preset, model))?;
    if candidate == primary_driver {
        return None;
    }
    let target_base_url = rewrite_base_url_for_driver(
        profile.settings.get("base_url").map(String::as_str),
        preset,
        primary_driver,
        candidate,
    )?;
    Some((candidate, target_base_url))
}

fn inferred_secondary_driver(preset: ProviderPreset, model: &str) -> Option<ProtocolDriver> {
    match preset {
        ProviderPreset::CommandCode if model.trim().starts_with("claude-") => {
            Some(ProtocolDriver::AnthropicMessages)
        }
        _ => None,
    }
}

/// Produce an ephemeral `ConnectionsFile` pointing `profile_id` at `model` and
/// any secondary `ProtocolDriver` required by that model.
pub(super) fn connections_for_model_driver(
    connections: &ConnectionsFile,
    profile_id: &str,
    model: &str,
    published: Option<&PublishedCatalog>,
) -> ConnectionsFile {
    let mut updated = connections.clone();
    let Some(original) = connections.profiles.get(profile_id) else {
        return updated;
    };
    let explicit_model = !model.trim().is_empty();
    let effective_model = if explicit_model {
        model.to_string()
    } else {
        crate::connection_profile::normalize_profile_settings(original.provider, &original.settings)
            .get("model")
            .cloned()
            .unwrap_or_default()
    };
    if explicit_model && let Some(profile) = updated.profiles.get_mut(profile_id) {
        profile.settings.insert("model".into(), model.into());
    }
    let is_secret = connections
        .resolve_profile(Some(profile_id))
        .is_ok_and(|resolved| resolved.credential_kind == CredentialKind::SecretString);
    if !is_secret {
        return updated;
    }
    let Some((target_driver, target_base_url)) =
        resolve_secondary_driver_endpoint(original, &effective_model, published)
    else {
        return updated;
    };
    let target_provider = provider_for_driver(target_driver);

    if let Some(profile) = updated.profiles.get_mut(profile_id) {
        let credential_id = profile.credential_id.clone();
        profile.provider = target_provider;
        profile
            .settings
            .insert("driver".into(), target_driver.as_str().into());
        profile.settings.insert("base_url".into(), target_base_url);
        if let Some(cred_id) = credential_id
            && let Some(cred) = updated.credentials.get_mut(&cred_id)
        {
            cred.provider_family = target_provider;
        }
    }
    updated
}

fn provider_for_driver(driver: ProtocolDriver) -> LlmProvider {
    match driver {
        ProtocolDriver::OpenAiResponses => LlmProvider::OpenAiResponses,
        ProtocolDriver::OpenAiChat => LlmProvider::OpenAiChatCompletionsCompatible,
        ProtocolDriver::AnthropicMessages => LlmProvider::AnthropicMessages,
        ProtocolDriver::GeminiGenerateContent => LlmProvider::GoogleGeminiGenerateContent,
        ProtocolDriver::DecisionsNative => LlmProvider::TypesafeEvaluation,
    }
}

fn rewrite_base_url_for_driver(
    current_base: Option<&str>,
    preset: ProviderPreset,
    current_driver: ProtocolDriver,
    target_driver: ProtocolDriver,
) -> Option<String> {
    let target_canonical = preset.base_url(target_driver)?;
    let trimmed = current_base
        .map(str::trim)
        .map(|url| url.trim_end_matches('/'))
        .unwrap_or("");
    if trimmed.is_empty() {
        return Some(target_canonical.to_string());
    }
    let current_canonical = preset
        .base_url(current_driver)
        .map(|url| url.trim_end_matches('/'));
    if Some(trimmed) == current_canonical {
        return Some(target_canonical.to_string());
    }
    let current_path = preset.url_path(current_driver)?;
    let target_path = preset.url_path(target_driver)?;
    if current_path == target_path {
        // Both drivers share the same relative endpoint path on this preset; preserve the
        // configured gateway URL verbatim instead of redirecting to the public vendor host.
        return Some(trimmed.to_string());
    }
    trimmed
        .strip_suffix(current_path)
        .map(|prefix| format!("{prefix}{target_path}"))
}
