## MODIFIED Requirements

### Requirement: Anthropic Messages is a protocol adapter
The Anthropic Messages wire adapter SHALL remain available directly as a
built-in wire protocol driver for custom endpoints and as a protocol adapter
for Quartermaster (`q`) provider packages, but SHALL NOT be a first-party
vendor preset or a new-profile default.

#### Scenario: An Anthropic protocol profile exists
- **WHEN** a profile uses the Anthropic Messages protocol (either directly as a
  custom endpoint or via a `q` provider package)
- **THEN** requests work through the built-in wire adapter
- **AND** the adapter applies prompt-cache breakpoints within the provider limit

### Requirement: Protocol drivers and first-party provider presets are decoupled
Alan SHALL separate pure protocol drivers (`openai_responses`, `openai_chat`,
`anthropic_messages`, `gemini_generate_content`, `decisions_native`) from
first-party `ProviderPreset`s (`openai`, `chatgpt`, `vertex_gemini`,
`openrouter`, `typesafe`, `commandcode`, `opencode_go`, `opencode_zen`,
`deepseek`), retiring `magpie` without aliases. The four generation drivers
SHALL work directly for custom endpoints; `q` (`pkg:<id>`) remains for
non-standardized or vendor packages.

#### Scenario: Magpie is rejected with no compatibility alias
- **WHEN** configuration, factory construction, or CLI input selects `magpie`
- **THEN** Alan rejects it as an unsupported/retired provider without routing to
  a hidden `magpie` client or compatibility alias

#### Scenario: OpenCode Go, OpenCode Zen, Command Code, and DeepSeek map onto drivers
- **WHEN** an account uses `opencode_go` (`https://opencode.ai/zen/go/v1`,
  `/zen/go`, `/inference/go/v1`), `opencode_zen` (`https://opencode.ai/zen/v1`,
  `/zen`, free `public` or paid key, native decisions), `commandcode`
  (`https://api.commandcode.ai/provider/v1`, `/provider`, `/v1/models`;
  Pro/GOAT+ API access, `$1` Go plan CLI-only), or `deepseek`
- **THEN** Alan routes the preset through its configured pure protocol driver
  without duplicating wire framing

## ADDED Requirements

### Requirement: Built-in wire protocols support custom endpoints and local no-auth
Operators SHALL configure custom endpoints directly over `openai_chat`,
`openai_responses`, `anthropic_messages`, and `gemini_generate_content` via
`alan account add custom`, `alan login custom`, and TUI `/login` without a `q`
package. `gemini_generate_content` SHALL support custom `base_url` with an API
key without Vertex `project_id`. `openai_chat` and `openai_responses` SHALL
allow `credential_id: None` on loopback or `auth_mode = "none"`, omitting
`Authorization`.

#### Scenario: Custom endpoint uses built-in wire protocol without Quartermaster package
- **WHEN** an operator runs `alan account add custom --protocol anthropic_messages --base-url https://gateway.example.com --model claude-sonnet-4-5 --api-key-stdin` or selects `Custom API Endpoint` in TUI `/login`
- **THEN** Alan resolves `anthropic_messages` directly to the built-in wire
  driver without requiring a `pkg:<id>` Quartermaster package
- **AND** the API key is stored in Host `SecretStore` while non-secret metadata
  is saved in Connection Service

#### Scenario: Gemini custom endpoint uses base_url and API key without Vertex project_id
- **WHEN** an operator configures a `gemini_generate_content` custom endpoint
  with `base_url` and an API key in `SecretStore` (without Vertex ADC)
- **THEN** Alan routes requests through the Gemini wire client against
  `base_url` using `x-goog-api-key` without requiring `project_id`
- **AND** `alan connection test` probes `{base_url}/models` with
  `x-goog-api-key` and configured `custom_headers`

#### Scenario: Local no-auth endpoint omits Authorization header
- **WHEN** an operator configures a local Ollama, vLLM, or LM Studio endpoint
  at `http://localhost:11434/v1` (or with `--no-auth` / `auth_mode = "none"`)
- **THEN** Alan creates the profile with `credential_id: None`
- **AND** outbound HTTP generation and connectivity probe requests omit the
  `Authorization` header instead of sending an empty `Authorization: Bearer `

### Requirement: Custom headers propagate across wire clients and connectivity probes
Validated non-secret `custom_headers` from `ConnectionProfile.settings` SHALL
propagate through `Config` and `ProviderConfig` to all four generation wire
clients and `alan connection test`, while forbidden auth headers
(`Authorization`, `Proxy-Authorization`, `x-api-key`, `x-goog-api-key`,
`Cookie`) MUST be rejected. Connectivity probes SHALL treat HTTP `404`/`405` on
`/models` gracefully for custom endpoints while failing on `401`/`403`.

#### Scenario: Custom extra HTTP headers propagate while auth headers are rejected
- **WHEN** an operator attaches `--header X-Org-Id:acme` to a custom endpoint
- **THEN** all four wire clients and `alan connection test` include
  `X-Org-Id: acme` on outbound HTTP requests
- **AND** supplying `Authorization`, `Proxy-Authorization`, `x-api-key`,
  `x-goog-api-key`, or `Cookie` via `--header` or `custom_headers` fails
  validation before persistence

#### Scenario: Custom endpoint connectivity probe distinguishes unsupported /models from auth failure
- **WHEN** `alan connection test` probes a custom endpoint whose `/models`
  route returns HTTP `404` or `405`
- **THEN** Alan treats the missing `/models` endpoint gracefully and
  `alan-llmfs` falls back to the account's configured model in its model catalog
- **AND** HTTP `401` or `403` responses still fail connectivity verification as
  authentication errors
