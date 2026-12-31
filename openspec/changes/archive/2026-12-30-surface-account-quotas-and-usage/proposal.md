## Why

[ADR-0065](../../../../docs/adr/0065-file-native-provider-accounts-quotas-and-routing.md)
introduced `AccountQuotaSnapshot`, `/mnt/llm/accounts/<account>/quota`, and
`runtime/quotas.json`, yet operators still encounter blind spots, stale data,
and silent degradation across providers and surfaces:

1. **Incomplete and brittle vendor probes**:
   - OpenRouter probes only `GET /api/v1/credits`, which returns HTTP `403` for
     non-provisioning API keys and degrades the entire snapshot to
     `unavailable` instead of reading `GET /api/v1/key`.
   - OpenCode Go parses only array-shaped usage payloads instead of the real
     `{ usage: { rolling, weekly, monthly } }` response with `percent` used and
     ISO-8601 `resetsAt`, does not forward `x-opencode-org-id` for managed
     OAuth, and ignores `/console/api/billing/status`.
   - OpenCode Zen is stuck as `Passive` instead of probing
     `/console/api/billing/status` (skipping the free `public` key).
   - DeepSeek drops secondary currency entries in `balance_infos` and omits
     `granted_balance`, `topped_up_balance`, and `is_available`.
   - Command Code leaves `QuotaWindow.unit` as `Unspecified`, rejects ISO-8601
     `resetAt` strings, and flattens credit buckets (`monthlyCredits`,
     `purchasedCredits`, `freeCredits`).
   - Passive providers (ChatGPT SIWC, OpenAI API, Anthropic API, Vertex AI,
     TypeSafe Jev) do not surface live response headers (`x-ratelimit-*`
     duration strings, `anthropic-ratelimit-*` RFC3339 and unified `5h`/`7d`
     headers, `x-codex-*`), non-secret account metadata (JWT `plan_type`, GCP
     `project_id`, billing console links), optional read-only Admin billing
     spend, or Alan's own local usage ledger.
   - Well-known custom-endpoint hosts (Moonshot/Kimi, SiliconFlow) have no
     same-origin balance probe.
2. **Missing passive merge, local usage ledger, and SWR freshness**:
   - Wire clients do not feed observed rate-limit headers into `alan-llmfs`,
     and `LlmFs::set_account_quota` overwrites snapshots wholesale instead of
     merging active and passive signals safely.
   - There is no durable 30-day local usage ledger distinguishing Alan-metered
     consumption from upstream balances.
   - `QuotaRefresher` lacks stale-while-revalidate (SWR) TTL coordination,
     single-flight deduplication, `429`/`5xx` exponential backoff, immediate
     post-login probing, and post-turn debounced refresh.
3. **UI blind spots across CLI, TUI, and `Alan.app`**:
   - `alan account quota` omits configured accounts without cached snapshots
     and prints raw Unix reset timestamps without relative countdowns, source,
     or freshness.
   - The TUI status bar skips quota display whenever the active binding is a
     routing pool, and `/quota` does not auto-refresh stale snapshots.
   - In `Alan.app`, clicking `Refresh` only reloads cached `runtime/quotas.json`
     without probing upstream, Account Detail has no dedicated Quota & Usage
     card, and `Inspector -> Usage` omits active account/pool quota.

## What Changes

Deliver honest, live, multi-metric account quota and usage visibility end to end
across `crates/llm`, `crates/llmfs`, `crates/service-manager`, `crates/os-host`,
`crates/alan`, `crates/tui`, and `apps/alan-gui` while preserving ADR-0051
secret isolation, ADR-0064 desktop boundaries, and ADR-0065 file-native truth:

