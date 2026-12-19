# File-native provider accounts, quotas, and routing

Status: implemented 2026-11-29 (PR #1207 merged on main; canonical specs synced and change archived).
Amends [ADR-0061](0061-terminal-native-os-boundary-quartermaster-and-first-party-providers.md) Section 4;
preserves [ADR-0024](0024-plan9-kernel-model.md),
[ADR-0026](0026-plan9-application-ideas-for-agents.md),
[ADR-0051](0051-connection-service-owns-profiles-host-adapters-own-secrets.md),
[ADR-0055](0055-agent-machine-composes-typed-capabilities.md), and
[ADR-0063](0063-actor-fileserver-multi-writer-and-event-supervision.md).

## Context

[ADR-0061](0061-terminal-native-os-boundary-quartermaster-and-first-party-providers.md) Section 4
fixed the first-party built-in provider set at four entries (`magpie`, OpenAI Responses / ChatGPT,
Google Cloud Vertex AI, and OpenRouter) and left `anthropic_messages` as a Quartermaster (`q`)
protocol adapter. Daily-use operation and multi-provider subscription workflows revealed four
structural mismatches in that layout:

1. **Coupled protocol and vendor identity**: `ProviderType` in `crates/llm` conflates wire
   protocols (`openai_responses`, `openai_chat`, `anthropic_messages`, `gemini_generate_content`,
   `decisions_native`) with vendor presets (`openrouter`, `chatgpt`, `deepseek`, `opencode_go`,
   `opencode_zen`, `commandcode`, `vertex_gemini`, `typesafe`), while `magpie` carried a custom
   local-router special case (`crates/llm/src/magpie*`, `crates/auth/src/magpie.rs`,
   `provider-magpie` Cargo feature) across auth, factory, CLI, and docs.
2. **Single-slot OAuth credentials**: `AuthStore` v1 in `crates/auth` stores singleton `chatgpt`
   and `google` fields rather than `credential_id`-indexed grants, preventing multi-account
   rotation or subscription pooling without overwriting active logins.
3. **Coarse `/mnt/llm` tree without routing or quota surfaces**: `alan-llmfs` currently serves
   `/mnt/llm/providers/<provider>` and flat `/mnt/llm/connections/<connection>`, forcing runtime
   consumers such as `smart_approval.rs` to implement ad hoc profile fallback and retry logic above
   the file-server boundary instead of relying on namespace `bind` and an authoritative `/mnt/llm`
   router.
4. **Monolithic `connections.toml` persistence**: System Store persistence mixes credentials,
   profiles, and default selection into one file with no split durable representation for accounts,
   pools, role bindings, or runtime quota/cooldown caches.

## Decisions

### 1. Retire `magpie` and decouple protocol drivers from provider presets

Amends [ADR-0061](0061-terminal-native-os-boundary-quartermaster-and-first-party-providers.md)
Section 4:

- **Complete `magpie` retirement**: Remove `crates/llm/src/magpie*`, `crates/auth/src/magpie.rs`,
  the `provider-magpie` Cargo feature, Magpie `ProviderDescriptor` / profile defaults, CLI
  references, and Magpie docs/examples. No compatibility alias or stub remains.
- **Pure protocol drivers**: `crates/llm` separates wire protocol drivers from vendor presets:
  - `openai_responses`
  - `openai_chat`
  - `anthropic_messages`
  - `gemini_generate_content`
  - `decisions_native`
- **First-party provider presets (`ProviderPreset`)**: Built-in presets bind protocol drivers,
  default endpoints, capability overrides, decision endpoints, and quota probes:
  - `openai`, `chatgpt`, `vertex_gemini`, `openrouter`, `typesafe`, `commandcode`,
    `opencode_go`, `opencode_zen`, `deepseek`.
- **External/custom protocols**: Quartermaster (`q`) provider packages and compatible endpoint
  presets remain supported via the protocol drivers without reintroducing `magpie`.

### 2. Multi-account Host credentials (`AuthStore` v2 & `SecretStore`)

Preserves [ADR-0051](0051-connection-service-owns-profiles-host-adapters-own-secrets.md):

- `AuthStore` v2 in `crates/auth` indexes OAuth grants by opaque `credential_id`
  (`BTreeMap<String, StoredChatgptAuth>` and `BTreeMap<String, StoredGoogleAuth>`), with automatic
  one-shot in-memory/on-disk migration from v1 singleton `chatgpt`/`google` slots.
- `SecretStore` in `crates/os-host` continues storing API-key secrets keyed by `credential_id`.
- Raw access tokens, refresh tokens, client secrets, and API keys remain strictly behind the Host
  boundary and never appear in `/mnt/llm`, System Store files, TUI snapshots, or rollout logs.

### 3. Everything-is-a-File `/mnt/llm` tree

`alan-llmfs` replaces `/mnt/llm/providers/*` and `/mnt/llm/connections/*` with an explicit
four-layer tree under `/mnt/llm` (posted via `/srv/llm` per [ADR-0024](0024-plan9-kernel-model.md) D9):

```text
/mnt/llm/
  ctl                               # write: reload | refresh-all-quotas
  events                            # FileKind::Stream: selection, fallback, cooldown, quota events
  drivers/<driver>/
    capabilities                    # read-only JSON protocol driver capability matrix
    status                          # read-only JSON protocol driver health/status
  accounts/<account>/
    info                            # read-only JSON (preset, driver, base_url, enabled, opaque credential_ref only)
    models                          # read-only JSON catalog of models for this account
    quota                           # read-only JSON AccountQuotaSnapshot (Unknown/None when unavailable)
    cooldown                        # read-only JSON active CooldownTable state
    ctl                             # write: refresh-quota | clear-cooldown | disable | enable
    call/<model>/
      clone                         # ReadWrite -> allocates g<n>/ for Generation
      evaluate                      # ReadWrite -> allocates g<n>/ for choice.v1
      decide                        # ReadWrite -> allocates g<n>/ for decision.v1
      capabilities                  # read-only JSON capability matrix for account + model
      meter                         # read-only JSON usage & limits
      g<n>/{data,events,ctl,status} # standard Generation/Evaluation/Decision lifecycle
  pools/<pool>/
    rules                           # read-only JSON pool strategy, candidate list, fallback rules
    status                          # read-only JSON live candidate health, ordering, pin & cooldown reasons
    affinity                        # read-only JSON current sticky affinity state
    ctl                             # write: clear-affinity | pin <account> | unpin
    clone                           # duck-typed virtual Connection identical to call/<model>
    evaluate
    decide
    capabilities
    meter
    g<n>/{data,events,ctl,status}
```

Key properties:

- **Duck-typed callable Connections**: `accounts/<account>/call/<model>` and `pools/<pool>` expose
  the exact same callable Connection file layout (`clone`, `decide`, `evaluate`, `capabilities`,
  `meter`, `g<n>/{data,events,ctl,status}`). Consumers never branch on whether a bound endpoint is
  a single account/model or a routing pool.
- **Pool strategies**: `PoolRouter` supports `ordered`, `quota_aware`, and `calibrated_first`
  ordering, backed by `CooldownTable` and `AffinityTable`.
- **Inspectable state**: `pools/<pool>/status` explains candidate ordering, active pin, cooldown
  expiry, and exclusion reasons as plain `cat`-able JSON; `/mnt/llm/events` streams selection,
  fallback, cooldown, and quota-refresh records (`FileKind::Stream`, [ADR-0024](0024-plan9-kernel-model.md) D8).

### 4. Roles as Per-Process Namespace `bind`

Per [ADR-0024](0024-plan9-kernel-model.md) D6, the per-process namespace is the sole capability
boundary:

- Named runtime roles (`default`, `system1`, `system2`) are projected into an Agent Process
  namespace by **binding** (`MountFs` / `Namespace` bind) the configured target
  (`/mnt/llm/accounts/<acc>/call/<model>` or `/mnt/llm/pools/<pool>`) onto:
  - `/mnt/llm/default`
  - `/mnt/llm/system1`
  - `/mnt/llm/system2`
- **Switching** a role or model means rebinding the role mount target at the Connection/admission
  boundary.
- **Withholding** a capability (for example, denying `system1` or model access to a restricted
  child Agent Process) means omitting the `bind` for that role path—no global policy flag or
  ambient ID check is required.
- `AgentExecutionEngine` and `smart_approval.rs` read `/mnt/llm/default` and `/mnt/llm/system1`
  exclusively through namespace files and never resolve profiles, pools, or fallback tiers in
  engine code.

### 5. Directory-backed System Store & one-shot migration

Connection Service persists non-secret metadata under `<system-store>/connections/`:

```text
<system-store>/connections/
  accounts/<id>.toml
  pools/<id>.toml
  roles.toml
  runtime/
    quotas.json
    cooldowns.json
```

On startup when `<system-store>/connections/` has not yet been initialized and legacy
`<system-store>/connections.toml` exists, Connection Service executes an automatic one-shot
migration:

- Each legacy credential/profile pair becomes `accounts/<id>.toml` referencing only its opaque
  `credential_id` (secret bytes remain in `SecretStore` / `AuthStore`).
- Existing default/role selections materialize `roles.toml` (and any migrated pool presets).
- The migrated directory store is validated before retiring/archiving legacy `connections.toml`.

### 6. Honest quota probes and subscription endpoints

`crates/llm` introduces `QuotaProbe` returning `AccountQuotaSnapshot`, `QuotaWindow`, and
`BalanceInfo`. Fields that a provider does not report remain `None` / `Unknown`; adapters MUST NOT
invent zeros or extrapolate subscription caps from token counts.

| Preset | Base URLs / Protocols | Quota / Usage Probe | Notes |
| --- | --- | --- | --- |
| `opencode_go` | OpenAI `https://opencode.ai/zen/go/v1`, Anthropic `/zen/go`, Gemini `/inference/go/v1` | `GET https://opencode.ai/zen/go/v1/usage` | Subscription usage windows mapped to `QuotaWindow`. |
| `opencode_zen` | OpenAI `https://opencode.ai/zen/v1`, Anthropic `/zen` | Passive headers + cooldowns; supports `public` free key, paid key, and native decisions | No invented balance when unauthenticated/free. |
| `commandcode` | OpenAI `https://api.commandcode.ai/provider/v1`, Anthropic `/provider`, `/v1/models` | Best-effort usage/credits probe degrading silently to passive HTTP `400`/`402`/limit cooldown + local ledger | API access requires Pro/GOAT+ subscription; `$1` CLI-only Go plan cannot be called via provider API. |
| `openrouter` | `https://openrouter.ai/api/v1` | `GET /api/v1/credits` | Remaining credits mapped to `BalanceInfo`. |
| `deepseek` | DeepSeek API | `GET /user/balance` | Account balance mapped to `BalanceInfo`. |
| `openai`, `chatgpt`, `vertex_gemini`, `typesafe` | Existing vendor endpoints | Passive response headers (`x-ratelimit-*`, `retry-after`) + failure cooldowns | No fabricated quota windows. |

`ConnectionService` coordinates a bounded background `QuotaRefresher` that updates `runtime/quotas.json`
and `/mnt/llm/accounts/<account>/quota`, while `/mnt/llm/ctl` (`refresh-all-quotas`) and
`/mnt/llm/accounts/<account>/ctl` (`refresh-quota`) trigger on-demand refreshes.

### 7. Failover, cooldown, and fail-closed safety

Routing safety separates **pre-stream candidate selection** from **active stream / semantic
correctness**:

- **Pre-stream failover**: `ProviderFailureKind` classifies failures before stream bytes commit.
  - `CreditExhausted`, `QuotaWindowExhausted`, `RateLimited`, `AuthFailed`, and
    `UpstreamUnavailable` record an entry in `CooldownTable`, emit a `/mnt/llm/events` record, and
    retry the next eligible candidate in the pool.
  - **Same-model pool failover** across accounts is transparent pre-stream.
  - **Cross-model fallback** occurs ONLY when explicitly configured in `pools/<pool>/rules`, emits
    an observable `/mnt/llm/events` record + runtime notice, and stamps exact provenance
    (`actual_account`, `actual_provider`, `actual_model`, `calibration`).
- **Fail-closed non-retryable conditions**: Mid-stream failures (after first stream chunk/commit),
  `BadRequest`, `MalformedDecisionResponse`, `Cancelled`, and `TimedOut` fail closed immediately
  without retry or fallback.

## Delivery split & explicit Non-Goals

Work splits into five sequential implementation slices tracked in `add-file-native-provider-routing`:

1. **Slice 1 (`F1-09`, `crates/auth`)**: `AuthStore` v2 multi-account + v1 migration + remove `magpie.rs`.
2. **Slice 2 (`F1-10`, `crates/llm`)**: Driver vs `ProviderPreset` decoupling, `ProviderFailureKind`, `QuotaProbe` + vendor probes, remove `crates/llm/src/magpie*`.
3. **Slice 3 (`F1-11`, `crates/llmfs`)**: File-native `/mnt/llm/{drivers, accounts, pools, events, ctl}`, `CooldownTable`, `AffinityTable`, `PoolRouter`, duck-typed `call/<model>` & `pools/<pool>`.
4. **Slice 4 (`F1-12`, `crates/service-manager`, `crates/os-host`)**: Directory-backed System Store + v1 `connections.toml` migration, `ConnectionService` + `QuotaRefresher`, role namespace `bind` (`/mnt/llm/{default,system1,system2}`), remove Magpie descriptors/profiles.
5. **Slice 5 (`F1-13`, `crates/agent-engine`, `crates/alan`, `crates/tui`, docs)**: Simplify `smart_approval.rs` to consume `/mnt/llm/system1`, add `alan account` / `alan pool` / `alan role` CLI, TUI status bar & `/model` pool/provenance display, purge remaining `magpie` / `provider-magpie` references across workspace and docs.

**Explicit Non-Goals**:
- No raw secret or OAuth token exposure in `/mnt/llm` or System Store TOML/JSON.
- No fabricated zero balances or guessed subscription windows when `QuotaProbe` lacks upstream data.
- No automatic cross-model fallback unless explicitly configured in pool rules.
- No retry/fallback after mid-stream output, `BadRequest`, `MalformedDecisionResponse`, `Cancelled`, or `TimedOut`.

## Amendment (2026-12-19): Direct custom endpoints over built-in protocol drivers

Clarifies Section 1 without changing the Host credential boundary
([ADR-0051](0051-connection-service-owns-profiles-host-adapters-own-secrets.md))
or desktop boundary
([ADR-0064](0064-file-tree-native-alan-gui.md)):

- **Direct built-in wire protocols**: All four built-in generation protocol
  drivers (`openai_chat`, `openai_responses`, `anthropic_messages`,
  `gemini_generate_content`) are directly usable for custom endpoints without
  installing a Quartermaster (`q`) provider package. Quartermaster (`pkg:<id>`)
  remains the extension mechanism for non-standardized or third-party vendor
  packages.
- **Gemini custom endpoints**: `gemini_generate_content` supports custom
  `base_url` with an API key (`x-goog-api-key`) without requiring Vertex
  `project_id`, while preserving Vertex ADC.
- **Local no-auth endpoints**: `openai_chat` and `openai_responses` permit
  `credential_id: None` for loopback hosts (`localhost`, `127.0.0.1`, `::1`) or
  explicit `auth_mode = "none"` / `--no-auth`, omitting the `Authorization`
  header.
- **Non-secret custom headers**: `ConnectionProfile.settings["custom_headers"]`
  stores a validated JSON map of extra HTTP headers propagated to all four wire
  clients and connectivity probes, strictly forbidding auth headers
  (`Authorization`, `Proxy-Authorization`, `x-api-key`, `x-goog-api-key`,
  `Cookie`) so secrets remain exclusively in Host `SecretStore`.

## Owning change

- [File-native provider routing OpenSpec proposal](../../openspec/changes/archive/2026-11-29-add-file-native-provider-routing/proposal.md)
- [Custom endpoint connections OpenSpec proposal](../../openspec/changes/archive/2026-12-20-add-custom-endpoint-connections/proposal.md)
- [Personal daily-use roadmap](../../openspec/changes/qualify-personal-daily-development/roadmap.md)
