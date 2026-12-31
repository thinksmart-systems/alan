//! Account/pool projection into `/mnt/llm` (ADR-0065 §5, Slice 4.2/4.3).

use std::collections::BTreeMap;

use alan_agent_engine::LlmProvider as ProviderId;
use alan_llm::routing::{ProtocolDriver, ProviderPreset};

use super::*;

/// Project one ready profile as both the legacy `connections/<name>` callable
/// and the canonical `accounts/<name>/call/<model>` account surface.
///
/// Runtime roles (`/mnt/llm/{default,system1,system2}`) re-root at the account
/// call path, so an account must exist for a role bind to resolve. Both
/// surfaces share one provider through `ReusableLlmClient`, so the Host
/// credential is resolved once per published profile.
pub(super) fn fallback_model_for_provider(provider: ProviderId) -> String {
    let config = alan_agent_engine::Config {
        llm_provider: provider,
        ..Default::default()
    };
    config.effective_model().to_string()
}

pub(super) fn project_account(
    llmfs: &alan_llmfs::LlmFs,
    profile_id: &str,
    profile: &ConnectionProfile,
    settings: &BTreeMap<String, String>,
    client: LlmClient,
) {
    let provider = profile.provider;
    let model = settings
        .get("model")
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| fallback_model_for_provider(provider));
    let credential_ref = profile.credential_id.clone().unwrap_or_default();
    let reusable = client.into_reusable();
    llmfs.register_connection_profile(
        profile_id,
        alan_llmfs::ConnectionProfile::new(
            provider.as_str(),
            model.clone(),
            credential_ref.clone(),
        ),
        Box::new(super::ConnectionLlmProvider {
            client: reusable.client(),
        }),
    );
    let preset = account_preset(provider, settings);
    let initial_models = if model.is_empty() {
        Vec::new()
    } else {
        vec![(
            model,
            Box::new(super::ConnectionLlmProvider {
                client: reusable.client(),
            }) as Box<dyn alan_llm::LlmProvider>,
        )]
    };
    llmfs.register_account(
        profile_id,
        preset,
        Some(driver_for_provider(provider)),
        settings
            .get("base_url")
            .and_then(|url| alan_llmfs::sanitized_base_url(url)),
        Some(credential_ref).filter(|value| !value.is_empty()),
        initial_models,
    );
}

pub(super) fn account_preset(
    provider: ProviderId,
    settings: &BTreeMap<String, String>,
) -> Option<ProviderPreset> {
    settings
        .get("preset")
        .and_then(|name| ProviderPreset::from_name(name))
        .or_else(|| preset_for_provider(provider))
}

pub(crate) fn driver_for_provider(provider: ProviderId) -> ProtocolDriver {
    match provider {
        ProviderId::OpenAiResponses | ProviderId::Chatgpt => ProtocolDriver::OpenAiResponses,
        ProviderId::OpenAiChatCompletions
        | ProviderId::OpenAiChatCompletionsCompatible
        | ProviderId::OpenRouter => ProtocolDriver::OpenAiChat,
        ProviderId::GoogleGeminiGenerateContent => ProtocolDriver::GeminiGenerateContent,
        ProviderId::TypesafeEvaluation => ProtocolDriver::DecisionsNative,
        ProviderId::AnthropicMessages => ProtocolDriver::AnthropicMessages,
    }
}

/// Build a non-owning passive quota signal sink targeting `account_id` in `llmfs`.
///
/// Uses a `Weak<LlmFs>` so provider callables never create a reference cycle with `LlmFs`.
pub(crate) fn make_quota_sink(
    llmfs: &Arc<alan_llmfs::LlmFs>,
    account_id: &str,
) -> alan_llm::quota::QuotaSignalSink {
    let weak = Arc::downgrade(llmfs);
    let account = account_id.to_string();
    Arc::new(move |signal| {
        if let Some(llmfs) = weak.upgrade() {
            llmfs.merge_passive_quota(&account, signal);
        }
    })
}

