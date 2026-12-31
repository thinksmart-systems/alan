# Spec Delta

## MODIFIED Requirements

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
  and `balance` while optionally carrying `source` (`active_api` |
  `passive_headers` | `unsupported`), `balances` (multi-currency, `account` vs
  `api_key` scope, `granted`/`topped_up`, `limit`/`used`/`remaining`),
  `reported_spend` (`currency`, `daily`, `weekly`, `monthly`, `total`),
  non-secret `meta` (`plan`, `is_available`, `console_url`, `detail_code`),
  `local_usage` (`today`, `last_7d`, `last_30d`, `updated_at_unix`), and
  per-window `label`, `window_secs`, and `source`

## ADDED Requirements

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
