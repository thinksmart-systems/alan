# Design: Codemode `Compute -> Propose` Effects, Budgeted System 1, and Read-Only MCP (Phase 2)

## Context

Phase 1 (`add-readonly-ap-codemode`) established an OS-confined `quickjs-jit`
worker subprocess talking over a framed pipe to a Host `aP` broker with an
unforgeable `ToolExecutionObservations` taint ledger. Phase 2 extends the same
worker/broker architecture with three tightly bounded capabilities—without
allowing arbitrary side effects inside the QuickJS VM.

## Goals / Non-Goals

**Goals:**
- Let a `codemode` script compute and emit a bounded batch of validated
  `edit_file`, `write_file`, and `mcp_call` proposals while keeping the worker
  strictly non-mutating.
- Guarantee that every taint provenance observed during script execution is
  durably persisted to `AgentMachine` **before** any emitted proposal enters
  policy authorization or execution.
- Guarantee that all dispatched proposals reuse Alan's existing
  `orchestrate_tool_batch_internal`, HITE Yield `PauseTurn`,
  `PendingToolReplayBatch`, `ToolEffectLifecycle`, and `mcpfs/invoke.rs`
  `effect_id` / `Outcome::Unknown` machinery with zero VM-stack serialization.
- Expose budgeted finite-choice System 1 decisions (`alan.llm.decide`) via
  `/mnt/llm/system1` and strictly read-only MCP queries
  (`alan.mcp.callReadOnly`) via `mcp2fs`.

**Non-Goals (Phase 2):**
- No imperative in-VM writes, shell execution (`bash` proposals are excluded to
  prevent opaque script-generated shell chains), or side-effecting MCP calls.
- No mid-script suspension/resumption of QuickJS stack frames across HITE Yield
  or Host restarts.
- No persistent script library, offline example regression runner, or
  Quartermaster promotion workflow (owned by Phase 3 `promote-codemode-methods`).

## Decisions

### 1. `Compute -> Propose` Lifecycle and Strict Taint-First Ordering

1. **Inside the worker**:
   - Calling `alan.propose(action)` sends a `Propose` frame to the Host broker.
   - The Host broker immediately validates the proposal schema and enforces
     `proposals.len() < max_proposals` (default 16, hard cap 32, narrowing-only):
     - `edit_file`: `{ kind: "edit_file", path, old_string, new_string, reason? }`
     - `write_file`: `{ kind: "write_file", path, content, reason? }`
     - `mcp_call`: `{ kind: "mcp_call", server, tool, schema_revision, arguments, reason? }`
   - The broker does **not** touch the filesystem or call any MCP server during
     the script run; it only appends the validated `ProposedAction` to the
     Host-owned list.
2. **At script termination (mandatory ordering)**:
   - **Step 1 (Taint Flush)**: Drain `ToolExecutionObservations` and call
     `AgentMachine::mark_context_tainted_durable` for every untrusted or tainted
     source observed during the script (even if the script later erred).
   - **Step 2 (Failure Cutoff)**: If the script ended with an error, timeout,
     memory limit, or cancellation, discard all collected proposals fail-closed
     (zero partial dispatch from an aborted script).
   - **Step 3 (Preview vs Governed Dispatch)**:
     - When `dispatch_proposals` is `false` (default), return `{ success: true, value, logs, proposals, dispatched: false, stats }` so the model or human inspects the preview first.
     - When `dispatch_proposals` is `true`, Host converts each proposal into a
       standard `NormalizedToolCall` (minting a fresh Host-owned `Uuid`
       `effect_id` for each `mcp_call` and validating `schema_revision` against
       current `mcp2fs` state) and hands the batch to the existing
       `orchestrate_tool_batch_internal` loop.
     - Because `AgentMachine` is already marked `context_tainted = true` from
       Step 1, any proposal targeting `/mnt/term`, `/mnt/github`, `/mnt/gdrive`,
       `/mnt/browser`, `/mnt/peer`, or a mutating `mcp_call` automatically hits
       `human-taint-external-egress` / `human-taint-term-mutation` and pauses
       cleanly via ordinary `PauseTurn` + `PendingToolReplayBatch`.

### 2. Budgeted System 1 Evaluation (`alan.llm.decide`)

- Exposed only when the Process namespace includes a callable `/mnt/llm/system1`
  (or configured System 1 connection profile per ADR-0065).
- Worker sends `{ id, op: "llm_decide", args: { prompt, choices } }`.
- Host broker enforces:
  - Narrowing-only per-script cap (`max_decisions`, default 8, hard ceiling 16),
  - Bounded `prompt` size (<= 16 KiB) and finite `choices` count (`2..=16`),
  - Existing `llmfs` `ConnectionLimits::max_decisions` and Process `task_budget`,
  - Timeout and `CancellationToken` propagation.
- Failure returns structured `CODEMODE_DECISION_LIMIT` or
  `CODEMODE_DECISION_UNAVAILABLE`; decision verdicts never widen grants or
  bypass policy.

### 3. Strictly Read-Only `mcp2fs` Calls (`alan.mcp.callReadOnly`)

- Worker sends `{ id, op: "mcp_read_only", args: { server, tool, arguments } }`.
- Host broker verifies all four fail-closed preconditions before forwarding to
  the `mcp2fs` service owner:
  1. `/mnt/mcp/<server>/` is mounted in the calling Process's namespace;
  2. The target tool exists in `/mnt/mcp/<server>/tools/<tool>/schema.json` and
     `arguments` validate against its schema;
  3. Runtime metadata positively classifies the tool as `ToolCapability::Read`
     (any `Write`, `Network`, `Unknown`, or unclassified tool is rejected with
     `CODEMODE_MCP_NOT_READ_ONLY` and remediation pointing to `alan.propose`);
  4. Active policy authorizes the read call without requiring human Yield (if
     policy requires Yield, fail closed with `CODEMODE_APPROVAL_REQUIRED` rather
     than suspending the worker VM).
- Before returning the bounded JSON response to the worker, the broker records
  canonical `mcp_<server>_<tool>` in `ToolExecutionObservations`, guaranteeing
  `TaintSourceKind::ThirdPartyMcp` is persisted durably.

## Risks / Trade-Offs

- **Proposal staleness between compute and approval**: A file or `mcp2fs` schema
  may change while a user reviews a HITE Yield prompt. Mitigation: `edit_file`
  already verifies exact `old_string` context at execution time, and `mcp_call`
  carries `schema_revision` validated immediately before `reserve_effect` in
  `mcpfs/invoke.rs` (rejecting drifted schemas fail-closed).
- **Cost amplification via `alan.llm.decide` loops**: A script could call
  `decide` in a loop. Mitigation: strict per-script `max_decisions` cap,
  `ConnectionLimits::max_decisions`, and visible `stats.decisions_used` in the
  returned envelope and rollout telemetry.

## Phase 2 Exit Criteria (Gate to Phase 3)

1. Automated tests prove taint-before-dispatch ordering, HITE Yield pause/resume
   across Host restart without replaying prior proposals, `schema_revision` drift
   rejection, `CODEMODE_MCP_NOT_READ_ONLY` fail-closed rejection, and
   `CODEMODE_DECISION_LIMIT` enforcement.
2. Dogfooding rollouts confirm multi-file proposals and bounded System 1 triage
   improve end-to-end completion without introducing unknown-effect incidents.
