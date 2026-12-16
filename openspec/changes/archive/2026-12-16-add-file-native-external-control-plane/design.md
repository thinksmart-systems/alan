# Design: File-Native External Control Plane

## Context

This change implements [ADR-0066](../../../../docs/adr/0066-file-native-external-control-plane.md), layering programmatic external control strictly over `alan9`'s existing `aP` file-server substrate (`namespace.ap.sock`, `AgentActorView::Client`, `OpenMode::WriteExclusive`, `/proc/<pid>/wait`, `EmbeddedAlan`, `macos_nfs_reification`, and `UserInputRecord`).

```text
  External Caller (MCP Client / Python AlanRpcClient / Shell / Human Terminal)
        │                       │                       │
   alan mcp-serve          alan rpc [--attach]    alan attach / alan ns
        └───────────────┬───────┴───────────────────────┘
                        ▼
       RootAgentClient + EmbedEventStream (aP, AgentActorView::Client)
                        │
        ┌───────────────┴───────────────┐
        ▼                               ▼
  Foreground AlanOsHost          /agent/<pid> (io/input, machine/ctl,
  (or alan host serve)            machine/ui/events, requests/*, /proc)
```

## Goals / Non-Goals

### Goals
- Provide race-free machine quiescence (`UiEvent::AgentSettled`) and correlated control acknowledgements (`ctl-v1` -> `UiEvent::ControlResult`) inside AgentFS/engine event streams.
- Reuse a single `EmbedEventStream` and `RootAgentClient` across embedded hosts, `alan rpc`, and `alan mcp-serve`.
- Support headless foreground hosting (`alan host serve [--reify-ro <dir>]`), symmetric non-owning attachment (`alan attach [--agent <path>]`), and file-native CLI access (`alan ns`).
- Enforce strict LF-only (`0x0A`) JSONL framing in `alan rpc` and `AlanRpcClient`, avoiding `U+2028`/`U+2029` line-splitting bugs.
- Support `--schema` and deterministic Yield exit code `42` in `alan -p --json`.
- Ship a zero-extra-dependency JSON-RPC 2.0 stdio MCP server (`alan mcp-serve`) with 7 coarse tools and `alan://` resources, plus `.agents/skills/alan-external-control/SKILL.md`.

### Non-Goals
- No always-on `aland` background daemon (foreground lifetime ends on stdin EOF or `SIGINT`/`SIGTERM`).
- No HTTP/WebSocket side-channel RPC bypassing `aP` and `AgentActorView::Client`.
- No runtime escalation to `UnsafeHostAccount` or bypassing Host Mount Service grants.
- No private external control database outside `alan9`.

## Design Decisions

### Layer 0: `UiEvent::AgentSettled` and `ctl-v1` / `UiEvent::ControlResult`
- `crates/agent-protocol/src/ui_surface.rs` adds `UiEvent::AgentSettled { quiesced: bool, active_children: usize, pending_requests: usize }` and `UiEvent::ControlResult { id: String, command: String, ok: bool, detail: Option<String> }`.
- `crates/agent-engine` parses `ctl-v1 {"id":"...","command":"..."}` writes to `machine/ctl`, dispatches any supported inner `machine/ctl` command (`compact`, `rollback`, `interrupt`, `queue-v1`, `trust-posture` excluding `unsafe-host-account`, `reset-session`, `select-model`, `project-cwd-v1`, `owner-work-v1`), and publishes `UiEvent::ControlResult` on `machine/ui/events` (including `ok: false` for unknown/invalid commands).
- When `AgentEngine` settles into `UiActivityState::Idle` with empty pending/active queues, zero active retries/recovery, and zero unresolved blocking yield requests (`waiting_submission_ids` empty), it emits `UiEvent::AgentSettled` after `UiEvent::InputCompleted` and the idle `UiEvent::Activity` event.

### Layer 1: Shared `EmbedEventStream`, `RootAgentClient`, `host serve`, `attach`, `ns`
- `crates/os-host` makes `EmbedEventStream::open` public, adds `EmbedEvent::{AgentSettled, ControlResult, YieldResolved}`, and extends `RootAgentClient` with `submit_input`, `write_ctl`, `write_ctl_correlated`, `read_file`, and `list_dir`.
- `alan host serve [--reify-ro <dir>]` runs a foreground `AlanOsHost` without a TUI, exposes `namespace.ap.sock`, optionally starts `macos_nfs_reification` read-only mounts for `/agent`, `/proc`, `/mnt`, and `/srv`, and shuts down cleanly on stdin EOF or signals.
- `alan attach [--agent <path>]` connects via `AttachClient` (`AgentActorView::Client`) to an explicitly selected `ALAN_INSTANCE_RUNTIME_DIR` endpoint and attaches the file-backed TUI to `/agent/root` or `/agent/<pid>` without owning instance lifetime. (`--agent` here is an in-namespace process path, never the retired boot-time workspace flag.)
- `alan ns {ls,cat,tail,write,submit,respond,ctl}` executes direct `aP` operations on the selected live instance under `AgentActorView::Client`.

### Layer 2: `alan rpc` and `alan -p --json --schema`
- `alan rpc [--attach]` speaks strict LF-only JSONL (`\n` delimited; `U+2028`/`U+2029` escaped in serialized JSON). Commands (`submit`, `prompt`, `interrupt`, `clear_queue`, `continue_queue`, `respond_yield`, `compact`, `rollback`, `reset_session`, `select_model`, `set_project_cwd`, `set_trust_posture`, `get_state`, `get_tape`, `get_action`, `list_processes`, `memory_recall`, `ns_read`, `ns_ls`) emit `response` frames carrying optional `id` correlation, while `EmbedEventStream` streams asynchronous `event` frames.
- `alan -p --json --schema <json-or-@path>` populates `StdioTaskOptions.response_schema`. If a turn hits Yield (`waiting_for_response`), `stdio_json.rs` emits `JsonStreamEvent::YieldRequested` and `TurnFinished { status: "yielded", answer: "" }` and returns `YIELD_EXIT_CODE` (`42`).
- `scripts/external-control/alan_rpc_client.py` reads stdout in binary mode and splits lines strictly on `b"\n"`, stripping optional trailing `b"\r"`.

### Layer 3: `alan mcp-serve` and Orchestrator Skill
- `alan mcp-serve [--attach]` implements JSON-RPC 2.0 over stdio (`initialize`, `notifications/initialized`, `tools/list`, `tools/call`, `resources/list`, `resources/read`) with 7 tools (`alan_start`, `alan_submit`, `alan_wait`, `alan_respond_yield`, `alan_control`, `alan_inspect`, `alan_stop`) and `alan://` resources.
- `.agents/skills/alan-external-control/SKILL.md` documents security posture, CoW isolation, structured outputs, HITE `alan attach`, and choosing among MCP, `alan rpc`, and `alan ns`.

## Risks / Rollback

- **Source-file size & crate boundaries**: `crates/os-host/src/embed_events.rs` is near 1000 lines; modularize into `embed_events/` and keep all `.rs` files <= 1000 lines without adding new crate dependencies.
- **Lock discipline**: async `select!` loops in `alan rpc` and `alan mcp-serve` must not hold `tokio::sync::Mutex` across `.await` points.
- **Clean rollback**: all new surfaces sit cleanly behind additive `UiEvent`/`EmbedEvent` variants and dedicated subcommands (`host serve`, `attach`, `ns`, `rpc`, `mcp-serve`), leaving interactive bare `alan` unchanged.
