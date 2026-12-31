# llm-file-server Specification

## Purpose
Defines `alan-llmfs` provider, Connection, and Generation file trees, including
clone-via-open lifecycle, clunk-committed current-version requests, rejection of
unversioned or unsupported request documents, typed event streams, metering,
and phase-specific errors.

## Requirements

### Requirement: llmfs posts a handle in `/srv` and serves its tree under `/mnt/llm`
alan9 SHALL provide `alan-llmfs`, a file server speaking aP that posts `/srv/llm`
and serves `drivers`, `accounts`, `pools`, `events`, and `ctl` canonically at
`/mnt/llm`. Enabled Connections or pools SHALL be bound into an Agent Process
namespace at `/mnt/llm/{default,system1,system2}`. An agent SHALL gain model
access only through namespace bindings and SHALL NOT call provider SDKs
directly.

#### Scenario: The handle and the tree are separate
- **WHEN** `alan-llmfs` starts
- **THEN** it posts a mountable handle at `/srv/llm` and serves its tree at
  `/mnt/llm` (or wherever a client mounts the handle)
- **AND** `/srv/llm` is a handle, not a directory of driver/account/pool/
  generation state

#### Scenario: An agent reaches a model
- **WHEN** an agent needs to call a model or decision evaluator
- **THEN** it opens `clone`, `evaluate`, or `decide` under `/mnt/llm/default`,
  `/mnt/llm/system1`, or `/mnt/llm/system2` (or a bound Connection)
- **AND** it never imports or calls a provider SDK

#### Scenario: A model is withheld
- **WHEN** a sub-agent must be denied model or `system1` access
- **THEN** the corresponding `llmfs` role bind is omitted from its namespace
- **AND** the denial needs no global policy check

### Requirement: Provider and Connection are distinct
`alan-llmfs` SHALL expose pure protocol drivers and configured accounts/pools as
distinct surfaces. Drivers are introspect-only under
`/mnt/llm/drivers/<driver>/{capabilities,status}`. Accounts expose
`/mnt/llm/accounts/<account>/{info,models,quota,cooldown,ctl,call/<model>}` with
callable `call/<model>`, and pools expose `/mnt/llm/pools/<pool>` with the
identical callable interface.

#### Scenario: A provider is inspected
- **WHEN** a caller reads `/mnt/llm/drivers/<driver>/capabilities` or `status`
- **THEN** it sees the driver's capabilities and health status
- **AND** it cannot start a Generation there (no account, model, or credential)

#### Scenario: Connections track configuration
- **WHEN** Connection Service adds, updates, or removes an account or pool
- **THEN** the corresponding `/mnt/llm/accounts/<account>` or
  `/mnt/llm/pools/<pool>` subtree appears, updates, or disappears
- **AND** `accounts/<account>/info` carries only an opaque `credential_ref`,
  never secret bytes

### Requirement: A Generation is a clone-via-open connection directory
`alan-llmfs` SHALL model each Generation as a directory `g<n>` allocated by
opening `clone` under any callable Connection (`accounts/<account>/call/<model>`,
`pools/<pool>`, or bound `/mnt/llm/{default,system1,system2}`), exposing `data`,
`events`, `ctl`, and `status` with isolated concurrent directories.

#### Scenario: A Generation is started
- **WHEN** a caller opens `clone` under `/mnt/llm/accounts/<acc>/call/<model>/clone`,
  `/mnt/llm/pools/<pool>/clone`, or `/mnt/llm/default/clone`
- **THEN** `alan-llmfs` allocates `g<n>/` with `data`, `events`, `ctl`, and `status`
- **AND** two concurrent callers receive independent directories

#### Scenario: A Generation is observed
- **WHEN** any permitted process reads `g<n>/status`
- **THEN** it sees progress, token counts, accumulated cost, and actual routing
  provenance (`actual_account`, `actual_provider`, `actual_model`) when resolved
- **AND** the Generation is inspectable as files, not hidden in a caller's fd

