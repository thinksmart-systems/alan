# external-control-plane Specification

## Purpose

Define foreground attachment, file-native command, RPC and MCP behavior over aP.

## Requirements

### Requirement: Engine emits AgentSettled quiescence and correlated ControlResult events
The Agent Engine SHALL emit `UiEvent::AgentSettled` on `machine/ui/events` after transitioning to `UiActivityState::Idle` with empty pending and active queues, no active retries or recovery, and zero unresolved blocking yields, and SHALL execute `ctl-v1` envelopes written to `machine/ctl` and emit correlated `UiEvent::ControlResult` events while rejecting `unsafe-host-account` fail-closed.

#### Scenario: Turn settles with zero queues and zero pending yields
- **WHEN** an Agent Process finishes a turn with empty active and queued submissions and zero unresolved requests
- **THEN** `machine/ui/events` receives `UiEvent::AgentSettled` with `quiesced: true` and `pending_requests: 0` after `UiEvent::InputCompleted` and the idle `UiEvent::Activity` event

#### Scenario: Correlated ctl-v1 command succeeds or fails cleanly
- **WHEN** a client writes `ctl-v1 {"id":"c1","command":"compact"}` or an invalid `ctl-v1` command to `machine/ctl`
- **THEN** the engine emits `UiEvent::ControlResult` on `machine/ui/events` with `id: "c1"` and `ok: true` for valid commands or `ok: false` with a diagnostic `detail` for invalid commands

#### Scenario: Runtime ctl-v1 attempts trust escalation to unsafe-host-account
- **WHEN** a client writes a `ctl-v1` command requesting `unsafe-host-account` to `machine/ctl`
- **THEN** the engine rejects the command fail-closed without disabling OS confinement and emits `UiEvent::ControlResult` with `ok: false`

### Requirement: Shared aP client facade, headless foreground host, symmetric attach, and ns CLI
`EmbedEventStream::open` and `RootAgentClient` helpers SHALL operate over any `alan_shell::Shell`; `alan host serve [--reify-ro <dir>]` SHALL run a foreground `AlanOsHost` exposing `namespace.ap.sock` until stdin EOF or termination signal; `alan attach [--agent <path>]` SHALL attach as a non-owning `AgentActorView::Client`; and `alan ns` SHALL execute file-native operations against an explicitly targeted instance.

#### Scenario: Headless foreground host exposes socket and optional read-only NFS view
- **WHEN** a caller starts `alan host serve --reify-ro <dir>`
- **THEN** the foreground process serves `namespace.ap.sock` under the instance runtime directory and mounts read-only `/agent`, `/proc`, `/mnt`, and `/srv` views under `<dir>` on macOS without a TUI
- **AND** closing stdin or sending `SIGINT`/`SIGTERM` cleanly tears down the reified mounts and foreground instance

#### Scenario: Symmetric non-owning attach disconnects without stopping host
- **WHEN** a user runs `alan attach --agent /agent/root` against a live `ALAN_INSTANCE_RUNTIME_DIR` and then quits the attached TUI
- **THEN** the attachment connects via `AttachClient` under `AgentActorView::Client` and disconnecting leaves the hosted `AlanOsHost` and its running Agent Processes alive

#### Scenario: Namespace CLI respects AgentActorView::Client write bounds
- **WHEN** a caller invokes `alan ns write` against an engine-owned path such as `io/output` or `machine/tape`
- **THEN** `AgentActorView::Client` denies the open with `ErrorCode::NoAccess` while permitting `alan ns submit`, `alan ns respond`, and `alan ns ctl`

### Requirement: Strict LF-only JSONL alan rpc and one-shot Yield exit code 42
`alan rpc [--attach]` SHALL read and write single-line JSONL records delimited strictly by `0x0A` (`\n`) with `U+2028`/`U+2029` escaped, correlate `response` frames by optional `id`, stream asynchronous `EmbedEvent` frames, reject `unsafe_host_account` fail-closed, and `alan -p --json --schema` SHALL propagate `response_schema` and exit with code `42` on Yield.

