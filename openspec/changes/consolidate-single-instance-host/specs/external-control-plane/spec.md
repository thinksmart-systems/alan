## MODIFIED Requirements

### Requirement: Pure-Rust stdio MCP server exposes coarse-grained tools and alan:// resources
`alan mcp-serve` SHALL speak JSON-RPC 2.0 over stdin/stdout exposing
`alan_start`, `alan_submit`, `alan_wait`, `alan_respond_yield`, `alan_control`,
`alan_inspect`, `alan_stop`, and read-only `alan://` resources. By default,
`alan mcp-serve` (and `alan rpc`) SHALL attach to the canonical `alan9`
instance and bind scoped Workstreams inside it, failing closed with
`HOST_NOT_RUNNING` when offline unless `--isolated` is passed.

#### Scenario: MCP client initializes, drives a turn, and inspects alan:// resources
- **WHEN** an MCP client sends `initialize`, `tools/list`, `tools/call` for `alan_start` / `alan_submit` / `alan_wait`, and `resources/read` for `alan://<instance_id>/agent/root/machine/ui/activity`
- **THEN** `alan mcp-serve` returns valid JSON-RPC 2.0 results backed by the attached `aP` namespace and its event streams, keeping stdout free of non-protocol logs

#### Scenario: MCP client stops or closes stdin
- **WHEN** the MCP client calls `alan_stop` or closes stdin
- **THEN** an attach-first client detaches without stopping the canonical host, while an explicit `--isolated` hosted instance shuts down cleanly

#### Scenario: External agents share the canonical instance without spawning new hosts
- **WHEN** Codex and Antigravity each connect via `alan mcp-serve` and call `alan_start` for distinct Workstreams while the canonical `alan9` instance is running
- **THEN** both attach to the same canonical `namespace.ap.sock` and bind separate scoped Agent Processes under ADR-0071
- **AND** closing either MCP client detaches its attachment without terminating the canonical instance

#### Scenario: Attach-first MCP fails closed when canonical host is offline
- **WHEN** an MCP client calls `alan_start` without `--isolated` while no canonical `alan9` instance is running
- **THEN** `alan mcp-serve` returns a structured `HOST_NOT_RUNNING` error explaining how to start the canonical host
- **AND** it does not silently spawn a detached headless instance
