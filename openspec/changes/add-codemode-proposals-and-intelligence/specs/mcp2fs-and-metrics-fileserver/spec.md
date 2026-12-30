## ADDED Requirements

### Requirement: `codemode` MCP reads and proposals share the canonical `mcp2fs` effect protocol
`codemode` read-only MCP queries (`alan.mcp.callReadOnly`) and `mcp_call`
proposals emitted via `alan.propose` SHALL validate authority, mount scope,
`schema_revision`, policy, and budget through the same `mcp2fs` service owner
used by direct `/mnt/mcp/<server>/call` writes. Every dispatched `mcp_call`
proposal SHALL receive a fresh Host-generated `effect_id` (`Uuid`) and reserve
`Outcome::Unknown` before remote I/O; guest scripts SHALL NOT supply or reuse
authoritative effect identities.

#### Scenario: Drifted `schema_revision` rejects a proposed `mcp_call` fail-closed
- **WHEN** an MCP server schema changes after a `codemode` script reads `schema.json` and before its `mcp_call` proposal executes
- **THEN** `mcp2fs` rejects the proposal due to `schema_revision` mismatch before reserving or dispatching remote I/O

#### Scenario: Guest cannot forge or collide an existing `effect_id`
- **WHEN** a `codemode` script emits an `mcp_call` proposal containing an arbitrary `effect_id` field
- **THEN** the Host ignores guest-supplied effect identity fields and mints a fresh Host-owned `Uuid` tracked by `mcp-effects` and `EffectsIndex`
