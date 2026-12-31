# provider-connection-contract Specification

## Purpose
Defines provider and connection-profile contracts, including provider
capabilities, authentication boundaries, host credential storage, request
controls, model metadata, and explicit degradation.

## Requirements

### Requirement: Provider and connection contracts live in OpenSpec
alan SHALL specify provider capabilities, provider authentication, connection
profiles, request controls, provider-specific degradation, and host credential
boundaries in OpenSpec.

#### Scenario: Provider setup changes
- **WHEN** a change modifies provider descriptors, connection profiles,
  credential storage, managed auth, profile selection, provider request
  shaping, or model metadata
- **THEN** the OpenSpec delta updates this capability,
  `provider-request-controls`, a provider-specific capability such as
  `openrouter-provider-adapter`, or an active provider change
- **AND** no duplicate provider contract is maintained under `docs/spec/`

### Requirement: Host auth and runtime provider state remain separated
alan SHALL keep host credential control, managed login state, connection profile
metadata, runtime request shaping, and provider-native features in their
respective layers.

#### Scenario: Credential material is configured
- **WHEN** a user configures API keys, managed ChatGPT login, or provider
  credential references
- **THEN** secrets are stored through host credential mechanisms rather than in
  agent-facing `agent.toml`

#### Scenario: Provider feature differs by adapter
- **WHEN** a provider supports or rejects a feature such as reasoning effort,
  continuation, rich content, or provider-native metadata
- **THEN** alan projects that capability through the provider contract and
  degrades explicitly when the selected provider cannot support it

### Requirement: Connection metadata and credential material are separated
alan SHALL store non-secret connection metadata separately from secret-bearing
credentials and managed login state. V2 metadata lives under
`<system-store>/connections/{accounts/<id>.toml,pools/<id>.toml,roles.toml,runtime/{quotas.json,cooldowns.json}}`.
`AuthStore` v2 indexes OAuth grants by `credential_id` with automatic v1
migration, `SecretStore` stores API keys by `credential_id`, and legacy
`connections.toml` migrates once automatically without copying secret bytes.

#### Scenario: Secret credential is configured
- **WHEN** an operator configures an API-key-backed account
- **THEN** `<system-store>/connections/accounts/<id>.toml` stores only preset,
  driver, endpoint settings, and an opaque `credential_id` reference
- **AND** the secret value is written through the host `SecretStore` (`0600` or
  stronger host backend) rather than `agent.toml` or System Store

#### Scenario: Managed ChatGPT login is configured
- **WHEN** an operator logs in one or more `chatgpt` or `google` OAuth accounts
- **THEN** managed bearer/refresh state is stored in Host `AuthStore` v2 indexed
  by `credential_id` (with automatic v1 singleton migration)
- **AND** account metadata only references the managed `credential_id`

#### Scenario: Legacy v1 connections.toml migrates once
- **WHEN** Connection Service initializes with legacy `connections.toml` and no
  initialized `connections/` directory store
- **THEN** accounts, defaults, and role bindings migrate once into
  `<system-store>/connections/` and verify cleanly before retiring `connections.toml`
- **AND** secret bytes remain in Host `AuthStore` / `SecretStore`

### Requirement: Connection events and errors are provider-neutral
alan SHALL expose connection-management events and errors through provider-neutral
envelopes with stable codes and replay cursor metadata.

Stable event types:

- `profile_created`
- `profile_updated`
- `profile_deleted`
- `profile_activated`
- `credential_status_changed`
- `login_started`
- `browser_login_ready`
- `login_succeeded`
- `login_failed`
- `logout_completed`
- `connection_test_succeeded`
- `connection_test_failed`

Minimum error codes:

- `profile_not_found`
- `credential_not_found`
- `provider_not_supported`
- `unsupported_operation`
- `validation_failed`
- `credential_missing`
- `credential_pending`
- `credential_expired`
- `login_failed`
- `connection_test_failed`
- `session_binding_conflict`

#### Scenario: Connection event is emitted
- **WHEN** profile, credential, login, logout, activation, or test state changes
- **THEN** the event envelope includes profile id, provider, credential id when
  applicable, and replay cursor metadata

#### Scenario: Connection operation is rejected
- **WHEN** a connection operation fails before provider dispatch
- **THEN** alan returns a stable provider-neutral error code rather than a
  provider-specific raw exception shape

