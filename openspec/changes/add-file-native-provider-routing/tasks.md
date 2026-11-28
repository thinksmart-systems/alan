# Tasks

Implementation is organized into five sequential slices (`F1-09` through `F1-13`) under
[ADR-0064](../../../docs/adr/0064-file-native-provider-accounts-quotas-and-routing.md).
Every new or refactored `.rs` file MUST stay strictly under 1000 lines.

## Slice 1 (`F1-09`, `crates/auth`): Multi-Account `AuthStore` v2 & Magpie Auth Removal

- [x] 1.1 Upgrade `AuthStore` (`crates/auth/src/storage.rs`) to v2 indexing `StoredChatgptAuth` and `StoredGoogleAuth` by `credential_id` (`BTreeMap<String, ...>`) with automatic one-shot v1-to-v2 migration and multi-account lookup/upsert/remove helpers.
- [x] 1.2 Remove `crates/auth/src/magpie.rs` and its `crates/auth/src/lib.rs` exports; audit and update Host/service-manager/CLI callers for `credential_id`-scoped OAuth lookups.
- [x] 1.3 Add `crates/auth` unit tests covering v1-to-v2 migration, multi-account ChatGPT/Google isolation, token refresh per `credential_id`, and absence of secret leaks in metadata projections.

## Slice 2 (`F1-10`, `crates/llm`): Driver/Preset Decoupling, Failure Taxonomy & `QuotaProbe`

- [x] 2.1 Decouple pure `ProtocolDriver` (`openai_responses`, `openai_chat`, `anthropic_messages`, `gemini_generate_content`, `decisions_native`) from `ProviderPreset` (`openai`, `chatgpt`, `vertex_gemini`, `openrouter`, `typesafe`, `commandcode`, `opencode_go`, `opencode_zen`, `deepseek`) in `crates/llm`.
- [x] 2.2 Remove `crates/llm/src/magpie.rs` and `crates/llm/src/magpie/` (preserving workspace compilation across downstream crates until Slice 5 removes the workspace `provider-magpie` feature gate).
- [x] 2.3 Add `ProviderFailureKind` taxonomy distinguishing retryable pre-stream failures (`CreditExhausted`, `QuotaWindowExhausted`, `RateLimited`, `AuthFailed`, `UpstreamUnavailable`) from fail-closed errors (`BadRequest`, `MalformedDecisionResponse`, `Cancelled`, `TimedOut`, `MidStreamError`).
- [x] 2.4 Define `QuotaProbe`, `AccountQuotaSnapshot`, `QuotaWindow`, and `BalanceInfo` (`None`/`Unknown` when unavailable, never invented zero) and implement probes for `opencode_go` (`GET https://opencode.ai/zen/go/v1/usage`), `openrouter` (`GET /api/v1/credits`), `deepseek` (`GET /user/balance`), best-effort `commandcode` (degrading silently to passive cooldown + local ledger; documenting Pro/GOAT+ vs `$1` CLI-only Go plan), and passive header/cooldown tracking for `opencode_zen`, `openai`, `chatgpt`, `vertex_gemini`, and `typesafe`.
- [x] 2.5 Add `crates/llm` unit and mock-HTTP tests covering preset-to-driver routing, `opencode_go`/`opencode_zen`/`commandcode`/`deepseek` wire formatting, `ProviderFailureKind` mapping, and `QuotaProbe` parsing + `Unknown` fallback.

## Slice 3 (`F1-11`, `crates/llmfs`): File-Native `/mnt/llm` Tree & `PoolRouter`