#### Scenario: JSONL stream carries U+2028 and U+2029 inside string values
- **WHEN** `alan rpc` emits an event or response whose JSON text contains `U+2028` or `U+2029`
- **THEN** the wire output encodes those code points as escaped `\u2028` and `\u2029` inside a single `\n`-terminated record so LF-only binary readers never split a frame mid-payload

#### Scenario: Client sends correlated commands and receives interleaved events
- **WHEN** a caller sends `submit`, `prompt`, `interrupt`, `clear_queue`, `continue_queue`, `respond_yield`, `compact`, `rollback`, `reset_session`, `select_model`, `set_project_cwd`, `set_trust_posture`, `get_state`, `get_tape`, `get_action`, `list_processes`, `memory_recall`, `ns_read`, or `ns_ls` with an `id`
- **THEN** `alan rpc` emits a matching `response` frame with that `id` independently of interleaved `event` frames and shuts down cleanly on stdin EOF

#### Scenario: RPC attempts unsafe_host_account or ungranted host access
- **WHEN** a caller invokes `set_trust_posture` with `unsafe_host_account` or requests an ungranted host path
- **THEN** `alan rpc` returns `success: false` without escalating OS confinement or bypassing Host Mount Service grants

#### Scenario: One-shot JSON turn yields for human or controller input
- **WHEN** `alan -p --json --schema <schema>` pauses on a Yield request
- **THEN** stdout emits `YieldRequested` followed by `TurnFinished` with `status: "yielded"` and the process exits with code `42`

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

### Requirement: Submission and command evidence on the existing MCP surface
The MCP server SHALL return a completed submission's ID with its own answer, keep waits resumable after timeout without replay, and expose available direct command evidence through the existing Client view.

#### Scenario: Queued work and timeout
- **WHEN** two inputs are queued and the caller times out then waits again
- **THEN** each completion is returned separately with its submission ID, stopping at a turn boundary before another queued answer even when waiting for settlement
- **AND** waiting does not execute either input again

#### Scenario: Failing explicit command
- **WHEN** a permitted direct command exits nonzero
- **THEN** the wait reports a tool error even if the turn completed and exposes the command exit, Action path and available preview and presentation truncation indicators
- **AND** refusal before launch does not invent a process exit

#### Scenario: Discover authorized mounts
- **WHEN** a caller lists resources on a live instance
- **THEN** it can discover the selected Agent's namespace and inspect evidence without expanding the Client view or acquiring new grants

### Requirement: Process-scoped revocable operation
The Host SHALL bind delegated writes to one live attachment per boot and Process,
within existing permissions. It SHALL check authority at commit and reserve
human decisions, grant expansion and changes of authority to the owner.

#### Scenario: Revoke buffered input
- **WHEN** the owner takes over after an automation write but before its committing clunk
- **THEN** the stale input or response cannot commit, even after hand-back
- **AND** another attachment cannot use the original grant

#### Scenario: Pause pending ordinary work
- **WHEN** the owner takes over during a turn
- **THEN** the active turn may finish and pending ordinary inputs remain paused for explicit continue or discard
- **AND** hand-back to the original connected delegate neither submits nor resumes work

#### Scenario: Connection ends
- **WHEN** a delegated connection ends
- **THEN** a replacement needs a fresh explicit grant and cannot reuse an old boot reference

### Requirement: Attribute versioned input at commit
The Host SHALL mark versioned delegated input from the authorized attachment
as external at commit, regardless of a source supplied by the writer. The
Machine SHALL preserve the optional input source with the message through
queueing, guidance and restoration. Source MUST NOT change permissions,
model roles or scheduling.

#### Scenario: Guidance and hand-back
- **WHEN** an adapter submits work, the desktop user adds guidance and a second delegated input runs after hand-back
- **THEN** both delegated messages retain the external origin while the guidance retains its desktop origin
- **AND** reloading the dialogue restores those sources without replaying submissions or inventing an origin for older messages
