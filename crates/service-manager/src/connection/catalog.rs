//! Connection-owned model catalog discovery, static provider catalogs, and model authorization.

use super::{
    CallableRegistry, ConnectionService, ConnectionsFile, State, catalog_cache, project,
    provider_packages,
};
use alan_agent_engine::{Config, LlmProvider, ModelCatalog, ModelCatalogProvider};
use alan_llm::{ProviderModel, ReasoningEffort};
use anyhow::{Context, Result, ensure};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

static CHATGPT_BASELINE: LazyLock<Option<PublishedCatalog>> = LazyLock::new(|| {
    let config = Config::default();
    build_published_catalog(
        LlmProvider::Chatgpt,
        config.resolved_model_catalog(),
        vec![ProviderModel {
            slug: config.chatgpt_model.clone(),
            context_window_tokens: 1_050_000,
            supported_reasoning_efforts: vec![
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
            ],
            default_reasoning_effort: Some(ReasoningEffort::Medium),
            driver: None,
        }],
    )
});

pub(super) fn chatgpt_baseline_contains(model: &str) -> bool {
    CHATGPT_BASELINE
        .as_ref()
        .is_some_and(|baseline| baseline.models.iter().any(|entry| entry.slug == model))
}

pub(super) fn with_catalog_fallback(
    provider: LlmProvider,
    published: Option<&PublishedCatalog>,
) -> Option<&PublishedCatalog> {
    published.or_else(|| {
        (provider == LlmProvider::Chatgpt)
            .then(|| CHATGPT_BASELINE.as_ref())
            .flatten()
    })
}

/// Published catalog payload cached per Connection profile revision.
#[derive(Clone)]
pub(crate) struct PublishedCatalog {
    pub models: Vec<ProviderModel>,
    pub engine_catalog: Option<Arc<ModelCatalog>>,
}

#[derive(Clone, Default)]
struct CatalogSlotState {
    published: Option<PublishedCatalog>,
    live_settled: bool,
    live_succeeded: bool,
}

/// Per-profile catalog publication slot supporting warm disk-cache hydration
/// followed by non-blocking background live discovery and pointer-checked replacement.
pub(crate) struct CatalogSlot {
    state: Mutex<CatalogSlotState>,
    allow_auth_refresh: bool,
    settled: tokio::sync::Notify,
}

impl CatalogSlot {
    pub(crate) fn new(initial: Option<PublishedCatalog>, allow_auth_refresh: bool) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(CatalogSlotState {
                published: initial,
                live_settled: false,
                live_succeeded: false,
            }),
            allow_auth_refresh,
            settled: tokio::sync::Notify::new(),
        })
    }

    pub(crate) fn allows_auth_refresh(&self) -> bool {
        self.allow_auth_refresh
    }

    pub(crate) fn published(&self) -> Option<PublishedCatalog> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .published
            .clone()
    }

    pub(crate) fn is_live_settled(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .live_settled
    }

    pub(crate) fn is_live_failed(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.live_settled && !state.live_succeeded
    }

    pub(crate) fn settle_live_ok(&self, catalog: PublishedCatalog) {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.published = Some(catalog);
            state.live_settled = true;
            state.live_succeeded = true;
        }
        self.settled.notify_waiters();
    }

    pub(crate) fn settle_live_failed(&self) {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.live_settled = true;
            state.live_succeeded = false;
        }
        self.settled.notify_waiters();
    }

    pub(crate) fn settle_superseded(&self) {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.live_settled = true;
            state.live_succeeded = false;
        }
        self.settled.notify_waiters();
    }

    pub(crate) async fn wait_settled(&self) {
        loop {
            let notified = self.settled.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .live_settled
            {
                return;
            }
            notified.await;
        }
    }
}

pub(crate) type ModelCatalogPublication = Arc<CatalogSlot>;

