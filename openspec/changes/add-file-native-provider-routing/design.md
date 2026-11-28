# Design: File-Native Provider Accounts, Quotas, and Routing

## Context

This change implements [ADR-0064](../../../docs/adr/0064-file-native-provider-accounts-quotas-and-routing.md),
amending [ADR-0061](../../../docs/adr/0061-terminal-native-os-boundary-quartermaster-and-first-party-providers.md) Section 4
while preserving [ADR-0024](../../../docs/adr/0024-plan9-kernel-model.md) (namespace = capability),
[ADR-0051](../../../docs/adr/0051-connection-service-owns-profiles-host-adapters-own-secrets.md) (Host owns secrets),
[ADR-0055](../../../docs/adr/0055-agent-machine-composes-typed-capabilities.md), and
[ADR-0063](../../../docs/adr/0063-actor-fileserver-multi-writer-and-event-supervision.md).

```text
  AgentEngine / smart_approval.rs
        │  opens /mnt/llm/{default,system1,system2}/{clone,decide,evaluate}
        ▼
  alan-kernel (Per-process Namespace bind)
        │  binds role -> /mnt/llm/accounts/<acc>/call/<model>  OR  /mnt/llm/pools/<pool>
        ▼
  alan-llmfs (/srv/llm -> /mnt/llm)
        ├── drivers/<driver>/{capabilities,status}
        ├── accounts/<account>/{info,models,quota,cooldown,ctl,call/<model>/...}
        ├── pools/<pool>/{rules,status,affinity,ctl,clone,decide,evaluate,capabilities,meter,g<n>/...}
        ├── events (FileKind::Stream)  &  ctl
        │
        ├── PoolRouter (ordered | quota_aware | calibrated_first)
        ├── CooldownTable & AffinityTable
        └── QuotaRefresher ──► alan-llm QuotaProbe ──► Host AuthStore v2 / SecretStore (never in /mnt/llm)
```

## Goals / Non-Goals

### Goals
- Completely retire `magpie` across `crates/auth`, `crates/llm`, `crates/llmfs`, `crates/service-manager`, `crates/os-host`, `crates/alan`, `crates/tui`, `Cargo.toml`, and docs.
- Separate pure protocol drivers from first-party `ProviderPreset` definitions and first-party subscription/API presets (`openai`, `chatgpt`, `vertex_gemini`, `openrouter`, `typesafe`, `commandcode`, `opencode_go`, `opencode_zen`, `deepseek`).
- Support multiple OAuth accounts per vendor (`AuthStore` v2 keyed by `credential_id`) alongside `SecretStore` API keys without exposing secrets in `/mnt/llm` or System Store.
- Expose a clean Everything-is-a-File `/mnt/llm` tree with duck-typed callable Connections at both `accounts/<account>/call/<model>` and `pools/<pool>`, inspectable `status`/`quota`/`cooldown`/`affinity`/`rules`, writable `ctl`, and `events` stream.
- Project runtime roles (`default`, `system1`, `system2`) strictly via per-process namespace `bind` into `/mnt/llm/{default,system1,system2}`.
- Migrate `<system-store>/connections.toml` once into `<system-store>/connections/{accounts/<id>.toml,pools/<id>.toml,roles.toml,runtime/{quotas.json,cooldowns.json}}`.

### Non-Goals
- No secret bytes, OAuth tokens, or refresh tokens in `/mnt/llm` or `<system-store>/connections/`.
- No synthetic zero balances or guessed quota limits when an upstream `QuotaProbe` does not return a metric.
- No automatic cross-model fallback unless explicitly configured in `pools/<pool>/rules`.
- No retries after mid-stream output begins, nor on `BadRequest`, `MalformedDecisionResponse`, `Cancelled`, or `TimedOut`.

## Design Decisions

### 1. Multi-Account Credentials (`crates/auth`, `crates/os-host`)
- `AuthStore` v2 in `crates/auth/src/storage.rs` replaces singleton `chatgpt: Option<StoredChatgptAuth>` and `google: Option<StoredGoogleAuth>` with `chatgpt_accounts: BTreeMap<String, StoredChatgptAuth>` and `google_accounts: BTreeMap<String, StoredGoogleAuth>` keyed by `credential_id`.
- Deserializing v1 `auth.json` automatically migrates singleton entries into the `BTreeMap` under canonical IDs (`"chatgpt"`, `"google"`) and upgrades `version = 2` on next write.
- `crates/auth/src/magpie.rs` and its exports are deleted.
- `SecretStore` continues resolving API keys by `credential_id`; `ConnectionService` and `/mnt/llm/accounts/<acc>/info` hold only `credential_ref`.

### 2. Driver vs Preset Decoupling & Quota Probes (`crates/llm`)
- Define `ProtocolDriver`: `OpenAiResponses`, `OpenAiChat`, `AnthropicMessages`, `GeminiGenerateContent`, `DecisionsNative`.
- Define `ProviderPreset`: `OpenAi`, `Chatgpt`, `VertexGemini`, `OpenRouter`, `Typesafe`, `CommandCode`, `OpenCodeGo`, `OpenCodeZen`, `DeepSeek`. Each preset maps to one or more supported protocol drivers, canonical base URLs, default headers/auth injection, and optional `QuotaProbe`.
- Endpoint/probe specifics:
  - `opencode_go`: OpenAI `https://opencode.ai/zen/go/v1`, Anthropic `/zen/go`, Gemini `/inference/go/v1`; `QuotaProbe` calls `GET https://opencode.ai/zen/go/v1/usage`.
  - `opencode_zen`: OpenAI `https://opencode.ai/zen/v1`, Anthropic `/zen`; supports `public` free key, paid API key, and native decisions; passive header/cooldown tracking.
  - `commandcode`: OpenAI `https://api.commandcode.ai/provider/v1`, Anthropic `/provider`, model discovery `/v1/models`; best-effort usage/credits probe that degrades silently on 404/unsupported to passive `400`/`402`/limit cooldown + local usage ledger. Pro/GOAT+ plans supply API access; the `$1` CLI-only Go plan is documented as ineligible for direct API calls.
  - `openrouter`: `GET https://openrouter.ai/api/v1/credits` mapped to `BalanceInfo`.
  - `deepseek`: `GET /user/balance` mapped to `BalanceInfo`.
  - `openai`, `chatgpt`, `vertex_gemini`, `typesafe`: passive rate-limit header inspection (`x-ratelimit-*`, `retry-after`) + cooldown updates.
