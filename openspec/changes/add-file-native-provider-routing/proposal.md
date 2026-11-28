# Proposal

## Why

Alan's provider, account, and routing layers currently couple protocol wire drivers to vendor identity, retain `magpie` as a first-party local-router special case, restrict `AuthStore` OAuth logins to single global slots per vendor, persist all Connection metadata in one monolithic `connections.toml`, and lack file-native multi-account pools, quota/cooldown visibility, and role namespace bindings under `/mnt/llm`. As a result, `smart_approval.rs` duplicates fallback and retry logic above the file-server boundary instead of consuming a single bound `/mnt/llm/system1` capability, and users cannot pool multiple subscription/API accounts (`opencode_go`, `opencode_zen`, `commandcode`, `openrouter`, `deepseek`, `chatgpt`, `openai`, `vertex_gemini`, `typesafe`) with honest quota tracking and safe pre-stream failover.

## What Changes

- **Retire `magpie` and decouple drivers from presets**: Completely remove `magpie` (`crates/llm/src/magpie*`, `crates/auth/src/magpie.rs`, `provider-magpie` Cargo feature, Magpie profiles/descriptors/CLI/docs) per ADR-0064 amending ADR-0061 Section 4. Separate pure wire protocol drivers (`openai_responses`, `openai_chat`, `anthropic_messages`, `gemini_generate_content`, `decisions_native`) from built-in `ProviderPreset` definitions (`openai`, `chatgpt`, `vertex_gemini`, `openrouter`, `typesafe`, `commandcode`, `opencode_go`, `opencode_zen`, `deepseek`).
- **Multi-account Host credentials (`crates/auth`, `crates/os-host`)**: Upgrade `AuthStore` to v2 indexing OAuth grants (`chatgpt`, `google`) by `credential_id` (`BTreeMap<String, ...>`) with automatic v1-to-v2 migration while keeping `SecretStore` API keys and all secret material strictly behind the Host boundary.
- **Honest quota probes and failure classification (`crates/llm`)**: Add `ProviderFailureKind`, `QuotaProbe`, `AccountQuotaSnapshot`, `QuotaWindow`, and `BalanceInfo` (`None`/`Unknown` when unavailable) with active probes for OpenCode Go, OpenRouter, DeepSeek, and best-effort Command Code alongside passive header/cooldown tracking for OpenCode Zen, ChatGPT, OpenAI, Vertex, and TypeSafe.
- **Everything-is-a-File `/mnt/llm` tree & pool routing (`crates/llmfs`)**: Replace `/mnt/llm/{providers,connections}` with `/mnt/llm/drivers/<driver>`, `/mnt/llm/accounts/<account>/{info,models,quota,cooldown,ctl,call/<model>}`, `/mnt/llm/pools/<pool>/{rules,status,affinity,ctl,clone,decide,evaluate,capabilities,meter,g<n>/...}`, `/mnt/llm/events`, and `/mnt/llm/ctl`. Implement `CooldownTable`, `AffinityTable`, and `PoolRouter` (`ordered`, `quota_aware`, `calibrated_first`) with transparent pre-stream same-model failover, explicit-only cross-model fallback with provenance, and fail-closed handling on mid-stream/semantic/timeout errors.
- **Directory-backed System Store & role namespace `bind` (`crates/service-manager`, `crates/os-host`)**: Persist non-secret metadata under `<system-store>/connections/{accounts/<id>.toml,pools/<id>.toml,roles.toml,runtime/{quotas.json,cooldowns.json}}` with automatic one-shot migration from v1 `connections.toml`, run `QuotaRefresher`, and bind `/mnt/llm/{default,system1,system2}` into Process namespaces per ADR-0024 D6.
- **Runtime, CLI, and TUI integration (`crates/agent-engine`, `crates/alan`, `crates/tui`)**: Simplify `smart_approval.rs` to consume `/mnt/llm/system1`, add `alan account`, `alan pool`, and `alan role` commands, and surface pool/account/provenance state in the TUI status bar and `/model` view.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `provider-connection-contract`: Retire `magpie`, decouple protocol drivers from `ProviderPreset`s, upgrade credential/metadata separation to multi-account directory-backed System Store with one-shot v1 migration, add quota/failure contracts, and record pool/role provenance.
- `llm-file-server`: Serve `/mnt/llm/{drivers,accounts,pools,events,ctl}`, duck-typed `call/<model>` and `pools/<pool>` Connections, `PoolRouter` strategies, `CooldownTable`/`AffinityTable`, pre-stream failover vs fail-closed semantics, and `/mnt/llm/{default,system1,system2}` role bindings.
- `connection-service`: Manage directory-backed account/pool/role metadata, v1 `connections.toml` migration, `QuotaRefresher`, and per-process namespace `bind` plans while keeping Engine strictly mount-only.
- `openrouter-provider-adapter`: Align `openrouter` as a `ProviderPreset` and add `GET /api/v1/credits` quota probing.
- `autonomous-review-mode`: Route System 1 review through the bound `/mnt/llm/system1` capability, preserve actual account/provider/model/calibration provenance, and keep fail-closed semantics.
- `auto-approve-policy`: Evaluate `ConfinedSmart` escalations through `/mnt/llm/system1/decide`, honor actual returned calibration provenance, and fail closed when `/mnt/llm/system1` is unbound or errors.

## Impact

- Amends ADR-0061 Section 4 via [ADR-0064](../../../docs/adr/0064-file-native-provider-accounts-quotas-and-routing.md).
- Eliminates all `magpie` code, Cargo features, descriptors, and docs while keeping external protocols supported via `q` provider packages or compatible presets.
- Gives Agent Processes uniform file-native access to single accounts and multi-account failover pools via `/mnt/llm/{default,system1,system2}` without leaking secrets or inventing quota metrics.
