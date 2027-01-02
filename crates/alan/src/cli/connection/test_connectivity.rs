use super::{ConnectionStores, require_non_empty};
use alan_agent_engine::{Config, LlmProvider};
use alan_auth::opencode::{OpenCodeAuthConfig, OpenCodeAuthManager};
use alan_auth::{ChatgptAuthConfig, ChatgptAuthManager};
use anyhow::{Context, Result};
use std::net::IpAddr;
use std::path::Path;

const VERTEX_DEFAULT_CATALOG_HOST: &str = "https://us-central1-aiplatform.googleapis.com";

/// Verify connectivity and real credential validity for a configured connection profile.
pub(super) async fn verify_connection_connectivity(
    stores: &ConnectionStores,
    profile_id: &str,
    provider: LlmProvider,
    credential_id: Option<&str>,
    config: &Config,
) -> Result<()> {
    verify_connection_connectivity_with_managed_auth(
        &stores.managed_auth,
        profile_id,
        provider,
        credential_id,
        config,
    )
    .await
}

async fn verify_connection_connectivity_with_managed_auth(
    managed_auth: &Path,
    profile_id: &str,
    provider: LlmProvider,
    credential_id: Option<&str>,
    config: &Config,
) -> Result<()> {
    if provider == LlmProvider::TypesafeEvaluation {
        return Ok(());
    }
    let managed_opencode = provider == LlmProvider::OpenAiChatCompletionsCompatible
        && config.openai_chat_completions_compatible_managed_oauth;
    let mut client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(10));
    if managed_opencode {
        client = client.redirect(reqwest::redirect::Policy::none());
    }
    let client = client
        .build()
        .context("build HTTP client for connection test")?;

    fn require_base<'a>(profile_id: &str, raw: &'a str) -> Result<&'a str> {
        let trimmed = raw.trim();
        anyhow::ensure!(
            !trimmed.is_empty(),
            "profile `{profile_id}` is missing a base URL"
        );
        Ok(trimmed)
    }

    let request = match provider {
        LlmProvider::Chatgpt => {
            let auth = ChatgptAuthManager::with_credential_id(
                ChatgptAuthConfig::with_storage_path(managed_auth.to_path_buf()),
                credential_id.unwrap_or(alan_auth::DEFAULT_CHATGPT_CREDENTIAL_ID),
            )?
            .request_auth_for_account(config.chatgpt_account_id.as_deref())
            .await
            .map_err(|err| {
                anyhow::anyhow!("ChatGPT profile `{profile_id}` authentication failed: {err}")
            })?;
            let base = require_base(profile_id, &config.chatgpt_base_url)?;
            let url = reqwest::Url::parse(&format!("{}/models", base.trim_end_matches('/')))
                .with_context(|| format!("invalid ChatGPT base URL for `{profile_id}`"))?;
            client.get(url).bearer_auth(&auth.access_token)
        }
        LlmProvider::OpenAiChatCompletionsCompatible if managed_opencode => {
            let url = opencode_models_url(&config.openai_chat_completions_compatible_base_url)?;
            let credential_id = credential_id.context("OpenCode OAuth credential ID is missing")?;
            let manager = OpenCodeAuthManager::with_credential_id(
                OpenCodeAuthConfig::with_storage_path(managed_auth.to_path_buf()),
                credential_id,
            )?;
            let (token, org_id) = manager.auth_header_parts().await?;
            let request = client.get(url).bearer_auth(token);
            match org_id {
                Some(org_id) => request.header("x-opencode-org-id", org_id),
                None => request,
            }
        }
        LlmProvider::OpenAiResponses
        | LlmProvider::OpenAiChatCompletions
        | LlmProvider::OpenAiChatCompletionsCompatible
        | LlmProvider::OpenRouter => {
            let (raw_base, key) = match provider {
                LlmProvider::OpenAiResponses => (
                    &config.openai_responses_base_url,
                    require_non_empty(&config.openai_responses_api_key),
                ),
                LlmProvider::OpenAiChatCompletions => (
                    &config.openai_chat_completions_base_url,
                    require_non_empty(&config.openai_chat_completions_api_key),
                ),
                LlmProvider::OpenAiChatCompletionsCompatible => (
                    &config.openai_chat_completions_compatible_base_url,
                    require_non_empty(&config.openai_chat_completions_compatible_api_key),
                ),
                LlmProvider::OpenRouter => (
                    &config.openrouter_base_url,
                    require_non_empty(&config.openrouter_api_key),
                ),
                _ => unreachable!(),
            };
            let base = require_base(profile_id, raw_base)?;
            let url = format!("{}/models", base.trim_end_matches('/'));
            let mut req = client.get(&url);
            if let Some(key) = key {
                req = req.bearer_auth(key);
            } else {
                let allow_no_auth = matches!(
                    provider,
                    LlmProvider::OpenAiChatCompletionsCompatible | LlmProvider::OpenAiResponses
                ) && (config.llm_allow_no_auth
                    || alan_service_manager::provider_packages::is_loopback_base_url(base));
                if !allow_no_auth {
                    anyhow::bail!("profile `{profile_id}` has no API key configured");
                }
            }
            if provider == LlmProvider::OpenRouter {
                if let Some(referer) = require_non_empty(&config.openrouter_http_referer) {
                    req = req.header("HTTP-Referer", referer);
                }
                if let Some(title) = require_non_empty(&config.openrouter_x_title) {
                    req = req.header("X-Title", title);
                }
            }
            req
        }
        LlmProvider::AnthropicMessages => {
            let base = require_base(profile_id, &config.anthropic_messages_base_url)?;
            let trimmed = base.trim_end_matches('/');
            let url = if trimmed.ends_with("/v1") {
                format!("{trimmed}/models")
            } else {
                format!("{trimmed}/v1/models")
            };
            let key = require_non_empty(&config.anthropic_messages_api_key).ok_or_else(|| {
                anyhow::anyhow!("profile `{profile_id}` has no API key configured")
            })?;
            let mut req = client
                .get(&url)
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01");
            if let Some(ua) = require_non_empty(&config.anthropic_messages_user_agent) {
                req = req.header("User-Agent", ua);
            }
            req
        }
        LlmProvider::GoogleGeminiGenerateContent => {
            if let Some(key) = require_non_empty(&config.google_gemini_generate_content_api_key) {
                let url = if let Some(base) =
                    require_non_empty(&config.google_gemini_generate_content_base_url)
                {
                    format!("{}/models", base.trim_end_matches('/'))
                } else {
                    "https://aiplatform.googleapis.com/v1/publishers/google/models".to_string()
                };
                client.get(&url).header("x-goog-api-key", key)
            } else {
                let access_token = if let Some(credential_id) = credential_id {
                    alan_auth::google::GoogleAuthManager::with_credential_id(
                        alan_auth::google::GoogleAuthConfig::with_storage_path(
                            managed_auth.to_path_buf(),
                        ),
                        credential_id,
                    )?
                    .access_token()
                    .await?
                } else {
                    alan_auth::google::resolve_vertex_access_token(Some(managed_auth))
                        .await?
                        .access_token
                };
                if let Some(project_id) =
                    require_non_empty(&config.google_gemini_generate_content_project_id)
                {
                    let url = vertex_adc_catalog_url(
                        &config.google_gemini_generate_content_location,
                        require_non_empty(&config.google_gemini_generate_content_base_url)
                            .as_deref(),
                    )?;
                    client
                        .get(url)
                        .bearer_auth(&access_token)
                        .header("x-goog-user-project", project_id)
                } else {
                    client
                        .get(alan_auth::google::GOOGLE_PROJECTS_URL)
                        .bearer_auth(&access_token)
                }
            }
        }
        LlmProvider::TypesafeEvaluation => unreachable!(),
    };

    let mut request = request;
    for (name, value) in &config.llm_custom_headers {
        request = request.header(name, value);
    }

    let response = request.send().await.map_err(|err| {
        anyhow::anyhow!("connection test failed for profile `{profile_id}`: {err}")
    })?;
    let status = response.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        anyhow::bail!("authentication failed for profile `{profile_id}` (HTTP {status})");
    }
    if !status.is_success() {
        if is_custom_endpoint(provider, config)
            && matches!(
                status,
                reqwest::StatusCode::NOT_FOUND | reqwest::StatusCode::METHOD_NOT_ALLOWED
            )
        {
            return Ok(());
        }
        anyhow::bail!("connection test failed for profile `{profile_id}` (HTTP {status})");
    }
    Ok(())
}

