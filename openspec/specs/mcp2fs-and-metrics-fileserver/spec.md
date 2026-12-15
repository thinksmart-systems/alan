# mcp2fs-and-metrics-fileserver Specification

## Purpose

Defines the `mcp2fs` file-server bridge, read-only `/mnt/metrics` telemetry surface, per-workstream
least-privilege mount allowlists, and Vertex AI catalog / optional `/mnt/media` alignment under
Alan's existing `kind = "fileserver"` model.

## Requirements

### Requirement: MCP servers project as on-demand `aP` file trees under `/mnt/mcp/<server>/`
Alan SHALL provide an `mcp2fs` `FileServer` adapter that mounts Quartermaster-managed MCP servers
under `/mnt/mcp/<server>/` exposing `README`, `status`, `tools/<name>/schema.json`, `call`, and
`events` with zero startup prompt schema injection, and SHALL enforce existing policy and HITE
approval gates on every `call` write.

#### Scenario: Zero startup prompt bloat with mounted MCP servers
- **WHEN** multiple MCP servers are installed and mounted in `mcp2fs` mode
- **THEN** the Agent Process starts without injecting those MCP tool schemas into its system prompt
- **AND** the agent discovers tools on demand by listing `/mnt/mcp/<server>/tools` and reading
  `tools/<name>/schema.json`

#### Scenario: Policy gate applies to `/mnt/mcp/<server>/call`
- **WHEN** an agent writes a tool invocation request to `/mnt/mcp/<server>/call`
- **THEN** Alan evaluates the invocation through the active policy and HITE Yield gate before
  forwarding it to the MCP process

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
