## ADDED Requirements

### Requirement: `codemode` emits validated side-effect proposals without mutating inside the worker
In Phase 2, `codemode` SHALL expose `alan.propose(action)` inside the worker
for bounded, non-mutating effect proposal collection (`edit_file`, `write_file`,
and `mcp_call`), capped by a narrowing-only `max_proposals` ceiling. The worker
SHALL NOT perform any filesystem write, shell execution, or mutating MCP call
while the script runs. If the script terminates with an error, timeout, memory
limit, or cancellation, Alan SHALL discard all collected proposals fail-closed.

#### Scenario: Successful script returns validated proposals in preview mode
- **WHEN** a `codemode` script reads multiple project files, calls `alan.propose` for two `edit_file` operations with default preview mode (`dispatch_proposals: false`), and completes cleanly
- **THEN** no project files are modified during execution
- **AND** the returned envelope contains the two schema-validated proposals marked `dispatched: false`

#### Scenario: Aborted script discards all pending proposals
- **WHEN** a `codemode` script calls `alan.propose` once and subsequently throws an unhandled exception or hits `CODEMODE_TIMEOUT`
- **THEN** zero proposals are dispatched or persisted as executable actions

#### Scenario: Proposal count beyond ceiling fails closed
- **WHEN** a `codemode` script invokes `alan.propose` more times than `max_proposals`
- **THEN** the broker rejects the excess proposal with `CODEMODE_PROPOSAL_LIMIT`

### Requirement: Host flushes observed taint before evaluating or dispatching any proposal
When `dispatch_proposals: true` is requested on a completed `codemode` script,
Alan SHALL durably flush all `ToolExecutionObservations` into
`AgentMachine::mark_context_tainted_durable` **before** translating proposals
into `NormalizedToolCall` items and handing them to
`orchestrate_tool_batch_internal`. Dispatched proposals SHALL obey active
policy, `context_tainted` egress gates, HITE Yield `PauseTurn`,
`PendingToolReplayBatch` crash recovery, and `ToolEffectLifecycle` idempotency.

#### Scenario: Reading an untrusted mount and proposing external egress triggers human Yield
- **WHEN** a `codemode` script reads `/mnt/github/org/repo/issues/42` and proposes a mutating `mcp_call` or a write to `/mnt/term/...` with `dispatch_proposals: true`
- **THEN** Alan persists `context_tainted = true` with `github_mount` provenance before authorizing the first proposal
- **AND** the mutating proposal pauses behind explicit single-action human Yield confirmation naming that provenance

#### Scenario: Paused proposal batch resumes cleanly without replaying applied proposals
- **WHEN** a dispatched batch of three proposals applies proposal 1 and pauses on a HITE Yield for proposal 2
- **THEN** resuming after approval executes proposal 2 and proposal 3 through `PendingToolReplayBatch` without re-running the `codemode` script or replaying proposal 1

### Requirement: `codemode` supports budgeted System 1 finite-choice evaluation over `/mnt/llm/system1`
When a callable System 1 endpoint is mounted in the Process namespace,
`codemode` SHALL expose `alan.llm.decide({ prompt, choices })` bounded by both
`ConnectionLimits::max_decisions` and a narrowing-only per-script decision cap.
Decision outputs SHALL remain advisory evidence only and MUST NOT widen grants,
change trust posture, or bypass policy gates.

#### Scenario: Bounded System 1 triage runs within decision budget
- **WHEN** a `codemode` script classifies five items via `alan.llm.decide` within the script and connection decision limits
- **THEN** each call resolves through `/mnt/llm/system1` and `stats.decisions_used` reports `5`

#### Scenario: Exceeding per-script decision ceiling fails closed
- **WHEN** a `codemode` script attempts a decision call beyond `max_decisions`
- **THEN** the Host broker rejects the call with `CODEMODE_DECISION_LIMIT` without invoking the upstream provider

### Requirement: `codemode` permits strictly read-only `mcp2fs` queries and taints context
`codemode` SHALL expose `alan.mcp.callReadOnly(server, tool, arguments)` only
for tools mounted under `/mnt/mcp/<server>/` that pass schema validation,
positively classify as `ToolCapability::Read`, and require no human Yield under
active policy. Every successful or attempted read-only MCP invocation SHALL
record `TaintSourceKind::ThirdPartyMcp` in the Host observation ledger.

#### Scenario: Mutating or unknown-capability MCP tool is rejected inside `codemode`
- **WHEN** a `codemode` script invokes `alan.mcp.callReadOnly` targeting an MCP tool classified as `Write`, `Network`, or `Unknown`
- **THEN** the broker rejects the call with `CODEMODE_MCP_NOT_READ_ONLY` and remediation directing the caller to `alan.propose`
- **AND** no remote MCP request is sent

#### Scenario: Read-only MCP query succeeds and taints context durably
- **WHEN** a `codemode` script invokes an authorized `ToolCapability::Read` tool on `/mnt/mcp/docs`
- **THEN** the broker returns the bounded response to the script and durably records `third_party_mcp` taint on the Agent Machine
