## Context

[ADR-0065](../../../docs/adr/0065-file-native-provider-accounts-quotas-and-routing.md)
decoupled pure wire protocol drivers (`openai_responses`, `openai_chat`,
`anthropic_messages`, `gemini_generate_content`, `decisions_native`) from
first-party `ProviderPreset`s (`openai`, `chatgpt`, `vertex_gemini`,
`openrouter`, `typesafe`, `commandcode`, `opencode_go`, `opencode_zen`,
`deepseek`) and established directory-backed account metadata under
`<system-store>/connections/`.

However, the provider selection boundary still restricted direct custom endpoint
configuration:
- `resolve_provider_selection` treated built-in non-preset protocols (notably
  `anthropic_messages`) as requiring a Quartermaster (`q`) package.
- `GoogleGeminiGenerateContent` required Vertex `project_id` and did not wire a
  custom `base_url` + API-key path through `Config` and `crates/llm/src/factory.rs`.
- `SecretStore` and OpenAI clients assumed every non-OAuth profile carried a
  `credential_id` and API key, preventing clean local Ollama / vLLM / LM Studio
  setups.
- `ConnectionProfile.settings` had no validated representation for extra
  non-secret HTTP headers required by enterprise gateways or proxies.
- CLI, TUI `/login`, and `Alan.app` lacked an ergonomic, secret-safe custom
  endpoint setup flow.

## Goals / Non-Goals

### Goals

- Make all four built-in generation wire protocols (`openai_chat`,
  `openai_responses`, `anthropic_messages`, `gemini_generate_content`) directly
  usable for custom endpoints without installing a Quartermaster `q` package.
- Keep Quartermaster (`pkg:<id>`) provider packages working for non-standardized
  or third-party vendor packages.
- Support custom `base_url` + API key (`x-goog-api-key`) for
  `gemini_generate_content` without requiring Vertex `project_id`.
- Support local no-auth endpoints (`credential_id: None`) for `openai_chat` and
  `openai_responses` when `base_url` is loopback (`localhost`, `127.0.0.1`,
  `::1`) or `auth_mode = "none"` / `--no-auth`, without sending an empty
  `Authorization` header.
- Support validated non-secret extra HTTP headers (`custom_headers` JSON map in
  `ConnectionProfile.settings`) propagated across all four wire clients and
  connectivity probes, strictly forbidding authentication headers.
- Deliver end-to-end setup across CLI (`alan account add custom`,
  `alan login custom`), TUI `/login` (`Custom API Endpoint`), and `Alan.app`
  (`+ Custom Endpoint` form piping API keys over stdin).

### Non-Goals

- Do not turn custom endpoints into first-party vendor presets or change the
  default new-profile provider list.
- Do not allow credentials, bearer tokens, cookies, or API keys in
  `custom_headers`, `ConnectionProfile.settings`, `/mnt/llm`, or `Alan.app`
  argv/files.
- Do not add a custom GUI database or bypass Connection Service / Host
  `SecretStore` from `Alan.app`.
- Do not fabricate quota windows or credit balances for custom endpoints
  (`AccountQuotaSnapshot` fields remain `None` / `Unknown`).

## Decisions

### 1. Direct built-in wire protocols vs Quartermaster (`q`) packages

In `resolve_provider_selection`
(`crates/service-manager/src/connection/provider_packages.rs`), all four
built-in generation wire protocols resolve directly without requiring a `q`
package:

| User / CLI Protocol Token | Resolved `LlmProvider` |
| --- | --- |
| `openai_chat`, `openai_chat_completions_compatible`, `openai-compatible` | `OpenAiChatCompletionsCompatible` |
| `openai_responses` | `OpenAiResponses` |
| `anthropic_messages`, `anthropic` | `AnthropicMessages` |
| `gemini_generate_content`, `gemini` | `GoogleGeminiGenerateContent` |

Explicit `pkg:<id>` references continue to resolve through Quartermaster (`q`)
provider packages for non-standardized protocols or vendor-specific wrappers.

### 2. Gemini custom endpoint mode alongside Vertex ADC

- Add `#[serde(skip)] pub google_gemini_generate_content_base_url: Option<String>`
  to `Config` (`crates/agent-engine/src/config.rs`), populate it in
  `apply_resolved_profile_metadata_to_config`, and allow `"base_url"` in
  `GEMINI_OPTIONAL`.
- When `ProviderType::GoogleGeminiGenerateContent` has a custom `base_url` and
  an API key (`SecretString`) without Vertex ADC, `crates/llm/src/factory.rs`
  constructs `GoogleGeminiGenerateContentClient::compatible(&api_key, &base_url, &config.model)`
  with `custom_headers`, and `resolve_profile` does not require `project_id`.
- Existing Vertex AI ADC profiles remain unchanged.

