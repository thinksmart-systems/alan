# Spec Delta

## MODIFIED Requirements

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
for account discovery, credential binding, pool rules/pinning/affinity, quota
and cooldown inspection, and role binding. Commands SHALL operate through the
owning Connection Service metadata, Host credential/auth stores, and `/mnt/llm`
control files without launching an Agent Process for read-only queries.

#### Scenario: Operator lists connection profiles
- **WHEN** an operator runs `alan account list`, `alan pool status <pool>`, or
  `alan role list`
- **THEN** the CLI reads the explicitly bound product Connection Store and Host
  metadata owners directly
- **AND** the read-only command does not launch or mutate an Agent Process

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

## REMOVED Requirements

### Requirement: First-party providers are exactly four
**Reason**: Amended by ADR-0064 (amending ADR-0061 Section 4) to retire `magpie` completely and separate pure protocol drivers from first-party provider presets (`openai`, `chatgpt`, `vertex_gemini`, `openrouter`, `typesafe`, `commandcode`, `opencode_go`, `opencode_zen`, `deepseek`).

## ADDED Requirements

### Requirement: Protocol drivers and first-party provider presets are decoupled
Alan SHALL separate pure protocol drivers (`openai_responses`, `openai_chat`,
`anthropic_messages`, `gemini_generate_content`, `decisions_native`) from
first-party `ProviderPreset`s (`openai`, `chatgpt`, `vertex_gemini`,
`openrouter`, `typesafe`, `commandcode`, `opencode_go`, `opencode_zen`,
`deepseek`), retiring `magpie` and `provider-magpie` completely without aliases.
External protocols remain supported via Quartermaster (`q`) packages or
compatible driver presets.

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
`alan-llm` SHALL provide `QuotaProbe` returning `AccountQuotaSnapshot`,
`QuotaWindow`, and `BalanceInfo`, preserving `None` / `Unknown` whenever an
upstream provider does not report quota windows or credit balances. Adapters
MUST NOT fabricate zeros or extrapolate subscription caps from local token
counts.

#### Scenario: Active probes fetch upstream quota or balance
- **WHEN** `QuotaProbe` runs for `opencode_go` (`GET https://opencode.ai/zen/go/v1/usage`),
  `openrouter` (`GET /api/v1/credits`), or `deepseek` (`GET /user/balance`)
- **THEN** `AccountQuotaSnapshot` records the reported windows or balance
- **AND** unpopulated fields remain `None` / `Unknown`

#### Scenario: Best-effort and passive presets degrade silently
- **WHEN** `commandcode` best-effort usage/credits probing is unavailable or a
  passive preset (`opencode_zen`, `openai`, `chatgpt`, `vertex_gemini`,
  `typesafe`) runs
- **THEN** unavailable balances stay `None` / `Unknown`
- **AND** passive HTTP `400`/`402`/rate-limit headers and local ledger/cooldowns
  update cleanly without fabricated zeros