### Requirement: Provider capabilities and degradation are explicit
alan SHALL expose protocol driver (`openai_responses`, `openai_chat`,
`anthropic_messages`, `gemini_generate_content`, `decisions_native`) and
preset capability matrices so runtime code branches on capability metadata
rather than ad hoc vendor checks. Mismatches MUST preserve natively, emulate
intentionally, reject explicitly, or drop only non-critical Tier C metadata;
silent degradation of tools, continuation, multimodal/document inputs, reasoning
continuity, effort controls, or decision calibration is forbidden.

#### Scenario: Provider lacks a requested capability
- **WHEN** a request depends on a provider capability that the selected account
  or pool candidate does not support
- **THEN** alan preserves, emulates, rejects, or warns according to this
  degradation contract
- **AND** it does not silently drop machine-relevant behavior

#### Scenario: Product code needs provider behavior
- **WHEN** product or runtime code needs to know whether a driver or account
  supports a feature
- **THEN** it reads `/mnt/llm/drivers/<driver>/capabilities` or the bound
  Connection's `capabilities` file rather than spreading ad hoc vendor checks

#### Scenario: Decision calibration is queried
- **WHEN** runtime code inspects `supports_decisions()` and
  `decision_calibration()` on an `LlmProvider`, `SharedLlmProvider`, or bound
  Connection `capabilities`
- **THEN** the adapter reports whether `decide()` is supported and whether its
  baseline probabilities are `Calibrated` or `Uncalibrated`
- **AND** an uncalibrated structured-output evaluator never advertises
  `Calibrated`

### Requirement: Provider-specific fidelity remains owned by provider adapters
alan SHALL preserve provider-native semantics at the adapter layer when they
matter to turn semantics, context, streaming, tool orchestration, or provider
state.

Provider-specific requirements:

- OpenAI Responses preserves instructions, itemized tool calls/results,
  provider response id/status, `previous_response_id`, retrieval/cancel,
  background polling, provider compaction where supported, reasoning items,
  encrypted reasoning state, native multimodal/file inputs, cached usage, and
  named reasoning effort when model-supported.
- Managed ChatGPT Responses uses OpenAI's Sign in with ChatGPT (OAuth 2.0 / OIDC
  with PKCE, RFC 8707 `resource=https://api.openai.com/v1`, dynamic client
  registration via `dynamic_agent_client` with installation-scoped
  `ext_agent_host_id`, and `chatgpt.tokens.use.direct` scope) rather than
  device-code login (supporting manual callback URL paste for headless/SSH
  terminals). It sends only `Authorization: Bearer <access_token>` to
  `https://api.openai.com/v1`, preserves compatible Responses-shaped semantics
  and `prompt_cache_key` affinity, enforces `store=false`, `stream=true`, no
  `temperature`, no `max_output_tokens`, no `prompt_cache_retention`, no
  `prompt_cache_options`, no `previous_response_id`, and no
  background/retrieve/cancel/provider compaction unless revalidated, and treats
  `subscription_sharing_usage_limit_exceeded` and
  `subscription_sharing_workplace_individual_usage_limit_exceeded` as
  non-retryable usage-limit errors.
- OpenAI Chat Completions preserves official role model including `developer`,
  multimodal content arrays where supported, tool calls and `tool` messages,
  response id, streaming deltas, usage, and reasoning-effort controls where
  supported. It does not pretend to support Responses-style continuation.
- Anthropic Messages preserves `tool_use` and `tool_result` block ordering,
  extended thinking, thinking signatures, redacted thinking, native image and
  document inputs, prompt-caching usage, provider id, `stop_reason`, and
  effort-to-budget mapping where configured.
- Generic Chat Completions-compatible providers remain conservative and support
  only verified text, streaming, tool-call, usage, reasoning-field, and
  reasoning-effort extensions.
- OpenRouter remains a first-class provider id with SDK-backed dispatch, while
  retaining Tier C capability semantics across upstream model/provider routes.

#### Scenario: Provider projection is lossy
- **WHEN** adapter projection would discard provider-native semantics that
  affect runtime behavior
- **THEN** alan preserves the native representation, explicitly emulates,
  rejects, or emits an observable warning according to the selected provider
  tier

#### Scenario: Reasoning effort is configured
- **WHEN** a request carries normalized effective reasoning effort
- **THEN** provider adapters project that value to provider-specific wire fields
- **AND** they do not recompute alan-level precedence, defaults, or validation
  owned by `provider-request-controls`

