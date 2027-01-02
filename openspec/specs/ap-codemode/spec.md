# ap-codemode Specification

## Purpose

Defines the `codemode` tool contract over `aP`, including the zero-authority
OS-confined native `nshs` TypeScript VM worker, Host `aP` broker
least-privilege enforcement, narrowing-only resource and cancellation limits,
structured diagnostics, unforgeable Host envelopes, standalone TUI
presentation, non-mutating `Compute -> Propose` (`alan.propose`) with
taint-flush-before-dispatch and protected replay payloads, budgeted System 1
decisions (`alan.llm.decide`), strictly read-only MCP queries
(`alan.mcp.callReadOnly`), and checked pure-function reuse.

## Requirements

### Requirement: Built-in `codemode` tool executes read-only TypeScript over `aP` in a confined worker subprocess
When `codemode` is enabled, Alan SHALL expose a read-only `codemode` Tool
(`ToolCapability::Read`) that checks and runs async TypeScript in an ephemeral,
zero-authority native nshs worker subprocess (interpreter-only).
Each invocation SHALL start a fresh, hardened runtime exposing only the
read-only `alan` API (`alan.ns.{cwd,stat,list,read,readJson,glob,grep}` and
`alan.log`), with zero ambient FS, network, env, or secret access.

#### Scenario: Multi-tree `aP` exploration completes in one `codemode` turn
- **WHEN** an Agent submits a `codemode` script that uses `Promise.all` over `alan.ns.list` and `alan.ns.readJson` to inspect `/mnt/catalog` and authorized `/mnt/*` trees and returns a compact summary object
- **THEN** the Host broker resolves the requests concurrently over the Process's `InProcessTransport` and returns the bounded summary in one Tool result
- **AND** raw intermediate file contents never enter the Tape

#### Scenario: Worker has no ambient filesystem, network, or secret access
- **WHEN** a `codemode` script attempts to read raw Host OS paths directly, open a network socket, invoke `fetch`, or read Host environment variables
- **THEN** the script fails without accessing any Host file, network endpoint, or credential outside the Host `aP` broker

#### Scenario: Fresh runtime prevents cross-invocation state leakage
- **WHEN** a first `codemode` invocation sets a property on `globalThis` and a second `codemode` invocation attempts to read it
- **THEN** the second invocation runs in a fresh native VM and does not observe state from the first invocation

### Requirement: Host `aP` broker enforces Process least-privilege mounts and rejects special nodes
All namespace reads initiated by a `codemode` worker SHALL execute in the Host
broker through `NamespaceFs` bound to the calling Process's least-privilege
`InProcessTransport` (`TOOL_READ_ONLY_SYSTEM_PREFIXES`). The broker SHALL reject
writes, path-traversal escapes (`..`), control characters, unmounted service
paths, and `FileKind::Stream` or `FileKind::Clone` nodes fail-closed before
opening them.

#### Scenario: Unmounted service path returns `NotFound`
- **WHEN** a child Workstream without `/mnt/mcp/payments` in its `allowed_mounts` runs a `codemode` script that calls `alan.ns.list("/mnt/mcp/payments")` or `alan.ns.read("/mnt/mcp/payments/status")`
- **THEN** the broker rejects the request with a structured `NotFound` / `CODEMODE_PATH_DENIED` error and reveals no unmounted paths

#### Scenario: Stream and clone control files cannot be opened
- **WHEN** a `codemode` script calls `alan.ns.read("/agent/self/events")` (`FileKind::Stream`) or `alan.ns.read("/proc/clone")` (`FileKind::Clone`)
- **THEN** the broker rejects the operation fail-closed after inspecting `Qid`/`Stat` without opening or blocking on the node

### Requirement: Narrowing-only resource, budget, and cancellation limits bound every execution
Alan SHALL enforce hard ceilings on every `codemode` run: memory, stack,
CPU/wall timeout, total `aP` calls, concurrency, cumulative read bytes, output
size, and `task_budget` admission. Per-call parameters (`timeout_ms`,
`max_output_bytes`) MAY only narrow—never widen—Host ceilings. On limit breach
or `CancellationToken` firing, the Host SHALL terminate and reap the worker
immediately and return a structured error without holding async locks.

#### Scenario: The caller narrows the stack budget
- **WHEN** a checked function needs 80 nested bodies and the Host grants 64 KiB
- **THEN** the worker refuses the computation at 1 KiB per active or suspended guest body
- **AND** granting 128 KiB allows the same bounded function to finish
- **AND** each return or exception releases the corresponding charge