- `ProviderFailureKind` classifies upstream errors into retryable pre-stream (`CreditExhausted`, `QuotaWindowExhausted`, `RateLimited`, `AuthFailed`, `UpstreamUnavailable`) vs non-retryable fail-closed (`BadRequest`, `MalformedDecisionResponse`, `Cancelled`, `TimedOut`, `MidStreamError`).
- `QuotaProbe` returns `AccountQuotaSnapshot { captured_at, windows: Vec<QuotaWindow>, balance: Option<BalanceInfo>, availability: QuotaAvailability }`, preserving `None`/`Unknown` whenever upstream data is absent.

### 3. File-Native `/mnt/llm` & Pool Routing (`crates/llmfs`)
- `LlmFs` exposes:
  - `/mnt/llm/drivers/<driver>/{capabilities,status}`
  - `/mnt/llm/accounts/<account>/{info,models,quota,cooldown,ctl,call/<model>/...}`
  - `/mnt/llm/pools/<pool>/{rules,status,affinity,ctl,clone,decide,evaluate,capabilities,meter,g<n>/...}`
  - `/mnt/llm/events` (`FileKind::Stream`) and `/mnt/llm/ctl`
- `PoolRouter` evaluates candidate list `(account, model)` per strategy:
  - `ordered`: deterministic list order skipping disabled/cooled-down accounts.
  - `quota_aware`: prioritizes healthy candidates with known available quota/balance and least recent pressure, falling back deterministically when quota is `Unknown`.
  - `calibrated_first`: for `decide`, prioritizes `CalibrationKind::Calibrated` candidates before `Uncalibrated` candidates while respecting cooldowns and health.
- `AffinityTable` keeps sticky session/account affinity unless cleared (`ctl`: `clear-affinity`), pinned (`pin <account>`), or superseded by cooldown.
- **Pre-stream failover & cross-model provenance**:
  - When a candidate fails pre-stream with a retryable `ProviderFailureKind`, `PoolRouter` records its cooldown in `CooldownTable`, emits a `cooldown` + `fallback` event to `/mnt/llm/events`, and tries the next eligible candidate.
  - Same-model failover is transparent pre-stream.
  - Cross-model fallback runs ONLY when explicitly allowed by `pools/<pool>/rules`, emits a visible fallback event/notice, and stamps terminal/status provenance (`actual_account`, `actual_provider`, `actual_model`, `calibration`).
  - Once streaming starts (or on `BadRequest`, `MalformedDecisionResponse`, `Cancelled`, `TimedOut`), the operation fails closed with zero retries.

### 4. Directory-Backed System Store, Refresh & Namespace `bind` (`crates/service-manager`, `crates/os-host`)
- `<system-store>/connections/` holds `accounts/<id>.toml`, `pools/<id>.toml`, `roles.toml`, and `runtime/{quotas.json,cooldowns.json}`.
- Startup performs atomic one-shot migration from legacy `connections.toml`, preserving Host credential references and removing/archiving `connections.toml` only after validating the directory store.
- `ConnectionService` owns `QuotaRefresher` (periodic + `ctl`-triggered) and projects account/pool state into `LlmFs`.
- `boot.rs` / `agent_runtime.rs` / `embed/` project roles (`default`, `system1`, `system2`) into each Process namespace via `bind` onto `/mnt/llm/{default,system1,system2}` (omitting `bind` to withhold a role capability).

### 5. Engine, CLI & TUI (`crates/agent-engine`, `crates/alan`, `crates/tui`)
- `smart_approval.rs` drops profile/fallback resolution and calls `/mnt/llm/system1/decide` directly (plus `/mnt/llm/system1/capabilities` or returned `calibration`), failing closed if `/mnt/llm/system1` is unbound or errors.
- `crates/alan` adds `alan account`, `alan pool`, and `alan role` subcommands for managing multi-account credentials, routing pools, quotas, cooldowns, pins, and role bindings.
- `crates/tui` surfaces active account/pool, quota/cooldown hints, and actual failover provenance (`actual_account` / `actual_model` / `calibration`) in the status bar and `/model` UI.

## Risks / Rollback

- **Incremental crate landing**: Removing `provider-magpie` in `crates/llm` (`F1-10`) before downstream crates (`F1-12`/`F1-13`) stop referencing it could break workspace `cargo check`; `F1-10` must either remove downstream `magpie` imports simultaneously or keep workspace compilation clean across slices until `F1-13` deletes the `provider-magpie` feature flag cleanly.
- **Module size discipline**: Existing large files (`crates/llm/src/factory.rs` 867 lines, `crates/service-manager/src/connection.rs` 974 lines, `crates/agent-engine/src/runtime/smart_approval.rs` 915 lines) must be decomposed into focused submodules (`< 1000` lines each) rather than appended past limits.
- **Provider probe drift**: Upstream quota APIs (`commandcode`, `opencode_go`) may evolve or return partial fields; degrading silently to `Unknown` + passive cooldown ensures routing never blocks on probe failures.