### Requirement: Provider and connection vocabulary is Process-shaped
Alan SHALL distinguish protocol driver, provider preset, credential reference,
account, routing pool, role binding (`default`, `system1`, `system2`), and
Process connection binding. A Process connection binding SHALL associate an
Agent Process with its namespace-bound `/mnt/llm/{default,system1,system2}`
handle containing no secret material. Later role rebindings SHALL NOT mutate
already-admitted work; confirmed selections apply only at a serialized
admission boundary.

#### Scenario: An Agent Process resolves a connection
- **WHEN** Alan spawns an Agent Process with role bindings for `default`,
  `system1`, or `system2`
- **THEN** each enabled role binds `/mnt/llm/{default,system1,system2}` to an
  account `call/<model>` or `pools/<pool>` without exposing secrets
- **AND** omitting a role bind withholds that capability and later default changes
  do not mutate the running Process binding

#### Scenario: User selects a model with earlier admitted work
- **WHEN** Connection Service validates an explicit model or pool selection and
  Agent Runtime Service confirms its installation at a serialized admission
  boundary
- **THEN** subsequently admitted inputs capture the confirmed model or pool
  binding
- **AND** inputs admitted before that boundary retain their earlier callable
  binding and resolved controls
- **AND** selection does not dispatch, discard, or resume earlier queued work

#### Scenario: Steering retains its admitted binding
- **WHEN** steering joins active work with the same captured callable binding and resolved controls
- **THEN** it remains active-loop replanning under that captured binding despite a later next-input selection

#### Scenario: Incompatible steering cannot mix bindings
- **WHEN** an admitted steering input has a different captured binding or resolved controls from active work
- **THEN** Alan rejects it with its exact submission identity through the existing durable removal and failed settlement
- **AND** active work, Tape, pending Tools and ordinary queue state remain unchanged
- **AND** Alan does not remap either binding, convert steering into future queued work or resume paused work

#### Scenario: Recovered binding cannot be restored
- **WHEN** an explicitly recovered input refers to a previously captured callable binding that cannot be restored
- **THEN** Alan reports the unavailable binding without dispatching that input through a different model
- **AND** current project authority remains a separate execution prerequisite

### Requirement: Connection management is direct and owner-scoped
Alan SHALL retain direct `alan account`, `alan pool`, and `alan role` commands
for account discovery, credential and optional billing-key binding, pool
rules/pinning/affinity, quota and cooldown inspection, and role binding.
Commands SHALL operate through Connection Service metadata, Host stores, and
`/mnt/llm` control files without launching an Agent Process for read-only
queries.

#### Scenario: Operator lists connection profiles
- **WHEN** an operator runs `alan account list`, `alan pool status <pool>`, or
  `alan role list`
- **THEN** the CLI reads the explicitly bound product Connection Store and Host
  metadata owners directly, including multi-metric quota freshness and
  billing-key presence indicators
- **AND** the read-only command does not launch or mutate an Agent Process

#### Scenario: Operator inspects quotas for all configured accounts
- **WHEN** an operator runs `alan account quota [<account>] [--refresh]
  [--stale-secs 120] [--json]` or `alan account show <account>`
- **THEN** Alan displays all configured accounts (including those without cached
  snapshots yet) with relative reset countdowns, quota source, freshness,
  multi-currency/breakdown balances, reported spend, non-secret metadata, and
  separate Alan local usage (`today`, `last_7d`, `last_30d`)

#### Scenario: Operator binds or clears an optional billing admin key
- **WHEN** an operator runs `alan account set-billing-key <account>
  [--api-key-stdin]` or `alan account clear-billing-key <account>`
- **THEN** Alan stores or removes the secret solely in Host `SecretStore`,
  updates only the opaque `billing_credential_id` reference in account metadata,
  and never writes secret bytes to System Store or CLI output

### Requirement: Host auth remains separate from provider execution
Host auth SHALL own secret storage and managed login state; provider adapters SHALL receive only
resolved credential material needed for a generation. Browser login MAY use a bounded ephemeral
callback owned by the initiating host operation but SHALL NOT require a persistent product API.

#### Scenario: Browser login completes
- **WHEN** the operator initiates managed browser login
- **THEN** the initiating host auth operation receives and validates the callback
- **AND** only the host auth owner may grant or persist credential authority

### Requirement: Legacy connection metadata migrates once
Alan SHALL migrate non-secret legacy connection metadata into the product
System Store, verify the service-readable result, and delete the legacy file.
Credential bytes SHALL remain in the owning Host credential store and no
compatibility reader SHALL remain.

#### Scenario: Legacy profile is valid
- **WHEN** an operator explicitly selects legacy authored-state cleanup and it finds a valid legacy profile and credential reference
- **THEN** the metadata is imported and verified before the old file is deleted
- **AND** secret bytes are never copied into System Store

