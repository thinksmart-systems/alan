# Proposal

## Why

External orchestrators, IDE agents, CI pipelines, and automation tools need to start, steer, inspect, and unblock Alan instances programmatically without PTY screen-scraping, private control-plane databases, or an always-on background daemon. Alan already owns a multi-client `aP` substrate (`namespace.ap.sock`, `AgentActorView::Client`, `OpenMode::WriteExclusive`, `/proc/<pid>/wait`, `EmbeddedAlan`, `macos_nfs_reification`, and `UserInputRecord`), but lacks explicit quiescence and `ctl-v1` correlation primitives, a headless foreground host + symmetric non-owning attach + file-native `ns` CLI, a strict LF-only JSONL RPC protocol with structured Yield exit handling, and a pure-Rust stdio MCP server.

## What Changes

- **Layer 0 (Quiescence & Correlated Control)**: Add `UiEvent::AgentSettled` and `UiEvent::ControlResult` to `alan-agent-protocol`, add `ctl-v1 {"id":"...","command":"..."}` envelope parsing and correlated `ControlResult` + idle `AgentSettled` emission in `alan-agent-engine`, update `MACHINE_CTL_HELP` in `alan-agentfs`, and reject `unsafe-host-account` over `machine/ctl`.
- **Layer 1 (Shared `aP` Event Stream, Headless Host, Symmetric Attach, `ns` CLI)**: Export `EmbedEventStream::open` and `EmbedEvent::{AgentSettled, ControlResult, YieldResolved}` plus extended `RootAgentClient` helpers in `alan-os-host`; add headless foreground `alan host serve [--reify-ro <dir>]`, symmetric non-owning `alan attach [--agent <path>]`, and file-native `alan ns {ls,cat,tail,write,submit,respond,ctl}` in `alan`.
- **Layer 2 (LF-Only `alan rpc` & `-p --json --schema` Yield Exit `42`)**: Add `StdioTaskOptions.response_schema` (`--schema` CLI flag) and `YIELD_EXIT_CODE = 42` (`JsonStreamEvent::YieldRequested` and `AgentSettled`) in `alan-terminal-ui`; add `alan rpc [--attach]` in `alan` with strict LF-only JSONL framing (`U+2028`/`U+2029` safe), optional `id` correlation, and fail-closed trust bounds, alongside `scripts/external-control/alan_rpc_client.py` and its `unittest` suite.
- **Layer 3 (Stdio MCP Server & Skill)**: Add pure-Rust JSON-RPC 2.0 `alan mcp-serve [--attach]` exposing 7 coarse-grained tools (`alan_start`, `alan_submit`, `alan_wait`, `alan_respond_yield`, `alan_control`, `alan_inspect`, `alan_stop`) and `alan://` read-only resources, plus `.agents/skills/alan-external-control/SKILL.md`.

## Capabilities

### New Capabilities

- `external-control-plane`: Layered file-native external control over `aP` (`AgentSettled`, `ctl-v1` / `ControlResult`, `alan host serve`, `alan attach`, `alan ns`, `alan rpc`, `-p --json --schema` Yield exit `42`, and `alan mcp-serve`).

### Modified Capabilities

None.

## Impact

- Records [ADR-0066](../../../../docs/adr/0066-file-native-external-control-plane.md) and enables external tools and humans to share the exact same live `/agent/root` over `AgentActorView::Client` (Human-in-the-End) without adding workspace dependencies, background daemons, or side-channel transports.
- Preserves existing `host-command-plane`, `local-alan-os-attachment`, `os-boundary-security`, and `embed-alan-runtime` contracts.