### Requirement: The request is framed; commit is on clunk
`alan-llmfs` SHALL treat a Generation request as one provider-neutral document
that MAY be written to `data` across multiple aP writes (model requests can exceed
one transport write). The Generation SHALL commit — and only then start — when the
caller clunks (closes) the `data` fid; a partial or multi-chunk write SHALL NOT
start generation. A malformed or truncated document SHALL be rejected at commit,
not run with partial context. `events` SHALL be retained from offset 0 so reading
it after generation begins loses no records. `ctl` SHALL be used only to abort a
running Generation. The request document SHALL NOT carry credentials.

#### Scenario: A large request is submitted in chunks
- **WHEN** a caller writes a request document to `data` over several writes and
  then clunks the `data` fid
- **THEN** the Generation commits and starts only at clunk, with the full document
- **AND** no generation ran on a partial write

#### Scenario: A truncated request is rejected
- **WHEN** the document committed at clunk is malformed or incomplete
- **THEN** the commit fails: the `data` clunk/write returns an error and `status`
  shows rejected, and no generation starts (this is a commit-time error, distinct
  from a dial-time `open` error and from a mid-generation terminal record)
- **AND** the model is never run with truncated context

#### Scenario: A Generation is aborted
- **WHEN** a caller writes an abort command to `ctl`
- **THEN** the running Generation stops
- **AND** the abort is not expressed as a separate file or side API

### Requirement: The request and events use an independent versioned wire DTO
`alan-llmfs` SHALL define its own versioned wire DTO for the request document and
for the stream-event records, decoupled from `alan-llm` internal types. It SHALL
accept only the current explicitly versioned request document and SHALL reject
unversioned or unknown-version request shapes without migration or fallback. It
SHALL map the DTO to and from `alan-llm` (`GenerationRequest` / `StreamChunk`)
internally. The events stream SHALL be a byte-stream record convention (for
example one JSON record per line) per the aP stream model.

#### Scenario: The wire DTO is versioned
- **WHEN** the request or event wire format is defined
- **THEN** it is a versioned DTO owned by `alan-llmfs`, not a re-export of
  `alan-llm` internal structs
- **AND** an `alan-llm` internal refactor does not change the wire format unless
  the DTO version changes

#### Scenario: Current request document is committed
- **WHEN** a caller commits a valid current-version request document to a
  Generation
- **THEN** `alan-llmfs` maps the full document to `GenerationRequest`
- **AND** generation starts only after normal commit validation succeeds

#### Scenario: Unversioned request document is committed
- **WHEN** a caller commits the retired unversioned `{system,user}` request
  shape or a document without the required version discriminator
- **THEN** the Generation commit is rejected before provider dispatch
- **AND** no legacy DTO fallback or migration is attempted

#### Scenario: Unknown request version is committed
- **WHEN** a caller commits a request document with an unsupported version
- **THEN** the Generation commit is rejected with an unsupported-version error
- **AND** no provider request starts

### Requirement: Metering lives in llmfs; errors split by phase
`alan-llmfs` SHALL enforce cost, metering, quota, cooldown, and rate-limiting
itself through bound Connections or pools, splitting errors by phase: dial-time
`open` failures (no access, rate limited, exhausted quota/cooldown with no
fallback, unknown model), commit-time `data` clunk failures, and terminal
mid-stream `events` errors with zero retry after streaming begins.

#### Scenario: A Connection is over budget
- **WHEN** a Connection has exhausted its configured budget or every candidate in
  a pool is disabled or in cooldown
- **THEN** opening a new Generation or Decision fails at dial time with an
  actionable error code
- **AND** the limit is enforced by `alan-llmfs`, not by an ambient global service

#### Scenario: The provider fails mid-stream
- **WHEN** the upstream provider errors after streaming has begun
- **THEN** a terminal error record appears in `events` and the operation fails
  closed without retrying another account or model
- **AND** the reader observes it by reading the stream, not through a side channel

