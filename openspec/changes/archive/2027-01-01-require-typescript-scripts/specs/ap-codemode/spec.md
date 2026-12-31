## ADDED Requirements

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

## RENAMED Requirements

- FROM: `### Requirement: Built-in `codemode` tool executes read-only JavaScript over `aP` in a confined worker subprocess`
- TO: `### Requirement: Built-in `codemode` tool executes read-only TypeScript over `aP` in a confined worker subprocess`

## MODIFIED Requirements

### Requirement: Built-in `codemode` tool executes read-only TypeScript over `aP` in a confined worker subprocess
When `codemode` is enabled, Alan SHALL expose a read-only `codemode` Tool
(`ToolCapability::Read`) that checks and runs async TypeScript in an ephemeral,
zero-authority QuickJS worker subprocess (`quickjs-jit`, interpreter-only).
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
- **THEN** the second invocation runs in a fresh QuickJS runtime and does not observe state from the first invocation

### Requirement: Narrowing-only resource, budget, and cancellation limits bound every execution
Alan SHALL enforce hard ceilings on every `codemode` run: memory, stack,
CPU/wall timeout, total `aP` calls, concurrency, cumulative read bytes, output
size, and `task_budget` admission. Per-call parameters (`timeout_ms`,
`max_output_bytes`) MAY only narrow—never widen—Host ceilings. On limit breach
or `CancellationToken` firing, the Host SHALL terminate and reap the worker
immediately and return a structured error without holding async locks.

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
