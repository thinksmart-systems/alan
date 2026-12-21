---
name: alan-external-control
description: Delegate coding, multi-repo inspection, and governed autonomous work to an Alan (`alan9`) instance from Antigravity or external orchestrators via MCP (`alan mcp-serve`), LF-only JSONL RPC (`alan rpc`), one-shot JSON (`alan -p --json`), or `aP` namespace commands. Use when running tasks inside Alan's OS sandbox with explicit Host Mount grants, `confined-smart` System 1/2 governance, schema-constrained outputs, or live `alan attach` handoff.
---

# External Control of Alan (`alan9`)

Use Alan as a confined, auditable execution runtime when orchestration requires OS-level sandboxing, explicit Host Mount grants, multi-role `System 1` / `System 2` governance, schema-constrained outputs, or Human-in-the-End (`HITE`) supervision and terminal handoff (`alan attach`).

## Step 1: Preflight

Before booting an Alan instance or adding Alan workers, verify binary freshness, credentials, routing roles, and explicit grants:

```bash
alan --version
alan account list
alan pool list
alan role list
alan host grant list
```

If updating Alan, install from the official release channel (`alan update --channel beta` — never local compile installs). **Restart note**: if an external host (such as Antigravity) already spawned a long-lived `alan mcp-serve` process prior to `alan update`, either restart/reload that MCP server or point `AlanRpcClient(alan_bin="/Users/morris/.local/bin/alan")` at the updated binary so requests do not hit a stale child process.

**Done when**: required accounts show `credential=configured`, `default` (plus `system1`/`system2` if using `confined-smart`) are bound as intended, and target directories are either clean git worktrees or read-only reference repos.

## Step 2: Choose Surface, Posture, Grants & Effort

Pick the lightest surface and narrowest sandbox boundary that fit the task:

| Surface | Best For | Lifecycle Model |
| --- | --- | --- |
| `alan_alan-mcp` (`alan mcp-serve`) | Antigravity direct delegation, `alan://` resource inspection, single-instance HITE supervision | Foreground stdio JSON-RPC 2.0 (`alan_start` .. `alan_stop`) |
| `AlanRpcClient` ([scripts/external-control/alan_rpc_client.py](../../../scripts/external-control/alan_rpc_client.py)) | Python orchestrators, thin Antigravity `/swarm` workers, batch or parallel multi-instance runs | Strict `0x0A` (`\n`) JSONL over stdin/stdout; shuts down on EOF |
| `alan -p --json [--schema ...]` | One-shot CI or shell verification gates | Streams NDJSON; exits **`42`** (`YIELD_EXIT_CODE`) on Yield |
| `alan host serve [--reify-ro <dir>]` + `alan ns` | File-native `aP` inspection (`ls`, `cat`, `tail`, `ctl`) & macOS NFS read-only tree | Headless foreground host until stdin EOF / signal |

Grant and posture mapping:
- **Read-only audit / multi-repo research**: create `read-only` grants (`alan host grant save <id> <dir> --access read-only`), pass `grants=[...]`, and boot with `posture: "governed"` (or `"confined-smart"`).
- **Confined implementation / builds (single or `/swarm` parallel)**: create a dedicated git worktree, save a `read-write` grant for the worktree (`alan host grant save <wt-id> <wt-dir> --access read-write`) plus `read-only` grants for any reference repos, and boot with `cwd: "/mnt/grants/<wt-id>"` and `posture: "confined-smart"`.
- **Pre-authorized confined automation in an isolated worktree**: `posture: "confined-trusted"` (never `unsafe-host-account` — rejected fail-closed by MCP and RPC).

Routing roles and `reasoning_effort`:
- **Persistent role/candidate defaults**:
  - `alan role set default accounts/<acc>/call/<model> --effort high`
  - `alan pool create <pool> --strategy ordered --cross-model-fallback --candidate <acc>/<model>@low`
  - `alan role set system1 pools/<pool> --effort low`
  - `alan role set system2 accounts/<acc>/call/<model> --effort high`
- **Per-turn override**: pass `reasoning_effort` (`none|minimal|low|medium|high|xhigh|max|ultra`) to `alan_submit` or `AlanRpcClient.submit(...)`.

## Step 3: Spawn & Supervise Multi-Turn Work (MCP & RPC)

### MCP Flow (`alan_alan-mcp`)
1. `alan_start(cwd="<authorized host directory>", grants=["<wt-id>"], posture="confined-smart", ephemeral=true|false)` -> capture `instance_id`, `root_pid`, `socket`, and `attach_cmd`.
2. `alan_submit(instance_id=..., prompt=..., response_schema=..., reasoning_effort=...)`. Save the returned `submission_id`. For an explicit command use `intent="command"` in a permitted cwd.
3. `alan_wait(instance_id=..., until="settled", timeout_ms=120000)`:
   - Match each answer to its `submission_id`. Queued work can stop at `turn_finished` before settlement. On timeout, wait again on the same target without resubmitting. Treat partial snapshots as provisional.
   - For a command match `actions[].call_id` to the submission. Check status and exit even on completed turns. A refused launch can have no exit code. Inspect `<action_path>/result` or page `<action_path>/output` via `next_offset` when truncated.
   - On `status == "yield"`, inspect `pending_yields` (and `alan://<id>/agent/root/machine/tape` or `alan://<id>/proc`). Under ADR-0071, automation may only answer `kind == "structured_input"` task questions with `alan_respond_yield`; approval, confirmation, and mount yields are human-only (`PERMISSION_DENIED` from automation) and must be escalated to the human in `Alan.app` GUI or via `attach_cmd` (`alan attach`).
   - Follow-up turns reuse the same `instance_id` via `alan_submit`.
