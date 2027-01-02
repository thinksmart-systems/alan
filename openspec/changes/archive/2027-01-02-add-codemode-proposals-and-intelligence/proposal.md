# Codemode `Compute -> Propose` Effects, Budgeted System 1, and Read-Only MCP (Phase 2)

## Why

Phase 1 (`add-readonly-ap-codemode`) eliminates multi-turn read-only `aP`
crawling and intermediate Tape bloat. Once real rollouts validate Phase 1, two
higher-leverage workflows remain:

1. **Multi-target mutations computed from `aP` analysis without breaking HITE Yield or `EffectsIndex`**:
   An Agent analyzing dozens of files or `/mnt/*` records often computes a
   precise batch of file edits or external `mcp2fs` calls. Executing mutations
   imperatively inside a TypeScript loop would break Alan's crash-recoverable HITE
   Yield (`PauseTurn`) and durable `Outcome::Unknown` replay barrier, because an
   in-memory JS call stack cannot serialize across a Host restart or cleanly
   reconcile half-applied loop iterations.
2. **Composable deterministic code + bounded System 1 / read-only MCP queries**:
   Per [ADR-0055](../../../../docs/adr/0055-agent-machine-composes-typed-capabilities.md)
   and [ADR-0065](../../../../docs/adr/0065-file-native-provider-accounts-quotas-and-routing.md),
   combining deterministic filtering with bounded finite-choice decisions
   (`/mnt/llm/system1`) and read-only `mcp2fs` queries (`ToolCapability::Read`)
   inside a single `codemode` script avoids full System 2 turns for repetitive
   triage and pagination while keeping all mutating effects outside the VM.

Phase 2 follows [ADR-0077](../../../../docs/adr/0077-self-hosting-personal-computing.md)'s
explicit rule (*"Run pure comparisons on captured data. Preview effects as
proposals. The original owner checks current authority and exact inputs at
execution."*): scripts stay strictly non-mutating inside the worker and emit
validated **proposals** that flow through Alan's existing governance and effect
pipeline after taint is flushed.

## What Changes

- **Non-Mutating `Compute -> Propose` (`alan.propose`)**:
  - Adds `alan.propose(action)` inside the `codemode` worker, recording bounded
    validated proposals (`edit_file`, `write_file`, `mcp_call`) in Host memory
    (default cap `max_proposals = 16`, narrowing-only) with zero disk, shell, or
    external mutation during script execution.
  - Enforces a strict **taint-flush-before-proposal** invariant: the Host
    broker flushes all `ToolExecutionObservations` into
    `AgentMachine::mark_context_tainted_durable` **before** any proposal is
    evaluated or dispatched, eliminating mid-script taint-to-egress bypasses.
  - Supports two modes controlled by the outer `codemode` arguments:
    - **Preview mode (default)**: returns validated proposals as structured
      preview data so the model or human reviews them before issuing ordinary
      tool calls.
    - **Governed batch dispatch mode (opt-in)**: converts validated proposals
      into ordinary `NormalizedToolCall` items and routes them through Alan's
      existing `orchestrate_tool_batch_internal` -> `authorize_tool_call` ->
      HITE Yield -> `ToolEffectLifecycle` -> `mcpfs/invoke.rs` durable
      idempotency barrier (with Host-generated fresh `effect_id` `Uuid` and
      validated `schema_revision` on every `mcp_call`).
- **Budgeted System 1 Decisions (`alan.llm.decide`)**:
  - Exposes `alan.llm.decide({ prompt, choices })` over the Process's
    authorized `/mnt/llm/system1` callable endpoint (`crates/llmfs`), bounded by
    both `ConnectionLimits::max_decisions` and a narrowing-only per-script
    ceiling (`max_decisions = 8`). Decision results remain evidence only and
    never widen authority or grants.
- **Strictly Read-Only `mcp2fs` Calls (`alan.mcp.callReadOnly`)**:
  - Allows a `codemode` script to invoke an explicitly mounted `/mnt/mcp/<server>`
    tool ONLY when its schema and runtime policy positively classify it as
    `ToolCapability::Read` and active policy authorizes read execution without
    human Yield. Any mutating, unknown-capability, or Yield-requiring MCP tool
    is rejected fail-closed with `CODEMODE_MCP_NOT_READ_ONLY` (directing the
    script to use `alan.propose({ kind: "mcp_call", ... })` instead).
  - Every `alan.mcp.callReadOnly` invocation unconditionally records
    `TaintSourceKind::ThirdPartyMcp` in the Host `ToolExecutionObservations`
    ledger.

## Capabilities

### Modified Capabilities

- `ap-codemode`: Add non-mutating `alan.propose` (`Compute -> Propose`) with
  taint-flush-before-dispatch ordering, budgeted `alan.llm.decide` over
  `/mnt/llm/system1`, and strictly read-only `alan.mcp.callReadOnly`.
- `mcp2fs-and-metrics-fileserver`: Route `codemode` read-only MCP invocations
  and `mcp_call` proposals exclusively through existing `mcp2fs` schema,
  policy, `effect_id`, and `Outcome::Unknown` replay guarantees without adding
  a second MCP execution channel.

## Impact

- Implements **Phase 2** of Alan's three-phase Codemode progression; depends on
  Phase 1 (`add-readonly-ap-codemode`) and its empirical A/B exit gate.
- Affects `crates/tools/src/codemode/` (broker handlers for `propose`,
  `llm.decide`, and `mcp.callReadOnly`), `crates/agent-engine` (proposal
  validation and governed batch handoff into `orchestrate_tool_batch_internal`,
  taint-flush ordering), and `crates/service-manager/src/mcpfs/` (shared
  read-only validation helper).
- Preserves HITE Yield crash recovery (`PendingToolReplayBatch`),
  `EffectsIndex` unknown-effect barriers, `os-boundary-security` taint gates,
  and `ADR-0055`/`ADR-0065` System 1 budget ceilings.
- Prerequisite for Phase 3 (`promote-codemode-methods`).
