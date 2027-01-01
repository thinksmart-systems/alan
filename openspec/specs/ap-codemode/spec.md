# ap-codemode Specification

## Purpose

Defines the Phase 1 read-only `codemode` tool contract over `aP`, the
zero-authority OS-confined native nshs interpreter, Host `aP` broker least-privilege enforcement, narrowing-only
resource and cancellation limits, structured diagnostics, unforgeable Host
envelopes, and standalone TUI presentation.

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
