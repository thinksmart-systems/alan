# Spec Delta

## ADDED Requirements

### Requirement: Alan GUI coordinates SWR refresh and real upstream quota probes
Opening `Settings -> Accounts` or `Inspector -> Usage` in `Alan.app` SHALL
render cached routing state immediately and trigger a non-blocking SWR refresh
(120-second TTL) for missing or stale accounts. Clicking `Refresh` in Accounts
or `Refresh quota` in Account Detail SHALL execute a real upstream quota probe
before reloading `RoutingOverview`.

#### Scenario: Opening Accounts or Inspector Usage triggers non-blocking SWR refresh
- **WHEN** the user opens `Settings -> Accounts` or `Inspector -> Usage` while
  cached snapshots are older than 120 seconds or missing
- **THEN** `Alan.app` renders cached state immediately without a blocking wall
  and dispatches a background stale-aware refresh (`--stale-secs 120`)

#### Scenario: Clicking Refresh or Refresh quota probes upstream before reloading state
- **WHEN** the user clicks `Refresh` in `Settings -> Accounts` or `Refresh
  quota` in Account Detail
- **THEN** `Alan.app` runs a real upstream quota refresh (`alan account quota
  --refresh` or live `aP` `ctl`) before reloading `RoutingOverview`
- **AND** updated balances, windows, and freshness timestamps appear cleanly

### Requirement: Alan GUI Accounts list and detail render multi-metric Quota and Usage cards
`Settings -> Accounts` SHALL render multi-metric account summaries (plan,
balance and/or tightest window with relative reset, reported spend or local
usage, cooldown, freshness), and Account Detail SHALL include a Quota & Usage
card with window bars, pace, balance breakdowns, separate Alan local usage,
console link, and stdin-only optional billing admin key entry.

#### Scenario: Accounts list displays multi-metric quota, plan, cooldown, and freshness
- **WHEN** `Settings -> Accounts` renders configured accounts
- **THEN** each account row shows non-secret plan metadata when known, primary
  balance and/or tightest window with relative reset countdown, reported spend
  or Alan local usage fallback when balance is unavailable, cooldown pill, and
  freshness

#### Scenario: Account Detail displays Quota and Usage card with bars, pace, and console link
- **WHEN** the user opens an account in `Settings -> Accounts`
- **THEN** Account Detail renders a Quota & Usage card containing source and
  freshness badges, `Refresh quota`, multi-currency/scope/`granted`+`topped_up`
  balance rows, window meter bars with relative reset countdowns and pace
  indicators, `Reported spend`, a separate `Alan local usage` section (`Today`/
  `7d`/`30d`), and the official billing console URL

#### Scenario: Billing admin key entry uses stdin pipe and clears secret memory immediately
- **WHEN** the user configures an optional read-only OpenAI or Anthropic Admin
  billing key from Account Detail
- **THEN** `Alan.app` pipes the key exclusively over child process stdin
  (`alan account set-billing-key <id> --api-key-stdin`), never passes it in
  argv or persists it in GUI files, and clears the in-memory secret buffer
  immediately on save or close

### Requirement: Inspector Usage surfaces active account or pool candidate quota
`Inspector -> Usage` SHALL display the active account's (or active pool
candidate's) live quota summary, tightest window bar with relative reset
countdown, freshness/source, and Refresh trigger alongside session `Tokens`,
`Limits`, and `Model & routing` without fabricating zeros or conflating session
usage with upstream balance.

#### Scenario: Inspector Usage renders active quota distinctly from session consumption
- **WHEN** the user opens `Inspector -> Usage` for a focused session bound to
  an account or routing pool
- **THEN** `Alan.app` displays the active account (or active pool candidate)
  quota card separately from session `Tokens` and `Limits`
- **AND** unavailable upstream balances remain explicitly unavailable/unknown
  rather than synthetic zeros
