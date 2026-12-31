## Context

Alan's file-native provider architecture ([ADR-0065](../../../../docs/adr/0065-file-native-provider-accounts-quotas-and-routing.md))
already separates pure wire drivers from first-party `ProviderPreset`s and
serves per-account snapshots at `/mnt/llm/accounts/<account>/quota` backed by
`<system-store>/connections/runtime/quotas.json`. However, the current
implementation stops at a minimal v1 snapshot (`preset`, `captured_at_unix`,
`availability`, `windows`, `balance`) with four simple probes, no live passive
header wiring from wire clients into `alan-llmfs`, no local usage ledger, no
SWR refresh coordination, and partial UI rendering in CLI, TUI, and `Alan.app`.

This design specifies a single, backward-compatible evolution across all four
layers—`crates/llm`, `crates/llmfs` + `crates/service-manager` + `crates/os-host`,
and CLI/TUI/`Alan.app`—while keeping every trust boundary fail-closed.

## Goals / Non-Goals

### Goals

- Extend `AccountQuotaSnapshot` JSON backward-compatibly so all existing
  consumers continue parsing `preset`, `captured_at_unix`, `availability`,
  `windows`, and `balance` without breaking.
- Probe all 9 first-party presets plus Moonshot/Kimi and SiliconFlow custom
  endpoints honestly under strict `same_quota_origin`, zero fabricated zeros,
  and zero secret leakage.
- Capture live passive rate-limit headers (including OpenAI duration strings and
  Anthropic RFC3339 + unified `5h`/`7d` headers) from wire clients and merge
  them non-destructively with active API snapshots.
- Support optional read-only OpenAI and Anthropic Admin billing keys behind Host
  `SecretStore` (`billing_credential_id`) for authoritative `reported_spend`.
- Persist a bounded 30-day per-account daily meter ledger
  (`runtime/usage_ledger.json`) surfaced explicitly as `local_usage`, separate
  from upstream balances.
- Coordinate SWR caching (120s TTL), single-flight per-account deduplication,
  `429`/`5xx` exponential backoff, immediate post-login probing, and post-turn
  debounced refresh.
- Deliver complete UI parity across `alan account`, TUI (status bar including
  pools, `/quota`, `Ctrl+T`), and `Alan.app` (`Settings -> Accounts`, Account
  Detail Quota & Usage card, and `Inspector -> Usage`).

### Non-Goals

- Never scrape `~/.codex/auth.json` or call unofficial ChatGPT web endpoints
  (such as `chatgpt.com/backend-api/wham/usage`); ChatGPT strictly follows the
  official Sign in with ChatGPT (SIWC) boundary (Option A).
- Never invent zero balances, fabricate subscription caps, or convert local
  token counts into upstream `balance` or `windows`.
- Never write primary API keys, OAuth tokens, Admin billing keys, raw JWTs, or
  raw upstream error bodies into `/mnt/llm`, System Store files, CLI argv, logs,
  or GUI state.
- Never add a private SQLite/business database or direct System Store file I/O
  in `apps/alan-gui`.

## Decisions

### 1. Backward-compatible `AccountQuotaSnapshot` JSON schema

Extend `crates/llm/src/quota/model.rs` while keeping existing JSON keys
unchanged:

```json
{
  "preset": "openrouter",
  "captured_at_unix": 1767080000,
  "availability": "reported",
  "source": "active_api",
  "balance": { "kind": "reported", "amount": 42.5, "currency": "USD" },
  "balances": [
    {
      "scope": "account",
      "currency": "USD",
      "remaining": 42.5,
      "limit": 100.0,
      "used": 57.5
    },
    {
      "scope": "api_key",
      "currency": "USD",
      "remaining": 15.0,
      "limit": 20.0,
      "used": 5.0,
      "reset_period": "monthly"
    }
  ],
  "windows": [
    {
      "id": "5h",
      "label": "5-hour rolling",
      "unit": "percent",
      "limit": 100.0,
      "used": 32.0,
      "remaining": 68.0,
      "resets_at_unix": 1767098000,
      "window_secs": 18000,
      "source": "active_api"
    }
  ],
  "reported_spend": {
    "currency": "USD",
    "daily": 1.25,
    "weekly": 8.40,
    "monthly": 24.10,
    "total": 57.50
  },
  "meta": {
    "plan": "pro",
    "is_available": true,
    "console_url": "https://openrouter.ai/settings/credits"
  },
  "local_usage": {
    "updated_at_unix": 1767080000,
    "today": { "requests": 12, "input_tokens": 48000, "output_tokens": 9200, "cached_tokens": 18000, "known_cost_usd": 0.14 },
    "last_7d": { "requests": 94, "input_tokens": 390000, "output_tokens": 71000, "cached_tokens": 140000, "known_cost_usd": 1.12 },
    "last_30d": { "requests": 310, "input_tokens": 1250000, "output_tokens": 230000, "cached_tokens": 450000, "known_cost_usd": 3.85 }
  }
}
```

