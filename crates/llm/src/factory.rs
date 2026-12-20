use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;

use anyhow::Result;

#[cfg(feature = "provider-openai")]
use alan_auth::opencode::{OpenCodeAuthConfig, OpenCodeAuthManager};

#[cfg(feature = "provider-anthropic-adapter")]
use crate::AnthropicMessagesClient;
#[cfg(feature = "provider-vertex")]
use crate::GoogleGeminiGenerateContentClient;
#[cfg(feature = "provider-openai")]
use crate::OpenAiChatCompletionsClient;
#[cfg(feature = "provider-openrouter")]
use crate::OpenRouterClient;
use crate::routing::{ProtocolDriver, ProviderPreset};
use crate::{CalibrationKind, LlmProvider, openrouter};
#[cfg(feature = "provider-openai")]
use crate::{ChatgptResponsesClient, OpenAiResponsesClient};

/// Configuration for creating an LLM provider
#[derive(Debug, Clone)]
pub struct ProviderConfig {
    pub provider_type: ProviderType,
    preset_driver: Option<(ProviderPreset, ProtocolDriver)>,
    /// Explicit managed OAuth grant in the Host store. None selects legacy auth.
    pub credential_id: Option<String>,
    pub api_key: Option<String>,
    pub base_url: Option<String>,
    pub model: String,
    pub expected_account_id: Option<String>, // For ChatGPT managed auth
    /// Host-supplied managed-auth backing path, required for ChatGPT.
    pub chatgpt_auth_storage_path: Option<PathBuf>,
    pub project_id: Option<String>, // For Google Gemini GenerateContent
    pub location: Option<String>,   // For Google Gemini GenerateContent
    pub custom_headers: Option<HashMap<String, String>>, // Custom HTTP headers
    /// Optional request header name carrying the per-conversation session ID.
    pub session_id_header: Option<String>,
    pub client_name: Option<String>, // Client name for usage tracking
    pub user_agent: Option<String>,  // User-Agent header
    pub http_referer: Option<String>, // OpenRouter HTTP-Referer metadata
    pub x_title: Option<String>,     // OpenRouter X-Title metadata
    pub app_categories: Option<Vec<String>>, // OpenRouter app category metadata
    /// Opt-in generation-based uncalibrated decision fallback for generation-only
    /// providers. Defaults to `false`.
    pub decision_fallback: bool,
    /// Permit unauthenticated requests (no API key) for local/custom OpenAI-compatible endpoints.
    pub allow_no_auth: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderType {
    GoogleGeminiGenerateContent,
    ChatgptResponses,
    OpenAiResponses,
    OpenAiChatCompletions,
    OpenAiChatCompletionsCompatible,
    OpenRouter,
    AnthropicMessages,
    TypesafeEvaluation,
}

impl ProviderConfig {
    /// Create a new provider config for the Google Gemini GenerateContent API (ADC).
    pub fn google_gemini_generate_content(
        project_id: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            provider_type: ProviderType::GoogleGeminiGenerateContent,
            api_key: None,
            base_url: None,
            model: model.into(),
            expected_account_id: None,
            preset_driver: None,
            credential_id: None,
            chatgpt_auth_storage_path: None,
            project_id: Some(project_id.into()),
            location: Some("global".to_string()),
            custom_headers: None,
            session_id_header: None,
            client_name: None,
            user_agent: None,
            http_referer: None,
            x_title: None,
            app_categories: None,
            decision_fallback: false,
            allow_no_auth: false,
        }
    }