4. Read `alan://` resources (`namespace`, `ui/activity`, `ui/plan`, `tape`, `proc`) or call `alan_inspect` for progressive-disclosure reads without blowing context.
5. **Live supervision in `Alan.app` GUI or terminal**:
   - **GUI-visible workflow (recommended for watching progress in `Alan.app`)**: start or open the project session in `Alan.app`, read its `runtime_dir` (e.g. from `alan.session.focus`), attach with `alan_start(attach_runtime_dir="<runtime_dir>")` or `alan rpc --attach --runtime-dir "<runtime_dir>"`, and have the human grant delegation in `Alan.app` (`machine/delegation`). The human sees live progress, approves human-only yields, and can Takeover/Handback at any time.
   - **Terminal handoff**: share `attach_cmd` (`ALAN_INSTANCE_RUNTIME_DIR=... alan attach`) whenever the user wants live non-owning TUI inspection or manual steering on the same `/agent/root`.

### Python RPC Flow (`AlanRpcClient`)
Always invoke [scripts/external-control/alan_rpc_client.py](../../../scripts/external-control/alan_rpc_client.py) so stdout is read in binary mode and split strictly on `0x0A` (`\n`), avoiding `U+2028`/`U+2029` JSONL bugs:

```python
from alan_rpc_client import AlanRpcClient

with AlanRpcClient(alan_bin="/Users/morris/.local/bin/alan").start(
    cwd="/mnt/grants/my-wt", grants=["my-wt"], smart=True
) as client:
    client.submit("Design and check module X", reasoning_effort="high")
    ev = client.wait_for_settled(stop_on_yield=True)
    if ev["type"] == "yield_requested":
        if ev.get("kind") == "structured_input":
            client.respond_yield(ev["request_id"], {"answer": "proceed"})
            client.wait_for_settled()
        else:
            # Approval/mount yields are human-only (ADR-0071): escalate to Alan.app or `alan attach`.
            raise RuntimeError(f"Human approval required: {ev}")
```

Supported `alan rpc` commands: `submit`, `prompt`, `interrupt`, `clear_queue`, `continue_queue`, `respond_yield`, `compact`, `rollback`, `rollback_if_current`, `reset_session`, `select_model`, `set_project_cwd`, `set_trust_posture`, `get_state`, `get_tape` (`entries` by default; pass `include_raw: true` for raw JSONL `content`), `get_action`, `list_processes`, `memory_recall`, `ns_read`, `ns_ls`.

Structured error codes (`error_code` + optional `remediation`):
- RPC / MCP: `PARSE_ERROR`, `UNKNOWN_COMMAND`, `UNKNOWN_INSTANCE`, `POSTURE_FORBIDDEN`, `POSTURE_CEILING_EXCEEDED`, `GRANT_REQUIRED`, `TARGET_MISMATCH`, `WAIT_CONFLICT`, `INVALID_ARGUMENT`, `PERMISSION_DENIED`, `NOT_FOUND`, `INTERNAL_ERROR`, `RUNTIME_RECOVERABLE_ERROR`, `RUNTIME_ERROR`.
- NDJSON (`alan -p --json`): `ATTACHMENT_FAILED`, `TASK_CANCELLED`, `TASK_FAILED`, `STREAM_CLOSED`, `RUNTIME_ERROR`.

Unified JSON stream event schema (`alan -p --json`, `alan rpc`, `alan ns submit|events --json`):
- Core event `type` tags: `text_delta`, `tool_start`, `tool_end`, `yield_requested`, `turn_finished`, `error`.
- Core fields: `tool_start` (`call_id`, `action_path`, `name`, `title`), `tool_end` (`call_id`, `action_path`, `name`, `status`, `preview`, `preview_truncated`), `yield_requested` (`request_id`, `kind`, `prompt`, `options`), `error` (`error_code`, `message`, optional `remediation`).

## Step 4: Swarm & Subagent Delegation

For multi-worker parallel tasks (`/swarm`) or isolated background subagents where Antigravity handles board coordination while Alan runs confined work inside worktrees, read [references/orchestration-templates.md](./references/orchestration-templates.md).

## Step 5: Verify, Land Changes & Clean Up

1. Stop the Alan instance cleanly (`alan_stop` in MCP, or exiting the `AlanRpcClient` context manager) so checkpoints flush and no foreground host lingers.
2. Independently inspect Alan's edits, diffs, and build/test verification inside the host worktree before merging.
3. Revoke temporary per-task Host Mount grants when the task completes:
   ```bash
   alan host grant revoke <grant-id>
   ```

## Security Invariants (Fail-Closed)

- **No ambient daemon**: Hosted instances run only in the foreground of `alan host serve`, `alan rpc`, or `alan mcp-serve` and terminate cleanly on stdin EOF or `SIGINT`/`SIGTERM`.
- **No runtime privilege escalation**: `machine/ctl`, `alan rpc`, and `alan mcp-serve` never accept `unsafe-host-account` and never bypass explicit `--grant` mount boundaries.
- **Client write bounds**: External attachments operate under `AgentActorView::Client` (writes allowed only on `io/input`, `machine/ctl`, `requests/<id>/response`, and `/agent/history` continuity controls).