/// Resolve the Vertex AI Model Garden publisher-models URL for OAuth/ADC probes.
///
/// Mirrors `crates/llm/src/google_gemini_generate_content/endpoint.rs`: Vertex
/// `publishers.models.list` requires a regional `v1beta1` host (`us-central1`
/// when the profile location is `global` or omitted) plus `x-goog-user-project`.
fn vertex_adc_catalog_url(location: &str, base_url: Option<&str>) -> Result<reqwest::Url> {
    let location = location.trim();
    let default_origin = if location.is_empty() || location.eq_ignore_ascii_case("global") {
        VERTEX_DEFAULT_CATALOG_HOST.to_string()
    } else {
        anyhow::ensure!(
            location
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-'),
            "invalid Vertex AI location `{location}`"
        );
        format!("https://{location}-aiplatform.googleapis.com")
    };
    let origin = base_url
        .map(|url| url.trim().trim_end_matches('/').to_string())
        .filter(|url| !url.is_empty())
        .unwrap_or(default_origin);
    reqwest::Url::parse(&format!("{origin}/v1beta1/publishers/google/models"))
        .with_context(|| format!("invalid Vertex AI catalog URL for origin `{origin}`"))
}

fn is_custom_endpoint(provider: LlmProvider, config: &Config) -> bool {
    match provider {
        LlmProvider::OpenAiChatCompletionsCompatible => {
            !config.openai_chat_completions_compatible_managed_oauth
                && !config
                    .openai_chat_completions_compatible_base_url
                    .trim()
                    .trim_end_matches('/')
                    .eq_ignore_ascii_case("https://api.openai.com/v1")
        }
        LlmProvider::OpenAiResponses => !config
            .openai_responses_base_url
            .trim()
            .trim_end_matches('/')
            .eq_ignore_ascii_case("https://api.openai.com/v1"),
        LlmProvider::AnthropicMessages => {
            let trimmed = config
                .anthropic_messages_base_url
                .trim()
                .trim_end_matches('/');
            !trimmed.eq_ignore_ascii_case("https://api.anthropic.com/v1")
                && !trimmed.eq_ignore_ascii_case("https://api.anthropic.com")
        }
        LlmProvider::GoogleGeminiGenerateContent => {
            require_non_empty(&config.google_gemini_generate_content_base_url).is_some()
        }
        _ => false,
    }
}

fn opencode_models_url(base: &str) -> Result<reqwest::Url> {
    let mut url = reqwest::Url::parse(base.trim())?;
    let host = url.host_str().unwrap_or_default();
    let loopback = host == "localhost"
        || host
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    let opencode = host == "opencode.ai" && url.scheme() == "https" && url.port().is_none();
    anyhow::ensure!(
        matches!(url.scheme(), "http" | "https")
            && (opencode || loopback)
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "Managed OpenCode OAuth requires the https://opencode.ai origin or loopback"
    );
    url.path_segments_mut()
        .map_err(|_| anyhow::anyhow!("Invalid OpenCode base URL"))?
        .pop_if_empty()
        .push("models");
    Ok(url)
}

#[cfg(test)]
#[path = "test_connectivity_tests.rs"]
mod tests;
