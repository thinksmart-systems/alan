//! Managed model discovery stays behind the same account/auth adapter as generation.
use super::ChatgptResponsesClient;
use crate::{ProviderModel, ReasoningEffort};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{collections::HashSet, time::Duration};

const MAX_CATALOG_BYTES: usize = 2 * 1024 * 1024;

#[derive(Deserialize)]
struct ModelsResponse {
    #[serde(default)]
    models: Option<Vec<CatalogModel>>,
    #[serde(default)]
    data: Option<Vec<OpenAiModel>>,
}

#[derive(Deserialize)]
struct CatalogModel {
    slug: String,
    priority: Option<i64>,
    #[serde(default)]
    visibility: Option<String>,
    #[serde(default)]
    context_window: Option<u32>,
    #[serde(default)]
    default_reasoning_level: Option<String>,
    #[serde(default)]
    supported_reasoning_levels: Vec<ReasoningLevel>,
}

#[derive(Deserialize)]
struct OpenAiModel {
    id: String,
    created: Option<i64>,
    #[serde(default)]
    context_window: Option<u32>,
    #[serde(default)]
    default_reasoning_level: Option<String>,
    #[serde(default)]
    supported_reasoning_levels: Option<Vec<ReasoningLevel>>,
}

#[derive(Deserialize)]
struct ReasoningLevel {
    effort: String,
}

impl ChatgptResponsesClient {
    pub(super) async fn fetch_model_catalog(
        &self,
        allow_refresh: bool,
    ) -> Result<Vec<ProviderModel>> {
        tokio::time::timeout(Duration::from_secs(15), async {
            let url = reqwest::Url::parse(&format!("{}/models", self.base_url))?;
            let mut response = if allow_refresh {
                self.send_with_auth_retry("request ChatGPT model catalog", || {
                    self.client.get(url.clone())
                })
                .await?
            } else {
                let Some(auth) = self
                    .auth_manager
                    .cached_request_auth_for_account(self.expected_account_id.as_deref())?
                else {
                    return Err(alan_auth::ChatgptAuthError::TokenExpired.into());
                };
                self.authorize(self.client.get(url.clone()), &auth)
                    .send()
                    .await
                    .context("Failed to request ChatGPT model catalog")?
            };
            crate::quota::emit_passive_quota_signal(
                self.quota_sink.as_ref(),
                response.status().as_u16(),
                response.headers(),
                None,
            );
            // Do not include a provider response body or auth material in diagnostics.
            ensure!(
                response.status().is_success(),
                "ChatGPT model catalog HTTP {}",
                response.status()
            );
            ensure!(
                response
                    .content_length()
                    .is_none_or(|size| size <= MAX_CATALOG_BYTES as u64),
                "ChatGPT model catalog exceeds size limit"
            );
            let mut bytes = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .context("Cannot read ChatGPT model catalog")?
            {
                ensure!(
                    chunk.len() <= MAX_CATALOG_BYTES - bytes.len(),
                    "ChatGPT model catalog exceeds size limit"
                );
                bytes.extend_from_slice(&chunk);
            }
            decode_models(&bytes)
        })
        .await
        .context("ChatGPT model catalog timed out")?
    }
}

fn default_context_window_for_slug(slug: &str) -> u32 {
    let lower = slug.to_ascii_lowercase();
    if lower.starts_with("gpt-5.4") {
        1_050_000
    } else if lower.starts_with("gpt-5") {
        400_000
    } else if lower.starts_with("gpt-4.1") {
        1_047_576
    } else {
        200_000
    }
}

fn is_openai_reasoning_slug(slug: &str) -> bool {
    let lower = slug.to_ascii_lowercase();
    lower.starts_with("gpt-5")
        || lower.starts_with("gpt-oss-")
        || lower.starts_with("codex-")
        || matches!(lower.as_str(), "o1" | "o3" | "o4")
        || lower.starts_with("o1-")
        || lower.starts_with("o3-")
        || lower.starts_with("o4-")
}

fn default_reasoning_for_slug(slug: &str) -> (Vec<ReasoningEffort>, Option<ReasoningEffort>) {
    if is_openai_reasoning_slug(slug) {
        (
            vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
            ],
            Some(ReasoningEffort::Medium),
        )
    } else {
        (Vec::new(), None)
    }
}

fn is_non_chat_openai_model(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    if [
        "audio",
        "realtime",
        "transcribe",
        "tts",
        "image",
        "search",
        "moderation",
    ]
    .iter()
    .any(|kind| lower.split('-').any(|part| part == *kind))
    {
        return true;
    }
    [
        "dall-e-",
        "whisper-",
        "tts-",
        "text-embedding-",
        "omni-moderation-",
        "text-moderation-",
        "babbage-",
        "davinci-",
        "gpt-image-",
        "sora-",
    ]
    .iter()
    .any(|prefix| lower.starts_with(prefix))
}