/// Detached handle passed to background catalog discovery tasks so they never
/// retain a strong reference to `ConnectionService` (preserving `close_ephemeral`).
#[derive(Clone)]
pub(super) struct CatalogDiscoveryContext {
    pub metadata_path: Option<PathBuf>,
    pub state: Arc<Mutex<State>>,
    pub callables: Arc<tokio::sync::Mutex<Option<CallableRegistry>>>,
    pub package_service: Arc<Mutex<Option<Arc<crate::PackageService>>>>,
    pub catalog_cache_lock: Arc<Mutex<()>>,
    pub closed: Arc<AtomicBool>,
}

/// Profiles that publish live `/models` catalogs from an active client connection.
pub(super) fn supports_live_catalog_for_profile(
    _connections: &ConnectionsFile,
    _profile_id: &str,
    provider: LlmProvider,
) -> bool {
    matches!(
        provider,
        LlmProvider::Chatgpt
            | LlmProvider::OpenRouter
            | LlmProvider::GoogleGeminiGenerateContent
            | LlmProvider::OpenAiChatCompletionsCompatible
    )
}

/// Convert live discovered models into a Connection `PublishedCatalog`.
pub(crate) fn build_published_catalog(
    provider: LlmProvider,
    base_catalog: &ModelCatalog,
    models: Vec<ProviderModel>,
) -> Option<PublishedCatalog> {
    match provider {
        LlmProvider::Chatgpt => {
            let engine_catalog = base_catalog.with_chatgpt_models(models.clone()).ok()?;
            Some(PublishedCatalog {
                models,
                engine_catalog: Some(Arc::new(engine_catalog)),
            })
        }
        LlmProvider::GoogleGeminiGenerateContent if !models.is_empty() => {
            let engine_catalog = base_catalog
                .with_google_gemini_models(models.clone())
                .ok()?;
            Some(PublishedCatalog {
                models,
                engine_catalog: Some(Arc::new(engine_catalog)),
            })
        }
        LlmProvider::OpenRouter | LlmProvider::OpenAiChatCompletionsCompatible
            if !models.is_empty() =>
        {
            Some(PublishedCatalog {
                models,
                engine_catalog: None,
            })
        }
        _ => None,
    }
}

impl ConnectionService {
    pub(super) fn discovery_context(&self) -> CatalogDiscoveryContext {
        CatalogDiscoveryContext {
            metadata_path: self.metadata_path.clone(),
            state: self.state.clone(),
            callables: self.callables.clone(),
            package_service: self.package_service.clone(),
            catalog_cache_lock: self.catalog_cache_lock.clone(),
            closed: self.closed.clone(),
        }
    }

    /// Spawn background live catalog discovery for one profile publication slot.
    pub(super) fn spawn_catalog_discovery(
        &self,
        profile_id: String,
        provider_kind: LlmProvider,
        publication: ModelCatalogPublication,
    ) {
        let ctx = self.discovery_context();
        let allow_auth_refresh = publication.allows_auth_refresh();
        let timeout = if allow_auth_refresh {
            EXPLICIT_CATALOG_DISCOVERY_TIMEOUT
        } else {
            CATALOG_DISCOVERY_TIMEOUT
        };
        tokio::spawn(async move {
            discover_catalog(
                ctx,
                &profile_id,
                provider_kind,
                &publication,
                timeout,
                allow_auth_refresh,
            )
            .await;
        });
    }

    /// Await settlement of all currently published background catalog discoveries.
    #[cfg(test)]
    pub(crate) async fn wait_for_catalog_discovery(&self) {
        let slots: Vec<ModelCatalogPublication> = {
            let callables = self.callables.lock().await;
            callables
                .as_ref()
                .map(|registry| registry.published_catalogs.values().cloned().collect())
                .unwrap_or_default()
        };
        for slot in slots {
            slot.wait_settled().await;
        }
    }
}

const CATALOG_DISCOVERY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
const EXPLICIT_CATALOG_DISCOVERY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

#[cfg(test)]
pub(super) async fn discover_catalog_with_timeout(
    ctx: CatalogDiscoveryContext,
    profile_id: &str,
    provider_kind: LlmProvider,
    publication: &ModelCatalogPublication,
    timeout: std::time::Duration,
) {
    discover_catalog(ctx, profile_id, provider_kind, publication, timeout, false).await;
}

