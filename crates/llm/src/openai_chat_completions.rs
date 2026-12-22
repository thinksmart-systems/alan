//! OpenAI Chat Completions API client.
//!
//! Supports the official OpenAI Chat Completions API and generic OpenAI Chat
//! Completions API-compatible endpoints.

use alan_auth::opencode::OpenCodeAuthManager;
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use tracing::{debug, instrument, warn};

use crate::{
    CalibrationKind, DecisionRequest, DecisionResponse, GenerationRequest, GenerationResponse,
    LlmProvider, StreamChunk, TokenUsage, ToolCall as LlmToolCall,
};
#[cfg(test)]
use crate::{MessageRole, ReasoningEffort};
use async_trait::async_trait;

mod input_projection;
mod request_projection;
mod streaming;
mod wire;

pub use wire::{
    OpenAiChatCompletionsChoice, OpenAiChatCompletionsChunk, OpenAiChatCompletionsChunkChoice,
    OpenAiChatCompletionsCompletionTokensDetails, OpenAiChatCompletionsDeltaMessage,
    OpenAiChatCompletionsFunctionCall, OpenAiChatCompletionsFunctionDefinition,
    OpenAiChatCompletionsMessage, OpenAiChatCompletionsPromptTokensDetails,
    OpenAiChatCompletionsRequest, OpenAiChatCompletionsResponse,
    OpenAiChatCompletionsStreamFunctionCall, OpenAiChatCompletionsStreamOptions,
    OpenAiChatCompletionsStreamToolCall, OpenAiChatCompletionsToolCall,
    OpenAiChatCompletionsToolDefinition, OpenAiChatCompletionsUsage, OpenAiResponsesCompactRequest,
    OpenAiResponsesCompactResponse, OpenAiResponsesFunctionCallItem,
    OpenAiResponsesFunctionCallOutputItem, OpenAiResponsesInputItem, OpenAiResponsesInputMessage,
    OpenAiResponsesInputTokensDetails, OpenAiResponsesInputTokensRequest,
    OpenAiResponsesInputTokensResponse, OpenAiResponsesOutputTokensDetails,
    OpenAiResponsesReasoning, OpenAiResponsesReasoningInputItem, OpenAiResponsesRequest,
    OpenAiResponsesResponse, OpenAiResponsesToolDefinition, OpenAiResponsesUsage,
};

#[cfg(test)]
pub(crate) use input_projection::convert_messages_for_openai_responses;
use input_projection::is_non_empty;
#[cfg(test)]
use input_projection::openai_chat_completions_message_value;
use request_projection::build_chat_completions_request_for_model;
#[cfg(test)]
use request_projection::{
    build_max_completion_tokens, build_reasoning_effort,
    build_responses_input_tokens_request_for_model, convert_messages_for_openai_chat_completions,
};
pub(crate) use request_projection::{
    build_responses_compact_request_for_model, build_responses_request_for_model,
};
#[cfg(test)]
use streaming::{
    allocate_stream_tool_index, responses_stream_text_delta, select_stream_choice_index,
};

/// Client for the OpenAI Chat Completions API and compatible endpoints.
pub struct OpenAiChatCompletionsClient {
    client: reqwest::Client,
    auth: OpenAiChatAuth,
    base_url: String,
    model: String,
    api_flavor: OpenAiChatCompletionsApiFlavor,
    /// Stable per-client headers sent on every request.
    extra_headers: Vec<(String, String)>,
    /// Optional header name carrying the per-conversation session ID.
    session_id_header: Option<String>,
    /// Stable fallback session ID minted once per client.
    client_session_id: String,
    /// Canonical effort name → wire `reasoning_effort` (`None` omits the field).
    reasoning_effort_map: Option<std::sync::Arc<ReasoningEffortMap>>,
    /// Opt-in uncalibrated structured-generation decision fallback.
    decision_fallback: bool,
}