### Requirement: Child Agent Processes preserve the selected Connection profile
Child Agent Process launch SHALL preserve the effective explicit Connection
profile unless the child definition or launch request selects a different one.
It MUST NOT silently reselect the Connection Service default.

#### Scenario: Parent uses a non-default explicit profile
- **GIVEN** a parent Agent Process uses an explicit profile that is not the service default
- **WHEN** it launches a child without a Connection override
- **THEN** child setup and runtime startup use the same explicit profile
- **AND** absence of a service default does not make child startup fail

#### Scenario: Child definition selects a different profile
- **GIVEN** a child Agent definition selects a profile different from its parent's profile
- **WHEN** the Agent Runtime Service launches the child
- **THEN** it resolves the child-selected profile before constructing the child's LLM client
- **AND** child setup and runtime startup use the same resolved provider settings

### Requirement: Connection profile credential references remain resolvable
Alan SHALL create or validate matching non-secret credential metadata whenever
an operator assigns an explicit credential reference to a Connection profile.
It MUST NOT persist a profile that references unknown or incompatible credential
metadata.

#### Scenario: Operator replaces a profile credential reference
- **GIVEN** an existing secret-backed Connection profile
- **WHEN** the operator edits it to use a new valid credential id
- **THEN** matching credential metadata is registered before the profile is saved
- **AND** setting the secret and testing the edited profile succeed

### Requirement: Connection authority is file-service owned
Connection Service SHALL be the only owner of profile metadata, defaults,
selection, validation status, and callable connection publication. Host adapters
SHALL own only native login and secret storage. Process model selection SHALL use
an authorized Connection-owned catalog and validation path without mutating the
profile default or credential identity. Agent Runtime Service SHALL install the
confirmed callable binding before publishing successful selection. A renderer
SHALL NOT independently resolve profiles, invent catalog entries, recompute
request-control defaults, or treat a changed label as binding success.

#### Scenario: Host adapter restarts
- **WHEN** Connection Service remains running
- **THEN** profile identity and non-secret settings remain authoritative
- **AND** the adapter can reconnect without reconstructing profiles

#### Scenario: Catalog or model selection is unavailable
- **WHEN** the active Connection catalog is unavailable or model validation fails
- **THEN** selection reports an actionable failure and preserves the last confirmed binding
- **AND** no provider request or profile/default mutation occurs to simulate success

#### Scenario: Callable installation fails
- **WHEN** a validated selection cannot be installed at its serialized admission boundary
- **THEN** the last confirmed callable remains effective for new input
- **AND** Alan publishes a failed selection instead of a success label

### Requirement: macOS is a Connection Service native adapter
Platform Host adapters SHALL own approved native login and secret storage
at the alan9 Host and Host Command Plane boundary independently of
the desktop product. The Rust macOS Host adapter and Host-owned credential
stores remain the current platform boundary for standalone CLI/Host use;
removed desktop App surfaces are neither the owner nor a prerequisite for
these flows. Desktop retirement SHALL NOT strand required credential
functionality or transfer secret authority to a terminal host or terminal renderer.

Adapters SHALL return only opaque credential references and bounded results
and MUST NOT maintain a second profile/default registry.

#### Scenario: CLI reconnects after login
- **WHEN** the profile already exists in Connection Service and the standalone
  CLI reconnects
- **THEN** it reads the service status
- **AND** it does not recreate metadata from local preferences

#### Scenario: Desktop App retirement preserves CLI credentials
- **WHEN** the retired desktop App source and its credential UI are absent
- **THEN** the standalone CLI continues to use Connection Service and
  Host-owned credential storage
- **AND** Connection Service remains the metadata owner and no terminal host gains
  credential authority

### Requirement: Responses function Tools preserve declared parameter optionality
Official and managed Responses adapters SHALL preserve the supplied Tool
parameter schema and its declared required fields. Their function-Tool wire
definitions SHALL explicitly disable implicit strict normalization that would
turn optional arguments into required fields. Engine-side argument schema
validation SHALL remain enforced before Tool execution. This MUST NOT change
typed evaluation/output constraints, provider credentials, profile/model/effort,
Process authority or native grant/range validation.

#### Scenario: Tool has optional alternative ranges
- **WHEN** a Tool parameter schema has required path and optional line or byte range fields
- **THEN** streaming and non-streaming Responses requests retain the supplied schema with explicit strict false
- **AND** omitted optional fields remain permitted without silently accepting mixed or invalid ranges locally

