# Spec Delta

## ADDED Requirements

### Requirement: Status bar resolves active pool candidate quota without crowding model identity
When the active model binding targets a routing pool (`binding.provider ==
"pool"`), the Rust inline TUI SHALL resolve the pool's active, pinned, or
sticky candidate account from `/mnt/llm/pools/<pool>/status` (or
`last_generation.actual_account`) and display that candidate's compact quota
alongside `pool <name>`, yielding quota details before model identity on narrow
viewports.

#### Scenario: Status bar shows active candidate quota when bound to a pool
- **WHEN** the active Agent Process binding is `pools/coding` whose pinned or
  sticky candidate account has a reported quota snapshot in `/mnt/llm`
- **THEN** the inline status bar renders `pool coding` together with that
  candidate's compact quota summary
- **AND** switching the active pool candidate updates the displayed quota
  without hiding the effective model

#### Scenario: Narrow viewport yields quota suffix before model identity
- **WHEN** terminal width cannot fit project context, model identity, active
  state, and the pool/account quota suffix simultaneously
- **THEN** secondary quota metadata yields space before model identity or
  active state

### Requirement: Slash quota auto-refreshes stale snapshots and shows full account breakdown
Opening `/quota` in the TUI SHALL render cached account snapshots immediately
and trigger a non-blocking background SWR refresh (120-second TTL) for missing
or stale accounts while keeping navigation responsive. Inspecting an account
SHALL display source, freshness, plan, balances, window bars with relative
reset countdowns and pace, reported spend, separate Alan local usage, console
URL, and cooldown.

#### Scenario: Opening /quota triggers SWR background refresh while rendering cached state
- **WHEN** the user invokes `/quota` while one or more active-probe accounts
  have missing or older-than-120s snapshots
- **THEN** `/quota` displays cached account rows immediately and runs a
  non-blocking stale-aware background refresh
- **AND** pressing `r` or selecting `Refresh quota` forces an immediate probe

#### Scenario: Account detail in /quota displays balances, windows, spend, and local usage
- **WHEN** the user opens an account inside `/quota`
- **THEN** the detail view shows quota source and freshness, plan and detail
  code, multi-currency/breakdown balances, ASCII window bars with relative
  reset countdowns and pace, reported spend, separate Alan local usage
  (`today`, `7d`, `30d`), official console URL, and cooldown state

### Requirement: Status panel distinguishes account quota and local usage from task budget
The `Ctrl+T` status panel SHALL display the active account's (or active pool
candidate's) quota summary, freshness/source, primary window reset countdown,
reported spend when available, and Alan local usage under Connection & Model,
keeping them distinct from session Task Budget without fabricating zeros.

#### Scenario: Ctrl+T status panel surfaces active account or pool candidate quota
- **WHEN** the user opens the `Ctrl+T` status panel during a session bound to
  either a direct account or a routing pool
- **THEN** Task Budget retains session consumption and limits while Connection
  & Model shows the active account or active pool candidate quota, freshness,
  reported spend, and Alan local usage honestly