    /// Create a provider config for Google Cloud Vertex AI Express Mode (`x-goog-api-key`).
    pub fn google_gemini_express(api_key: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            provider_type: ProviderType::GoogleGeminiGenerateContent,
            api_key: Some(api_key.into()),
            base_url: None,
            model: model.into(),
            expected_account_id: None,
            preset_driver: None,
            credential_id: None,
            chatgpt_auth_storage_path: None,
            project_id: None,
            location: Some("global".to_string()),
            custom_headers: None,
            session_id_header: None,
            client_name: None,
            user_agent: None,
            http_referer: None,
            x_title: None,
            app_categories: None,
            decision_fallback: false,
            allow_no_auth: false,
        }
    }

    /// Create a finite-choice-only TypeSafe callable with Host-resolved credentials.
    pub fn typesafe_evaluation(api_key: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            provider_type: ProviderType::TypesafeEvaluation,
            api_key: Some(api_key.into()),
            base_url: None,
            model: model.into(),
            expected_account_id: None,
            preset_driver: None,
            credential_id: None,
            chatgpt_auth_storage_path: None,
            project_id: None,
            location: None,
            custom_headers: None,
            session_id_header: None,
            client_name: None,
            user_agent: None,
            http_referer: None,
            x_title: None,
            app_categories: None,
            decision_fallback: false,
            allow_no_auth: false,
        }
    }

    /// Create a new provider config for the OpenAI Responses API.
    pub fn openai_responses(api_key: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            provider_type: ProviderType::OpenAiResponses,
            api_key: Some(api_key.into()),
            base_url: Some("https://api.openai.com/v1".to_string()),
            model: model.into(),
            expected_account_id: None,
            preset_driver: None,
            credential_id: None,
            chatgpt_auth_storage_path: None,
            project_id: None,
            location: None,
            custom_headers: None,
            session_id_header: None,
            client_name: None,
            user_agent: None,
            http_referer: None,
            x_title: None,
            app_categories: None,
            decision_fallback: false,
            allow_no_auth: false,
        }
    }

    /// Create a new provider config for the Sign in with ChatGPT Responses surface.
    pub fn chatgpt(model: impl Into<String>) -> Self {
        Self {
            provider_type: ProviderType::ChatgptResponses,
            api_key: None,
            base_url: Some("https://api.openai.com/v1".to_string()),
            model: model.into(),
            expected_account_id: None,
            preset_driver: None,
            credential_id: None,
            chatgpt_auth_storage_path: None,
            project_id: None,
            location: None,
            custom_headers: None,
            session_id_header: None,
            client_name: None,
            user_agent: None,
            http_referer: None,
            x_title: None,
            app_categories: None,
            decision_fallback: false,
            allow_no_auth: false,
        }
    }

    /// Create a new provider config for the OpenAI Chat Completions API.
    pub fn openai_chat_completions(api_key: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            provider_type: ProviderType::OpenAiChatCompletions,
            api_key: Some(api_key.into()),
            base_url: Some("https://api.openai.com/v1".to_string()),
            model: model.into(),
            expected_account_id: None,
            preset_driver: None,
            credential_id: None,
            chatgpt_auth_storage_path: None,
            project_id: None,
            location: None,
            custom_headers: None,
            session_id_header: None,
            client_name: None,
            user_agent: None,
            http_referer: None,
            x_title: None,
            app_categories: None,
            decision_fallback: false,
            allow_no_auth: false,
        }
    }

    /// Create a new provider config for an OpenAI Chat Completions API-compatible endpoint.
    pub fn openai_chat_completions_compatible(
        api_key: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            provider_type: ProviderType::OpenAiChatCompletionsCompatible,
            api_key: Some(api_key.into()),
            base_url: Some("https://api.openai.com/v1".to_string()),
            model: model.into(),
            expected_account_id: None,
            preset_driver: None,
            credential_id: None,
            chatgpt_auth_storage_path: None,
            project_id: None,
            location: None,
            custom_headers: None,
            session_id_header: None,
            client_name: None,
            user_agent: None,
            http_referer: None,
            x_title: None,
            app_categories: None,
            decision_fallback: false,
            allow_no_auth: false,
        }
    }

    /// Create a compatible provider config for a managed OpenCode Console grant.
    pub fn openai_chat_completions_compatible_managed_oauth(model: impl Into<String>) -> Self {
        Self {
            api_key: None,
            base_url: ProviderPreset::OpenCodeZen
                .base_url(ProtocolDriver::OpenAiChat)
                .map(str::to_owned),
            ..Self::openai_chat_completions_compatible("", model)
        }
    }

    /// Create a new provider config for the Anthropic Messages API.
    pub fn anthropic_messages(api_key: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            provider_type: ProviderType::AnthropicMessages,
            api_key: Some(api_key.into()),
            base_url: Some("https://api.anthropic.com".to_string()),
            model: model.into(),
            expected_account_id: None,
            preset_driver: None,
            credential_id: None,
            chatgpt_auth_storage_path: None,
            project_id: None,
            location: None,
            custom_headers: None,
            session_id_header: None,
            client_name: None,
            user_agent: None,
            http_referer: None,
            x_title: None,
            app_categories: None,
            decision_fallback: false,
            allow_no_auth: false,
        }
    }

    /// Create a new provider config for OpenRouter's SDK-backed chat adapter.
    pub fn openrouter(api_key: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            provider_type: ProviderType::OpenRouter,
            api_key: Some(api_key.into()),
            base_url: Some(openrouter::OPENROUTER_BASE_URL.to_string()),
            model: model.into(),
            expected_account_id: None,
            preset_driver: None,
            credential_id: None,
            chatgpt_auth_storage_path: None,
            project_id: None,
            location: None,
            custom_headers: None,
            session_id_header: None,
            client_name: None,
            user_agent: None,
            http_referer: None,
            x_title: None,
            app_categories: None,
            decision_fallback: false,
            allow_no_auth: false,
        }
    }

    /// Set custom base URL
    pub fn with_base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = Some(url.into());
        self
    }

    /// Set an optional API key (Vertex uses it for Express Mode).
    pub fn with_api_key(mut self, api_key: impl Into<String>) -> Self {
        let api_key = api_key.into();
        self.api_key = (!api_key.trim().is_empty()).then_some(api_key);
        self
    }

    /// Set expected ChatGPT account/workspace binding.
    pub fn with_chatgpt_account_id(mut self, account_id: impl Into<String>) -> Self {
        self.expected_account_id = Some(account_id.into());
        self
    }

    /// Set the managed ChatGPT auth storage path.
    pub fn with_chatgpt_auth_storage_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.chatgpt_auth_storage_path = Some(path.into());
        self
    }

    /// Set location (for Gemini)
    pub fn with_location(mut self, location: impl Into<String>) -> Self {
        self.location = Some(location.into());
        self
    }

    /// Set custom HTTP headers
    pub fn with_headers(mut self, headers: HashMap<String, String>) -> Self {
        self.custom_headers = Some(headers);
        self
    }

    /// Set the request header name used to send per-conversation session IDs.
    pub fn with_session_id_header(mut self, header_name: impl Into<String>) -> Self {
        let header_name = header_name.into();
        self.session_id_header = (!header_name.trim().is_empty()).then_some(header_name);
        self
    }

    /// Set client name for usage tracking
    pub fn with_client_name(mut self, name: impl Into<String>) -> Self {
        self.client_name = Some(name.into());
        self
    }

    /// Set User-Agent header
    pub fn with_user_agent(mut self, user_agent: impl Into<String>) -> Self {
        self.user_agent = Some(user_agent.into());
        self
    }

    /// Set OpenRouter HTTP-Referer client metadata.
    pub fn with_http_referer(mut self, http_referer: impl Into<String>) -> Self {
        self.http_referer = Some(http_referer.into());
        self
    }

    /// Set OpenRouter X-Title client metadata.
    pub fn with_x_title(mut self, x_title: impl Into<String>) -> Self {
        self.x_title = Some(x_title.into());
        self
    }

    /// Set OpenRouter app category metadata.
    pub fn with_app_categories<I, S>(mut self, app_categories: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.app_categories = Some(app_categories.into_iter().map(Into::into).collect());
        self
    }

    /// Enable or disable unauthenticated requests for local/custom OpenAI-compatible endpoints.
    pub fn with_no_auth(mut self, enabled: bool) -> Self {
        self.allow_no_auth = enabled;
        self
    }

    /// Enable or disable opt-in generation-based uncalibrated decision fallback.
    ///
    /// For generation-only adapters (`AnthropicMessages`, `ChatgptResponses`,
    /// `OpenAiChatCompletions`, `OpenAiChatCompletionsCompatible`), this opts into
    /// `CalibrationKind::Uncalibrated` structured-generation decisions.
    /// Dedicated native calibrated providers (`GoogleGeminiGenerateContent`,
    /// `OpenAiResponses`, `OpenRouter`, `TypesafeEvaluation`) always use their
    /// native calibrated Decisions endpoints.
    pub fn with_decision_fallback(mut self, enabled: bool) -> Self {
        self.decision_fallback = enabled;
        self
    }

    /// Effective decision calibration reported by a provider created from this config.
    pub fn decision_calibration(&self) -> Option<CalibrationKind> {
        if self.preset_driver
            == Some((
                ProviderPreset::OpenCodeGo,
                ProtocolDriver::GeminiGenerateContent,
            ))
        {
            return None;
        }
        match self.provider_type {
            ProviderType::GoogleGeminiGenerateContent
            | ProviderType::OpenAiResponses
            | ProviderType::OpenRouter
            | ProviderType::TypesafeEvaluation => Some(CalibrationKind::Calibrated),
            ProviderType::ChatgptResponses
            | ProviderType::OpenAiChatCompletions
            | ProviderType::OpenAiChatCompletionsCompatible
            | ProviderType::AnthropicMessages => self
                .decision_fallback
                .then_some(CalibrationKind::Uncalibrated),
        }
    }

    /// Whether a provider created from this config supports typed Decisions.
    pub fn supports_decisions(&self) -> bool {
        self.decision_calibration().is_some()
    }

    /// Construct a supported preset/driver pair. Omit the driver to use the preferred protocol.
    pub fn for_preset(
        preset: ProviderPreset,
        driver: impl Into<Option<ProtocolDriver>>,
        api_key: Option<String>,
        model: impl Into<String>,
    ) -> Result<Self> {
        let driver = driver.into().unwrap_or_else(|| preset.preferred_driver());
        let provider_type = preset_adapter(preset, driver)?;
        let base_url = match preset {
            // Vertex derives its endpoint from project/location; TypeSafe owns a
            // fixed endpoint and rejects overrides.
            ProviderPreset::VertexGemini | ProviderPreset::Typesafe => None,
            _ => preset.base_url(driver).map(ToString::to_string),
        };
        Ok(Self {
            provider_type,
            api_key,
            base_url,
            model: model.into(),
            expected_account_id: None,
            preset_driver: Some((preset, driver)),
            credential_id: None,
            chatgpt_auth_storage_path: None,
            project_id: None,
            location: None,
            custom_headers: None,
            session_id_header: preset.session_id_header().map(str::to_string),
            client_name: None,
            user_agent: None,
            http_referer: None,
            x_title: None,
            app_categories: None,
            decision_fallback: false,
            allow_no_auth: false,
        })
    }

    /// Pure protocol driver [`create_provider`] will use for this config.
    pub fn protocol_driver(&self) -> ProtocolDriver {
        if let Some((_, driver)) = self.preset_driver {
            return driver;
        }
        match self.provider_type {
            ProviderType::OpenAiChatCompletions => ProtocolDriver::OpenAiChat,
            ProviderType::OpenAiChatCompletionsCompatible => ProtocolDriver::OpenAiChat,
            ProviderType::AnthropicMessages => ProtocolDriver::AnthropicMessages,
            ProviderType::GoogleGeminiGenerateContent => ProtocolDriver::GeminiGenerateContent,
            ProviderType::ChatgptResponses | ProviderType::OpenAiResponses => {
                ProtocolDriver::OpenAiResponses
            }
            ProviderType::OpenRouter => ProtocolDriver::OpenAiChat,
            ProviderType::TypesafeEvaluation => ProtocolDriver::DecisionsNative,
        }
    }
}