### Requirement: Typed message content survives the Generation file boundary
The provider-neutral llmfs request DTO SHALL carry typed message content for
text, attachments, and structured values without reducing supported image or
document inputs to placeholder text. `alan-llmfs` SHALL validate requested rich
content against the mounted Connection capability matrix before provider
dispatch, and provider adapters SHALL own projection into provider-native
formats.

#### Scenario: An official provider supports an attachment
- **WHEN** a Generation request contains an image or document attachment and the
  mounted Connection declares the corresponding capability
- **THEN** the typed attachment crosses the llmfs request document intact
- **AND** the owning provider adapter projects a provider-supported URL or file
  representation into the provider-native request shape
- **AND** Agent Execution Engine does not construct provider-specific input
  fields

#### Scenario: A Connection does not support the attachment
- **WHEN** a Generation request contains an image or document attachment and the
  mounted Connection does not declare the corresponding capability
- **THEN** llmfs rejects the request before provider dispatch
- **AND** it does not silently send only an attachment placeholder to the model

#### Scenario: An adapter cannot represent the attachment reference
- **WHEN** an attachment passes the Connection capability check but its reference
  cannot be encoded by the selected provider adapter
- **THEN** the provider adapter rejects the request before dispatch
- **AND** it does not substitute an attachment placeholder for the typed input

#### Scenario: A caller submits a retired provider input override
- **WHEN** a Generation request contains `responses_input_items`,
  `chat_completions_messages`, or `anthropic_messages` in `extra_params`
- **THEN** the owning provider adapter rejects the request before dispatch
- **AND** the error directs the caller to provider-neutral typed message parts
- **AND** no retired override is forwarded or restored as a parallel input path

### Requirement: Connections expose finite-choice evaluation independently of generation
A reachable Connection SHALL advertise finite-choice evaluation only when its captured provider callable supports it. Its evaluation allocation SHALL reuse the Connection operation lifecycle with independent versioned request/result DTOs and quota. Unsupported evaluation SHALL fail before provider dispatch and SHALL NOT fall back to generation.

#### Scenario: An evaluation is submitted
- **WHEN** a caller opens a supported Connection's evaluate allocation file ReadWrite and commits a valid choice.v1 document through data clunk
- **THEN** exactly one operation evaluates the original input against unique submitted candidate IDs
- **AND** events returns Selected of a submitted ID or NoMatch with schema and captured provider/model provenance
- **AND** the operation emits no assistant prose, Tool call or command

#### Scenario: Invalid or unsupported request
- **WHEN** schema/version, candidate IDs, document bounds, controls or requested capability are invalid
- **THEN** no provider call starts and the operation is rejected or unavailable through its owning lifecycle
- **AND** generation's current DTO remains unchanged

#### Scenario: Provider response evidence is malformed
- **WHEN** a completed evaluation response has invalid JSON, captured model provenance, candidate distribution or bounded response content
- **THEN** the adapter and llmfs preserve a bounded malformed-evaluation failure distinct from provider unavailability
- **AND** no response body, secret, selection or invalid usage is published as successful evidence
- **AND** the operation is not retried or replaced implicitly

#### Scenario: Evaluation cancellation or deadline
- **WHEN** cancellation or the bounded deadline occurs while waiting for the provider lock or while evaluation is in flight
- **THEN** the operation terminates without later result publication or implicit retry/fallback
- **AND** duplicate commits and Connection replacement cannot cause a second dispatch or change captured authority

#### Scenario: Metering has no billing evidence
- **WHEN** token usage or billing provenance is unavailable
- **THEN** the affected measurement remains unknown rather than an invented zero
- **AND** evaluation uses its own allocation quota without changing generation counts

#### Scenario: Evaluation-only callable rejects generation allocation
- **WHEN** a captured callable supports evaluation but not generation
- **THEN** its capability projection exposes that distinction
- **AND** generation allocation fails before provider dispatch or generation quota reservation