fn validate_and_push_model(
    slug: String,
    context_window: Option<u32>,
    default_reasoning_level: Option<String>,
    supported_reasoning_levels: Option<Vec<ReasoningLevel>>,
    seen: &mut HashSet<String>,
    models: &mut Vec<ProviderModel>,
) -> Result<()> {
    let resolved_context_window = match context_window {
        Some(0) => anyhow::bail!("Invalid ChatGPT model identity or context window"),
        Some(window) => window,
        None => default_context_window_for_slug(&slug),
    };
    ensure!(
        !slug.is_empty()
            && slug.len() <= 128
            && slug
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            && seen.insert(slug.to_ascii_lowercase()),
        "Invalid ChatGPT model identity or context window"
    );
    // New provider levels should not hide models or imply a different default.
    let known = |name: &str| -> Result<Option<ReasoningEffort>> {
        ensure!(
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
            "Invalid ChatGPT model reasoning metadata"
        );
        Ok(ReasoningEffort::VALUES
            .into_iter()
            .find(|e| e.as_str() == name))
    };
    let (efforts, fallback) = match supported_reasoning_levels {
        Some(levels) => {
            let mut efforts = Vec::new();
            for level in levels {
                if let Some(effort) = known(&level.effort)? {
                    efforts.push(effort);
                }
            }
            (efforts, None)
        }
        None => default_reasoning_for_slug(&slug),
    };
    let resolved_default = match default_reasoning_level {
        Some(level) => known(&level)?,
        None => fallback,
    };
    let unique: HashSet<_> = efforts.iter().collect();
    ensure!(
        unique.len() == efforts.len()
            && resolved_default.is_none_or(|default| efforts.contains(&default)),
        "Invalid ChatGPT model reasoning metadata"
    );
    models.push(ProviderModel {
        slug,
        context_window_tokens: resolved_context_window,
        supported_reasoning_efforts: efforts,
        default_reasoning_effort: resolved_default,
        driver: None,
    });
    Ok(())
}

