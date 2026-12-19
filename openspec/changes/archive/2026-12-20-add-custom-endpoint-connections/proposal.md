## Why

Users frequently connect Alan to self-hosted or local inference servers (Ollama,
vLLM, LM Studio), corporate AI gateways, and custom OpenAI-, Anthropic-, or
Gemini-compatible endpoints. Today, Alan's decoupled wire protocol drivers
(`openai_chat`, `openai_responses`, `anthropic_messages`,
`gemini_generate_content`) already exist under `crates/llm`, yet three gaps
block day-to-day custom endpoint workflows:

1. **Blocked built-in protocols**: `resolve_provider_selection` blocks direct
   custom use of built-in protocols such as `anthropic_messages` unless wrapped
   in a Quartermaster (`q`) provider package, and `gemini_generate_content`
   requires Vertex `project_id` rather than allowing a custom `base_url` + API
   key.
2. **No local no-auth path**: Local loopback servers (Ollama, vLLM, LM Studio)
   cannot be configured cleanly without a dummy API key, and clients risk
   sending an empty `Authorization: Bearer ` header.
3. **No non-secret custom HTTP headers or end-to-end UX**: Corporate gateways
   and routing proxies often require extra non-secret HTTP headers (e.g.,
   `X-Org-Id`, `X-Tenant-Id`), and neither CLI (`alan account add custom`,
   `alan login custom`), TUI `/login`, nor `Alan.app` (`Settings -> Connections
   & Routing`) provides a guided custom endpoint setup flow that preserves
   ADR-0051 / ADR-0064 secret isolation.

## What Changes

Enable first-class custom endpoint connections across all four built-in
generation wire protocol drivers while preserving Alan's Host credential
boundary (ADR-0051) and file-native desktop boundary (ADR-0064):

1. **Direct built-in wire protocols for custom endpoints**:
   - Allow `openai_chat` (`openai_chat_completions_compatible`,
     `openai-compatible`), `openai_responses`, `anthropic_messages`
     (`anthropic`), and `gemini_generate_content` (`gemini`) to be used directly
     for custom endpoints without requiring a Quartermaster `q` provider
     package. Quartermaster (`pkg:<id>`) remains the extension mechanism for
     non-standardized or third-party vendor packages.
   - Support Gemini custom `base_url` + API key (`x-goog-api-key`) via
     `GoogleGeminiGenerateContentClient::compatible(...)` without requiring
     Vertex `project_id`, while preserving Vertex ADC behavior.
2. **Local no-auth endpoints**:
   - Allow `credential_id: None` for `openai_chat` and `openai_responses` when
     `base_url` targets loopback (`localhost`, `127.0.0.1`, `::1`) or when
     `auth_mode = "none"` / `--no-auth` is explicitly configured.
   - Omit the `Authorization` header completely when no API key is configured.
3. **Non-secret custom extra HTTP headers (`custom_headers`)**:
   - Persist extra headers in `ConnectionProfile.settings["custom_headers"]` as
     a JSON object map (compatible with `BTreeMap<String, String>`).
   - Validate header names and values strictly and forbid authentication headers
     (`Authorization`, `Proxy-Authorization`, `x-api-key`, `x-goog-api-key`,
     `Cookie`, case-insensitive) so secrets remain exclusively in Host
     `SecretStore` (ADR-0051).
   - Propagate `custom_headers` through `Config` -> `ProviderConfig` -> all four
     wire clients and connectivity probes.
4. **Connectivity probing & catalog fallback**:
   - Extend `alan connection test` to probe custom Gemini `base_url`, no-auth
     OpenAI-compatible endpoints, and `custom_headers`, distinguishing auth
     failures (`401`/`403`) from unsupported `/models` (`404`/`405`).
   - Fall back cleanly to the configured model in `alan-llmfs` when a custom
     account has no preset and live `/models` listing is unavailable.
5. **End-to-end CLI, TUI, and `Alan.app` UX**:
   - **CLI**: Add `alan account add custom` (`--protocol`, `--base-url`,
     `--model`, `--account`, `--label`, `--header <Key:Value>`,
     `--api-key-stdin` | `--no-auth`, `--default`) and `alan login custom`.
   - **TUI**: Add `Custom API Endpoint` to `/login`.
   - **`Alan.app`**: Add a `+ Custom Endpoint` form in `Settings -> Connections
     & Routing` that pipes API keys exclusively over child process stdin via
     `--api-key-stdin` (never in argv or GUI files), validates forbidden auth
     headers client-side, clears in-memory secrets immediately on save or close,
     and renders `driver=` / `endpoint=` metadata on profile rows.

## Capabilities

### New Capabilities

- None. This change extends existing connection, provider, and desktop
  capabilities.

### Modified Capabilities

- `connection-service`: Persist non-secret `custom_headers` and `auth_mode` in
  profile metadata, reject authentication headers in `custom_headers`, and allow
  no-auth profiles with `credential_id: None` for loopback or explicit
  `auth_mode = "none"` endpoints.
- `provider-connection-contract`: Allow all four built-in generation wire
  protocols (`openai_chat`, `openai_responses`, `anthropic_messages`,
  `gemini_generate_content`) directly for custom endpoints without requiring a
  `q` package, add Gemini custom `base_url` + API key mode, add local no-auth
  and `custom_headers` propagation, and define CLI/TUI custom endpoint flows and
  connectivity probe semantics.
- `file-tree-native-alan-gui`: Add the `+ Custom Endpoint` configuration form in
  `Settings -> Connections & Routing` using stdin-piped secret handoff
  (`--api-key-stdin`), client-side forbidden auth header rejection, and
  `driver=` / `endpoint=` profile metadata display.

## Impact

- **Crates & Apps**:
  - Core/protocol: `crates/llm`, `crates/llmfs`, `crates/agent-engine`,
    `crates/service-manager`, `crates/os-host`.
  - CLI & TUI: `crates/alan`, `crates/tui`.
  - Desktop companion: `apps/alan-gui` (stays outside root workspace).
- **Documentation & ADRs**:
  - `CONTEXT.md`: Clarify the boundary between first-party vendor presets,
    built-in wire protocol drivers for custom endpoints, and Quartermaster `q`
    provider packages.
  - `docs/adr/0065-file-native-provider-accounts-quotas-and-routing.md`: Record a
    concise amendment covering direct custom endpoints over the four built-in
    wire protocols, local no-auth, and non-secret `custom_headers`.
- **Security invariants preserved**:
  - ADR-0051: API keys stay in Host `SecretStore`; `custom_headers` cannot carry
    auth headers; System Store and `/mnt/llm` never store secret bytes.
  - ADR-0064: `Alan.app` never passes API keys in CLI argv, never persists
    secrets in GUI prefs/state, and clears secret input buffers immediately on
    save or form close.