Key schema rules:

- `preset`: preserves `preset: ProviderPreset` on `AccountQuotaSnapshot` for
  backward compatibility (serializing as the canonical preset string).
- `source`: `Option<QuotaSource>` (`ActiveApi` -> `"active_api"`,
  `PassiveHeaders` -> `"passive_headers"`, `Unsupported` -> `"unsupported"`).
  Omitted when `None`; missing on legacy v1 JSON deserializes cleanly as `None`.
- `balances`: `Vec<BalanceBreakdown>` with `scope` (`BalanceScope::Account` ->
  `"account"`, `BalanceScope::ApiKey` -> `"api_key"`), `currency`, and optional
  `remaining`, `limit`, `used`, `granted`, `topped_up`, `resets_at_unix`, and
  `reset_period`. Omitted when empty.
- `reported_spend`: `Option<ReportedSpend>` (`currency`, `daily`, `weekly`,
  `monthly`, `total`). Distinct from `local_usage`.
- `meta`: `Option<AccountQuotaMeta>` (`plan`, `is_available`, `console_url`,
  `detail_code`). Validated non-secret only; never carries emails, user IDs,
  raw JWTs, or keys.
- `local_usage`: `Option<LocalUsageSummary>` (`today`, `last_7d`, `last_30d`,
  `updated_at_unix`, each bucket a `UsageTotals` carrying `requests`,
  `input_tokens`, `output_tokens`, `cached_tokens`, and `known_cost_usd: Option<f64>`).
  Populated solely from Alan's durable meter ledger; never populates `balance`
  or `windows`.
- `QuotaWindow`: adds optional `label: Option<String>`,
  `window_secs: Option<u64>`, and `source: Option<QuotaSource>`.
- `AccountQuotaSnapshot::from_json(&Value)` (plus `merge_passive`,
  `merge_active`, and `has_reported_data`) lives in `crates/llm/src/quota` and
  is shared by `crates/service-manager/src/connection/quota.rs` so v1 and v2
  `runtime/quotas.json` records round-trip losslessly.

### 2. Per-provider honest probing and custom-host matrix

All HTTP probes use bounded timeouts (`10s`), disable secret logging, enforce
`same_quota_origin(account_endpoint, probe_url)`, and return degraded snapshots
instead of errors that could disrupt routing.