### Requirement: Evaluation profiles preserve Host credential and generation ownership
TypeSafe Connection profiles SHALL use the existing Host credential store and forward finite-choice evaluation through callable wrappers. Each new request SHALL resolve current credential authority. Evaluation-only profiles SHALL NOT replace generation defaults, Process selections or captured generation bindings. Callable publication SHALL retain pinned provider/model provenance without exposing secrets.

#### Scenario: Credential revoked after callable capture
- **WHEN** a Host secret is removed after an evaluation callable was captured
- **THEN** a subsequent evaluation fails before provider dispatch
- **AND** the revoked secret is not recovered from the captured configuration

#### Scenario: Evaluation profile is published
- **WHEN** a valid pinned TypeSafe profile with an available Host credential is published
- **THEN** llmfs evaluate calls reach the evaluation adapter and return pinned provenance
- **AND** choosing that profile as generation default or Process generation selection fails without changing the prior binding
- **AND** saved Agent configuration and Connection metadata omit secret bytes

### Requirement: Connections expose typed decision evaluation through decide
Any reachable callable Connection in `alan-llmfs` (`accounts/<account>/call/<model>`,
`pools/<pool>`, or bound `/mnt/llm/{default,system1,system2}`) SHALL expose
`decide` using the clone-via-open ReadWrite lifecycle (`data` commit-on-clunk,
`events`, `ctl` abort, `status`) with `decision.v1` over untrusted `state`,
rejecting unsupported Connections at dial time with `ErrorCode::Unsupported`.

#### Scenario: A decision operation succeeds over decide
- **WHEN** a caller opens `decide` ReadWrite on a decision-capable Connection or
  pool (such as `/mnt/llm/system1/decide`) and commits a valid `decision.v1`
  request containing `predicate`, `choice`, and `score` questions on `data` clunk
- **THEN** `alan-llmfs` dispatches one `decide()` operation against the
  selected candidate within its bounded `deadline_ms` (`1..=30_000`)
- **AND** `events` emits one terminal `decision.v1` record carrying typed
  `answers`, explicit `calibration`, actual `account`/`provider`/`model`
  provenance, and `usage` (`null` when unavailable, never invented zero)
- **AND** no assistant prose or Tool calls are emitted

#### Scenario: Unsupported Connection rejects decide at dial time
- **WHEN** a caller opens `decide` on a Connection or pool whose candidates all
  report `supports_decisions() == false`
- **THEN** `open` fails immediately with `ErrorCode::Unsupported`
- **AND** no operation directory is allocated and no generation fallback runs

#### Scenario: Malformed decision request fails at commit time
- **WHEN** a caller commits an unversioned document, unknown schema, unknown
  field, document exceeding 1 MiB, out-of-bounds `deadline_ms`, or invalid
  `score` levels to `data`
- **THEN** `data` clunk fails with `ErrorCode::BadRequest`, `status` becomes
  `rejected`, and no provider request is dispatched

#### Scenario: Decision times out or is aborted via ctl
- **WHEN** `deadline_ms` expires or a caller writes `abort` to `ctl` while
  waiting on the provider lock or awaiting `decide()`
- **THEN** the operation terminates with `decision_timeout` or `aborted`
- **AND** neither timeout nor cancellation triggers candidate retry or fallback

#### Scenario: Provider returns malformed decision evidence
- **WHEN** the provider returns `MalformedDecisionResponse` or an answer that
  fails `DecisionRequest::validate_response()`
- **THEN** `alan-llmfs` records a terminal error with
  `malformed_decision_response` or `invalid_decision_answer`
- **AND** no retry/fallback occurs and no unvalidated answer, secret, or raw
  provider body is published

### Requirement: Decision metering and capabilities are independent of generation
`alan-llmfs` SHALL advertise decision support (`decisions.v1` and
`decisions.calibration`) in `providers/<provider>/capabilities` and
`connections/<conn>/capabilities` alongside `generation` and
`evaluation.choice_v1`. `ConnectionLimits` SHALL enforce an independent
`max_decisions: Option<u64>` quota metered as `decision_starts` in
`connections/<conn>/meter`, failing exhausted opens at dial time with
`ErrorCode::NoAccess`.

