## ADDED Requirements

### Requirement: Alan GUI configures custom endpoints over CLI stdin without exposing secrets
`Alan.app` SHALL provide a `+ Custom Endpoint` form in `Settings -> Connections
& Routing` for all four built-in generation protocols, local no-auth, and
non-secret custom headers. `Alan.app` SHALL pipe API keys solely via child
process stdin (`--api-key-stdin`), MUST NEVER pass secrets in CLI argv or
persist them in GUI files, SHALL reject forbidden auth headers client-side,
SHALL clear secret buffers on save or close, and SHALL display `driver=` /
`endpoint=` metadata.

#### Scenario: User saves an authenticated custom endpoint via stdin pipe
- **WHEN** a user fills out the `+ Custom Endpoint` form with a protocol, base
  URL, model ID, non-secret custom headers, and an API key, then clicks `Save &
  Test`
- **THEN** `Alan.app` executes `alan account add custom ... --api-key-stdin`
  delivering the API key solely through child process stdin (never in argv),
  runs `alan connection test` for the created profile, refreshes routing state,
  and immediately clears the in-memory API key field

#### Scenario: User saves a local no-auth custom endpoint without secrets
- **WHEN** a user configures a local endpoint (such as `http://localhost:11434/v1`)
  and enables `No API key (local / Ollama)`
- **THEN** `Alan.app` invokes `alan account add custom ... --no-auth` without
  prompting for or piping a secret
- **AND** the saved profile row displays its reported `driver=` and `endpoint=`
  metadata cleanly

#### Scenario: GUI rejects forbidden auth headers before invoking CLI
- **WHEN** a user enters `Authorization`, `Proxy-Authorization`, `x-api-key`,
  `x-goog-api-key`, or `Cookie` in the custom HTTP headers editor
- **THEN** `Alan.app` displays a client-side validation error directing the user
  to the masked API key field and does not invoke `alan account add custom`
