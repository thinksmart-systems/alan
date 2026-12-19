# connection-service Specification

## Purpose
Defines Connection Service ownership of profile metadata, callable LLM trees,
and bounded native credential requests without exposing Host secrets.

## Requirements

### Requirement: Connection Service owns profile metadata
Connection Service SHALL own provider preset/driver/model account metadata,
routing pool rules, role bindings (`default`, `system1`, `system2`), runtime
quota/cooldown state, Process selection, validation status, and publication of
callable `/mnt/llm` trees under `<system-store>/connections/`. Executable names
MUST NOT select its storage.

#### Scenario: Agent selects a profile
- **WHEN** an Agent Process launches with role bindings for `default`,
  `system1`, and/or `system2`
- **THEN** Connection Service supplies the target paths for namespace `bind` onto
  `/mnt/llm/{default,system1,system2}`
- **AND** no Host config file is read by the Agent Process

### Requirement: Host adapters own credential secrets
Browser/device login and secret storage SHALL remain in platform adapters.
Connection Service SHALL receive only opaque credential references and MUST NOT
expose secret bytes through its namespace.

#### Scenario: Browser login completes
- **WHEN** a Host adapter stores credentials successfully
- **THEN** it returns an opaque reference to Connection Service
- **AND** profile files reveal no credential material

### Requirement: Native actions are request files
Connection Service SHALL expose pending native login/credential operations and
their bounded responses as files; a renderer adapter MUST NOT become profile
authority.

#### Scenario: No renderer can answer login
- **WHEN** a native request remains unanswered
- **THEN** the profile reports pending/unavailable status
- **AND** no hidden Host-side profile is created

### Requirement: Agent Execution Engine consumes mounted connections only
Connection Service SHALL exclusively own account/pool/role metadata, defaults,
selection, validation status, quota refreshing, and publication. Agent Execution
Engine MUST NOT read, write, merge, or select connection profiles, pools, or
fallback chains; it SHALL invoke only the callable handles bound at
`/mnt/llm/{default,system1,system2}` inside the Agent Process namespace.

#### Scenario: Agent Process begins a transition
- **WHEN** an Agent Process has `/mnt/llm/default` or `/mnt/llm/system1` bound
  in its namespace
- **THEN** Agent Execution Engine and `smart_approval` use those bound handles
  for generation and `decide()`
- **AND** they do not open a metadata store, inspect `roles.toml`, or resolve a
  default profile or fallback chain

#### Scenario: Profile selection changes
- **WHEN** an operator rebinds a role or updates pool ordering/pinning
- **THEN** Connection Service validates and publishes the updated `/mnt/llm`
  tree and role binds
- **AND** Agent Execution Engine code and state remain unchanged

#### Scenario: Engine ownership validation runs
- **WHEN** repository architecture checks inspect Agent Execution Engine
- **THEN** no account/pool/role metadata persistence, merging, default
  selection, or Host credential lookup remains in the engine

### Requirement: Connection Service persists directory-backed accounts, pools, roles, and runtime state
Connection Service SHALL store metadata under `<system-store>/connections/`
split into `accounts/<id>.toml`, `pools/<id>.toml`, `roles.toml`, and
`runtime/{quotas.json,cooldowns.json}`, migrate legacy `connections.toml` once
after verification, and run `QuotaRefresher` without exposing secrets.

#### Scenario: Runtime cooldowns and quotas persist across restarts
- **WHEN** `QuotaRefresher` updates an account snapshot or `PoolRouter` records
  a cooldown
- **THEN** Connection Service persists sanitized snapshots under
  `<system-store>/connections/runtime/`
- **AND** restarted instances restore cooldown state without storing secret bytes

### Requirement: Connection Service binds runtime roles into Process namespaces
Host and Service Manager launch contexts SHALL project configured roles
(`default`, `system1`, `system2`) by binding each role's target under
`/mnt/llm/{default,system1,system2}` into the Process namespace, omitting binds
for unconfigured or withheld roles.

#### Scenario: Child Agent Process omits system1 role
- **WHEN** a child Agent Process launch context omits the `system1` bind
- **THEN** `/mnt/llm/system1` is absent in the child's namespace while
  `/mnt/llm/default` remains reachable if bound

### Requirement: Connection Service stores non-secret custom endpoint settings and forbids auth headers
Connection Service SHALL persist non-secret custom endpoint settings (`base_url`,
`model`, optional `auth_mode = "none"`, and optional `custom_headers` JSON map)
in `ConnectionProfile.settings`, allowing `credential_id: None` for loopback or
`auth_mode = "none"` profiles. Validation SHALL reject invalid HTTP headers and
MUST forbid auth headers (`Authorization`, `Proxy-Authorization`, `x-api-key`,
`x-goog-api-key`, `Cookie`).

#### Scenario: Custom headers persist in profile metadata without secrets
- **WHEN** an operator configures a custom endpoint profile with non-secret
  extra headers such as `X-Org-Id: acme`
- **THEN** Connection Service validates the header names and values and stores
  `custom_headers` as a JSON object in `<system-store>/connections/accounts/<id>.toml`
- **AND** any API key remains stored only in Host `SecretStore` behind an opaque
  `credential_id`

#### Scenario: Auth headers in custom_headers are rejected
- **WHEN** a profile configuration includes `Authorization`,
  `Proxy-Authorization`, `x-api-key`, `x-goog-api-key`, or `Cookie` (in any
  letter casing) inside `custom_headers`
- **THEN** Connection Service rejects the profile with a validation error
- **AND** no profile containing credential headers is persisted to System Store

#### Scenario: Local no-auth endpoint persists without credential_id
- **WHEN** an operator configures an `openai_chat` or `openai_responses` custom
  endpoint targeting a loopback host (`localhost`, `127.0.0.1`, `::1`) or
  setting `auth_mode = "none"` without an API key
- **THEN** Connection Service persists the account with `credential_id: None`
- **AND** no placeholder secret is required in Host `SecretStore`