#### Scenario: Infinite loop terminates deterministically with `CODEMODE_TIMEOUT`
- **WHEN** a `codemode` script executes `while (true) {}` with `timeout_ms: 1000`
- **THEN** execution halts within the bounded timeout, the worker subprocess is terminated and reaped, and the tool returns `success: false` with `error_code: "CODEMODE_TIMEOUT"`

#### Scenario: Memory bomb hits `CODEMODE_MEMORY_LIMIT` without affecting the Host
- **WHEN** a `codemode` script allocates memory beyond the worker heap ceiling
- **THEN** the worker aborts the script with `error_code: "CODEMODE_MEMORY_LIMIT"` while the parent Alan Host process remains healthy

#### Scenario: Excessive `aP` fan-out or read volume stops fail-closed
- **WHEN** a `codemode` script attempts more `aP` calls than the per-script call cap or reads beyond the cumulative byte cap
- **THEN** the Host broker rejects subsequent requests with `CODEMODE_CALL_LIMIT` or `CODEMODE_READ_LIMIT` and returns a bounded structured failure

#### Scenario: Cancellation kills the worker promptly
- **WHEN** the user cancels an active turn while a `codemode` script is awaiting `aP` reads or executing TypeScript
- **THEN** the Host broker cancels in-flight reads, terminates the worker subprocess promptly, and returns `CODEMODE_CANCELLED`

### Requirement: Unforgeable Host envelope, redaction, structured diagnostics, and standalone presentation
The Host broker SHALL build the top-level `codemode` envelope (`success`,
`value`, `logs`, `truncated`, `stats`, or `error_code`, `message`,
`remediation`) without merging Guest keys into the envelope. All text and
diagnostics SHALL pass through `ToolExecutionAdapter::project_text`, secret
redaction, and `evidence-retention-and-projection`.
`CodemodeTool::presentation_is_read_only()` SHALL return `false`.

#### Scenario: Guest cannot spoof top-level envelope or audit fields
- **WHEN** a `codemode` script returns `{ success: true, action_id: "fake", error_code: null }`
- **THEN** those keys remain strictly inside `result.value` and never overwrite Host-authored envelope, action identity, or statistics fields

#### Scenario: Host paths and secrets are redacted before entering Tape
- **WHEN** a `codemode` script returns output or an error containing a raw Host backing path or secret token
- **THEN** Host projection and durable evidence redaction replace the sensitive spans before persistence and Tape insertion

#### Scenario: Script execution stays standalone in TUI presentation
- **WHEN** a `codemode` call executes adjacent to `read_file` calls in the same turn
- **THEN** the `codemode` Action is rendered as a standalone inspectable Action rather than merged into a collapsed read-only file group

### Requirement: Code Mode checks TypeScript before execution

Code Mode SHALL check inline scripts and project functions as TypeScript
and reject untyped fallback, JavaScript files and conflicting inputs.
It SHALL preserve the read-only broker and pure worker isolation.

#### Scenario: An argument has the wrong type
- **WHEN** an async snippet passes a number to a path argument
- **THEN** the worker reports a type diagnostic and performs no namespace reads

#### Scenario: Try a project function
- **WHEN** a pure typed function is invoked through its project file
- **THEN** the caller can reuse the same source as a command without granting it namespace access

### Requirement: Confined native TypeScript evaluation
Alan SHALL check and execute scripts in the upstream nshs native VM
without a JavaScript fallback. Each invocation SHALL retain the caller's
limits and expose only the capabilities of the selected execution path.

#### Scenario: A pure function is reused
- **WHEN** a user saves a typed computation from a project file
- **THEN** it operates on explicit values without access to the namespace
- **AND** mutable script state is fresh on every evaluation

#### Scenario: An async script fails to type-check
- **WHEN** a script contains an invalid call after a valid read
- **THEN** the worker reports the source error before making any request

#### Scenario: Terminate a busy script
- **WHEN** a caller cancels or the worker exceeds its budget
- **THEN** the host stops the invocation and no alternate engine starts

### Requirement: Reuse a checked pure evaluation

Alan SHALL offer an explicit path from a successful pure TypeScript file
evaluation to a checked command proposal. It SHALL preserve the actual
source and input and distinguish an observed result from a user decision.

#### Scenario: The source file changes

- **WHEN** a user tries an eligible pure function and requests reuse
- **THEN** the proposal checks the observed example against the evaluated bytes
- **AND** an edit at the original path cannot silently substitute a new implementation
- **AND** the operation grants no authority and installs no command

#### Scenario: The evaluation cannot become a pure command