pub(super) fn project_models<'a>(
    registry: &CallableRegistry,
    connections: &ConnectionsFile,
    profile_id: &str,
    models: impl IntoIterator<Item = &'a str>,
    published: Option<&catalog::PublishedCatalog>,
) {
    for model in models {
        if !connections.profiles.contains_key(profile_id) {
            return;
        }
        let routed = super::model_driver::connections_for_model_driver(
            connections,
            profile_id,
            model,
            published,
        );
        let sink = make_quota_sink(&registry.llmfs, profile_id);
        if let Ok(client) = registry.factory.create_with_quota_sink(
            &registry.base_config,
            Some(profile_id),
            &routed,
            Some(sink),
        ) {
            registry.llmfs.add_account_model(
                profile_id,
                model,
                Box::new(ConnectionLlmProvider { client }),
            );
        }
    }
}

/// Map a Connection provider to its first-party preset, if one exists.
///
/// A Protocol-driver-only provider (Anthropic) has no preset and keeps account
/// metadata at `Unknown`.
pub(super) fn preset_for_provider(provider: ProviderId) -> Option<ProviderPreset> {
    match provider {
        ProviderId::OpenAiResponses
        | ProviderId::OpenAiChatCompletions
        | ProviderId::OpenAiChatCompletionsCompatible => Some(ProviderPreset::OpenAi),
        ProviderId::Chatgpt => Some(ProviderPreset::Chatgpt),
        ProviderId::GoogleGeminiGenerateContent => Some(ProviderPreset::VertexGemini),
        ProviderId::OpenRouter => Some(ProviderPreset::OpenRouter),
        ProviderId::TypesafeEvaluation => Some(ProviderPreset::Typesafe),
        ProviderId::AnthropicMessages => None,
    }
}

impl ConnectionService {
    pub(super) async fn refresh_callables(&self) {
        self.refresh_callables_with_active_retry(None).await;
    }

