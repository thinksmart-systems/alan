//! Account/pool projection into `/mnt/llm` (ADR-0064 §5, Slice 4.2/4.3).

use std::collections::BTreeMap;

use alan_agent_engine::LlmProvider as ProviderId;
use alan_llm::routing::ProviderPreset;

use super::*;

/// Project one ready profile as both the legacy `connections/<name>` callable
/// and the canonical `accounts/<name>/call/<model>` account surface.
///
/// Runtime roles (`/mnt/llm/{default,system1,system2}`) re-root at the account
/// call path, so an account must exist for a role bind to resolve. Both
/// surfaces share one provider through `ReusableLlmClient`, so the Host
/// credential is resolved once per published profile.
pub(super) fn project_account(
    llmfs: &alan_llmfs::LlmFs,
    profile_id: &str,
    profile: &ConnectionProfile,
    settings: &BTreeMap<String, String>,
    client: LlmClient,
) {
    let model = settings.get("model").cloned().unwrap_or_default();
    let credential_ref = profile.credential_id.clone().unwrap_or_default();
    let provider = profile.provider;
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
    let preset = preset_for_provider(provider);
    llmfs.register_account(
        profile_id,
        preset,
        preset.map(ProviderPreset::preferred_driver),
        settings.get("base_url").cloned(),
        Some(credential_ref).filter(|value| !value.is_empty()),
        vec![(
            model,
            Box::new(super::ConnectionLlmProvider {
                client: reusable.client(),
            }) as Box<dyn alan_llm::LlmProvider>,
        )],
    );
}

/// Map a Connection provider to its first-party preset, if one exists.
///
/// `magpie` is retired and maps to `None`; a Protocol-driver-only provider
/// (Anthropic) has no preset and keeps account metadata at `Unknown`.
pub(super) fn preset_for_provider(provider: ProviderId) -> Option<ProviderPreset> {
    match provider {
        ProviderId::OpenAiResponses
        | ProviderId::OpenAiChatCompletions
        | ProviderId::OpenAiChatCompletionsCompatible => Some(ProviderPreset::OpenAi),
        ProviderId::Chatgpt => Some(ProviderPreset::Chatgpt),
        ProviderId::GoogleGeminiGenerateContent => Some(ProviderPreset::VertexGemini),
        ProviderId::OpenRouter => Some(ProviderPreset::OpenRouter),
        ProviderId::TypesafeEvaluation => Some(ProviderPreset::Typesafe),
        ProviderId::AnthropicMessages | ProviderId::Magpie => None,
    }
}

impl ConnectionService {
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
                .map(|candidate| alan_llmfs::Candidate::new(candidate.account, candidate.model))
                .collect();
            registry.llmfs.register_pool(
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
