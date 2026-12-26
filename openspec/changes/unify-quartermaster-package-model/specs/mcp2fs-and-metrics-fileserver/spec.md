## MODIFIED Requirements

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