/// Discover a live provider model catalog off-lock and publish it atomically to
/// `published_catalogs`, `llmfs` (`/mnt/llm/connections/<profile>/models`), and disk cache.
async fn discover_catalog(
    ctx: CatalogDiscoveryContext,
    profile_id: &str,
    provider_kind: LlmProvider,
    publication: &ModelCatalogPublication,
    timeout: std::time::Duration,
    allow_auth_refresh: bool,
) {
    let discovery = async {
        let (client, base_catalog, profile_snapshot, account_identity, hydrated) = {
            let callables = ctx.callables.lock().await;
            let registry = callables
                .as_ref()
                .context("callable registry unavailable")?;
            let connections = ctx
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .connections
                .clone();
            ensure!(
                registry
                    .published_catalogs
                    .get(profile_id)
                    .is_some_and(|current| Arc::ptr_eq(current, publication)),
                "catalog publication replaced"
            );
            ensure!(
                registry.published_profiles.get(profile_id) == connections.profiles.get(profile_id)
                    && registry.published_profiles.contains_key(profile_id),
                "profile publication changed"
            );
            let profile_snapshot = connections
                .profiles
                .get(profile_id)
                .context("profile unavailable")?
                .clone();
            let packages = ctx
                .package_service
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let hydrated = provider_packages::hydrate_connections_with_package_defaults(
                packages.as_deref(),
                &connections,
                profile_id,
            );
            let sink = project::make_quota_sink(&registry.llmfs, profile_id);
            let client = registry.factory.create_with_quota_sink(
                &registry.base_config,
                Some(profile_id),
                &hydrated,
                Some(sink),
            )?;
            let account_identity = registry.published_accounts.get(profile_id).cloned();
            if provider_kind == LlmProvider::Chatgpt {
                let account = account_identity
                    .as_deref()
                    .context("managed catalog account unavailable")?;
                ensure!(
                    client.account_identity() == Some(account),
                    "provider account changed since callable publication"
                );
            } else if let Some(account) = account_identity.as_deref() {
                ensure!(
                    client.account_identity() == Some(account),
                    "provider account changed since callable publication"
                );
            }
            (
                client,
                registry.base_config.resolved_model_catalog().clone(),
                profile_snapshot,
                account_identity,
                hydrated,
            )
        };
        // Never hold the global callable lock across provider IO. The publication
        // slot is detached on replacement, so late results cannot authorize it.
        // Passive startup discovery skips destructive OAuth token refresh on expired
        // managed credentials; explicit model selection retry opts back in.
        let fetch = async {
            if allow_auth_refresh {
                client.model_catalog().await
            } else {
                client.passive_model_catalog().await
            }
        };
        let models = tokio::time::timeout(timeout, fetch)
            .await
            .context("model catalog discovery timed out")??
            .context("model catalog unavailable")?;
        let models = super::model_driver::filter_supported_models(&hydrated, profile_id, models);
        let published = build_published_catalog(provider_kind, &base_catalog, models)
            .context("model catalog unavailable")?;
        Ok::<_, anyhow::Error>((published, profile_snapshot, account_identity))
    }
    .await;

    match discovery {
        Ok((published, profile_snapshot, account_identity)) => {
            let still_current = {
                let callables = ctx.callables.lock().await;
                let still_current = callables.as_ref().is_some_and(|registry| {
                    registry
                        .published_catalogs
                        .get(profile_id)
                        .is_some_and(|current| Arc::ptr_eq(current, publication))
                });
                if still_current {
                    if let Some(registry) = callables.as_ref() {
                        let connections = ctx
                            .state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .connections
                            .clone();
                        if connections.profiles.get(profile_id) == Some(&profile_snapshot) {
                            project::project_models(
                                registry,
                                &connections,
                                profile_id,
                                published.models.iter().map(|model| model.slug.as_str()),
                                Some(&published),
                            );
                        }
                        registry
                            .llmfs
                            .set_connection_models(profile_id, published.models.clone());
                    }
                    publication.settle_live_ok(published.clone());
                } else {
                    publication.settle_superseded();
                }
                still_current
            };
            if still_current
                && !ctx.closed.load(Ordering::SeqCst)
                && let Some(metadata_path) = &ctx.metadata_path
            {
                catalog_cache::save_cached_models(
                    metadata_path,
                    &ctx.catalog_cache_lock,
                    &ctx.closed,
                    profile_id,
                    &profile_snapshot,
                    account_identity.as_deref(),
                    &published.models,
                );
            }
        }
        Err(_) => {
            // A settled failure is cached too. Only explicit selection retries it.
            publication.settle_live_failed();
        }
    }
}