| Target | Strategy & Endpoints | Extracted Fields & Degradation Rules |
| --- | --- | --- |
| `openrouter` | Dual `Active`: `GET /api/v1/key` (always) + `GET /api/v1/credits` (best-effort) | `/key` -> `api_key` balance (`limit`, `limit_remaining`, `usage`), `reported_spend` (`usage_daily`, `usage_weekly`, `usage_monthly`, `usage`), `meta.plan` (`free` when `is_free_tier`), `meta.console_url`. `/credits` -> top-level `balance` + `account` entry in `balances`. On `/credits` HTTP `403`, retain all `/key` metrics with `availability: reported` and `meta.detail_code = "key_scope_only"`. |
| `opencode_go` | `Active`: `GET /zen/go/v1/usage` + best-effort `GET /console/api/billing/status` (pass `x-opencode-org-id` when managed OAuth stores `org_id`) | Parse `{ usage: { rolling, weekly, monthly } }` (`percent` used -> `remaining = (100 - percent).clamp(0, 100)`, `used = percent`, `limit = 100`, `unit: percent`, ISO-8601 `resetsAt`, `window_secs`, human `label`) + legacy array fallback. Billing status adds `balanceMicroCents / 1e8` USD; 403/error degrades silently without dropping windows. |
| `opencode_zen` | `BestEffort`: `GET https://opencode.ai/console/api/billing/status` (pass `x-opencode-org-id` when managed OAuth) | If API key is literal `"public"` (free tier), skip active HTTP probe and emit `meta.plan = "free"`, `availability: unknown`, `source: unsupported` (no fake balance). On HTTP `403`/error, degrade silently to `unknown`. |
| `deepseek` | `Active`: `GET /user/balance` | Parse all `balance_infos` entries (`CNY`, `USD`, etc.) into `balances` with `remaining` (`total_balance`), `granted` (`granted_balance`), `topped_up` (`topped_up_balance`). Pick primary non-zero balance for top-level `balance` (or first entry if all zero). Preserve `is_available` in `meta.is_available` and set `meta.console_url`. |
| `commandcode` | `BestEffort`: `GET /alpha/whoami` + `GET /alpha/billing/credits?orgId=...` | Set `QuotaUnit::Currency`, `window_secs` (`18000` for `5h`, `604800` for `7d`), and human labels on `fiveHour`/`weekly` windows; parse ISO-8601 and numeric ms/s `resetAt`; preserve `monthlyCredits`/`purchasedCredits`/`freeCredits` breakdown in `balances` alongside summed USD `balance`. |
| `chatgpt` (Option A) | `Passive` (strict official SIWC boundary — NO `~/.codex/auth.json`, NO `chatgpt.com/backend-api/wham/usage`) | Surface non-secret `StoredChatgptAuth.plan_type` in `meta.plan`, official console URL in `meta.console_url`, live passive `x-codex-*` / `x-ratelimit-*` / `retry-after` windows, subscription-limit error codes (`subscription_sharing_usage_limit_exceeded` / workplace variant) in `meta.detail_code` + cooldown, and `local_usage`. |
| `openai` | `Passive` + optional read-only Admin billing key (`GET https://api.openai.com/v1/organization/costs`) | Live passive `x-ratelimit-*` (supporting Go-style duration strings such as `6m0s`, `1h2m3s`, `500ms`, plus Unix seconds) + `retry-after` + console URL + `local_usage`. When `billing_credential_id` is configured and endpoint origin matches `https://api.openai.com`, probe `/v1/organization/costs` for `daily`/`weekly`/`monthly` into `reported_spend`. |
| Anthropic (`anthropic_messages` on `api.anthropic.com`) | `Passive` + optional read-only Admin billing key (`GET https://api.anthropic.com/v1/organizations/cost_report`) | Live passive `anthropic-ratelimit-{requests,tokens,input-tokens,output-tokens}-{limit,remaining,reset}` (RFC3339) and `anthropic-ratelimit-unified-{5h,7d}-{status,reset,utilization}` + `retry-after` + console URL + `local_usage`. When `billing_credential_id` is configured and endpoint origin matches `https://api.anthropic.com`, probe `/v1/organizations/cost_report` into `reported_spend`. |
| `vertex_gemini` & `typesafe` | `Passive` | Live passive headers (`x-ratelimit-*`, `retry-after`) when returned, non-secret metadata (GCP `project_id` + Cloud Console URL for Vertex; TypeSafe console URL for Jev), and `local_usage`. |
| Custom well-known hosts | `BestEffort` (strict `same_quota_origin` matching `base_url`) | Moonshot/Kimi (`api.moonshot.cn`, `api.moonshot.ai`): `GET {origin}/v1/users/me/balance` (`available_balance`, `voucher_balance`, `cash_balance`). SiliconFlow (`api.siliconflow.cn`, `api.siliconflow.com`): `GET {origin}/v1/user/info` (`data.totalBalance`, `data.balance`, `data.chargeBalance`). Failures degrade silently to `unknown` / passive headers + `local_usage`. |

Probe entrypoints in `crates/llm/src/quota/probe.rs` and
`crates/llm/src/routing/preset.rs`:
- `QuotaProbeCredential { bearer, extra_headers }` (with redacted `Debug`)
  passed via `QuotaProbe::probe_with_credential(&self, Option<&QuotaProbeCredential>)`
  so OpenCode Go/Zen managed OAuth forwards `("x-opencode-org-id", org_id)`
  from `alan_llm::resolve_opencode_oauth_auth_parts`.
- `probe_custom_endpoint_quota(client, base_url, credential)` for strict HTTPS
  exact-host probes (`api.moonshot.{cn,ai}`, `api.siliconflow.{cn,com}`).
- `probe_openai_admin_costs(client, base_url, admin_key)` and
  `probe_anthropic_admin_costs(client, base_url, admin_key)` for optional
  read-only Admin billing keys strictly gated to official HTTPS origins
  (`https://api.openai.com` / `https://api.anthropic.com`).