fn preset_adapter(preset: ProviderPreset, driver: ProtocolDriver) -> Result<ProviderType> {
    anyhow::ensure!(
        preset.supports_driver(driver),
        "{preset} does not support {driver}"
    );
    Ok(match driver {
        ProtocolDriver::AnthropicMessages => ProviderType::AnthropicMessages,
        ProtocolDriver::GeminiGenerateContent => ProviderType::GoogleGeminiGenerateContent,
        ProtocolDriver::OpenAiChat if preset == ProviderPreset::OpenAi => {
            ProviderType::OpenAiChatCompletions
        }
        ProtocolDriver::DecisionsNative if preset == ProviderPreset::OpenCodeZen => {
            ProviderType::OpenAiResponses
        }
        _ => preset.factory_provider_type(),
    })
}

/// Create an LLM provider from configuration
pub fn create_provider(config: ProviderConfig) -> Result<Box<dyn LlmProvider>> {
    let pair = config.preset_driver;
    if let Some((preset, driver)) = pair {
        anyhow::ensure!(
            config.provider_type == preset_adapter(preset, driver)?,
            "adapter does not match {preset}/{driver}"
        );
    }
    let provider = create_adapter(config)?;
    if let Some((preset, ProtocolDriver::DecisionsNative)) = pair
        && provider.supports_generation()
    {
        return Ok(Box::new(DecisionsOnly {
            preset,
            adapter: provider,
        }));
    }
    Ok(provider)
}