/// Static catalog models for Anthropic Messages API profiles.
pub(crate) fn anthropic_static_models() -> Vec<ProviderModel> {
    let standard_efforts = vec![
        ReasoningEffort::Low,
        ReasoningEffort::Medium,
        ReasoningEffort::High,
    ];
    vec![
        ProviderModel {
            slug: "claude-opus-4-6".to_string(),
            context_window_tokens: 200_000,
            supported_reasoning_efforts: standard_efforts.clone(),
            default_reasoning_effort: Some(ReasoningEffort::Medium),
            driver: None,
        },
        ProviderModel {
            slug: "claude-sonnet-4-6".to_string(),
            context_window_tokens: 200_000,
            supported_reasoning_efforts: standard_efforts.clone(),
            default_reasoning_effort: Some(ReasoningEffort::Medium),
            driver: None,
        },
        ProviderModel {
            slug: "claude-sonnet-4-5".to_string(),
            context_window_tokens: 200_000,
            supported_reasoning_efforts: standard_efforts.clone(),
            default_reasoning_effort: None,
            driver: None,
        },
        ProviderModel {
            slug: "claude-haiku-4-5".to_string(),
            context_window_tokens: 200_000,
            supported_reasoning_efforts: standard_efforts,
            default_reasoning_effort: None,
            driver: None,
        },
    ]
}

fn static_model_catalog_provider(provider: LlmProvider) -> Option<ModelCatalogProvider> {
    match provider {
        LlmProvider::OpenAiResponses => Some(ModelCatalogProvider::OpenAiResponses),
        LlmProvider::OpenAiChatCompletions => Some(ModelCatalogProvider::OpenAiChatCompletions),
        LlmProvider::OpenAiChatCompletionsCompatible => {
            Some(ModelCatalogProvider::OpenAiChatCompletionsCompatible)
        }
        LlmProvider::GoogleGeminiGenerateContent => {
            Some(ModelCatalogProvider::GoogleGeminiGenerateContent)
        }
        _ => None,
    }
}

fn published_engine_catalog_provider(provider: LlmProvider) -> Option<ModelCatalogProvider> {
    match provider {
        LlmProvider::Chatgpt => Some(ModelCatalogProvider::Chatgpt),
        LlmProvider::GoogleGeminiGenerateContent => {
            Some(ModelCatalogProvider::GoogleGeminiGenerateContent)
        }
        _ => None,
    }
}

