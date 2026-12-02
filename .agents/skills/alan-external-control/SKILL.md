---
name: alan-external-control
description: Delegate coding, file inspection, and governed autonomous work to an Alan (`alan9`) instance from Antigravity or external orchestrators via MCP, LF-only JSONL RPC, one-shot JSON, or `aP` namespace commands.
---

# External Control of Alan (`alan9`)

Use Alan as a confined, auditable execution environment when external orchestration needs OS-level sandboxing, explicit Host Mount grants, structured JSON outputs, durable continuity, or Human-in-the-End (`HITE`) supervision.

## When to Delegate to Alan

- **Confined native execution (`--grant` + `--smart`)**: Run repo edits, builds, or tests inside Alan's OS sandbox (`--smart` enables adaptive System 1 review while keeping confinement active; pass `--grant <id>` for pre-authorized System Store Host Mount grants).
- **Tier-3 Copy-on-Write isolation**: Use Alan's native CoW (`clonefile`/`FICLONE`) or `branchfs` workstreams when speculative edits should remain reversible until human sync-back review.
- **Schema-constrained outputs (`response_schema` / `--schema`)**: Enforce validated JSON output per turn with automatic bounded retry recovery.
- **Cross-task `memfs` continuity**: Reuse Alan's `Memory Stores` and handoff artifacts across sessions without leaking state into Host directories.
- **HITE live handoff (`alan attach`)**: Every hosted foreground Alan instance (`alan rpc`, `alan mcp-serve`, `alan host serve`) exposes `namespace.ap.sock` so a human can run `alan attach` in any standard terminal to inspect or steer the exact same live `/agent/root` without stopping the orchestrator.

## Choosing the Right Control Surface

| Surface | Best For | Lifecycle Model |
| --- | --- | --- |
| `alan mcp-serve [--attach]` | Antigravity / MCP tool callers | Foreground stdio JSON-RPC 2.0 (`alan_start` .. `alan_stop`) |
| `alan rpc [--attach]` + `AlanRpcClient` | Multi-turn Python / script orchestrators | Strict LF-only JSONL over stdin/stdout; closes on stdin EOF |
| `alan -p --json [--schema ...]` | Single-turn CI / shell pipelines | Streams NDJSON; exits `42` (`YIELD_EXIT_CODE`) on Yield |
| `alan host serve [--reify-ro <dir>]` + `alan ns` | File-native inspection (`ls`, `cat`, `tail`, `ctl`) & macOS NFS read-only tree | Headless foreground host until stdin EOF / signal |

## 1. MCP Mode (`alan mcp-serve`)

Configure an MCP client to spawn `alan mcp-serve` (or `alan mcp-serve --attach` against an explicit `ALAN_INSTANCE_RUNTIME_DIR`). It exposes 7 coarse-grained tools and read-only `alan://` resources over stdio:

- **Tools**: `alan_start`, `alan_submit`, `alan_wait`, `alan_respond_yield`, `alan_control`, `alan_inspect`, `alan_stop`.
- **Resources**: `alan://proc`, `alan://agent/root/machine/status`, `alan://agent/root/machine/tape`, `alan://agent/root/requests`.

Typical flow: `alan_start` -> `alan_submit` -> `alan_wait` (if Yield returned, resolve via `alan_respond_yield` -> `alan_wait`) -> `alan_inspect` -> `alan_stop`.

## 2. RPC Mode (`alan rpc` & `AlanRpcClient`)

Use `scripts/external-control/alan_rpc_client.py` from Python so stdout is read in binary mode and split strictly on `0x0A` (`\n`), preventing `U+2028`/`U+2029` line-splitting bugs:

```python
from alan_rpc_client import AlanRpcClient

with AlanRpcClient().start(cwd="/path/to/project", grants=["my-repo"], smart=True) as client:
    client.submit("Run tests and summarize failures", response_schema={"type": "object"})
    ev = client.wait_for_settled(stop_on_yield=True)
    if ev["type"] in ("pending_request", "yield_requested"):
        client.respond_yield(ev["request_id"], "approve")
        client.wait_for_settled()
    tape = client.get_tape(since_offset=0)
```

Supported `alan rpc` commands: `submit`, `prompt`, `interrupt`, `clear_queue`, `continue_queue`, `respond_yield`, `compact`, `rollback`, `reset_session`, `select_model`, `set_project_cwd`, `set_trust_posture`, `get_state`, `get_tape`, `get_action`, `list_processes`, `memory_recall`, `ns_read`, `ns_ls`.

## 3. One-Shot JSON (`alan -p --json --schema`)

For single-turn automation:

```bash
alan --grant my-repo --smart -p "Audit src/auth.rs" --json --schema @schema.json
```

If Alan pauses for approval or input (`Yield`), stdout emits `yield_requested` followed by `turn_finished` (`status: "yielded"`) and exits with code **`42`**.

## 4. Headless Host + Namespace CLI (`alan host serve` & `alan ns`)

Run a headless foreground instance (optionally projecting a read-only macOS NFS tree for `grep`/`jq`/`tail -f`):

```bash
ALAN_INSTANCE_RUNTIME_DIR=/tmp/alan-run alan host serve --reify-ro /tmp/alan-mnt
```

From another terminal (with `ALAN_INSTANCE_RUNTIME_DIR=/tmp/alan-run`):

```bash
alan ns ls /agent/root
alan ns submit --mode follow_up "Inspect failing unit test"
alan ns tail /agent/root/machine/ui/events
alan ns ctl compact
alan attach --agent /agent/root   # Non-owning human TUI attach
```

## Security Invariants (Fail-Closed)

- **No ambient daemon**: Hosted instances live only in the foreground of `alan host serve`, `alan rpc`, or `alan mcp-serve` and shut down cleanly on stdin EOF or `SIGINT`/`SIGTERM`.
- **No runtime privilege escalation**: `machine/ctl`, `alan rpc`, and `alan mcp-serve` never accept `unsafe-host-account` / `unsafe_host_account` and never bypass Host Mount Service explicit `--grant` boundaries.
- **Client write bounds**: External attachments operate under `AgentActorView::Client` (writes allowed only on `io/input`, `machine/ctl`, `requests/<id>/response`, and `/agent/history` continuity controls).