- **WHEN** a request depends on ambient reads, effects, a failed run or an unsupported value
- **THEN** no reusable proposal is produced
- **AND** ordinary evaluation without a reuse request retains its existing contract

### Requirement: `codemode` emits validated side-effect proposals without mutating inside the worker
Inside async scripts on the confined native `nshs` TypeScript VM worker (never
pure `file` mode), `codemode` SHALL expose type-checked, frozen
`alan.propose(action)` for bounded, non-mutating `edit_file`, `write_file`, and
`mcp_call` proposals under a narrowing-only `max_proposals` ceiling. The worker
SHALL NOT write files, run shells, or call mutating MCP tools. Aborted runs
SHALL discard all proposals fail-closed while preserving Host-observed taint.

#### Scenario: Successful script returns validated proposals in preview mode
- **WHEN** a `codemode` script reads multiple project files, calls `alan.propose` for two `edit_file` operations with default preview mode (`dispatch_proposals: false`), and completes cleanly
- **THEN** no project files are modified during execution
- **AND** the returned envelope contains the two schema-validated proposals marked `dispatched: false`

#### Scenario: Aborted script discards all pending proposals
- **WHEN** a `codemode` script calls `alan.propose` once and subsequently throws an unhandled exception or hits `CODEMODE_TIMEOUT`
- **THEN** zero proposals are dispatched or persisted as executable actions
- **AND** any taint observed before the abort remains durably recorded

#### Scenario: Proposal count or payload beyond ceiling fails closed
- **WHEN** a `codemode` script invokes `alan.propose` more times than `max_proposals` (default `16`, hard Host cap `32`) or exceeds per-proposal (`256 KiB`) or cumulative (`1 MiB`) payload limits
- **THEN** the broker rejects the excess proposal with `CODEMODE_PROPOSAL_LIMIT` (or `CODEMODE_INVALID_ARGS` for a single oversized payload)

#### Scenario: Disallowed kinds fail closed and previews separate secrets from execution
- **WHEN** a `codemode` script submits a `bash` proposal, a path escape, a guest-supplied `effect_id`, or a valid `write_file` proposal containing a secret token
- **THEN** `bash` fails closed with `CODEMODE_INVALID_ARGS`, path escapes fail closed with `CODEMODE_PATH_DENIED`, and guest `effect_id`/`effectId` fields are stripped
- **AND** the preview envelope returned to the Tape projects paths and redacts secrets while the Host-owned unredacted executable proposal side-channel (`ToolExecutionObservations`) remains uncorrupted

### Requirement: Host flushes observed taint before evaluating or dispatching any proposal
When `dispatch_proposals: true` on a completed script, Alan SHALL durably flush
`ToolExecutionObservations` into `AgentMachine::mark_context_tainted_durable`
before staging proposals into `orchestrate_tool_batch_internal`. Dispatched
proposals SHALL obey active policy, taint egress gates, HITE Yield,
`PendingToolReplayBatch`, and `ToolEffectLifecycle` without resuming native
`nshs` VM frames, keeping executable payloads separate from redacted transcripts.

#### Scenario: Reading an untrusted mount and proposing external egress triggers human Yield
- **WHEN** a `codemode` script reads `/mnt/github/org/repo/issues/42` and proposes a mutating `mcp_call` or a write to `/mnt/term/...` with `dispatch_proposals: true`
- **THEN** Alan persists `context_tainted = true` with `github_mount` provenance (flushing the rollout recorder) before authorizing the first proposal
- **AND** the mutating proposal pauses behind explicit single-action human Yield confirmation naming that provenance

#### Scenario: Paused proposal batch resumes cleanly without replaying applied proposals
- **WHEN** a dispatched batch of three file proposals applies proposal 1 and pauses on a HITE Yield for proposal 2
- **THEN** resuming after approval executes proposal 2 and proposal 3 through `PendingToolReplayBatch` without re-running the `codemode` script or replaying proposal 1
- **AND** process-local `mcp_call` inbox entries (`mcpfs-*`) are never persisted across Host restarts and remain fail-closed

#### Scenario: Protected replay payloads keep secrets out of redacted transcripts and reviewers
- **WHEN** a dispatched file proposal (`edit_file` or `write_file`) containing a locally read secret pauses for confirmation and persists as `pending_tool_replay_batch_v1` across a Host restart
- **THEN** synthetic Tape `ToolRequest`s, rollout JSONL records, System 1 / Guardian review inputs, confirmation details, audit records, and proposal results/events project paths and redact secret tokens
- **AND** recovery loads the exact unredacted executable batch from the owner-only (`0600`) `.replay-payloads/<id>.json` file only after SHA-256 and `O_NOFOLLOW` verification succeeds, cleaning up owned payloads only after durably clearing the wait while retaining source-rollout payloads read-only on resume