#### Scenario: A failed native task prompts adapter repair
- **WHEN** the old wire adapter and repeated mixed arguments are observed during qualification
- **THEN** the failure remains retained and the causal interpretation is distinguished from a direct server trace
- **AND** wire tests and a fresh unchanged-task native retry are required before claiming a qualified completion

### Requirement: Connection resolution stays within its explicit store pair
Connection and auth operations SHALL resolve metadata and credentials only through their supplied product or isolated test bindings. A missing profile SHALL fail without consulting legacy stores. Legacy adoption SHALL preserve valid credential references without writing secret bytes into System Store.

#### Scenario: Selected product store lacks a connection
- **WHEN** Agent creation cannot resolve a profile in its bound product store
- **THEN** it reports the missing connection
- **AND** it does not borrow a profile or auth state from a historical stable/dev store

#### Scenario: Legacy managed auth is adopted
- **WHEN** the operator explicitly adopts a verified legacy store pair
- **THEN** credential ownership is transferred into the canonical Host store through its owner
- **AND** profile references resolve without a live fallback to the old source
- **AND** the original source pair remains intact by default

#### Scenario: Retired runtime channel override is supplied
- **WHEN** a data-using command receives `ALAN_INSTALL_CHANNEL` or a retired `alan-dev` invocation name
- **THEN** it reports the obsolete selection before opening writable stores
- **AND** it does not reinterpret the request as authority to use personal product data

### Requirement: Anthropic Messages is a protocol adapter
The Anthropic Messages wire adapter SHALL remain available directly as a
built-in wire protocol driver for custom endpoints and as a protocol adapter
for Quartermaster (`q`) provider packages, but SHALL NOT be a first-party
vendor preset or a new-profile default.

#### Scenario: An Anthropic protocol profile exists
- **WHEN** a profile uses the Anthropic Messages protocol (either directly as a
  custom endpoint or via a `q` provider package)
- **THEN** requests work through the built-in wire adapter
- **AND** the adapter applies prompt-cache breakpoints within the provider limit

### Requirement: Provider session caching keys are stable
Provider adapters that support prompt caching SHALL send a cache key and affinity
identifier that is stable for one session and SHALL NOT generate a new random value
per request.

#### Scenario: Two requests share a session
- **WHEN** two consecutive requests belong to the same session
- **THEN** they carry the same cache key and affinity identifier

### Requirement: Providers expose typed decision evaluation
`alan-llm` SHALL expose `decide()`, `supports_decisions()`, and
`decision_calibration()` on `LlmProvider` and `SharedLlmProvider` for
`Predicate`, `Choice`, and `Score` questions over untrusted JSON `state`
without prose or Tool calls. Existing `evaluate_choice()` and
`supports_choice_evaluation()` SHALL remain supported. Invalid answers SHALL
fail closed with `MalformedDecisionResponse`.

#### Scenario: Native calibrated Decisions endpoint answers multi-question decision
- **WHEN** a caller submits a `DecisionRequest` containing `Predicate`,
  `Choice`, and `Score` questions to a native calibrated Decisions endpoint
  (OpenRouter `POST /api/alpha/decisions`, Google Gemini / Vertex AI Decisions
  `POST /v1beta/decisions` for `gemini-decision-1`, OpenAI `POST /v1/decisions`,
  TypeSafe `POST /v1/systemone`, or OpenCode Zen native decisions where enabled)
- **THEN** the adapter dispatches one bounded no-tools native Decisions request
  with zero output tokens and Host-managed credentials
- **AND** returns validated 1:1 typed answers stamped
  `CalibrationKind::Calibrated`

#### Scenario: Provider returns out-of-set choice or invalid distribution
- **WHEN** an upstream response selects an option ID outside the request, omits
  a question key, returns a `NaN`/infinite number, or returns probabilities
  outside `[0.0, 1.0]` or violating simplex/expected-score consistency
- **THEN** `decide()` fails with `MalformedDecisionResponse` without implicit
  retry or prose fallback
- **AND** no malformed answer or option expansion is returned as evidence

### Requirement: Decision calibration provenance is explicit and honest
Every `DecisionResponse` SHALL carry `CalibrationKind::Calibrated` or
`CalibrationKind::Uncalibrated` plus actual execution provenance when routed.
`Calibrated` SHALL be stamped only by native calibrated Decisions endpoints with
zero output tokens (`openrouter`, `vertex_gemini`, `openai`, `typesafe`, and
`opencode_zen` native decisions). `FallbackDecisionEvaluator` and
`decide_via_generation()` SHALL ALWAYS report `Uncalibrated`.