/// Serialize UI model catalog entries (`model`, `supported_reasoning_efforts`,
/// `default_reasoning_effort`) from live discovery or static provider catalogs.
pub(crate) fn catalog_entries_for_config(
    config: &Config,
    published: Option<&PublishedCatalog>,
) -> Result<Vec<serde_json::Value>> {
    if let Some(published) = with_catalog_fallback(config.llm_provider, published) {
        if let Some(engine_catalog) = &published.engine_catalog
            && let Some(provider) = published_engine_catalog_provider(config.llm_provider)
        {
            let entries = serialize_engine_catalog_entries(engine_catalog, provider);
            ensure!(!entries.is_empty(), "model catalog unavailable");
            return Ok(entries);
        }
        let entries: Vec<_> = published
            .models
            .iter()
            .map(|entry| {
                let mut obj = serde_json::json!({
                    "model": entry.slug,
                    "supported_reasoning_efforts": entry.supported_reasoning_efforts,
                    "default_reasoning_effort": entry.default_reasoning_effort,
                });
                if let Some(driver) = entry.driver {
                    obj["driver"] = serde_json::Value::String(driver.as_str().to_string());
                }
                obj
            })
            .collect();
        ensure!(!entries.is_empty(), "model catalog unavailable");
        return Ok(entries);
    }

    if config.llm_provider == LlmProvider::AnthropicMessages {
        let entries: Vec<_> = anthropic_static_models()
            .into_iter()
            .map(|entry| {
                serde_json::json!({
                    "model": entry.slug,
                    "supported_reasoning_efforts": entry.supported_reasoning_efforts,
                    "default_reasoning_effort": entry.default_reasoning_effort,
                })
            })
            .collect();
        return Ok(entries);
    }

    let provider = config
        .effective_model_info()
        .map(|info| info.provider)
        .or_else(|| static_model_catalog_provider(config.llm_provider))
        .context("model catalog unavailable")?;
    let catalog = config.resolved_model_catalog();
    let mut entries = Vec::new();
    let active_model = config.effective_model().trim();
    if config.llm_provider == LlmProvider::OpenAiChatCompletionsCompatible
        && !active_model.is_empty()
        && catalog.find_model_info(provider, active_model).is_none()
    {
        entries.push(serde_json::json!({
            "model": active_model,
            "supported_reasoning_efforts": [],
            "default_reasoning_effort": null,
        }));
    }
    entries.extend(serialize_engine_catalog_entries(catalog, provider));
    ensure!(!entries.is_empty(), "model catalog unavailable");
    Ok(entries)
}

fn serialize_engine_catalog_entries(
    catalog: &ModelCatalog,
    provider: ModelCatalogProvider,
) -> Vec<serde_json::Value> {
    catalog
        .supported_model_slugs(provider)
        .into_iter()
        .filter_map(|slug| {
            catalog.find_model_info(provider, slug).map(|entry| {
                serde_json::json!({
                    "model": entry.slug,
                    "supported_reasoning_efforts": entry.supported_reasoning_efforts,
                    "default_reasoning_effort": entry.default_reasoning_effort,
                })
            })
        })
        .collect()
}

/// Apply catalog metadata for the provider and model already selected in `config`.
pub(super) fn apply_published_catalog_to_config(
    config: &mut Config,
    published: Option<&PublishedCatalog>,
) -> Result<()> {
    if let Some(catalog) = published.and_then(|catalog| catalog.engine_catalog.as_ref()) {
        config.set_model_catalog(Arc::clone(catalog));
    }
    if config.llm_provider == LlmProvider::GoogleGeminiGenerateContent
        && config.effective_model_info().is_none()
        && alan_llm::gemini_catalog::is_valid_gemini_publisher_slug(config.effective_model())
    {
        let inferred =
            alan_llm::gemini_catalog::infer_gemini_provider_model(config.effective_model());
        let updated_catalog = config
            .resolved_model_catalog()
            .with_google_gemini_model(inferred)?;
        config.set_model_catalog(Arc::new(updated_catalog));
    }
    if let Some(published) = published {
        config.apply_discovered_window(&published.models);
    }
    Ok(())
}

/// Check whether `requested_model` is authorized by either the engine catalog,
/// Connection-owned live/static catalogs, or explicit official `gemini-*` Vertex slugs.
pub(crate) fn is_model_authorized(
    config: &Config,
    requested_model: &str,
    published: Option<&PublishedCatalog>,
) -> bool {
    if config.effective_model_info().is_some() {
        return true;
    }
    if let Some(published) = published
        && published.models.iter().any(|m| m.slug == requested_model)
    {
        return true;
    }
    if config.llm_provider == LlmProvider::GoogleGeminiGenerateContent
        && alan_llm::gemini_catalog::is_valid_gemini_publisher_slug(requested_model)
    {
        return true;
    }
    if config.llm_provider == LlmProvider::AnthropicMessages {
        return anthropic_static_models()
            .iter()
            .any(|m| m.slug == requested_model);
    }
    false
}