1. **Backward-compatible enriched `AccountQuotaSnapshot` schema**:
   - Preserve existing `preset`, `captured_at_unix`, `availability`, `windows`,
     and `balance` fields on `/mnt/llm/accounts/<account>/quota` and
     `runtime/quotas.json`.
   - Add optional `source` (`active_api` | `passive_headers` | `unsupported`),
     `balances` (multi-currency, `account` vs `api_key` scope, `granted` +
     `topped_up`, `limit` / `used` / `remaining`), `reported_spend`
     (`currency`, `daily`, `weekly`, `monthly`, `total`), `meta` (`plan`,
     `is_available`, `console_url`, `detail_code`, strictly non-secret),
     `local_usage` (`today`, `last_7d`, `last_30d`, `updated_at_unix` from
     Alan's meter ledger, explicitly separate from upstream balance), and
     per-window `label`, `window_secs`, and `source`.
2. **Honest probing across all 9 first-party presets + well-known custom hosts**:
   - Enforce strict `same_quota_origin`, zero fabricated zeros, and zero secret
     leakage across every probe and passive parser.
   - Implement OpenRouter dual `/key` + best-effort `/credits` (`key_scope_only`
     on 403), OpenCode Go `{ usage: { rolling, weekly, monthly } }` +
     `x-opencode-org-id` + `/console/api/billing/status`, OpenCode Zen
     `BestEffort` billing status (skipping `public` free key), DeepSeek full
     `balance_infos` + `is_available`, Command Code `QuotaUnit::Currency` +
     ISO-8601/ms/s `resetAt` + credits breakdown, ChatGPT Option A (official
     SIWC boundary only: JWT `plan_type`, passive headers, subscription-limit
     state, console URL, local usage — never scraping `~/.codex/auth.json` or
     `chatgpt.com/backend-api/wham/usage`), OpenAI & Anthropic passive headers +
     optional read-only Host `SecretStore` Admin billing key (`billing_credential_id`)
     probing `/v1/organization/costs` and `/v1/organizations/cost_report`,
     Vertex AI & TypeSafe Jev passive headers + non-secret metadata + console
     URL + local usage, and strict same-origin Moonshot/Kimi and SiliconFlow
     custom-endpoint balance probes.
3. **Active + passive merge, 30-day local usage ledger, and SWR scheduling**:
   - Add `LlmFs::merge_passive_quota` (never clobbering active balances/windows)
     and active-merge semantics preserving fresh passive windows.
   - Persist a bounded 30-day per-account daily ledger at
     `<system-store>/connections/runtime/usage_ledger.json`.
   - Add SWR `--stale-secs` (120s UI TTL), per-account single-flight dedup,
     `429`/`5xx` exponential backoff, immediate post-login probe, and post-turn
     debounced refresh.
4. **Full CLI, TUI, and `Alan.app` parity**:
   - CLI: `alan account quota` (all configured accounts, `--stale-secs`,
     `--json`, relative reset countdowns, source/freshness), richer `list`/
     `show`, and `alan account set-billing-key` / `clear-billing-key`.
   - TUI: status bar pool active/sticky candidate quota, `/quota` SWR
     auto-refresh and detailed account view, and richer `Ctrl+T` status panel.
   - `Alan.app`: SWR refresh + real upstream Refresh action, multi-metric
     Accounts list, Account Detail Quota & Usage card (bars, pace, breakdown,
     billing key stdin flow, local usage, console link), and `Inspector -> Usage`
     active quota display.

## Capabilities

### New Capabilities

- None. This change extends existing provider, connection, llmfs, TUI, and
  desktop capabilities without creating duplicate owners.

### Modified Capabilities

- `provider-connection-contract`: Enrich `AccountQuotaSnapshot` with backward-compatible
  fields, specify honest active/passive probes across all 9 presets and
  well-known custom endpoints (including ChatGPT Option A and optional read-only
  Admin billing keys behind Host `SecretStore`), and update `alan account`
  quota/billing-key CLI contracts.
- `connection-service`: Add `runtime/usage_ledger.json` (30-day local meter
  ledger), active+passive merge persistence semantics, and `QuotaRefresher`
  SWR caching, single-flight dedup, `429`/`5xx` backoff, post-login probe, and
  post-turn debounced refresh.
- `llm-file-server`: Expose the enriched `/mnt/llm/accounts/<account>/quota`
  schema, non-clobbering `LlmFs::merge_passive_quota`, and live metering updates
  to `local_usage`.
- `rust-inline-tui`: Add pool candidate quota resolution in the status bar,
  `/quota` SWR auto-refresh and detailed quota breakdown, and `Ctrl+T` quota/
  local-usage summary.
- `file-tree-native-alan-gui`: Add SWR refresh + real upstream Refresh action,
  multi-metric Accounts list rows, Account Detail Quota & Usage card (bars,
  pace, optional stdin-piped billing key, local usage, console link), and
  `Inspector -> Usage` active quota section.

## Impact

- **Crates & Apps**:
  - Phase 1: `crates/llm` (`quota/{model,probe,parse,passive}.rs`, `routing/preset.rs`,
    wire clients for passive header capture).
  - Phase 2: `crates/llmfs` (`accounts.rs`, `lib.rs`, `generation/{stream,pool_exec}.rs`),
    `crates/service-manager` (`connection/{quota,store,project}.rs`, `connection_profile.rs`),
    `crates/os-host` (`boot.rs`, `secret_store.rs`, Host credential/metadata helpers).
  - Phase 3: `crates/alan` (`cli/{account,routing,login_providers}.rs`, `foreground/routing.rs`),
    `crates/tui` (`file_backed/{routing,routing_flow,status_bar,status_panel}.rs`),
    `apps/alan-gui` (`cli_bridge.rs`, `store_cli.rs`, `model/telemetry.rs`,
    `settings/routing/{mod,accounts}.rs`, `inspector.rs`).
- **Security & architecture invariants preserved**:
  - ADR-0051: Primary API keys, OAuth tokens, and optional Admin billing keys
    stay strictly behind Host `SecretStore` / `AuthStore`; System Store and
    `/mnt/llm` hold only opaque `credential_id` / `billing_credential_id`
    references and non-secret metadata.
  - ADR-0061 / official SIWC boundary: ChatGPT never scrapes `~/.codex/auth.json`
    or calls unofficial ChatGPT web billing APIs.
  - ADR-0064: `Alan.app` stays a standalone crate outside root `Cargo.toml`,
    pipes billing keys strictly over child stdin (`--api-key-stdin`), and clears
    secret buffers immediately.
  - ADR-0065: Every unavailable upstream metric remains `None`/`Unknown`; Alan's
    local usage ledger is always labeled and modeled distinctly from upstream
    balances.
