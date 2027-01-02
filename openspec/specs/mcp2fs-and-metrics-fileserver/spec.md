# mcp2fs-and-metrics-fileserver Specification

## Purpose

Defines the `mcp2fs` file-server bridge, read-only `/mnt/metrics` telemetry surface, per-workstream
least-privilege mount allowlists, and Vertex AI catalog / optional `/mnt/media` alignment under
Alan's unified composable `Package` (`services`) model.

## Requirements

### Requirement: MCP servers project as on-demand `aP` file trees under `/mnt/mcp/<server>/`
Alan SHALL mount every Quartermaster-managed MCP service exclusively through
`mcp2fs` at `/mnt/mcp/<server>/` (`README`, `status`, `tools/<name>/schema.json`,
`call`, `events`) with zero startup prompt schema injection, retiring direct
prompt-injected MCP tool registration. `ReadOnly` mounts SHALL permit discovery
only, and `ReadWrite` mounts SHALL enforce active policy and HITE approval
gates on every `call` write.

#### Scenario: Zero startup prompt bloat with mounted MCP servers
- **WHEN** one or more Quartermaster MCP services are activated
- **THEN** the Agent Process starts without injecting MCP tool schemas into its
  system prompt
- **AND** the agent discovers tools on demand via `/mnt/catalog` and
  `/mnt/mcp/<server>/tools/<name>/schema.json`

#### Scenario: Policy gate applies to `/mnt/mcp/<server>/call`
- **WHEN** `/mnt/mcp/<server>/` is mounted `ReadWrite` and an agent writes a
  tool invocation request to `/mnt/mcp/<server>/call`
- **THEN** Alan evaluates the invocation through the active policy and HITE
  Yield gate before forwarding it to the MCP process

#### Scenario: ReadOnly mount denies MCP call writes
- **WHEN** `/mnt/mcp/<server>/` is mounted `ReadOnly` and a caller attempts to
  write `/mnt/mcp/<server>/call`
- **THEN** the namespace rejects the write fail-closed while keeping `README`,
  `status`, and `tools/<name>/schema.json` readable

### Requirement: Live telemetry projects as a read-only FileServer at `/mnt/metrics`
`AlanOsHost` SHALL mount a read-only `MetricsFileServer` at `/mnt/metrics` exposing
`summary.json`, `workstreams/<name>.json`, and a streaming NDJSON `events` file accessible to both
authorized agents and `AgentActorView::Client` attachments within their respective scope.

#### Scenario: Equally scoped readers receive consistent telemetry
- **WHEN** a workstream consumes tokens or completes a turn
- **THEN** `/mnt/metrics/summary.json` and `/mnt/metrics/workstreams/<name>.json` reflect the
  updated counts and costs
- **AND** subscribers reading `/mnt/metrics/events` receive the corresponding NDJSON update event

### Requirement: Child workstreams receive only explicitly allowed `/mnt/<service>` mounts
When Root spawns a child workstream, `alan-kernel` SHALL bind only the `/mnt/<service>` mounts
authorized by both the parent delegation and child policy and listed in that workstream's mount allowlist, and SHALL return `NotFound` for any
unmounted service path.

#### Scenario: Unmounted capability is invisible to child workstream
- **WHEN** a child workstream is spawned without `/mnt/github` or `/mnt/mcp/payments` in its allowlist
- **THEN** attempting to list or open those paths from the child returns `NotFound`
- **AND** credentials for those services remain inaccessible to the child process

### Requirement: Vertex AI catalog and optional `/mnt/media` reuse Host-owned credentials
`crates/llm` SHALL maintain current Gemini baseline slugs alongside dynamic `gemini-*` discovery,
and any optional `/mnt/media` `FileServer` SHALL reuse Host-owned Vertex AI Connection credentials
without exposing secrets to agent namespaces.

#### Scenario: Media generation keeps credentials on the Host
- **WHEN** an agent invokes `/mnt/media` with an explicit mount grant
- **THEN** the Host-side `fileserver` executes the Vertex AI request using the configured Connection
  profile and writes only the generated asset reference back to the agent namespace

### Requirement: Discovery is scoped and inert

The bridge SHALL scope resources, Skills, schemas, search results and caches to the current principal. The metrics service SHALL enforce equivalent visibility independently. Discovery and help SHALL NOT invoke tools or activate instructions.

#### Scenario: Names collide or visibility narrows
- **WHEN** multiple tools map to similar filenames or a grant changes while a listing is cached
- **THEN** preserve distinct identities, invalidate obsolete visibility including open handles and prevent traversal or discovery of hidden entries

#### Scenario: Usage data is incomplete
- **WHEN** a subscriber misses an event or lacks access to a Workstream
- **THEN** expose gaps and unknown values without fabricating zeroes or revealing unrelated totals

### Requirement: Adapters share one effect protocol

File and command calls SHALL validate current policy, schema, authority, budget and approval for the precise operation. Both SHALL correlate requests, receipts and bounded results by effect identity.

#### Scenario: Command races a file call
- **WHEN** a second adapter submits the same effect after an ambiguous timeout
- **THEN** return the known receipt or mark it unresolved pending reconciliation. Never replay an unknown effect or accept different arguments under the same identity

### Requirement: `codemode` MCP reads and proposals share the canonical `mcp2fs` effect protocol
`codemode` read-only queries (`alan.mcp.callReadOnly`) and `mcp_call` proposals
(`alan.propose`) SHALL route exclusively through the canonical `mcp2fs` owner
(`McpFileServer`) without adding a second MCP channel. Both SHALL enforce live
mounts, schema validation, policy, and budgets; every dispatched `mcp_call`
SHALL validate `schema_revision`, mint a fresh Host `Uuid` `effect_id`, and
reserve `Outcome::Unknown` before remote I/O.

#### Scenario: Drifted `schema_revision` rejects a proposed `mcp_call` fail-closed
- **WHEN** an MCP server schema changes after a `codemode` script reads `tools/<name>/metadata.json` (64-character lowercase hex SHA-256 `schema_revision`) and `schema.json` and before its `mcp_call` proposal executes
- **THEN** `mcp2fs` (`Port::prepare_effect`) rejects the proposal due to `schema_revision` mismatch before creating an `mcp-effects` reservation or dispatching remote I/O

#### Scenario: Guest cannot forge or collide an existing `effect_id`
- **WHEN** a `codemode` script emits an `mcp_call` proposal containing an arbitrary `effect_id` or `effectId` field
- **THEN** the Host strips and ignores guest-supplied effect identity fields and mints a fresh Host-owned `Uuid` tracked by `mcp-effects/<effect_id>.json`, `Journal`, and `ToolEffectLifecycle`

#### Scenario: Read-only `codemode` MCP query reuses live `mcp2fs` grant, capability, schema, and policy checks
- **WHEN** a `codemode` script invokes `alan.mcp.callReadOnly` against a mounted `/mnt/mcp/<server>/` tool (across `ReadOnly`, `ReadWrite`, or delegated child mounts)
- **THEN** `mcp2fs` (`McpFileServer::call_read_only`) verifies live `Bridge::current()` authority, Host-authoritative `McpServerConfig::capability == ToolCapability::Read` (never trusting remote `annotations.readOnlyHint`), non-yielding active policy, and live JSON Schema validation without requiring `ReadWrite` `call` writes
- **AND** records `TaintSourceKind::ThirdPartyMcp` before any remote MCP I/O