#### Scenario: FallbackDecisionEvaluator wraps a generation-only provider
- **WHEN** `FallbackDecisionEvaluator` or `decide_via_generation()` evaluates a
  `DecisionRequest` over a generation-only `LlmProvider` (`anthropic_messages`,
  `openai_chat`, or `chatgpt` responses)
- **THEN** it frames `state` as untrusted data, disables tools, enforces a
  strict JSON Schema matching the submitted questions, and validates all
  probability and score invariants
- **AND** stamps `CalibrationKind::Uncalibrated` on the response and never
  claims `Calibrated`

#### Scenario: Generation-based fallback never promotes self-reported numbers to Calibrated
- **WHEN** `decide_via_generation()` receives valid structured JSON containing
  model-generated `yes_probability`, `probabilities`, or `confidence` values
- **THEN** the returned `DecisionResponse` reports
  `CalibrationKind::Uncalibrated`
- **AND** self-reported JSON probabilities or confidence numbers are never
  labeled `Calibrated`

### Requirement: Protocol drivers and first-party provider presets are decoupled
Alan SHALL separate pure protocol drivers (`openai_responses`, `openai_chat`,
`anthropic_messages`, `gemini_generate_content`, `decisions_native`) from
first-party `ProviderPreset`s (`openai`, `chatgpt`, `vertex_gemini`,
`openrouter`, `typesafe`, `commandcode`, `opencode_go`, `opencode_zen`,
`deepseek`), retiring `magpie` without aliases. The four generation drivers
SHALL work directly for custom endpoints; `q` (`pkg:<id>`) remains for
non-standardized or vendor packages.

#### Scenario: Magpie is rejected with no compatibility alias
- **WHEN** configuration, factory construction, or CLI input selects `magpie`
- **THEN** Alan rejects it as an unsupported/retired provider without routing to
  a hidden `magpie` client or compatibility alias

#### Scenario: OpenCode Go, OpenCode Zen, Command Code, and DeepSeek map onto drivers
- **WHEN** an account uses `opencode_go` (`https://opencode.ai/zen/go/v1`,
  `/zen/go`, `/inference/go/v1`), `opencode_zen` (`https://opencode.ai/zen/v1`,
  `/zen`, free `public` or paid key, native decisions), `commandcode`
  (`https://api.commandcode.ai/provider/v1`, `/provider`, `/v1/models`;
  Pro/GOAT+ API access, `$1` Go plan CLI-only), or `deepseek`
- **THEN** Alan routes the preset through its configured pure protocol driver
  without duplicating wire framing

### Requirement: Multi-account credentials remain isolated behind the Host boundary
`AuthStore` v2 SHALL store multiple OAuth accounts per vendor (`chatgpt`,
`google`) keyed by `credential_id` with automatic v1 migration, and
`SecretStore` SHALL store API-key secrets keyed by `credential_id`. Neither
`/mnt/llm` nor `<system-store>/connections/` SHALL ever contain raw API keys,
OAuth tokens, or client secrets.

#### Scenario: Multiple accounts share one provider preset
- **WHEN** two accounts use the `chatgpt` or `opencode_go` preset with distinct
  `credential_id` values
- **THEN** each account resolves only its own Host credential during dispatch
  and quota probing
- **AND** `/mnt/llm/accounts/<account>/info` reveals only the opaque
  `credential_ref`

### Requirement: Subscription and credit quota probes report honest availability
`alan-llm` SHALL provide `QuotaProbe` and passive header parsers returning
backward-compatible `AccountQuotaSnapshot` documents under strict
`same_quota_origin`, preserving `None` / `Unknown` whenever upstream omits a
metric. Adapters MUST NOT fabricate zeros, extrapolate caps from local tokens,
send credentials to mismatched origins, or leak secrets.

#### Scenario: Active probes fetch upstream quota or balance
- **WHEN** `QuotaProbe` runs for `openrouter` (`GET /api/v1/key` always plus
  best-effort `GET /api/v1/credits`), `opencode_go` (`GET /zen/go/v1/usage`
  with `x-opencode-org-id` plus best-effort `/console/api/billing/status`), or
  `deepseek` (`GET /user/balance`)
