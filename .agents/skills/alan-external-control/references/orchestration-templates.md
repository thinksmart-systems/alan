# Alan Orchestration Templates (Subagent & `/swarm`)

Use these templates when pairing a lightweight Antigravity coordinator/worker with confined Alan execution via `AlanRpcClient` or `alan_alan-mcp`.

## Grant & Posture Quick Reference

| Task Profile | Worktree / Path | Grants | Posture | Effort Guidance |
| --- | --- | --- | --- | --- |
| Read-only codebase/architecture audit | Target repo | `<repo-ro>` (`--access read-only`) | `governed` or `confined-smart` | `medium` or `high` |
| Feature design + scaffold (multi-repo ref) | Dedicated git worktree + reference repos | `<wt-rw>` (`--access read-write`), `<ref-ro>` (`--access read-only`) | `confined-smart` | `default`: `high`, `system1`: `low`, `system2`: `high` |
| Focused unit fix or test authoring | Dedicated git worktree | `<wt-rw>` (`--access read-write`) | `confined-smart` or `confined-trusted` | `medium` or turn `low` |
| Independent verification / PR pre-check | Target branch/worktree | `<wt-ro>` (`--access read-only`) | `confined-smart` | `high` |

## Pattern A: Thin Antigravity Subagent + `AlanRpcClient`

Register a lightweight subagent (`Model="flash"`) that boots an Alan instance, drives multi-turn execution with `AlanRpcClient`, handles safe Yields (escalating uncertain ones back to the parent), and cleans up:

```markdown
You are a thin orchestrator wrapping a confined Alan (`alan9`) runtime for: <TASK>.

1. Confirm grants exist (`alan host grant list`): `<wt-grant>` (rw) and `<ref-grants>` (ro).
2. Write and run a small Python driver importing `AlanRpcClient` from
   `scripts/external-control/alan_rpc_client.py` (in the Alan repo):
   - Boot with `alan_bin="alan"`, `cwd="/mnt/grants/<wt-grant>"`, `grants=[...]`, `smart=True` (or `.attach(runtime_dir)` to attach to a live `Alan.app` session for GUI-visible progress).
   - Submit the clear task spec; wait with `stop_on_yield=True`.
   - For `kind == "structured_input"` task questions, inspect `request` details and answer with `respond_yield(...)`; for approval/confirmation/mount yields (human-only under ADR-0071), pause and escalate to the human in `Alan.app` GUI or via `alan attach`.
   - Call `get_state()` / `get_tape()` for final evidence and close cleanly on completion.
3. Return the changed files, exact verification command output, and any runtime frictions observed.
```

## Pattern B: `/swarm` Worker Wrapping Alan

When coordinating multiple parallel workstreams on the shared Swarm board (`workspace: "share"` for concurrent editors, or pre-created worktree grants):

- **Model choice**: Run the Antigravity wrapper shell on a lightweight model while Alan uses its configured `default` / `system1` / `system2` routing roles.
- **Brief template**:
  - **Owns**: Worktree grant `<wt-grant>` (`rw`), reference grants `<ref-grants>` (`ro`), deliverables `<files>`.
  - **Runtime control**: Use `AlanRpcClient(alan_bin="/Users/morris/.local/bin/alan")` so this worker's Alan instance stays independent from any other worker's instance.
  - **Handoff & cleanup**: Post changed paths + verification results on the board (`@coordinator`), wait for review or close `AlanRpcClient` cleanly before `swarm(action="kill")`.
