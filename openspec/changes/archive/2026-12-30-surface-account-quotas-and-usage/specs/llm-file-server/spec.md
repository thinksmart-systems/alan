# Spec Delta

## MODIFIED Requirements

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
  `windows`, and `balance` while optionally including `source`, `balances`,
  `reported_spend`, `meta`, `local_usage`, and per-window `label`,
  `window_secs`, and `source` with zero secret material

## ADDED Requirements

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
