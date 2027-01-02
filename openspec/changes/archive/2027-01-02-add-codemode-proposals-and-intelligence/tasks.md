## 1. Entry Gate Verification
- [x] 1.1 Verify Phase 1 (`add-readonly-ap-codemode`) is merged, synced into `openspec/specs/ap-codemode/spec.md`, and backed by positive rollout A/B evidence before starting code edits.

## 2. `Compute -> Propose` Broker & Engine Dispatch (`crates/tools`, `crates/agent-engine`)
- [x] 2.1 Extend `crates/tools/src/codemode/protocol.rs`, `worker.rs`, and `broker.rs` with `alan.propose(action)` supporting schema-validated `edit_file`, `write_file`, and `mcp_call` proposals with narrowing-only `max_proposals` caps and discard-on-failure semantics.
- [x] 2.2 Implement strict taint-flush-before-dispatch in `crates/agent-engine` so `ToolExecutionObservations` persist durably to `AgentMachine` before any `dispatch_proposals: true` batch enters `orchestrate_tool_batch_internal`.
- [x] 2.3 Wire Host-generated `effect_id` minting and `schema_revision` verification for dispatched `mcp_call` proposals through `crates/service-manager/src/mcpfs/invoke.rs` without adding a parallel MCP dispatch channel.
- [x] 2.4 Add end-to-end tests covering preview-only mode, taint-gated external egress Yield after untrusted read + proposal, HITE Yield pause/resume without replay of applied proposals, aborted-script proposal discard, and drifted `schema_revision` rejection.

## 3. Budgeted System 1 & Read-Only MCP (`crates/tools`, `crates/llmfs`, `crates/service-manager`)
- [x] 3.1 Wire `alan.llm.decide({ prompt, choices })` in the Host broker over the Process's authorized `/mnt/llm/system1` endpoint with narrowing-only per-script `max_decisions` and `ConnectionLimits::max_decisions` enforcement.
- [x] 3.2 Wire `alan.mcp.callReadOnly(server, tool, arguments)` through `mcp2fs` read-only capability/policy checks, failing closed with `CODEMODE_MCP_NOT_READ_ONLY` or `CODEMODE_APPROVAL_REQUIRED` and always recording `TaintSourceKind::ThirdPartyMcp`.
- [x] 3.3 Add unit and integration tests for decision budget exhaustion, non-read-only MCP rejection, and read-only MCP taint propagation.

## 4. Verification, PR Review & Archive Readiness
- [x] 4.1 Run `just openspec-check`, `just fast-check`, `just arch`, `just deny`, `just guard-no-python`, `just quality`, and full integration test suites.
- [x] 4.2 Open focused PR(s) with explicit `Operated runtime:` evidence, pass CI and `@codex review`.
- [x] 4.3 After merge, sync delta specs into `openspec/specs/ap-codemode/spec.md` and `openspec/specs/mcp2fs-and-metrics-fileserver/spec.md`, and archive under `openspec/changes/archive/2027-01-02-add-codemode-proposals-and-intelligence/`.