- **THEN** `openrouter` preserves `/key` limits and spend with
  `meta.detail_code = "key_scope_only"` when `/credits` returns `403`,
  `opencode_go` parses `{ usage: { rolling, weekly, monthly } }` (`percent`
  used -> remaining %, ISO-8601 `resetsAt`, `window_secs`) plus legacy arrays
  and `balanceMicroCents / 1e8`, and `deepseek` preserves all `balance_infos`
  currencies (`CNY`/`USD`), primary non-zero selection, `granted_balance`,
  `topped_up_balance`, and `is_available`

#### Scenario: Best-effort and passive presets degrade silently
- **WHEN** `QuotaProbe` runs for `opencode_zen` (`BestEffort`
  `/console/api/billing/status` with `x-opencode-org-id`), `commandcode`,
  `vertex_gemini`, `typesafe`, or well-known same-origin custom hosts
  (Moonshot/Kimi `/v1/users/me/balance`, SiliconFlow `/v1/user/info`)
- **THEN** `opencode_zen` skips the `"public"` free key (`meta.plan = "free"`)
  and degrades silently on `403`, `commandcode` emits `QuotaUnit::Currency`
  `fiveHour`/`weekly` windows with ISO-8601/ms/s `resetAt` and
  `monthlyCredits`/`purchasedCredits`/`freeCredits` breakdown, `vertex_gemini`
  and `typesafe` expose passive headers plus non-secret metadata (GCP
  `project_id`, console URL) and `local_usage`, and custom-host probes strictly
  enforce `same_quota_origin` and degrade to `Unknown` on failure

#### Scenario: AccountQuotaSnapshot adds optional fields without breaking v1 readers
- **WHEN** `AccountQuotaSnapshot` serializes to `/mnt/llm/accounts/<account>/quota`
  or `runtime/quotas.json`
- **THEN** it preserves `preset`, `captured_at_unix`, `availability`, `windows`,
  and `balance` while optionally carrying `active_captured_at_unix`,
  `refusal_captured_at_unix`, `source` (`active_api` | `passive_headers` |
  `unsupported`), `balances` (multi-currency, `account` vs `api_key` scope,
  `granted`/`topped_up`, `limit`/`used`/`remaining`), `reported_spend`
  (`currency`, `daily`, `weekly`, `monthly`, `total`), non-secret `meta`
  (`plan`, `is_available`, `console_url`, `detail_code`), `local_usage`
  (`today`, `last_7d`, `last_30d`, `updated_at_unix`), and per-window `label`,
  `window_secs`, and `source`

### Requirement: ChatGPT quota visibility stays strictly inside the official SIWC boundary
For `chatgpt` accounts (Option A), Alan SHALL preserve the official Sign in
with ChatGPT boundary and MUST NOT read `~/.codex/auth.json` or call unofficial
ChatGPT web billing endpoints such as `chatgpt.com/backend-api/wham/usage`.
Alan SHALL surface only non-secret JWT `plan_type`, live passive headers,
subscription-limit error state, official console URL, and Alan `local_usage`.

#### Scenario: ChatGPT surfaces JWT plan, passive headers, limit errors, console link, and local usage
- **WHEN** a `chatgpt` account is inspected or receives Responses API traffic
- **THEN** Alan surfaces non-secret `StoredChatgptAuth.plan_type` in
  `meta.plan`, captures live `x-codex-*`, `x-ratelimit-*`, and `retry-after`
  headers, records subscription-limit error codes into `meta.detail_code` and
  cooldowns, exposes the official console URL, and attaches `local_usage`

#### Scenario: Unofficial ChatGPT scraping and private endpoints remain forbidden
- **WHEN** `QuotaRefresher` refreshes a `chatgpt` account
- **THEN** Alan never opens `~/.codex/auth.json` and never issues HTTP requests
  to `chatgpt.com/backend-api/wham/usage` or other private ChatGPT web APIs

### Requirement: OpenAI and Anthropic combine live passive headers with optional billing admin spend
OpenAI API and Anthropic API accounts SHALL capture live passive response
headers plus console URL and `local_usage`, AND SHALL support optional
per-account read-only Admin billing keys stored strictly in Host `SecretStore`
behind opaque `billing_credential_id` to probe `/v1/organization/costs` and
`/v1/organizations/cost_report` into `reported_spend` under strict
`same_quota_origin`.

#### Scenario: Passive duration, RFC3339, and unified headers update quota windows
- **WHEN** an OpenAI or Anthropic response returns `x-ratelimit-*` duration
  strings (`1s`, `6m0s`, `1h2m3s`, `500ms`), `anthropic-ratelimit-*` RFC3339
  resets, or `anthropic-ratelimit-unified-{5h,7d}-*` headers