#[derive(Clone)]
enum OpenAiChatAuth {
    StaticKey(String),
    OpenCodeManaged(Arc<OpenCodeAuthManager>),
}

/// Canonical reasoning-effort name to provider wire value; `None` omits the field.
pub use crate::ReasoningEffortMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpenAiChatCompletionsApiFlavor {
    Official,
    Compatible,
}

impl OpenAiChatCompletionsClient {
    fn instruction_role_name(&self) -> &'static str {
        match self.api_flavor {
            OpenAiChatCompletionsApiFlavor::Official => "developer",
            OpenAiChatCompletionsApiFlavor::Compatible => "system",
        }
    }

    pub(crate) fn new(
        api_key: &str,
        base_url: &str,
        model: &str,
        api_flavor: OpenAiChatCompletionsApiFlavor,
    ) -> Self {
        Self {
            client: reqwest::Client::new(),
            auth: OpenAiChatAuth::StaticKey(api_key.to_string()),
            base_url: base_url.trim_end_matches('/').to_string(),
            model: model.to_string(),
            api_flavor,
            extra_headers: Vec::new(),
            session_id_header: None,
            client_session_id: crate::session_affinity::new_session_id(),
            reasoning_effort_map: None,
            decision_fallback: false,
        }
    }

    /// Opt in to uncalibrated structured-generation decision fallback via
    /// [`crate::decide_via_generation`].
    ///
    /// Defaults to `false`. When enabled, [`LlmProvider::supports_decisions`]
    /// returns `true` and [`LlmProvider::decision_calibration`] reports
    /// [`CalibrationKind::Uncalibrated`] (never [`CalibrationKind::Calibrated`]).
    pub fn with_decision_fallback(mut self, enabled: bool) -> Self {
        self.decision_fallback = enabled;
        self
    }

    /// Attach custom HTTP headers sent on every request.
    pub fn with_headers(mut self, headers: HashMap<String, String>) -> Self {
        self.extra_headers
            .extend(crate::custom_headers::allowed_custom_headers(headers));
        self
    }

    /// Attach a per-conversation session ID header on generation requests.
    pub fn with_session_id_header(mut self, header_name: impl Into<String>) -> Self {
        let header_name = header_name.into();
        self.session_id_header = (!header_name.trim().is_empty()).then_some(header_name);
        self
    }

    /// Attach request-time credentials and stable per-client headers.
    pub(crate) async fn authorize(
        &self,
        builder: reqwest::RequestBuilder,
    ) -> Result<reqwest::RequestBuilder> {
        let builder = match &self.auth {
            OpenAiChatAuth::StaticKey(key) if key.trim().is_empty() => builder,
            OpenAiChatAuth::StaticKey(key) => builder.bearer_auth(key),
            OpenAiChatAuth::OpenCodeManaged(manager) => {
                let (token, org_id) = manager.auth_header_parts().await?;
                let builder = builder.bearer_auth(token);
                match org_id {
                    Some(org_id) => builder.header("x-opencode-org-id", org_id),
                    None => builder,
                }
            }
        };
        Ok(self
            .extra_headers
            .iter()
            .fold(builder, |builder, (name, value)| {
                builder.header(name, value)
            }))
    }

    /// Apply the configured effort map to a built Chat Completions request.
    pub(crate) fn apply_reasoning_effort_map(&self, request: &mut OpenAiChatCompletionsRequest) {
        let Some(map) = self.reasoning_effort_map.as_deref() else {
            return;
        };
        if let Some(effort) = request.reasoning_effort.take() {
            request.reasoning_effort = match map.get(&effort) {
                Some(mapped) => mapped.clone(),
                None => Some(effort),
            };
        }
    }

    #[cfg(feature = "provider-openai")]
    pub(crate) fn http(&self) -> &reqwest::Client {
        &self.client
    }

    pub(crate) fn base_url(&self) -> &str {
        &self.base_url
    }

    pub(crate) fn model(&self) -> &str {
        &self.model
    }

    /// Static bearer secret for the OpenAI Responses WebSocket.
    pub(crate) fn static_api_key(&self) -> Option<&str> {
        match &self.auth {
            OpenAiChatAuth::StaticKey(key) => Some(key),
            OpenAiChatAuth::OpenCodeManaged(_) => None,
        }
    }

    /// Create a client for official OpenAI endpoints.
    pub fn official_with_params(api_key: &str, base_url: &str, model: &str) -> Self {
        Self::new(
            api_key,
            base_url,
            model,
            OpenAiChatCompletionsApiFlavor::Official,
        )
    }

    /// Create a client for the OpenAI Chat Completions API-compatible surface.
    pub fn compatible_with_params(api_key: &str, base_url: &str, model: &str) -> Self {
        Self::new(
            api_key,
            base_url,
            model,
            OpenAiChatCompletionsApiFlavor::Compatible,
        )
    }

    /// Create a compatible client authorized by a managed OpenCode Console grant.
    pub fn compatible_with_opencode_oauth(
        manager: Arc<OpenCodeAuthManager>,
        base_url: &str,
        model: &str,
    ) -> Result<Self> {
        let url = reqwest::Url::parse(base_url)?;
        let host = url.host_str().unwrap_or_default();
        let is_loopback = host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        let is_opencode = host == "opencode.ai" && url.scheme() == "https" && url.port().is_none();
        anyhow::ensure!(
            matches!(url.scheme(), "http" | "https")
                && (is_opencode || is_loopback)
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "Managed OpenCode OAuth requires the https://opencode.ai origin or loopback"
        );
        let mut client = Self::compatible_with_params("", url.as_str(), model);
        client.auth = OpenAiChatAuth::OpenCodeManaged(manager);
        client.client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(client)
    }

    pub(crate) fn clone_with_same_config(&self) -> Self {
        Self {
            client: self.client.clone(),
            auth: self.auth.clone(),
            base_url: self.base_url.clone(),
            model: self.model.clone(),
            api_flavor: self.api_flavor,
            extra_headers: self.extra_headers.clone(),
            session_id_header: self.session_id_header.clone(),
            client_session_id: self.client_session_id.clone(),
            reasoning_effort_map: self.reasoning_effort_map.clone(),
            decision_fallback: self.decision_fallback,
        }
    }

    /// Chat completion (non-streaming)
    #[instrument(skip(self, request))]
    pub async fn openai_chat_completions(
        &self,
        request: OpenAiChatCompletionsRequest,
    ) -> Result<OpenAiChatCompletionsResponse> {
        self.openai_chat_completions_with_session(request, None)
            .await
    }

    async fn openai_chat_completions_with_session(
        &self,
        mut request: OpenAiChatCompletionsRequest,
        session_key: Option<&str>,
    ) -> Result<OpenAiChatCompletionsResponse> {
        let url = format!("{}/chat/completions", self.base_url);

        // Use the model from the client if not set in the request
        if request.model.is_empty() {
            request.model = self.model.clone();
        }

        debug!(url = %url, model = %request.model, "Sending chat completion request");

        let req = self.authorize(self.client.post(&url)).await?;
        let response = self
            .apply_session_id_header(req, session_key)
            .json(&request)
            .send()
            .await
            .context("Failed to send request to OpenAI API")?;

        crate::ProviderFailure::check_response(&response)?;

        let result: OpenAiChatCompletionsResponse = response
            .json()
            .await
            .context("Failed to parse OpenAI Chat Completions API response")?;

        Ok(result)
    }

    #[cfg(feature = "provider-openai")]
    #[instrument(skip(self, request))]
    pub async fn openai_responses(
        &self,
        mut request: OpenAiResponsesRequest,
    ) -> Result<OpenAiResponsesResponse> {
        let url = format!("{}/responses", self.base_url.trim_end_matches('/'));

        if request.model.is_empty() {
            request.model = self.model.clone();
        }

        debug!(url = %url, model = %request.model, "Sending responses request");

        let response = self
            .authorize(self.client.post(&url))
            .await?
            .json(&request)
            .send()
            .await
            .context("Failed to send request to OpenAI Responses API")?;

        crate::ProviderFailure::check_response(&response)?;

        response
            .json()
            .await
            .context("Failed to parse OpenAI Responses API response")
    }

    #[cfg(feature = "provider-openai")]
    #[instrument(skip(self))]
    pub async fn retrieve_openai_response(
        &self,
        response_id: &str,
    ) -> Result<OpenAiResponsesResponse> {
        let url = format!(
            "{}/responses/{}",
            self.base_url.trim_end_matches('/'),
            response_id
        );
        debug!(url = %url, response_id, "Retrieving Responses API response");

        let response = self
            .authorize(self.client.get(&url))
            .await?
            .send()
            .await
            .context("Failed to retrieve OpenAI Responses API response")?;

        crate::ProviderFailure::check_response(&response)?;

        response
            .json()
            .await
            .context("Failed to parse retrieved OpenAI Responses API response")
    }

    #[instrument(skip(self, request))]
    pub async fn compact_openai_response(
        &self,
        mut request: OpenAiResponsesCompactRequest,
    ) -> Result<OpenAiResponsesCompactResponse> {
        let url = format!("{}/responses/compact", self.base_url.trim_end_matches('/'));

        if request.model.is_empty() {
            request.model = self.model.clone();
        }

        debug!(url = %url, model = %request.model, "Sending Responses compact request");

        let response = self
            .authorize(self.client.post(&url))
            .await?
            .json(&request)
            .send()
            .await
            .context("Failed to send request to OpenAI Responses compact API")?;

        crate::ProviderFailure::check_response(&response)?;

        response
            .json()
            .await
            .context("Failed to parse OpenAI Responses compact API response")
    }

    #[instrument(skip(self, request))]
    pub async fn count_openai_response_input_tokens(
        &self,
        mut request: OpenAiResponsesInputTokensRequest,
    ) -> Result<OpenAiResponsesInputTokensResponse> {
        let url = format!(
            "{}/responses/input_tokens",
            self.base_url.trim_end_matches('/')
        );

        if request.model.is_empty() {
            request.model = self.model.clone();
        }

        debug!(
            url = %url,
            model = %request.model,
            "Sending Responses input token count request"
        );

        let response = self
            .authorize(self.client.post(&url))
            .await?
            .json(&request)
            .send()
            .await
            .context("Failed to send request to OpenAI Responses input token count API")?;

        crate::ProviderFailure::check_response(&response)?;

        response
            .json()
            .await
            .context("Failed to parse OpenAI Responses input token count API response")
    }

    #[instrument(skip(self))]
    pub async fn cancel_openai_response(
        &self,
        response_id: &str,
    ) -> Result<OpenAiResponsesResponse> {
        let url = format!(
            "{}/responses/{}/cancel",
            self.base_url.trim_end_matches('/'),
            response_id
        );
        debug!(url = %url, response_id, "Cancelling Responses API response");

        let response = self
            .authorize(self.client.post(&url))
            .await?
            .send()
            .await
            .context("Failed to cancel OpenAI Responses API response")?;

        crate::ProviderFailure::check_response(&response)?;

        response
            .json()
            .await
            .context("Failed to parse cancelled OpenAI Responses API response")
    }

    pub(crate) fn build_openai_responses_request(
        &self,
        request: GenerationRequest,
        stream: bool,
    ) -> Result<OpenAiResponsesRequest> {
        build_responses_request_for_model(self.model.clone(), request, stream)
    }

    #[cfg(test)]
    pub(crate) fn build_openai_responses_input_tokens_request(
        &self,
        request: GenerationRequest,
    ) -> Result<OpenAiResponsesInputTokensRequest> {
        build_responses_input_tokens_request_for_model(self.model.clone(), request)
    }

    /// Simple chat helper
    pub async fn chat(&self, system: Option<&str>, user_message: &str) -> Result<String> {
        let mut generation_request = GenerationRequest::new()
            .with_user_message(user_message)
            .with_temperature(0.7)
            .with_max_tokens(2048);
        if let Some(system) = system {
            generation_request = generation_request.with_system_prompt(system);
        }
        let mut request = build_chat_completions_request_for_model(
            self.model.clone(),
            self.instruction_role_name(),
            generation_request,
            false,
        )?;
        self.apply_reasoning_effort_map(&mut request);

        let response = self.openai_chat_completions(request).await?;

        Ok(response
            .choices
            .first()
            .and_then(|c| c.message.content.clone())
            .unwrap_or_default())
    }
}

