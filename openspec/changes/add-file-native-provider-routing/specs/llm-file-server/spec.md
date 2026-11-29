# Spec Delta

## MODIFIED Requirements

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

## ADDED Requirements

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
`/mnt/llm/pools/<pool>/ctl`.

#### Scenario: Operator updates account and pool state via ctl files
- **WHEN** an operator writes `refresh-quota`, `clear-cooldown`, `disable`, or
  `enable` to `accounts/<account>/ctl`, `clear-affinity`, `pin <account>`, or
  `unpin` to `pools/<pool>/ctl`, or `reload` / `refresh-all-quotas` to
  `/mnt/llm/ctl`
- **THEN** `alan-llmfs` applies the control update, reflects health and ordering
  in `status`/`quota`/`cooldown`, and emits events on `/mnt/llm/events`