- `ProviderPreset::console_url(self)` and `console_url_for(preset, driver, base_url)`
  supplying official billing console URLs for `AccountQuotaMeta.console_url`,
  while `ConnectionService` enriches `AccountQuotaMeta.plan` (e.g., ChatGPT
  `StoredChatgptAuth.plan_type`, OpenCode Zen `"free"` for `"public"` key) and
  honest `source`/`detail_code` for passive-only accounts.

### 3. Optional read-only Admin billing keys (`billing_credential_id`)

- Store only the opaque `billing_credential_id` in `ConnectionProfile.settings`
  (or optional field on `ConnectionProfile`, validated non-empty identifier) and
  store the secret exclusively in Host `SecretStore` under that opaque ID.
- CLI surface:
  - `alan account set-billing-key <account> [--api-key-stdin]` (reads masked
    terminal input or first line of stdin, stores in Host `SecretStore`, updates
    `billing_credential_id`, triggers immediate best-effort quota probe).
  - `alan account clear-billing-key <account>` (clears `billing_credential_id`
    and deletes unshared secret from Host `SecretStore`).
- `alan account remove <account>` cleans up any unshared `billing_credential_id`
  secret alongside the primary credential.
- Only OpenAI (`api.openai.com`) and Anthropic (`api.anthropic.com`) endpoints
  accept and dispatch `billing_credential_id` probes, strictly gated by
  `same_quota_origin`.

### 4. Passive header capture, active+passive merge, and 30-day usage ledger

- **Passive observation path**:
  - Extend `RateLimitHeaders` in `crates/llm/src/quota/passive.rs` (backed by
    `crates/llm/src/quota/time.rs`) with `RateLimitHeaders::from_headers_at(headers, now_unix)`
    supporting Go/OpenAI duration strings (`"12ms"`, `"1s"`, `"500ms"`, `"6m0s"`,
    `"1h2m3.5s"`, `"2d3h"`), RFC3339 timestamps, Anthropic
    `anthropic-ratelimit-*` and `anthropic-ratelimit-unified-{5h,7d}-*`, and
    `x-codex-*` headers.
  - Define push-based `PassiveQuotaSignal { status, headers, observed_at_unix, detail_code }`
    and `QuotaSignalSink = Arc<dyn Fn(PassiveQuotaSignal) + Send + Sync>`,
    configured on `ProviderConfig` via `.with_quota_sink(sink)` and wired
    through `create_provider` into all 7 HTTP wire clients
    (`ChatgptResponsesClient`, `OpenAiResponsesClient`,
    `OpenAiChatCompletionsClient`, `AnthropicMessagesClient`,
    `OpenRouterClient`, `GoogleGeminiGenerateContentClient`,
    `TypesafeEvaluationClient`). Clients emit signals on non-empty rate-limit
    headers or `402`/`429`/ChatGPT `subscription_sharing_*` errors without
    altering streaming wire chunks.
  - `ConnectionService` and `ProductLlmClientFactory` (`crates/os-host/src/boot.rs`,
    `crates/service-manager/src/runtime/config.rs`) bind a per-account
    `QuotaSignalSink` on each published callable that forwards signals directly
    into `llmfs.merge_passive_quota(account_id, signal)`.
- **Non-clobbering merge semantics**:
  - `LlmFs::merge_passive_quota(account, signal)` (delegating to
    `AccountQuotaSnapshot::merge_passive`):
    - Never overwrites an existing active-API `balance`, `balances`,
      `reported_spend`, or `QuotaSource::ActiveApi` windows.
    - Upserts passive windows (`source: PassiveHeaders`) by `id` (pruning
      expired passive windows), preserves existing `meta` fields while
      updating error `detail_code` and `is_available = Some(false)` on
      exhaustion/rejection signals, sets `availability = Reported` when any
      metric exists, and preserves `local_usage`.
    - Marks the account dirty on a watch/notify channel consumed by
      `QuotaWorker` so passive snapshots flush boundedly (`<= 30s` on normal
      headers, immediate flush on `402`/`429`/quota-exhaustion) to
      `runtime/quotas.json`.
  - `LlmFs::merge_active_quota(account, fresh)` (delegating to
    `AccountQuotaSnapshot::merge_active`):
    - Replaces active-API `balance`, `balances`, `reported_spend`, `meta`, and
      active windows with `fresh`.
    - Preserves still-fresh passive windows (`source == Some(PassiveHeaders)`
      and not expired against `fresh.captured_at_unix`) and reattaches the
      current `local_usage` summary.