// ============================================================================
// Helper functions
// ============================================================================

pub(crate) fn convert_openai_responses_usage(usage: OpenAiResponsesUsage) -> TokenUsage {
    TokenUsage {
        prompt_tokens: usage.input_tokens,
        cached_prompt_tokens: usage
            .input_tokens_details
            .and_then(|details| details.cached_tokens),
        completion_tokens: usage.output_tokens,
        total_tokens: usage.total_tokens,
        reasoning_tokens: usage
            .output_tokens_details
            .and_then(|details| details.reasoning_tokens),
        ..Default::default()
    }
}

pub(crate) fn convert_openai_responses_output(
    response: OpenAiResponsesResponse,
) -> GenerationResponse {
    let OpenAiResponsesResponse {
        id,
        status,
        background: _background,
        output,
        usage,
    } = response;
    let mut content = String::new();
    let mut thinking_parts = Vec::new();
    let mut thinking_signature = None;
    let mut tool_calls = Vec::new();
    let mut warnings = Vec::new();

    for item in output {
        match item.get("type").and_then(serde_json::Value::as_str) {
            Some("message") => {
                if let Some(parts) = item.get("content").and_then(serde_json::Value::as_array) {
                    for part in parts {
                        match part.get("type").and_then(serde_json::Value::as_str) {
                            Some("output_text") => {
                                if let Some(text) =
                                    part.get("text").and_then(serde_json::Value::as_str)
                                {
                                    content.push_str(text);
                                }
                            }
                            Some("refusal") => {
                                if let Some(text) = part
                                    .get("refusal")
                                    .and_then(serde_json::Value::as_str)
                                    .or_else(|| {
                                        part.get("text").and_then(serde_json::Value::as_str)
                                    })
                                {
                                    content.push_str(text);
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            Some("reasoning") => {
                if let Some(reasoning) = extract_reasoning_text_from_value(&item)
                    && !reasoning.is_empty()
                {
                    thinking_parts.push(reasoning);
                }
                if let Some(signature) = extract_reasoning_signature(Some(&item)) {
                    thinking_signature = Some(signature);
                }
            }
            Some("function_call") => {
                let Some(name) = item
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .filter(|value| is_non_empty(value))
                else {
                    continue;
                };
                let arguments_raw = item
                    .get("arguments")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("{}");

                match serde_json::from_str::<serde_json::Value>(arguments_raw) {
                    Ok(arguments) => tool_calls.push(LlmToolCall {
                        id: item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned),
                        name: name.to_string(),
                        arguments,
                    }),
                    Err(err) => {
                        warn!(
                            tool_name = %name,
                            error = %err,
                            "Dropping malformed Responses API tool call arguments"
                        );
                        warnings.push(format!(
                            "Dropped malformed Responses API tool call `{name}` arguments."
                        ));
                    }
                }
            }
            _ => {}
        }
    }

    GenerationResponse {
        content,
        thinking: if thinking_parts.is_empty() {
            None
        } else {
            Some(thinking_parts.join("\n"))
        },
        thinking_signature,
        redacted_thinking: Vec::new(),
        finish_reason: Some(responses_finish_reason(!tool_calls.is_empty()).to_string()),
        tool_calls,
        usage: usage.map(convert_openai_responses_usage),
        provider_response_id: id,
        provider_response_status: status,
        warnings,
    }
}

fn convert_openai_chat_completions_response(
    response: OpenAiChatCompletionsResponse,
) -> Result<GenerationResponse> {
    let choice = select_primary_choice(&response.choices).context("No choices in response")?;
    let message = &choice.message;

    let mut response_warnings: Vec<String> = Vec::new();
    let tool_calls: Vec<LlmToolCall> = message
        .tool_calls
        .as_ref()
        .map(|calls| {
            let mut parsed_calls = Vec::new();
            for call in calls {
                match serde_json::from_str::<serde_json::Value>(&call.function.arguments) {
                    Ok(args) => parsed_calls.push(LlmToolCall {
                        id: Some(call.id.clone()),
                        name: call.function.name.clone(),
                        arguments: args,
                    }),
                    Err(err) => {
                        warn!(
                            tool_name = %call.function.name,
                            error = %err,
                            "Dropping malformed non-streaming tool call arguments"
                        );
                        response_warnings.push(format!(
                            "Dropped malformed non-streaming tool call `{}` arguments.",
                            call.function.name
                        ));
                    }
                }
            }
            parsed_calls
        })
        .unwrap_or_default();

    let usage = response.usage.map(convert_usage);
    let (thinking, thinking_signature) = extract_reasoning_fields(
        message.reasoning_content.as_deref(),
        message.reasoning.as_ref(),
    );

    Ok(GenerationResponse {
        content: message.content.clone().unwrap_or_default(),
        thinking,
        thinking_signature,
        redacted_thinking: Vec::new(),
        tool_calls,
        usage,
        finish_reason: choice.finish_reason.clone(),
        warnings: response_warnings,
        provider_response_id: Some(response.id.clone()),
        provider_response_status: None,
    })
}

pub(crate) fn responses_finish_reason(saw_tool_calls: bool) -> &'static str {
    if saw_tool_calls { "tool_calls" } else { "stop" }
}

pub(crate) fn extract_responses_output_reasoning_signature(
    output: &[serde_json::Value],
) -> Option<String> {
    output
        .iter()
        .filter(|item| item.get("type").and_then(serde_json::Value::as_str) == Some("reasoning"))
        .filter_map(|item| extract_reasoning_signature(Some(item)))
        .next_back()
}

fn extract_reasoning_text_from_value(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(text) if is_non_empty(text) => Some(text.clone()),
        serde_json::Value::Object(map) => {
            for key in ["content", "text"] {
                if let Some(text) = map
                    .get(key)
                    .and_then(serde_json::Value::as_str)
                    .filter(|text| is_non_empty(text))
                {
                    return Some(text.to_string());
                }
            }

            for key in ["content", "summary"] {
                if let Some(serde_json::Value::Array(items)) = map.get(key) {
                    let mut joined = String::new();
                    for item in items {
                        if let Some(text) = item.as_str().filter(|text| is_non_empty(text)) {
                            joined.push_str(text);
                        } else if let Some(text) = item
                            .get("text")
                            .and_then(serde_json::Value::as_str)
                            .filter(|text| is_non_empty(text))
                        {
                            joined.push_str(text);
                        } else if let Some(text) = item
                            .get("content")
                            .and_then(serde_json::Value::as_str)
                            .filter(|text| is_non_empty(text))
                        {
                            joined.push_str(text);
                        }
                    }
                    if !joined.is_empty() {
                        return Some(joined);
                    }
                }
            }

            None
        }
        _ => None,
    }
}

fn extract_reasoning_signature(reasoning: Option<&serde_json::Value>) -> Option<String> {
    reasoning.and_then(|value| match value {
        serde_json::Value::Object(map) => map
            .get("encrypted_content")
            .and_then(serde_json::Value::as_str)
            .filter(|value| is_non_empty(value))
            .map(ToString::to_string),
        _ => None,
    })
}

fn extract_reasoning_fields(
    reasoning_content: Option<&str>,
    reasoning: Option<&serde_json::Value>,
) -> (Option<String>, Option<String>) {
    let thinking = reasoning_content
        .filter(|value| is_non_empty(value))
        .map(ToString::to_string)
        .or_else(|| reasoning.and_then(extract_reasoning_text_from_value));

    let thinking_signature = extract_reasoning_signature(reasoning);

    (thinking, thinking_signature)
}

fn convert_usage(usage: OpenAiChatCompletionsUsage) -> TokenUsage {
    TokenUsage {
        cost_usd: usage.reported_cost(),
        prompt_tokens: usage.prompt_tokens,
        cached_prompt_tokens: usage
            .prompt_tokens_details
            .and_then(|details| details.cached_tokens)
            .or(usage.prompt_cache_hit_tokens),
        completion_tokens: usage.completion_tokens,
        total_tokens: usage.total_tokens,
        reasoning_tokens: usage
            .completion_tokens_details
            .and_then(|details| details.reasoning_tokens),
        ..Default::default()
    }
}

fn select_primary_choice(
    choices: &[OpenAiChatCompletionsChoice],
) -> Option<&OpenAiChatCompletionsChoice> {
    choices
        .iter()
        .find(|choice| choice.index == 0)
        .or_else(|| choices.first())
}

#[async_trait]
impl LlmProvider for OpenAiChatCompletionsClient {
    async fn generate(&mut self, request: GenerationRequest) -> anyhow::Result<GenerationResponse> {
        self.generate_via_openai_chat_completions(request).await
    }

    async fn chat(&mut self, system: Option<&str>, user: &str) -> anyhow::Result<String> {
        OpenAiChatCompletionsClient::chat(self, system, user).await
    }

    async fn generate_stream(
        &mut self,
        request: GenerationRequest,
    ) -> anyhow::Result<tokio::sync::mpsc::Receiver<StreamChunk>> {
        self.generate_stream_via_openai_chat_completions(request)
            .await
    }

    async fn model_catalog(&self) -> Result<Option<Vec<crate::ProviderModel>>> {
        const COMPATIBLE_MODEL_CATALOG_TIMEOUT: std::time::Duration =
            std::time::Duration::from_secs(10);
        self.fetch_compatible_model_catalog(COMPATIBLE_MODEL_CATALOG_TIMEOUT)
            .await
    }

    fn supports_decisions(&self) -> bool {
        self.decision_fallback
    }

    fn decision_calibration(&self) -> Option<CalibrationKind> {
        self.decision_fallback
            .then_some(CalibrationKind::Uncalibrated)
    }

    async fn decide(&mut self, request: DecisionRequest) -> anyhow::Result<DecisionResponse> {
        anyhow::ensure!(
            self.decision_fallback,
            "Provider '{}' does not support typed decisions unless decision fallback is enabled",
            self.provider_name()
        );
        let model = self.model.clone();
        crate::decide_via_generation(self, &model, request).await
    }

    fn provider_name(&self) -> &'static str {
        match self.api_flavor {
            OpenAiChatCompletionsApiFlavor::Official => "openai_chat_completions",
            OpenAiChatCompletionsApiFlavor::Compatible => "openai_chat_completions_compatible",
        }
    }
}

impl OpenAiChatCompletionsClient {
    pub(crate) async fn fetch_compatible_model_catalog(
        &self,
        timeout: std::time::Duration,
    ) -> Result<Option<Vec<crate::ProviderModel>>> {
        if self.api_flavor != OpenAiChatCompletionsApiFlavor::Compatible {
            return Ok(None);
        }
        #[derive(serde::Deserialize)]
        struct Catalog {
            data: Vec<Model>,
        }

        #[derive(serde::Deserialize)]
        struct ModelLimit {
            #[serde(default)]
            context: Option<u32>,
        }

        #[derive(serde::Deserialize)]
        struct Model {
            id: String,
            #[serde(default)]
            context_window: Option<u32>,
            #[serde(default)]
            context_length: Option<u32>,
            #[serde(default, rename = "contextLength")]
            context_length_camel: Option<u32>,
            #[serde(default)]
            limit: Option<ModelLimit>,
            #[serde(default)]
            supported_endpoints: Option<Vec<String>>,
        }

        impl Model {
            fn resolved_context_window(&self) -> u32 {
                [
                    self.context_window,
                    self.context_length,
                    self.context_length_camel,
                    self.limit.as_ref().and_then(|limit| limit.context),
                ]
                .into_iter()
                .flatten()
                .find(|&tokens| tokens > 0)
                .unwrap_or(0)
            }

            fn resolved_driver(&self) -> Option<Option<crate::routing::ProtocolDriver>> {
                use crate::routing::ProtocolDriver;

                let Some(endpoints) = self.supported_endpoints.as_deref() else {
                    return Some(None);
                };
                if endpoints.is_empty() {
                    return Some(None);
                }
                let has = |targets: &[&str]| {
                    endpoints
                        .iter()
                        .any(|endpoint| targets.contains(&endpoint.trim()))
                };
                if has(&["/chat/completions", "chat/completions"]) {
                    Some(Some(ProtocolDriver::OpenAiChat))
                } else if has(&["/messages", "messages", "/v1/messages"]) {
                    Some(Some(ProtocolDriver::AnthropicMessages))
                } else if has(&["/responses", "responses", "/v1/responses"]) {
                    Some(Some(ProtocolDriver::OpenAiResponses))
                } else {
                    None
                }
            }
        }

        let catalog = tokio::time::timeout(timeout, async {
            let request = self
                .authorize(
                    self.client
                        .get(format!("{}/models", self.base_url))
                        .timeout(timeout),
                )
                .await?;
            let response = request
                .send()
                .await
                .context("Failed to send OpenAI-compatible model catalog request")?;
            crate::ProviderFailure::check_response(&response)?;
            response
                .json::<Catalog>()
                .await
                .context("Invalid OpenAI-compatible model catalog")
        })
        .await
        .context("OpenAI-compatible model catalog request timed out")??;
        let models: Vec<_> = catalog
            .data
            .into_iter()
            .filter_map(|model| {
                if model.id.trim().is_empty() {
                    return None;
                }
                let driver = model.resolved_driver()?;
                let context_window_tokens = model.resolved_context_window();
                Some(crate::ProviderModel {
                    slug: model.id,
                    context_window_tokens,
                    supported_reasoning_efforts: Vec::new(),
                    default_reasoning_effort: None,
                    driver,
                })
            })
            .collect();
        Ok((!models.is_empty()).then_some(models))
    }

    async fn generate_via_openai_chat_completions(
        &mut self,
        request: GenerationRequest,
    ) -> anyhow::Result<GenerationResponse> {
        let session_key = request.session_key.clone();
        let mut chat_request = build_chat_completions_request_for_model(
            self.model.clone(),
            self.instruction_role_name(),
            request,
            false,
        )?;
        self.apply_reasoning_effort_map(&mut chat_request);

        let response = self
            .openai_chat_completions_with_session(chat_request, session_key.as_deref())
            .await?;
        convert_openai_chat_completions_response(response)
    }
}

#[cfg(test)]
mod decisions_tests;
#[cfg(test)]
mod opencode_tests;
#[cfg(test)]
mod tests;