- **THEN** Alan parses the reset instants and remaining/utilization metrics into
  passive `QuotaWindow` entries stamped `source: "passive_headers"`

#### Scenario: Optional billing admin key in Host SecretStore populates reported_spend safely
- **WHEN** an OpenAI or Anthropic account targeting its official API origin has
  a configured `billing_credential_id` in Host `SecretStore`
- **THEN** `QuotaProbe` fetches `/v1/organization/costs` or
  `/v1/organizations/cost_report` into `AccountQuotaSnapshot.reported_spend`
- **AND** `accounts/<id>.toml` and `/mnt/llm/accounts/<id>/quota` contain no
  billing key bytes, and `alan account remove` deletes any unshared billing key

#### Scenario: Billing admin key is withheld on non-official base_url origins
- **WHEN** an account configured with `billing_credential_id` overrides
  `base_url` to a third-party proxy origin
- **THEN** `QuotaRefresher` refuses to transmit the billing key because
  `same_quota_origin` fails against the official OpenAI/Anthropic origin

### Requirement: Built-in wire protocols support custom endpoints and local no-auth
Operators SHALL configure custom endpoints directly over `openai_chat`,
`openai_responses`, `anthropic_messages`, and `gemini_generate_content` via
`alan account add custom`, `alan login custom`, and TUI `/login` without a `q`
package. `gemini_generate_content` SHALL support custom `base_url` with an API
key without Vertex `project_id`. `openai_chat` and `openai_responses` SHALL
allow `credential_id: None` on loopback or `auth_mode = "none"`, omitting
`Authorization`.

#### Scenario: Custom endpoint uses built-in wire protocol without Quartermaster package
- **WHEN** an operator runs `alan account add custom --protocol anthropic_messages --base-url https://gateway.example.com --model claude-sonnet-4-5 --api-key-stdin` or selects `Custom API Endpoint` in TUI `/login`
- **THEN** Alan resolves `anthropic_messages` directly to the built-in wire
  driver without requiring a `pkg:<id>` Quartermaster package
- **AND** the API key is stored in Host `SecretStore` while non-secret metadata
  is saved in Connection Service

#### Scenario: Gemini custom endpoint uses base_url and API key without Vertex project_id
- **WHEN** an operator configures a `gemini_generate_content` custom endpoint
  with `base_url` and an API key in `SecretStore` (without Vertex ADC)
- **THEN** Alan routes requests through the Gemini wire client against
  `base_url` using `x-goog-api-key` without requiring `project_id`
- **AND** `alan connection test` probes `{base_url}/models` with
  `x-goog-api-key` and configured `custom_headers`

#### Scenario: Local no-auth endpoint omits Authorization header
- **WHEN** an operator configures a local Ollama, vLLM, or LM Studio endpoint
  at `http://localhost:11434/v1` (or with `--no-auth` / `auth_mode = "none"`)
- **THEN** Alan creates the profile with `credential_id: None`
- **AND** outbound HTTP generation and connectivity probe requests omit the
  `Authorization` header instead of sending an empty `Authorization: Bearer `

### Requirement: Custom headers propagate across wire clients and connectivity probes
Validated non-secret `custom_headers` from `ConnectionProfile.settings` SHALL
propagate through `Config` and `ProviderConfig` to all four generation wire
clients and `alan connection test`, while forbidden auth headers
(`Authorization`, `Proxy-Authorization`, `x-api-key`, `x-goog-api-key`,
`Cookie`) MUST be rejected. Connectivity probes SHALL treat HTTP `404`/`405` on
`/models` gracefully for custom endpoints while failing on `401`/`403`.

#### Scenario: Custom extra HTTP headers propagate while auth headers are rejected
- **WHEN** an operator attaches `--header X-Org-Id:acme` to a custom endpoint
- **THEN** all four wire clients and `alan connection test` include
  `X-Org-Id: acme` on outbound HTTP requests
- **AND** supplying `Authorization`, `Proxy-Authorization`, `x-api-key`,
  `x-goog-api-key`, or `Cookie` via `--header` or `custom_headers` fails
  validation before persistence

#### Scenario: Custom endpoint connectivity probe distinguishes unsupported /models from auth failure
- **WHEN** `alan connection test` probes a custom endpoint whose `/models`
  route returns HTTP `404` or `405`
- **THEN** Alan treats the missing `/models` endpoint gracefully and
  `alan-llmfs` falls back to the account's configured model in its model catalog
- **AND** HTTP `401` or `403` responses still fail connectivity verification as
  authentication errors