#### Scenario: Capabilities report decision support and calibration
- **WHEN** a caller reads `connections/<conn>/capabilities` for a registered
  Connection
- **THEN** the document reports `decisions.v1` and `decisions.calibration`
  matching the captured provider's `supports_decisions()` and
  `decision_calibration()`
- **AND** `generation` and `evaluation.choice_v1` fields remain preserved

#### Scenario: Decision budget is enforced independently
- **WHEN** a Connection is registered with `ConnectionLimits { max_decisions:
  Some(2), .. }` and two `decide` allocations have already opened
- **THEN** a third open of `connections/<conn>/decide` fails with
  `ErrorCode::NoAccess`
- **AND** `connections/<conn>/meter` reports `limits.max_decisions == 2` and
  `meter.decision_starts == 2` while `generation_starts` and
  `evaluation_starts` remain unaffected

### Requirement: Accounts and pools expose duck-typed callable Connections
`/mnt/llm/accounts/<account>/call/<model>` and `/mnt/llm/pools/<pool>` SHALL
expose the identical callable file layout (`clone`, `evaluate`, `decide`,
`capabilities`, `meter`, and `g<n>/{data,events,ctl,status}`). Callers consuming
a bound role path SHALL NOT branch on whether the target is an account or pool.

#### Scenario: Consumer switches seamlessly between account and pool
- **WHEN** a role bind changes from `/mnt/llm/accounts/acc1/call/gpt-5.4` to
  `/mnt/llm/pools/coding`
- **THEN** the caller opens `clone`, `decide`, `capabilities`, and `meter`
  under `/mnt/llm/default` without branching on target kind

### Requirement: Pool routing executes pre-stream failover and explicit cross-model fallback
`PoolRouter` SHALL order eligible candidates from `rules` using `ordered`,
`quota_aware`, or `calibrated_first` strategies while respecting `CooldownTable`,
`AffinityTable`, account enabled state, and explicit pins (`pin <account>`).
Pre-stream retryable failures record cooldowns and fail over; mid-stream,
`BadRequest`, `MalformedDecisionResponse`, `Cancelled`, and `TimedOut` fail
closed with zero retry.

#### Scenario: Pre-stream rate limit fails over to second account
- **WHEN** the first account in a same-model pool returns pre-stream
  `CreditExhausted`, `QuotaWindowExhausted`, `RateLimited`, `AuthFailed`, or
  `UpstreamUnavailable`
- **THEN** `PoolRouter` records a cooldown in `CooldownTable`, emits cooldown
  and fallback events on `/mnt/llm/events`, and transparently retries the next
  eligible account

#### Scenario: Explicit cross-model fallback reports provenance
- **WHEN** all same-model accounts are exhausted and pool rules configure an
  explicit cross-model fallback candidate
- **THEN** `PoolRouter` dispatches to the fallback model, emits an observable
  fallback event and notice, and records `actual_account`, `actual_provider`,
  `actual_model`, and `calibration`

#### Scenario: Non-retryable error fails closed
- **WHEN** a candidate fails mid-stream or returns `BadRequest`,
  `MalformedDecisionResponse`, `Cancelled`, or `TimedOut`
- **THEN** `PoolRouter` does not retry or fall back and fails closed immediately

### Requirement: Role bindings project capability boundaries via namespace bind
Named roles (`default`, `system1`, `system2`) SHALL be projected into each
Process namespace by binding the target callable Connection or pool onto
`/mnt/llm/default`, `/mnt/llm/system1`, and `/mnt/llm/system2`. Switching roles
SHALL rebind the role target; withholding a capability SHALL omit the bind.