    pub(super) async fn refresh_callables_with_active_retry(
        &self,
        active_retry_profile: Option<&str>,
    ) {
        let mut callables = self.callables.lock().await;
        let (connections, pending_profiles, native_status) = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                state.connections.clone(),
                state
                    .requests
                    .values()
                    .map(|request| request.profile_id.clone())
                    .collect::<BTreeSet<_>>(),
                state.native_status.clone(),
            )
        };

        let packages = self.package_service();
        let mut validation = BTreeMap::new();
        let mut ready_profiles = BTreeMap::new();
        for (profile_id, profile) in &connections.profiles {
            let status = if pending_profiles.contains(profile_id) {
                "pending"
            } else if provider_packages::validate_provider_package_for_profile(
                packages.as_deref(),
                profile,
            )
            .is_err()
            {
                "unavailable"
            } else {
                match native_status.get(profile_id).map(String::as_str) {
                    Some("logged_out") => "logged_out",
                    Some("failed" | "unavailable") => "unavailable",
                    _ => {
                        ready_profiles.insert(profile_id.clone(), profile.clone());
                        "unavailable"
                    }
                }
            };
            validation.insert(profile_id.clone(), status.to_string());
        }

        let Some(registry) = callables.as_mut() else {
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .validation = validation;
            return;
        };

        let stale_profiles = registry
            .published_profiles
            .iter()
            .filter_map(|(profile_id, published)| {
                (ready_profiles.get(profile_id) != Some(published)).then_some(profile_id.clone())
            })
            .collect::<Vec<_>>();
        for profile_id in stale_profiles {
            registry.llmfs.unregister_connection(&profile_id).await;
            registry.llmfs.unregister_account(&profile_id);
            registry.published_profiles.remove(&profile_id);
            registry.published_catalogs.remove(&profile_id);
            registry.published_accounts.remove(&profile_id);
        }

        let stale_fallbacks = registry
            .published_fallbacks
            .iter()
            .filter(|name| connections.profiles.contains_key(*name))
            .cloned()
            .collect::<Vec<_>>();
        for name in stale_fallbacks {
            registry.llmfs.unregister_connection(&name).await;
            registry.published_fallbacks.remove(&name);
        }

        let disk_cache = self
            .metadata_path
            .as_deref()
            .map(catalog_cache::load_cache_file);
        let mut catalog_requests = Vec::new();
        for (profile_id, profile) in ready_profiles {
            let provider_kind = profile.provider;
            let already_published = registry.published_profiles.get(&profile_id) == Some(&profile);
            let needs_catalog = !registry.published_catalogs.contains_key(&profile_id)
                && catalog::supports_live_catalog_for_profile(
                    &connections,
                    &profile_id,
                    provider_kind,
                );
            if !already_published {
                let hydrated = provider_packages::hydrate_connections_with_package_defaults(
                    packages.as_deref(),
                    &connections,
                    &profile_id,
                );
                let active_model = hydrated.profiles[&profile_id]
                    .settings
                    .get("model")
                    .map(String::as_str)
                    .unwrap_or_default();
                let cached_for_driver = disk_cache.as_ref().and_then(|cache| {
                    let models = cache.lookup_models_for_profile(&profile_id, &profile)?;
                    let models = super::model_driver::filter_supported_models(
                        &connections,
                        &profile_id,
                        models,
                    );
                    build_published_catalog(
                        provider_kind,
                        registry.base_config.resolved_model_catalog(),
                        models,
                    )
                });
                let routed_initial = super::model_driver::connections_for_model_driver(
                    &hydrated,
                    &profile_id,
                    active_model,
                    cached_for_driver.as_ref(),
                );
                let sink = make_quota_sink(&registry.llmfs, &profile_id);
                let client = match registry.bootstrap.take() {
                    Some((name, client)) if name == profile_id => client,
                    Some(bootstrap) => {
                        registry.bootstrap = Some(bootstrap);
                        match registry.factory.create_with_quota_sink(
                            &registry.base_config,
                            Some(&profile_id),
                            &routed_initial,
                            Some(sink),
                        ) {
                            Ok(client) => client,
                            Err(_) => continue,
                        }
                    }
                    None => match registry.factory.create_with_quota_sink(
                        &registry.base_config,
                        Some(&profile_id),
                        &routed_initial,
                        Some(sink),
                    ) {
                        Ok(client) => client,
                        Err(_) => continue,
                    },
                };
                if let Some(account) = client.account_identity() {
                    registry
                        .published_accounts
                        .insert(profile_id.clone(), account.into());
                }
                let settings = crate::connection_profile::normalize_profile_settings(
                    profile.provider,
                    &hydrated.profiles[&profile_id].settings,
                );
                // Project both the legacy `connections/<id>` callable and the
                // canonical `accounts/<id>/call/<model>` account that runtime
                // roles bind onto.
                project_account(&registry.llmfs, &profile_id, &profile, &settings, client);
                let roles = self.role_bindings();
                let role_models: Vec<String> = [
                    roles.default.as_ref(),
                    roles.system1.as_ref(),
                    roles.system2.as_ref(),
                ]
                .into_iter()
                .flatten()
                .filter_map(|role| {
                    let rest = role.target.strip_prefix("accounts/")?;
                    let (account, encoded) = rest.split_once("/call/")?;
                    (account == profile_id).then(|| alan_llmfs::decode_model_id(encoded))
                })
                .filter(|model| !model.is_empty())
                .collect();
                if !role_models.is_empty() {
                    project_models(
                        registry,
                        &hydrated,
                        &profile_id,
                        role_models.iter().map(String::as_str),
                        cached_for_driver.as_ref(),
                    );
                }
                if let Ok(Some(export)) = provider_packages::validate_provider_package_for_profile(
                    packages.as_deref(),
                    &profile,
                ) {
                    project_models(
                        registry,
                        &hydrated,
                        &profile_id,
                        export.models.iter().map(String::as_str),
                        None,
                    );
                }
                registry
                    .published_profiles
                    .insert(profile_id.clone(), profile.clone());
            }
            if needs_catalog {
                let cached = disk_cache.as_ref().and_then(|cache| {
                    let account = registry
                        .published_accounts
                        .get(&profile_id)
                        .map(String::as_str);
                    let models = cache.lookup(&profile_id, &profile, account)?;
                    let models = super::model_driver::filter_supported_models(
                        &connections,
                        &profile_id,
                        models,
                    );
                    build_published_catalog(
                        provider_kind,
                        registry.base_config.resolved_model_catalog(),
                        models,
                    )
                });
                if let Some(cached_pub) = &cached {
                    let hydrated = provider_packages::hydrate_connections_with_package_defaults(
                        packages.as_deref(),
                        &connections,
                        &profile_id,
                    );
                    project_models(
                        registry,
                        &hydrated,
                        &profile_id,
                        cached_pub.models.iter().map(|model| model.slug.as_str()),
                        Some(cached_pub),
                    );

                    registry
                        .llmfs
                        .set_connection_models(&profile_id, cached_pub.models.clone());
                }
                let publication = CatalogSlot::new(cached);
                registry
                    .published_catalogs
                    .insert(profile_id.clone(), publication.clone());
                catalog_requests.push((profile_id.clone(), provider_kind, publication));
            }
            validation.insert(profile_id, "ready".to_string());
        }

        let default_profile = connections
            .default_profile
            .as_ref()
            .filter(|profile_id| {
                registry
                    .published_profiles
                    .contains_key(profile_id.as_str())
            })
            .cloned();
        if registry.published_default != default_profile {
            if registry.published_fallbacks.remove("default")
                || registry.published_default.take().is_some()
            {
                registry.llmfs.unregister_connection("default").await;
            }
            if let Some(profile_id) = default_profile {
                match registry
                    .llmfs
                    .register_connection_alias("default", &profile_id)
                {
                    Ok(()) => registry.published_default = Some(profile_id),
                    Err(err) => {
                        tracing::error!(
                            profile = %profile_id,
                            ?err,
                            "failed to register default connection alias"
                        );
                    }
                }
            }
        }

        if registry
            .bootstrap
            .as_ref()
            .is_some_and(|(name, _)| !connections.profiles.contains_key(name))
            && registry.published_default.is_none()
            && let Some((name, client)) = registry.bootstrap.take()
        {
            registry
                .llmfs
                .register_connection(&name, Box::new(ConnectionLlmProvider { client }));
            registry.published_fallbacks.insert(name);
        }
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .validation = validation;
        drop(callables);
        self.project_pools().await;
        for (profile_id, provider_kind, publication) in catalog_requests {
            let allow_auth_refresh = active_retry_profile == Some(profile_id.as_str());
            self.spawn_catalog_discovery(
                profile_id,
                provider_kind,
                publication,
                allow_auth_refresh,
            );
        }
    }

    /// Project `pools/<id>.toml` registrations into `/mnt/llm/pools/<id>`.
    ///
    /// Pools persist strategy, candidates, and the explicit cross-model fallback
    /// flag; this is the read side consumed by `PoolRouter` at routing time.
    pub(super) async fn project_pools(&self) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        let Ok(pools) = store.read_pools() else {
            return;
        };
        let mut callables = self.callables.lock().await;
        let Some(registry) = callables.as_mut() else {
            return;
        };
        let mut live = std::collections::BTreeSet::new();
        for (id, pool) in pools {
            let strategy = alan_llmfs::PoolStrategy::from_name(&pool.strategy)
                .unwrap_or(alan_llmfs::PoolStrategy::Ordered);
            let candidates = pool
                .candidates
                .into_iter()
                .map(|candidate| {
                    alan_llmfs::Candidate::new(candidate.account, candidate.model)
                        .with_reasoning_effort(candidate.reasoning_effort)
                })
                .collect();
            registry.llmfs.refresh_pool(
                &id,
                alan_llmfs::PoolRules::new(strategy, candidates)
                    .with_cross_model_fallback(pool.cross_model_fallback),
            );
            live.insert(id);
        }
        // Withdraw pools removed from `pools/<id>.toml`.
        let stale = registry
            .published_pools
            .difference(&live)
            .cloned()
            .collect::<Vec<_>>();
        for id in stale {
            registry.llmfs.unregister_pool(&id);
            registry.published_pools.remove(&id);
        }
        registry.published_pools = live;
    }
}