- **Durable 30-day `runtime/usage_ledger.json`**:
  - Owned by `ConnectionStore` (`crates/service-manager/src/connection/usage_ledger.rs`)
    under `<system-store>/connections/runtime/usage_ledger.json`, atomically
    persisted under the store lock.
  - Schema: `{ "version": 1, "accounts": { "<id>": { "days": { "YYYY-MM-DD": { "requests": u64, "input_tokens": u64, "output_tokens": u64, "cached_tokens": u64, "known_cost_usd": f64? } } } } }`.
  - Automatically prunes days older than 30 UTC days before write.
  - `alan-llmfs` records settled token usage deltas per account (`record_account_usage`)
    into an accumulator drained by `QuotaWorker` into
    `ConnectionStore::record_usage_entry(...)`, which updates
    `runtime/usage_ledger.json` and refreshes `local_usage` on live
    `/mnt/llm/accounts/<account>/quota` snapshots.

### 5. SWR caching, single-flight dedup, backoff, and refresh triggers

- **SWR (`--stale-secs` / 120s UI TTL)**:
  - Export `probe_and_persist_stale_account_quotas(bindings, account, stale_secs, managed_auth, resolve_secret)`
    with in-process per-account single-flight deduplication (keeping existing
    `probe_and_persist_account_quotas*` signatures working). When `stale_secs > 0`,
    skip accounts whose persisted `captured_at_unix` is fresher than `stale_secs`;
    `stale_secs == 0` forces refresh.
  - Add `RuntimeCommand::RefreshStaleQuotas { account: Option<String>, stale_secs: u64 }`
    and `ctl` command `refresh-stale-quotas [secs]` on `/mnt/llm/ctl` and
    `refresh-quota-if-stale [secs]` on `accounts/<account>/ctl` so live Hosts
    perform non-blocking SWR refreshes over `aP`.
- **Single-flight deduplication**:
  - Maintain a per-account in-flight guard inside `QuotaRefresher` /
    `QuotaWorker` and `probe_and_persist_stale_account_quotas` so concurrent
    refresh requests for the same account coalesce cleanly instead of sending
    duplicate upstream requests.
- **`429` / `5xx` exponential backoff**:
  - Track per-account probe backoff in `QuotaWorker` when automatic probes
    degrade to `Unavailable` (`5m -> 15m -> 30m`, honoring upstream
    `Retry-After` on `429`), cleared on manual refresh.
- **Immediate post-login & post-turn debounced triggers**:
  - After successful `alan login`, `alan account login`, `alan account add`
    (with credential), or `alan account set-billing-key`, invoke a bounded
    best-effort quota probe (or `refresh-quota` on live Host) immediately so the
    user sees live plan/balance right away.
  - When a Generation settles on an active-probe account (`openrouter`,
    `deepseek`, `opencode_go`, `commandcode`) in `alan-llmfs`, notify
    `QuotaWorker` to schedule a debounced active refresh (`> 60s` since last
    active capture), coalescing rapid tool-loop turns into one refresh.

### 6. UI parity across CLI, TUI, and `Alan.app`

- **CLI (`crates/alan`)**:
  - `alan account quota [<account>] [--refresh] [--stale-secs <N>] [--json]`:
    - Iterates all configured profiles from `load_connections()` (not only keys
      present in `runtime/quotas.json`).
    - When `--stale-secs <N>` is supplied (without `--refresh`), refreshes only
      stale/missing accounts before rendering.
    - Renders relative reset countdowns (`in 2h 14m`, `in 4d 3h`), source
      (`active_api` / `passive_headers` / `unsupported`), freshness (`42s ago`),
      multi-currency/breakdown `balances`, `reported_spend`, `meta` (`plan`,
      `detail_code`, `console_url`), and separate `local_usage` (`today`/`7d`/
      `30d`).
  - `alan account list` and `alan account show` reflect the same multi-metric
    fields and show `billing_key=set|unset` when applicable.
- **TUI (`crates/tui`)**:
  - `read_routing_for_model` in `crates/tui/src/file_backed/routing.rs`:
    - When `binding.provider == "pool"`, inspect `/mnt/llm/pools/<pool>/status`
      to identify the active candidate account (`pin`, else `sticky`, else first
      eligible `order[0].account`, else `last_generation.actual_account`) and
      read `/mnt/llm/accounts/<candidate>/quota` + `cooldown` so the status bar
      shows `pool <name> · quota ...` instead of omitting quota!
  - `/quota` (`routing_flow.rs` + `foreground/routing.rs`):
    - Add `RoutingControl::RefreshStaleQuotas { account: Option<String>, stale_secs: u64 }`.
    - When opening `/quota`, display `Overview` immediately and trigger
      `RefreshStaleQuotas { account: None, stale_secs: 120 }` in the background
      when any account is missing or stale.
    - Enhance `Page::Account` detail lines with source/freshness, plan/detail
      code, all balances, ASCII window bars + relative reset countdowns + pace,
      reported spend, separate `Alan local usage`, console URL, and cooldown.
  - `Ctrl+T` Status panel (`status_panel.rs`):
    - Show active account (or active pool candidate) quota summary, source/
      freshness, primary window reset countdown, reported spend, and Alan local
      usage alongside Connection & Model.