#### Scenario: Withholding system1 omits bind
- **WHEN** a child Agent Process is spawned without `system1` authority
- **THEN** `/mnt/llm/system1` is absent in its namespace
- **AND** attempts to walk `/mnt/llm/system1` fail cleanly with `NotFound`

### Requirement: llmfs exposes runtime quota, cooldown, control, and event stream files
`alan-llmfs` SHALL expose inspectable quota, cooldown, rules, status, affinity,
and `/mnt/llm/events` (`FileKind::Stream`) surfaces alongside writable `ctl`
files on `/mnt/llm/ctl`, `/mnt/llm/accounts/<account>/ctl`, and
`/mnt/llm/pools/<pool>/ctl`. `/mnt/llm/accounts/<account>/quota` SHALL serve
the backward-compatible enriched `AccountQuotaSnapshot` JSON without secrets.

#### Scenario: Operator updates account and pool state via ctl files
- **WHEN** an operator writes `refresh-quota`, `refresh-quota-if-stale [secs]`,
  `clear-cooldown`, `disable`, or `enable` to `accounts/<account>/ctl`,
  `clear-affinity`, `pin <account>`, or `unpin` to `pools/<pool>/ctl`, or
  `reload`, `refresh-all-quotas`, or `refresh-stale-quotas [secs]` to
  `/mnt/llm/ctl`
- **THEN** `alan-llmfs` applies the control update, reflects health and ordering
  in `status`/`quota`/`cooldown`, and emits events on `/mnt/llm/events`

#### Scenario: Quota file exposes backward-compatible enriched snapshot fields
- **WHEN** a caller reads `/mnt/llm/accounts/<account>/quota`
- **THEN** the JSON preserves `preset`, `captured_at_unix`, `availability`,
  `windows`, and `balance` while optionally including `active_captured_at_unix`,
  `refusal_captured_at_unix`, `source`, `balances`, `reported_spend`, `meta`,
  `local_usage`, and per-window `label`, `window_secs`, and `source` with zero
  secret material

### Requirement: llmfs merges passive rate-limit signals and meters local usage without clobbering
`LlmFs::merge_passive_quota` SHALL merge live response headers and
subscription-limit states into `/mnt/llm/accounts/<account>/quota` without
overwriting active-API balances, active windows, or reported spend. Settled
operations SHALL feed per-account usage deltas into `local_usage`, bumping the
`quota` file qid version on active, passive, or local-usage updates.

#### Scenario: Passive headers merge without clobbering active balance
- **WHEN** an account with an active-API reported balance receives an LLM
  response carrying `x-ratelimit-*` or `anthropic-ratelimit-*` headers and
  `LlmFs::merge_passive_quota` applies the observation
- **THEN** `/mnt/llm/accounts/<account>/quota` records the passive windows with
  `source: "passive_headers"` and bumps its qid version
- **AND** existing active-API `balance`, `balances`, `reported_spend`, and
  active windows remain intact

#### Scenario: Settled generation updates local usage without fabricating balance
- **WHEN** a Generation, Evaluation, or Decision settles on an account with
  reported `TokenUsage`
- **THEN** `alan-llmfs` records the usage delta for the local usage ledger and
  reflects updated `local_usage` on `/mnt/llm/accounts/<account>/quota`
- **AND** no upstream `balance` or quota `windows` limit is fabricated from
  local token counts

### Requirement: Callable meters distinguish transient Generation cooldowns
The version 1 callable meter MAY include a nullable `retry_after_secs` duration.
A positive hint SHALL describe an enabled account in a rate-limit or upstream
availability cooldown. A pool with a routable candidate SHALL withhold the hint.
The hint SHALL NOT authorize a Generation or expose additional account identity.

#### Scenario: Shared account is temporarily unavailable
- **WHEN** a clone open is definitively refused before allocation and the callable reports a short transient delay
- **THEN** the client may wait within its retry budget, honoring cancellation, before requesting a new authorized open
- **AND** an ambiguous allocation, visible output or an authentication failure alone cannot use this path
