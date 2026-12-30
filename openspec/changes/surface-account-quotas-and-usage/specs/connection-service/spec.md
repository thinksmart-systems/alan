# Spec Delta

## MODIFIED Requirements

### Requirement: Connection Service persists directory-backed accounts, pools, roles, and runtime state
Connection Service SHALL store metadata under `<system-store>/connections/`
split into `accounts/<id>.toml`, `pools/<id>.toml`, `roles.toml`, and
`runtime/{quotas.json,cooldowns.json,usage_ledger.json}`, migrate legacy
`connections.toml` once after verification, and run `QuotaRefresher` without
exposing secrets.

#### Scenario: Runtime cooldowns and quotas persist across restarts
- **WHEN** `QuotaRefresher` updates an account snapshot, `PoolRouter` records a
  cooldown, or settled model calls record usage deltas
- **THEN** Connection Service persists sanitized snapshots under
  `<system-store>/connections/runtime/{quotas.json,cooldowns.json,usage_ledger.json}`
- **AND** restarted instances restore active cooldowns, v1/v2 quota snapshots,
  and 30-day local usage summaries without storing secret bytes

#### Scenario: Local usage ledger prunes expired days without fabricating balance
- **WHEN** `ConnectionStore` records usage deltas spanning more than 30 UTC days
  for an account without an upstream balance endpoint
- **THEN** daily buckets older than 30 UTC days are pruned before writing
  `runtime/usage_ledger.json`
- **AND** upstream `balance` remains `unknown` while `local_usage` exposes
  Alan-metered `today`, `last_7d`, and `last_30d` totals

## ADDED Requirements

### Requirement: QuotaRefresher enforces SWR freshness, single-flight dedup, backoff, and event triggers
`QuotaRefresher` SHALL enforce stale-while-revalidate freshness (`stale_secs`,
120-second UI default) on non-forced refreshes, per-account single-flight probe
deduplication, `429`/`5xx` exponential backoff honoring `Retry-After`,
immediate best-effort post-login probing, and per-account post-turn debounced
refresh on active-probe accounts.

#### Scenario: Concurrent refreshes deduplicate and honor SWR TTL and backoff
- **WHEN** concurrent callers request a stale-aware refresh for an account
  within the 120-second SWR window, while a probe is already in flight, or
  during `429`/`5xx` probe backoff
- **THEN** `QuotaRefresher` runs at most one in-flight upstream probe per
  account, skips fresh or backed-off accounts on non-forced requests, and
  returns the cached snapshot immediately

#### Scenario: Post-login and post-turn triggers refresh quotas without storms
- **WHEN** an operator finishes login or adds a credentialed account, or an
  active-probe account completes multiple rapid turns
- **THEN** Connection Service triggers an immediate best-effort post-login
  probe and coalesces post-turn refreshes behind a bounded per-account debounce
  window

### Requirement: Connection Service merges active probes, passive headers, and local usage safely
Connection Service SHALL keep active-API probes, passive response headers, and
Alan's local usage ledger distinct across updates and persistence. Passive
header observations MUST NOT overwrite active-API balances, active windows, or
reported spend; active probes SHALL preserve unexpired passive windows and
reattach `local_usage`.

#### Scenario: Active probe preserves fresh passive windows and attaches local usage
- **WHEN** an active probe updates an account that recently observed fresh
  passive rate-limit headers and accumulated local meter usage
- **THEN** Connection Service updates active balance, windows, spend, and
  metadata while keeping still-fresh passive windows and attaching `local_usage`

#### Scenario: Passive header update never overwrites active balance or spend
- **WHEN** a passive rate-limit header update arrives for an account with an
  active-API reported balance or reported spend
- **THEN** Connection Service updates only passive windows and error detail
  metadata without replacing the active balance, active windows, or spend