### 3. Local no-auth endpoints (`loopback` and `auth_mode = "none"`)

- For `OpenAiChatCompletionsCompatible` and `OpenAiResponses`, allow
  `credential_id: None` when either:
  - `base_url` resolves to a loopback host (`localhost`, `127.0.0.1`, `::1`), or
  - `settings.get("auth_mode") == Some("none")` (set via `--no-auth`).
- `apply_profile_to_config` (`crates/os-host/src/secret_store.rs`),
  `crates/llm/src/factory.rs`, and the OpenAI wire clients treat missing/empty
  API keys as unauthenticated and omit the `Authorization` header entirely.

### 4. Non-secret `custom_headers` with forbidden auth header enforcement

- Store extra HTTP headers under `ConnectionProfile.settings["custom_headers"]`
  as a canonical JSON object string (`{"X-Org-Id":"acme"}`), backed by
  parse/format helpers exported from `alan_service_manager` (compatible with
  `BTreeMap<String, String>`).
- `validate_profile_settings` validates every header name and value against HTTP
  header rules and rejects forbidden authentication headers (case-insensitive):
  - `authorization`
  - `proxy-authorization`
  - `x-api-key`
  - `x-goog-api-key`
  - `cookie`
- Propagate validated `custom_headers` from `ConnectionProfile.settings` ->
  `Config` -> `ProviderConfig.custom_headers` -> all four wire clients
  (`OpenAiChatCompletionsClient`, `OpenAiResponsesClient`,
  `AnthropicMessagesClient`, `GoogleGeminiGenerateContentClient`) and
  `test_connectivity.rs`.

### 5. Connectivity probe and `alan-llmfs` catalog fallback

- `crates/alan/src/cli/connection/test_connectivity.rs`:
  - Probes custom Gemini `base_url` at `{base_url}/models` using `x-goog-api-key`.
  - Supports no-auth probes for loopback or `auth_mode == "none"` OpenAI
    endpoints.
  - Attaches `custom_headers` to probe requests.
  - Distinguishes authentication failures (`401`/`403` -> fail) from custom
    endpoints that do not implement `/models` (`404`/`405` -> graceful warning /
    reachability pass rather than false failure).
- `crates/llmfs/src/provider_catalog.rs`:
  - When a custom account has no vendor preset and live `/models` discovery is
    unavailable, falls back cleanly to the account's configured `model`.

### 6. End-to-end CLI, TUI, and `Alan.app` stdin-piped UX

- **CLI**:
  ```text
  alan account add custom \
    --protocol <openai_chat|openai_responses|anthropic_messages|gemini_generate_content> \
    --base-url <url> \
    --model <model> \
    [--account <id>] \
    [--label <label>] \
    [--header <Key:Value> ...] \
    [--api-key-stdin | --no-auth] \
    [--default]
  ```
  Plus `alan login custom` interactive flow.
- **TUI**: `/login` offers `Custom API Endpoint` alongside first-party logins.
- **`Alan.app` (`apps/alan-gui`)**:
  - Adds a `+ Custom Endpoint` toggle and inline card in `Settings -> Connections
    & Routing` with protocol selector, base URL input (warning on non-localhost
    `http://`), model ID input, masked API key input + `No API key (local /
    Ollama)` toggle, optional profile ID/label, repeatable custom header rows
    with client-side forbidden-auth-header validation, `Set as default`, and
    `Save & Test` / `Cancel`.
  - Adds `run_alan_sync_with_stdin(args, stdin_payload)` in
    `apps/alan-gui/src/cli_bridge.rs` so the API key is piped exclusively over
    child process stdin when `--api-key-stdin` is used—never passed in argv and
    never written to GUI state/prefs/files—and cleared from memory on save or
    form close.
  - Renders `driver=` and `endpoint=` metadata from `alan connection list` in
    `parsed_profile_row`.

## Risks / Trade-offs

- **Risk: Users paste an API key or bearer token into `custom_headers`**
  - Mitigation: Reject `Authorization`, `Proxy-Authorization`, `x-api-key`,
    `x-goog-api-key`, and `Cookie` (case-insensitive) at both GUI client-side
    validation and Connection Service `validate_profile_settings`, directing
    users to the API key / `SecretStore` path.
- **Risk: Non-localhost plaintext `http://` endpoints expose API keys on the wire**
  - Mitigation: Warn explicitly in CLI/TUI/GUI when `http://` is used with a
    non-loopback host, while allowing local loopback `http://localhost:...`
    without friction.
- **Risk: Custom endpoints omit `/models` and fail connectivity checks**
  - Mitigation: Treat HTTP `404`/`405` on `/models` as non-fatal for custom
    endpoints while keeping `401`/`403` and transport/TLS errors fatal, and fall
    back to the configured model in `alan-llmfs`.