- [x] 3.1 Replace `/mnt/llm/{providers,connections}` in `crates/llmfs` with `/mnt/llm/drivers/<driver>/{capabilities,status}`, `/mnt/llm/accounts/<account>/{info,models,quota,cooldown,ctl,call/<model>/...}`, `/mnt/llm/pools/<pool>/{rules,status,affinity,ctl,clone,decide,evaluate,capabilities,meter,g<n>/...}`, `/mnt/llm/events` (`FileKind::Stream`), and `/mnt/llm/ctl` (`reload | refresh-all-quotas`).
- [x] 3.2 Implement `CooldownTable`, `AffinityTable`, and `PoolRouter` supporting `ordered`, `quota_aware`, and `calibrated_first` strategies with inspectable `pools/<pool>/status` and `ctl` (`clear-affinity | pin <account> | unpin`, plus account `ctl` `refresh-quota | clear-cooldown | disable | enable`).
- [x] 3.3 Enforce duck-typed parity between `accounts/<account>/call/<model>` and `pools/<pool>`, transparent pre-stream same-model failover, explicit-only cross-model fallback emitting `/mnt/llm/events` + provenance (`actual_account`, `actual_provider`, `actual_model`, `calibration`), and strict fail-closed termination on mid-stream, `BadRequest`, `MalformedDecisionResponse`, `Cancelled`, and `TimedOut`.
- [x] 3.4 Add `crates/llmfs` unit and contract tests for tree layout, `ctl` commands, `events` streaming, pool strategy selection, failover vs fail-closed boundaries, and zero secret exposure in `info`/`status`.

## Slice 4 (`F1-12`, `crates/service-manager`, `crates/os-host`): Directory Store, `QuotaRefresher` & Role Namespace `bind`

- [ ] 4.1 Replace monolithic `connections.toml` ownership with directory-backed `<system-store>/connections/{accounts/<id>.toml,pools/<id>.toml,roles.toml,runtime/{quotas.json,cooldowns.json}}` and implement automatic one-shot migration from legacy `connections.toml` while keeping secrets in `AuthStore` v2 / `SecretStore`.
- [ ] 4.2 Update `ConnectionService` and add `QuotaRefresher` in `crates/service-manager` (decomposing `connection.rs` below 1000 lines) to project account/pool registrations and live quota/cooldown updates into `/mnt/llm`.
- [ ] 4.3 Wire per-process namespace `bind` for roles (`default`, `system1`, `system2`) onto `/mnt/llm/{default,system1,system2}` across `crates/service-manager` and `crates/os-host` (`boot.rs`, `agent_runtime.rs`, `embed/`), enforcing capability withholding by omitted `bind` and switching by rebind.
- [ ] 4.4 Remove Magpie descriptors, default profiles, and compatibility shims from `crates/service-manager` and `crates/os-host`, and add integration tests covering v1 migration, quota refresh persistence, and role `bind` isolation.

## Slice 5 (`F1-13`, `crates/agent-engine`, `crates/alan`, `crates/tui`, docs): Engine Simplification, CLI/TUI & Final Purge

- [ ] 5.1 Simplify `crates/agent-engine/src/runtime/smart_approval.rs` (and `tier2_fallback.rs` / `model_binding.rs`) to consume `/mnt/llm/system1` directly via namespace files, preserving calibration-aware gates, actual provenance, and fail-closed behavior when `/mnt/llm/system1` is unbound or errors.
- [ ] 5.2 Add `alan account`, `alan pool`, and `alan role` CLI surfaces in `crates/alan`, updating `alan login` and `alan doctor` for multi-account OAuth/API credentials, pool health, and role bindings.
- [ ] 5.3 Update `crates/tui` status bar and `/model` UI to display active pool/account, quota/cooldown summary, and actual failover provenance (`actual_account`, `actual_model`, `calibration`).
- [ ] 5.4 Purge all remaining `magpie`, `Magpie`, `MAGPIE`, and `provider-magpie` references across `Cargo.toml`, workspace crates, scripts, `CONTEXT.md`, `openspec/changes/qualify-personal-daily-development/roadmap.md`, and `docs/`.

## Verification, PR Review & Archive Readiness

- [ ] 6.1 Run `just quality` and workspace/cross-target checks after all five slices land and verify every touched `.rs` file is `< 1000` lines.
- [ ] 6.2 Run `openspec validate --strict add-file-native-provider-routing` and confirm zero errors or warnings.
- [ ] 6.3 Sync delta specs from `openspec/changes/add-file-native-provider-routing/specs/` into canonical `openspec/specs/` upon PR merge and archive to `openspec/changes/archive/YYYY-MM-DD-add-file-native-provider-routing/`.