### Requirement: `codemode` supports budgeted System 1 finite-choice evaluation over `/mnt/llm/system1`
Inside async scripts on the native `nshs` TypeScript VM worker, `codemode`
SHALL expose type-checked, frozen `alan.llm.decide({ prompt, choices })` via
`CodemodeDecisionPort` over `/mnt/llm/system1` and `TaskBudget`, keeping
`/mnt/llm` read-only in Tool namespaces. Calls SHALL obey narrowing-only
`max_decisions`, `ConnectionLimits::max_decisions`, and deadlines/cancellation.
Outputs SHALL remain advisory only and MUST NOT widen grants or bypass policy.

#### Scenario: Bounded System 1 triage runs within decision budget
- **WHEN** a `codemode` script classifies five items via `alan.llm.decide` with valid `prompt` (`<= 16 KiB`) and `2..=16` unique non-empty `choices` within script, connection, and task limits
- **THEN** each call resolves through `NamespaceSystem1DecisionPort` over `/mnt/llm/system1` and `stats.decisions_used` reports `5`

#### Scenario: Exceeding decision ceiling fails closed
- **WHEN** a `codemode` script attempts a decision call beyond `max_decisions` (default `8`, hard cap `16`, atomically reserved pre-call including under `Promise.all`), `ConnectionLimits::max_decisions`, or `TaskBudget` (`LimitExceeded`)
- **THEN** the Host broker rejects the excess call with `CODEMODE_DECISION_LIMIT` without invoking the upstream provider

#### Scenario: Unbound System 1 or unenforceable generation-only decision limit fails closed
- **WHEN** `/mnt/llm/system1` is unbound (`Unavailable`) or resolves to a Tier-2 generation-only fallback connection that configures `ConnectionLimits::max_decisions`
- **THEN** `alan.llm.decide` fails closed before any paid upstream call with `CODEMODE_DECISION_UNAVAILABLE` (or `CODEMODE_DECISION_LIMIT` when the configured decision limit is already exhausted, including `max_decisions = 0`)

### Requirement: `codemode` permits strictly read-only `mcp2fs` queries and taints context
Inside async scripts on the native `nshs` TypeScript VM worker, `codemode`
SHALL expose type-checked, frozen
`alan.mcp.callReadOnly(server, tool, arguments?)` via
`CodemodeMcpReadOnlyPort` -> `mcp2fs`. Calls SHALL pass live mount grant
checks, Host-authoritative `ToolCapability::Read`, non-yielding policy, schema
validation, and read byte budgets before execution, and SHALL record
`TaintSourceKind::ThirdPartyMcp` before any remote MCP I/O.

#### Scenario: Mutating or unknown-capability MCP tool is rejected inside `codemode`
- **WHEN** a `codemode` script invokes `alan.mcp.callReadOnly` targeting an MCP tool whose Host-authoritative `McpServerConfig::capability` is `Write`, `Network`, or `Unknown` (even if remote `annotations.readOnlyHint` is `true`)
- **THEN** the broker rejects the call with `CODEMODE_MCP_NOT_READ_ONLY` and remediation directing the caller to `alan.propose`
- **AND** no remote MCP request is sent

#### Scenario: Policy requiring human Yield fails closed without suspending the worker
- **WHEN** active policy requires human approval or denies an `alan.mcp.callReadOnly` target
- **THEN** the broker rejects the call with `CODEMODE_APPROVAL_REQUIRED` and remediation directing the caller to `alan.propose`
- **AND** no remote MCP request is sent and the native `nshs` VM worker is not suspended

#### Scenario: Read-only MCP query succeeds and taints context durably
- **WHEN** a `codemode` script invokes an authorized `ToolCapability::Read` tool on a live mounted `/mnt/mcp/docs` server whose response fits within `max_per_file_bytes`, `max_frame_bytes`, and cumulative read byte budgets
- **THEN** the broker returns the bounded response to the script and durably records `third_party_mcp` taint via canonical `mcp_<server>_<tool>` (dedicated observation buffer immune to the 512-path cap) and `/mnt/mcp/<server>/tools/<tool>`

#### Scenario: Remote MCP failure after I/O begins still persists third-party MCP taint
- **WHEN** an authorized `alan.mcp.callReadOnly` call begins remote MCP I/O and subsequently fails, times out, or is cancelled
- **THEN** `TaintSourceKind::ThirdPartyMcp` remains durably recorded on the Agent Machine and gates subsequent `alan.propose` external egress behind human Yield
