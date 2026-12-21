# File-Native External Control Plane (Layered aP, Host Serve, RPC, and MCP)

Implemented in #1222. See the [external control contract](../../openspec/specs/external-control-plane/spec.md).
ADR-0068 preserves this boundary. The desktop and Live Apps cannot use
presentation controls as a privileged route to this command plane.
Refines [ADR-0024](0024-plan9-kernel-model.md),
[ADR-0028](0028-remote-attachment-model.md),
[ADR-0036](0036-separate-host-and-alan-os-command-planes.md),
[ADR-0045](0045-local-hosts-attach-over-ap-unix-sockets.md),
[ADR-0047](0047-closing-an-agent-view-only-detaches.md),
[ADR-0060](0060-explicit-delegation-separates-approval-and-isolation.md),
[ADR-0061](0061-terminal-native-os-boundary-quartermaster-and-first-party-providers.md),
[ADR-0063](0063-actor-fileserver-multi-writer-and-event-supervision.md), and
[ADR-0064](0064-file-tree-native-alan-gui-direction.md).

## Context

External orchestrators, IDE agents (such as Antigravity), CI scripts, and headless automation hosts increasingly need to launch, steer, inspect, and unblock Alan instances without screen-scraping a PTY or inventing a second runtime outside `alan9`.

Existing agent RPC designs—notably Pi's session-RPC model—demonstrate clean ergonomics for programmatic callers:

1. **Strict LF-only JSONL framing**: frames are delimited solely by `0x0A` (`\n`), avoiding JavaScript/line-scanner pitfalls where Unicode `U+2028` / `U+2029` inside JSON string values split a message mid-payload.
2. **Decoupled command responses and event streams**: optional request `id` correlation matches synchronous command acknowledgements (`response` frames) independently of asynchronous agent turn/tool events.
3. **Explicit quiescence and queue scheduling**: a dedicated `agent_settled` quiescence signal distinguishes "one submission ended" from "the agent's queues, children, and pending yields are fully idle," while `streamingBehavior` (`steer` vs `followUp`) controls mid-turn queuing.
4. **Structured interactive pause/resume**: `extension_ui_request` / `extension_ui_response` lets external controllers resolve interactive prompts or approvals cleanly.

At the same time, Alan already ships a stronger multi-client file-server substrate (`alan9`):

- **Explicit local `aP` sockets**: foreground instances expose `namespace.ap.sock` under `HostEndpointPaths` (`ALAN_INSTANCE_RUNTIME_DIR`) with UID peer validation (`ADR-0045`).
- **Mount-time write boundaries**: `AgentActorView::Client` (`ADR-0063`) restricts external clients to writing `io/input`, `machine/ctl`, `requests/<id>/response`, and `/agent/history` continuity controls while rejecting engine-owned writes with `ErrorCode::NoAccess`.
- **Protocol-level single-writer leases**: `OpenMode::WriteExclusive` (`ADR-0063`) protects `machine/tape`, `io/output`, and `machine/ui/events`.
- **Event-driven supervision & inputs**: `/proc/<pid>/wait` (`FileKind::Stream`), `/agent/<pid>/events`, `EmbeddedAlan` / `RootAgentClient` / `EmbedEventStream`, `macos_nfs_reification`, and `UserInputRecord` (`alan-input-v1\n` carrying `InputIntent`, `InputMode`, `parts`, and per-turn `response_schema`).

What is missing is a coherent, layered external control plane built **strictly on top of `aP` and `AgentActorView::Client`** that connects Alan's file-tree substrate to script, RPC, and MCP callers without introducing a background daemon or a side-channel control protocol.

## Decisions

### Product readiness direction