fn decode_models(bytes: &[u8]) -> Result<Vec<ProviderModel>> {
    let response: ModelsResponse = serde_json::from_slice(bytes)
        .map_err(|_| anyhow::anyhow!("Invalid ChatGPT model catalog metadata"))?;
    let mut seen = HashSet::new();
    let mut models = Vec::new();
    let total_models: usize;

    if let Some(mut catalog_models) = response.models {
        // Stable sorting keeps the provider order for equal or missing ranks.
        catalog_models.sort_by_key(|m| m.priority.unwrap_or(i64::MAX));
        total_models = catalog_models.len();
        for model in catalog_models
            .into_iter()
            .filter(|model| model.visibility.as_deref().is_none_or(|v| v == "list"))
        {
            validate_and_push_model(
                model.slug,
                model.context_window,
                model.default_reasoning_level,
                Some(model.supported_reasoning_levels),
                &mut seen,
                &mut models,
            )?;
        }
    } else if let Some(mut data_models) = response.data {
        data_models.sort_by_key(|m| std::cmp::Reverse(m.created));
        total_models = data_models.len();
        for model in data_models
            .into_iter()
            .filter(|model| !is_non_chat_openai_model(&model.id))
        {
            validate_and_push_model(
                model.id,
                model.context_window,
                model.default_reasoning_level,
                model.supported_reasoning_levels,
                &mut seen,
                &mut models,
            )?;
        }
    } else {
        anyhow::bail!("Invalid ChatGPT model catalog metadata");
    }

    ensure!(
        !models.is_empty(),
        "ChatGPT model catalog has no selectable models ({total_models} returned)"
    );
    Ok(models)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_order_uses_visibility_priority_and_created_not_model_names() {
        let managed = decode_models(
            br#"{"models":[
            {"slug":"hidden","visibility":"hide","priority":0},
            {"slug":"other","priority":90},
            {"slug":"next","priority":2}
        ]}"#,
        )
        .unwrap();
        assert_eq!(
            managed.iter().map(|m| m.slug.as_str()).collect::<Vec<_>>(),
            ["next", "other"]
        );
        let api = decode_models(br#"{"data":[
            {"id":"gpt-old","created":1},{"id":"gpt-realtime","created":9},{"id":"gpt-future","created":7}
        ]}"#).unwrap();
        assert_eq!(
            api.iter().map(|m| m.slug.as_str()).collect::<Vec<_>>(),
            ["gpt-future", "gpt-old"]
        );
    }

    #[test]
    fn catalog_preserves_account_metadata_and_rejects_invalid_entries() {
        let model = serde_json::json!({"slug":"test-model", "visibility":"list",
            "context_window":100000, "default_reasoning_level":"medium",
            "supported_reasoning_levels":[{"effort":"medium"},{"effort":"high"},{"effort":"max"},{"effort":"ultra"}]});
        let decode = |models| {
            decode_models(&serde_json::to_vec(&serde_json::json!({"models":models})).unwrap())
        };
        let parsed = decode(vec![model.clone()]).unwrap();
        assert_eq!(parsed[0].context_window_tokens, 100000);
        assert_eq!(
            parsed[0].supported_reasoning_efforts,
            vec![
                ReasoningEffort::Medium,
                ReasoningEffort::High,
                ReasoningEffort::Max,
                ReasoningEffort::Ultra
            ]
        );
        assert!(decode(vec![model.clone(), model.clone()]).is_err());
        for (field, value) in [
            ("slug", serde_json::json!("bad\nmodel")),
            ("context_window", serde_json::json!(0)),
            ("default_reasoning_level", serde_json::json!("low")),
            ("visibility", serde_json::json!("hide")),
        ] {
            let mut invalid = model.clone();
            invalid[field] = value;
            assert!(decode(vec![invalid]).is_err(), "{field}");
        }
        assert!(
            decode_models(b"secret malformed body")
                .unwrap_err()
                .to_string()
                .find("secret")
                .is_none()
        );
    }

    #[test]
    fn decode_models_tolerates_unknown_reasoning_efforts() {
        let models = decode_models(br#"{"models":[{"slug":"gpt-6.3-astra",
            "default_reasoning_level":"persistent",
            "supported_reasoning_levels":[{"effort":"low"},{"effort":"persistent"},{"effort":"high"}]
        }]}"#).unwrap();
        assert_eq!(
            models[0].supported_reasoning_efforts,
            [ReasoningEffort::Low, ReasoningEffort::High]
        );
        assert_eq!(models[0].default_reasoning_effort, None);

        let models = decode_models(
            br#"{"data":[{"id":"gpt-5","default_reasoning_level":"high",
            "supported_reasoning_levels":[{"effort":"persistent"},{"effort":"high"}]
        },{"id":"gpt-5-new","supported_reasoning_levels":[{"effort":"future"}]}]}"#,
        )
        .unwrap();
        assert_eq!(
            models[0].supported_reasoning_efforts,
            [ReasoningEffort::High]
        );
        assert_eq!(
            models[0].default_reasoning_effort,
            Some(ReasoningEffort::High)
        );
        assert!(models[1].supported_reasoning_efforts.is_empty());
        assert_eq!(models[1].default_reasoning_effort, None);
        assert!(
            decode_models(
                br#"{"models":[{"slug":"gpt-5","supported_reasoning_levels":[{"effort":""}]}]}"#
            )
            .is_err()
        );
    }

    #[test]
    fn catalog_decodes_openai_data_shape_with_fallback_context_windows() {
        let raw = serde_json::to_vec(&serde_json::json!({
            "object": "list",
            "data": [
                {"id": "gpt-5.4"},
                {"id": "gpt-5-mini"},
                {"id": "gpt-4.1"},
                {"id": "gpt-5-chat-latest", "supported_reasoning_levels": []},
                {"id": "dall-e-3"},
                {"id": "text-embedding-3-large"}
            ]
        }))
        .unwrap();
        let parsed = decode_models(&raw).unwrap();
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed[0].slug, "gpt-5.4");
        assert_eq!(parsed[0].context_window_tokens, 1_050_000);
        assert_eq!(
            parsed[0].supported_reasoning_efforts,
            vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High
            ]
        );
        assert_eq!(
            parsed[0].default_reasoning_effort,
            Some(ReasoningEffort::Medium)
        );
        assert_eq!(parsed[1].slug, "gpt-5-mini");
        assert_eq!(parsed[1].context_window_tokens, 400_000);
        assert_eq!(
            parsed[1].supported_reasoning_efforts,
            vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High
            ]
        );
        assert_eq!(parsed[2].slug, "gpt-4.1");
        assert_eq!(parsed[2].context_window_tokens, 1_047_576);
        assert!(parsed[2].supported_reasoning_efforts.is_empty());
        assert_eq!(parsed[2].default_reasoning_effort, None);
        assert_eq!(parsed[3].slug, "gpt-5-chat-latest");
        assert!(parsed[3].supported_reasoning_efforts.is_empty());
        assert_eq!(parsed[3].default_reasoning_effort, None);
    }
}