// Native Decisions uses the vendor adapter's authentication and decoder while exposing
// only the operation selected by the account's protocol driver.
struct DecisionsOnly {
    preset: ProviderPreset,
    adapter: Box<dyn LlmProvider>,
}

#[async_trait::async_trait]
impl LlmProvider for DecisionsOnly {
    fn provider_name(&self) -> &'static str {
        self.preset.as_str()
    }
    fn supports_generation(&self) -> bool {
        false
    }
    fn supports_decisions(&self) -> bool {
        self.adapter.supports_decisions()
    }
    fn decision_calibration(&self) -> Option<CalibrationKind> {
        self.adapter.decision_calibration()
    }
    async fn decide(&mut self, request: crate::DecisionRequest) -> Result<crate::DecisionResponse> {
        let mut response = self.adapter.decide(request).await?;
        if self.preset == ProviderPreset::OpenCodeZen {
            response.provider = self.preset.as_str().to_owned();
        }
        Ok(response)
    }
}

fn create_adapter(config: ProviderConfig) -> Result<Box<dyn LlmProvider>> {
    #[cfg(any(feature = "provider-openai", feature = "provider-anthropic-adapter"))]
    let session_id_header = config.session_id_header.clone().or_else(|| {
        config
            .preset_driver
            .and_then(|(preset, _)| preset.session_id_header().map(str::to_string))
    });
    match config.provider_type {
        ProviderType::TypesafeEvaluation => {
            anyhow::ensure!(
                config.base_url.is_none()
                    && config.custom_headers.as_ref().is_none_or(|h| h.is_empty()),
                "TypeSafe does not accept endpoint or header overrides"
            );
            Ok(Box::new(crate::TypesafeEvaluationClient::new(
                config
                    .api_key
                    .ok_or_else(|| anyhow::anyhow!("TypeSafe credential unavailable"))?,
                config.model,
            )?))
        }
        ProviderType::GoogleGeminiGenerateContent => {
            #[cfg(feature = "provider-vertex")]
            {
                let trimmed_base_url = config
                    .base_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|url| !url.is_empty());
                let trimmed_api_key = config
                    .api_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|key| !key.is_empty());
                let is_opencode_gemini = config.preset_driver
                    == Some((
                        ProviderPreset::OpenCodeGo,
                        ProtocolDriver::GeminiGenerateContent,
                    ));
                if is_opencode_gemini
                    || (trimmed_base_url.is_some()
                        && trimmed_api_key.is_some()
                        && config.credential_id.is_none())
                {
                    let mut client = GoogleGeminiGenerateContentClient::compatible(
                        trimmed_api_key
                            .ok_or_else(|| anyhow::anyhow!("Gemini driver requires api_key"))?,
                        trimmed_base_url
                            .ok_or_else(|| anyhow::anyhow!("Gemini driver requires base_url"))?,
                        &config.model,
                    )?;
                    if let Some(headers) = config.custom_headers {
                        client = client.with_headers(headers);
                    }
                    return Ok(Box::new(client));
                }
                anyhow::ensure!(
                    config.credential_id.is_none() || config.api_key.is_none(),
                    "choose one Google OAuth credential or API key"
                );
                let location = config.location.unwrap_or_else(|| "global".to_string());
                let auth = match trimmed_api_key {
                    Some(api_key) => crate::google_gemini_generate_content::VertexAuth::ApiKey(
                        api_key.to_string(),
                    ),
                    None => {
                        if config
                            .project_id
                            .as_deref()
                            .map(str::trim)
                            .is_none_or(str::is_empty)
                        {
                            anyhow::bail!(
                                "Google Gemini GenerateContent provider requires project_id (or api_key for Vertex Express Mode)"
                            );
                        }
                        match config.credential_id {
                            Some(id) => {
                                crate::google_gemini_generate_content::VertexAuth::Managed(id)
                            }
                            None => crate::google_gemini_generate_content::VertexAuth::Adc,
                        }
                    }
                };
                let mut client =
                    GoogleGeminiGenerateContentClient::from_vertex_config_with_auth_storage(
                        crate::google_gemini_generate_content::VertexClientConfig {
                            project_id: config.project_id,
                            location,
                            model: config.model,
                            auth,
                            base_url: config.base_url,
                        },
                        config.chatgpt_auth_storage_path,
                    )?;
                if let Some(headers) = config.custom_headers {
                    client = client.with_headers(headers);
                }
                Ok(Box::new(client))
            }
            #[cfg(not(feature = "provider-vertex"))]
            {
                let _ = config;
                anyhow::bail!(
                    "Vertex Gemini provider requires enabling feature `provider-vertex` on `alan-llm`"
                )
            }
        }
        ProviderType::ChatgptResponses => {
            #[cfg(feature = "provider-openai")]
            {
                let base_url = config
                    .base_url
                    .unwrap_or_else(|| "https://api.openai.com/v1".to_string());
                let client = ChatgptResponsesClient::with_credential_id(
                    &base_url,
                    &config.model,
                    config.custom_headers.unwrap_or_default(),
                    config.expected_account_id,
                    config.chatgpt_auth_storage_path,
                    config.credential_id,
                )?
                .with_decision_fallback(config.decision_fallback);
                Ok(Box::new(client))
            }
            #[cfg(not(feature = "provider-openai"))]
            {
                let _ = config;
                anyhow::bail!(
                    "ChatGPT Responses provider requires enabling feature `provider-openai` on `alan-llm`"
                )
            }
        }
        ProviderType::OpenAiResponses => {
            #[cfg(feature = "provider-openai")]
            {
                let base_url = config
                    .base_url
                    .unwrap_or_else(|| "https://api.openai.com/v1".to_string());
                let api_key = match config
                    .api_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|key| !key.is_empty())
                {
                    Some(key) => key.to_string(),
                    None if config.allow_no_auth || is_loopback_url(&base_url) => String::new(),
                    None => anyhow::bail!("OpenAI Responses provider requires api_key"),
                };
                let mut client =
                    OpenAiResponsesClient::with_params(&api_key, &base_url, &config.model);
                if let Some(headers) = config.custom_headers {
                    client = client.with_headers(headers);
                }
                Ok(Box::new(client))
            }
            #[cfg(not(feature = "provider-openai"))]
            {
                let _ = config;
                anyhow::bail!(
                    "OpenAI Responses provider requires enabling feature `provider-openai` on `alan-llm`"
                )
            }
        }
        ProviderType::OpenAiChatCompletions => {
            #[cfg(feature = "provider-openai")]
            {
                let api_key = config.api_key.ok_or_else(|| {
                    anyhow::anyhow!("OpenAI Chat Completions provider requires api_key")
                })?;
                let base_url = config
                    .base_url
                    .unwrap_or_else(|| "https://api.openai.com/v1".to_string());
                let mut client = OpenAiChatCompletionsClient::official_with_params(
                    &api_key,
                    &base_url,
                    &config.model,
                );
                if let Some(headers) = config.custom_headers {
                    client = client.with_headers(headers);
                }
                Ok(Box::new(
                    client.with_decision_fallback(config.decision_fallback),
                ))
            }
            #[cfg(not(feature = "provider-openai"))]
            {
                let _ = config;
                anyhow::bail!(
                    "OpenAI Chat Completions provider requires enabling feature `provider-openai` on `alan-llm`"
                )
            }
        }
        ProviderType::OpenAiChatCompletionsCompatible => {
            #[cfg(feature = "provider-openai")]
            {
                let effective_base_url = config
                    .base_url
                    .as_deref()
                    .unwrap_or("https://api.openai.com/v1");
                let mut client = match (config.api_key, config.credential_id) {
                    (Some(key), _) => OpenAiChatCompletionsClient::compatible_with_params(
                        &key,
                        effective_base_url,
                        &config.model,
                    ),
                    (None, Some(id)) => {
                        let base_url = config
                            .base_url
                            .as_deref()
                            .or_else(|| {
                                ProviderPreset::OpenCodeZen.base_url(ProtocolDriver::OpenAiChat)
                            })
                            .ok_or_else(|| anyhow::anyhow!("OpenCode OAuth requires a base URL"))?;
                        let manager = OpenCodeAuthManager::with_credential_id(
                            OpenCodeAuthConfig::with_storage_path(config.chatgpt_auth_storage_path),
                            id,
                        )?;
                        OpenAiChatCompletionsClient::compatible_with_opencode_oauth(
                            std::sync::Arc::new(manager),
                            base_url,
                            &config.model,
                        )?
                    }
                    (None, None) if config.allow_no_auth || is_loopback_url(effective_base_url) => {
                        OpenAiChatCompletionsClient::compatible_with_params(
                            "",
                            effective_base_url,
                            &config.model,
                        )
                    }
                    (None, None) => anyhow::bail!(
                        "OpenAI Chat Completions API-compatible provider requires api_key or managed OpenCode credential_id"
                    ),
                };

                if let Some(headers) = config.custom_headers {
                    client = client.with_headers(headers);
                }
                if let Some(header) = session_id_header {
                    client = client.with_session_id_header(header);
                }

                Ok(Box::new(
                    client.with_decision_fallback(config.decision_fallback),
                ))
            }
            #[cfg(not(feature = "provider-openai"))]
            {
                let _ = config;
                anyhow::bail!(
                    "OpenAI Chat Completions compatible provider requires enabling feature `provider-openai` on `alan-llm`"
                )
            }
        }
        ProviderType::OpenRouter => {
            #[cfg(feature = "provider-openrouter")]
            {
                let api_key = config
                    .api_key
                    .ok_or_else(|| anyhow::anyhow!("OpenRouter provider requires api_key"))?;
                let base_url = config
                    .base_url
                    .unwrap_or_else(|| openrouter::OPENROUTER_BASE_URL.to_string());
                let metadata = openrouter::OpenRouterClientMetadata {
                    http_referer: config.http_referer,
                    x_title: config.x_title,
                    app_categories: config.app_categories,
                };
                Ok(Box::new(OpenRouterClient::with_metadata(
                    &api_key,
                    &base_url,
                    &config.model,
                    metadata,
                )?))
            }
            #[cfg(not(feature = "provider-openrouter"))]
            {
                let _ = config;
                anyhow::bail!(
                    "OpenRouter provider requires enabling feature `provider-openrouter` on `alan-llm`"
                )
            }
        }
        ProviderType::AnthropicMessages => {
            #[cfg(feature = "provider-anthropic-adapter")]
            {
                let api_key = config.api_key.ok_or_else(|| {
                    anyhow::anyhow!("Anthropic Messages API provider requires api_key")
                })?;
                let base_url = config
                    .base_url
                    .unwrap_or_else(|| "https://api.anthropic.com".to_string());

                let mut client =
                    AnthropicMessagesClient::with_params(&api_key, &base_url, &config.model);

                // Apply custom headers if provided
                if let Some(headers) = config.custom_headers {
                    client = client.with_headers(headers);
                }
                if let Some(client_name) = config.client_name {
                    client = client.with_client_name(&client_name);
                }
                if let Some(user_agent) = config.user_agent {
                    client = client.with_user_agent(&user_agent);
                }
                if let Some(header) = session_id_header {
                    client = client.with_session_id_header(&header);
                }
                if config.decision_fallback {
                    client = client.with_decision_fallback(true);
                }

                Ok(Box::new(client))
            }
            #[cfg(not(feature = "provider-anthropic-adapter"))]
            {
                let _ = config;
                anyhow::bail!(
                    "Anthropic Messages provider requires enabling feature `provider-anthropic-adapter` on `alan-llm`"
                )
            }
        }
    }
}

fn is_loopback_url(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url.trim()) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    host.eq_ignore_ascii_case("localhost")
        || host
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

mod capabilities;

#[cfg(test)]
#[path = "factory_tests.rs"]
mod tests;
