//! Live model catalog discovery for OpenAI Chat Completions compatible endpoints.

use anyhow::{Context, Result};

use super::{OpenAiChatCompletionsApiFlavor, OpenAiChatCompletionsClient};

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
            self.observe_response(&response);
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
}