Keep the seven tools below. Make common tasks usable without a Skill. Use
tool descriptions for entry, the authorized Namespace for live discovery,
and shared guidance for advanced workflows. Client registration belongs to
the Host. It confers neither model credentials nor project grants.
Pin the explicitly selected boot and Agent. Require authorization before
reuse. [ADR-0071](0071-revocable-agent-delegation.md) binds delegated writes
to the authorized attachment. Client registration and actual client operation
remain separate qualification gates under [ADR-0068](0068-personal-computing-and-composable-intelligence.md#product-readiness-order).

Use command intent for deterministic execution and Agent intent for reasoning.
Quiescence is distinct from a turn outcome and independent verification.
Preserve submission identity, bounded previews, actual exit status when known
and evidence paths. On ambiguous attribution or timeout inspect before retry.
Keep one outstanding delegation per target until results can be attributed.
MCP wait reports `yield`. One-shot JSON reports `yielded` on interruption
for user input.

### Layer 0: Quiescence and Correlated Control Contracts (`crates/agent-protocol`, `crates/agentfs`, `crates/agent-engine`)

1. **`UiEvent::AgentSettled` quiescence contract**:
   Add `UiEvent::AgentSettled { quiesced: bool, active_children: usize, pending_requests: usize }` to `alan-agent-protocol`. Once the Agent Engine reaches `UiActivityState::Idle` with empty pending/active submission queues, no active retries/recovery, and zero unresolved blocking yield requests (`waiting_submission_ids` empty), it emits `UiEvent::AgentSettled { quiesced: true, active_children, pending_requests: 0 }` on `machine/ui/events` **after** `UiEvent::InputCompleted` and the idle `UiEvent::Activity` update.
2. **Correlated `ctl-v1` envelope and `UiEvent::ControlResult`**:
   Extend `machine/ctl` to accept `ctl-v1 {"id":"<id>","command":"<raw_ctl_command>"}` wrapping any supported `machine/ctl` command (`compact`, `rollback [N]`, `interrupt`, `queue-v1 continue|discard|interrupt <submission_id>`, `trust-posture governed|confined-smart|confined-trusted`, `reset-session`, `select-model <id> <model>`, `project-cwd-v1 ...`, `owner-work-v1 ...`). Executing a `ctl-v1` command emits `UiEvent::ControlResult { id, command, ok, detail }` on `machine/ui/events` (emitting `ok: false` with a descriptive `detail` on invalid/rejected inner commands). `machine/ctl` MUST reject `unsafe-host-account` requests fail-closed.

### Layer 1: Shared `aP` Event Projection, Headless Foreground Host, Symmetric Attach, and File-Native CLI (`crates/os-host`, `crates/alan`)

1. **Shared `EmbedEventStream` and expanded `RootAgentClient`**:
   - Make `EmbedEventStream::open(shell, agent_path)` public so both embedded apps and CLI tools (`alan rpc`, `alan mcp-serve`) share one `aP` stream decoder without duplicating tail parsers.
   - Add `EmbedEvent::AgentSettled`, `EmbedEvent::ControlResult`, and `EmbedEvent::YieldResolved { request_id, status }` (signaled when an open `requests/<id>` reaches terminal status).
   - Extend `RootAgentClient` with `submit_input(intent, mode, text, parts, response_schema)`, `write_ctl(command)`, `write_ctl_correlated(id, command)`, `read_file(path)`, and `list_dir(path)`.
2. **Headless foreground `alan host serve [--reify-ro <dir>]`**:
   Boots a foreground `AlanOsHost` without a TUI, serving `namespace.ap.sock` (via `ALAN_INSTANCE_RUNTIME_DIR` or a private runtime dir) until stdin EOF or `SIGINT`/`SIGTERM`. When `--reify-ro <dir>` is passed on macOS, it projects read-only `/agent`, `/proc`, `/mnt`, and `/srv` views via `macos_nfs_reification` (`ReifiedMountManager` / `NfsLoopbackServer`) for standard POSIX read inspection (`grep`, `jq`, `tail -f`).
3. **Symmetric non-owning `alan attach [--agent <path>]`**:
   Attaches a non-owning client TUI (or RPC client via `alan rpc --attach`) to an explicitly selected running instance's `namespace.ap.sock` using `AttachClient` (`AgentActorView::Client`), targeting `/agent/root` or a specific `/agent/<pid>` path. Closing the attached client only detaches (`ADR-0047`); the hosting foreground process retains instance lifetime. Here `--agent <path>` identifies a target Agent Process path inside the mounted namespace and does not revive retired workspace/boot-time `--agent` selection (`ADR-0054`).
4. **File-native `alan ns {ls,cat,tail,write,submit,respond,ctl}`**:
   Thin `aP` CLI subcommands operating against an explicitly selected live instance (`ALAN_INSTANCE_RUNTIME_DIR`) over `AttachClient` (`AgentActorView::Client`):
   - `ls <path>`, `cat <path>`, `tail <path>`: inspect `/proc`, `/agent`, `/mnt`, `/srv`, `machine/tape`, and `machine/ui/events`.
   - `write <path>`: write to client-writable files (`AgentActorView::Client` enforces `NoAccess` on engine-owned paths).
   - `submit`: encode `UserInputRecord` (`--mode`, `--intent`, `--schema`) to `io/input`.
   - `respond <request_id>`: write response payload to `requests/<request_id>/response`.
   - `ctl <command>`: write plain or correlated `ctl-v1` commands to `machine/ctl`.

### Layer 2: Strict LF-Only JSONL `alan rpc` and Structured `-p --json` Yield Exit (`crates/tui`, `crates/alan`)

1. **`alan rpc [--attach]`**:
   - Either boots a foreground `AlanOsHost` (`alan rpc`) or attaches as a non-owning `AttachClient` to an existing `ALAN_INSTANCE_RUNTIME_DIR` (`alan rpc --attach`), exposing `namespace.ap.sock` in hosted mode so a human can `alan attach` at any time (HITE).
   - Framing: strict LF-only (`0x0A`) JSONL over stdin/stdout; every JSON line is serialized single-line (`serde_json::to_string`) with `U+2028`/`U+2029` escaped (`\u2028`/`\u2029`) so line readers splitting strictly on `\n` never break mid-message. Diagnostic logs go exclusively to stderr.
   - Commands support optional `id` correlation. Each command emits a `response` frame (`{ "type": "response", "id"?: ..., "command": ..., "success": bool, "data"?: ..., "error"?: ... }`) while `EmbedEventStream` continuously emits typed `event` frames on stdout.
   - Supported commands: `submit`, `prompt`, `interrupt`, `clear_queue`, `continue_queue`, `respond_yield`, `compact`, `rollback`, `reset_session`, `select_model`, `set_project_cwd`, `set_trust_posture`, `get_state`, `get_tape`, `get_action`, `list_processes`, `memory_recall`, `ns_read`, `ns_ls`.
   - `set_trust_posture` accepts only confined postures (`governed`, `confined_smart`, `confined_trusted`) and rejects `unsafe_host_account` fail-closed.
2. **One-shot `alan -p --json --schema <json-or-@path>` and Yield Exit Code `42`**:
   - Add `--schema <SCHEMA>` (inline JSON Schema or `@/path/to/schema.json`) to `alan -p --json` (`StdioTaskOptions.response_schema`), wiring it directly into `UserInputRecord::with_response_schema`.
   - Export `YIELD_EXIT_CODE = 42` from `alan-terminal-ui`. When a one-shot `-p --json` turn pauses on a Yield (`waiting_for_response`), it inspects pending `requests/*`, emits `JsonStreamEvent::YieldRequested { request_id, kind, prompt, options, rollout_id? }` and `TurnFinished { status: "yielded", answer: "" }`, and exits cleanly with code `42` so CI/scripts can inspect the yield and resume or respond without parsing error text.
   - Emit `JsonStreamEvent::AgentSettled { quiesced: true }` once settled.

### Layer 3: Pure-Rust Stdio MCP Server and Orchestrator Skill (`crates/alan`, `.agents/skills/`)

1. **`alan mcp-serve`**:
   Pure-Rust JSON-RPC 2.0 stdio MCP server (`initialize`, `notifications/initialized`, `tools/list`, `tools/call`, `resources/list`, `resources/read`) compiled with existing workspace dependencies over `AlanOsHost` / `RootAgentClient` / `EmbedEventStream` (plus `--attach` support for an existing live instance).
   - **7 coarse-grained tools**: `alan_start`, `alan_submit`, `alan_wait`, `alan_respond_yield`, `alan_control`, `alan_inspect`, `alan_stop`.
   - **Read-only `alan://` resources**: the selected target’s namespace, activity, plan and Tape, plus `alan://<instance_id>/proc`. Use `alan_inspect` for scoped directory and file reads.
2. **External orchestrator skill (`.agents/skills/alan-external-control/SKILL.md`)**:
   Documents when and how external orchestrators (such as Antigravity) delegate tasks to Alan—highlighting OS sandboxing + `--grant` + `--smart`, Tier-3 CoW isolation, `response_schema`, `memfs` continuity, HITE `alan attach` handoff, `alan mcp-serve`, `alan rpc` / `scripts/external-control/alan_rpc_client.py`, and `alan host serve --reify-ro` + `alan ns`.

## Explicit Non-Goals

- **No always-on `aland` background daemon**: preserves [ADR-0056](0056-bare-alan-attaches-to-root-agent.md) and [ADR-0061](0061-terminal-native-os-boundary-quartermaster-and-first-party-providers.md). Every hosted instance lives in the foreground of `alan`, `alan host serve`, `alan rpc`, or `alan mcp-serve` until stdin EOF or signal termination.
- **No side-channel HTTP/WebSocket RPC**: preserves [ADR-0045](0045-local-hosts-attach-over-ap-unix-sockets.md) and [ADR-0064](0064-file-tree-native-alan-gui-direction.md). External control flows exclusively through `aP` (`AgentActorView::Client`) and stdio process endpoints (`alan rpc`, `alan mcp-serve`).
- **No runtime trust escalation or Host Mount bypass**: preserves [ADR-0060](0060-explicit-delegation-separates-approval-and-isolation.md). Runtime `machine/ctl`, `alan rpc`, and `alan mcp-serve` MUST NOT escalate to `UnsafeHostAccount` or grant arbitrary Host OS paths without prior Host Mount Service authorization.
- **No private control-plane database**: all durable state remains in `alan9` System/Host Stores, rollouts, checkpoints, and `memfs`.

## Alternatives and Consequences

- **Expose an HTTP/WebSocket server inside `AlanOsHost`**: rejected; duplicates `aP` authentication, bypasses `AgentActorView::Client`, invites ambient daemon drift, and adds network/port surface where stdio + `namespace.ap.sock` already work cleanly.
- **Wrap `alan -p --json` in a Python-only supervisor**: rejected as the primary contract; without `UiEvent::AgentSettled`, `ctl-v1` correlation, and persistent `alan rpc` / `alan mcp-serve`, multi-turn steering, queue control, and yield resolution require restarting processes per turn.
- **Positive consequences**: external agents, IDEs, Python scripts, and human operators in standard terminals (`alan attach`) all operate on the exact same live `/agent/root` over `AgentActorView::Client`, giving HITE observability without split-brain state.
- **Trade-offs**: keeping everything on `aP` requires `UiEvent::AgentSettled` and `ctl-v1` correlation in the engine and shared `EmbedEventStream` decoding in `alan-os-host`, plus disciplined LF-only framing in `alan rpc` and `AlanRpcClient`.

## References

- [ADR-0024: Plan 9 Kernel Model](0024-plan9-kernel-model.md)
- [ADR-0036: Separate Host and Alan OS Command Planes](0036-separate-host-and-alan-os-command-planes.md)
- [ADR-0045: Local Hosts Attach Over aP Unix Sockets](0045-local-hosts-attach-over-ap-unix-sockets.md)
- [ADR-0047: Closing an Agent View Only Detaches](0047-closing-an-agent-view-only-detaches.md)
- [ADR-0060: Explicit Delegation Separates Approval and Isolation](0060-explicit-delegation-separates-approval-and-isolation.md)
- [ADR-0061: Terminal-Native Alan, OS-Boundary Security, Quartermaster and First-Party Providers](0061-terminal-native-os-boundary-quartermaster-and-first-party-providers.md)
- [ADR-0063: Actor-Isolated FileServers, Multi-Writer Boundaries, and Event-Driven Process Supervision](0063-actor-fileserver-multi-writer-and-event-supervision.md)
- [ADR-0064: File-Tree-Native Alan GUI Direction](0064-file-tree-native-alan-gui-direction.md)
- [OpenSpec change `add-file-native-external-control-plane`](../../openspec/changes/archive/2026-12-16-add-file-native-external-control-plane/proposal.md)