- **`Alan.app` (`apps/alan-gui`)**:
  - `cli_bridge.rs` & `store_cli.rs`:
    - Add `refresh_quotas_sync(account: Option<&str>, stale_secs: Option<u64>)`
      calling `alan account quota --refresh` (for explicit Refresh) or
      `alan account quota --stale-secs 120` (for SWR on panel open), followed by
      `load_routing_sync()`.
    - Ensure `Settings -> Accounts` open and `Inspector -> Usage` open trigger
      SWR refresh non-blockingly while displaying cached `store.routing` right
      away; clicking `Refresh` or `Refresh quota` runs a real upstream probe.
  - `model/telemetry.rs` & `settings/routing/accounts.rs`:
    - Upgrade `format_quota_brief` into a multi-metric helper surfacing plan,
      primary balance and/or tightest window + relative reset, reported spend or
      local usage fallback, and freshness.
    - Add a dedicated **Quota & Usage** card in Account Detail with:
      - Source & freshness caption + `Refresh quota` button,
      - Multi-currency / scope / granted+topped-up balance rows,
      - Quota window rows with `meter(ratio)` bars, remaining/used readout,
        relative reset countdown, and pace indicator (`window_secs` elapsed vs
        usage fraction),
      - `Reported spend` section (plus optional OpenAI/Anthropic read-only
        billing key configure/remove controls piped via `run_alan_sync_with_stdin`
        with immediate buffer clearing),
      - Separate `Alan local usage` section (`Today` / `7d` / `30d`),
      - Clickable/copyable official billing console URL (`meta.console_url`).
  - `inspector.rs` & `settings/routing.rs`:
    - Add an **Active account quota** block inside `Inspector -> Usage` showing
      the active account (or active pool candidate) balance, tightest window
      meter + reset countdown, freshness/source, and Refresh trigger, visually
      separated from session Tokens and Limits.

## Risks / Trade-offs

- **Risk: Upstream quota API drift or unexpected 403/5xx shapes**
  - Mitigation: Every parser is pure, unit-tested against real and edge-case
    JSON fixtures, and degrades honestly to `Unknown`/`Unavailable` without
    blocking routing or fabricating zeros.
- **Risk: ChatGPT users expect web dashboard remaining percentages**
  - Mitigation: Preserve the official SIWC boundary explicitly (Option A: no
    `~/.codex/auth.json` scraping or `chatgpt.com/backend-api/wham/usage`),
    surface every official signal (JWT `plan_type`, live response headers,
    subscription-limit error state, official console link, and Alan's local
    usage ledger), and label the source honestly so nothing is misrepresented.
- **Risk: Billing Admin keys hold broader org read scope than inference keys**
  - Mitigation: Opt-in only per account, stored exclusively in Host
    `SecretStore` behind opaque `billing_credential_id`, piped over stdin in
    GUI/CLI, never written to System Store or `/mnt/llm`, and transmitted only
    when `same_quota_origin` matches official `api.openai.com` / `api.anthropic.com`.
- **Risk: Refresh storms from periodic ticks + UI opens + post-turn hooks**
  - Mitigation: Enforce 120s SWR TTL, per-account single-flight deduplication,
    post-turn debounce (`> 60s` since last active capture), and `429`/`5xx`
    exponential backoff (`5m -> 15m -> 30m`) inside `QuotaRefresher` /
    `QuotaWorker`.
- **Risk: Source-size ratchet (`<= 1,000` lines in root crates; `<= 1,500` in GUI)**
  - Mitigation: Keep parsers and time helpers split cleanly under
    `crates/llm/src/quota/` (`model.rs`, `time.rs`, `parse.rs`, `probe.rs`,
    `passive.rs`), place the usage ledger in its own module
    `crates/service-manager/src/connection/usage_ledger.rs`, and extract GUI
    quota card components into `apps/alan-gui/src/settings/routing/quota_card.rs`.
